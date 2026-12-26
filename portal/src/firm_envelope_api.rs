//! `/app/api/envelopes/{envelope_id}` (LAW-501, LAW-430): read or void one
//! envelope in the caller's Firm DocuSign account by its ID, whether or not
//! a Project records it — an envelope sent from the DocuSign web app
//! included.
//!
//! The scope is Firm-wide: an Admin or Lawyer of a Firm with DocuSign
//! configured holds `firm_envelopes`, as a seat in that account would. A
//! read never registers, files, or advances anything. Its `navigator` block
//! says which Project records or matches the envelope, naming the Project
//! only to a caller with firm-side access to it, or why it matches none.
use super::{participates_as_firm, ApiError, ApiState, LawyerSession};
use crate::signature::{DocuSignSignatureProvider, ExternalEnvelope};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use store::firm_capability::FirmCapability;
use uuid::Uuid;

async fn administration_provider(
    state: &ApiState,
    session: &crate::SessionData,
    firm: Uuid,
) -> Result<DocuSignSignatureProvider, ApiError> {
    use crate::signature::SignatureError;
    if session.scope.is_some() || session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    super::require_firm_administration(&state.application_store, session, firm).await?;
    state
        .signature_provider
        .for_firm(&state.application_store, firm)
        .await
        .map_err(ApiError::SignatureUnavailable)?
        .ok_or_else(|| {
            ApiError::SignatureUnavailable(SignatureError::Connection(
                "the Firm has no connection".into(),
            ))
        })
}

fn expected_connect_endpoint(base: Option<&str>, firm: Uuid) -> Option<String> {
    let mut url = reqwest::Url::parse(base?).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_path(&format!("/webhook/esignature/firm/{firm}"));
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

pub(super) async fn connect_health(
    State(state): State<ApiState>,
    super::AdminSession(session): super::AdminSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    use crate::signature_adoption::internal;
    use store::{docusign_completion as journal, postgres::PostgresDb};

    let provider = administration_provider(&state, &session, firm).await?;
    let account = provider.account_id().parse().map_err(internal)?;
    let pg = PostgresDb::application().await.map_err(internal)?;
    let now = chrono::Utc::now();
    let health = provider
        .connect_health(now)
        .await
        .map_err(ApiError::SignatureUnavailable)?;
    let received = journal::last_connect_received(&pg, firm, account)
        .await
        .map_err(internal)?;
    Ok(Json(json!({
        "checked_at": now,
        "expected_endpoint_url": expected_connect_endpoint(state.canonical_base_url.as_deref(), firm),
        "active": health.active,
        "require_acknowledgement": health.require_acknowledgement,
        "logging_enabled": health.logging_enabled,
        "recent_failures": health.recent_failures,
        "last_received_at": received,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub(super) struct CompletionWindow {
    from: chrono::DateTime<chrono::Utc>,
    through: chrono::DateTime<chrono::Utc>,
}

impl CompletionWindow {
    fn valid(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.from < self.through
            && self.through <= now
            && self.through - self.from <= chrono::Duration::days(31)
    }
}

pub(super) async fn reconcile_completions(
    State(state): State<ApiState>,
    super::AdminSession(session): super::AdminSession,
    Path(firm): Path<Uuid>,
    Json(window): Json<CompletionWindow>,
) -> Result<Response, ApiError> {
    use crate::signature_adoption::internal;
    use store::postgres::PostgresDb;

    let provider = administration_provider(&state, &session, firm).await?;
    if !window.valid(chrono::Utc::now()) {
        return Ok(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_window",
            "Supply an ordered UTC date range of at most 31 days ending at or before now.",
        ));
    }
    if !crate::docusign_completion::unique_account(
        &state.application_store,
        state.signature_provider.as_ref(),
        firm,
        provider.account_id(),
    )
    .await
    .map_err(internal)?
    {
        return Ok(refusal(
            StatusCode::CONFLICT,
            "shared_docusign_account",
            "Connect this DocuSign account to a single Firm before reconciling.",
        ));
    }
    let pg = PostgresDb::application().await.map_err(internal)?;
    let (listed, queued) = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        crate::docusign_completion::queue_window(&pg, firm, &provider, window.from, window.through),
    )
    .await
    .map_err(|_| ApiError::SignatureUnavailable(crate::signature::SignatureError::Unreachable))?
    .map_err(
        |error| match error.downcast::<crate::signature::SignatureError>() {
            Ok(provider) => ApiError::SignatureUnavailable(provider),
            Err(error) => internal(error),
        },
    )?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"listed": listed, "queued": queued})),
    )
        .into_response())
}

