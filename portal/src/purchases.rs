//! The payment refresh behind the DBOS `PurchaseActivation` schedule.
//!
//! It confirms [Credit Top-Ups](crate::credit_top_ups) and reconciles the
//! consultations and plans already sold directly to a Person. New billing
//! belongs to a Project.

use chrono::{DateTime, Utc};
use store::postgres::PostgresDb;
use store::purchases::{self, Purchase, PurchaseState};

/// Turn an invoiced one-time Purchase on when Stripe reports its invoice paid
/// in full. Returns whether it is now active. Safe to repeat: activating an
/// active Purchase changes nothing.
///
/// # Errors
/// A store or Stripe failure, as text naming no client content.
pub async fn activate_if_paid(
    application_store: &store::application_store::ApplicationStore,
    pg: &PostgresDb,
    purchase: &Purchase,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    if purchase.state == PurchaseState::Active {
        return Ok(true);
    }
    let (PurchaseState::Invoiced, Some(binding)) = (purchase.state, &purchase.stripe_invoice)
    else {
        return Ok(false);
    };
    let Some(invoice_id) = binding.invoice_id.as_deref() else {
        return Ok(false);
    };
    let refused = |_| "purchase payment was not confirmed".to_owned();
    let key = crate::subscription_purchases::credential(application_store, binding.firm_id)
        .await
        .map_err(refused)?;
    let stripe = crate::subscription_purchases::client(&key).map_err(refused)?;
    if stripe.account_id().await.map_err(refused)? != binding.account_id {
        return Err("purchase invoice account requires reconciliation".into());
    }
    let invoice = stripe
        .invoice_state(invoice_id, purchase.amount_cents)
        .await
        .map_err(refused)?;
    if !invoice.paid(purchase.amount_cents) {
        purchases::touch(pg, purchase.id, now)
            .await
            .map_err(|error| error.to_string())?;
        return Ok(false);
    }
    purchases::activate_stripe_invoice(pg, purchase.id, now)
        .await
        .map_err(|error| error.to_string())?;
    tracing::info!(
        target: "audit",
        purchase_id = %purchase.id,
        offering = %purchase.offering,
        outcome = "activated",
        "purchase"
    );
    Ok(true)
}

/// The DBOS `PurchaseActivation` schedule's view of provider payments and renewals.
pub struct StoreActivationSource {
    pg: PostgresDb,
    application_store: store::application_store::ApplicationStore,
    kms: std::sync::Arc<dyn cloud::RuntimeKms>,
}

impl StoreActivationSource {
    #[must_use]
    pub fn new(
        pg: PostgresDb,
        application_store: store::application_store::ApplicationStore,
        kms: std::sync::Arc<dyn cloud::RuntimeKms>,
    ) -> Self {
        Self {
            pg,
            application_store,
            kms,
        }
    }
}

#[async_trait::async_trait]
impl workflows::dbos_engine::purchase_activation::ActivationSource for StoreActivationSource {
    async fn invoiced(
        &self,
    ) -> Result<Vec<uuid::Uuid>, workflows::dbos_engine::purchase_activation::ActivationError> {
        purchases::payment_refresh_queue(
            &self.pg,
            workflows::dbos_engine::purchase_activation::BATCH,
        )
        .await
        .map(|rows| rows.into_iter().map(|purchase| purchase.id).collect())
        .map_err(|_| workflows::dbos_engine::purchase_activation::ActivationError::Queue)
    }

    async fn activate(&self, purchase_id: uuid::Uuid) -> Result<bool, String> {
        if let Some(top_up) = store::credit_top_ups::get(&self.pg, purchase_id)
            .await
            .map_err(|error| error.to_string())?
        {
            return crate::credit_top_ups::refresh(
                &self.application_store,
                &self.pg,
                self.kms.as_ref(),
                &top_up,
            )
            .await
            .map_err(|error| error.to_string());
        }
        let purchase = purchases::get(&self.pg, purchase_id)
            .await
            .map_err(|error| error.to_string())?;
        if purchase.stripe.is_some() {
            let result =
                crate::subscription_purchases::sync(&self.application_store, &self.pg, &purchase)
                    .await;
            purchases::touch(&self.pg, purchase.id, Utc::now())
                .await
                .map_err(|_| "purchase refresh failed".to_owned())?;
            return result
                .map(|fresh| fresh.is_active(Utc::now()))
                .map_err(|_| "subscription payment was not confirmed".to_owned());
        }
        activate_if_paid(&self.application_store, &self.pg, &purchase, Utc::now()).await
    }
}
