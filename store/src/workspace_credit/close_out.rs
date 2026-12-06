//! Closing a Project settles its Workspace Credit: the balance pays the
//! Project's outstanding invoices first, oldest first, and the rest is
//! refunded to the client. Each step is keyed, so a retried close repeats
//! nothing.

use chrono::NaiveDate;
use uuid::Uuid;

use super::{balance, debit, refund, CreditError, MICROS_PER_CENT};
use crate::application_store::ApplicationStore;
use crate::matter_invoices::{self, NewPayment, Source};
use crate::postgres::PostgresDb;

/// What closing the Project did with its balance, in cents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloseOut {
    pub applied_cents: i64,
    pub refunded_cents: i64,
}

/// Apply the Project's balance to its outstanding invoices, then refund the
/// remainder in whole cents, recording each payment `on` that date.
///
/// # Errors
///
/// [`CreditError::NotFound`] for a Project on another Firm;
/// [`CreditError::Trust`] when an invoice cannot be read or paid.
pub async fn close_out(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    on: NaiveDate,
) -> Result<CloseOut, CreditError> {
    let ledger = |error: matter_invoices::MatterInvoiceError| CreditError::Trust(error.to_string());
    let mut invoices = matter_invoices::for_projects(store, &[project_id])
        .await
        .map_err(ledger)?;
    invoices.sort_by_key(|invoice| (invoice.issued_on, invoice.id));
    let mut outcome = CloseOut::default();
    for invoice in invoices {
        let key = format!("close-out:{}", invoice.id);
        let applied = if let Some(micros) = applied_micros(pg, project_id, &key).await? {
            micros
        } else {
            let available = balance(pg, firm_id, project_id).await?.available_micros();
            let due = invoice.balance_due_cents() * MICROS_PER_CENT;
            let micros = due.min(available - available % MICROS_PER_CENT);
            if micros <= 0 {
                continue;
            }
            debit(store, pg, firm_id, project_id, micros, &key).await?;
            micros
        };
        let payment = NewPayment {
            amount_cents: applied / MICROS_PER_CENT,
            received_on: on,
            source: Source::Other,
            external_id: Some(format!("workspace-credit:{}", invoice.id)),
            payer: None,
            memo: Some("Applied from Workspace Credit at close".into()),
            client_visible: true,
        };
        matter_invoices::record_payment(project_id, invoice.id, None, &payment)
            .await
            .map_err(ledger)?;
        outcome.applied_cents += payment.amount_cents;
    }
    let available = balance(pg, firm_id, project_id).await?.available_micros();
    let remainder = available - available % MICROS_PER_CENT;
    if remainder > 0 {
        refund(
            store,
            pg,
            firm_id,
            project_id,
            remainder,
            &format!("close-out:{on}"),
        )
        .await?;
        outcome.refunded_cents = remainder / MICROS_PER_CENT;
    }
    Ok(outcome)
}

async fn applied_micros(
    pg: &PostgresDb,
    project_id: Uuid,
    key: &str,
) -> Result<Option<i64>, CreditError> {
    Ok(sqlx::query_scalar(
        "SELECT amount_micros FROM workspace_credit_movement \
         WHERE project_id = $1 AND kind = 'debit' AND idempotency_key = $2",
    )
    .bind(project_id)
    .bind(key)
    .fetch_optional(&pg.0)
    .await?)
}
