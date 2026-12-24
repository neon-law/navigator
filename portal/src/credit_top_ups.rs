//! [Credit Top-Ups](../../docs/glossary/credit-top-up.md) on the Stripe
//! account of the matter's trust route.
//!
//! Opening one reserves the Purchase, then hosts Checkout for the credit and
//! Stripe's processing fee as two lines. Activation reads the session back
//! with its balance transaction: only a full USD payment of this Purchase
//! credits the Project, once, keyed on the Purchase id. The workspace page and
//! the DBOS `PurchaseActivation` schedule both call [`refresh`].

use chrono::Utc;
use store::application_store::ApplicationStore;
use store::credit_top_ups::{self, CreditTopUp, NewTopUp, TopUpError};
use store::postgres::PostgresDb;
use store::projects::Project;
use uuid::Uuid;

use crate::project_billing_api::{stripe_client, stripe_credential};

/// Why a top-up could not be opened or confirmed. Carries no client content.
#[derive(Debug, thiserror::Error)]
pub enum TopUpRefusal {
    #[error("a top-up is at least $10.00")]
    BelowMinimum,
    #[error("another top-up is open")]
    OpenTopUp,
    #[error("the matter has no trust account to receive a top-up")]
    NoTrustRoute,
    #[error("Stripe is unavailable for this matter")]
    Stripe,
    #[error("the top-up could not be recorded")]
    Store,
}

impl From<TopUpError> for TopUpRefusal {
    fn from(error: TopUpError) -> Self {
        match error {
            TopUpError::BelowMinimum => Self::BelowMinimum,
            TopUpError::OpenTopUp => Self::OpenTopUp,
            other => {
                tracing::warn!(error = %other, "credit top-up: store refused");
                Self::Store
            }
        }
    }
}

async fn trust_client<'a>(
    store: &ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    project: &Project,
    key: &'a mut Option<store::firm_secrets::ResolvedCredential>,
) -> Result<(billing::stripe::StripeInvoiceClient<'a>, String), TopUpRefusal> {
    let firm = project.firm_id.ok_or(TopUpRefusal::NoTrustRoute)?;
    let route = store::firm_secrets::stripe_trust_route(store, project)
        .await
        .map_err(|_| TopUpRefusal::Stripe)?
        .ok_or(TopUpRefusal::NoTrustRoute)?;
    *key = stripe_credential(store, kms, firm, route.credential_kind())
        .await
        .map_err(|_| TopUpRefusal::Stripe)?;
    let key = key.as_ref().ok_or(TopUpRefusal::Stripe)?;
    let client = stripe_client(key, Some(&route))
        .await
        .map_err(|_| TopUpRefusal::Stripe)?;
    Ok((client, route.account))
}

/// Open (or resume) a top-up of `top_up_cents` on `project` for the
/// signed-in client and return the Checkout address to send them to.
///
/// # Errors
///
/// A [`TopUpRefusal`] naming what stopped it.
pub async fn open(
    store: &ApplicationStore,
    pg: &PostgresDb,
    kms: &dyn cloud::RuntimeKms,
    project: &Project,
    (person_id, email): (Uuid, &str),
    top_up_cents: i64,
    return_url: &str,
) -> Result<String, TopUpRefusal> {
    if top_up_cents < credit_top_ups::MINIMUM_CENTS {
        return Err(TopUpRefusal::BelowMinimum);
    }
    let firm_id = project.firm_id.ok_or(TopUpRefusal::NoTrustRoute)?;
    let mut key = None;
    let (stripe, account) = trust_client(store, kms, project, &mut key).await?;
    let now = Utc::now();
    let top_up = credit_top_ups::open(
        pg,
        &NewTopUp {
            person_id,
            email,
            project_id: project.id,
            firm_id,
            account_id: &account,
            top_up_cents,
        },
        now,
    )
    .await?;
    if let Some(url) = top_up.checkout_url {
        return Ok(url);
    }
    let session = stripe
        .create_top_up_checkout(&billing::stripe::TopUpCheckout {
            purchase_id: top_up.id,
            email,
            top_up_cents: top_up.top_up_cents,
            fee_cents: top_up.fee_cents,
            return_url,
        })
        .await
        .map_err(|_| TopUpRefusal::Stripe)?;
    let url = session
        .payment_url()
        .ok_or(TopUpRefusal::Stripe)?
        .to_owned();
    store::purchases::record_stripe_checkout(pg, top_up.id, &session.id, &url, now)
        .await
        .map_err(|_| TopUpRefusal::Store)?;
    Ok(url)
}

