//! Firm-owned Stripe Customer reconciliation and Person identity synchronization.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Extension, Json,
};
use billing::stripe::{Customer, StripeInvoiceClient};
use serde::Serialize;
use store::{
    application_store::ApplicationStore,
    firm_secrets::{self, IntegrationSecretKind, TrustRoute},
    postgres::PostgresDb,
    stripe_customers::{self, LinkedCustomer},
};
use uuid::Uuid;

use crate::{
    api::{AdminSession, ApiError, ApiState},
    project_billing_api::{self as billing_api, InvoiceGenerationError},
};

async fn account_key(
    store: &ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    firm: Uuid,
    route: Option<&TrustRoute>,
) -> Result<Option<firm_secrets::ResolvedCredential>, InvoiceGenerationError> {
    let kind = route.map_or(
        IntegrationSecretKind::StripeOperatingAppKey,
        TrustRoute::credential_kind,
    );
    billing_api::stripe_credential(store, kms, firm, kind).await
}

pub(crate) async fn ensure_customer(
    pg: &PostgresDb,
    stripe: &StripeInvoiceClient<'_>,
    firm: Uuid,
    account: &str,
    person: Uuid,
) -> Result<String, InvoiceGenerationError> {
    let identity = stripe_customers::lock_identity(pg, firm, account, person)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    let key = format!(
        "{firm}/{account}/{person}/{}/customer",
        identity.customer.as_deref().unwrap_or("first")
    );
    let customer = stripe
        .ensure_customer(
            identity.customer.as_deref(),
            &key,
            (person, &identity.name, &identity.email),
        )
        .await?;
    if identity.customer.as_deref() != Some(customer.as_str()) {
        identity
            .save(&customer)
            .await
            .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    }
    Ok(customer)
}

/// A Person edit uses the verified account and existing Customer mapping.
/// A provider failure leaves the saved Person authoritative and observable in reconciliation.
pub(crate) async fn sync_linked(store: &ApplicationStore, person: Uuid) {
    let Ok(pg) = billing_api::postgres_db().await else {
        return;
    };
    let Ok(accounts) = stripe_customers::linked_accounts(&pg, person).await else {
        tracing::warn!("could not read linked Stripe Customer accounts");
        return;
    };
    if accounts.is_empty() {
        return;
    }
    let kms = crate::integrations::runtime_kms_from_env().await;
    sync_accounts(store, &pg, kms.as_ref(), &accounts, person).await;
}

/// Sync `person` to each account and count the ones left for reconciliation.
async fn sync_accounts(
    store: &ApplicationStore,
    pg: &PostgresDb,
    kms: &dyn cloud::RuntimeKms,
    accounts: &[(Uuid, String)],
    person: Uuid,
) -> usize {
    let mut failed = 0;
    for (firm, account) in accounts {
        if sync_account(store, pg, kms, *firm, account, person)
            .await
            .is_err()
        {
            failed += 1;
        }
    }
    if failed != 0 {
        tracing::warn!(failed, "Stripe Customer identity needs reconciliation");
    }
    failed
}

async fn sync_account(
    store: &ApplicationStore,
    pg: &PostgresDb,
    kms: &dyn cloud::RuntimeKms,
    firm: Uuid,
    account: &str,
    person: Uuid,
) -> Result<(), InvoiceGenerationError> {
    let routes = firm_secrets::firm_trust_routes(firm)
        .map_err(|_| InvoiceGenerationError::StripeUnavailable)?;
    let route = routes.iter().find(|route| route.account == account);
    let key = account_key(store, kms, firm, route)
        .await?
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let stripe = billing_api::stripe_client(&key, route).await?;
    if stripe.account_id().await? != account {
        return Err(InvoiceGenerationError::StripeUnavailable);
    }
    let identity = stripe_customers::lock_identity(pg, firm, account, person)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    let customer = identity
        .customer
        .clone()
        .ok_or(InvoiceGenerationError::CustomerStore)?;
    stripe
        .sync_customer(&customer, (person, &identity.name, &identity.email))
        .await?;
    identity
        .save(&customer)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    Ok(())
}

