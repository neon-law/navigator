//! The Matter Invoice ledger (LAW-507): every invoice a matter is billed,
//! with its payments as separate rows.
//!
//! Stripe is the only invoice issuer. Money collected outside Stripe — in
//! person, by check or wire — is recorded by hand under its `source` and
//! `external_id`. The balance due is the invoice less its
//! payments; a credit on a Navigator-composed invoice names the payment it
//! applies. See `docs/glossary/matter-invoice.md`.
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::accounting as authority;

/// How a payment reference names the Project it settles: `Matter <uuid or
/// code>`, the convention trust deposits and refunds carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectScopeRef {
    Id(Uuid),
    Code(String),
}

/// Parse `Matter <project uuid or code>`. `None` when the prefix is missing
/// or the remainder is neither a UUID nor a valid Project code.
#[must_use]
pub fn project_scope_from_reference(reference: &str) -> Option<ProjectScopeRef> {
    let token = reference.trim().strip_prefix("Matter ")?.trim();
    if let Ok(id) = Uuid::parse_str(token) {
        return Some(ProjectScopeRef::Id(id));
    }
    crate::projects::is_valid_code(token).then(|| ProjectScopeRef::Code(token.to_string()))
}

/// Resolve [`project_scope_from_reference`] against the store.
///
/// # Errors
/// [`MatterInvoiceError::Projects`] when the lookup itself fails.
pub async fn resolve_project_scope(
    db: &ApplicationStore,
    reference: &str,
) -> Result<Option<Uuid>, MatterInvoiceError> {
    match project_scope_from_reference(reference) {
        Some(ProjectScopeRef::Id(id)) => Ok(crate::projects::find_by_id(db, id)
            .await?
            .map(|project| project.id)),
        Some(ProjectScopeRef::Code(code)) => Ok(crate::projects::find_by_code(db, &code)
            .await?
            .map(|project| project.id)),
        None => Ok(None),
    }
}

/// Where an invoice came from, or where money arrived outside Stripe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Stripe,
    InPerson,
    Check,
    Wire,
    Other,
    /// The issuer on an existing Xero invoice or its historical payment.
    Xero,
    /// An imported invoice retained for reconciliation.
    #[serde(other)]
    Imported,
}

impl Source {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stripe => "stripe",
            Self::InPerson => "in_person",
            Self::Check => "check",
            Self::Wire => "wire",
            Self::Other => "other",
            Self::Xero => "xero",
            Self::Imported => "imported",
        }
    }

    fn historical(self) -> bool {
        matches!(self, Self::Xero | Self::Imported)
    }
}

#[cfg(test)]
#[test]
fn source_preserves_xero_identity_on_readback_and_remains_historical() {
    let source: Source = serde_json::from_str(r#""xero""#).unwrap();
    assert_eq!(source, Source::Xero);
    assert_eq!(source.as_str(), "xero");
    assert!(source.historical());
    assert!(!Source::Stripe.historical());
}

/// An invoice's state. `pending` is a Navigator-composed Stripe invoice
/// whose draft is not created yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Draft,
    Sent,
    Paid,
    Void,
    Uncollectible,
    /// A charge on the invoice is under a Stripe dispute, or lost one
    /// (ENG-1441): a returned ACH debit is a dispute that opens lost. The
    /// provider snapshot's own status returns only when the Firm keeps the
    /// money.
    Disputed,
}

impl Status {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Draft => "draft",
            Self::Sent => "sent",
            Self::Paid => "paid",
            Self::Void => "void",
            Self::Uncollectible => "uncollectible",
            Self::Disputed => "disputed",
        }
    }

    /// Whether the invoice still asks to be paid.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Sent)
    }
}

/// One ledger invoice with the payments recorded against it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterInvoice {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source: Source,
    pub external_id: Option<String>,
    pub reference: String,
    pub status: Status,
    pub amount_cents: i64,
    /// The sum of the invoice's payments.
    pub amount_paid_cents: i64,
    /// Payments moved into the collectible balance through an approved replacement.
    #[serde(default)]
    pub carried_payment_cents: i64,
    /// Bank debits still clearing; none of it is received.
    #[serde(default)]
    pub clearing_cents: i64,
    #[serde(default)]
    pub replacement_state: Option<InvoiceReplacement>,
    pub currency: String,
    pub issued_on: Option<NaiveDate>,
    pub due_on: Option<NaiveDate>,
    pub payer: Option<String>,
    pub memo: Option<String>,
    pub status_reason: Option<String>,
    pub client_visible: bool,
    #[serde(default)]
    pub invoice_document_id: Option<Uuid>,
    #[serde(default)]
    pub invoice_number: Option<String>,
    pub stripe_account_id: Option<String>,
    pub destination: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The reviewed amounts and original invoice referenced by a replacement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceReplacement {
    pub original_reference: String,
    pub original_total_cents: i64,
    pub carried_cents: i64,
    pub approved: bool,
}

impl MatterInvoice {
    /// Issued invoices shared with the client, including their closed history.
    #[must_use]
    pub const fn visible_to_client(&self) -> bool {
        self.client_visible && !matches!(self.status, Status::Pending | Status::Draft)
    }

    /// Invoice value before applying payments from an approved replacement.
    #[must_use]
    pub fn reported_total_cents(&self) -> i64 {
        self.amount_cents.saturating_add(self.carried_payment_cents)
    }

    /// Money applied here, including payments retained on the replaced invoice.
    #[must_use]
    pub fn reported_paid_cents(&self) -> i64 {
        self.amount_paid_cents
            .saturating_add(self.carried_payment_cents)
    }

    /// What the invoice is still owed; zero once it is settled, void, or
    /// uncollectible. A disputed payment counts until the bank takes it back.
    #[must_use]
    pub fn balance_due_cents(&self) -> i64 {
        collectible_balance(self.status, self.amount_cents, self.amount_paid_cents)
    }

    /// The part of the balance due that a bank debit is already clearing.
    #[must_use]
    pub fn processing_cents(&self) -> i64 {
        self.clearing_cents.min(self.balance_due_cents())
    }
}

fn collectible_balance(status: Status, amount_cents: i64, paid_cents: i64) -> i64 {
    if matches!(status, Status::Sent | Status::Draft | Status::Disputed) {
        (amount_cents - paid_cents).max(0)
    } else {
        0
    }
}

/// One payment received against an invoice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payment {
    pub id: Uuid,
    pub invoice_id: Uuid,
    pub amount_cents: i64,
    pub received_on: NaiveDate,
    pub source: Source,
    pub external_id: Option<String>,
    pub payer: Option<String>,
    pub memo: Option<String>,
    pub client_visible: bool,
    /// The processing fee the provider kept on this row: a refund's own
    /// balance-transaction fee, read at cost (ENG-1441). Zero on payments.
    pub fee_cents: i64,
    pub inserted_at: DateTime<Utc>,
}

