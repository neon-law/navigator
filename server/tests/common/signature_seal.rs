//! The synthetic provider documents shared by the Seal read and browser tests.
use std::sync::Arc;

use serde_json::json;
use store::application_store::ApplicationStore;
use store::documents::{DocumentIdentity, IngestArgs, IngestedDocument, Signing, SigningMethod};
use uuid::Uuid;

pub const SIGNED_PDF: &[u8] = b"%PDF-1.4\n% Synthetic executed copy";
pub const CERTIFICATE: &[u8] = b"%PDF-1.4\n% Synthetic certificate of completion\n% Synthetic Provider Signer: 2026-12-10T12:14:00-08:00\n% Synthetic Provider Counsel: 2026-12-10T12:45:00-08:00";
pub const COMPLETED_AT: &str = "2026-12-10T13:00:00-08:00";
pub const SIGNED_AT: &str = "2026-12-10T12:14:00-08:00";

pub async fn file_copy(
    db: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: Uuid,
    envelope: Uuid,
    secondary_key: &str,
    kind: &str,
    certificate: bool,
) -> IngestedDocument {
    let (filename, visibility, bytes) = if certificate {
        ("engagement_certificate.pdf", "internal", CERTIFICATE)
    } else {
        ("engagement_signed.pdf", "client", SIGNED_PDF)
    };
    storage
        .put(secondary_key, bytes, "application/pdf")
        .await
        .unwrap();
    store::documents::ingest_bytes_exactly_once_as(
        db,
        storage,
        &IngestArgs {
            project_id: project,
            source: "docusign",
            filename,
            kind,
            content_type: "application/pdf",
            description: None,
            visibility,
            secondary_storage_key: Some(secondary_key),
        },
        &DocumentIdentity {
            metadata: Some(json!({"docusign_envelope_id": envelope})),
            signing: (!certificate).then_some(Signing {
                method: SigningMethod::Docusign,
                signed_on: "2026-12-10".parse().unwrap(),
            }),
            ..Default::default()
        },
        bytes,
    )
    .await
    .unwrap()
}
