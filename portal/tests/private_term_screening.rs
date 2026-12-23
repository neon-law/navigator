//! Private-term screening through the full router and embedded policy.
//! An Owner CLI session must complete the check; a scoped session is refused.

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use model::private_term_screening::Batch;
use portal::session::{now_unix_secs, DocumentScope, SessionScope, SessionSource, SessionStore};
use store::persons::{NewPerson, Role};
use tower::ServiceExt;

async fn screening_app(db: store::application_store::ApplicationStore) -> axum::Router {
    let mut state = portal::test_support::app_state(db).await;
    state.policy = portal::policy::PolicyClient::embedded().expect("embedded policy compiles");
    portal::router(state)
}

fn token(
    person_id: uuid::Uuid,
    role: Role,
    source: SessionSource,
    scope: Option<SessionScope>,
) -> String {
    SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&portal::SessionData {
        sub: "synthetic-screening-actor".into(),
        email: None,
        person_id: Some(person_id),
        exp: now_unix_secs() + 60,
        role,
        csrf_token: "synthetic-csrf".into(),
        source,
        provider: None,
        authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
        email_verified: false,
        scope,
    })
}

async fn post(app: &axum::Router, bearer: &str) -> (StatusCode, serde_json::Value) {
    let candidate = model::private_term_screening::fingerprint("ordinary text").unwrap();
    let (_batch, request) = Batch::blind(&[candidate], Vec::new()).unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/app/api/private-term-screening")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&request).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn an_owner_cli_session_completes_project_screening() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let owner = store::persons::create(
            &db,
            &NewPerson::with_role("Synthetic Owner", "owner-screen@example.com", Role::Owner),
        )
        .await
        .unwrap();
        let project = store::test_support::seed_project(&db, "Synthetic screening matter").await;
        store::projects::add_participation(&db, project.id, owner.id, "lawyer")
            .await
            .unwrap();
        let app = screening_app(db).await;

        let (status, body) = post(
            &app,
            &token(owner.id, Role::Owner, SessionSource::Cli, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("evaluations").is_some(), "{body}");

        let (status, body) = post(
            &app,
            &token(
                owner.id,
                Role::Owner,
                SessionSource::Ci,
                Some(SessionScope::Document(DocumentScope {
                    project_id: project.id,
                    project_code: project.code.clone(),
                })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "scope_violation");
    })
    .await;
}