#[derive(Deserialize, Default)]
pub(super) struct SyncContactsRequest {
    #[serde(default)]
    dry_run: bool,
}

pub(super) async fn sync_contacts(
    State(state): State<ApiState>,
    super::AdminSession(session): super::AdminSession,
    Path(firm): Path<Uuid>,
    Json(body): Json<SyncContactsRequest>,
) -> Result<Response, ApiError> {
    use crate::signature_adoption::internal;
    use store::{docusign_contacts, postgres::PostgresDb};

    let provider = administration_provider(&state, &session, firm).await?;
    if !crate::docusign_completion::unique_account(
        &state.application_store,
        state.signature_provider.as_ref(),
        firm,
        provider.account_id(),
    )
    .await
    .map_err(internal)?
    {
        return Ok(refusal(
            StatusCode::CONFLICT,
            "shared_docusign_account",
            "Connect this DocuSign account to a single Firm before syncing contacts.",
        ));
    }
    let pg = PostgresDb::application().await.map_err(internal)?;
    let report = docusign_contacts::sync_firm_contacts(
        &pg,
        firm,
        provider.account_id(),
        &provider,
        body.dry_run,
    )
    .await
    .map_err(|error| match error {
        docusign_contacts::DocuSignContactsError::Provider(msg)
        | docusign_contacts::DocuSignContactsError::ReplyLost(msg) => {
            ApiError::SignatureUnavailable(crate::signature::SignatureError::Provider(msg))
        }
        docusign_contacts::DocuSignContactsError::Db(msg) => internal(msg),
    })?;
    Ok((StatusCode::OK, Json(report)).into_response())
}

/// DocuSign's limit on `voidedReason`.
const VOID_REASON_MAX: usize = 200;

