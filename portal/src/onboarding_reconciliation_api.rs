//! Verify a filed retainer without creating a new document revision.
use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{ApiError, ApiState, LawyerSession};
use crate::signature::{SignatureProvider as _, SignatureRequestId};
use crate::signature_adoption::internal;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reconciliation {
    slug: String,
    sha256: String,
    envelope_id: Uuid,
    #[serde(default)]
    apply: bool,
}

#[allow(clippy::too_many_lines)] // The preconditions precede the only write.
pub(super) async fn reconcile(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path((project_id, asset_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<Reconciliation>,
) -> Result<Json<Value>, ApiError> {
    if !super::participates_as_firm(&state, &lawyer, project_id).await {
        return Err(ApiError::NotFound);
    }
    let refused = ApiError::EnvelopeAdoption;
    let db = &state.application_store;
    let project = store::projects::find_by_id(db, project_id)
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;
    if !matches!(project.status.as_str(), "open" | "pitch") || project.closed_at.is_some() {
        return Err(refused("This Project is closed."));
    }
    let firm = project
        .firm_id
        .ok_or_else(|| refused("The Project has no owning Firm."))?;
    let asset = store::assets::current(db, project_id, &input.slug, store::assets::Lens::Lawyer)
        .await
        .map_err(ApiError::Asset)?
        .filter(|asset| asset.id == asset_id && asset.deleted_at.is_none())
        .ok_or_else(|| {
            refused("The declared document is no longer the current Project revision.")
        })?;
    if asset.kind.as_deref() != Some("onboarding")
        || !input.slug.ends_with("_signed.pdf")
        || !retainer_name(&input.slug)
        || input.envelope_id.is_nil()
        || store::document_pointers::envelope_id_from_asset_metadata(asset.metadata.as_ref())
            .is_some_and(|id| id != input.envelope_id)
    {
        return Err(refused(
            "Select the signed Onboarding retainer for this envelope.",
        ));
    }
    if input.sha256 != asset.sha256_hex {
        return Err(refused(
            "The repository pointer and filed retainer have different SHA-256 digests.",
        ));
    }
    let client_id = super::project_client_dri(
        project.client_dri_person_id,
        &store::projects::participations_for_project(db, project_id)
            .await
            .map_err(internal)?,
    )
    .ok_or_else(|| {
        refused("Designate the Project's client before reconciling the signed retainer.")
    })?;
    let client = store::persons::find_by_id(db, client_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let provider = state
        .signature_provider
        .for_project(db, project_id)
        .await
        .map_err(ApiError::SignatureUnavailable)?
        .ok_or_else(|| refused("The owning Firm has no DocuSign connection."))?;
    if !crate::docusign_completion::unique_account(
        db,
        state.signature_provider.as_ref(),
        firm,
        provider.account_id(),
    )
    .await
    .map_err(internal)?
    {
        return Err(refused(
            "The DocuSign account must uniquely belong to the owning Firm.",
        ));
    }
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(internal)?;
    let account = provider.account_id().parse().map_err(internal)?;
    if store::project_envelopes::packet_binding(&pg, firm, account, input.envelope_id)
        .await
        .map_err(internal)?
        .is_some()
    {
        return Err(refused(
            "The envelope was prepared as a Project PDF packet.",
        ));
    }
    let envelope = provider
        .read_external_envelope(input.envelope_id)
        .await
        .map_err(|_| refused("The owning Firm could not verify this DocuSign envelope."))?;
    let completed = completed_retainer(&envelope, &client.email)?;
    if let Some(signature) = store::signatures::by_provider(
        db,
        store::signatures::SignatureProvider::DocuSign,
        &input.envelope_id.to_string(),
    )
    .await
    .map_err(internal)?
    {
        let notation = store::notations::find_by_id(db, signature.notation_id)
            .await?
            .filter(|notation| notation.project_id == project_id && notation.person_id == client.id)
            .ok_or_else(|| refused("The envelope belongs to a different Project or client."))?;
        let template = store::templates::find_by_id(db, notation.template_id)
            .await
            .map_err(internal)?;
        if template.is_none_or(|template| template.kind.as_deref() != Some("onboarding")) {
            return Err(refused(
                "The envelope's Notation is not an Onboarding agreement.",
            ));
        }
    } else {
        let (fields, names) = provider
            .envelope_project_hints(input.envelope_id)
            .await
            .map_err(|_| {
                refused("The owning Firm could not read the envelope's matter references.")
            })?;
        let matched =
            crate::docusign_completion::identify_project(db, firm, &envelope, &fields, &names)
                .await
                .map_err(internal)?;
        if !matched.is_ok_and(|candidate| candidate.id == project_id) {
            return Err(refused("DocuSign does not identify this Project unambiguously. Review the envelope's matter references."));
        }
    }

    let docs = provider
        .fetch_completed_documents(&SignatureRequestId(input.envelope_id.to_string()))
        .await
        .map_err(|_| refused("DocuSign did not return the completed document and certificate."))?;
    if !docs.signed_pdf.starts_with(b"%PDF-")
        || !docs.certificate_pdf.starts_with(b"%PDF-")
        || store::assets::sha256_hex(&docs.signed_pdf) != asset.sha256_hex
        || store::assets::object_sha256(state.storage.as_ref(), &asset.storage_key)
            .await
            .map_err(internal)?
            .as_deref()
            != Some(asset.sha256_hex.as_str())
    {
        return Err(refused(
            "DocuSign's signed PDF does not match the exact filed Project document.",
        ));
    }
    let lock = crate::signature_adoption::lock().await?;
    let checked = store::onboarding::reconcile_docusign_retainer(
        &pg,
        &store::onboarding::VerifiedDocusignRetainer {
            asset_id,
            project_id,
            firm_id: firm,
            client_id,
            client_email: &client.email,
            slug: &input.slug,
            sha256: &input.sha256,
            envelope_id: input.envelope_id,
            completed_at: completed,
        },
        input.apply,
    )
    .await
    .map_err(internal)?;
    lock.commit().await.map_err(internal)?;
    if !checked {
        return Err(refused(
            "The Project, client, document revision, or envelope binding changed.",
        ));
    }
    let official = store::onboarding::evidence(&pg, project_id)
        .await
        .map_err(internal)?
        .official;
    Ok(Json(json!({
        "asset_id": asset_id, "envelope_id": input.envelope_id, "sha256": asset.sha256_hex,
        "status": store::projects::execution_lifecycle_label(&project.code, &project.status, official),
        "execution_verified": official, "applied": input.apply, "completed_at": completed,
    })))
}

fn completed_retainer(
    envelope: &crate::signature::ExternalEnvelope,
    client_email: &str,
) -> Result<chrono::DateTime<chrono::FixedOffset>, ApiError> {
    let refused = ApiError::EnvelopeAdoption;
    let completed = envelope
        .completed_date_time
        .filter(|_| envelope.status == "completed")
        .ok_or_else(|| {
            refused("The DocuSign envelope must be completed with a provider timestamp.")
        })?;
    if envelope.signers.is_empty()
        || envelope
            .signers
            .iter()
            .any(|signer| signer.status != "completed" || signer.signed_date_time.is_none())
        || envelope
            .signers
            .iter()
            .filter(|signer| signer.email.eq_ignore_ascii_case(client_email))
            .count()
            != 1
    {
        return Err(refused("Every signer must have completed, including one signer with the client DRI's primary email."));
    }
    if !envelope
        .envelope_documents
        .iter()
        .any(|document| retainer_name(&document.name))
    {
        return Err(refused(
            "The DocuSign envelope does not identify an engagement letter or retainer.",
        ));
    }
    Ok(completed)
}

fn retainer_name(name: &str) -> bool {
    let filename = name
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let tokens: Vec<_> = filename
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    tokens.contains(&"retainer")
        || tokens.windows(2).any(|words| {
            matches!(
                words,
                ["engagement", "agreement" | "letter"] | ["onboarding", "letter"]
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    use store::persons::{NewPerson, Role};

    async fn person(db: &store::application_store::ApplicationStore, role: Role) -> Uuid {
        let email = format!("reconcile-{}@example.test", Uuid::now_v7().simple());
        store::persons::create(db, &NewPerson::with_role("Synthetic Person", email, role))
            .await
            .unwrap()
            .id
    }

    /// What `reconcile` answers `input` with, as the refusal a lawyer reads.
    async fn answer(
        state: &ApiState,
        (lawyer, project_id, asset_id): (Uuid, Uuid, Uuid),
        input: Reconciliation,
    ) -> String {
        let session = crate::SessionData {
            person_id: Some(lawyer),
            ..crate::SessionData::fresh("synthetic-reconciliation", Role::Lawyer)
        };
        let result = reconcile(
            State(state.clone()),
            LawyerSession(session),
            Path((project_id, asset_id)),
            Json(input),
        )
        .await;
        match result {
            Err(ApiError::EnvelopeAdoption(message)) => message.to_string(),
            other => format!("{:?}", other.map(|_| ())),
        }
    }

    #[tokio::test]
    async fn each_unmet_precondition_refuses_before_the_provider_is_asked() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "reconcile").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Retainer check").await;
            let unowned =
                store::test_support::seed_project_on_firm(&db, None, "Unowned retainer").await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let lawyer = person(&db, Role::Lawyer).await;
            for id in [project.id, unowned.id] {
                store::projects::add_participation(&db, id, lawyer, "lawyer")
                    .await
                    .unwrap();
            }
            let slug = "2026.11.02_engagement-letter_signed.pdf";
            let signed = pdf::render("Synthetic executed engagement").unwrap();
            let filed = store::documents::ingest_bytes_as(
                &db,
                &state.storage,
                &store::documents::IngestArgs {
                    project_id: project.id,
                    source: "upload",
                    filename: slug,
                    kind: "onboarding",
                    content_type: "application/pdf",
                    description: None,
                    visibility: store::documents::visibility::INTERNAL,
                    secondary_storage_key: None,
                },
                &store::documents::DocumentIdentity {
                    slug: Some(slug),
                    ..Default::default()
                },
                &signed,
            )
            .await
            .unwrap();
            let envelope_id = Uuid::now_v7();
            let input = |sha256: &str, envelope_id: Uuid| Reconciliation {
                slug: slug.into(),
                sha256: sha256.into(),
                envelope_id,
                apply: false,
            };
            let digest = filed.sha256_hex.as_str();
            let outsider = person(&db, Role::Lawyer).await;
            let at = (lawyer, project.id, filed.asset_id);

            let refused = answer(&state, (outsider, at.1, at.2), input(digest, envelope_id)).await;
            assert_eq!(refused, "Err(NotFound)");
            let refused = answer(
                &state,
                (lawyer, unowned.id, at.2),
                input(digest, envelope_id),
            );
            assert!(refused.await.contains("no owning Firm"));
            let refused = answer(
                &state,
                (lawyer, at.1, Uuid::now_v7()),
                input(digest, envelope_id),
            );
            assert!(refused
                .await
                .contains("no longer the current Project revision"));
            let refused = answer(&state, at, input(digest, Uuid::nil())).await;
            assert!(refused.contains("Select the signed Onboarding retainer"));
            let refused = answer(&state, at, input("0000", envelope_id)).await;
            assert!(refused.contains("different SHA-256 digests"));
            let refused = answer(&state, at, input(digest, envelope_id)).await;
            assert!(refused.contains("Designate the Project's client"));

            let client = person(&db, Role::Client).await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri) \
                 VALUES($1,$2,'client',true)",
            )
            .bind(client)
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
            let refused = answer(&state, at, input(digest, envelope_id)).await;
            assert!(refused.contains("no DocuSign connection"), "{refused}");
        })
        .await;
    }

    #[test]
    fn only_completed_identifiable_retainers_with_the_client_can_be_reconciled() {
        let value = json!({
            "envelopeId": Uuid::now_v7(),
            "status": "completed",
            "completedDateTime": "2026-05-03T18:00:00-07:00",
            "envelopeDocuments": [{"name":"Engagement Agreement.pdf"}],
            "signers": [{"name":"Test Client","email":"client@example.test","status":"completed",
                         "signedDateTime":"2026-05-03T18:00:00-07:00"}]
        });
        let envelope = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            completed_retainer(&envelope, "client@example.test")
                .unwrap()
                .date_naive()
                .to_string(),
            "2026-05-03"
        );
        assert!(completed_retainer(&envelope, "other@example.test").is_err());
        for (path, refusal) in [
            ("/status", json!("sent")),
            ("/status", json!("delivered")),
            ("/status", json!("declined")),
            ("/status", json!("voided")),
            ("/signers/0/status", json!("sent")),
            ("/envelopeDocuments/0/name", json!("Court notice.pdf")),
        ] {
            let mut invalid = value.clone();
            *invalid.pointer_mut(path).unwrap() = refusal;
            assert!(completed_retainer(
                &serde_json::from_value(invalid).unwrap(),
                "client@example.test"
            )
            .is_err());
        }
    }
}
