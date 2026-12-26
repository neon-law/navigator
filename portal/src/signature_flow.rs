//! Template-agnostic send-for-signature flow.
//!
//! One seam any notation whose workflow declares a `sent_for_signature`
//! state drives: gate on the rendered PDF, refuse an unfinished document,
//! fire `pdf_persisted`, build the manifest from the template's declared
//! signer set, send exactly one envelope, and persist the request id.
//! Extracted from the retainer walk (`retainer_walk::dispatch_signature`)
//! so a second signed template signs through the same path instead of
//! growing a second handler.

use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use workflows::{StateMachineRuntime, StateName};

use crate::retainer_walk::WorkflowDriveError;
use crate::signature::{SignatureError, SignatureProvider, SignatureRecipient};

pub use crate::signature::SendMode;

/// The dependencies the send command core ([`send_notation_for_signature`])
/// borrows from whichever web state drives it — the lawyer `AdminState` or
/// the REST `ApiState`. The provider and the send mode are per-call
/// arguments; the actor rides along because every transition the send fires
/// is attributed to whoever sent, never the notation's client (#252).
/// Distinct from [`crate::retainer_walk::RenderDeps`]: send needs the
/// signature provider but not the government-form registry / assets bucket.
pub struct SendFlowContext<'a> {
    /// The other store — the notation's client is a `persons` row.
    pub application_store: &'a store::application_store::ApplicationStore,
    pub runtime: &'a dyn StateMachineRuntime,
    pub storage: &'a Arc<dyn cloud::StorageService>,
    /// The authenticated actor attributed to the transitions this send fires.
    pub acting: Option<Uuid>,
}

/// Advance an existing draft when the Project's provider confirms dispatch.
/// This records the send without issuing a provider write.
pub(crate) async fn record_observed_dispatch(
    db: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    notation: &store::notations::Notation,
) -> Result<(), WorkflowDriveError> {
    use workflows::MachineKind;

    let current = runtime
        .current_state(MachineKind::Workflow, notation.id)
        .await;
    let next = match current.as_ref().map(StateName::prefix) {
        Some("generate_pdf") => {
            match crate::retainer_walk::signal_workflow(
                runtime,
                notation.id,
                "pdf_persisted",
                None,
                None,
            )
            .await
            {
                Ok(next) => next,
                Err(error) => {
                    // An overlapping return or dispatch may already have advanced the workflow.
                    runtime
                        .current_state(MachineKind::Workflow, notation.id)
                        .await
                        .filter(|state| state.prefix() == "sent_for_signature")
                        .ok_or(error)?
                }
            }
        }
        Some("sent_for_signature") => current.ok_or(
            workflows::WorkflowRuntimeError::UnknownNotation(notation.id),
        )?,
        _ => return Ok(()),
    };
    if next.prefix() == "sent_for_signature"
        && (notation.state == "lawyer_review" || notation.state.starts_with("generate_pdf"))
    {
        store::notations::reconcile_state(db, notation.id, &notation.state, next.as_str()).await?;
    }
    Ok(())
}

/// Dispatch a notation's rendered document for signature — the deliberate,
/// authenticated "send" half of the pipeline, keyed off the notation's
/// template declarations rather than any one template. Confirms the
/// worker's PDF is present, builds the manifest from the template's
/// declared signer set, and creates exactly one envelope, persisting the
/// `signature_request_id`.
///
/// Preparation records the provider's draft ID before advancing the
/// workflow. Dispatch advances to the signing state and sends that draft
/// by ID. A retry in the signing state checks the same envelope rather than
/// creating a new one.
pub(crate) async fn send_notation_for_signature(
    ctx: &SendFlowContext<'_>,
    notation_id: Uuid,
    provider: &dyn crate::signature::SignatureProvider,
    mode: SendMode,
) -> Result<(StateName, crate::signature::SignatureRequestId), WorkflowDriveError> {
    let notation_row = store::notations::find_by_id(ctx.application_store, notation_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let current_state = ctx
        .runtime
        .current_state(workflows::MachineKind::Workflow, notation_id)
        .await;
    check_signature_readiness(ctx, &notation_row, current_state.as_ref(), mode).await?;
    let declaration = declaration_signer(ctx.application_store, ctx.storage, &notation_row).await?;
    if matches!(declaration, Some(DeclarationSigner::WrongRespondent { .. })) {
        return Err(WorkflowDriveError::SignatureStepRequired {
            state: "declaration respondent".into(),
            next_step:
                "Open this declaration for its intended Project client before requesting signature.",
        });
    }
    if crate::signature_adoption::evidence(ctx.storage.as_ref(), notation_id)
        .await
        .map_err(|_| WorkflowDriveError::Db("reading envelope evidence failed".into()))?
        .is_some()
    {
        return Err(WorkflowDriveError::ApprovalNotReady {
            state: "externally sent envelope".into(),
        });
    }
    let current_state = current_state.ok_or(workflows::WorkflowRuntimeError::UnknownNotation(
        notation_id,
    ))?;
    let scoped = provider
        .for_project(ctx.application_store, notation_row.project_id)
        .await?;
    let provider = crate::firm_docusign::resolved(scoped.as_ref(), provider);
    let existing = store::signatures::request_id_for_notation(ctx.application_store, notation_id)
        .await?
        .map(crate::signature::SignatureRequestId);
    if let (
        Some(DeclarationSigner::Client {
            recipient,
            routing_order,
        }),
        Some(id),
    ) = (&declaration, &existing)
    {
        verify_declaration_draft(provider, id, recipient, *routing_order).await?;
    }

    if mode == SendMode::Prepare {
        if let Some(id) = existing {
            return Ok((current_state, id));
        }
    } else if current_state.prefix() == "sent_for_signature" {
        // A prior send may have reached DocuSign before the HTTP response
        // was lost. Reconcile the recorded envelope by ID.
        let existing = existing.ok_or(WorkflowDriveError::DispatchNeedsReconciliation)?;
        let (id, firm, onboarding) =
            record_signature_draft(ctx, &notation_row, provider, Some(existing)).await?;
        provider
            .dispatch_notation_draft(&id, firm.as_ref(), onboarding)
            .await?;
        if notation_row.state == "lawyer_review" || notation_row.state.starts_with("generate_pdf") {
            store::notations::reconcile_state(
                ctx.application_store,
                notation_id,
                &notation_row.state,
                current_state.as_str(),
            )
            .await?;
        }
        return Ok((current_state, id));
    }

    if current_state.prefix() != "generate_pdf"
        || !document_pdf_ready(ctx.storage.as_ref(), notation_id).await?
    {
        return Err(WorkflowDriveError::DocumentNotReady(notation_id));
    }
    if let Some(stale) = webapp::lawyer_project_notations::notation_render_staleness(
        ctx.application_store,
        &notation_row,
    )
    .await?
    {
        return Err(WorkflowDriveError::RenderStale(stale.to_string()));
    }

    let (id, firm, onboarding) =
        record_signature_draft(ctx, &notation_row, provider, existing).await?;
    if mode == SendMode::Prepare {
        return Ok((current_state, id));
    }
    let next =
        dispatch_signature_draft(ctx, &notation_row, provider, &id, firm.as_ref(), onboarding)
            .await?;
    Ok((next, id))
}

async fn dispatch_signature_draft(
    ctx: &SendFlowContext<'_>,
    notation: &store::notations::Notation,
    provider: &dyn crate::signature::SignatureProvider,
    request_id: &crate::signature::SignatureRequestId,
    firm: Option<&SignatureRecipient>,
    onboarding: bool,
) -> Result<StateName, WorkflowDriveError> {
    provider
        .verify_notation_draft(request_id, firm, onboarding)
        .await?;
    let next = crate::retainer_walk::signal_workflow(
        ctx.runtime,
        notation.id,
        "pdf_persisted",
        None,
        ctx.acting,
    )
    .await?;
    crate::retainer_walk::sync_notation_state(ctx.application_store, notation.id, next.as_str())
        .await?;
    provider
        .dispatch_notation_draft(request_id, firm, onboarding)
        .await?;
    telemetry::record_funnel_event(telemetry::FunnelEvent::Sent {
        notation_id: &notation.id.to_string(),
        project_id: &notation.project_id.to_string(),
        channel: telemetry::FunnelChannel::Signature,
    });
    Ok(next)
}

/// What is known about the client signer on a published declaration.
pub(crate) enum DeclarationSigner {
    Client {
        recipient: crate::retainer_walk::ClientRecipient,
        routing_order: u32,
    },
    WrongRespondent {
        template_code: String,
    },
}

/// Match the declared client signer to the Notation's own Project client.
/// An answer can supply display data, but cannot substitute another Person.
pub(crate) async fn declaration_signer(
    db: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    notation: &store::notations::Notation,
) -> Result<Option<DeclarationSigner>, WorkflowDriveError> {
    let template = store::templates::find_by_id(db, notation.template_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation.id))?;
    if template.kind.as_deref() != Some(rules::kind::Kind::Declaration.as_str()) {
        return Ok(None);
    }
    let source = store::templates::body_pinned_to(
        db,
        storage,
        &template,
        notation.template_body_sha256.as_deref(),
    )
    .await?;
    if !crate::signature_render::signature_fields(&source)
        .iter()
        .any(|field| field.recipient_role == "client")
    {
        return Ok(None);
    }

    let person = store::persons::find_by_id(db, notation.person_id).await?;
    let participation =
        store::projects::participation_for_person(db, notation.person_id, notation.project_id)
            .await
            .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let Some(client) = person.filter(|_| {
        participation.is_some_and(|row| row.participation == "client" || row.is_client_dri)
    }) else {
        return Ok(Some(DeclarationSigner::WrongRespondent {
            template_code: template.code,
        }));
    };
    let recipient =
        crate::retainer_walk::client_recipient_for_notation(db, storage, notation).await?;
    if !client.email.eq_ignore_ascii_case(&recipient.email)
        || !store::deployment::is_signer_mailbox(&recipient.email)
    {
        return Err(SignatureError::ClientIdentity.into());
    }
    let routing_order = signer_set(&template.code, &source)?
        .signers
        .into_iter()
        .find(|signer| signer.role == "client")
        .ok_or_else(|| WorkflowDriveError::UnresolvedSigner {
            role: "client".into(),
        })?
        .routing_order;
    Ok(Some(DeclarationSigner::Client {
        recipient,
        routing_order,
    }))
}