/// Confirm a top-up with Stripe and credit it once paid in full. Returns
/// whether it is active. Safe to repeat.
///
/// # Errors
///
/// A [`TopUpRefusal`] when Stripe or the store cannot confirm it.
pub async fn refresh(
    store: &ApplicationStore,
    pg: &PostgresDb,
    kms: &dyn cloud::RuntimeKms,
    top_up: &CreditTopUp,
) -> Result<bool, TopUpRefusal> {
    if top_up.state == "active" {
        return Ok(true);
    }
    let Some(session) = top_up.checkout_session_id.as_deref() else {
        return Ok(false);
    };
    let project = store::projects::find_by_id(store, top_up.project_id)
        .await
        .map_err(|_| TopUpRefusal::Store)?
        .ok_or(TopUpRefusal::Store)?;
    let mut key = None;
    let (stripe, account) = trust_client(store, kms, &project, &mut key).await?;
    if account != top_up.account_id {
        return Err(TopUpRefusal::Stripe);
    }
    let now = Utc::now();
    match stripe
        .top_up_state(session, top_up.id, top_up.charge_cents())
        .await
        .map_err(|_| TopUpRefusal::Stripe)?
    {
        billing::stripe::TopUpState::Paid { fee_cents } => {
            credit_top_ups::activate(store, pg, top_up.id, session, fee_cents, now).await?;
            tracing::info!(target: "audit", purchase_id = %top_up.id, outcome = "credited", "credit top-up");
            Ok(true)
        }
        billing::stripe::TopUpState::Expired => {
            store::purchases::expire_stripe_checkout(pg, top_up.id, session, now)
                .await
                .map_err(|_| TopUpRefusal::Store)?;
            Ok(false)
        }
        billing::stripe::TopUpState::Open => {
            store::purchases::touch(pg, top_up.id, now)
                .await
                .map_err(|_| TopUpRefusal::Store)?;
            Ok(false)
        }
    }
}

#[derive(Clone)]
struct ProfileCredit {
    db: ApplicationStore,
    kms: std::sync::Arc<dyn cloud::RuntimeKms>,
}

pub(crate) fn profile_routes(state: &crate::AppState) -> axum::Router {
    use axum::routing::{get, post};
    use webapp::profile::{WORKSPACE_CREDIT_RETURN_PATH, WORKSPACE_CREDIT_TOP_UP_PATH};

    crate::gated(
        state,
        axum::Router::new()
            .route(WORKSPACE_CREDIT_TOP_UP_PATH, post(profile_top_up))
            .route(WORKSPACE_CREDIT_RETURN_PATH, get(profile_return))
            .route(
                webapp::profile::PERSONAL_PROJECT_PATH,
                post(open_personal_project),
            )
            .route(
                "/portal/profile/workspace-credit/top-up",
                post(profile_top_up),
            )
            .route(
                "/portal/profile/workspace-credit/return",
                get(profile_return),
            )
            .route_layer(axum::middleware::from_fn_with_state(
                (state.sessions.clone(), crate::csrf::CsrfMode::Form),
                crate::csrf::require_csrf,
            ))
            .with_state(ProfileCredit {
                db: state.application_store.clone(),
                kms: state.runtime_kms.clone(),
            }),
    )
}

