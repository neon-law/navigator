//! Billing review and routing for receipt-backed California expenses.
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use store::{
    application_store::ApplicationStore,
    firm_secrets::{self, IntegrationProvider, IntegrationSecretKind, SecretPutRequest},
    persons::{self, NewPerson, Role},
    postgres::PostgresDb,
    project_costs, projects,
};
use tower::ServiceExt as _;
use uuid::Uuid;

#[tokio::test]
async fn california_expense_requires_california_iolta() {
    if std::env::var_os("NAV_TEST_COST_BILLING_CHILD").is_none() {
        // The page renderer reads the same disposable database from its own tasks.
        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let options = pg.pool().connect_options();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "california_expense_requires_california_iolta",
                    "--exact",
                    "--nocapture",
                ])
                .env("NAV_TEST_COST_BILLING_CHILD", "1")
                .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
                .env("NAVIGATOR_POSTGRES_PORT", options.get_port().to_string())
                .env(
                    "NAVIGATOR_POSTGRES_DATABASE",
                    options.get_database().unwrap(),
                )
                .env("NAVIGATOR_POSTGRES_USER", "postgres")
                .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
                .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
                .status()
                .unwrap();
            assert!(status.success());
        })
        .await;
        return;
    }

    Box::pin(exercise_billing_review()).await;
}