#[derive(Debug, Serialize)]
struct AccountReport {
    account: String,
    customers_without_person: Vec<String>,
    people_with_drift: Vec<Uuid>,
    duplicate_email_groups: Vec<Vec<String>>,
}

fn compare_account(
    account: String,
    linked: &[LinkedCustomer],
    customers: &[Customer],
) -> AccountReport {
    let expected: BTreeMap<_, _> = linked
        .iter()
        .map(|row| (row.customer.as_str(), row))
        .collect();
    let actual: BTreeMap<_, _> = customers.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut by_email: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for customer in customers {
        if let Some(email) = customer
            .email
            .as_ref()
            .filter(|email| !email.trim().is_empty())
        {
            by_email
                .entry(email.trim().to_lowercase())
                .or_default()
                .push(customer.id.clone());
        }
    }
    AccountReport {
        account,
        customers_without_person: actual
            .keys()
            .filter(|id| !expected.contains_key(*id))
            .map(|id| (*id).to_owned())
            .collect(),
        people_with_drift: linked
            .iter()
            .filter(|binding| {
                actual
                    .get(binding.customer.as_str())
                    .is_none_or(|customer| {
                        customer.person_id() != Some(binding.person)
                            || customer.name.as_deref() != Some(binding.name.as_str())
                            || customer.email.as_deref() != Some(binding.email.as_str())
                    })
            })
            .map(|binding| binding.person)
            .collect(),
        duplicate_email_groups: by_email
            .into_values()
            .filter_map(|mut group| {
                (group.len() > 1).then(|| {
                    group.sort_unstable();
                    group
                })
            })
            .collect(),
    }
}