pub(super) async fn read(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(envelope_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    use crate::signature_adoption::internal;
    let (firm, provider, envelope) = match locate(&state, &lawyer, envelope_id).await? {
        Ok(found) => found,
        Err(refusal) => return Ok(refusal),
    };
    let db = &state.application_store;
    let (notation, project) =
        envelope_matter(&state, firm, &provider, &envelope, envelope_id).await?;
    // Security review S8: an envelope on a matter the caller is not on is
    // not theirs to read (its signers name the matter's people).
    let (code, reason) = match project {
        Ok(id) if participates_as_firm(&state, &lawyer, id).await => (
            store::projects::find_by_id(db, id)
                .await
                .map_err(internal)?
                .map(|project| project.code),
            None,
        ),
        Ok(_) => return Err(ApiError::NotFound),
        Err(reason) => (None, Some(reason)),
    };
    let visible = code.is_some();
    let mut body = crate::signature_status::project_envelope_json(
        db,
        &state.storage,
        notation.as_ref().filter(|_| visible),
        &envelope,
    )
    .await
    .map_err(internal)?;
    body["navigator"] = json!({
        "recorded": notation.is_some(),
        "project": code,
        "notation_id": notation.filter(|_| visible).map(|notation| notation.id),
        "reason": reason,
    });
    Ok(Json(body).into_response())
}

#[derive(Deserialize)]
pub(super) struct VoidRequest {
    reason: String,
}

/// Void a sent envelope, or move a held draft to DocuSign's recycle bin.
pub(super) async fn void(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(envelope_id): Path<Uuid>,
    Json(input): Json<VoidRequest>,
) -> Result<Response, ApiError> {
    use crate::signature_adoption::internal;
    use store::project_envelopes;

    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > VOID_REASON_MAX {
        return Ok(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "void_reason",
            &format!("Give a reason of 1 to {VOID_REASON_MAX} characters; DocuSign shows it to the recipients"),
        ));
    }
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(internal)?;
    let lane = store::notation_machine_state::acquire_lane(&pg, envelope_id)
        .await
        .map_err(internal)?;
    let (firm, provider, mut envelope) = match locate(&state, &lawyer, envelope_id).await? {
        Ok(found) => found,
        Err(refusal) => return Ok(refusal),
    };
    let account = provider.account_id().parse().map_err(internal)?;
    let saved = project_envelopes::for_account(&pg, firm, account, envelope_id)
        .await
        .map_err(internal)?;
    let project = match saved.as_ref() {
        Some((project, _)) => Some(*project),
        None => envelope_matter(&state, firm, &provider, &envelope, envelope_id)
            .await?
            .1
            .ok(),
    };
    // Only someone on the envelope's identified Project may void it.
    if let Some(project) = project {
        if !participates_as_firm(&state, &lawyer, project).await {
            return Err(ApiError::NotFound);
        }
    }
    let saved_status = saved.as_ref().map(|(_, record)| record.status.as_str());
    let (status, observe) = match (envelope.status.as_str(), saved_status) {
        ("voided", _) => ("voided", true),
        ("created" | "deleted", Some("deleted")) => ("deleted", false),
        ("sent" | "delivered" | "correct", Some("voided")) => ("voided", false),
        ("created", _) => {
            provider.delete_draft(envelope_id).await.map_err(ApiError::SignatureUnavailable)?;
            ("deleted", true)
        }
        ("sent" | "delivered" | "correct", _) => {
            provider.void_envelope(envelope_id, reason).await.map_err(ApiError::SignatureUnavailable)?;
            envelope.voided_reason = Some(reason.to_owned());
            ("voided", true)
        }
        (status, _) => {
            return Ok(refusal(
                StatusCode::CONFLICT,
                "envelope_closed",
                &format!("Envelope {envelope_id} is {status}; only a draft or an envelope out for signature can be voided"),
            ))
        }
    };
    if let Some(project) = project.filter(|_| observe) {
        envelope.status = status.to_owned();
        project_envelopes::observe(&pg, firm, account, project, chrono::Utc::now(), &envelope)
            .await
            .map_err(internal)?;
    }
    // Record the void on the Notation that holds the envelope, superseding
    // an onboarding notation so the matter can open its replacement.
    store::signatures::stamp_voided(
        &state.application_store,
        store::signatures::SignatureProvider::DocuSign,
        &envelope_id.to_string(),
    )
    .await
    .map_err(internal)?;
    lane.commit().await.map_err(internal)?;
    Ok(Json(json!({"envelopeId": envelope_id, "status": status})).into_response())
}