#[derive(Debug, Error)]
pub enum MatterInvoiceError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("no such invoice on this Project")]
    NotFound,
    #[error("that {0} is already recorded with different details")]
    Conflict(&'static str),
    #[error(transparent)]
    Projects(#[from] crate::projects::ProjectStoreError),
    #[error(transparent)]
    Brands(#[from] crate::brands::BrandError),
    #[error(transparent)]
    Postgres(#[from] authority::AccountingAuthorityError),
}

/// Every invoice column plus its paid-to-date, as one JSON row.
macro_rules! invoice_row {
    ($alias:literal) => {
        concat!(
            "to_jsonb(", $alias, ") || jsonb_build_object('amount_paid_cents', ",
            "coalesce((SELECT sum(p.amount_cents) FROM matter_invoice_payment p WHERE p.invoice_id = ",
            $alias, ".id), 0)::bigint, 'clearing_cents', ",
            "coalesce((SELECT sum(d.amount_cents) FROM invoice_debit d WHERE d.state = 'clearing' AND d.invoice_id = ",
            $alias, ".id), 0)::bigint, 'carried_payment_cents', ",
            "coalesce((WITH RECURSIVE prior AS (",
            "SELECT r.original_invoice_id,r.carried_cents FROM matter_invoice_replacement r ",
            "WHERE r.replacement_invoice_id=", $alias, ".id AND r.approved_at IS NOT NULL ",
            "UNION ALL SELECT r.original_invoice_id,r.carried_cents FROM matter_invoice_replacement r ",
            "JOIN prior p ON p.original_invoice_id=r.replacement_invoice_id WHERE r.approved_at IS NOT NULL",
            ") SELECT sum(carried_cents) FROM prior), 0)::bigint, 'replacement_state', ",
            "(SELECT jsonb_build_object('original_reference', old.reference, ",
            "'original_total_cents', old.amount_cents, 'carried_cents', r.carried_cents, ",
            "'approved', r.approved_at IS NOT NULL) ",
            "FROM matter_invoice_replacement r JOIN matter_invoice old ON old.id=r.original_invoice_id ",
            "WHERE r.replacement_invoice_id=", $alias, ".id)) AS row"
        )
    };
}

/// Every invoice for a set of matters, newest first.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] if the lookup fails.
pub async fn for_projects(
    _db: &ApplicationStore,
    project_ids: &[Uuid],
) -> Result<Vec<MatterInvoice>, MatterInvoiceError> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "SELECT ",
        invoice_row!("m"),
        " FROM matter_invoice m WHERE m.project_id = ANY($1) ",
        "ORDER BY m.issued_on DESC NULLS FIRST, m.inserted_at DESC"
    ))
    .bind(project_ids.to_vec());
    Ok(authority::rows(&pg, query).await?)
}

/// One invoice on `project`.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] if the lookup fails.
pub async fn find(project: Uuid, id: Uuid) -> Result<Option<MatterInvoice>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "SELECT ",
        invoice_row!("m"),
        " FROM matter_invoice m WHERE m.project_id = $1 AND m.id = $2"
    ))
    .bind(project)
    .bind(id);
    Ok(authority::maybe(&pg, query).await?)
}

/// The payments recorded against one invoice, oldest first.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] if the lookup fails.
pub async fn payments(invoice: Uuid) -> Result<Vec<Payment>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "SELECT to_jsonb(p) AS row FROM matter_invoice_payment p \
         WHERE p.invoice_id = $1 ORDER BY p.received_on, p.inserted_at, p.id",
    )
    .bind(invoice);
    Ok(authority::rows(&pg, query).await?)
}

/// Resolve the invoice a trust withdrawal line settles: by its issuer id (a
/// Stripe invoice id, an imported external ID), by its ledger id, or by
/// its reference when exactly one invoice carries it. An ambiguous line is
/// `None`, so the caller refuses the whole withdrawal.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when a lookup fails.
pub async fn find_for_allocation(
    _db: &ApplicationStore,
    reference: &str,
) -> Result<Option<MatterInvoice>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let by_id = Uuid::parse_str(reference.trim()).ok();
    for query in [
        sqlx::query(concat!(
            "SELECT ",
            invoice_row!("m"),
            " FROM matter_invoice m WHERE m.external_id = $1 OR m.id = $2 LIMIT 2"
        ))
        .bind(reference.trim())
        .bind(by_id),
        sqlx::query(concat!(
            "SELECT ",
            invoice_row!("m"),
            " FROM matter_invoice m WHERE m.reference = $1 LIMIT 2"
        ))
        .bind(reference.trim())
        .bind(by_id),
    ] {
        let mut matches: Vec<MatterInvoice> = authority::rows(&pg, query).await?;
        match matches.len() {
            1 => return Ok(Some(matches.remove(0))),
            0 => {}
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// An invoice recorded by hand: money collected outside Stripe, or a Stripe
/// invoice issued outside Navigator.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRecord {
    pub source: Source,
    pub external_id: String,
    pub amount_cents: i64,
    #[serde(default = "usd")]
    pub currency: String,
    pub status: Status,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub issued_on: Option<NaiveDate>,
    #[serde(default)]
    pub due_on: Option<NaiveDate>,
    #[serde(default)]
    pub payer: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub client_visible: bool,
    #[serde(default)]
    pub receipt_document_id: Option<Uuid>,
}

fn usd() -> String {
    "USD".into()
}

fn text(value: Option<&str>, limit: usize) -> bool {
    value.is_none_or(|value| {
        !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
    })
}

impl NewRecord {
    fn validate(&self) -> Result<(), MatterInvoiceError> {
        if self.source.historical() {
            return Err(MatterInvoiceError::Invalid(
                "record the payment source for a new invoice",
            ));
        }
        if matches!(self.status, Status::Pending) {
            return Err(MatterInvoiceError::Invalid(
                "a recorded invoice is draft, sent, paid, void, or uncollectible",
            ));
        }
        if self.amount_cents < 0 {
            return Err(MatterInvoiceError::Invalid(
                "amount must be zero or more cents",
            ));
        }
        if !(self.currency.len() == 3 && self.currency.bytes().all(|b| b.is_ascii_uppercase())) {
            return Err(MatterInvoiceError::Invalid(
                "currency must be an ISO code like USD",
            ));
        }
        if !text(Some(&self.external_id), 200)
            || !text(self.reference.as_deref(), 200)
            || !text(self.payer.as_deref(), 300)
            || !text(self.memo.as_deref(), 2000)
        {
            return Err(MatterInvoiceError::Invalid(
                "check the external id, reference, payer, and memo",
            ));
        }
        if self.source == Source::Stripe && !self.external_id.starts_with("in_") {
            return Err(MatterInvoiceError::Invalid(
                "a Stripe invoice's external id is its in_ id",
            ));
        }
        Ok(())
    }
}

/// Record one invoice by hand. Recording the same source and external id
/// again with the same amount returns the first row; a different amount is
/// a conflict. A Stripe invoice Navigator already holds is matched by its
/// id, never duplicated.
///
/// # Errors
/// [`MatterInvoiceError::Invalid`] for a bad record;
/// [`MatterInvoiceError::Conflict`] for a reused id with other details.
pub async fn record(
    project: Uuid,
    actor: Option<Uuid>,
    input: &NewRecord,
) -> Result<MatterInvoice, MatterInvoiceError> {
    record_with_account(project, actor, input, None).await
}

/// Record a Stripe invoice on the account that proved its identity.
pub async fn record_verified_stripe(
    project: Uuid,
    actor: Uuid,
    input: &NewRecord,
    account: &str,
) -> Result<MatterInvoice, MatterInvoiceError> {
    if input.source != Source::Stripe {
        return Err(MatterInvoiceError::Invalid(
            "verified record requires Stripe",
        ));
    }
    record_with_account(project, Some(actor), input, Some(account)).await
}

async fn record_with_account(
    project: Uuid,
    actor: Option<Uuid>,
    input: &NewRecord,
    account: Option<&str>,
) -> Result<MatterInvoice, MatterInvoiceError> {
    input.validate()?;
    let pg = authority::authority().await?;
    let reference = input.reference.clone().unwrap_or_else(|| {
        format!(
            "{} {}",
            match input.source {
                Source::Stripe => "Stripe invoice",
                Source::InPerson => "Collected in person",
                Source::Check => "Check",
                Source::Wire => "Wire",
                Source::Other | Source::Xero | Source::Imported => "Payment",
            },
            input.external_id.trim()
        )
    });
    let query = sqlx::query(
        "INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,
         currency,issued_on,due_on,payer,memo,client_visible,receipt_document_id,created_by,stripe_account_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
         ON CONFLICT (project_id,source,external_id) DO UPDATE
         SET stripe_account_id=excluded.stripe_account_id
         WHERE matter_invoice.stripe_account_id IS NULL AND excluded.stripe_account_id IS NOT NULL
           AND matter_invoice.amount_cents=excluded.amount_cents AND matter_invoice.currency=excluded.currency",
    )
    .bind(Uuid::now_v7())
    .bind(project)
    .bind(input.source.as_str())
    .bind(input.external_id.trim())
    .bind(reference.trim())
    .bind(input.status.as_str())
    .bind(input.amount_cents)
    .bind(&input.currency)
    .bind(input.issued_on)
    .bind(input.due_on)
    .bind(input.payer.as_deref().map(str::trim))
    .bind(input.memo.as_deref().map(str::trim))
    .bind(input.client_visible)
    .bind(input.receipt_document_id)
    .bind(actor)
    .bind(account);
    authority::execute(&pg, query).await?;
    let existing = by_external(project, input.source, input.external_id.trim())
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if existing.amount_cents != input.amount_cents
        || existing.currency != input.currency
        || account.is_some_and(|account| existing.stripe_account_id.as_deref() != Some(account))
    {
        return Err(MatterInvoiceError::Conflict("invoice"));
    }
    Ok(existing)
}

/// The values a lawyer confirms from a manually issued invoice PDF.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachInvoicePdf {
    pub document_id: Uuid,
    pub invoice_number: String,
    pub amount_cents: i64,
    pub currency: String,
}

