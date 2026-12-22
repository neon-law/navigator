//! `POST /app/api/authorities` accepts `court_rule` as an Authority class
//! and stores that class on the global row.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use serde_json::{json, Value};
use store::persons::{NewPerson, Role};
use tower::ServiceExt;

#[tokio::test]
async fn create_accepts_and_stores_a_court_rule_authority() {
    store::test_support::with_postgres(run()).await;
}

async fn send(app: &Router, session: &portal::SessionData, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/app/api/authorities")
                .extension(session.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn api(application_store: store::application_store::ApplicationStore) -> Router {
    let state = portal::test_support::app_state(application_store).await;
    portal::api::routes().with_state(portal::api::ApiState {
        jev: None,
        application_store: state.application_store.clone(),
        email: state.email.clone(),
        bootstrap_owner_email: state.bootstrap_owner_email.clone(),
        bootstrap_company: "Synthetic Firm".into(),
        questionnaire_runtime: state.questionnaire_runtime.clone(),
        storage: state.storage.clone(),
        workflow_runtime: state.workflow_runtime.clone(),
        assets_storage: state.assets_storage.clone(),
        forms_registry: state.forms_registry.clone(),
        signature_provider: state.signature_provider.clone(),
        contract_reviewer: state.contract_reviewer.clone(),
        integration_providers: state.integration_providers.clone(),
        billing_provider: state.billing_provider.clone(),
        canonical_base_url: None,
    })
}

fn session(person: &store::persons::Person, role: Role) -> portal::SessionData {
    portal::SessionData {
        person_id: Some(person.id),
        ..portal::SessionData::fresh(person.email.clone(), role)
    }
}

async fn run() {
    let application_store = store::application_store::ApplicationStore::uninitialized();
    let lawyer = store::persons::create(
        &application_store,
        &NewPerson::with_role(
            "Synthetic Lawyer",
            "court-rule-lawyer@example.com",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    let app = api(application_store.clone()).await;
    let archive = base64::engine::general_purpose::STANDARD.encode(b"synthetic court rule text");
    let (status, body) = send(
        &app,
        &session(&lawyer, Role::Lawyer),
        json!({
            "class": "court_rule",
            "citation": "Synth. R. Civ. P. 6(a)",
            "title": "Synthetic computation of time",
            "archive_base64": archive,
            "content_type": "text/plain",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["class"], "court_rule", "{body}");
    let stored = store::authorities::find(
        &application_store,
        store::authorities::AuthorityLookup::Citation("Synth. R. Civ. P. 6(a)"),
    )
    .await
    .unwrap()
    .expect("the court-rule Authority is stored");
    assert_eq!(stored.class, "court_rule");
    assert_eq!(stored.title, "Synthetic computation of time");
}