/// Read Customer data using only the selected Firm's authorized Stripe accounts.
pub(crate) async fn reconcile(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path(firm): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    crate::api::require_firm_administration(&state.application_store, &session, firm).await?;
    let unavailable = || ApiError::Db("Firm Stripe Customer reconciliation unavailable".into());
    let pg = billing_api::postgres_db()
        .await
        .map_err(|_| unavailable())?;
    let routes = firm_secrets::firm_trust_routes(firm).map_err(|_| unavailable())?;
    let mut reports = Vec::new();
    let mut checked = std::collections::HashSet::new();
    for route in routes.iter().map(Some).chain(std::iter::once(None)) {
        let key = account_key(&state.application_store, kms.as_ref(), firm, route)
            .await
            .map_err(|_| unavailable())?;
        let Some(key) = key else {
            if route.is_some() {
                return Err(unavailable());
            }
            continue;
        };
        let stripe = billing_api::stripe_client(&key, route)
            .await
            .map_err(|_| unavailable())?;
        let account = stripe.account_id().await.map_err(|_| unavailable())?;
        if !checked.insert(account.clone()) {
            continue;
        }
        let expected = stripe_customers::firm_account_customers(&pg, firm, &account)
            .await
            .map_err(|_| unavailable())?;
        let customers = stripe.list_customers().await.map_err(|_| unavailable())?;
        reports.push(compare_account(account, &expected, &customers));
    }
    let stored = stripe_customers::firm_accounts(&pg, firm)
        .await
        .map_err(|_| unavailable())?;
    let unavailable_accounts = stored
        .into_iter()
        .filter(|account| !checked.contains(account))
        .collect::<Vec<_>>();
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(serde_json::json!({
            "accounts": reports,
            "unavailable_accounts": unavailable_accounts,
        })),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconciliation_reports_account_local_orphans_drift_and_duplicate_mailboxes() {
        let person = Uuid::new_v4();
        let linked = [LinkedCustomer {
            person,
            customer: "cus_Managed".into(),
            name: "Sample Person".into(),
            email: "new@example.test".into(),
        }];
        let customers: Vec<Customer> = serde_json::from_value(json!([
            {"id":"cus_Managed", "livemode":false, "name":"Sample Person", "email":"old@example.test","metadata":{"navigator_person_id":person}},
            {"id":"cus_Manual", "livemode":false, "name":"Manual", "email":"Old@example.test"}
        ])).unwrap();
        let report = compare_account("acct_First".into(), &linked, &customers);
        assert_eq!(report.customers_without_person, ["cus_Manual"]);
        assert_eq!(report.people_with_drift, [person]);
        assert_eq!(
            report.duplicate_email_groups,
            [vec!["cus_Managed", "cus_Manual"]]
        );
        assert!(compare_account("acct_Second".into(), &[], &[])
            .duplicate_email_groups
            .is_empty());
    }

    /// A sandbox Stripe at the mock server for one test.
    pub(crate) fn sandbox_stripe(base: &str) -> crate::test_support::ScopedEnv {
        crate::test_support::ScopedEnv::set(&[
            ("NAVIGATOR_STRIPE_API_BASE", base),
            ("NAVIGATOR_STAGING", "true"),
        ])
    }

    /// Serializes the tests that point Stripe at a mock server through the environment.
    pub(crate) static STRIPE_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn body(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_firm_admin_reconciles_its_own_stripe_customers_and_person_edits_sync() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = MockServer::start().await;
            let _restore = sandbox_stripe(&server.uri());

            let db = ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let firm = store::firms::firm_id_for_brand_key(&db, store::firms::CLOSED_BRAND_KEYS[0])
                .await
                .unwrap()
                .unwrap();
            let admin = store::firms::memberships_for_firm(&db, firm)
                .await
                .unwrap()
                .into_iter()
                .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
                .unwrap()
                .person_id;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let kms = Arc::new(cloud::FakeKms::new("stripe-customers-coverage"));
            let session = |role: store::persons::Role| {
                let mut session = crate::session::SessionData::fresh("admin", role);
                session.person_id = Some(admin);
                session
            };
            let run = |session: crate::session::SessionData, firm: Uuid| {
                let kms: Arc<dyn cloud::RuntimeKms> = kms.clone();
                reconcile(
                    State(state.clone()),
                    AdminSession(session),
                    Extension(kms),
                    Path(firm),
                )
            };

            assert!(matches!(
                run(session(store::persons::Role::Lawyer), firm).await,
                Err(ApiError::Forbidden)
            ));
            assert!(matches!(
                run(session(store::persons::Role::Admin), Uuid::now_v7()).await,
                Err(ApiError::NotFound)
            ));
            // No Stripe key yet: nothing to read and nothing stored.
            let empty = body(
                run(session(store::persons::Role::Admin), firm)
                    .await
                    .unwrap()
                    .into_response(),
            )
            .await;
            assert_eq!(empty["accounts"], json!([]));
            assert_eq!(empty["unavailable_accounts"], json!([]));

            store::firm_secrets::put(
                &db,
                store::firm_secrets::SecretPutRequest {
                    actor_role: store::persons::Role::Admin,
                    actor_person_id: Some(admin),
                    firm_id: firm,
                    provider: store::firm_secrets::IntegrationProvider::Stripe,
                    kind: IntegrationSecretKind::StripeOperatingAppKey,
                    value: &["sk_test_", "SyntheticCustomers"].concat(),
                },
                kms.as_ref(),
            )
            .await
            .unwrap();
            Mock::given(method("GET"))
                .and(path("/v1/account"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"id": "acct_operating"})),
                )
                .mount(&server)
                .await;
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Synthetic Client", "stripe-client@example.com"),
            )
            .await
            .unwrap();
            Mock::given(method("POST"))
                .and(path("/v1/customers"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id": "cus_Managed", "livemode": false})),
                )
                .mount(&server)
                .await;

            let pg = billing_api::postgres_db().await.unwrap();
            let key = account_key(&db, kms.as_ref(), firm, None)
                .await
                .unwrap()
                .unwrap();
            let stripe = billing_api::stripe_client(&key, None).await.unwrap();
            assert_eq!(
                ensure_customer(&pg, &stripe, firm, "acct_operating", client.id)
                    .await
                    .unwrap(),
                "cus_Managed"
            );
            assert_eq!(
                stripe_customers::linked_accounts(&pg, client.id)
                    .await
                    .unwrap(),
                [(firm, "acct_operating".to_string())]
            );

            Mock::given(method("GET"))
                .and(path("/v1/customers"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "has_more": false,
                    "data": [
                        {"id": "cus_Managed", "livemode": false, "name": "Synthetic Client",
                         "email": "stripe-client@example.com",
                         "metadata": {"navigator_person_id": client.id}},
                        {"id": "cus_Manual", "livemode": false, "name": "Walk-in",
                         "email": "STRIPE-CLIENT@example.com"}
                    ]
                })))
                .mount(&server)
                .await;
            let reported = body(
                run(session(store::persons::Role::Admin), firm)
                    .await
                    .unwrap()
                    .into_response(),
            )
            .await;
            assert_eq!(reported["accounts"][0]["account"], "acct_operating");
            assert_eq!(
                reported["accounts"][0]["customers_without_person"],
                json!(["cus_Manual"])
            );
            assert_eq!(reported["accounts"][0]["people_with_drift"], json!([]));
            assert_eq!(
                reported["accounts"][0]["duplicate_email_groups"],
                json!([["cus_Managed", "cus_Manual"]])
            );

            // A Person edit pushes the saved name and email to the linked Customer.
            Mock::given(method("GET"))
                .and(path("/v1/customers/cus_Managed"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id": "cus_Managed", "livemode": false, "name": "Old Name",
                    "email": "stripe-client@example.com",
                    "metadata": {"navigator_person_id": client.id}
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/customers/cus_Managed"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id": "cus_Managed", "livemode": false, "name": "Synthetic Client",
                    "email": "stripe-client@example.com",
                    "metadata": {"navigator_person_id": client.id}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let linked = [(firm, "acct_operating".to_string())];
            assert_eq!(
                sync_accounts(&db, &pg, kms.as_ref(), &linked, client.id).await,
                0
            );
            let route = json!([{"firm": firm, "state": "NV", "account": "acct_trust"}]).to_string();
            let routed =
                crate::test_support::ScopedEnv::set(&[("NAVIGATOR_STRIPE_TRUST_ROUTES", &route)]);
            // Another account under the same key is refused, and an unlinked Person has nothing to push.
            assert!(matches!(
                sync_account(&db, &pg, kms.as_ref(), firm, "acct_other", client.id).await,
                Err(InvoiceGenerationError::StripeUnavailable)
            ));
            drop(routed);
            // The environment's KMS cannot open this key; the edit stays saved and is reported for reconciliation.
            sync_linked(&db, client.id).await;
            sync_linked(&db, admin).await;
        })
        .await;
    }

    /// Reconciliation belongs to an unscoped Firm administrator, and reports
    /// nothing at all when any account or the ledger cannot be read.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn an_unreadable_account_or_ledger_reports_no_partial_reconciliation() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let server = MockServer::start().await;
            let _restore = sandbox_stripe(&server.uri());
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "reconcile").await;
            let kms: Arc<dyn cloud::RuntimeKms> = Arc::new(cloud::FakeKms::new("reconcile"));
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let mut session =
                crate::session::SessionData::fresh("admin", store::persons::Role::Admin);
            session.person_id = Some(admin);
            let run = |session: crate::session::SessionData| {
                let run = reconcile(
                    State(state.clone()),
                    AdminSession(session),
                    Extension(kms.clone()),
                    Path(firm),
                );
                async move { run.await.map(|_| ()) }
            };
            let mut scoped = session.clone();
            scoped.scope = Some(crate::session::SessionScope::Seed(
                crate::session::SeedScope {
                    endpoint: "/app/api/seed".into(),
                    models: Vec::new(),
                    project_code: "synthetic".into(),
                    dry_run_only: false,
                },
            ));
            assert!(matches!(run(scoped).await, Err(ApiError::Forbidden)));
            // A trust route with no credential leaves that account unread.
            let route = json!([{"firm": firm, "state": "NV", "account": "acct_Nevada"}]);
            std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", route.to_string());
            assert!(matches!(run(session.clone()).await, Err(ApiError::Db(_))));
            std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", "not json");
            assert!(matches!(run(session.clone()).await, Err(ApiError::Db(_))));
            std::env::remove_var("NAVIGATOR_STRIPE_TRUST_ROUTES");

            store::firm_secrets::put(
                &db,
                store::firm_secrets::SecretPutRequest {
                    actor_role: store::persons::Role::Admin,
                    actor_person_id: Some(admin),
                    firm_id: firm,
                    provider: store::firm_secrets::IntegrationProvider::Stripe,
                    kind: IntegrationSecretKind::StripeOperatingAppKey,
                    value: &["sk_test_", "SyntheticReconcile"].concat(),
                },
                kms.as_ref(),
            )
            .await
            .unwrap();
            assert!(matches!(run(session.clone()).await, Err(ApiError::Db(_))));
            Mock::given(path("/v1/account"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "acct_one"})))
                .mount(&server)
                .await;
            assert!(matches!(run(session.clone()).await, Err(ApiError::Db(_))));
            Mock::given(path("/v1/customers"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"has_more": false, "data": []})),
                )
                .mount(&server)
                .await;
            store::test_support::hide_table(&pg, "stripe_customer").await;
            let unread = run(session.clone()).await;
            // A saved Person edit survives an unreadable Customer mapping, or none at all.
            sync_linked(&db, admin).await;
            let away = Box::pin(async {
                sync_linked(&db, admin).await;
                true
            });
            assert!(store::faulty_postgres::refused_while_unavailable(&pg, away).await);
            store::test_support::restore_table(&pg, "stripe_customer").await;
            assert!(matches!(unread, Err(ApiError::Db(_))));
            assert!(run(session.clone()).await.is_ok());

            // Two keys on one account reconcile it once, and no failed statement passes for a report.
            let route =
                json!([{"firm": firm, "state": "NV", "account": "acct_one", "dedicated": true}]);
            std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", route.to_string());
            let trust = store::firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(admin),
                firm_id: firm,
                provider: store::firm_secrets::IntegrationProvider::Stripe,
                kind: IntegrationSecretKind::StripeNevadaAppKey,
                value: "rk_test_example",
            };
            store::firm_secrets::put(&db, trust, kms.as_ref())
                .await
                .unwrap();
            let report = |state: crate::api::ApiState| {
                reconcile(
                    State(state),
                    AdminSession(session.clone()),
                    Extension(kms.clone()),
                    Path(firm),
                )
            };
            let once = body(report(state.clone()).await.unwrap().into_response()).await;
            assert_eq!(once["accounts"].as_array().unwrap().len(), 1);
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let report = report(state);
                Box::pin(async move { report.await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            let away = Box::pin(async { report(state.clone()).await.is_err() });
            assert!(store::faulty_postgres::refused_while_unavailable(&pg, away).await);
            let unconfigured = Box::pin(async {
                matches!(report(state.clone()).await, Err(ApiError::Db(message))
                    if message.contains("reconciliation unavailable"))
            });
            assert!(store::faulty_postgres::refused_while_unconfigured(&pg, unconfigured).await);
            let cut_off = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async {
                    matches!(report(state.clone()).await, Err(ApiError::Db(message))
                        if message.contains("reconciliation unavailable"))
                })
            })
            .await;
            assert!(cut_off.contains(&true));
            std::env::remove_var("NAVIGATOR_STRIPE_TRUST_ROUTES");
            // A production deployment never reads Stripe with a test key.
            let calls = server.received_requests().await.unwrap().len();
            let _production = crate::test_support::ScopedEnv::unset(&["NAVIGATOR_STAGING"]);
            assert!(matches!(run(session.clone()).await, Err(ApiError::Db(_))));
            assert_eq!(server.received_requests().await.unwrap().len(), calls);
        })
        .await;
    }
}