/// The file must be a live invoice Document for the client lens. The receipt
/// links also cover older records whose Document was filed under another kind.
macro_rules! invoice_pdf_asset_filter {
    () => {
        " AND a.kind='invoice' AND a.content_type='application/pdf' AND a.visibility='client'
          AND a.deleted_at IS NULL AND a.purged_at IS NULL
          AND NOT EXISTS (SELECT FROM project_costs c WHERE c.project_id=a.project_id AND c.receipt_document_id=a.id)
          AND NOT EXISTS (SELECT FROM matter_invoice r WHERE r.project_id=a.project_id AND r.receipt_document_id=a.id)"
    };
}

/// Read the storage key of the exact attached revision if it is still shared.
pub async fn invoice_pdf_storage_key(
    invoice: &MatterInvoice,
) -> Result<Option<String>, MatterInvoiceError> {
    let (Some(id), Some(_)) = (invoice.invoice_document_id, &invoice.invoice_number) else {
        return Ok(None);
    };
    if !invoice.visible_to_client() || invoice.source == Source::Stripe {
        return Ok(None);
    }
    let pg = authority::authority().await?;
    Ok(authority::maybe(
        &pg,
        sqlx::query(concat!(
            "SELECT to_jsonb(a.storage_key) AS row FROM asset a WHERE a.project_id=$1 AND a.id=$2",
            invoice_pdf_asset_filter!()
        ))
        .bind(invoice.project_id)
        .bind(id),
    )
    .await?)
}

/// Attach one shared invoice revision to an existing non-Stripe ledger row.
/// The human confirmation binds the PDF number and its printed total and currency.
pub async fn attach_invoice_pdf(
    project: Uuid,
    invoice: Uuid,
    input: &AttachInvoicePdf,
) -> Result<MatterInvoice, MatterInvoiceError> {
    let number = input.invoice_number.trim();
    if number.is_empty() || !text(Some(&input.invoice_number), 200) {
        return Err(MatterInvoiceError::Invalid(
            "supply the number printed on the invoice PDF",
        ));
    }
    let existing = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if !existing.visible_to_client()
        || existing.source == Source::Stripe
        || existing.amount_cents != input.amount_cents
        || existing.currency != input.currency
    {
        return Err(MatterInvoiceError::Invalid(
            "select a shared, issued non-Stripe invoice and confirm its total and currency",
        ));
    }
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "UPDATE matter_invoice m SET invoice_document_id=$3, invoice_number=$4, updated_at=now()
         WHERE m.project_id=$1 AND m.id=$2 AND m.source <> 'stripe' AND m.client_visible
           AND m.status NOT IN ('pending', 'draft') AND m.amount_cents=$5 AND m.currency=$6
           AND (m.invoice_document_id IS NULL OR (m.invoice_document_id=$3 AND m.invoice_number=$4))
           AND EXISTS (SELECT FROM asset a WHERE a.id=$3 AND a.project_id=m.project_id",
        invoice_pdf_asset_filter!(),
        ")"
    ))
    .bind(project)
    .bind(invoice)
    .bind(input.document_id)
    .bind(number)
    .bind(input.amount_cents)
    .bind(&input.currency);
    let changed = match authority::execute(&pg, query).await {
        Ok(changed) => changed,
        Err(error) if error.violates("matter_invoice_invoice_document_id_key") => {
            return Err(MatterInvoiceError::Conflict("invoice document"));
        }
        Err(error) => return Err(error.into()),
    };
    if changed == 0 {
        return Err(MatterInvoiceError::Invalid(
            "select an unlinked, shared invoice PDF on this Project",
        ));
    }
    find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

/// The invoice one issuer id names on `project`.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] if the lookup fails.
pub async fn by_external(
    project: Uuid,
    source: Source,
    external_id: &str,
) -> Result<Option<MatterInvoice>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "SELECT ",
        invoice_row!("m"),
        " FROM matter_invoice m WHERE m.project_id = $1 AND m.source = $2 AND m.external_id = $3"
    ))
    .bind(project)
    .bind(source.as_str())
    .bind(external_id);
    Ok(authority::maybe(&pg, query).await?)
}

/// Find the invoice owned by a previously verified Stripe account.
pub async fn for_stripe_account(
    account: &str,
    external_id: &str,
) -> Result<Option<MatterInvoice>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "SELECT ", invoice_row!("m"),
        " FROM matter_invoice m WHERE m.source='stripe' AND m.stripe_account_id=$1 AND m.external_id=$2 LIMIT 2"
    )).bind(account).bind(external_id);
    let mut invoices: Vec<MatterInvoice> = authority::rows(&pg, query).await?;
    if invoices.len() > 1 {
        return Err(MatterInvoiceError::Conflict("Stripe invoice identity"));
    }
    Ok(invoices.pop())
}

/// The provider-bound invoices a missed-event pass can refresh.
pub async fn stripe_refresh_queue() -> Result<Vec<(Uuid, Uuid)>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    Ok(authority::rows(&pg, sqlx::query(
        "SELECT jsonb_build_array(project_id, id) AS row FROM matter_invoice
         WHERE source='stripe' AND stripe_account_id IS NOT NULL AND external_id IS NOT NULL
           AND (status IN ('draft','sent','uncollectible') OR updated_at >= now() - interval '30 days')
         ORDER BY project_id, id"
    )).await?)
}