/// Mark the onboarding notation behind a recorded envelope superseded
/// (LAW-559), freeing the matter for a new onboarding notation. A voided
/// envelope qualifies, and so does a completed one whose Draft never
/// collected the client's signature. DocuSign is not called.
pub(super) async fn supersede(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(envelope_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    use crate::signature_flow::SupersedeRefusal as Refusal;
    let db = &state.application_store;
    if let Some(signature) = store::signatures::by_provider(
        db,
        store::signatures::SignatureProvider::DocuSign,
        &envelope_id.to_string(),
    )
    .await
    .map_err(crate::signature_adoption::internal)?
    {
        let notation = store::notations::find_by_id(db, signature.notation_id).await?;
        let in_scope = match notation {
            Some(notation) => participates_as_firm(&state, &lawyer, notation.project_id).await,
            None => false,
        };
        if !in_scope {
            return Err(ApiError::NotFound);
        }
    }
    let outcome = crate::signature_flow::supersede_onboarding_envelope(
        db,
        &state.storage,
        &envelope_id.to_string(),
    )
    .await?;
    Ok(match outcome {
        Ok((notation, at)) => Json(json!({
            "envelopeId": envelope_id,
            "notation_id": notation.id,
            "superseded_at": at,
        }))
        .into_response(),
        Err(Refusal::NotRecorded) => refusal(
            StatusCode::NOT_FOUND,
            "envelope_not_recorded",
            &format!("Navigator records no notation for envelope {envelope_id}"),
        ),
        Err(Refusal::NotOnboarding) => refusal(
            StatusCode::CONFLICT,
            "not_onboarding",
            "Only an onboarding envelope is superseded",
        ),
        Err(Refusal::StillOut) => refusal(
            StatusCode::CONFLICT,
            "envelope_open",
            "The envelope is still out for signature; void it with navigator project envelope void",
        ),
        Err(Refusal::ClientSigned) => refusal(
            StatusCode::CONFLICT,
            "client_signed",
            "The client signed this engagement; a signed onboarding is not superseded",
        ),
    })
}

/// The notation recorded for an envelope, and the matter it belongs to:
/// the notation's matter when Navigator recorded it, otherwise the matter
/// DocuSign's own fields point at. The inner `Err` says why no matter was
/// identified.
async fn envelope_matter(
    state: &ApiState,
    firm: Uuid,
    provider: &DocuSignSignatureProvider,
    envelope: &ExternalEnvelope,
    envelope_id: Uuid,
) -> Result<
    (
        Option<store::notations::Notation>,
        Result<Uuid, &'static str>,
    ),
    ApiError,
> {
    use crate::signature_adoption::internal;
    let db = &state.application_store;
    let notation = match store::signatures::by_provider(
        db,
        store::signatures::SignatureProvider::DocuSign,
        &envelope_id.to_string(),
    )
    .await
    .map_err(internal)?
    {
        Some(signature) => store::notations::find_by_id(db, signature.notation_id).await?,
        None => None,
    };
    let project = if let Some(notation) = notation.as_ref() {
        Ok(notation.project_id)
    } else {
        let (fields, names) = provider
            .envelope_project_hints(envelope_id)
            .await
            .map_err(internal)?;
        crate::docusign_completion::identify_project(db, firm, envelope, &fields, &names)
            .await
            .map_err(internal)?
            .map(|project| project.id)
    };
    Ok((notation, project))
}

/// Find the envelope in the first Firm account the caller may reach that
/// returns it. The inner `Err` is the refusal to answer with.
async fn locate(
    state: &ApiState,
    lawyer: &LawyerSession,
    envelope_id: Uuid,
) -> Result<Result<(Uuid, DocuSignSignatureProvider, ExternalEnvelope), Response>, ApiError> {
    use crate::signature::SignatureProvider as _;
    let db = &state.application_store;
    let firms = store::firm_capability::allowed_firm_ids(
        db,
        lawyer.0.role,
        lawyer.0.person_id,
        FirmCapability::FirmEnvelopes,
    )
    .await
    .map_err(crate::signature_adoption::internal)?;
    let mut provider_errors = Vec::new();
    for firm in firms {
        let Some(provider) = state
            .signature_provider
            .for_firm(db, firm)
            .await
            .ok()
            .flatten()
        else {
            continue;
        };
        match provider.read_external_envelope(envelope_id).await {
            Ok(envelope) => return Ok(Ok((firm, provider, envelope))),
            Err(error) => provider_errors.push(error.to_string()),
        }
    }
    Ok(Err(if provider_errors.is_empty() {
        refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "docusign_not_configured",
            "No Firm you can reach has a DocuSign account configured",
        )
    } else {
        refusal(
            StatusCode::NOT_FOUND,
            "envelope_not_found",
            &format!(
                "Envelope {envelope_id} is not in your Firm's DocuSign account: {}",
                provider_errors.join("; ")
            ),
        )
    }))
}

fn refusal(status: StatusCode, error: &str, message: &str) -> Response {
    (status, Json(json!({"error": error, "message": message}))).into_response()
}

