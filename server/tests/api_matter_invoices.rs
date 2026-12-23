//! Stripe draft routing and replay through the mounted invoice API.
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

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
    project_costs, projects, time_entries,
};
use tower::ServiceExt as _;
use uuid::Uuid;
use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

#[path = "common/bearer.rs"]
mod bearer_common;

#[tokio::test]
async fn stripe_drafts_keep_the_reviewed_route_and_resume_reserved_work() {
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
            {"firm":firm,"state":"NV","account":"acct_AdvanceState","dedicated":true}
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
    firm_secrets::put(
        &db,
        firm_secrets::SecretPutRequest {
            actor_role: Role::Admin,
            actor_person_id: Some(actor),
            firm_id: firm,
            provider: firm_secrets::IntegrationProvider::Stripe,
            kind: firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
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
    // Editing the unsent draft's due date keeps its id, amount, lines, and status; its reviewed lines stay.
    let update = format!("{url}/{invoice}/update");
    let (status, edited) = draft(&router, &update, &auth, &json!({"due_on": "2099-01-15"})).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["id"], json!(invoice));
    assert_eq!(edited["status"], "draft");
    assert_eq!(edited["amount_cents"], 12345);
    assert_eq!(edited["due_on"], "2099-01-15");
    assert_eq!(edited["line_items"].as_array().unwrap().len(), 1);
    let lines = json!({"lines": [{"description": "Synthetic edit", "unit_amount_cents": 500}]});
    assert_eq!(
        draft(&router, &update, &auth, &lines).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let shown = router
        .clone()
        .oneshot(
            Request::get(format!("{url}/{invoice}"))
                .header("authorization", &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(shown.status(), StatusCode::OK);
    let shown = axum::body::to_bytes(shown.into_body(), 16_384)
        .await
        .unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&shown).unwrap(), edited);

    let delete = format!("{url}/{invoice}/delete-draft");
    let (status, deleted) = draft(&router, &delete, &auth, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["status"], "void", "{deleted}");
    assert_eq!(
        draft(&router, &delete, &auth, &json!({})).await,
        (StatusCode::OK, deleted)
    );
    stripe.verify().await;
    stripe.reset().await;
    let cost = confirmed_cost(&pg, project.id, actor).await;
    exercise_batch_replay(&pg, &router, &stripe, project.id, actor, client.id, cost).await;
}

async fn confirmed_cost(pg: &PostgresDb, project: Uuid, actor: Uuid) -> Uuid {
    let storage = portal::test_support::fs_storage().await;
    project_costs::create_hand_entered(
        &ApplicationStore::uninitialized(),
        &storage,
        pg,
        project,
        actor,
        &project_costs::HandExpense {
            key: Uuid::new_v4(),
            occurred_on: "2026-01-02".parse().unwrap(),
            payee: "Synthetic court",
            category: store::documents::ExpenseCategory::CourtFilingFee,
            description: "Synthetic filing fee",
            amount_cents: 2500,
            filename: "synthetic-receipt.pdf",
            content_type: "application/pdf",
            bytes: b"%PDF-1.7\n% Synthetic filing receipt\n",
        },
    )
    .await
    .unwrap()
    .id
}

async fn exercise_batch_replay(
    pg: &PostgresDb,
    router: &axum::Router,
    stripe: &MockServer,
    project: Uuid,
    actor: Uuid,
    client: Uuid,
    cost: Uuid,
) {
    for (day, minutes) in [("2026-01-02", 20), ("2026-01-03", 40)] {
        time_entries::create(
            pg,
            project,
            actor,
            &time_entries::NewTimeEntry {
                attorney_id: actor,
                performed_on: day.parse().unwrap(),
                minutes,
                description: "Synthetic review".into(),
                activity: None,
                billable: true,
                rate_cents_per_hour: 9000,
                source: time_entries::TimeEntrySource::Manual,
            },
        )
        .await
        .unwrap();
    }
    let writes = mount_replay_stripe(stripe, client, cost).await;
    let url = format!("/app/api/projects/{project}/invoices");
    let auth = bearer_common::bearer(actor, Role::Admin);
    let (status, refused) = draft(router, &url, &auth, &json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{refused}");
    assert_eq!(refused["reason"], "provider_refused");
    let pending = store::billing_batches::pending_for_project(pg, project)
        .await
        .unwrap()
        .unwrap();
    assert!(pending.stripe_invoice_id.is_none());
    assert_eq!(pending.entry_ids.len(), 2);
    assert_eq!(pending.cost_ids, [cost]);
    assert_project_cost_link(pg, cost, "reserved", None).await;
    let reserved_invoice: Uuid = sqlx::query_scalar(
        "SELECT id FROM matter_invoice WHERE project_id = $1
          AND request_id = $2 AND status = 'pending'",
    )
    .bind(project)
    .bind(pending.id)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let reserved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM time_entry WHERE id = ANY($1)
           AND billing_status = 'reserved' AND matter_invoice_id IS NULL",
    )
    .bind(&pending.entry_ids)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(reserved, 2);

    let (status, receipt) = draft(router, &url, &auth, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["stripe_invoice_id"], "in_BatchFixture");
    assert_eq!(receipt["consumed_time_entries"], 2);
    assert_eq!(receipt["consumed_costs"], 1);
    assert_eq!(receipt["total_cents"], 11500);
    let invoice: Uuid = serde_json::from_value(receipt["matter_invoice_id"].clone()).unwrap();
    assert_eq!(invoice, reserved_invoice);
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM time_entry WHERE id = ANY($1)
           AND billing_status = 'invoiced' AND matter_invoice_id = $2",
    )
    .bind(&pending.entry_ids)
    .bind(invoice)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(linked, 2);
    assert_project_cost_link(pg, cost, "invoiced", Some(invoice)).await;
    let settled: (String, Uuid) =
        sqlx::query_as("SELECT status, matter_invoice_id FROM matter_billing_batch WHERE id = $1")
            .bind(pending.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(settled, ("completed".into(), invoice));
    let keys = writes.lock().unwrap();
    assert_eq!(
        *keys,
        BTreeSet::from([
            format!("{}/invoice", pending.id),
            format!("{}/item/0", pending.id),
            format!("{}/item/1", pending.id),
            format!("{}/item/2", pending.id),
        ])
    );
}

async fn assert_project_cost_link(
    pg: &PostgresDb,
    cost: Uuid,
    status: &str,
    invoice: Option<Uuid>,
) {
    let row: (String, Option<Uuid>) =
        sqlx::query_as("SELECT billing_status, matter_invoice_id FROM project_costs WHERE id = $1")
            .bind(cost)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(row, (status.to_owned(), invoice));
}

async fn mount_replay_stripe(
    stripe: &MockServer,
    client: Uuid,
    cost: Uuid,
) -> Arc<Mutex<BTreeSet<String>>> {
    let writes = Arc::new(Mutex::new(BTreeSet::new()));
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/v1/account"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"acct_AdvanceState"})))
        .mount(stripe)
        .await;
    // The advance already made this client's Customer on the trust account; each attempt reads it back.
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/v1/customers/cus_AdvanceFixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"cus_AdvanceFixture", "livemode":false, "name":"Synthetic Client",
            "email":"advance@example.test", "metadata":{"navigator_person_id":client}
        })))
        .expect(2)
        .mount(stripe)
        .await;
    let invoices = Arc::clone(&writes);
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/invoices"))
        .and(matchers::body_string_contains("auto_advance=false"))
        .respond_with(move |request: &wiremock::Request| {
            invoices.lock().unwrap().insert(stripe_write_key(request));
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"in_BatchFixture","livemode":false}))
        })
        .expect(2)
        .mount(stripe)
        .await;
    let items = Arc::clone(&writes);
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/invoiceitems"))
        .respond_with(move |request: &wiremock::Request| {
            let key = stripe_write_key(request);
            let first_write = items.lock().unwrap().insert(key.clone());
            if key.ends_with("/item/2") {
                let form = String::from_utf8_lossy(&request.body);
                assert!(form.contains(&format!("metadata%5Bproject_cost_id%5D={cost}")));
                assert!(form.contains("amount=2500"));
                // The provider records the expense item but the caller loses its response.
                if first_write {
                    return ResponseTemplate::new(500);
                }
            }
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"ii_BatchFixture","livemode":false}))
        })
        .expect(6)
        .mount(stripe)
        .await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/v1/invoices/in_BatchFixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"in_BatchFixture","livemode":false,"auto_advance":false,
            "status":"draft","currency":"usd","total":11500,"subtotal":11500
        })))
        .expect(1)
        .mount(stripe)
        .await;
    writes
}

fn stripe_write_key(request: &wiremock::Request) -> String {
    request.headers["idempotency-key"]
        .to_str()
        .unwrap()
        .to_owned()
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
        }))).expect(4).mount(stripe).await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/invoices/in_AdvanceFixture"))
        .and(matchers::body_string_contains("due_date=4072204799"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"in_AdvanceFixture","livemode":false})),
        )
        .expect(1)
        .mount(stripe)
        .await;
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