/// Apply provider status and verified delivery on the existing invoice.
/// Preserve newer statuses and the private state of void and imported records.
/// A chargeback holds the invoice's status while it is contested or once it
/// is lost (ENG-1441): `dispute_active` marks a `sent` or `paid` invoice
/// `disputed`, and a dispute won lets the snapshot's own status through.
pub async fn reconcile_stripe_status(
    invoice: &MatterInvoice,
    status: Status,
    publish: bool,
    dispute_active: bool,
) -> Result<(), MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "WITH current_invoice AS (
            SELECT id, status, client_visible, destination
            FROM matter_invoice WHERE id=$1 AND project_id=$4 AND source='stripe'
            FOR UPDATE
         ), reconciled AS (
            SELECT id, CASE
                WHEN status IN ('sent','paid') AND $5 AND $2 IN ('sent','paid') THEN 'disputed'
                WHEN status='disputed' AND NOT $5 THEN $2
                WHEN status='draft' AND $2 IN ('sent','paid','void','uncollectible') THEN $2
                WHEN status='sent' AND $2 IN ('paid','void','uncollectible') THEN $2
                WHEN status='uncollectible' AND $2 IN ('paid','void') THEN $2
                ELSE status
            END AS status,
            client_visible OR ($3 AND destination IS NOT NULL
                AND status NOT IN ('pending','void') AND $2 <> 'void') AS client_visible
            FROM current_invoice
         )
         UPDATE matter_invoice m SET status=r.status, client_visible=r.client_visible, updated_at=now()
         FROM reconciled r WHERE m.id=r.id AND
            (m.status, m.client_visible) IS DISTINCT FROM (r.status, r.client_visible)",
    )
    .bind(invoice.id)
    .bind(status.as_str())
    .bind(publish)
    .bind(invoice.project_id)
    .bind(dispute_active);
    authority::execute(&pg, query).await?;
    Ok(())
}

/// A payment received against an invoice.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPayment {
    pub amount_cents: i64,
    pub received_on: NaiveDate,
    pub source: Source,
    #[serde(default)]
    pub external_id: Option<String>,
    #[serde(default)]
    pub payer: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub client_visible: bool,
}

/// Record a payment. A payment that settles the balance marks a sent
/// invoice paid. Recording the same source and external id again returns
/// the first payment.
///
/// # Errors
/// [`MatterInvoiceError::Invalid`] for a bad payment or a void invoice;
/// [`MatterInvoiceError::NotFound`] for an invoice off the Project.
pub async fn record_payment(
    project: Uuid,
    invoice: Uuid,
    actor: Option<Uuid>,
    input: &NewPayment,
) -> Result<(MatterInvoice, Payment), MatterInvoiceError> {
    if input.amount_cents <= 0
        || input.received_on > Utc::now().date_naive()
        || input.source.historical()
        || !text(input.external_id.as_deref(), 200)
        || !text(input.payer.as_deref(), 300)
        || !text(input.memo.as_deref(), 2000)
    {
        return Err(MatterInvoiceError::Invalid(
            "a payment is a positive amount received today or earlier, from its own source",
        ));
    }
    let current = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if matches!(current.status, Status::Void | Status::Pending) {
        return Err(MatterInvoiceError::Invalid(
            "a void or uncreated invoice takes no payment",
        ));
    }
    let pg = authority::authority().await?;
    let id = Uuid::now_v7();
    let query = sqlx::query(
        "INSERT INTO matter_invoice_payment (id,invoice_id,amount_cents,received_on,source,external_id,
         payer,memo,client_visible,recorded_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
         ON CONFLICT (invoice_id,source,external_id) DO NOTHING",
    )
    .bind(id)
    .bind(invoice)
    .bind(input.amount_cents)
    .bind(input.received_on)
    .bind(input.source.as_str())
    .bind(input.external_id.as_deref().map(str::trim))
    .bind(input.payer.as_deref().map(str::trim))
    .bind(input.memo.as_deref().map(str::trim))
    .bind(input.client_visible)
    .bind(actor);
    authority::execute(&pg, query).await?;
    let recorded = payments(invoice)
        .await?
        .into_iter()
        .find(|payment| {
            payment.id == id
                || (input.external_id.is_some()
                    && payment.source == input.source
                    && payment.external_id.as_deref()
                        == input.external_id.as_deref().map(str::trim))
        })
        .ok_or(MatterInvoiceError::NotFound)?;
    if recorded.amount_cents != input.amount_cents {
        return Err(MatterInvoiceError::Conflict("payment"));
    }
    let settle = sqlx::query(
        "UPDATE matter_invoice m SET status='paid', updated_at=now() WHERE m.id=$1 AND m.status='sent'
         AND (SELECT coalesce(sum(p.amount_cents),0) FROM matter_invoice_payment p WHERE p.invoice_id=m.id) >= m.amount_cents",
    )
    .bind(invoice);
    authority::execute(&pg, settle).await?;
    let invoice = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    Ok((invoice, recorded))
}

/// A refund returned against an invoice: the ledger row carries the same
/// money a payment row would, negative (ENG-1441).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRefund {
    /// The amount returned to the payer, positive.
    pub amount_cents: i64,
    pub received_on: NaiveDate,
    pub source: Source,
    /// The provider's refund (or dispute-withdrawal) identity, required:
    /// a refund must name its evidence, and the id makes the webhook and
    /// the recovery loop record it once.
    pub external_id: String,
    #[serde(default)]
    pub payer: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub client_visible: bool,
    /// The processing fee Stripe kept, read off the refund's balance
    /// transaction at cost (the IOLTA top-up precedent). Usually zero —
    /// a payment's fee is not returned with the payment.
    #[serde(default)]
    pub fee_cents: i64,
}

