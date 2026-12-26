//! Bank debits clearing against Matter Invoices. A debit is `clearing` until Stripe reports that it `cleared` or
//! `failed`; both ends are final, and a retried payment is a new debit. See `docs/glossary/invoice-debit.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::matter_invoices::MatterInvoiceError;
use crate::postgres::accounting as authority;

/// Where one debit stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebitState {
    Clearing,
    Cleared,
    Failed,
}

impl DebitState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clearing => "clearing",
            Self::Cleared => "cleared",
            Self::Failed => "failed",
        }
    }

    /// The state a Stripe charge status reports.
    #[must_use]
    pub fn from_charge(status: &str) -> Option<Self> {
        match status {
            "pending" => Some(Self::Clearing),
            "succeeded" => Some(Self::Cleared),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// What Stripe reports about one charge on an invoice.
pub struct Observation<'a> {
    pub charge_id: &'a str,
    pub amount_cents: i64,
    pub state: DebitState,
    pub started_at: DateTime<Utc>,
}

/// Move a debit to the state Stripe reports. A debit enters the machine only while it clears, and leaves
/// `clearing` once, so repeated and late observations change nothing.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when the write fails.
pub async fn observe(invoice: Uuid, seen: &Observation<'_>) -> Result<(), MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = if seen.state == DebitState::Clearing {
        sqlx::query(
            "INSERT INTO invoice_debit (charge_id, invoice_id, amount_cents, state, started_at)
             VALUES ($1, $2, $4, $3, $5) ON CONFLICT (charge_id) DO NOTHING",
        )
        .bind(seen.charge_id)
        .bind(invoice)
        .bind(seen.state.as_str())
        .bind(seen.amount_cents)
        .bind(seen.started_at)
    } else {
        sqlx::query(
            "UPDATE invoice_debit SET state = $3, settled_at = now()
             WHERE charge_id = $1 AND invoice_id = $2 AND state = 'clearing'",
        )
        .bind(seen.charge_id)
        .bind(invoice)
        .bind(seen.state.as_str())
    };
    authority::execute(&pg, query).await?;
    Ok(())
}

/// One debit still clearing, with the invoice it pays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearingDebit {
    pub charge_id: String,
    pub project_id: Uuid,
    pub invoice_id: Uuid,
}

/// Every debit still clearing, oldest first.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when the read fails.
pub async fn clearing() -> Result<Vec<ClearingDebit>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "SELECT jsonb_build_object('charge_id', d.charge_id, 'project_id', m.project_id,
                                   'invoice_id', m.id) AS row
         FROM invoice_debit d JOIN matter_invoice m ON m.id = d.invoice_id
         WHERE d.state = 'clearing' ORDER BY d.started_at, d.charge_id",
    );
    Ok(authority::rows(&pg, query).await?)
}

/// Where the debit for one charge stands.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when the read fails.
pub async fn state(charge_id: &str) -> Result<Option<DebitState>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query =
        sqlx::query("SELECT to_jsonb(state) AS row FROM invoice_debit WHERE charge_id = $1")
            .bind(charge_id);
    Ok(authority::maybe(&pg, query).await?)
}

/// The sent invoices a Stripe Customer can be paying. A pending charge names its Customer and no invoice.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when the read fails.
pub async fn payable_by_customer(
    account: &str,
    customer: &str,
) -> Result<Vec<(Uuid, Uuid)>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "SELECT jsonb_build_array(m.project_id, m.id) AS row
         FROM matter_invoice m
         JOIN stripe_customer c ON c.stripe_account_id = m.stripe_account_id
                               AND c.person_id = m.billed_person_id
         WHERE c.stripe_account_id = $1 AND c.customer_id = $2
           AND m.source = 'stripe' AND m.status = 'sent' AND m.external_id IS NOT NULL
         ORDER BY m.id",
    )
    .bind(account)
    .bind(customer);
    Ok(authority::rows(&pg, query).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter_invoices::{self, NewRecord, Source, Status};

    async fn see(invoice: Uuid, charge_id: &str, state: DebitState) {
        let seen = Observation {
            charge_id,
            amount_cents: 2_500,
            state,
            started_at: Utc::now(),
        };
        observe(invoice, &seen).await.unwrap();
    }

    #[test]
    fn only_three_charge_statuses_move_a_debit() {
        for (status, state) in [
            ("pending", Some(DebitState::Clearing)),
            ("succeeded", Some(DebitState::Cleared)),
            ("failed", Some(DebitState::Failed)),
            ("unknown", None),
        ] {
            assert_eq!(DebitState::from_charge(status), state, "{status}");
        }
        assert_eq!(DebitState::Clearing.as_str(), "clearing");
    }

    #[tokio::test]
    async fn a_debit_clears_or_fails_once_and_never_counts_as_paid() {
        crate::test_support::with_postgres(async {
            let db = crate::test_support::uninitialized_store();
            crate::test_support::seed_compiled_brands_postgres(&db).await;
            let project = crate::test_support::seed_project(&db, "clearing debit").await;
            let input = NewRecord {
                source: Source::Stripe,
                external_id: "in_debit".into(),
                amount_cents: 2_500,
                currency: "USD".into(),
                status: Status::Sent,
                reference: None,
                issued_on: None,
                due_on: None,
                payer: None,
                memo: None,
                client_visible: true,
                receipt_document_id: None,
            };
            let invoice = matter_invoices::record(project.id, None, &input)
                .await
                .unwrap()
                .id;
            let ledger = || async {
                let row = matter_invoices::find(project.id, invoice)
                    .await
                    .unwrap()
                    .unwrap();
                (row.processing_cents(), row.amount_paid_cents, row.status)
            };

            // A charge first seen already settled never entered the machine.
            see(invoice, "py_instant", DebitState::Cleared).await;
            assert_eq!(state("py_instant").await.unwrap(), None);

            see(invoice, "py_first", DebitState::Clearing).await;
            see(invoice, "py_first", DebitState::Clearing).await;
            assert_eq!(ledger().await, (2_500, 0, Status::Sent));
            assert_eq!(
                clearing().await.unwrap(),
                [ClearingDebit {
                    charge_id: "py_first".into(),
                    project_id: project.id,
                    invoice_id: invoice,
                }]
            );

            see(invoice, "py_first", DebitState::Failed).await;
            for late in [DebitState::Clearing, DebitState::Cleared] {
                see(invoice, "py_first", late).await;
                assert_eq!(state("py_first").await.unwrap(), Some(DebitState::Failed));
            }
            assert_eq!(ledger().await, (0, 0, Status::Sent));

            // The retry is a new debit.
            see(invoice, "py_retry", DebitState::Clearing).await;
            see(invoice, "py_retry", DebitState::Cleared).await;
            assert_eq!(state("py_retry").await.unwrap(), Some(DebitState::Cleared));
            assert!(clearing().await.unwrap().is_empty());
        })
        .await;
    }
}