/// Recheck the identified client before reusing a draft the provider can edit.
pub(crate) async fn verify_declaration_draft(
    provider: &dyn crate::signature::SignatureProvider,
    request_id: &crate::signature::SignatureRequestId,
    client: &crate::retainer_walk::ClientRecipient,
    routing_order: u32,
) -> Result<(), WorkflowDriveError> {
    let status = provider.sender_envelope_status(request_id).await?;
    if !editable_draft(&status) {
        if status.sent_at.is_some() {
            return Ok(());
        }
        return Err(SignatureError::Provider(
            "DocuSign has not confirmed the envelope's dispatch state".into(),
        )
        .into());
    }
    if draft_client_matches(&status, &client.email, routing_order) {
        return Ok(());
    }
    Err(WorkflowDriveError::SignatureStepRequired {
        state: "declaration draft".into(),
        next_step:
            "The recorded draft's client signer must match the Project client before sending.",
    })
}

fn editable_draft(status: &crate::signature::SenderEnvelopeStatus) -> bool {
    matches!(status.state.as_str(), "created" | "prepared")
}

fn draft_client_matches(
    status: &crate::signature::SenderEnvelopeStatus,
    email: &str,
    routing_order: u32,
) -> bool {
    let mut clients = status.signers.iter().filter(|signer| {
        signer
            .routing_order
            .as_deref()
            .and_then(|order| order.parse().ok())
            == Some(routing_order)
    });
    clients
        .next()
        .is_some_and(|signer| signer.email.eq_ignore_ascii_case(email))
        && clients.next().is_none()
}

async fn check_signature_readiness(
    ctx: &SendFlowContext<'_>,
    notation: &store::notations::Notation,
    current_state: Option<&StateName>,
    mode: SendMode,
) -> Result<(), WorkflowDriveError> {
    let state = current_state.map_or(notation.state.as_str(), StateName::as_str);
    if notation.is_counsel_preview() {
        return Err(WorkflowDriveError::SignatureStepRequired {
            state: "counsel preview".into(),
            next_step: "Publish the Draft and open a new Notation before requesting signature.",
        });
    }
    if mode == SendMode::Prepare && state == StateName::BEGIN {
        return Err(WorkflowDriveError::SignatureStepRequired {
            state: state.to_owned(),
            next_step:
                "Complete the questionnaire and approve the notation before preparing its envelope.",
        });
    }
    if notation.state == "lawyer_review" {
        match ctx
            .runtime
            .approval_progress(notation.id, notation.updated_at.timestamp_micros())
            .await?
        {
            Some(workflows::ApprovalProgress::Pending) => {
                return Err(WorkflowDriveError::DocumentNotReady(notation.id));
            }
            Some(workflows::ApprovalProgress::Failed) => {
                return Err(WorkflowDriveError::ApprovalRunFailed);
            }
            _ => {}
        }
    }
    if mode == SendMode::Prepare
        && (state == "lawyer_review" || state.starts_with("lawyer_review__"))
    {
        return Err(WorkflowDriveError::SignatureStepRequired {
            state: state.to_owned(),
            next_step: "Approve the notation before preparing its envelope.",
        });
    }
    Ok(())
}

async fn record_signature_draft(
    ctx: &SendFlowContext<'_>,
    notation_row: &store::notations::Notation,
    provider: &dyn crate::signature::SignatureProvider,
    existing: Option<crate::signature::SignatureRequestId>,
) -> Result<
    (
        crate::signature::SignatureRequestId,
        Option<SignatureRecipient>,
        bool,
    ),
    WorkflowDriveError,