/// Record a refund the payer has back: its own ledger row, negative, where
/// a payment row would carry the same money positive (ENG-1441). A refund
/// never changes the invoice's status — the provider snapshot moves it —
/// and it cannot exceed the invoice's net paid. Recording the same source
/// and external id again returns the first refund.
///
/// # Errors
/// [`MatterInvoiceError::Invalid`] for a bad refund, a pending, draft, or
/// void invoice, or a refund exceeding net paid;
/// [`MatterInvoiceError::NotFound`] for an invoice off the Project;
/// [`MatterInvoiceError::Conflict`] when a concurrent refund took the
/// balance first.
pub async fn record_refund(
    project: Uuid,
    invoice: Uuid,
    actor: Option<Uuid>,
    input: &NewRefund,
) -> Result<(MatterInvoice, Payment), MatterInvoiceError> {
    if input.amount_cents <= 0
        || input.fee_cents < 0
        || input.received_on > Utc::now().date_naive()
        || input.source.historical()
        || !text(Some(input.external_id.as_str()), 200)
        || !text(input.payer.as_deref(), 300)
        || !text(input.memo.as_deref(), 2000)
    {
        return Err(MatterInvoiceError::Invalid(
            "a refund is a positive amount returned today or earlier, named by its provider id",
        ));
    }
    let current = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if matches!(
        current.status,
        Status::Void | Status::Pending | Status::Draft
    ) {
        return Err(MatterInvoiceError::Invalid(
            "a pending, draft, or void invoice takes no refund",
        ));
    }
    let rows = payments(invoice).await?;
    // Every later event reads the same refund again.
    let recorded = rows.iter().any(|payment| {
        payment.source == input.source
            && payment.external_id.as_deref() == Some(input.external_id.trim())
    });
    let paid = rows.iter().map(|payment| payment.amount_cents).sum::<i64>();
    if !recorded && paid - input.amount_cents < 0 {
        return Err(MatterInvoiceError::Conflict("refund"));
    }
    let pg = authority::authority().await?;
    let id = Uuid::now_v7();
    let query = sqlx::query(
        "INSERT INTO matter_invoice_payment (id,invoice_id,amount_cents,received_on,source,external_id,
         payer,memo,client_visible,recorded_by,fee_cents) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
         ON CONFLICT (invoice_id,source,external_id) DO NOTHING",
    )
    .bind(id)
    .bind(invoice)
    .bind(-input.amount_cents)
    .bind(input.received_on)
    .bind(input.source.as_str())
    .bind(input.external_id.trim())
    .bind(input.payer.as_deref().map(str::trim))
    .bind(input.memo.as_deref().map(str::trim))
    .bind(input.client_visible)
    .bind(actor)
    .bind(input.fee_cents);
    // The insert serializes on the invoice row (the replacement trigger
    // takes it FOR UPDATE), so two refunds race only through the paid
    // check above; the ledger's only refund writer is the idempotent
    // snapshot refresh, so the window is theoretical.
    authority::execute(&pg, query).await?;
    let recorded = payments(invoice)
        .await?
        .into_iter()
        .find(|payment| {
            payment.id == id
                || (payment.source == input.source
                    && payment.external_id.as_deref() == Some(input.external_id.trim()))
        })
        .ok_or(MatterInvoiceError::NotFound)?;
    if recorded.amount_cents != -input.amount_cents {
        return Err(MatterInvoiceError::Conflict("refund"));
    }
    let invoice = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    Ok((invoice, recorded))
}

/// The Stripe ledger invoice whose recorded payment carries one of these
/// provider identities (a charge or its payment intent): how a dispute or
/// out-of-band refund event, which names no invoice, finds the invoice it
/// belongs to (ENG-1441).
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] when the lookup fails.
pub async fn for_payment_external(
    externals: &[String],
) -> Result<Option<(Uuid, Uuid)>, MatterInvoiceError> {
    if externals.is_empty() {
        return Ok(None);
    }
    let pg = authority::authority().await?;
    let rows: Vec<(Uuid, Uuid)> = authority::rows(
        &pg,
        sqlx::query(
            "SELECT jsonb_build_array(m.project_id, m.id) AS row FROM matter_invoice m
             JOIN matter_invoice_payment p ON p.invoice_id = m.id
             WHERE m.source = 'stripe' AND p.external_id = ANY($1) LIMIT 2",
        )
        .bind(externals),
    )
    .await?;
    // Two invoices naming the same payment cannot be disambiguated from an
    // event; the caller treats that as no match rather than guessing.
    Ok(if rows.len() == 1 {
        rows.into_iter().next()
    } else {
        None
    })
}

/// Move an invoice to `status` with a reason: sent, void, uncollectible, or
/// paid. A void or uncollectible invoice needs the reason. A sent invoice
/// has reached the client, so the client's portal shows it from then on.
///
/// # Errors
/// [`MatterInvoiceError::Invalid`] for a missing reason or a transition the
/// ledger does not take.
pub async fn set_status(
    project: Uuid,
    invoice: Uuid,
    status: Status,
    reason: Option<&str>,
) -> Result<MatterInvoice, MatterInvoiceError> {
    let current = find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    let needs_reason = matches!(status, Status::Void | Status::Uncollectible);
    if (needs_reason && reason.is_none_or(|reason| reason.trim().is_empty())) || !text(reason, 1000)
    {
        return Err(MatterInvoiceError::Invalid(
            "voiding or marking an invoice uncollectible needs a reason",
        ));
    }
    let allowed = match (current.status, status) {
        (from, to) if from == to => true,
        (Status::Draft, Status::Sent | Status::Void)
        | (Status::Sent, Status::Paid | Status::Void | Status::Uncollectible)
        | (Status::Uncollectible, Status::Paid) => true,
        _ => false,
    };
    if !allowed {
        return Err(MatterInvoiceError::Invalid(
            "the invoice cannot move to that status from where it is",
        ));
    }
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "UPDATE matter_invoice SET status=$3, status_reason=coalesce($4,status_reason),
         client_visible = client_visible OR $3 = 'sent', updated_at=now()
         WHERE project_id=$1 AND id=$2 AND status=$5",
    )
    .bind(project)
    .bind(invoice)
    .bind(status.as_str())
    .bind(reason.map(str::trim))
    .bind(current.status.as_str());
    authority::execute(&pg, query).await?;
    find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

/// Close a Stripe draft that was never sent and is deleted in Stripe (Waleed, 2026-12-07): the invoice is voided
/// with `reason`, and the time and expenses drafted onto it return to unbilled, each with a `released` audit event
/// naming `actor` (the lawyer who deleted it, or for a draft deleted in Stripe, the lawyer who drafted it), so the
/// next invoice can bill them. A draft already closed this way is returned as it is.
///
/// # Errors
/// [`MatterInvoiceError::NotFound`] for an invoice off the Project; [`MatterInvoiceError::Invalid`] for an invoice
/// that is not a draft, or one with a payment recorded.
pub async fn release_deleted_draft(
    project: Uuid,
    invoice: Uuid,
    actor: Option<Uuid>,
    reason: &str,
) -> Result<MatterInvoice, MatterInvoiceError> {
    if reason.trim().is_empty() || !text(Some(reason), 1000) {
        return Err(MatterInvoiceError::Invalid(
            "deleting a draft needs a reason",
        ));
    }
    let pg = authority::authority().await?;
    let db = |error: sqlx::Error| {
        MatterInvoiceError::from(authority::AccountingAuthorityError::from(error))
    };
    let mut tx = pg.pool().begin().await.map_err(db)?;
    let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT status, created_by FROM matter_invoice WHERE project_id=$1 AND id=$2 AND source='stripe' FOR UPDATE",
    )
    .bind(project)
    .bind(invoice)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some((status, created_by)) = row else {
        return Err(MatterInvoiceError::NotFound);
    };
    let actor = actor.or(created_by).ok_or(MatterInvoiceError::Invalid(
        "the draft names no lawyer to record the deletion under",
    ))?;
    match status.as_str() {
        "draft" => {}
        "void" => {
            tx.rollback().await.map_err(db)?;
            return find(project, invoice)
                .await?
                .ok_or(MatterInvoiceError::NotFound);
        }
        _ => {
            return Err(MatterInvoiceError::Invalid(
                "only a draft that was never sent can be deleted; void a sent invoice instead",
            ))
        }
    }
    let paid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM matter_invoice_payment WHERE invoice_id=$1)",
    )
    .bind(invoice)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if paid {
        return Err(MatterInvoiceError::Invalid(
            "a draft with a payment recorded cannot be deleted",
        ));
    }
    sqlx::query(
        "SELECT set_config('navigator.time_entry_actor',$1,true),
                set_config('navigator.time_entry_event_kind','released',true),
                set_config('navigator.project_cost_actor',$1,true),
                set_config('navigator.project_cost_event_kind','released',true),
                set_config('navigator.project_cost_event_detail',$2,true)",
    )
    .bind(actor.to_string())
    .bind(reason.trim())
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "UPDATE time_entry SET billing_status='unbilled', matter_invoice_id=NULL, updated_at=now()
         WHERE project_id=$1 AND matter_invoice_id=$2 AND billing_status='invoiced'",
    )
    .bind(project)
    .bind(invoice)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "UPDATE project_costs SET billing_status='unbilled', matter_invoice_id=NULL, updated_at=now()
         WHERE project_id=$1 AND matter_invoice_id=$2 AND billing_status='invoiced'",
    )
    .bind(project)
    .bind(invoice)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "UPDATE matter_invoice SET status='void', status_reason=$3, client_visible=false, updated_at=now()
         WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(invoice)
    .bind(reason.trim())
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

