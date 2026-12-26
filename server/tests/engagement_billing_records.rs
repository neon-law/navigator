//! The declared Engagement and Billing Matter Page uses the filed retainer
//! after the Project removes its Draft.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use store::application_store::ApplicationStore;
use store::documents::{
    ingest_bytes_as, visibility, DocumentIdentity, IngestArgs, IngestedDocument,
};
use store::onboarding::{evidence, reconcile_docusign_retainer, VerifiedDocusignRetainer};
use store::persons::{NewPerson, Role};
use store::postgres::PostgresDb;
use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres};
use tower::ServiceExt;
use uuid::Uuid;

const CLIENT_EMAIL: &str = "engagement-client@example.test";
const SIGNED_NAME: &str = "2026.12.10_engagement-letter_signed.pdf";
const INTERNAL_NAME: &str = "internal-engagement-copy.pdf";
const SIGNED_PDF: &[u8] = b"%PDF-1.7\n% Synthetic signed engagement revision\n%%EOF\n";

async fn signed_in_get(
    app: &axum::Router,
    path: &str,
    person: Uuid,
    role: Role,
) -> axum::response::Response {
    let mut session = portal::SessionData::fresh("engagement-fixture", role);
    session.person_id = Some(person);
    let token = portal::SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
    app.clone()
        .oneshot(
            Request::get(path)
                .header(header::HOST, "www.neonlaw.com")
                .header(
                    header::COOKIE,
                    format!("{}={token}", portal::session::SESSION_COOKIE_NAME),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn file_retainer(
    db: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: Uuid,
    filename: &str,
    visibility: &str,
    bytes: &[u8],
) -> IngestedDocument {
    ingest_bytes_as(
        db,
        storage,
        &IngestArgs {
            project_id: project,
            source: "upload",
            filename,
            kind: "onboarding",
            content_type: "application/pdf",
            description: None,
            visibility,
            secondary_storage_key: None,
        },
        &DocumentIdentity {
            slug: Some(filename),
            ..Default::default()
        },
        bytes,
    )
    .await
    .unwrap()
}

async fn assert_filed_engagement(
    app: &axum::Router,
    project_code: &str,
    asset: Uuid,
    person: Uuid,
    role: Role,
    base: &str,
) {
    let lens = if role.is_lawyer_tier() {
        "lawyer"
    } else {
        "client"
    };
    let matter_path = format!("{base}/projects/{project_code}");
    let page = signed_in_get(app, &format!("{matter_path}/engagement"), person, role).await;
    let status = page.status();
    let html = String::from_utf8(
        to_bytes(page.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{matter_path}: {html}");
    assert!(html.contains(&format!(r#"data-lens="{lens}""#)));
    let letter = html
        .split_once(r#"data-section="engagement_letter""#)
        .expect("the declared section is rendered")
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    let document_path = format!("{matter_path}/documents/{asset}");
    assert!(letter.contains(r#"data-state="executed""#));
    assert!(letter.contains(&format!(r#"href="{document_path}""#)));
    assert!(letter.contains(SIGNED_NAME));
    assert!(letter.contains("Signed through DocuSign on 2026-12-10"));
    assert!(!letter.contains("engagement-letter-draft"));
    assert!(!letter.contains("No engagement letter is on file yet"));
    assert_eq!(letter.contains(INTERNAL_NAME), lens == "lawyer");

    let document = signed_in_get(app, &document_path, person, role).await;
    assert_eq!(document.status(), StatusCode::OK);
    let download = signed_in_get(app, &format!("{document_path}/download"), person, role).await;
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(download.headers()[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        &to_bytes(download.into_body(), usize::MAX).await.unwrap()[..],
        SIGNED_PDF
    );
}

async fn declare_engagement_billing_page(db: &ApplicationStore, project: Uuid) {
    let declaration = serde_yaml::from_str::<serde_yaml::Value>(
        r"
pages:
  - slug: engagement
    kind: engagement_billing_records
    title: Engagement and billing
    lenses:
      lawyer: [engagement_letter, invoice, prebill_review, boundary_note, provenance_statement]
      client: [engagement_letter, invoice, boundary_note, provenance_statement]
",
    )
    .unwrap();
    let pages = rules::pages::entries(declaration.as_mapping().unwrap()).unwrap();
    store::matter_pages::replace_for_project(db, project, &pages)
        .await
        .unwrap();
}

async fn show_filed_retainer(pg: &PostgresDb) {
    let db = ApplicationStore::from(pg.clone());
    let (firm, lawyer) = seed_firm_with_new_brand(&db, "neon").await;
    let project = seed_project_on_firm(&db, Some(firm), "Synthetic engagement").await;
    let other_project = seed_project_on_firm(&db, Some(firm), "Synthetic second engagement").await;
    let client = store::persons::create(&db, &NewPerson::new("Synthetic client", CLIENT_EMAIL))
        .await
        .unwrap()
        .id;

    store::projects::add_participation(&db, project.id, lawyer, "lawyer")
        .await
        .unwrap();
    for matter in [&project, &other_project] {
        store::projects::add_participation(&db, matter.id, client, "client")
            .await
            .unwrap();
    }
    store::projects::designate_dri(&db, project.id, client, store::projects::DriSide::Client)
        .await
        .unwrap();

    declare_engagement_billing_page(&db, project.id).await;

    let directory = tempfile::tempdir().unwrap();
    let mut state = portal::test_support::app_state(db.clone()).await;
    state.storage = Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
    let filed = file_retainer(
        &db,
        &state.storage,
        project.id,
        SIGNED_NAME,
        visibility::CLIENT,
        SIGNED_PDF,
    )
    .await;
    let internal = file_retainer(
        &db,
        &state.storage,
        project.id,
        INTERNAL_NAME,
        visibility::INTERNAL,
        b"%PDF-1.7\n% Synthetic internal copy\n%%EOF\n",
    )
    .await;

    let verified = VerifiedDocusignRetainer {
        asset_id: filed.asset_id,
        project_id: project.id,
        firm_id: firm,
        client_id: client,
        client_email: CLIENT_EMAIL,
        slug: SIGNED_NAME,
        sha256: &filed.sha256_hex,
        envelope_id: Uuid::now_v7(),
        completed_at: "2026-12-10T10:11:12-08:00".parse().unwrap(),
    };
    assert!(reconcile_docusign_retainer(pg, &verified, true)
        .await
        .unwrap());
    assert!(evidence(pg, project.id).await.unwrap().official);
    assert!(store::notations::list_by_project(&db, project.id)
        .await
        .unwrap()
        .is_empty());

    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    for (person, role, base) in [
        (lawyer, Role::Admin, "/app"),
        (client, Role::Client, "/portal"),
    ] {
        assert_filed_engagement(&app, &project.code, filed.asset_id, person, role, base).await;
    }

    for path in [
        format!(
            "/portal/projects/{}/documents/{}/download",
            project.code, internal.asset_id
        ),
        format!(
            "/portal/projects/{}/documents/{}/download",
            other_project.code, filed.asset_id
        ),
    ] {
        assert_eq!(
            signed_in_get(&app, &path, client, Role::Client)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn engagement_billing_records_uses_the_verified_signed_copy_without_a_draft() {
    with_required_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        // SSR runs in a separate Dioxus task, outside the fixture's task-local connection.
        for (key, value) in [
            ("NAVIGATOR_POSTGRES_HOST", "127.0.0.1".to_owned()),
            ("NAVIGATOR_POSTGRES_PORT", store::test_support::postgres_test_port().to_string()),
            ("NAVIGATOR_POSTGRES_DATABASE", database),
            ("NAVIGATOR_POSTGRES_USER", "postgres".to_owned()),
            ("NAVIGATOR_POSTGRES_PASSWORD", "synthetic".to_owned()),
            ("NAVIGATOR_POSTGRES_SSLMODE", "disable".to_owned()),
        ] {
            std::env::set_var(key, value);
        }
        std::env::remove_var("NAVIGATOR_POSTGRES_ROOT_CERT");
        show_filed_retainer(&pg).await;
        sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid()")
            .execute(pg.pool())
            .await
            .unwrap();
    })
    .await;
}
