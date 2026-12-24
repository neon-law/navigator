//! A hosted Workspace Credit top-up advances only after the Purchase's payment is verified.
use portal::credit_top_ups::{open, refresh, TopUpRefusal};
use serde_json::json;
use store::{
    credit_top_ups, firm_secrets,
    persons::{self, NewPerson, Role},
};
use wiremock::{
    matchers::{header, method, path},
    Mock, MockServer, ResponseTemplate,
};

#[tokio::test]
#[allow(clippy::too_many_lines)] // Follow one Purchase from reservation through payment and retry.
async fn checkout_retries_and_confirms_one_credit_in_the_projects_trust_account() {
    store::test_support::with_native_application_fixture(|db, pg| async move {
        let (firm, admin) = store::test_support::seed_firm_with_new_brand(&db, "sample-credit").await;
        let client = persons::create(&db, &NewPerson::with_role(
            "Synthetic Client", "credit@example.test", Role::Client,
        )).await.unwrap();
        seed_personal_project_types(&pg).await;
        let project_id = store::personal_projects::ensure_credit_project(&pg, client.id, firm, "sample-credit").await.unwrap();
        let project = store::projects::find_by_id(&db, project_id).await.unwrap().unwrap();

        let stripe = MockServer::start().await;
        std::env::set_var("NAVIGATOR_ENVIRONMENT", "dev");
        std::env::set_var("NAVIGATOR_STRIPE_API_BASE", stripe.uri());
        let account = "acct_SyntheticCredit";
        std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", json!([
            {"firm":firm,"state":"NV","account":account,"dedicated":true}
        ]).to_string());
        assert_eq!(firm_secrets::stripe_mode().unwrap(), firm_secrets::Mode::Sandbox);
        let kms = cloud::FakeKms::new("synthetic-credit-kms");
        firm_secrets::put(&db, firm_secrets::SecretPutRequest {
            actor_role: Role::Admin,
            actor_person_id: Some(admin),
            firm_id: firm,
            provider: firm_secrets::IntegrationProvider::Stripe,
            kind: firm_secrets::IntegrationSecretKind::StripeNevadaAppKey,
            value: "rk_test_example",
        }, &kms).await.unwrap();
        let mount_account = || Mock::given(method("GET")).and(path("/v1/account"))
            .and(header("Authorization", "Bearer rk_test_example"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":account})));
        mount_account().mount(&stripe).await;
        let begin = |cents| open(&db, &pg, &kms, &project, (client.id, &client.email), cents,
            "https://app.example.test/portal/profile/workspace-credit/return");
        assert!(matches!(begin(999).await, Err(TopUpRefusal::BelowMinimum)));

        // Stripe is unavailable on the first attempt, so the reserved Purchase is still recoverable.
        assert!(matches!(begin(1500).await, Err(TopUpRefusal::Stripe)));
        let purchase = sqlx::query_scalar("SELECT id FROM purchase WHERE project_id=$1")
            .bind(project_id).fetch_one(pg.pool()).await.unwrap();
        let reserved = credit_top_ups::get(&pg, purchase).await.unwrap().unwrap();
        assert!(reserved.checkout_session_id.is_none());
        assert!(!refresh(&db, &pg, &kms, &reserved).await.unwrap());
        assert!(matches!(begin(1600).await, Err(TopUpRefusal::OpenTopUp)));

        let session = "cs_test_synthetic_credit";
        let checkout = "https://checkout.stripe.com/c/pay/cs_test_synthetic_credit";
        let checkout_mock = Mock::given(method("POST")).and(path("/v1/checkout/sessions"))
            .and(header("Idempotency-Key", format!("{purchase}/top-up").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":session,"status":"open","payment_status":"unpaid", "livemode":false,
                "client_reference_id":purchase,"url":checkout,
            })))
            .expect(1).mount_as_scoped(&stripe).await;
        assert_eq!(begin(1500).await.unwrap(), checkout);
        assert_eq!(begin(1500).await.unwrap(), checkout);
        drop(checkout_mock);
        let waiting = credit_top_ups::get(&pg, purchase).await.unwrap().unwrap();
        assert_eq!(waiting.checkout_session_id.as_deref(), Some(session));
        let status_path = format!("/v1/checkout/sessions/{session}");
        for (state, payment, credit) in [("open","unpaid",false), ("complete","paid",true)] {
            let response = Mock::given(method("GET")).and(path(&status_path))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id":session,"status":state,"payment_status":payment,"livemode":false,
                    "client_reference_id":purchase,"amount_total":waiting.charge_cents(),"currency":"usd",
                    "payment_intent":{"latest_charge":{"balance_transaction":{"fee":waiting.fee_cents + 1,"currency":"usd"}}},
                })))
                .expect(1).mount_as_scoped(&stripe).await;
            assert_eq!(refresh(&db, &pg, &kms, &waiting).await.unwrap(), credit);
            assert_eq!(store::workspace_credit::balance(&pg, firm, project_id).await.unwrap().display_cents(),
                if credit { 1500 } else { 0 });
            drop(response);
        }
        let active = credit_top_ups::get(&pg, purchase).await.unwrap().unwrap();
        assert_eq!(active.state, "active");
        assert_eq!(active.stripe_fee_cents, Some(waiting.fee_cents + 1));
        assert!(refresh(&db, &pg, &kms, &active).await.unwrap());
        assert_eq!(store::workspace_credit::balance(&pg, firm, project_id).await.unwrap().display_cents(), 1500);
    }).await;
}