/// A Signature Packet draft's request body, the `navigator project envelope
/// packet --draft` payload: one merged PDF, its signers, and every field at
/// an absolute page and position (points from the page's top-left).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PacketDraft {
    #[serde(default)]
    firm: Option<Uuid>,
    project_id: Option<Uuid>,
    #[serde(default)]
    filing: bool,
    #[serde(default)]
    service_proof: bool,
    /// `onboarding` when the PDF is an engagement letter, so its completed
    /// copies are filed as one rather than unclassified.
    #[serde(default)]
    kind: Option<String>,
    /// The retainer revision the engagement letter was generated from.
    #[serde(default)]
    retainer: Option<String>,
    subject: String,
    document_name: String,
    document_base64: String,
    signers: Vec<PacketSigner>,
    tabs: Vec<PacketTab>,
    #[serde(default)]
    fields: Vec<model::project_envelope_fields::SignerField>,
    reviewed_form: Option<model::project_envelope_fields::ReviewedForm>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PacketSigner {
    role: String,
    name: String,
    email: String,
    routing_order: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PacketTab {
    role: String,
    field: String,
    label: String,
    page: usize,
    x: u32,
    y: u32,
}

/// DocuSign's limit on `emailSubject`.
const SUBJECT_MAX: usize = 100;
/// A packet PDF of up to 25 MB, DocuSign's document limit, base64-encoded.
pub(super) const PACKET_REQUEST_BYTES: usize = 36 * 1024 * 1024;

impl PacketDraft {
    /// The engagement kind and retainer recorded on the Project envelope.
    fn pin(&self) -> Result<store::project_envelopes::PacketPin, &'static str> {
        let kind = self
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|kind| !kind.is_empty());
        let retainer = self
            .retainer
            .as_deref()
            .map(str::trim)
            .filter(|retainer| !retainer.is_empty());
        if kind.is_some_and(|kind| kind != "onboarding") {
            return Err("Only an `onboarding` packet records a kind.");
        }
        if (kind.is_some() || retainer.is_some()) && (self.filing || self.project_id.is_none()) {
            return Err("An onboarding packet is a Project PDF draft and not a filing.");
        }
        if retainer.is_some_and(|pin| {
            pin.len() > 200 || !pin.contains('@') || pin.chars().any(char::is_control)
        }) {
            return Err("A retainer is recorded as `<key>@<n>`.");
        }
        Ok(store::project_envelopes::PacketPin {
            kind: (kind.is_some() || retainer.is_some()).then(|| "onboarding".to_string()),
            retainer: retainer.map(ToOwned::to_owned),
        })
    }

    fn check_fixed_placement_geometry(&self, pdf: &[u8]) -> Result<(), String> {
        pdf::signing::validate_fixed_placements(
            pdf,
            self.tabs
                .iter()
                .map(|tab| pdf::signing::FixedPlacement {
                    label: &tab.label,
                    page: tab.page,
                    x: tab.x,
                    y: tab.y,
                    width: None,
                })
                .chain(self.fields.iter().flat_map(|field| {
                    field
                        .placements()
                        .map(|(_, position)| pdf::signing::FixedPlacement {
                            label: &field.label,
                            page: position.page,
                            x: position.x,
                            y: position.y,
                            width: field.width,
                        })
                })),
        )
    }

    fn validated_document(&self) -> Result<(Vec<u8>, usize), String> {
        use base64::Engine as _;
        let pdf = base64::engine::general_purpose::STANDARD
            .decode(&self.document_base64)
            .map_err(|_| "document_base64 is not base64".to_owned())?;
        if let Some(reviewed_form) = &self.reviewed_form {
            reviewed_form.validate(&pdf)?;
        }
        pdf::validate_pdf(&pdf).map_err(|e| e.to_string())?;
        let pages = pdf::page_count(&pdf).map_err(|e| e.to_string())?;
        Ok((pdf, pages))
    }

    /// The DocuSign envelope body, held as an unsent draft, or the reason
    /// the packet is refused.
    fn envelope_body(&self) -> Result<serde_json::Value, String> {
        let subject = self.subject.trim();
        if subject.is_empty() || subject.chars().count() > SUBJECT_MAX {
            return Err(format!("Give a subject of 1 to {SUBJECT_MAX} characters"));
        }
        let (pdf, pages) = self.validated_document()?;
        if self.signers.is_empty() {
            return Err("Declare at least one signer".into());
        }
        model::project_envelope_fields::validate(&self.fields, pages, |role| {
            self.signers.iter().any(|signer| signer.role == role)
        })?;
        self.check_fixed_placement_geometry(&pdf)?;
        let mut signers = Vec::new();
        for (index, signer) in self.signers.iter().enumerate() {
            if signer.name.trim().is_empty() || !signer.email.contains('@') {
                return Err(format!(
                    "Signer `{}` needs a name and an email",
                    signer.role
                ));
            }
            if self.signers[..index].iter().any(|s| s.role == signer.role) {
                return Err(format!("Role `{}` is declared twice", signer.role));
            }
            let mut tabs = serde_json::Map::new();
            for tab in self.tabs.iter().filter(|t| t.role == signer.role) {
                let key = match tab.field.as_str() {
                    "signature" => "signHereTabs",
                    "initials" => "initialHereTabs",
                    "date" => "dateSignedTabs",
                    other => return Err(format!("{}: unknown field `{other}`", tab.label)),
                };
                if tab.page == 0 || tab.page > pages {
                    return Err(format!(
                        "{}: page {} is outside the {pages}-page packet",
                        tab.label, tab.page
                    ));
                }
                let placed = tabs
                    .entry(key)
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let serde_json::Value::Array(list) = placed {
                    list.push(json!({
                        "documentId": "1",
                        "pageNumber": tab.page.to_string(),
                        "xPosition": tab.x.to_string(),
                        "yPosition": tab.y.to_string(),
                        "tabLabel": tab.label,
                    }));
                }
            }
            for field in self.fields.iter().filter(|field| field.role == signer.role) {
                let placed = tabs
                    .entry(field.kind.docusign_collection())
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let Some(list) = placed.as_array_mut() {
                    list.push(field.docusign());
                }
            }
            if !tabs.contains_key("signHereTabs") && !tabs.contains_key("initialHereTabs") {
                return Err(format!(
                    "Signer `{}` has no signature or initials field",
                    signer.role
                ));
            }
            let routing = signer.routing_order.unwrap_or(1).to_string();
            signers.push(json!({
                "email": signer.email,
                "name": signer.name,
                "recipientId": (index + 1).to_string(),
                "routingOrder": routing,
                "tabs": tabs,
            }));
        }
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| !self.signers.iter().any(|s| s.role == t.role))
        {
            return Err(format!(
                "{}: role `{}` is not a declared signer",
                tab.label, tab.role
            ));
        }
        Ok(json!({
            "emailSubject": subject,
            "status": "created",
            "documents": [{
                "documentBase64": self.document_base64,
                "name": self.document_name,
                "fileExtension": "pdf",
                "documentId": "1",
            }],
            "recipients": { "signers": signers },
        }))
    }
}

