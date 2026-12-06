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
