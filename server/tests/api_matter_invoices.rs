//! A reviewed advance creates one unsent state-account draft without recording work.
use std::{path::Path, sync::Arc};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    firm_secrets,
    persons::{self, NewPerson, Role},
    postgres::PostgresDb,
    projects,
};
use tower::ServiceExt as _;
use uuid::Uuid;
use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

#[path = "common/bearer.rs"]
mod bearer_common;

#[tokio::test]
async fn a_reviewed_advance_creates_one_unsent_state_account_draft_without_work() {
    store::test_support::with_postgres(exercise_advance()).await;
}

#[allow(clippy::too_many_lines)] // The scenario verifies reservation, routing, and replay together.
async fn exercise_advance() {
    let db = ApplicationStore::uninitialized();
    let pg = PostgresDb::application().await.unwrap();
    let (firm, actor) = store::test_support::seed_firm_with_new_brand(&db, "advance-fixture").await;
    let entity = store::firms::find_by_id(&db, firm)
        .await
        .unwrap()
        .unwrap()
        .entity_id
        .unwrap();
    let jurisdiction: Uuid = sqlx::query_scalar(
        "INSERT INTO jurisdiction(name,code,jurisdiction_type) VALUES ('Synthetic State','NV','state') RETURNING id",
    ).fetch_one(pg.pool()).await.unwrap();
    let project = projects::create(
        &db,
        &projects::NewProject {
            code: "synthetic-advance".into(),
            name: "Synthetic advance".into(),
            brand: "advance-fixture".into(),
            status: "open".into(),
            entity_id: entity,
            firm_id: Some(firm),
            jurisdiction_id: Some(jurisdiction),
            ..projects::NewProject::default()
        },
    )
    .await
    .unwrap();
    let client = persons::create(
        &db,
        &NewPerson::with_role("Synthetic Client", "advance@example.test", Role::Client),
    )
    .await
    .unwrap();
    projects::add_participation(&db, project.id, client.id, "client")
        .await
        .unwrap();
    projects::add_participation(&db, project.id, actor, "admin")
        .await
        .unwrap();

    let stripe = MockServer::start().await;
    let kms = Arc::new(cloud::FakeKms::new("synthetic-advance-test-kms"));
    std::env::set_var("NAVIGATOR_ENVIRONMENT", "dev");
    std::env::set_var("NAVIGATOR_STRIPE_API_BASE", stripe.uri());
    std::env::set_var(
        "NAVIGATOR_STRIPE_TRUST_ROUTES",
        json!([
            {"firm":firm,"state":"NV","account":"acct_AdvanceState","dedicated_nevada":true}
        ])
        .to_string(),
    );
    assert_eq!(
        firm_secrets::stripe_mode().unwrap(),
        firm_secrets::Mode::Sandbox
    );
    firm_secrets::put(
        &db,
        firm_secrets::SecretPutRequest {
            actor_role: Role::Admin,
            actor_person_id: Some(actor),
            firm_id: firm,
            provider: firm_secrets::IntegrationProvider::Stripe,
            kind: firm_secrets::IntegrationSecretKind::StripeNevadaAppKey,
            value: "rk_test_example",
        },
        kms.as_ref(),
    )
    .await
    .unwrap();
    let request_id = Uuid::new_v4();
    mount_synthetic_stripe(&stripe, request_id, client.id).await;

    let mut state = portal::test_support::app_state(db).await;
    state.runtime_kms = kms;
    let router = server::neon_router(state, Path::new(portal::DEFAULT_PUBLIC_DIR));
    let url = format!("/app/api/projects/{}/invoices", project.id);
    let auth = bearer_common::bearer(actor, Role::Admin);
    let advance = json!({"advance":{
        "request_id": request_id,"amount_cents":12345,"description":"Synthetic advance deposit",
        "stripe_account_id":"acct_AdvanceState"
    }});
    let mut changed = advance.clone();
    changed["advance"]["stripe_account_id"] = json!("acct_WrongState");
    assert_eq!(
        draft(&router, &url, &auth, &changed).await.0,
        StatusCode::CONFLICT
    );
    let mut operating = advance.clone();
    operating["operating_reason"] = json!("Synthetic reason");
    assert_eq!(
        draft(&router, &url, &auth, &operating).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, first) = draft(&router, &url, &auth, &advance).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["advance"], true);
    assert_eq!(first["stripe_invoice_id"], "in_AdvanceFixture");
    assert_eq!(first["total_cents"], 12345);
    assert_eq!(first["consumed_time_entries"], 0);
    assert_eq!(first["consumed_costs"], 0);
    assert_eq!(first["line_items"].as_array().unwrap().len(), 1);
    assert_eq!(
        draft(&router, &url, &auth, &advance).await,
        (StatusCode::OK, first.clone())
    );

    let status: (String, String, String, bool) = sqlx::query_as(
        "SELECT status,destination,trust_state,composition->'advance' = 'true'::jsonb
         FROM matter_invoice WHERE project_id=$1",
    )
    .bind(project.id)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(status, ("draft".into(), "trust".into(), "NV".into(), true));
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM time_entry WHERE project_id=$1")
        .bind(project.id)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(entries, 0);

    // The unsent draft is deleted in Stripe and released here; deleting it again changes nothing.
    let invoice: Uuid = sqlx::query_scalar("SELECT id FROM matter_invoice WHERE project_id=$1")
        .bind(project.id)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    let delete = format!("{url}/{invoice}/delete-draft");
    let (status, deleted) = draft(&router, &delete, &auth, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["status"], "void", "{deleted}");
    assert_eq!(
        draft(&router, &delete, &auth, &json!({})).await,
        (StatusCode::OK, deleted)
    );
    stripe.verify().await;
}

async fn draft(router: &axum::Router, url: &str, auth: &str, input: &Value) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            Request::post(url)
                .header("authorization", auth)
                .header("content-type", "application/json")
                .body(Body::from(input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 16_384)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn mount_synthetic_stripe(stripe: &MockServer, request: Uuid, person: Uuid) {
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/v1/account"))
        .and(matchers::header("Authorization", "Bearer rk_test_example"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"acct_AdvanceState"})))
        .mount(stripe)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/customers"))
        .and(matchers::body_string_contains(format!(
            "metadata%5Bnavigator_person_id%5D={person}"
        )))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"cus_AdvanceFixture","livemode":false})),
        )
        .expect(1)
        .mount(stripe)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/invoices"))
        .and(matchers::header(
            "Idempotency-Key",
            format!("{request}/invoice"),
        ))
        .and(matchers::body_string_contains("auto_advance=false"))
        .and(matchers::body_string_contains(
            "metadata%5Bnavigator_advance%5D=true",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"in_AdvanceFixture","livemode":false})),
        )
        .expect(1)
        .mount(stripe)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/invoiceitems"))
        .and(matchers::body_string_contains("amount=12345"))
        .and(matchers::body_string_contains(
            "description=Synthetic+advance+deposit",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"ii_AdvanceFixture","livemode":false})),
        )
        .expect(1)
        .mount(stripe)
        .await;
    Mock::given(matchers::method("GET")).and(matchers::path("/v1/invoices/in_AdvanceFixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"in_AdvanceFixture","livemode":false,"auto_advance":false,"status":"draft","currency":"usd","total":12345,"subtotal":12345
        }))).expect(2).mount(stripe).await;
    Mock::given(matchers::method("DELETE"))
        .and(matchers::path("/v1/invoices/in_AdvanceFixture"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"in_AdvanceFixture","deleted":true})),
        )
        .expect(1)
        .mount(stripe)
        .await;
}