> {
    let db = ctx.application_store;
    let storage = ctx.storage;
    let notation_id = notation_row.id;
    // Resolve the template + its clauses before advancing. The manifest's
    // recipients and placed signature fields are built from them below, and
    // the fee-clause gate reads them here: the walk parks at
    // `sent_for_signature__pending` once `pdf_persisted` fires, so a refusal
    // has to land before that transition rather than unwind it.
    let template_row = store::templates::find_by_id(db, notation_row.template_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let pinned_sha256 = notation_row
        .template_body_sha256
        .as_deref()
        .filter(|_| template_row.kind.as_deref() == Some(rules::kind::Kind::Declaration.as_str()));
    let raw_template_body =
        store::templates::body_pinned_to(db, storage, &template_row, pinned_sha256).await?;
    // An onboarding the client never signs is refused before anything else
    // about the document is checked (LAW-657).
    crate::retainer_walk::require_client_signature(
        template_row.kind.as_deref(),
        &template_row.code,
        &raw_template_body,
    )?;
    let clauses = store::notation_clauses::for_notation(db, notation_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;

    // A template that carries the custom-clause slot expects its terms to
    // arrive as clauses — for the engagement agreement that is the fee
    // basis, which NRPC 1.5(b) and Cal. B&P § 6148 require the client be
    // told in writing. `splice` substitutes the marker with whatever exists,
    // including nothing, so an empty slot renders cleanly and would dispatch
    // an agreement with no fee terms in it. Refuse instead.
    if raw_template_body.contains(store::notation_clauses::CUSTOM_CLAUSES_MARKER)
        && clauses.is_empty()
    {
        return Err(WorkflowDriveError::ClausesRequired(notation_id));
    }

    // Final documents only: the text the worker rendered from this context
    // carries nothing a person is still meant to complete. Signing anchors
    // (`{{client.signature}}`) are the provider's and pass.
    let template_body = store::notation_clauses::splice(&raw_template_body, &clauses);
    let (keys, answer_ctx) =
        crate::retainer_walk::build_answer_context(db, Some(storage), notation_id).await?;
    crate::retainer_walk::require_matter_page_bindings(&template_body, &keys)?;
    let substituted =
        crate::retainer_walk::substitute_template_body(&template_body, &keys, &answer_ctx);
    let unfinished = rules::final_document::scan(&substituted);
    if !unfinished.is_empty() {
        return Err(WorkflowDriveError::Unfinished(
            unfinished.iter().map(ToString::to_string).collect(),
        ));
    }

    // Fire the signature seam. Recipients follow the template's declared
    // signer set in order. The fields come from the same placeholder scan
    // the render expanded; `prepare_envelope` refuses the send unless the
    // stored PDF prints exactly these anchors.
    // The captive client's identity comes from the questionnaire answers
    // when present (the retainer asks `person__client`, exposing
    // `person__client.name`) and otherwise from the notation's bound
    // Person row — never hardcoded in the provider.
    let signature_fields = crate::signature_render::signature_fields(&substituted);

    let onboarding = template_row.kind.as_deref() == Some("onboarding");
    require_client_field(onboarding, &signature_fields)?;
    let set = signer_set(&template_row.code, &raw_template_body)?;
    let firm = resolve_firm_recipient(
        db,
        notation_row.project_id,
        provider,
        firm_routing_order(
            &set,
            signature_fields.is_empty(),
            signature_fields
                .iter()
                .any(|field| field.recipient_role == "firm"),
        ),
    )
    .await?;
    let editable = if let (true, Some(id)) = (onboarding, &existing) {
        let status = provider.sender_envelope_status(id).await?;
        editable_draft(&status).then_some(status)
    } else {
        None
    };
    if let Some(id) = existing.as_ref().filter(|_| editable.is_none()) {
        return Ok((id.clone(), firm, onboarding));
    }

    let client = store::persons::find_by_id(db, notation_row.person_id).await?;
    // `emailed` delivery → non-captive client (DocuSign emails the signing
    // link); anything else (`embedded`, the default) keeps the captive
    // embedded-signing recipient. Read off the notation so the single send
    // path serves both without a second route.
    let captive = notation_row.delivery != store::notations::DELIVERY_EMAILED;
    let entity_signers = notation_row
        .entity_role_signers()
        .map_err(|_| WorkflowDriveError::Db("invalid Entity Role signer snapshot".into()))?;
    let manifest = assemble_signature_manifest(
        notation_id,
        &signature_fields,
        &answer_ctx,
        captive,
        &set,
        RecipientIdentities {
            client: client.as_ref(),
            firm: firm.as_ref(),
            entity_signers: &entity_signers,
        },
    )?;
    if onboarding {
        check_onboarding_recipient(
            db,
            notation_row.project_id,
            &manifest,
            provider,
            editable.as_ref(),
        )
        .await?;
        if let Some(id) = existing {
            return Ok((id, firm, onboarding));
        }
    }

    let id = prepare_fresh_signature(ctx, provider, notation_row, &manifest, onboarding).await?;
    Ok((id, firm, onboarding))
}

async fn prepare_fresh_signature(
    ctx: &SendFlowContext<'_>,
    provider: &dyn SignatureProvider,
    notation: &store::notations::Notation,
    manifest: &crate::signature::SignatureManifest,
    onboarding: bool,
) -> Result<crate::signature::SignatureRequestId, WorkflowDriveError> {
    let notation_id = notation.id;
    // Send the same PDF the worker persisted for review.
    let pdf_bytes = ctx
        .storage
        .get(&store::notations::document_pdf_storage_key(notation_id))
        .await?
        .bytes;
    let id = if onboarding {
        provider
            .prepare_onboarding(notation_id, &pdf_bytes, manifest)
            .await?
    } else {
        provider
            .send_for_signature(notation_id, &pdf_bytes, manifest, SendMode::Prepare)
            .await?
    };
    if let (Some(account), Ok(envelope)) = (provider.account_uuid(), id.0.parse()) {
        use store::signatures::seal::{self, SignerBinding, SignerPlan};

        let mut signers = Vec::with_capacity(manifest.recipients.len());
        for recipient in &manifest.recipients {
            let bar_number = if recipient.role == "firm" {
                firm_signer_bar(ctx.application_store, notation.project_id, &recipient.email).await
            } else {
                None
            };
            signers.push(SignerBinding {
                role: recipient.role.clone(),
                mailbox: recipient.email.clone(),
                bar_number,
            });
        }
        seal::save(
            ctx.storage.as_ref(),
            notation_id,
            envelope,
            &SignerPlan { account, signers },
        )
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    }
    persist_signature_request_id(ctx.application_store, notation_id, &id.0).await?;
    Ok(id)
}

async fn check_onboarding_recipient(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    manifest: &crate::signature::SignatureManifest,
    provider: &dyn crate::signature::SignatureProvider,
    editable: Option<&crate::signature::SenderEnvelopeStatus>,
) -> Result<(), WorkflowDriveError> {
    let client = manifest
        .recipients
        .iter()
        .find(|recipient| recipient.role == "client")
        .ok_or(SignatureError::ClientIdentity)?;
    require_onboarding_mailbox(
        db,
        project_id,
        &client.email,
        provider.delivers_live_signatures(),
    )
    .await?;
    if editable
        .is_some_and(|status| !draft_client_matches(status, &client.email, client.routing_order))
    {
        return Err(SignatureError::ClientIdentity.into());
    }
    Ok(())
}

/// Warn early about a known placeholder while preserving draft and Project creation.
pub(crate) async fn client_signature_warning(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    email: &str,
) -> Option<&'static str> {
    matches!(
        require_onboarding_mailbox(db, project_id, email, true).await,
        Err(WorkflowDriveError::Signature(SignatureError::ClientIdentity))
    )
    .then_some("Before requesting signature, verify the client's personal email and ask an Admin to correct the Person record.")
}

pub(crate) async fn require_onboarding_mailbox(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    email: &str,
    live_account: bool,
) -> Result<(), WorkflowDriveError> {
    let (local, domain) = email
        .rsplit_once('@')
        .ok_or(SignatureError::ClientIdentity)?;
    if live_account && reserved_client_domain(domain) {
        return Err(SignatureError::ClientIdentity.into());
    }
    if !local.contains('+') {
        return Ok(());
    }
    let project = store::projects::find_by_id(db, project_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        .ok_or(SignatureError::ClientIdentity)?;
    let Some(firm) = project.firm_id else {
        return Ok(());
    };
    let approved = store::firms::find_by_id(db, firm)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        .and_then(|row| row.approved_email_domain);
    let brands = store::brands::for_firm(db, firm)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    if approved.is_some_and(|approved| approved.eq_ignore_ascii_case(domain))
        || store::brand_domains::DomainPolicy::from_brands(&brands).admits(email)
    {
        return Err(SignatureError::ClientIdentity.into());
    }
    Ok(())
}

fn reserved_client_domain(domain: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    let tld = domain.rsplit('.').next().unwrap_or_default();
    matches!(tld, "example" | "invalid" | "test" | "localhost")
        || ["example.com", "example.net", "example.org"]
            .iter()
            .any(|reserved| domain == *reserved || domain.ends_with(&format!(".{reserved}")))
}

/// Why a recorded envelope cannot supersede its onboarding notation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SupersedeRefusal {
    /// Navigator records no notation for the envelope.
    NotRecorded,
    /// The envelope's notation is not an onboarding.
    NotOnboarding,
    /// The envelope is still out for signature; void it first.
    StillOut,
    /// The client signed: the envelope is the matter's engagement.
    ClientSigned,
}

/// Mark the onboarding notation behind a recorded DocuSign envelope
/// superseded (LAW-559): a voided envelope, or a completed one whose pinned
/// Draft never collected the client's signature (N136). Returns the
/// notation and the instant it was superseded.
pub(crate) async fn supersede_onboarding_envelope(
    db: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    envelope_id: &str,
) -> Result<
    Result<(store::notations::Notation, chrono::DateTime<chrono::Utc>), SupersedeRefusal>,
    WorkflowDriveError,
> {
    use store::signatures::SignatureState;
    let db_error = |error: &dyn std::fmt::Display| WorkflowDriveError::Db(error.to_string());
    let Some(signature) = store::signatures::by_provider(
        db,
        store::signatures::SignatureProvider::DocuSign,
        envelope_id,
    )
    .await
    .map_err(|error| db_error(&error))?
    else {
        return Ok(Err(SupersedeRefusal::NotRecorded));
    };
    let Some(notation) = store::notations::find_by_id(db, signature.notation_id).await? else {
        return Ok(Err(SupersedeRefusal::NotRecorded));
    };
    let template = store::templates::find_by_id(db, notation.template_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation.id))?;
    if template.kind.as_deref() != Some("onboarding") {
        return Ok(Err(SupersedeRefusal::NotOnboarding));
    }
    match signature.state {
        SignatureState::Voided => {}
        SignatureState::Completed => {
            let body = store::templates::body_pinned_to(
                db,
                storage,
                &template,
                notation.template_body_sha256.as_deref(),
            )
            .await?;
            if crate::retainer_walk::require_client_signature(
                template.kind.as_deref(),
                &template.code,
                &body,
            )
            .is_ok()
            {
                return Ok(Err(SupersedeRefusal::ClientSigned));
            }
        }
        _ => return Ok(Err(SupersedeRefusal::StillOut)),
    }
    let at = store::notations::supersede(db, notation.id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation.id))?;
    Ok(Ok((notation, at)))
}