use axum::extract::{Extension, Form, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use store::persons::{Person, Role};
use views::brand::BrandKey;

async fn profile_context(
    state: &ProfileCredit,
    session: &crate::SessionData,
    brand: BrandKey,
) -> Option<(Person, Uuid, PostgresDb)> {
    let id = session.person_id?;
    let db = &state.db;
    let person = store::persons::find_by_id(db, id).await.ok()??;
    if person.role != Role::Client {
        return None;
    }
    let firm = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await
        .ok()??;
    let pg = db.postgres().await.ok()?;
    Some((person, firm, pg))
}

#[derive(serde::Deserialize)]
struct ProfileTopUp {
    dollars: i64,
}

async fn profile_top_up(
    State(state): State<ProfileCredit>,
    Extension(session): Extension<crate::SessionData>,
    Extension(brand): Extension<BrandKey>,
    headers: HeaderMap,
    Form(input): Form<ProfileTopUp>,
) -> Response {
    let Some((person, firm, pg)) = profile_context(&state, &session, brand).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(cents) = input
        .dollars
        .checked_mul(100)
        .filter(|cents| *cents >= credit_top_ups::MINIMUM_CENTS)
    else {
        return credit_profile(Some("minimum")).into_response();
    };
    let authority = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let Some(base) = views::brand::request_base_url(authority) else {
        return credit_profile(Some("unavailable")).into_response();
    };
    let project =
        store::personal_projects::ensure_credit_project(&pg, person.id, firm, brand.as_str()).await;
    let Ok(project) = project else {
        return credit_profile(Some("unavailable")).into_response();
    };
    let Ok(Some(project)) = store::projects::find_by_id(&state.db, project).await else {
        return credit_profile(Some("unavailable")).into_response();
    };
    let return_url = format!(
        "{}{}",
        base.trim_end_matches('/'),
        "/portal/profile/workspace-credit/return"
    );
    match open(
        &state.db,
        &pg,
        state.kms.as_ref(),
        &project,
        (person.id, &person.email),
        cents,
        &return_url,
    )
    .await
    {
        Ok(checkout) => Redirect::to(&checkout).into_response(),
        Err(TopUpRefusal::OpenTopUp) => credit_profile(Some("open")).into_response(),
        Err(_) => credit_profile(Some("unavailable")).into_response(),
    }
}

/// Open the client's personal Project, creating it the first time.
async fn open_personal_project(
    State(state): State<ProfileCredit>,
    Extension(session): Extension<crate::SessionData>,
    Extension(brand): Extension<BrandKey>,
    headers: HeaderMap,
) -> Response {
    let Some((person, firm, pg)) = profile_context(&state, &session, brand).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let project =
        match store::personal_projects::ensure_credit_project(&pg, person.id, firm, brand.as_str())
            .await
        {
            Ok(id) => store::projects::find_by_id(&state.db, id)
                .await
                .ok()
                .flatten(),
            Err(error) => {
                tracing::error!(%error, "personal Project could not be opened");
                None
            }
        };
    match project {
        Some(project) => {
            let authority = headers
                .get(header::HOST)
                .and_then(|host| host.to_str().ok());
            let sibling = (project.brand != brand.as_str())
                .then(|| {
                    views::brand::project_portal_href(&project.brand, &project.code, authority)
                })
                .flatten();
            Redirect::to(&sibling.unwrap_or_else(|| format!("/portal/projects/{}", project.code)))
                .into_response()
        }
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn profile_return(
    State(state): State<ProfileCredit>,
    Extension(session): Extension<crate::SessionData>,
    Extension(brand): Extension<BrandKey>,
) -> Response {
    let Some((person, firm, pg)) = profile_context(&state, &session, brand).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Some(project)) = store::personal_projects::credit_project(&pg, person.id, firm).await
    else {
        return credit_profile(None).into_response();
    };
    let Ok(pending) = credit_top_ups::pending_for_project(&pg, project).await else {
        return credit_profile(Some("pending")).into_response();
    };
    for top_up in pending {
        if !matches!(
            refresh(&state.db, &pg, state.kms.as_ref(), &top_up).await,
            Ok(true)
        ) {
            return credit_profile(Some("pending")).into_response();
        }
    }
    credit_profile(None).into_response()
}

fn credit_profile(outcome: Option<&str>) -> Redirect {
    match outcome {
        Some(outcome) => Redirect::to(&format!(
            "/portal/profile?top_up={outcome}#workspace-credit"
        )),
        None => Redirect::to("/portal/profile#workspace-credit"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_refusal_reaches_the_client_only_when_they_can_act_on_it() {
        let minimum = TopUpRefusal::from(TopUpError::BelowMinimum);
        assert!(matches!(minimum, TopUpRefusal::BelowMinimum));
        let open = TopUpRefusal::from(TopUpError::OpenTopUp);
        assert!(matches!(open, TopUpRefusal::OpenTopUp));
        let other = TopUpRefusal::from(TopUpError::NotFound);
        assert!(matches!(other, TopUpRefusal::Store));
        assert_eq!(other.to_string(), "the top-up could not be recorded");
    }

    #[tokio::test]
    async fn a_refresh_reads_stripe_only_for_an_unpaid_checkout_on_a_known_project() {
        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let db = ApplicationStore::from(pg.clone());
            let top_up = |state: &str, session: Option<&str>| CreditTopUp {
                id: Uuid::now_v7(),
                person_id: Uuid::now_v7(),
                project_id: Uuid::now_v7(),
                firm_id: Uuid::now_v7(),
                account_id: "acct_synthetic".into(),
                top_up_cents: 2_500,
                fee_cents: 100,
                stripe_fee_cents: None,
                state: state.into(),
                checkout_session_id: session.map(str::to_owned),
                checkout_url: None,
                inserted_at: Utc::now(),
            };
            let kms = cloud::NoRuntimeKms;
            let credited = refresh(&db, &pg, &kms, &top_up("active", None)).await;
            assert!(matches!(credited, Ok(true)));
            let unopened = refresh(&db, &pg, &kms, &top_up("pending", None)).await;
            assert!(matches!(unopened, Ok(false)));
            let orphaned = refresh(&db, &pg, &kms, &top_up("pending", Some("cs_synthetic"))).await;
            assert!(matches!(orphaned, Err(TopUpRefusal::Store)));
            assert_eq!(
                credit_profile(Some("pending")).into_response().status(),
                StatusCode::SEE_OTHER
            );
        })
        .await;
    }

    /// Only a client of the host's Firm buys Workspace Credit, and a purchase
    /// that cannot start returns to the profile without opening a Project.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn only_a_client_opens_a_personal_project_or_a_top_up() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let brand = BrandKey::ALL[0];
            let person = |role: Role| {
                let db = db.clone();
                async move {
                    let email = format!("credit-{}@example.test", role.as_str());
                    let new = store::persons::NewPerson::with_role("Sample Client", email, role);
                    let id = store::persons::create(&db, &new).await.unwrap().id;
                    let mut session = crate::SessionData::fresh("synthetic", role);
                    session.person_id = Some(id);
                    session
                }
            };
            let lawyer = person(Role::Lawyer).await;
            let client = person(Role::Client).await;
            let state = ProfileCredit {
                db: db.clone(),
                kms: std::sync::Arc::new(cloud::NoRuntimeKms),
            };
            let top_up = |session: &crate::SessionData, dollars: i64, host: Option<&str>| {
                let mut headers = HeaderMap::new();
                if let Some(host) = host {
                    headers.insert(header::HOST, host.parse().unwrap());
                }
                profile_top_up(
                    State(state.clone()),
                    Extension(session.clone()),
                    Extension(brand),
                    headers,
                    Form(ProfileTopUp { dollars }),
                )
            };
            let personal = |session: &crate::SessionData| {
                open_personal_project(
                    State(state.clone()),
                    Extension(session.clone()),
                    Extension(brand),
                    HeaderMap::new(),
                )
            };
            let returned = |session: &crate::SessionData| {
                profile_return(
                    State(state.clone()),
                    Extension(session.clone()),
                    Extension(brand),
                )
            };
            for refused in [
                top_up(&lawyer, 25, Some("www.example.test")).await,
                personal(&lawyer).await,
                returned(&lawyer).await,
            ] {
                assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            }
            // Nextest runs each test in its own process.
            std::env::remove_var("NAV_BASE_URL");
            let hostless = top_up(&client, 25, None).await;
            assert_eq!(hostless.status(), StatusCode::SEE_OTHER);
            store::test_support::refuse_writes(&pg, "project").await;
            let unopened = personal(&client).await;
            assert_eq!(unopened.status(), StatusCode::SERVICE_UNAVAILABLE);
            let unsaved = top_up(&client, 25, Some("www.example.test")).await;
            assert_eq!(unsaved.status(), StatusCode::SEE_OTHER);
            store::test_support::accept_writes(&pg, "project").await;
            let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM project")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(projects, 0);

            store::entity_types::find_or_create(&db, "Human")
                .await
                .unwrap();
            for (name, code, kind) in [
                ("United States", "US", "country"),
                ("Nevada", "NV", "state"),
            ] {
                let new = store::jurisdictions::NewJurisdiction::new(name, code, kind);
                store::jurisdictions::create(&db, &new).await.unwrap();
            }
            // Nothing is pending for a client who has bought no credit.
            assert_eq!(
                returned(&client).await.headers()[header::LOCATION],
                credit_profile(None).into_response().headers()[header::LOCATION]
            );
            assert_eq!(personal(&client).await.status(), StatusCode::SEE_OTHER);
            // A Purchase whose checkout never opened is still pending.
            let person = client.person_id.unwrap();
            let firm = store::firms::firm_id_for_brand_key(&db, brand.as_str())
                .await
                .unwrap()
                .unwrap();
            let project = store::personal_projects::credit_project(&pg, person, firm)
                .await
                .unwrap()
                .unwrap();
            let unopened = credit_top_ups::NewTopUp {
                person_id: person,
                email: "credit-client@example.test",
                project_id: project,
                firm_id: firm,
                account_id: "acct_synthetic",
                top_up_cents: 2_500,
            };
            credit_top_ups::open(&pg, &unopened, Utc::now())
                .await
                .unwrap();
            sqlx::query("UPDATE purchase SET state='invoiced', stripe_checkout_session_id='cs_test_synthetic'")
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(
                returned(&client).await.headers()[header::LOCATION],
                credit_profile(Some("pending")).into_response().headers()[header::LOCATION]
            );
            store::test_support::hide_table(&pg, "purchase").await;
            let pending = returned(&client).await;
            store::test_support::restore_table(&pg, "purchase").await;
            assert_eq!(
                pending.headers()[header::LOCATION],
                credit_profile(Some("pending")).into_response().headers()[header::LOCATION]
            );
        })
        .await;
    }

    /// A client's checkout opens once on their Firm's trust account, and only
    /// that account's own unexpired session can go on to credit it.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One Purchase from the profile form to its expiry.
    async fn a_checkout_opens_once_and_an_expired_one_credits_nothing() {
        use crate::stripe_customers_api::tests::{sandbox_stripe, STRIPE_ENV};
        use serde_json::json;
        use store::firm_secrets::{self, IntegrationProvider, IntegrationSecretKind};
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let server = MockServer::start().await;
            let _restore = sandbox_stripe(&server.uri());
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let brand = BrandKey::ALL[0];
            let firm = store::firms::firm_id_for_brand_key(&db, brand.as_str())
                .await
                .unwrap()
                .unwrap();
            store::entity_types::find_or_create(&db, "Human")
                .await
                .unwrap();
            for (name, code, kind) in [
                ("United States", "US", "country"),
                ("Nevada", "NV", "state"),
            ] {
                let new = store::jurisdictions::NewJurisdiction::new(name, code, kind);
                store::jurisdictions::create(&db, &new).await.unwrap();
            }
            let new = store::persons::NewPerson::new("Sample Client", "checkout@example.test");
            let client = store::persons::create(&db, &new).await.unwrap().id;
            let mut session = crate::SessionData::fresh("synthetic", Role::Client);
            session.person_id = Some(client);
            let kms = std::sync::Arc::new(cloud::FakeKms::new("top-up-test"));
            let state = ProfileCredit {
                db: db.clone(),
                kms: kms.clone(),
            };
            let account = "acct_Synthetic";
            let route =
                json!([{"firm": firm, "state": "NV", "account": account, "dedicated": true}]);
            std::env::set_var("NAVIGATOR_STRIPE_TRUST_ROUTES", route.to_string());
            let dri = store::firms::memberships_for_firm(&db, firm)
                .await
                .unwrap()
                .into_iter()
                .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
                .unwrap();
            firm_secrets::put(
                &db,
                firm_secrets::SecretPutRequest {
                    actor_role: Role::Admin,
                    actor_person_id: Some(dri.person_id),
                    firm_id: firm,
                    provider: IntegrationProvider::Stripe,
                    kind: IntegrationSecretKind::StripeNevadaAppKey,
                    value: "rk_test_example",
                },
                kms.as_ref(),
            )
            .await
            .unwrap();
            Mock::given(path("/v1/account"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": account})))
                .mount(&server)
                .await;
            let submit = async |dollars: i64| {
                let mut headers = HeaderMap::new();
                headers.insert(header::HOST, "www.example.test".parse().unwrap());
                let response = profile_top_up(
                    State(state.clone()),
                    Extension(session.clone()),
                    Extension(brand),
                    headers,
                    Form(ProfileTopUp { dollars }),
                )
                .await;
                let location = response.headers()[header::LOCATION].to_str().unwrap();
                location.to_owned()
            };
            assert!(submit(0).await.contains("top_up=minimum"));
            assert!(submit(i64::MAX).await.contains("top_up=minimum"));
            // Stripe has no answer yet: the reserved Purchase is kept.
            assert!(submit(15).await.contains("top_up=unavailable"));
            assert!(submit(16).await.contains("top_up=open"));
            let purchase: Uuid = sqlx::query_scalar("SELECT id FROM purchase")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            let checkout = "https://checkout.stripe.com/c/pay/cs_test_synthetic";
            let answer = |status: &str| {
                ResponseTemplate::new(200).set_body_json(json!({
                    "id": "cs_test_synthetic", "status": status, "payment_status": "unpaid",
                    "livemode": false, "client_reference_id": purchase, "url": checkout,
                }))
            };
            Mock::given(path("/v1/checkout/sessions"))
                .respond_with(answer("open"))
                .mount(&server)
                .await;
            assert_eq!(submit(15).await, checkout);

            let waiting = credit_top_ups::get(&pg, purchase).await.unwrap().unwrap();
            let mut elsewhere = waiting.clone();
            elsewhere.account_id = "acct_Another".into();
            let refused = refresh(&db, &pg, kms.as_ref(), &elsewhere).await;
            assert!(matches!(refused, Err(TopUpRefusal::Stripe)));
            Mock::given(path("/v1/checkout/sessions/cs_test_synthetic"))
                .respond_with(answer("expired"))
                .mount(&server)
                .await;
            let expired = refresh(&db, &pg, kms.as_ref(), &waiting).await;
            assert!(matches!(expired, Ok(false)));
            let closed = credit_top_ups::get(&pg, purchase).await.unwrap().unwrap();
            assert!(closed.state != "invoiced" && closed.state != "active");

            // A second checkout stays open until Stripe reports it paid in full.
            server.reset().await;
            Mock::given(path("/v1/account"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": account})))
                .mount(&server)
                .await;
            assert!(submit(20).await.contains("top_up=unavailable"));
            let second: Uuid = sqlx::query_scalar("SELECT id FROM purchase WHERE id<>$1")
                .bind(purchase)
                .fetch_one(pg.pool())
                .await
                .unwrap();
            let reserved = credit_top_ups::get(&pg, second).await.unwrap().unwrap();
            let state_of = |status: &str, paid: &str| {
                ResponseTemplate::new(200).set_body_json(json!({
                    "id": "cs_test_second", "status": status, "payment_status": paid,
                    "livemode": false, "client_reference_id": second, "url": checkout,
                    "currency": "usd", "amount_total": reserved.charge_cents(),
                    "payment_intent": {"id": "pi_synthetic", "latest_charge": {
                        "id": "ch_synthetic", "balance_transaction": {
                            "id": "txn_synthetic", "fee": 100, "currency": "usd"
                        }
                    }}
                }))
            };
            Mock::given(path("/v1/checkout/sessions"))
                .respond_with(state_of("open", "unpaid"))
                .mount(&server)
                .await;
            assert_eq!(submit(20).await, checkout);
            let opened = credit_top_ups::get(&pg, second).await.unwrap().unwrap();
            Mock::given(path("/v1/checkout/sessions/cs_test_second"))
                .respond_with(state_of("open", "unpaid"))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let still_open = refresh(&db, &pg, kms.as_ref(), &opened).await;
            assert!(matches!(still_open, Ok(false)));
            Mock::given(path("/v1/checkout/sessions/cs_test_second"))
                .respond_with(state_of("complete", "paid"))
                .mount(&server)
                .await;
            let paid = refresh(&db, &pg, kms.as_ref(), &opened).await;
            assert!(matches!(paid, Ok(true)));
            let credited = credit_top_ups::get(&pg, second).await.unwrap().unwrap();
            assert_eq!(credited.state, "active");

            // Coming back from Checkout credits a paid Purchase on the profile.
            sqlx::query("UPDATE purchase SET state='invoiced', activated_at=NULL WHERE id=$1")
                .bind(second)
                .execute(pg.pool())
                .await
                .unwrap();
            let back = async |state: ProfileCredit| {
                let session = Extension(session.clone());
                let response = profile_return(State(state), session, Extension(brand)).await;
                let location = response.headers().get(header::LOCATION);
                location.map(|location| location.to_str().unwrap().to_owned())
            };
            let credited = "/portal/profile#workspace-credit";
            assert_eq!(back(state.clone()).await.as_deref(), Some(credited));
            // Stripe names whichever Purchase opened the Checkout.
            server.reset().await;
            Mock::given(path("/v1/account"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": account})))
                .mount(&server)
                .await;
            Mock::given(path("/v1/checkout/sessions"))
                .respond_with(move |request: &wiremock::Request| {
                    let (_, purchase) = url::form_urlencoded::parse(&request.body)
                        .find(|(key, _)| key == "client_reference_id")
                        .unwrap();
                    ResponseTemplate::new(200).set_body_json(json!({
                        "id": format!("cs_test_{purchase}"), "status": "open",
                        "payment_status": "unpaid", "livemode": false,
                        "client_reference_id": purchase, "url": checkout,
                    }))
                })
                .mount(&server)
                .await;
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let state = ProfileCredit {
                    db,
                    kms: kms.clone(),
                };
                let session = session.clone();
                Box::pin(async move {
                    let mut headers = HeaderMap::new();
                    headers.insert(header::HOST, "www.example.test".parse().unwrap());
                    let answer = profile_top_up(
                        State(state),
                        Extension(session),
                        Extension(brand),
                        headers,
                        Form(ProfileTopUp { dollars: 30 }),
                    )
                    .await;
                    let location = answer.headers().get(header::LOCATION);
                    location.is_none_or(|location| {
                        location.to_str().unwrap().contains("top_up=unavailable")
                    })
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            std::env::remove_var("NAVIGATOR_STRIPE_TRUST_ROUTES");
        })
        .await;
    }
}