/// Record that the lawyer sent the draft through Stripe. A resulting zero
/// balance stays a private paid record. An arriving webhook may have advanced
/// the status while Stripe was returning the send result.
pub async fn confirm_stripe_send(
    project: Uuid,
    invoice: Uuid,
    sent: bool,
) -> Result<MatterInvoice, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "UPDATE matter_invoice SET
         status=CASE WHEN status IN ('draft','sent') AND NOT $3 THEN 'paid'
                     WHEN status='draft' AND $3 THEN 'sent' ELSE status END,
         client_visible=client_visible OR $3, updated_at=now()
         WHERE project_id=$1 AND id=$2 AND source='stripe'",
    )
    .bind(project)
    .bind(invoice)
    .bind(sent);
    authority::execute(&pg, query).await?;
    find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

/// A Navigator-composed Stripe invoice, frozen before the provider call so a
/// retry presents exactly what the lawyer reviewed.
#[derive(Clone, Debug)]
pub struct DraftPlan {
    pub project_id: Uuid,
    pub request_id: Uuid,
    pub reference: String,
    pub amount_cents: i64,
    pub currency: String,
    pub issued_on: NaiveDate,
    pub due_on: NaiveDate,
    pub memo: Option<String>,
    /// The lines, discounts, credits, and terms the draft carries.
    pub composition: serde_json::Value,
    /// `trust` or `operating`.
    pub destination: &'static str,
    pub trust_state: Option<String>,
    pub stripe_account_id: String,
    pub destination_approval_id: Option<Uuid>,
    pub billed_person_id: Uuid,
    pub created_by: Uuid,
}

/// Verify and apply the reviewed replacement on the ledger, including its linked work.
pub async fn approve_replacement(
    project: Uuid,
    invoice: Uuid,
    actor: Uuid,
    confirmed_inactive: bool,
) -> Result<MatterInvoice, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let approved: bool =
        sqlx::query_scalar("SELECT approve_matter_invoice_replacement($1,$2,$3,$4)")
            .bind(project)
            .bind(invoice)
            .bind(actor)
            .bind(confirmed_inactive)
            .fetch_one(pg.pool())
            .await
            .map_err(authority::AccountingAuthorityError::from)
            .map_err(draft_insert_error)?;
    if !approved {
        return Err(MatterInvoiceError::NotFound);
    }
    find(project, invoice)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

/// A reserved replacement must be approved before it is sent.
pub async fn require_replacement_review(invoice: Uuid) -> Result<bool, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let approved: Option<bool> = sqlx::query_scalar(
        "SELECT approved_at IS NOT NULL FROM matter_invoice_replacement WHERE replacement_invoice_id=$1",
    )
    .bind(invoice)
    .fetch_optional(pg.pool())
    .await
    .map_err(authority::AccountingAuthorityError::from)?;
    if approved == Some(false) {
        return Err(MatterInvoiceError::Invalid(
            "Review and approve the invoice replacement before sending",
        ));
    }
    Ok(approved.is_some())
}

/// Require supported credit evidence before Stripe finalizes a draft.
pub async fn require_current_credit(
    project: Uuid,
    invoice: Uuid,
) -> Result<(), MatterInvoiceError> {
    let pg = authority::authority().await?;
    let refusal: Option<String> =
        sqlx::query_scalar("SELECT matter_invoice_credit_send_error($1, $2)")
            .bind(invoice)
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .map_err(authority::AccountingAuthorityError::from)?;
    match refusal.as_deref() {
        None => Ok(()),
        Some("unsupported_legacy_credit") => Err(MatterInvoiceError::Invalid(
            "Create a new draft with a recorded payment or cleared trust transfer for the credit",
        )),
        Some(_) => Err(MatterInvoiceError::Invalid(
            "Review the cleared trust transfer before sending",
        )),
    }
}

fn draft_insert_error(error: authority::AccountingAuthorityError) -> MatterInvoiceError {
    if matches!(&error, authority::AccountingAuthorityError::Query(sqlx::Error::Database(database))
        if database.constraint() == Some("matter_invoice_credit_available"))
    {
        return MatterInvoiceError::Invalid(
            "Credit requires an eligible payment or cleared trust transfer with enough unapplied funds",
        );
    }
    if matches!(&error, authority::AccountingAuthorityError::Query(sqlx::Error::Database(database))
        if database.constraint() == Some("matter_invoice_replacement_terms"))
    {
        return MatterInvoiceError::Invalid(
            "Review the original invoice, payments, and collection status",
        );
    }
    if error.violates("matter_invoice_replacement_pkey") {
        return MatterInvoiceError::Conflict("invoice replacement");
    }
    error.into()
}