/// An onboarding whose rendered document places no field for the client —
/// its anchor sat in a branch the answers did not take — would go out for
/// the Firm alone (LAW-657).
fn require_client_field(
    onboarding: bool,
    fields: &[crate::signature::SignatureField],
) -> Result<(), WorkflowDriveError> {
    if onboarding && !fields.iter().any(|field| field.recipient_role == "client") {
        return Err(WorkflowDriveError::ClientSignerMissing(
            "renders no client signature field".into(),
        ));
    }
    Ok(())
}

fn firm_routing_order(set: &rules::SignerSet, no_fields: bool, firm_field: bool) -> Option<u32> {
    if no_fields && !set.explicit {
        return Some(1);
    }
    set.signers
        .iter()
        .find(|signer| signer.role == "firm" && (set.explicit || firm_field))
        .map(|signer| signer.routing_order)
}

pub(crate) async fn resolve_firm_recipient(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    provider: &dyn SignatureProvider,
    order: Option<u32>,
) -> Result<Option<SignatureRecipient>, WorkflowDriveError> {
    let Some(order) = order else { return Ok(None) };
    let dri = store::projects::lawyer_dri_people(db, project_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        .into_iter()
        .next();
    let configured = if dri.is_none() {
        let (name, email) = provider
            .configured_signer()
            .ok_or(SignatureError::FirmSigner)?;
        if name.trim().is_empty() {
            let person = store::persons::find_by_email_ci(db, email)
                .await?
                .filter(|person| person.role.is_lawyer_tier())
                .ok_or(SignatureError::FirmSigner)?;
            Some((person.name, person.email))
        } else {
            Some((name.to_owned(), email.to_owned()))
        }
    } else {
        None
    };
    let project = store::projects::find_by_id(db, project_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        .ok_or(SignatureError::FirmSigner)?;
    let mut trade_names = Vec::new();
    if let Some(brand) = store::brands::find_by_key(db, &project.brand)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
    {
        trade_names.push(brand.name);
        trade_names.extend(brand.legal_entity);
    }
    if let Some(firm_id) = project.firm_id {
        if let Some(firm) = store::firms::find_by_id(db, firm_id)
            .await
            .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        {
            trade_names.push(firm.name);
            if let Some(entity_id) = firm.entity_id {
                let entity = store::entities::find_by_id(db, entity_id)
                    .await
                    .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
                trade_names.extend(entity.map(|entity| entity.name));
            }
        }
        for brand in store::brands::for_firm(db, firm_id)
            .await
            .map_err(|error| WorkflowDriveError::Db(error.to_string()))?
        {
            trade_names.push(brand.name);
            trade_names.extend(brand.legal_entity);
        }
    }
    choose_firm_recipient(dri.as_ref(), configured, &trade_names, order)
        .map(Some)
        .map_err(Into::into)
}

/// Use the counsel of record for the same signing mailbox, or the credentials
/// of the lawyer who holds that mailbox. Preserve the number when the plan is saved.
pub(crate) async fn firm_signer_bar(
    db: &store::application_store::ApplicationStore,
    project: Uuid,
    mailbox: &str,
) -> Option<String> {
    if let Some(caption) = store::matter_captions::for_project(db, project)
        .await
        .ok()
        .flatten()
    {
        let counsel = caption.matter.counsel;
        if !counsel.pro_per
            && counsel.email.eq_ignore_ascii_case(mailbox)
            && !counsel.bar_number.trim().is_empty()
        {
            return Some(counsel.bar_number);
        }
    }

    let dri = store::projects::lawyer_dri_people(db, project)
        .await
        .ok()
        .unwrap_or_default()
        .into_iter()
        .find(|person| {
            person.email.eq_ignore_ascii_case(mailbox)
                || person
                    .attorney_email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(mailbox))
        });
    let person = match dri {
        Some(person) => person,
        None => store::persons::find_by_any_email(db, mailbox)
            .await
            .ok()
            .flatten()?,
    };
    if !person.role.is_lawyer_tier() {
        return None;
    }
    let credentials = store::credentials::for_person(db, person.id).await.ok()?;
    let mut numbers = Vec::new();
    for credential in credentials {
        if credential.status == "active" && !credential.license_number.trim().is_empty() {
            let number = match store::jurisdictions::find_by_id(db, credential.jurisdiction_id)
                .await
                .ok()
                .flatten()
            {
                Some(jurisdiction) => {
                    format!("{} {}", jurisdiction.code, credential.license_number)
                }
                None => credential.license_number,
            };
            numbers.push(number);
        }
    }
    numbers.sort();
    numbers.dedup();
    (!numbers.is_empty()).then(|| numbers.join(", "))
}

fn choose_firm_recipient(
    dri: Option<&store::persons::Person>,
    configured: Option<(String, String)>,
    trade_names: &[String],
    routing_order: u32,
) -> Result<SignatureRecipient, SignatureError> {
    let (name, email) = match dri {
        Some(person) if person.role.is_lawyer_tier() => (
            person.name.clone(),
            person
                .attorney_email
                .clone()
                .unwrap_or_else(|| person.email.clone()),
        ),
        Some(_) => return Err(SignatureError::FirmSigner),
        None => configured.ok_or(SignatureError::FirmSigner)?,
    };
    let normalized = |value: &str| {
        value
            .chars()
            .filter(|character| character.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let name_key = normalized(&name);
    if name_key.is_empty()
        || name.contains('@')
        || name.chars().any(char::is_control)
        || trade_names
            .iter()
            .any(|trade_name| normalized(trade_name) == name_key)
        || !store::deployment::is_signer_mailbox(&email)
    {
        return Err(SignatureError::FirmSigner);
    }
    Ok(SignatureRecipient {
        role: "firm".into(),
        name,
        email,
        routing_order,
        client_user_id: None,
    })
}

/// Whether the worker has rendered + persisted the notation's document
/// PDF — a cheap existence probe on [`store::notations::
/// document_pdf_storage_key`] (a metadata-only HEAD on GCS).
/// [`send_notation_for_signature`] gates on this before advancing the
/// workflow and sending the envelope, and `notation status` surfaces it
/// as `document_ready`, so a misconfigured worker that never wrote the
/// PDF is visible rather than an opaque 500 at send time.
pub(crate) async fn document_pdf_ready(
    storage: &dyn cloud::StorageService,
    notation_id: Uuid,
) -> Result<bool, cloud::StorageError> {
    storage
        .exists(&store::notations::document_pdf_storage_key(notation_id))
        .await
}

/// Assemble the signature manifest from the placed fields and the
/// template's declared signer set. Recipients fan out one per declared
/// role, in the set's routing order — declaration order unless the
/// template spells `routing_order` out. `client` resolves from
/// questionnaire answers or the bound Person; `firm` from the Project's
/// lawyer DRI or configured signing lawyer; other roles from declared `name`/`email`
/// answer-key bindings, falling back to `person__<role>.name` /
/// `.email`. Templates with no declared signers and no fields route only to
/// the Firm signer. Explicit signers require placed fields
/// and resolved identities.
///
/// Resolve the signer set for a template from the bytes the send path
/// loads.
///
/// A template stored with its frontmatter — a Project-scoped Draft's
/// persisted composition — parses directly. A **seeded** template's stored
/// body carries no frontmatter (`seed_templates` splits it off), so the
/// declarations recover from the bundled source the seed canonically
/// mirrors — the same recovery shape
/// `workflows::notation_session::questionnaire_definition_for` applies to
/// a seeded questionnaire. Without the recovery, an explicit signer set
/// would silently collapse into the implicit client/firm default at send
/// time for every seeded template that declares one.
///
/// `code` is the template's catalog code (`template_row.code`); only
/// frontmatter-less sources consult the bundled seed, so a Project-scoped
/// body that deliberately drops a `signers:` block keeps its (implicit)
/// choice.
pub(crate) fn signer_set_for_template(
    code: &str,
    stored_source: &str,
) -> Result<rules::SignerSet, String> {
    if rules::frontmatter::extract(stored_source).is_some() {
        return rules::signer_set(stored_source);
    }
    match store::seed::seeded_template_markdown(code) {
        Some(bundled) => rules::signer_set(bundled),
        None => rules::signer_set(stored_source),
    }
}

fn signer_set(code: &str, source: &str) -> Result<rules::SignerSet, WorkflowDriveError> {
    signer_set_for_template(code, source)
        .map_err(|message| WorkflowDriveError::UnresolvedSigner { role: message })
}

#[cfg(test)]
pub(crate) fn build_signature_manifest(
    notation_id: Uuid,
    fields: &[crate::signature::SignatureField],
    ctx: &BTreeMap<String, String>,
    client: Option<&store::persons::Person>,
    captive: bool,
    template_code: &str,
    template_source: &str,
) -> Result<crate::signature::SignatureManifest, WorkflowDriveError> {
    let set = signer_set(template_code, template_source)?;
    let firm = set
        .signers
        .iter()
        .find(|signer| signer.role == "firm")
        .map(|signer| SignatureRecipient {
            role: "firm".into(),
            name: "Example Signing Lawyer".into(),
            email: "firm-signer@example.com".into(),
            routing_order: signer.routing_order,
            client_user_id: None,
        });
    assemble_signature_manifest(
        notation_id,
        fields,
        ctx,
        captive,
        &set,
        RecipientIdentities {
            client,
            firm: firm.as_ref(),
            entity_signers: &[],
        },
    )
}

#[derive(Clone, Copy)]
struct RecipientIdentities<'a> {
    client: Option<&'a store::persons::Person>,
    firm: Option<&'a SignatureRecipient>,
    entity_signers: &'a [store::notations::EntityRoleSigner],
}

fn assemble_signature_manifest(
    notation_id: Uuid,
    fields: &[crate::signature::SignatureField],
    ctx: &BTreeMap<String, String>,
    captive: bool,
    set: &rules::SignerSet,
    identities: RecipientIdentities<'_>,
) -> Result<crate::signature::SignatureManifest, WorkflowDriveError> {
    use crate::signature::{SignatureManifest, SignatureRecipient};
    let RecipientIdentities {
        client,
        firm,
        entity_signers,
    } = identities;
    if fields.is_empty() && !set.explicit {
        return Ok(SignatureManifest {
            recipients: firm.cloned().into_iter().collect(),
            fields: Vec::new(),
        });
    }
    let role_present = |role: &str| fields.iter().any(|f| f.recipient_role == role);
    let answered = |key: &str| signer_answer(ctx, key);

    let mut recipients = Vec::new();
    for signer in &set.signers {
        let role = signer.role.as_str();
        if !role_present(role) {
            if set.explicit {
                return Err(WorkflowDriveError::UnresolvedSigner {
                    role: role.to_string(),
                });
            }
            continue;
        }
        let (name, email, client_user_id) = match role {
            // Shared with the view path so the triple sent and the triple
            // replayed cannot drift — see
            // [`crate::retainer_walk::resolve_client_recipient`].
            "client" => {
                let c = crate::retainer_walk::resolve_client_recipient(
                    notation_id,
                    ctx,
                    client,
                    captive,
                );
                if (!c.email.is_empty() && !store::deployment::is_signer_mailbox(&c.email))
                    || client.is_some_and(|person| !person.email.eq_ignore_ascii_case(&c.email))
                    || firm.is_some_and(|signer| signer.email.eq_ignore_ascii_case(&c.email))
                {
                    return Err(SignatureError::ClientIdentity.into());
                }
                (c.name, c.email, c.client_user_id)
            }
            "firm" => {
                recipients.push(firm.cloned().ok_or(SignatureError::FirmSigner)?);
                continue;
            }
            role if signer.entity_state.is_some() => {
                let pinned = entity_signers
                    .iter()
                    .find(|entry| {
                        entry.role == role
                            && Some(entry.entity_state.as_str()) == signer.entity_state.as_deref()
                    })
                    .ok_or_else(|| WorkflowDriveError::UnresolvedSigner {
                        role: role.to_string(),
                    })?;
                (pinned.name.clone(), pinned.email.clone(), None)
            }
            other => {
                // The template's declared bindings win; the person-state
                // defaults back them up. Non-client roles are always
                // emailed (validation refuses anything else), so there is
                // no embedded view to mint for them.
                let default_name = format!("person__{other}.name");
                let default_email = format!("person__{other}.email");
                let name_key = signer.name.as_deref().unwrap_or(&default_name);
                let email_key = signer.email.as_deref().unwrap_or(&default_email);
                (
                    answered(name_key).unwrap_or_default(),
                    answered(email_key).unwrap_or_default(),
                    None,
                )
            }
        };
        if name.is_empty() || email.is_empty() {
            return Err(WorkflowDriveError::UnresolvedSigner {
                role: role.to_string(),
            });
        }
        recipients.push(SignatureRecipient {
            role: role.to_string(),
            email,
            name,
            routing_order: signer.routing_order,
            client_user_id,
        });
    }
    Ok(crate::signature::SignatureManifest {
        recipients,
        fields: fields.to_vec(),
    })
}

/// Resolve a scalar binding or a field in an ordered People answer.
fn signer_answer(ctx: &BTreeMap<String, String>, key: &str) -> Option<String> {
    if let Some(value) = ctx.get(key) {
        return (!value.trim().is_empty()).then(|| value.trim().to_owned());
    }
    let (state, row, field) = rules::f107::people_signer_binding(key)?;
    let rows: serde_json::Value = serde_json::from_str(ctx.get(state)?).ok()?;
    let value = rows.get(row)?.get(field)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Record the e-signature provider's request id in `signatures` so a
/// later completion webhook can resolve its callback by `(provider,
/// provider_id)`. See [`crate::esignature_webhook`].
async fn persist_signature_request_id(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
    request_id: &str,
) -> Result<(), store::signatures::SignatureError> {
    store::signatures::record_request(
        application_store,
        notation_id,
        store::signatures::SignatureProvider::DocuSign,
        request_id,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_entity_role_uses_one_frozen_identity_for_its_caption_and_recipient() {
        let template = "---\nsigners:\n  - role: manager\n    delivery: emailed\n    from: entity_role\n    of: entity__company\nquestionnaire:\n  entity__company: {}\n---\n";
        let set = rules::signer_set(template).unwrap();
        let signer = store::notations::EntityRoleSigner {
            role: "manager".into(),
            entity_state: "entity__company".into(),
            entity_id: uuid::Uuid::from_u128(1),
            entity_name: "Example Holdings LLC".into(),
            person_id: uuid::Uuid::from_u128(2),
            name: "Synthetic Manager".into(),
            email: "manager@example.invalid".into(),
        };
        let pins = [signer];
        let (source, fields) = crate::signature_render::expand_signatures_for_recipients(
            "{{manager.signature}}",
            None,
            &pins,
        );
        assert!(source.contains("#navigator-signature-caption[Synthetic Manager]"));
        assert_eq!(fields[0].anchor, "nlsig-manager-signature-1");
        let assemble = |pins: &[store::notations::EntityRoleSigner]| {
            super::assemble_signature_manifest(
                uuid::Uuid::from_u128(3),
                &fields,
                &std::collections::BTreeMap::from([
                    ("person__manager.name".into(), "Synthetic Other".into()),
                    (
                        "person__manager.email".into(),
                        "other@example.invalid".into(),
                    ),
                ]),
                false,
                &set,
                super::RecipientIdentities {
                    client: None,
                    firm: None,
                    entity_signers: pins,
                },
            )
        };
        let manifest = assemble(&pins).unwrap();
        assert_eq!(manifest.recipients[0].email, "manager@example.invalid");
        assert!(assemble(&[]).is_err());
    }

    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn an_onboarding_without_a_rendered_client_field_is_refused() {
        let field = |role: &str| crate::signature::SignatureField {
            recipient_role: role.into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: format!("nlsig-{role}-signature-1"),
        };
        assert!(matches!(
            require_client_field(true, &[field("firm")]),
            Err(WorkflowDriveError::ClientSignerMissing(_))
        ));
        assert!(require_client_field(true, &[field("firm"), field("client")]).is_ok());
        assert!(require_client_field(false, &[field("firm")]).is_ok());
    }

    /// A bound Person carrying a distinct name/email, so a fixture can tell
    /// the answered value apart from the Person-row fallback.
    fn person_named(name: &str, email: &str) -> store::persons::Person {
        store::persons::Person {
            id: Uuid::now_v7(),
            name: name.to_string(),
            given_name: None,
            family_name: None,
            middle_name: None,
            email: email.to_string(),
            oidc_subject: None,
            microsoft_subject: None,
            apple_subject: None,
            role: store::persons::Role::Client,
            title: None,
            phone: None,
            accounting_contact_id: None,
            profile_image_url: None,
            linkedin_url: None,
            email_confirmed: false,
            attorney_email: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_firm_signer_is_named_at_the_lawyers_attorney_email_when_set() {
        let mut lawyer = person_named("Example Counsel", "sign-in@example.test");
        lawyer.role = store::persons::Role::Lawyer;
        let signer = |lawyer: &store::persons::Person| {
            choose_firm_recipient(Some(lawyer), None, &[], 2)
                .unwrap()
                .email
        };
        assert_eq!(signer(&lawyer), "sign-in@example.test");
        lawyer.attorney_email = Some("counsel@firm.example.test".into());
        assert_eq!(signer(&lawyer), "counsel@firm.example.test");
    }

    fn client_signature_field() -> crate::signature::SignatureField {
        crate::signature::SignatureField {
            recipient_role: "client".into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: "{{client.signature}}".into(),
        }
    }

    fn assignor_signature_field() -> crate::signature::SignatureField {
        crate::signature::SignatureField {
            recipient_role: "confirming_assignor".into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: "{{confirming_assignor.signature}}".into(),
        }
    }

    fn firm_signature_field() -> crate::signature::SignatureField {
        crate::signature::SignatureField {
            recipient_role: "firm".into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: "{{firm.signature}}".into(),
        }
    }

    fn three_party_template() -> &'static str {
        "---\nsigners:\n  - client\n  - role: firm\n    delivery: emailed\n  - role: \
         confirming_assignor\n    delivery: emailed\n---\n"
    }

    fn employee_signature_field() -> crate::signature::SignatureField {
        crate::signature::SignatureField {
            recipient_role: "employee".into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: "{{employee.signature}}".into(),
        }
    }

    #[test]
    fn a_conflicting_questionnaire_address_requires_client_identity_review() {
        let client = person_named("Example Client", "client@example.com");
        let ctx = BTreeMap::from([("person__client.email".into(), "other@example.com".into())]);
        assert!(matches!(
            build_signature_manifest(
                Uuid::now_v7(),
                &[client_signature_field()],
                &ctx,
                Some(&client),
                true,
                "",
                ""
            ),
            Err(WorkflowDriveError::Signature(
                SignatureError::ClientIdentity
            ))
        ));
    }

    #[test]
    fn an_unresolved_client_mailbox_requires_identity_review() {
        let client = person_named("Synthetic Client", "client@localhost");
        assert!(matches!(
            build_signature_manifest(
                Uuid::now_v7(),
                &[client_signature_field()],
                &BTreeMap::new(),
                Some(&client),
                false,
                "synthetic",
                "---\nsigners:\n  - client\n---\n"
            ),
            Err(WorkflowDriveError::Signature(
                SignatureError::ClientIdentity
            ))
        ));
    }

    #[test]
    fn live_client_mailbox_review_recognizes_reserved_domains() {
        for domain in [
            "EXAMPLE.COM",
            "contact.example.org",
            "firm.example.test",
            "demo.invalid",
        ] {
            assert!(reserved_client_domain(domain), "{domain}");
        }
        assert!(!reserved_client_domain("customer.example-dev"));
    }

    #[test]
    fn signature_manifest_prefers_answered_client_name_over_person_row() {
        // The migration renamed the client-identity state to
        // `person__client`, whose `.name`/`.email` fields land in the render
        // context. The manifest must read those — not the removed
        // `custom_text__client_*` keys — so the questionnaire-confirmed
        // legal name reaches the DocuSign recipient. In production the bound
        // Person is created with `name = <email>` until the questionnaire
        // fills it, so a fallback silently signs the client under their
        // email address. The fixture name differs from the answer to prove
        // the answered value wins.
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "person__client.email".to_string(),
                "libra@example.com".to_string(),
            ),
        ]);
        let client = person_named("libra@example.com", "libra@example.com");
        let fields = [client_signature_field()];

        let manifest =
            build_signature_manifest(Uuid::now_v7(), &fields, &ctx, Some(&client), true, "", "")
                .expect("client identity resolves from answers");

        let recipient = manifest
            .recipients
            .iter()
            .find(|r| r.role == "client")
            .expect("client recipient present");
        assert_eq!(recipient.name, "Libra Prime");
        assert_eq!(recipient.email, "libra@example.com");
    }

    #[test]
    fn signature_manifest_falls_back_to_person_row_when_unanswered() {
        // The trust questionnaire never captures an email and other flows
        // capture it out-of-band, so with no `person__client.*` in context
        // the recipient resolves from the bound Person row.
        let ctx = BTreeMap::new();
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [client_signature_field()];

        let manifest =
            build_signature_manifest(Uuid::now_v7(), &fields, &ctx, Some(&client), true, "", "")
                .expect("client identity resolves from the Person row");

        let recipient = manifest
            .recipients
            .iter()
            .find(|r| r.role == "client")
            .expect("client recipient present");
        assert_eq!(recipient.name, "Libra Prime");
        assert_eq!(recipient.email, "libra@example.com");
    }

    #[test]
    fn signature_manifest_fans_out_declared_roles_in_declaration_order() {
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "person__client.email".to_string(),
                "libra@example.com".to_string(),
            ),
            (
                "person__confirming_assignor.name".to_string(),
                "Pat Assignor".to_string(),
            ),
            (
                "person__confirming_assignor.email".to_string(),
                "assignor@example.com".to_string(),
            ),
        ]);
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [
            client_signature_field(),
            firm_signature_field(),
            assignor_signature_field(),
        ];

        let manifest = build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &ctx,
            Some(&client),
            true,
            "",
            three_party_template(),
        )
        .expect("every declared role is resolved");

        let roles: Vec<&str> = manifest
            .recipients
            .iter()
            .map(|r| r.role.as_str())
            .collect();
        assert_eq!(roles, ["client", "firm", "confirming_assignor"]);
        assert_eq!(manifest.recipients[0].routing_order, 1);
        assert_eq!(manifest.recipients[1].routing_order, 2);
        assert_eq!(manifest.recipients[2].routing_order, 3);
        assert_eq!(manifest.recipients[2].email, "assignor@example.com");
        assert_eq!(manifest.recipients[2].name, "Pat Assignor");
    }

    /// A provider recipient event names its recipient by the id the
    /// manifest sent, so reading it back must land on the same declared
    /// role the manifest assigned that routing order.
    #[test]
    fn a_recipient_id_reads_back_as_the_role_the_manifest_sent_it_to() {
        let ctx = BTreeMap::from([
            (
                "person__confirming_assignor.name".to_string(),
                "Pat Assignor".to_string(),
            ),
            (
                "person__confirming_assignor.email".to_string(),
                "assignor@example.com".to_string(),
            ),
        ]);
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [
            client_signature_field(),
            firm_signature_field(),
            assignor_signature_field(),
        ];
        let manifest = build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &ctx,
            Some(&client),
            true,
            "",
            three_party_template(),
        )
        .expect("every declared role is resolved");
        for recipient in &manifest.recipients {
            assert_eq!(
                crate::retainer_walk::signer_role_for_recipient(
                    three_party_template(),
                    &recipient.routing_order.to_string()
                )
                .as_deref(),
                Some(recipient.role.as_str()),
            );
        }

        // No `signers:` key: the implicit client-then-firm default.
        assert_eq!(
            crate::retainer_walk::signer_role_for_recipient("no front matter", "1").as_deref(),
            Some("client")
        );
        assert_eq!(
            crate::retainer_walk::signer_role_for_recipient("no front matter", "2").as_deref(),
            Some("firm")
        );
        for unknown in ["0", "3", "", "client"] {
            assert_eq!(
                crate::retainer_walk::signer_role_for_recipient("no front matter", unknown),
                None,
                "{unknown:?} names no declared signer"
            );
        }
    }

    #[test]
    fn signature_manifest_refuses_an_unresolved_declared_role() {
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "person__client.email".to_string(),
                "libra@example.com".to_string(),
            ),
        ]);
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [
            client_signature_field(),
            firm_signature_field(),
            assignor_signature_field(),
        ];

        let err = build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &ctx,
            Some(&client),
            true,
            "",
            three_party_template(),
        )
        .expect_err("confirming_assignor has no name or email");
        let message = err.to_string();
        assert!(
            message.contains("confirming_assignor"),
            "refusal must name the unresolved role: {message}"
        );
    }

    /// The template owns the envelope's shape: declared routing orders
    /// reorder recipients (the employee signs before the client
    /// countersigns, whatever the list order), a declared `email:` binding
    /// resolves from its questionnaire answer key, and the delivery default
    /// holds — the client signs embedded only on an embedded notation,
    /// every other declared role is emailed (no embedded view exists to
    /// serve them).
    #[test]
    fn signature_manifest_builds_from_the_declarations() {
        let template = "---\nquestionnaire:\n  BEGIN:\n    _: person__client\n  \
             person__client:\n    _: END\n  END: {{}}\n  custom_text__employee_email: {{}}\nsigners:\n  - \
             role: client\n    routing_order: 2\n  - role: employee\n    delivery: emailed\n    \
             routing_order: 1\n    email: custom_text__employee_email\n---\n";
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "person__client.email".to_string(),
                "libra@example.com".to_string(),
            ),
            (
                "person__employee.name".to_string(),
                "Pat Employee".to_string(),
            ),
            (
                "custom_text__employee_email".to_string(),
                "pat@example.com".to_string(),
            ),
        ]);
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [employee_signature_field(), client_signature_field()];

        let manifest = build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &ctx,
            Some(&client),
            true,
            "",
            template,
        )
        .expect("every declared role resolves");

        let roles: Vec<&str> = manifest
            .recipients
            .iter()
            .map(|r| r.role.as_str())
            .collect();
        assert_eq!(roles, ["employee", "client"], "declared routing order wins");
        assert_eq!(manifest.recipients[0].routing_order, 1);
        assert_eq!(manifest.recipients[1].routing_order, 2);
        // The employee's email came from the declared binding, not a
        // `person__employee.email` default the questionnaire never answers.
        assert_eq!(manifest.recipients[0].email, "pat@example.com");
        assert_eq!(manifest.recipients[0].client_user_id, None);
        // Embedded notation: the client keeps the captive ceremony.
        assert!(manifest.recipients[1].client_user_id.is_some());
    }

    fn mutual_nda_answers() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("entity__company.name".into(), "Example Research LLC".into()),
            ("entity__other_party.name".into(), "Jordan Example".into()),
            (
                "custom_datetime__effective_date".into(),
                "2026-01-01".into(),
            ),
            (
                "custom_text__business_purpose".into(),
                "a software prototype".into(),
            ),
            ("custom_text__business_term".into(), "one year".into()),
            (
                "custom_text__business_survival".into(),
                "three years".into(),
            ),
            ("jurisdiction__law".into(), "Nevada".into()),
            ("jurisdiction__seat".into(), "Reno, Nevada".into()),
            (
                "people__notices".into(),
                serde_json::json!([
                    {"name": "Avery Example", "email": "avery@example.com"},
                    {"name": "Jordan Example", "email": "jordan@example.com"},
                ])
                .to_string(),
            ),
            (
                "people__signatories".into(),
                serde_json::json!([
                    {"name": "Avery Example", "email": "avery@example.com"},
                    {"name": "Jordan Example", "email": "jordan@example.com"},
                ])
                .to_string(),
            ),
        ])
    }

    #[tokio::test]
    async fn shared_mutual_nda_prepares_two_signers_without_dispatch() {
        let template =
            store::seed::seeded_template_markdown("mutual_nda").expect("shared template");
        let composed = rules::clauses::compile(template).expect("shared clauses resolve");
        let answers = mutual_nda_answers();
        let typst = crate::retainer_walk::typst_body_from_template(
            &composed,
            &answers,
            &answers,
            Some("agreement"),
        );
        let (typst, fields) = crate::signature_render::expand_signatures(&typst);
        assert!(!typst.contains("{{"), "all NDA placeholders are filled");
        let pdf = pdf::render(&typst).expect("the NDA renders");
        let manifest = build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &answers,
            None,
            true,
            "mutual_nda",
            "",
        )
        .expect("both named signers resolve without Project participation");

        assert!(build_signature_manifest(
            Uuid::now_v7(),
            &fields,
            &BTreeMap::new(),
            None,
            true,
            "mutual_nda",
            "",
        )
        .is_err());
        assert!(build_signature_manifest(
            Uuid::now_v7(),
            &[],
            &answers,
            None,
            true,
            "mutual_nda",
            "",
        )
        .is_err());
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/example/envelopes"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "envelopeId": "draft-nda",
                "status": "created"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let provider = crate::signature::DocuSignSignatureProvider::new(
            server.uri(),
            "example",
            "test-token",
            "sender@example.com",
            "Sender",
        );
        let id = crate::signature::SignatureProvider::send_for_signature(
            &provider,
            Uuid::now_v7(),
            &pdf,
            &manifest,
            super::SendMode::Prepare,
        )
        .await
        .expect("DocuSign draft prepares");
        assert_eq!(id.0, "draft-nda");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["status"], "created");
        let signers = body["recipients"]["signers"].as_array().unwrap();
        assert_eq!(signers.len(), 2);
        for (email, signer) in ["avery@example.com", "jordan@example.com"]
            .into_iter()
            .zip(signers)
        {
            assert_eq!(signer["email"], email);
            assert!(signer["clientUserId"].is_null());
            assert_eq!(signer["tabs"]["signHereTabs"].as_array().unwrap().len(), 1);
            assert_eq!(
                signer["tabs"]["dateSignedTabs"].as_array().unwrap().len(),
                1
            );
        }
    }

    /// The client's embedded posture is the notation's, not the manifest
    /// builder's: on an emailed notation the same template sends the client
    /// a link instead, so the view path and the envelope cannot disagree.
    #[test]
    fn signature_manifest_keeps_the_client_delivery_on_the_notation_row() {
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "person__client.email".to_string(),
                "libra@example.com".to_string(),
            ),
        ]);
        let client = person_named("Libra Prime", "libra@example.com");
        let fields = [client_signature_field(), firm_signature_field()];

        let manifest =
            build_signature_manifest(Uuid::now_v7(), &fields, &ctx, Some(&client), false, "", "")
                .expect("the default set resolves");

        let client_recipient = manifest
            .recipients
            .iter()
            .find(|r| r.role == "client")
            .expect("client recipient present");
        assert_eq!(
            client_recipient.client_user_id, None,
            "emailed notation, emailed client"
        );
        let firm_recipient = manifest
            .recipients
            .iter()
            .find(|r| r.role == "firm")
            .expect("firm recipient present");
        assert_eq!(firm_recipient.client_user_id, None);
    }

    #[test]
    fn prepare_mode_creates_a_distinct_envelope_kind() {
        // A prepare is not a send: the flow treats the modes differently
        // (prepare never fires `pdf_persisted`), so the values must stay
        // distinct and the mode must survive the provider call boundary.
        assert_ne!(SendMode::Prepare, SendMode::Send);
    }
}