async fn california_project(
    db: &ApplicationStore,
    pg: &PostgresDb,
) -> (projects::Project, Uuid, Uuid) {
    let brand = "cost-billing-fixture";
    let (firm, actor) = store::test_support::seed_firm_with_new_brand(db, brand).await;
    let entity = store::firms::find_by_id(db, firm)
        .await
        .unwrap()
        .unwrap()
        .entity_id
        .unwrap();
    let jurisdiction: Uuid = sqlx::query_scalar(
        "INSERT INTO jurisdiction(name,code,jurisdiction_type)
         VALUES ('California','CA','state') RETURNING id",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let project = projects::create(
        db,
        &projects::NewProject {
            code: "synthetic-cost-billing".into(),
            name: "Synthetic cost billing".into(),
            brand: brand.into(),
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
        db,
        &NewPerson::with_role(
            "Synthetic Client",
            "billing-client@example.test",
            Role::Client,
        ),
    )
    .await
    .unwrap();
    projects::add_participation(db, project.id, client.id, "client")
        .await
        .unwrap();
    projects::add_participation(db, project.id, actor, "admin")
        .await
        .unwrap();
    (project, firm, actor)
}

async fn exercise_billing_review() {
    let pg = PostgresDb::application().await.unwrap();
    let db = ApplicationStore::from(pg.clone());
    let (project, firm, actor) = california_project(&db, &pg).await;
    let stripe = wiremock::MockServer::start().await;
    std::env::set_var("NAVIGATOR_ENVIRONMENT", "dev");
    std::env::set_var("NAVIGATOR_STRIPE_API_BASE", stripe.uri());
    let kms = Arc::new(cloud::FakeKms::new("synthetic-cost-billing"));
    for kind in [
        IntegrationSecretKind::StripeCaliforniaAppKey,
        IntegrationSecretKind::StripeNevadaAppKey,
        IntegrationSecretKind::StripeOperatingAppKey,
    ] {
        firm_secrets::put(
            &db,
            SecretPutRequest {
                actor_role: Role::Admin,
                actor_person_id: Some(actor),
                firm_id: firm,
                provider: IntegrationProvider::Stripe,
                kind,
                value: "rk_test_fixture",
            },
            kms.as_ref(),
        )
        .await
        .unwrap();
    }
    let ca = json!({"firm":firm,"state":"CA","account":"acct_ReviewCA","dedicated":true});
    let nv = json!({"firm":firm,"state":"NV","account":"acct_ReviewNV","dedicated":true,"fallback_states":["CA"]});
    let storage = portal::test_support::fs_storage().await;
    project_costs::create_hand_entered(
        &db,
        &storage,
        &pg,
        project.id,
        actor,
        &project_costs::HandExpense {
            key: Uuid::new_v4(),
            occurred_on: "2026-01-02".parse().unwrap(),
            payee: "Synthetic Postal Counter",
            category: store::documents::ExpenseCategory::CertifiedMailAndPostage,
            description: "Synthetic certified mail",
            amount_cents: 985,
            filename: "synthetic-receipt.pdf",
            content_type: "application/pdf",
            bytes: b"%PDF-1.7\n% Synthetic certified-mail receipt\n",
        },
    )
    .await
    .unwrap();

    let mut state = portal::test_support::app_state(db.clone()).await;
    state.runtime_kms = kms;
    state.storage = storage.clone();
    state.assets_storage = storage;
    let app = server::neon_router(state, Path::new(portal::DEFAULT_PUBLIC_DIR));
    let mut session = portal::SessionData::fresh("billing-reviewer@example.test", Role::Admin);
    session.person_id = Some(actor);
    let token = portal::SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
    let cookie = format!("{}={token}", portal::session::SESSION_COOKIE_NAME);

    std::env::set_var(
        "NAVIGATOR_STRIPE_TRUST_ROUTES",
        json!([nv.clone(), ca.clone()]).to_string(),
    );
    let review = open_review(&app, &project.code, &cookie, &session.csrf_token).await;
    assert!(review.contains("Synthetic certified mail"));
    assert!(review.contains("Trust destination: California IOLTA"));
    assert!(review.contains("/CA/acct_ReviewCA"));
    assert!(review.contains("Create Stripe draft"));

    std::env::set_var(
        "NAVIGATOR_STRIPE_TRUST_ROUTES",
        json!([nv.clone()]).to_string(),
    );
    assert_no_trust_route(&app, &project, &cookie, &session.csrf_token, &token).await;

    // A route with no active credential is also unavailable.
    firm_secrets::revoke(
        &db,
        Role::Admin,
        Some(actor),
        firm,
        IntegrationProvider::Stripe,
        IntegrationSecretKind::StripeCaliforniaAppKey,
    )
    .await
    .unwrap();
    std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", json!([nv, ca]).to_string());
    assert_no_trust_route(&app, &project, &cookie, &session.csrf_token, &token).await;
    assert!(stripe.received_requests().await.unwrap().is_empty());
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM matter_billing_batch), (SELECT count(*) FROM matter_invoice),
                (SELECT count(*) FROM matter_invoice_payment), (SELECT count(*) FROM journal_posting)",
    ).fetch_one(pg.pool()).await.unwrap();
    assert_eq!(counts, (0, 0, 0, 0));
}

async fn assert_no_trust_route(
    app: &Router,
    project: &projects::Project,
    cookie: &str,
    csrf: &str,
    token: &str,
) {
    let message =
        "Configure the California IOLTA route before billing these expenses through trust.";
    let review = open_review(app, &project.code, cookie, csrf).await;
    assert!(review.contains(message));
    assert!(!review.contains("Trust destination:"));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/app/api/projects/{}/invoices", project.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["reason"], "california_iolta_route_missing");
    assert_eq!(body["message"], message);
}

async fn open_review(app: &Router, code: &str, cookie: &str, csrf: &str) -> String {
    let form = app
        .clone()
        .oneshot(
            Request::post(format!("/app/projects/{code}/invoices"))
                .header(header::HOST, "www.neonlaw.com")
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={csrf}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(form.status(), StatusCode::SEE_OTHER);
    let uri = form.headers()[header::LOCATION].to_str().unwrap();
    assert!(uri.ends_with("/billing?confirm=1"));
    let review = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header(header::HOST, "www.neonlaw.com")
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(review.status(), StatusCode::OK);
    String::from_utf8(
        to_bytes(review.into_body(), 4_000_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}