async fn seed_personal_project_types(pg: &store::postgres::PostgresDb) {
    sqlx::query("INSERT INTO jurisdiction(name,code,jurisdiction_type) VALUES ('Synthetic State','NV','state') ON CONFLICT DO NOTHING")
        .execute(pg.pool()).await.unwrap();
    sqlx::query("INSERT INTO jurisdiction(name,code,jurisdiction_type) VALUES ('Synthetic Country','US','country') ON CONFLICT DO NOTHING")
        .execute(pg.pool()).await.unwrap();
    sqlx::query("INSERT INTO entity_type(name) VALUES ('Human') ON CONFLICT DO NOTHING")
        .execute(pg.pool())
        .await
        .unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Follow the same profile from validation through Checkout return.
async fn profile_top_up_does_not_credit_an_unconfirmed_checkout() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;

    store::test_support::with_native_application_fixture(|db, pg| async move {
        seed_personal_project_types(&pg).await;
        let client = persons::create(
            &db,
            &NewPerson::with_role(
                "Synthetic Client",
                "credit-profile@example.test",
                Role::Client,
            ),
        )
        .await
        .unwrap();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let mut session = portal::SessionData::fresh("synthetic-subject", Role::Client);
        session.person_id = Some(client.id);
        let state = portal::test_support::app_state(db.clone()).await;
        let cookie = format!(
            "{}={}",
            portal::session::SESSION_COOKIE_NAME,
            state.sessions.encode(&session)
        );
        let router = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
        let return_path = "/portal/profile/workspace-credit/return";
        let check_return = || {
            router.clone().oneshot(
                Request::get(return_path)
                    .header("host", "www.neonlaw.com")
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let submit = |dollars: &str| {
            router.clone().oneshot(
                Request::post("/portal/profile/workspace-credit/top-up")
                    .header("host", "www.neonlaw.com")
                    .header("cookie", &cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "dollars={dollars}&_csrf={}",
                        session.csrf_token
                    )))
                    .unwrap(),
            )
        };
        assert_eq!(
            check_return().await.unwrap().headers()["location"],
            "/portal/profile#workspace-credit"
        );
        for amount in ["9", "9223372036854775807"] {
            let response = submit(amount).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                response.headers()["location"],
                "/portal/profile?top_up=minimum#workspace-credit"
            );
        }
        assert!(
            store::personal_projects::credit_project(&pg, client.id, firm)
                .await
                .unwrap()
                .is_none()
        );

        // Profile offers the personal Project before it exists; opening it twice reaches one Project.
        let open_project = |csrf: String| {
            router.clone().oneshot(
                Request::post("/portal/profile/personal-project")
                    .header("host", "www.neonlaw.com")
                    .header("cookie", &cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("_csrf={csrf}")))
                    .unwrap(),
            )
        };
        assert_eq!(
            open_project("forged".into()).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let personal = format!(
            "/portal/projects/{}",
            store::personal_projects::personal_code(client.id)
        );
        for _ in 0..2 {
            let response = open_project(session.csrf_token.clone()).await.unwrap();
            assert_eq!(response.headers()["location"], personal.as_str());
        }

        // Profile offers the Project as Signals and, on a sibling Brand, links the site that opens it.
        let project = store::personal_projects::credit_project(&pg, client.id, firm)
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE project SET brand='daybridge' WHERE id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let profile = |host: &'static str| {
            let request = Request::get("/portal/profile")
                .header("host", host)
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap();
            let router = router.clone();
            async move {
                let response = router.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{host}");
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                String::from_utf8(bytes.to_vec()).unwrap()
            }
        };
        let sibling = profile("www.vestaestateplanning.com").await;
        assert!(sibling.contains("Open Signals"));
        assert!(sibling.contains(&format!(
            r#"href="https://www.daybridgedivorce.com{personal}""#
        )));
        assert!(profile("www.daybridgedivorce.com")
            .await
            .contains(&format!(r#"href="{personal}""#)));
        assert_eq!(
            store::projects::find_by_id(&db, project)
                .await
                .unwrap()
                .unwrap()
                .name,
            "Signals"
        );
        sqlx::query("UPDATE project SET brand='neon' WHERE id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();

        // A valid amount uses that Project, but this fixture Firm has no Stripe trust route.
        assert_eq!(
            submit("15").await.unwrap().headers()["location"],
            "/portal/profile?top_up=unavailable#workspace-credit"
        );
        let project = store::personal_projects::credit_project(&pg, client.id, firm)
            .await
            .unwrap()
            .unwrap();
        let now = chrono::Utc::now();
        let purchase = credit_top_ups::open(
            &pg,
            &credit_top_ups::NewTopUp {
                person_id: client.id,
                email: &client.email,
                project_id: project,
                firm_id: firm,
                account_id: "acct_SyntheticPending",
                top_up_cents: 1500,
            },
            now,
        )
        .await
        .unwrap();
        store::purchases::record_stripe_checkout(
            &pg,
            purchase.id,
            "cs_test_pending_credit",
            "https://checkout.stripe.com/c/pay/cs_test_pending_credit",
            now,
        )
        .await
        .unwrap();
        for _ in 0..2 {
            let response = check_return().await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                response.headers()["location"],
                "/portal/profile?top_up=pending#workspace-credit"
            );
        }
        assert_eq!(
            credit_top_ups::get(&pg, purchase.id)
                .await
                .unwrap()
                .unwrap()
                .state,
            "invoiced"
        );
        assert_eq!(
            store::workspace_credit::balance(&pg, firm, project)
                .await
                .unwrap()
                .display_cents(),
            0
        );
    })
    .await;
}