/// Create a Signature Packet's unsent draft in the caller's Firm DocuSign
/// account, with every field at the position the packet reported. Nothing
/// is sent: the lawyer reviews and sends it from the returned sender view.
#[allow(clippy::too_many_lines)] // Persist the Project binding before opening the provider's sender view.
pub(super) async fn create_packet_draft(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    headers: axum::http::HeaderMap,
    Json(mut input): Json<PacketDraft>,
) -> Result<Response, ApiError> {
    if let Err(message) = input.pin() {
        return Ok(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_packet_kind",
            message,
        ));
    }
    if input.service_proof
        && (!input.filing
            || input.reviewed_form.is_none()
            || input.signers.len() != 1
            || !input.tabs.iter().any(|tab| tab.field == "signature"))
    {
        return Ok(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_service_proof",
            "A service proof requires a reviewed filing PDF and the declarant’s signature.",
        ));
    }
    if input.filing && input.project_id.is_none() {
        return Ok(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "filing_project_required",
            "Filing classification requires a Project PDF draft.",
        ));
    }
    let project = match input.project_id {
        Some(project_id) => {
            let project = packet_project(&state, &lawyer, project_id, &mut input).await?;
            input.firm = project.firm_id;
            Some(project)
        }
        None => None,
    };
    let body = match input.envelope_body() {
        Ok(body) => body,
        Err(message) => {
            return Ok(refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_packet",
                &message,
            ))
        }
    };
    let db = &state.application_store;
    let firms = store::firm_capability::allowed_firm_ids(
        db,
        lawyer.0.role,
        lawyer.0.person_id,
        FirmCapability::FirmEnvelopes,
    )
    .await
    .map_err(crate::signature_adoption::internal)?;
    let mut providers = Vec::new();
    for firm in firms
        .into_iter()
        .filter(|f| input.firm.is_none_or(|want| want == *f))
    {
        if let Ok(Some(provider)) = state.signature_provider.for_firm(db, firm).await {
            providers.push(provider);
        }
    }
    let provider = match providers.as_slice() {
        [] => {
            return Ok(refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "docusign_not_configured",
                "No Firm you can reach has a DocuSign account configured",
            ))
        }
        [provider] => provider,
        _ => {
            return Ok(refusal(
                StatusCode::CONFLICT,
                "choose_firm",
                "You reach more than one Firm DocuSign account; name the Firm with `firm`",
            ))
        }
    };
    let base = crate::openapi::base_url_for(
        headers
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok()),
    );
    let return_url = format!("{}/app/lawyer", base.trim_end_matches('/'));
    let account = if let Some(project) = project.as_ref() {
        use crate::signature_adoption::internal;
        let firm = project.firm_id.ok_or(ApiError::NotFound)?;
        if !crate::docusign_completion::unique_account(
            db,
            state.signature_provider.as_ref(),
            firm,
            provider.account_id(),
        )
        .await
        .map_err(internal)?
        {
            return Ok(refusal(
                StatusCode::CONFLICT,
                "ambiguous_docusign_account",
                "The DocuSign account does not uniquely belong to this Firm",
            ));
        }
        Some((
            firm,
            provider.account_id().parse::<Uuid>().map_err(internal)?,
        ))
    } else {
        None
    };
    let review = input
        .service_proof
        .then(|| store::project_envelopes::service_proof::Review {
            pdf_sha256: input
                .reviewed_form
                .as_ref()
                .expect("reviewed service proof")
                .sha256
                .clone(),
            document_name: input.document_name.clone(),
            recipients: body["recipients"].clone(),
        });
    let envelope_id = provider
        .create_packet_draft(&body)
        .await
        .map_err(ApiError::SignatureUnavailable)?;
    if let (Some((firm, account)), Some(project)) = (account, project) {
        use crate::signature_adoption::internal;
        let pg = store::postgres::PostgresDb::application()
            .await
            .map_err(internal)?;
        if !store::project_envelopes::record_packet_draft(
            &pg,
            firm,
            account,
            project.id,
            envelope_id,
            input.filing,
        )
        .await
        .map_err(internal)?
        {
            return Ok(refusal(
                StatusCode::CONFLICT,
                "envelope_project_conflict",
                "The draft could not be linked to this Project in the owning account",
            ));
        }
        if let Some(review) = &review {
            if !store::project_envelopes::service_proof::record_review(
                &pg,
                project.id,
                account,
                envelope_id,
                review,
            )
            .await
            .map_err(internal)?
            {
                return Ok(refusal(
                    StatusCode::CONFLICT,
                    "envelope_review_conflict",
                    "The service proof review could not be attached to this draft.",
                ));
            }
        }
        let pin = input.pin().unwrap_or_default();
        if pin != store::project_envelopes::PacketPin::default() {
            store::project_envelopes::record_packet_pin(
                &pg,
                firm,
                account,
                project.id,
                envelope_id,
                &pin,
            )
            .await
            .map_err(internal)?;
        }
    }
    let fields_verified = if input.fields.is_empty() {
        None
    } else {
        provider
            .verify_packet_placements(envelope_id, &body)
            .await
            .ok()
    };
    if let Some(review) = &review {
        return Ok((
            StatusCode::CREATED,
            Json(json!({
                "envelopeId": envelope_id,
                "status": "created",
                "reviewDigest": review.digest(),
                "review": review,
                "fieldsVerified": fields_verified,
            })),
        )
            .into_response());
    }
    let sender_view_url = provider.packet_sender_view(envelope_id, &return_url).await;
    let sender_view_url = match sender_view_url {
        Ok(url) => Some(url),
        Err(error) if input.project_id.is_some() => {
            tracing::warn!(%envelope_id, %error, "saved draft could not open the sender view");
            None
        }
        Err(error) => return Err(ApiError::SignatureUnavailable(error)),
    };
    let mut response = json!({
        "envelopeId": envelope_id,
        "status": "created",
        "senderViewUrl": sender_view_url,
    });
    if !input.fields.is_empty() {
        response["fieldsVerified"] = json!(fields_verified);
    }
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

