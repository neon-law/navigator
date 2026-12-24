//! Stripe invoices and payments, cloud costs, and simulated billing fixtures.

pub mod gcp_cost;
pub mod gcp_cost_daily;
pub mod partner_model;
pub mod stripe;

pub use gcp_cost::{
    adc_token_provider, billing_account_from_table, billing_export_tables, format_cost_sql,
    parse_cost_rows, BillingClient, CostReport, CostRow, ProjectCost, StaticToken, TokenProvider,
};

use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Opaque identifier the invoice issuer (Stripe) returns for a created
/// invoice. Used to correlate later events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceId(pub String);

/// Opaque identifier for a billing contact.
/// Resolved once per billed party via find-or-create on email; the same
/// email always returns the same contact, never duplicated, so resolution
/// is idempotent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactId(pub String);

/// One bank account as listed from the provider, read-only. The firm's
/// pooled IOLTA account for a state is one of these; which state it serves
/// is recorded by `store::iolta_accounts`. Amounts use minor units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustBankAccount {
    /// external account ID (a GUID) — the stable identity.
    pub account_id: String,
    /// The bank’s short chart-of-accounts `Code` (`"090"`), when set.
    pub code: Option<String>,
    pub name: String,
    pub currency: String,
    /// The balance the accounting source reports for the account, in minor units.
    pub balance_cents: i64,
}

/// Which way money moved on a bank account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustTransactionKind {
    /// Money into the account — a client's deposit into trust.
    Receive,
    /// Money out of the account — either the pooled IOLTA → operating
    /// withdrawal that settles invoices, or a refund of unearned funds back
    /// to a client. Which one it is, is told by whether the lines name
    /// invoices.
    Spend,
}

/// One line on a bank transaction. On the pooled withdrawal each line is an
/// allocation: how much of the one bank transfer settles which invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustTransactionLine {
    pub description: String,
    pub amount_cents: i64,
    /// The invoice this line settles, as the line's own reference names it.
    /// `None` on a line that settles no invoice — a refund's line, or an
    /// unlabelled one.
    pub invoice_reference: Option<String>,
}

/// One bank transaction on a trust account, read-only. Navigator mirrors
/// these; the firm's bookkeeper records them in the accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustBankTransaction {
    /// external transaction ID — the idempotency key the mirror posts on.
    pub transaction_id: String,
    pub kind: TrustTransactionKind,
    /// The bank account it moved on; matched against the mirrored pooled
    /// account for a state.
    pub account_id: String,
    /// The transaction-level `Reference` (`Matter <project uuid or code>`).
    pub reference: String,
    /// Total moved, minor units.
    pub amount_cents: i64,
    pub currency: String,
    pub occurred_at: DateTime<Utc>,
    pub line_items: Vec<TrustTransactionLine>,
}

/// Invoice line code for an unearned deposit into the Client's trust account.
pub const ADVANCE_DEPOSIT_ACCOUNT_CODE: &str = "advance_deposit";

/// One line on an invoice. Money is carried in **minor units (cents)** —
/// never a float — and rendered to a decimal string only at the wire
/// boundary. Quantity is whole units (a flat-fee matter bills quantity 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLine {
    pub description: String,
    pub quantity: u32,
    pub unit_amount_cents: i64,
    /// Accounting classification for the line.
    pub account_code: String,
    /// Stable cost identity for a reimbursable expense line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_cost_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source_reference: Option<String>,
}

/// The invoice to raise for a matter: who is billed and the line items.
/// `reference` is the human-facing matter reference shown on the invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceRequest {
    /// Resolved accounting contact, when the caller has one. Absent on
    /// older journaled requests; Stripe bills by name and email.
    #[serde(default)]
    pub contact_id: Option<ContactId>,
    /// The billed party, as Stripe shows it on the invoice.
    pub contact_name: String,
    pub contact_email: String,
    pub reference: String,
    pub line_items: Vec<InvoiceLine>,
    /// Explicit issue date when the caller freezes one.
    #[serde(default)]
    pub issued_date: Option<NaiveDate>,
    /// When payment is due, when the caller sets one.
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
}

/// The billed party to resolve (find-or-create) in the accounting system
/// before an invoice is raised against it. `email` is the **match key** —
/// the payer's identity for this lookup. `name` is the display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRequest {
    pub name: String,
    pub email: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BillingError {
    #[error("provider error: {0}")]
    Provider(String),
    /// The provider has no such record, as when a draft was deleted there.
    #[error("provider has no such record")]
    Missing,
}

#[async_trait]
pub trait BillingProvider: Send + Sync {
    /// Resolve the billed party to a provider contact id, creating the
    /// contact when it does not yet exist. Idempotent: a contact with the
    /// same email is returned, never duplicated.
    async fn ensure_contact(&self, request: &ContactRequest) -> Result<ContactId, BillingError>;

    /// List the provider's bank accounts. Read-only, and read for exactly
    /// one purpose: refreshing the mirrored balance of the pooled IOLTA
    /// account each state's matters draw on. Navigator never opens, closes,
    /// or writes to an account.
    async fn list_bank_accounts(&self) -> Result<Vec<TrustBankAccount>, BillingError>;

