//! LAW-586 against PostgreSQL and object storage: a completed envelope files
//! one canonical signed copy and certificate however often it is delivered,
//! and a missing signed copy is flagged. Rendering an onboarding letter for
//! review keeps the PDF on the notation and files nothing as onboarding.
//! LAW-666: the completed copies record the retainer revision the letter
//! pinned, and a later revision leaves them on it.
use std::sync::Arc;

use uuid::Uuid;

use crate::signature::CompletedDocuments;

async fn onboarding_matter() -> (
    store::application_store::ApplicationStore,
    Arc<dyn cloud::StorageService>,
    Uuid,
    Uuid,
    tempfile::TempDir,
) {
    let db = store::application_store::ApplicationStore::uninitialized();
    let notation = store::test_support::seed_notation(&db).await;
    let project = store::notations::find_by_id(&db, notation)
        .await
        .unwrap()
        .unwrap()
        .project_id;
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn cloud::StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    (db, storage, notation, project, root)
}

fn names(assets: &[store::assets::Asset]) -> Vec<String> {
    let mut names = assets
        .iter()
        .filter_map(|asset| asset.slug.clone().or_else(|| asset.filename.clone()))
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test]
async fn rendering_an_onboarding_letter_for_review_files_no_onboarding_document() {
    store::test_support::with_postgres(async {
        let (db, storage, notation, project, _root) = onboarding_matter().await;
        let storage_key = store::notations::document_pdf_storage_key(notation);
        let payload = workflows::DocumentPayload::Typst {
            storage_key: storage_key.clone(),
            typst_source: "Synthetic engagement letter for review".into(),
            letterhead_logo_base64: None,
        };
        for _ in 0..2 {
            workflows::dispatch_generate_pdf(&storage, Some(&db), notation, &payload)
                .await
                .unwrap();
        }
        let stored = storage.get(&storage_key).await.unwrap();
        assert!(stored.bytes.starts_with(b"%PDF"));
        let assets = store::assets::for_project(&db, project).await.unwrap();
        assert!(
            assets.is_empty(),
            "review render filed {:?}",
            names(&assets)
        );
        assert!(assets.iter().all(|asset| asset.slug.is_some()));
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let (opening, _) = store::onboarding::filed_documents(&pg, &[project])
            .await
            .unwrap();
        assert!(
            !opening.contains(&project),
            "review render marked onboarding filed"
        );
        let code = store::projects::find_by_id(&db, project)
            .await
            .unwrap()
            .unwrap()
            .code;
        assert_eq!(
            store::projects::onboarding_status(&db, project, &code)
                .await
                .unwrap(),
            store::projects::OnboardingStatus::Pitch
        );
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One completion, its re-deliveries, and the status read.
async fn a_completed_envelope_files_one_canonical_copy_and_a_missing_copy_is_flagged() {
    store::test_support::with_postgres(async {
        let (db, storage, notation, project, _root) = onboarding_matter().await;
        let envelope = Uuid::now_v7().to_string();
        let provider = store::signatures::SignatureProvider::DocuSign;
        store::signatures::record_request(&db, notation, provider, &envelope)
            .await
            .unwrap();
        let signed_on = chrono::NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let docs = || CompletedDocuments {
            signed_pdf: pdf::render("Synthetic signed engagement letter").unwrap(),
            certificate_pdf: pdf::render("Synthetic certificate of completion").unwrap(),
        };
        // The webhook, a re-delivery, and an adoption of the same envelope.
        for suffix in [None, None, Some(envelope.as_str())] {
            super::file_completed_documents(
                &db, &storage, &envelope, notation, signed_on, suffix, docs(),
            )
            .await
            .unwrap();
        }
        let filed = store::assets::for_project(&db, project).await.unwrap();
        assert_eq!(
            names(&filed),
            [
                "2026.11.02_engagement-letter_certificate.pdf",
                "2026.11.02_engagement-letter_signed.pdf"
            ]
        );
        let id = envelope.parse().unwrap();
        let recovered = store::assets::for_docusign_envelope(&db, project, id)
            .await
            .unwrap();
        assert_eq!(names(&filed), names(&recovered));
        for asset in &recovered {
            let original = filed.iter().find(|row| row.id == asset.id).unwrap();
            assert_eq!(asset.sha256_hex, original.sha256_hex);
            if asset.slug.as_deref().unwrap().ends_with("_certificate.pdf") {
                assert_eq!(asset.visibility, "internal");
            }
        }
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let before = store::onboarding::evidence(&pg, project).await.unwrap();
        assert!(!before.official, "not official until the envelope completes");
        store::signatures::stamp_signed(&db, provider, &envelope, "2026-11-02T18:00:00Z")
            .await
            .unwrap();
        let evidence = store::onboarding::evidence(&pg, project).await.unwrap();
        assert!(evidence.official);
        assert_eq!(
            evidence.signed_pdf.as_deref(),
            Some("2026.11.02_engagement-letter_signed.pdf")
        );
        assert_eq!(
            evidence.certificate.as_deref(),
            Some("2026.11.02_engagement-letter_certificate.pdf")
        );
        assert!(evidence.missing.is_empty(), "{:?}", evidence.missing);

        // A legacy-named copy of the same bytes is the duplicate the check names.
        let signed = filed
            .iter()
            .find(|asset| asset.slug.as_deref() == Some("2026.11.02_engagement-letter_signed.pdf"))
            .unwrap();
        sqlx::query(
            "INSERT INTO asset (storage_key,content_type,byte_size,sha256_hex,project_id,filename,kind,source,slug)
             SELECT storage_key,content_type,byte_size,sha256_hex,project_id,'document.pdf',kind,'upload','document.pdf'
             FROM asset WHERE id=$1",
        )
        .bind(signed.id)
        .execute(pg.pool())
        .await
        .unwrap();
        let duplicated = store::onboarding::evidence(&pg, project).await.unwrap();
        assert!(
            duplicated
                .missing
                .iter()
                .any(|message| message.contains("more than once") && message.contains("document.pdf")),
            "{:?}",
            duplicated.missing
        );

        sqlx::query("UPDATE asset SET deleted_at=now() WHERE project_id=$1 AND kind='onboarding' AND (slug LIKE '%signed.pdf' OR slug='document.pdf')")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let flagged = store::onboarding::evidence(&pg, project).await.unwrap();
        assert!(flagged.official);
        assert_eq!(flagged.signed_pdf, None);
        assert_eq!(flagged.missing.len(), 1, "{:?}", flagged.missing);
        assert!(flagged.missing[0].contains("no signed engagement letter PDF"));
        assert!(
            flagged.missing[0]
                .contains("Filed onboarding PDFs: 2026.11.02_engagement-letter_certificate.pdf."),
            "{:?}",
            flagged.missing
        );

        // `site document upload` once filed PDFs as octet-stream; the `.pdf`
        // name still counts, with the filed row untouched (ENG-1450).
        sqlx::query("UPDATE asset SET content_type='application/octet-stream' WHERE project_id=$1 AND kind='onboarding'")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let octet = store::onboarding::evidence(&pg, project).await.unwrap();
        assert_eq!(
            octet.certificate.as_deref(),
            Some("2026.11.02_engagement-letter_certificate.pdf")
        );
    })
    .await;
}

#[tokio::test]
async fn external_completion_files_two_classifiable_document_pointers_on_replay() {
    store::test_support::with_required_postgres(async {
        let (db, storage, _, project, _root) = onboarding_matter().await;
        let id = Uuid::now_v7();
        let envelope = serde_json::from_value(serde_json::json!({
            "envelopeId": id,
            "status": "completed",
            "completedDateTime": "2026-11-02T18:00:00Z",
            "envelopeDocuments": [{"name": "Synthetic Form.pdf"}]
        }))
        .unwrap();
        for _ in 0..2 {
            super::file_external_completion(
                &db,
                &storage,
                project,
                &envelope,
                CompletedDocuments {
                    signed_pdf: pdf::render("Synthetic signed document").unwrap(),
                    certificate_pdf: pdf::render("Synthetic certificate").unwrap(),
                },
                "unclassified",
                None,
            )
            .await
            .unwrap();
        }
        let filed = store::assets::for_project(&db, project).await.unwrap();
        assert_eq!(filed.len(), 2);
        for suffix in ["certificate", "signed"] {
            let slug = format!("2026.11.02_synthetic-form-{id}_{suffix}.pdf");
            let asset = filed
                .iter()
                .find(|row| row.slug.as_deref() == Some(&slug))
                .unwrap();
            assert_eq!(asset.kind.as_deref(), Some("unclassified"));
            assert_eq!(
                store::document_pointers::envelope_id_from_asset_metadata(asset.metadata.as_ref()),
                Some(id)
            );
        }
    })
    .await;
}

/// A synthetic Brand retainer library with revisions `@1` and `@2`.
const RETAINERS: &str = r"
sample_divorce_retainer@1:
  effective: 2026-01-01
  flat_fee_usd: 1500
  installments: [{amount_usd: 1500, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  body: |
    The flat fee for this engagement is {{flat_fee}}, payable:

    {{installments}}

    {{refund}}
sample_divorce_retainer@2:
  effective: 2026-06-01
  flat_fee_usd: 2500
  installments: [{amount_usd: 1250, due: on signing}, {amount_usd: 1250, due: 30 days after signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  body: |
    The flat fee for this engagement is {{flat_fee}}, payable:

    {{installments}}

    {{refund}}
";

const THIRD: &str = r"
sample_divorce_retainer@3:
  effective: 2027-01-01
  flat_fee_usd: 3000
  installments: [{amount_usd: 3000, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  body: |
    The flat fee for this engagement is {{flat_fee}}, payable:

    {{installments}}

    {{refund}}
";

/// The shared onboarding letter, pinning `retainer` and placing its slot.
fn sample_letter(retainer: &str) -> String {
    include_str!("../../../templates/notations/neon_law/onboarding__letter.md").replacen(
        "kind: onboarding\n",
        &format!("kind: onboarding\nretainer: {retainer}\n"),
        1,
    ) + "\n## Retainer\n\n{{> retainer}}\n"
}

/// LAW-666's synthetic acceptance check: `@1` then `@2` are published, a
/// sample letter pins and renders `@2`, the completed envelope's copies record
/// `@2` as `onboarding`, and publishing `@3` leaves the executed letter on `@2`.
#[tokio::test]
async fn an_executed_engagement_stays_on_the_retainer_revision_it_was_signed_under() {
    store::test_support::with_postgres(async {
        let (db, storage, seeded, project, _root) = onboarding_matter().await;
        let first = RETAINERS
            .split("sample_divorce_retainer@2:")
            .next()
            .unwrap();
        let first = rules::retainers::library_clauses(first).unwrap();
        assert!(rules::clauses::compile_for_firm(
            &sample_letter("sample_divorce_retainer@2"),
            &first
        )
        .unwrap_err()
        .contains("unknown retainer"));

        let second = rules::retainers::library_clauses(RETAINERS).unwrap();
        let template = store::template_source::persist_with_clauses(
            &db,
            &storage,
            store::templates::Scope::Project(project),
            "sample_onboarding",
            sample_letter("sample_divorce_retainer@2"),
            "a".repeat(40),
            &second,
        )
        .await
        .unwrap()
        .template;
        assert_eq!(template.kind.as_deref(), Some("onboarding"));
        let person = store::notations::find_by_id(&db, seeded)
            .await
            .unwrap()
            .unwrap()
            .person_id;
        let notation = store::notations::create(
            &db,
            &store::notations::NewNotation::new(template.id, person, project, "BEGIN"),
        )
        .await
        .unwrap()
        .id;

        let envelope = Uuid::now_v7().to_string();
        super::file_completed_documents(
            &db,
            &storage,
            &envelope,
            notation,
            chrono::NaiveDate::from_ymd_opt(2026, 6, 2).unwrap(),
            None,
            CompletedDocuments {
                signed_pdf: pdf::render("Synthetic signed engagement letter").unwrap(),
                certificate_pdf: pdf::render("Synthetic certificate of completion").unwrap(),
            },
        )
        .await
        .unwrap();
        let filed = store::assets::for_project(&db, project).await.unwrap();
        assert_eq!(filed.len(), 2);
        for asset in &filed {
            assert_eq!(asset.kind.as_deref(), Some("onboarding"));
            assert_eq!(
                store::document_pointers::retainer_from_asset_metadata(asset.metadata.as_ref())
                    .as_deref(),
                Some("sample_divorce_retainer@2")
            );
        }

        let third = rules::retainers::parse_library(&format!("{RETAINERS}{THIRD}")).unwrap();
        let body = store::templates::body(&db, &storage, &template)
            .await
            .unwrap();
        assert!(body.contains("The flat fee for this engagement is $2,500"));
        let pin = rules::retainers::pinned(&body).unwrap();
        assert_eq!(pin.source, "sample_divorce_retainer@2");
        assert!(body.contains("$2,500") && !body.contains("$3,000"));
        let library3 = third
            .iter()
            .map(rules::retainers::Revision::to_clause)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(rules::retainers::advisories(&body, &library3).is_empty());
        let usage = crate::api::retainer_usage_api::report(
            &third,
            vec![(
                pin.clone(),
                crate::api::retainer_usage_api::ProjectPin {
                    project: "sample-matter".into(),
                    pin: pin.label(),
                    notation: notation.to_string(),
                },
            )],
        );
        let second_revision = usage
            .iter()
            .find(|revision| revision.source == "sample_divorce_retainer@2")
            .unwrap();
        assert_eq!(second_revision.projects[0].project, "sample-matter");
        assert!(usage
            .iter()
            .find(|revision| revision.source == "sample_divorce_retainer@3")
            .is_some_and(|revision| revision.current && revision.projects.is_empty()));
    })
    .await;
}

/// A prepared engagement-letter packet files its completed copies as
/// `onboarding` with the retainer it recorded, never `unclassified`.
#[tokio::test]
async fn a_prepared_onboarding_packet_files_as_onboarding_with_its_retainer() {
    store::test_support::with_postgres(async {
        let (db, storage, _, project, _root) = onboarding_matter().await;
        let id = Uuid::now_v7();
        let envelope = serde_json::from_value(serde_json::json!({
            "envelopeId": id,
            "status": "completed",
            "completedDateTime": "2026-06-02T18:00:00Z",
            "envelopeDocuments": [{"name": "Limited Scope Letter.pdf"}]
        }))
        .unwrap();
        super::file_external_completion(
            &db,
            &storage,
            project,
            &envelope,
            CompletedDocuments {
                signed_pdf: pdf::render("Synthetic signed letter").unwrap(),
                certificate_pdf: pdf::render("Synthetic certificate").unwrap(),
            },
            "onboarding",
            Some("sample_divorce_retainer@2 negotiation"),
        )
        .await
        .unwrap();
        let filed = store::assets::for_project(&db, project).await.unwrap();
        assert_eq!(filed.len(), 2);
        for asset in filed {
            assert_eq!(asset.kind.as_deref(), Some("onboarding"));
            assert_eq!(
                store::document_pointers::retainer_from_asset_metadata(asset.metadata.as_ref())
                    .as_deref(),
                Some("sample_divorce_retainer@2 negotiation")
            );
        }
    })
    .await;
}