async fn packet_project(
    state: &ApiState,
    lawyer: &LawyerSession,
    id: Uuid,
    packet: &mut PacketDraft,
) -> Result<store::projects::Project, ApiError> {
    use crate::signature_adoption::internal;
    if !super::participates_as_firm(state, lawyer, id).await {
        return Err(ApiError::NotFound);
    }
    let db = &state.application_store;
    let project = store::projects::find_by_id(db, id)
        .await
        .map_err(internal)?
        .filter(|project| matches!(project.status.as_str(), "pitch" | "open"))
        .filter(|project| {
            project.firm_id.is_some()
                && packet.firm.is_none_or(|firm| Some(firm) == project.firm_id)
        })
        .ok_or(ApiError::NotFound)?;
    let mut seen = std::collections::HashSet::new();
    for signer in &mut packet.signers {
        let person = store::persons::find_by_email_ci(db, signer.email.trim())
            .await
            .map_err(internal)?
            .ok_or(ApiError::EnvelopeAdoption(
                "Use an existing Person's primary email for each signer.",
            ))?;
        if !seen.insert(person.id) {
            return Err(ApiError::EnvelopeAdoption(
                "Use one role per signing Person.",
            ));
        }
        signer.name = person.name;
        signer.email = person.email;
    }
    Ok(project)
}