    /// List bank transactions — the deposits into trust, the refunds out of
    /// it, and the pooled withdrawal that settles invoices. Read-only: the
    /// firm posts these in the accounts and Navigator mirrors what it finds.
    async fn list_trust_transactions(&self) -> Result<Vec<TrustBankTransaction>, BillingError>;
}

/// Accounting provider that reports configuration errors.
#[derive(Default)]
pub struct DisabledBillingProvider;

fn billing_disabled() -> BillingError {
    BillingError::Provider("billing automation is disabled".into())
}

#[async_trait]
impl BillingProvider for DisabledBillingProvider {
    async fn ensure_contact(&self, _: &ContactRequest) -> Result<ContactId, BillingError> {
        Err(billing_disabled())
    }
    async fn list_bank_accounts(&self) -> Result<Vec<TrustBankAccount>, BillingError> {
        Err(billing_disabled())
    }
    async fn list_trust_transactions(&self) -> Result<Vec<TrustBankTransaction>, BillingError> {
        Err(billing_disabled())
    }
}

/// In-process stub. Records every contact resolve and serves canned
/// trust reads, empty until a test seeds them.
#[derive(Default)]
pub struct StubBillingProvider {
    contact_calls: Mutex<Vec<ContactRequest>>,
    /// Canned `list_bank_accounts` rows. Empty until a test seeds them.
    listed_bank_accounts: Mutex<Vec<TrustBankAccount>>,
    /// Canned `list_trust_transactions` rows. Empty until a test seeds them.
    listed_trust_transactions: Mutex<Vec<TrustBankTransaction>>,
}

impl StubBillingProvider {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The development-fixture provider. Synthetic matters bill through
    /// Stripe, so this is the plain stub.
    #[must_use]
    pub fn for_simulated_matters() -> Self {
        Self::default()
    }

    /// Pre-seed what `list_bank_accounts` returns, so an IOLTA mirror test
    /// can simulate the firm's pooled trust accounts in the accounts.
    pub fn set_listed_bank_accounts(&self, accounts: Vec<TrustBankAccount>) {
        *self
            .listed_bank_accounts
            .lock()
            .expect("stub provider lock") = accounts;
    }

    /// Pre-seed what `list_trust_transactions` returns, so a trust-ledger
    /// test can simulate deposits, refunds, and the pooled withdrawal.
    pub fn set_listed_trust_transactions(&self, transactions: Vec<TrustBankTransaction>) {
        *self
            .listed_trust_transactions
            .lock()
            .expect("stub provider lock") = transactions;
    }

    /// Snapshot of every `ensure_contact` call so far.
    #[must_use]
    pub fn contact_calls(&self) -> Vec<ContactRequest> {
        self.contact_calls
            .lock()
            .expect("stub provider lock")
            .clone()
    }
}

#[async_trait]
impl BillingProvider for StubBillingProvider {
    async fn ensure_contact(&self, request: &ContactRequest) -> Result<ContactId, BillingError> {
        self.contact_calls
            .lock()
            .expect("stub provider lock")
            .push(request.clone());
        // Deterministic on email, mirroring the real provider's match on
        // the payer's email — a repeated resolve is stable.
        Ok(ContactId(format!("stub-contact-{}", request.email)))
    }

    async fn list_bank_accounts(&self) -> Result<Vec<TrustBankAccount>, BillingError> {
        Ok(self
            .listed_bank_accounts
            .lock()
            .expect("stub provider lock")
            .clone())
    }

    async fn list_trust_transactions(&self) -> Result<Vec<TrustBankTransaction>, BillingError> {
        Ok(self
            .listed_trust_transactions
            .lock()
            .expect("stub provider lock")
            .clone())
    }
}

/// A server that promises more bytes than it sends, then hangs up.
#[cfg(test)]
pub(crate) fn hangs_up_mid_body() -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n%PDF-")
            .unwrap();
    });
    format!("http://{address}")
}

#[cfg(test)]
mod tests {
    use super::{
        BillingProvider, ContactId, ContactRequest, DisabledBillingProvider, StubBillingProvider,
    };

    fn acme_contact() -> ContactRequest {
        ContactRequest {
            name: "Acme LLC".into(),
            email: "ap@acme.example".into(),
        }
    }

    #[tokio::test]
    async fn disabled_provider_refuses_contacts_and_trust_reads() {
        let provider = DisabledBillingProvider;
        assert!(provider.ensure_contact(&acme_contact()).await.is_err());
        assert!(provider.list_bank_accounts().await.is_err());
        assert!(provider.list_trust_transactions().await.is_err());
    }

    #[tokio::test]
    async fn stub_ensure_contact_records_calls_and_is_deterministic_on_name() {
        let stub = StubBillingProvider::new();
        let a = stub.ensure_contact(&acme_contact()).await.unwrap();
        let b = stub.ensure_contact(&acme_contact()).await.unwrap();
        assert_eq!(a, b, "same email resolves to the same contact id");
        assert_eq!(a, ContactId("stub-contact-ap@acme.example".into()));

        let calls = stub.contact_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], acme_contact());
    }
}
