//! Build a Signature Seal from the owning Firm's saved `DocuSign` observation
//! and the exact documents filed for that Signature.

use cloud::StorageService;
use store::application_store::ApplicationStore;
use store::notations::{self, Notation};
use store::project_envelopes::{self, ExternalEnvelope};
use store::signatures::{
    self,
    seal::{self, SignerBinding},
    Signature,
    SignatureProvider::DocuSign,
    SignatureState,
};
use uuid::Uuid;

use crate::components::{SealRole, SealSigner, SealState, SignatureSealData};

/// The current Signature for a Notation whose viewer already passed the Project
/// and Template visibility checks.
pub async fn for_notation(
    db: &ApplicationStore,
    storage: &dyn StorageService,
    notation: &Notation,
    lawyer: bool,
) -> Option<SignatureSealData> {
    let signature = signatures::latest_for_notation(db, notation.id)
        .await
        .ok()??;
    for_signature(db, storage, notation, &signature, lawyer).await
}

/// The specific Signature listed by the signature tracker or the current reader.
pub async fn for_signature(
    db: &ApplicationStore,
    storage: &dyn StorageService,
    notation: &Notation,
    signature: &Signature,
    lawyer: bool,
) -> Option<SignatureSealData> {
    if signature.notation_id != notation.id || signature.provider != DocuSign.as_str() {
        return None;
    }
    let state = match signature.state {
        SignatureState::Completed => SealState::Signed,
        SignatureState::Requested => SealState::Awaiting,
        SignatureState::Declined => SealState::Declined,
        SignatureState::Voided => SealState::Voided,
        SignatureState::Expired => SealState::Expired,
    };
    let envelope = signature.provider_id.parse::<Uuid>().ok()?;
    let mut view = SignatureSealData {
        state,
        provider: signature.provider.clone(),
        ..SignatureSealData::default()
    };
    let plan = seal::read(storage, notation.id, envelope)
        .await
        .ok()
        .flatten();
    if state == SealState::Awaiting {
        if let Some(plan) = &plan {
            view.signers = plan
                .signers
                .iter()
                .map(|binding| role_view(Some(binding)))
                .collect();
        }
        return Some(view);
    }
    if state != SealState::Signed {
        return Some(view);
    }

    let pg = store::postgres::PostgresDb::application().await.ok()?;
    let (account, observed) = project_envelopes::for_signature_seal(&pg, notation.id, envelope)
        .await
        .ok()??;
    let complete = observed.completed_date_time?;
    let recorded = chrono::DateTime::parse_from_rfc3339(signature.signed_at.as_deref()?).ok()?;
    if observed.envelope_id != envelope || observed.status != "completed" || recorded != complete {
        return None;
    }

    let roles = plan
        .as_ref()
        .filter(|plan| plan.account == account)
        .map_or(&[][..], |plan| plan.signers.as_slice());
    view.signers = completed_signers(&observed, roles, lawyer);
    if view.signers.is_empty() {
        return None;
    }
    let assets = store::assets::for_docusign_envelope(db, notation.project_id, envelope)
        .await
        .ok()?;
    let signed_key = notations::signed_document_storage_key(notation.id);
    let certificate_key = notations::certificate_of_completion_storage_key(notation.id);
    let signed = matching_asset(&assets, &signed_key)?;
    let certificate = matching_asset(&assets, &certificate_key)?;
    if !lawyer && signed.visibility != store::documents::visibility::CLIENT {
        return None;
    }
    let (signed_exists, certificate_exists) = tokio::join!(
        storage.exists(&signed_key),
        storage.exists(&certificate_key)
    );
    if !signed_exists.ok()? || !certificate_exists.ok()? {
        return None;
    }

    let base = if lawyer {
        "/app/lawyer/notations"
    } else {
        "/portal/notations"
    };
    let doc = format!("{base}/{}/documents", notation.id);
    view.signed_at = Some(complete.to_rfc3339());
    view.envelope_id = Some(envelope.to_string());
    view.signed_sha256 = Some(signed.sha256_hex.clone());
    view.signed_href = Some(format!("{doc}/signed?sha256={}", signed.sha256_hex));
    view.certificate_href =
        lawyer.then(|| format!("{doc}/certificate?sha256={}", certificate.sha256_hex));
    Some(view)
}

fn matching_asset<'a>(
    assets: &'a [store::assets::Asset],
    notation_key: &str,
) -> Option<&'a store::assets::Asset> {
    let mut candidates = assets
        .iter()
        .filter(|asset| asset.secondary_storage_key.as_deref() == Some(notation_key));
    candidates.next().filter(|_| candidates.next().is_none())
}

fn role_view(binding: Option<&SignerBinding>) -> SealSigner {
    let role = binding.map_or(SealRole::Unclassified, |binding| {
        match binding.role.as_str() {
            "client" => SealRole::Client,
            "firm" => SealRole::Firm,
            _ => SealRole::ThirdParty,
        }
    });
    SealSigner {
        role,
        role_label: binding
            .filter(|_| role == SealRole::ThirdParty)
            .map(|binding| binding.role.replace('_', " ")),
        bar_number: binding
            .filter(|_| role == SealRole::Firm)
            .and_then(|binding| binding.bar_number.clone()),
        ..SealSigner::default()
    }
}

fn completed_signers(
    envelope: &ExternalEnvelope,
    bindings: &[SignerBinding],
    lawyer: bool,
) -> Vec<SealSigner> {
    envelope
        .signers
        .iter()
        .filter_map(|signer| {
            let signed_at = signer.signed_date_time?;
            if signer.status != "completed"
                || signer.name.trim().is_empty()
                || signer.email.trim().is_empty()
                || signed_at > envelope.completed_date_time?
            {
                return None;
            }
            let binding = {
                let mut recipients = envelope
                    .signers
                    .iter()
                    .filter(|other| other.email.eq_ignore_ascii_case(&signer.email));
                let unique_recipient = recipients.next().is_some() && recipients.next().is_none();
                let mut roles = bindings
                    .iter()
                    .filter(|binding| binding.mailbox.eq_ignore_ascii_case(&signer.email));
                roles
                    .next()
                    .filter(|_| unique_recipient && roles.next().is_none())
            };
            Some(SealSigner {
                name: signer.name.clone(),
                email: lawyer.then(|| signer.email.clone()),
                signed_at: Some(signed_at.to_rfc3339()),
                ..role_view(binding)
            })
        })
        .collect()
}