#[cfg(test)]
mod tests {
    #[test]
    fn packet_refuses_positions_outside_the_submitted_pdf() {
        use base64::Engine as _;

        let document = pdf::blank_acroform(&["sample"]);
        let mut body = serde_json::json!({
            "subject": "Synthetic signature",
            "document_name": "synthetic.pdf",
            "document_base64": base64::engine::general_purpose::STANDARD.encode(&document),
            "signers": [{"role": "reviewer", "name": "Example Signer", "email": "signer@example.test"}],
            "tabs": [{"role": "reviewer", "field": "signature", "label": "signature", "page": 1, "x": 30, "y": 40}],
            "fields": [{
                "role": "reviewer", "kind": "date", "label": "mailing_date",
                "position": {"page": 1, "x": 30, "y": 50}, "width": 90
            }],
            "reviewed_form": {
                "court_profile": "sample-court", "form_id": "SAMPLE-01", "revision": "1",
                "sha256": model::documents::sha256_hex(&document),
            }
        });
        let draft = |body| serde_json::from_value::<super::PacketDraft>(body).unwrap();
        assert!(draft(body.clone()).envelope_body().is_ok());
        let mut changed = body.clone();
        changed["reviewed_form"]["sha256"] = serde_json::json!("0".repeat(64));
        assert!(draft(changed)
            .envelope_body()
            .unwrap_err()
            .contains("SAMPLE-01"));
        body["fields"][0]["width"] = serde_json::json!(1000);
        let error = draft(body).envelope_body().unwrap_err();
        assert!(error.contains("mailing_date") && error.contains("outside page 1"));
    }

    #[test]
    fn only_a_project_engagement_packet_records_onboarding_and_its_retainer() {
        let draft = |extra: serde_json::Value| {
            let mut body = serde_json::json!({
                "project_id": uuid::Uuid::nil(), "subject": "s", "document_name": "d.pdf",
                "document_base64": "", "signers": [], "tabs": []
            });
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<super::PacketDraft>(body).unwrap()
        };
        let pin = draft(serde_json::json!({"retainer": "sample_divorce_retainer@2"}))
            .pin()
            .unwrap();
        assert_eq!(pin.kind.as_deref(), Some("onboarding"));
        assert_eq!(pin.retainer.as_deref(), Some("sample_divorce_retainer@2"));
        assert_eq!(
            draft(serde_json::json!({})).pin().unwrap(),
            store::project_envelopes::PacketPin::default()
        );
        for refused in [
            serde_json::json!({"kind": "agreement"}),
            serde_json::json!({"kind": "onboarding", "filing": true}),
            serde_json::json!({"kind": "onboarding", "project_id": null}),
            serde_json::json!({"retainer": "no version"}),
        ] {
            assert!(draft(refused).pin().is_err());
        }
    }

    #[test]
    fn connect_health_endpoint_uses_only_the_canonical_origin_and_owning_firm() {
        let firm = uuid::Uuid::now_v7();
        assert_eq!(
            super::expected_connect_endpoint(
                Some("https://sign.example.test/other?q=hidden#fragment"),
                firm
            ),
            Some(format!(
                "https://sign.example.test/webhook/esignature/firm/{firm}"
            ))
        );
        assert_eq!(super::expected_connect_endpoint(None, firm), None);
        assert_eq!(
            super::expected_connect_endpoint(
                Some("https://login:password@sign.example.test"),
                firm
            ),
            None
        );
    }
}
