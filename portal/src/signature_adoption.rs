//! Register an envelope sent from the Firm's DocuSign account.

use std::sync::Arc;

use cloud::StorageService;
use store::signatures::{seal::SignerBinding, SignatureProvider::DocuSign};
use uuid::Uuid;

use crate::api::ApiError;
use crate::signature::{ExternalEnvelope, SignatureProvider, SignatureRequestId};

/// New adoption uses the current signing mailboxes. Historical observations
/// stay readable independently of later Person corrections.
pub(crate) async fn require_current_signers(
    db: &store::application_store::ApplicationStore,
    project: Uuid,
    client: Uuid,
    provider: &dyn SignatureProvider,
    envelope: &ExternalEnvelope,
    draft: (&str, &str),
) -> Result<Vec<SignerBinding>, ApiError> {
    use crate::retainer_walk::WorkflowDriveError;
    use crate::signature::SignatureError;
    use crate::signature_flow::{
        require_onboarding_mailbox, resolve_firm_recipient, signer_set_for_template,
    };

    let client =
        store::persons::find_by_id(db, client)
            .await?
            .ok_or(ApiError::EnvelopeAdoption(
                "The Project's client DRI is missing",
            ))?;
    let matches_mailbox = |email: &str| {
        envelope
            .signers
            .iter()
            .any(|signer| signer.email.eq_ignore_ascii_case(email))
    };
    let mut mismatches = Vec::new();
    match require_onboarding_mailbox(
        db,
        project,
        &client.email,
        provider.delivers_live_signatures(),
    )
    .await
    {
        Ok(()) if matches_mailbox(&client.email) => {}
        Ok(()) | Err(WorkflowDriveError::Signature(SignatureError::ClientIdentity)) => {
            mismatches.push("client");
        }
        Err(error) => return Err(error.into()),
    }

    let (code, source) = draft;
    let signers = signer_set_for_template(code, source).map_err(|_| {
        ApiError::EnvelopeAdoption("The Project Draft's signer roles cannot be read")
    })?;
    let firm_order = signers
        .declared("firm")
        .filter(|_| {
            signers.explicit
                || rules::signature_placeholders(source)
                    .iter()
                    .any(|placeholder| {
                        placeholder.signer == "firm" && placeholder.field == "signature"
                    })
        })
        .map(|role| role.routing_order);
    match resolve_firm_recipient(db, project, provider, firm_order).await {
        Ok(Some(recipient))
            if recipient.email.eq_ignore_ascii_case(&client.email)
                || !matches_mailbox(&recipient.email) =>
        {
            mismatches.push("firm");
        }
        Err(WorkflowDriveError::Signature(SignatureError::FirmSigner)) => {
            mismatches.push("firm");
        }
        Ok(recipient) => {
            if !mismatches.is_empty() {
                return Err(ApiError::EnvelopeSignerMismatch(mismatches));
            }
            let mut bindings = vec![SignerBinding {
                role: "client".into(),
                mailbox: client.email,
                bar_number: None,
            }];
            if let Some(recipient) = recipient {
                let bar_number =
                    crate::signature_flow::firm_signer_bar(db, project, &recipient.email).await;
                bindings.push(SignerBinding {
                    role: recipient.role,
                    mailbox: recipient.email,
                    bar_number,
                });
            }
            return Ok(bindings);
        }
        Err(error) => return Err(error.into()),
    }
    Err(ApiError::EnvelopeSignerMismatch(mismatches))
}

fn evidence_key(notation_id: Uuid) -> String {
    format!("notations/{notation_id}/docusign-envelope.json")
}

