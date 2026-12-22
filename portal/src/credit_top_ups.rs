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
        Err(TopUpRefusal::BelowMinimum) => credit_profile(Some("minimum")).into_response(),
        Err(TopUpRefusal::OpenTopUp) => credit_profile(Some("open")).into_response(),
        Err(_) => credit_profile(Some("unavailable")).into_response(),
    }
}

/// Open the client's personal Project, creating it the first time.
async fn open_personal_project(
    State(state): State<ProfileCredit>,
    Extension(session): Extension<crate::SessionData>,
    Extension(brand): Extension<BrandKey>,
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
            Redirect::to(&format!("/portal/projects/{}", project.code)).into_response()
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
}