/// Verify that a retried draft uses the same terms and credit source.
pub async fn check_draft_composition(
    project: Uuid,
    invoice: Uuid,
    composition: &serde_json::Value,
) -> Result<(), MatterInvoiceError> {
    let pg = authority::authority().await?;
    let same: bool = sqlx::query_scalar(
        "SELECT coalesce(composition = $3, false) FROM matter_invoice WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(invoice)
    .bind(composition)
    .fetch_optional(pg.pool())
    .await
    .map_err(authority::AccountingAuthorityError::from)?
    .ok_or(MatterInvoiceError::NotFound)?;
    if !same {
        return Err(MatterInvoiceError::Conflict("request id"));
    }
    Ok(())
}

/// Freeze a Stripe invoice as `pending`. Replaying the same request id on
/// the Project returns the first row.
///
/// # Errors
/// [`MatterInvoiceError::Conflict`] when the request id names other terms.
pub async fn insert_pending(plan: &DraftPlan) -> Result<MatterInvoice, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "INSERT INTO matter_invoice (id,project_id,source,reference,status,amount_cents,currency,
         issued_on,due_on,memo,request_id,composition,destination,trust_state,stripe_account_id,
         destination_approval_id,billed_person_id,created_by)
         VALUES ($1,$2,'stripe',$3,'pending',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
         ON CONFLICT (project_id,request_id) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(plan.project_id)
    .bind(plan.reference.trim())
    .bind(plan.amount_cents)
    .bind(&plan.currency)
    .bind(plan.issued_on)
    .bind(plan.due_on)
    .bind(plan.memo.as_deref().map(str::trim))
    .bind(plan.request_id)
    .bind(&plan.composition)
    .bind(plan.destination)
    .bind(plan.trust_state.as_deref())
    .bind(&plan.stripe_account_id)
    .bind(plan.destination_approval_id)
    .bind(plan.billed_person_id)
    .bind(plan.created_by);
    authority::execute(&pg, query)
        .await
        .map_err(draft_insert_error)?;
    let existing = by_request(plan.project_id, plan.request_id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    replayed(existing, plan)
}

/// Freeze an Operating invoice with the lawyer's approval in one
/// transaction (ENG-1343): the approval names who, when, why, and the
/// reviewed `digest`; the invoice references it. A replayed request id
/// returns the first row and records no second approval.
///
/// # Errors
/// [`MatterInvoiceError::Conflict`] when the request id names other terms.
pub async fn insert_pending_operating(
    plan: &DraftPlan,
    firm: Uuid,
    reason: &str,
    digest: &str,
) -> Result<MatterInvoice, MatterInvoiceError> {
    if let Some(existing) = by_request(plan.project_id, plan.request_id).await? {
        return replayed(existing, plan);
    }
    let pg = authority::authority().await?;
    let mut tx = pg
        .pool()
        .begin()
        .await
        .map_err(authority::AccountingAuthorityError::from)?;
    let approval = crate::invoice_destinations::record_in_tx(
        &mut tx,
        firm,
        plan.project_id,
        plan.created_by,
        reason,
        digest,
    )
    .await
    .map_err(|_| MatterInvoiceError::Invalid("the Operating approval could not be recorded"))?;
    sqlx::query(
        "INSERT INTO matter_invoice (id,project_id,source,reference,status,amount_cents,currency,
         issued_on,due_on,memo,request_id,composition,destination,stripe_account_id,
         destination_approval_id,billed_person_id,created_by)
         VALUES ($1,$2,'stripe',$3,'pending',$4,$5,$6,$7,$8,$9,$10,'operating',$11,$12,$13,$14)",
    )
    .bind(Uuid::now_v7())
    .bind(plan.project_id)
    .bind(plan.reference.trim())
    .bind(plan.amount_cents)
    .bind(&plan.currency)
    .bind(plan.issued_on)
    .bind(plan.due_on)
    .bind(plan.memo.as_deref().map(str::trim))
    .bind(plan.request_id)
    .bind(&plan.composition)
    .bind(&plan.stripe_account_id)
    .bind(approval.id)
    .bind(plan.billed_person_id)
    .bind(plan.created_by)
    .execute(&mut *tx)
    .await
    .map_err(authority::AccountingAuthorityError::from)
    .map_err(draft_insert_error)?;
    tx.commit()
        .await
        .map_err(authority::AccountingAuthorityError::from)?;
    by_request(plan.project_id, plan.request_id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)
}

fn replayed(
    existing: MatterInvoice,
    plan: &DraftPlan,
) -> Result<MatterInvoice, MatterInvoiceError> {
    if existing.amount_cents != plan.amount_cents
        || existing.stripe_account_id.as_deref() != Some(plan.stripe_account_id.as_str())
    {
        return Err(MatterInvoiceError::Conflict("request id"));
    }
    Ok(existing)
}

/// The invoice one request id froze on `project`.
///
/// # Errors
/// [`MatterInvoiceError::Postgres`] if the lookup fails.
pub async fn by_request(
    project: Uuid,
    request: Uuid,
) -> Result<Option<MatterInvoice>, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        "SELECT ",
        invoice_row!("m"),
        " FROM matter_invoice m WHERE m.project_id = $1 AND m.request_id = $2"
    ))
    .bind(project)
    .bind(request);
    Ok(authority::maybe(&pg, query).await?)
}

/// The frozen composition and first attempt of a pending invoice.
///
/// # Errors
/// [`MatterInvoiceError::NotFound`] off the Project.
pub async fn composition(
    project: Uuid,
    id: Uuid,
) -> Result<(serde_json::Value, Option<DateTime<Utc>>), MatterInvoiceError> {
    let pg = authority::authority().await?;
    let row: Option<(Option<serde_json::Value>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "UPDATE matter_invoice SET first_attempted_at=coalesce(first_attempted_at, now())
         WHERE project_id=$1 AND id=$2 RETURNING composition, first_attempted_at",
    )
    .bind(project)
    .bind(id)
    .fetch_optional(pg.pool())
    .await
    .map_err(authority::AccountingAuthorityError::from)?;
    let (composition, attempted) = row.ok_or(MatterInvoiceError::NotFound)?;
    Ok((composition.unwrap_or(serde_json::Value::Null), attempted))
}

/// Bind the created Stripe draft to its pending row. Binding the same id
/// again changes nothing.
///
/// # Errors
/// [`MatterInvoiceError::Conflict`] when the row already names another
/// Stripe invoice.
pub async fn attach_stripe(
    project: Uuid,
    id: Uuid,
    stripe_invoice_id: &str,
) -> Result<MatterInvoice, MatterInvoiceError> {
    if !stripe_invoice_id.starts_with("in_") {
        return Err(MatterInvoiceError::Invalid(
            "a Stripe invoice id starts with in_",
        ));
    }
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "UPDATE matter_invoice SET external_id=$3,
         status=CASE WHEN status='pending' THEN 'draft' ELSE status END, updated_at=now()
         WHERE project_id=$1 AND id=$2 AND source='stripe' AND (external_id IS NULL OR external_id=$3)",
    )
    .bind(project)
    .bind(id)
    .bind(stripe_invoice_id);
    if authority::execute(&pg, query).await? != 1 {
        return Err(MatterInvoiceError::Conflict("Stripe invoice"));
    }
    find(project, id).await?.ok_or(MatterInvoiceError::NotFound)
}

/// What a lawyer changes on an unsent draft. An absent field keeps what the draft has.
#[derive(Clone, Debug, Default)]
pub struct DraftEdit {
    pub due_on: Option<NaiveDate>,
    /// The memo the client sees; `Some(None)` clears it.
    pub memo: Option<Option<String>>,
    /// The lines that replace the draft's lines, and their total.
    pub lines: Option<(serde_json::Value, i64)>,
}

/// An invoice's frozen composition, and whether its lines stay as composed: lines that carry approved time or
/// expenses, a credit, a replacement, or an Operating approval are reviewed evidence, so only a new draft changes
/// them.
///
/// # Errors
/// [`MatterInvoiceError::NotFound`] off the Project.
pub async fn composed(
    project: Uuid,
    id: Uuid,
) -> Result<(serde_json::Value, bool), MatterInvoiceError> {
    let pg = authority::authority().await?;
    sqlx::query_as(
        "SELECT coalesce(m.composition, '{}'::jsonb),
                m.destination = 'operating' IS TRUE
                OR coalesce(m.composition->'credit', 'null'::jsonb) <> 'null'::jsonb
                OR m.composition ? 'project_cost_links'
                OR EXISTS (SELECT FROM matter_invoice_replacement r WHERE r.replacement_invoice_id = m.id)
                OR EXISTS (SELECT FROM matter_billing_batch b WHERE b.id = m.request_id)
                OR EXISTS (SELECT FROM time_entry t WHERE t.matter_invoice_id = m.id)
                OR EXISTS (SELECT FROM project_costs c WHERE c.matter_invoice_id = m.id)
         FROM matter_invoice m WHERE m.project_id=$1 AND m.id=$2",
    )
    .bind(project)
    .bind(id)
    .fetch_optional(pg.pool())
    .await
    .map_err(authority::AccountingAuthorityError::from)?
    .ok_or(MatterInvoiceError::NotFound)
}