pub(crate) fn internal(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

pub(crate) async fn evidence(
    storage: &dyn StorageService,
    notation_id: Uuid,
) -> Result<Option<ExternalEnvelope>, ApiError> {
    match storage.get(&evidence_key(notation_id)).await {
        Ok(object) => serde_json::from_slice(&object.bytes)
            .map(Some)
            .map_err(internal),
        Err(cloud::StorageError::NotFound(_)) => Ok(None),
        Err(error) => Err(internal(error)),
    }
}

/// File both documents before the Signature can make an engagement official.
/// An envelope that ended without being signed: a replacement may take
/// its place on the Notation.
fn closed_without_signing(state: store::signatures::SignatureState) -> bool {
    use store::signatures::SignatureState::{Declined, Expired, Voided};
    matches!(state, Voided | Declined | Expired)
}

/// Whether `signature` may be replaced by a newly adopted envelope: it was
/// voided, declined, or expired, or the provider reports it voided or
/// deleted (a draft removed in the provider's own app). A provider-side
/// void or delete is recorded on the Notation before the replacement lands.
///
/// # Errors
/// A provider read or store write failure.
pub(crate) async fn replaceable(
    db: &store::application_store::ApplicationStore,
    provider: &dyn SignatureProvider,
    signature: &store::signatures::Signature,
) -> Result<bool, ApiError> {
    use store::signatures::SignatureState::Requested;
    if closed_without_signing(signature.state) {
        return Ok(true);
    }
    if signature.state != Requested || signature.provider != DocuSign.as_str() {
        return Ok(false);
    }
    let Ok(id) = signature.provider_id.parse::<Uuid>() else {
        return Ok(false);
    };
    let status = provider
        .read_external_envelope(id)
        .await
        .map_err(internal)?
        .status;
    if !matches!(status.as_str(), "voided" | "deleted") {
        return Ok(false);
    }
    store::signatures::stamp_voided(db, DocuSign, &signature.provider_id)
        .await
        .map_err(internal)?;
    Ok(true)
}

pub(crate) async fn reconcile(
    db: &store::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    provider: &dyn SignatureProvider,
    notation_id: Uuid,
    envelope: &ExternalEnvelope,
) -> Result<(), ApiError> {
    let envelope_id = envelope.envelope_id;
    let request = SignatureRequestId(envelope_id.to_string());
    validate(envelope)?;
    let completed = envelope
        .completed_date_time
        .filter(|_| envelope.status == "completed");

    if let Some(previous) = evidence(storage.as_ref(), notation_id)
        .await?
        .filter(|previous| previous.envelope_id != envelope_id)
    {
        let closed =
            store::signatures::by_provider(db, DocuSign, &previous.envelope_id.to_string())
                .await
                .map_err(internal)?
                .is_some_and(|signature| closed_without_signing(signature.state));
        if !closed {
            return Err(ApiError::EnvelopeAdoption(
                "This Notation already names another envelope",
            ));
        }
    }

    // Evidence is written before the correlation row so a Connect delivery
    // arriving as the row lands can use the same reconciliation path.
    let bytes = serde_json::to_vec(envelope).map_err(internal)?;
    storage
        .put(&evidence_key(notation_id), &bytes, "application/json")
        .await
        .map_err(internal)?;
    let signature = store::signatures::record_request(db, notation_id, DocuSign, &request.0)
        .await
        .map_err(internal)?;
    if signature.notation_id != notation_id {
        return Err(ApiError::EnvelopeAdoption(
            "This envelope is already linked to another Notation",
        ));
    }

    if let Some(completed) = completed {
        if signature.state == store::signatures::SignatureState::Completed {
            return Ok(());
        }
        let docs = provider
            .fetch_completed_documents(&request)
            .await
            .map_err(internal)?;
        if !docs.signed_pdf.starts_with(b"%PDF-") || !docs.certificate_pdf.starts_with(b"%PDF-") {
            return Err(internal("DocuSign did not return two PDFs"));
        }
        crate::esignature_webhook::file_completed_documents(
            db,
            storage,
            &request.0,
            notation_id,
            completed.date_naive(),
            Some(&request.0),
            docs,
        )
        .await
        .map_err(internal)?;
        if !store::signatures::stamp_signed(db, DocuSign, &request.0, &completed.to_rfc3339())
            .await
            .map_err(internal)?
        {
            return Err(ApiError::EnvelopeAdoption(
                "The recorded Signature has a conflicting outcome",
            ));
        }
    } else {
        match envelope.status.as_str() {
            "declined" => store::signatures::stamp_declined(db, DocuSign, &request.0)
                .await
                .map_err(internal)?,
            "expired" => store::signatures::stamp_expired(db, DocuSign, &request.0)
                .await
                .map_err(internal)?,
            "voided" => store::signatures::stamp_voided(db, DocuSign, &request.0)
                .await
                .map_err(internal)?,
            _ => false,
        };
    }
    Ok(())
}

pub(crate) fn validate(envelope: &ExternalEnvelope) -> Result<(), ApiError> {
    match envelope.status.as_str() {
        "completed" if envelope.completed_date_time.is_none() => Err(ApiError::EnvelopeAdoption(
            "DocuSign did not return a completion date",
        )),
        "sent" | "delivered" | "signed" | "completed" | "declined" | "voided" | "expired" => Ok(()),
        _ => Err(ApiError::EnvelopeAdoption(
            "DocuSign has not sent this envelope",
        )),
    }
}

// One lane covers both competing bindings: the same DocuSign envelope must
// never attach to two Projects, and the same Notation must never adopt two
// envelopes. Sharing it with Connect keeps provider snapshots in order.
pub(crate) async fn lock() -> Result<store::notation_machine_state::LaneGuard, ApiError> {
    const ADOPTION_LANE: Uuid = Uuid::from_u128(0xd9de8b8b_e2f4_4dd2_81b0_638ff2348530);
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(internal)?;
    store::notation_machine_state::acquire_lane(&pg, ADOPTION_LANE)
        .await
        .map_err(internal)
}