/// Apply a lawyer's edit to an unsent Stripe draft. The invoice keeps its id, status, and destination.
///
/// # Errors
/// [`MatterInvoiceError::Invalid`] when the invoice is no longer an unsent Stripe draft.
pub async fn update_draft(
    project: Uuid,
    id: Uuid,
    edit: &DraftEdit,
) -> Result<MatterInvoice, MatterInvoiceError> {
    let pg = authority::authority().await?;
    let (lines, amount) = edit.lines.clone().unzip();
    let query = sqlx::query(
        "UPDATE matter_invoice SET due_on=coalesce($3, due_on),
           memo=CASE WHEN $4 THEN $5 ELSE memo END,
           amount_cents=coalesce($7, amount_cents),
           composition=CASE WHEN $6::jsonb IS NULL THEN composition
             ELSE jsonb_set(coalesce(composition, '{}'::jsonb), '{line_items}', $6) END,
           updated_at=now()
         WHERE project_id=$1 AND id=$2 AND source='stripe' AND status='draft'",
    )
    .bind(project)
    .bind(id)
    .bind(edit.due_on)
    .bind(edit.memo.is_some())
    .bind(edit.memo.clone().flatten())
    .bind(lines)
    .bind(amount);
    if authority::execute(&pg, query).await? != 1 {
        return Err(MatterInvoiceError::Invalid(
            "only an unsent Stripe draft is edited",
        ));
    }
    find(project, id).await?.ok_or(MatterInvoiceError::NotFound)
}

/// One invoice as the Firm-wide invoice graphs consume it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FirmInvoice {
    pub project_id: Uuid,
    pub invoice_id: Uuid,
    pub status: Status,
    pub amount_cents: i64,
    pub amount_paid_cents: i64,
    pub issued_on: NaiveDate,
    pub currency: String,
    pub brand: String,
    pub lawyer_dris: Vec<String>,
}

/// Every issued (not draft, pending, or void) invoice on or after `since`
/// for every Project a Firm owns.
///
/// # Errors
/// [`MatterInvoiceError`] if a read fails.
pub async fn for_firm_since(
    db: &ApplicationStore,
    firm_id: Uuid,
    since: NaiveDate,
) -> Result<Vec<FirmInvoice>, MatterInvoiceError> {
    let brand_by_project: std::collections::HashMap<Uuid, String> = crate::projects::all(db)
        .await?
        .into_iter()
        .filter(|project| project.firm_id == Some(firm_id))
        .map(|project| (project.id, project.brand))
        .collect();
    if brand_by_project.is_empty() {
        return Ok(Vec::new());
    }
    let project_ids: Vec<Uuid> = brand_by_project.keys().copied().collect();
    let lawyer_dris =
        crate::projects::dri_names_by_project(db, crate::projects::DriSide::Lawyer).await?;
    Ok(for_projects(db, &project_ids)
        .await?
        .into_iter()
        .filter(|invoice| {
            matches!(
                invoice.status,
                Status::Sent | Status::Paid | Status::Uncollectible
            )
        })
        .filter_map(|invoice| {
            let issued_on = invoice.issued_on.filter(|issued| *issued >= since)?;
            Some(FirmInvoice {
                lawyer_dris: lawyer_dris
                    .get(&invoice.project_id)
                    .cloned()
                    .unwrap_or_default(),
                brand: brand_by_project.get(&invoice.project_id)?.clone(),
                project_id: invoice.project_id,
                invoice_id: invoice.id,
                status: invoice.status,
                amount_cents: invoice.reported_total_cents(),
                amount_paid_cents: invoice.reported_paid_cents(),
                issued_on,
                currency: invoice.currency,
            })
        })
        .collect())
}

/// One label's summed cents within a [`CurrencyInvoiceRollup`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InvoiceGroupTotal {
    pub label: String,
    pub invoiced_cents: i64,
    pub paid_cents: i64,
    pub due_cents: i64,
}

/// The trailing-window rollup for one currency, never summed across
/// currencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CurrencyInvoiceRollup {
    pub currency: String,
    pub total_invoiced_cents: i64,
    pub total_paid_cents: i64,
    pub by_brand: Vec<InvoiceGroupTotal>,
    pub by_lawyer_dri: Vec<InvoiceGroupTotal>,
}

/// The Firm show page's trailing-30-day invoice rollup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Default)]
pub struct FirmInvoiceRollup {
    pub currencies: Vec<CurrencyInvoiceRollup>,
}

const UNASSIGNED_DRI: &str = "Unassigned";

type GroupTotals = std::collections::BTreeMap<String, (i64, i64, i64)>;

fn accumulate(totals: &mut GroupTotals, label: &str, invoice: &FirmInvoice) {
    let entry = totals.entry(label.to_owned()).or_default();
    entry.0 = entry.0.saturating_add(invoice.amount_cents);
    entry.1 = entry.1.saturating_add(invoice.amount_paid_cents);
    entry.2 = entry.2.saturating_add(collectible_balance(
        invoice.status,
        invoice.amount_cents,
        invoice.amount_paid_cents,
    ));
}

fn totals_into_groups(totals: GroupTotals) -> Vec<InvoiceGroupTotal> {
    totals
        .into_iter()
        .map(
            |(label, (invoiced_cents, paid_cents, due_cents))| InvoiceGroupTotal {
                label,
                invoiced_cents,
                paid_cents,
                due_cents,
            },
        )
        .collect()
}

/// Every invoice issued in the last 30 days on one of the Firm's Projects,
/// grouped by brand and by lawyer DRI, per currency.
///
/// # Errors
/// [`MatterInvoiceError`] if a read fails.
pub async fn firm_thirty_day_rollup(
    db: &ApplicationStore,
    firm_id: Uuid,
    now: DateTime<Utc>,
) -> Result<FirmInvoiceRollup, MatterInvoiceError> {
    let since = (now - chrono::Duration::days(30)).date_naive();
    let invoices = for_firm_since(db, firm_id, since).await?;
    if invoices.is_empty() {
        return Ok(FirmInvoiceRollup::default());
    }
    let mut brand_name_by_key = std::collections::HashMap::new();
    for key in invoices
        .iter()
        .map(|invoice| invoice.brand.as_str())
        .collect::<std::collections::BTreeSet<_>>()
    {
        if let Some(brand) = crate::brands::find_by_key(db, key).await? {
            brand_name_by_key.insert(key.to_string(), brand.name);
        }
    }
    let mut by_currency: std::collections::BTreeMap<String, (GroupTotals, GroupTotals)> =
        std::collections::BTreeMap::new();
    for invoice in &invoices {
        let (by_brand, by_lawyer_dri) = by_currency.entry(invoice.currency.clone()).or_default();
        let brand_label = brand_name_by_key
            .get(&invoice.brand)
            .unwrap_or(&invoice.brand);
        accumulate(by_brand, brand_label, invoice);
        if invoice.lawyer_dris.is_empty() {
            accumulate(by_lawyer_dri, UNASSIGNED_DRI, invoice);
        }
        for name in &invoice.lawyer_dris {
            accumulate(by_lawyer_dri, name, invoice);
        }
    }
    Ok(FirmInvoiceRollup {
        currencies: by_currency
            .into_iter()
            .map(
                |(currency, (by_brand, by_lawyer_dri))| CurrencyInvoiceRollup {
                    total_invoiced_cents: by_brand.values().map(|(i, _, _)| *i).sum(),
                    total_paid_cents: by_brand.values().map(|(_, p, _)| *p).sum(),
                    currency,
                    by_brand: totals_into_groups(by_brand),
                    by_lawyer_dri: totals_into_groups(by_lawyer_dri),
                },
            )
            .collect(),
    })
}

#[cfg(test)]
#[path = "matter_invoices/tests.rs"]
mod tests;
