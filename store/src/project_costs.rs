//! Receipt-backed Project costs stored relationally in PostgreSQL.
//!
//! A cost records a third-party charge and its receipt. It never changes a
//! Matter Invoice; a later invoice is linked by its existing external IDentifier.
use chrono::{NaiveDate, Utc};
use model::documents::ExpenseCategory;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, Transaction};
use uuid::Uuid;

use crate::{application_store::ApplicationStore, postgres::PostgresDb};

#[derive(Debug, thiserror::Error)]
pub enum ProjectCostError {
    #[error("invalid Project cost: {0}")]
    Invalid(&'static str),
    #[error("receipt is already recorded for this Project")]
    ReceiptTaken,
    #[error("source transaction is already recorded for this Project")]
    SourceTaken,
    #[error("idempotency key has different content")]
    Conflict,
    #[error("Project cost was not found")]
    NotFound,
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("Project lookup failed")]
    Project(#[from] crate::projects::ProjectStoreError),
    #[error("Document lookup failed")]
    Asset(#[from] crate::assets::AssetError),
    #[error("invoice lookup failed")]
    Invoice(#[from] Box<crate::matter_invoices::MatterInvoiceError>),
    #[error("PostgreSQL is unavailable")]
    Postgres(#[from] crate::postgres::PostgresError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCost {
    pub id: Uuid,
    pub project_id: Uuid,
    pub occurred_on: NaiveDate,
    pub payee: String,
    pub description: String,
    pub amount_cents: i64,
    pub currency: String,
    pub amount_status: String,
    pub billing_status: String,
    pub receipt_document_id: Uuid,
    pub source_reference: Option<String>,
    /// The Matter Invoice the cost is billed on.
    pub matter_invoice_id: Option<Uuid>,
    pub inserted_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCostEvent {
    pub id: Uuid,
    pub actor_person_id: Uuid,
    pub event_kind: String,
    pub before_state: Option<serde_json::Value>,
    pub after_state: serde_json::Value,
    pub occurred_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProjectCost {
    pub occurred_on: NaiveDate,
    pub payee: String,
    pub description: String,
    pub amount_cents: i64,
    pub currency: String,
    pub amount_status: String,
    pub receipt_document_id: Uuid,
    pub idempotency_key: String,
    /// Provider identity for the charge, `mercury::<transaction-id>`. Every
    /// cost records where its money came from; "never record an expense
    /// without a Mercury source reference" becomes enforceable here.
    pub source_reference: String,
}

/// The canonical Mercury source reference for one provider transaction.
#[must_use]
pub fn mercury_source_reference(transaction_id: Uuid) -> String {
    format!("mercury::{transaction_id}")
}

/// The canonical source reference for one Project's Matter Workspace model
/// usage in one billing month. The Firm pays the provider on its own bill, so
/// the month's usage on the Project, not a bank transaction, is the source.
#[must_use]
pub fn vertex_usage_source_reference(project_id: Uuid, period: &str) -> String {
    format!("vertex-usage::{project_id}::{period}")
}

/// The source reference for an expense a lawyer enters by hand. The receipt
/// they attach is the source, named by the entry's own key, so a resubmitted
/// form finds the cost it already posted instead of charging twice.
#[must_use]
pub fn hand_entry_source_reference(key: Uuid) -> String {
    format!("receipt::{key}")
}

/// Accepts only the canonical forms: `mercury::` or `receipt::` plus a
/// lowercase hyphenated UUID, or `vertex-usage::` plus a lowercase hyphenated Project UUID and a
/// `YYYY-MM` billing month.
#[must_use]
pub fn validate_source_reference(value: &str) -> bool {
    let canonical_uuid = |id: &str| {
        id.parse::<Uuid>()
            .is_ok_and(|parsed| parsed.to_string() == id)
    };
    if let Some(id) = value
        .strip_prefix("mercury::")
        .or_else(|| value.strip_prefix("receipt::"))
    {
        // `Uuid`'s canonical form is lowercase hyphenated, so the round trip
        // rejects uppercase or brace/urn spellings.
        return canonical_uuid(id);
    }
    let Some((project, period)) = value
        .strip_prefix("vertex-usage::")
        .and_then(|rest| rest.split_once("::"))
    else {
        return false;
    };
    canonical_uuid(project) && crate::sandbox_usage::is_billing_period(period)
}

fn from_row(row: &sqlx::postgres::PgRow) -> Result<ProjectCost, sqlx::Error> {
    Ok(ProjectCost {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        occurred_on: row.try_get("occurred_on")?,
        payee: row.try_get("payee")?,
        description: row.try_get("description")?,
        amount_cents: row.try_get("amount_cents")?,
        currency: row.try_get("currency")?,
        amount_status: row.try_get("amount_status")?,
        billing_status: row.try_get("billing_status")?,
        receipt_document_id: row.try_get("receipt_document_id")?,
        source_reference: row.try_get("source_reference")?,
        matter_invoice_id: row.try_get("matter_invoice_id")?,
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn set_audit_context(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    actor_id: Uuid,
    kind: &str,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('navigator.project_cost_actor',$1,true), set_config('navigator.project_cost_event_kind',$2,true), set_config('navigator.project_cost_event_detail',$3,true)")
        .bind(actor_id.to_string())
        .bind(kind)
        .bind(detail.unwrap_or(""))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn validate(input: &NewProjectCost) -> Result<(), ProjectCostError> {
    validate_fields(input)?;
    if !validate_source_reference(&input.source_reference) {
        return Err(ProjectCostError::Invalid("source reference"));
    }
    Ok(())
}

fn validate_fields(input: &NewProjectCost) -> Result<(), ProjectCostError> {
    if input.payee.trim().is_empty() || input.payee.trim().len() > 300 {
        return Err(ProjectCostError::Invalid("payee"));
    }
    if input.description.trim().is_empty() || input.description.trim().len() > 2000 {
        return Err(ProjectCostError::Invalid("description"));
    }
    if input.amount_cents <= 0 {
        return Err(ProjectCostError::Invalid("amount"));
    }
    if input.currency.len() != 3 || !input.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ProjectCostError::Invalid("currency"));
    }
    if !matches!(input.amount_status.as_str(), "estimated" | "confirmed") {
        return Err(ProjectCostError::Invalid("amount status"));
    }
    if input.idempotency_key.trim().is_empty() || input.idempotency_key.len() > 200 {
        return Err(ProjectCostError::Invalid("idempotency key"));
    }
    Ok(())
}

/// Whether a Project code appears as a standalone token in a provider text
/// field. Tokens are delimited by anything that is not alphanumeric or a
/// hyphen — hyphens belong to codes like `nv-estates` — so `nv-estates` does
/// not match the code `nv-estate`, and `nv_estates` does not match at all.
#[must_use]
pub fn project_code_token_match(code: &str, text: &str) -> bool {
    let code = code.trim().to_ascii_lowercase();
    !code.is_empty()
        && text
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .any(|token| token.to_ascii_lowercase() == code)
}

/// Exact cents from a two-decimal provider amount string. Excess precision or
/// malformed syntax refuses instead of rounding.
pub fn cents_from_exact_decimal(raw: &str) -> Result<i64, ProjectCostError> {
    let scaled = crate::firm_journal::parse_decimal(raw, 2)
        .map_err(|_| ProjectCostError::Invalid("amount"))?;
    scaled
        .parse::<i64>()
        .map_err(|_| ProjectCostError::Invalid("amount"))
}

/// The fields one listed Mercury transaction contributes to a cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MercuryCostDraft {
    pub transaction_id: Uuid,
    pub occurred_on: NaiveDate,
    pub payee: String,
    pub description: String,
    pub amount_cents: i64,
}

/// Drafts a confirmed, receipt-backed cost from one listed Mercury transaction.
/// The receipt is the filed attachment Document, or the filed source evidence
/// itself when the transaction carries no attachment.
pub fn draft_mercury_cost(
    draft: &MercuryCostDraft,
    receipt_document_id: Uuid,
) -> Result<NewProjectCost, ProjectCostError> {
    if draft.amount_cents <= 0 {
        return Err(ProjectCostError::Invalid("amount"));
    }
    if draft.payee.trim().is_empty() {
        return Err(ProjectCostError::Invalid("payee"));
    }
    if draft.description.trim().is_empty() {
        return Err(ProjectCostError::Invalid("description"));
    }
    Ok(NewProjectCost {
        occurred_on: draft.occurred_on,
        payee: draft.payee.trim().to_string(),
        description: draft.description.trim().to_string(),
        amount_cents: draft.amount_cents,
        // Mercury accounts hold USD only.
        currency: "USD".into(),
        amount_status: "confirmed".into(),
        receipt_document_id,
        idempotency_key: format!("mercury-import::{}", draft.transaction_id),
        source_reference: mercury_source_reference(draft.transaction_id),
    })
}

/// Add one Project cost. A repeated identical request returns its original id.
pub async fn create(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectCost,
) -> Result<ProjectCost, ProjectCostError> {
    validate(input)?;
    crate::projects::find_by_id(application_store, project_id)
        .await?
        .ok_or(ProjectCostError::Invalid("Project not found"))?;
    live_document(application_store, project_id, input.receipt_document_id).await?;
    create_postgres(pg, project_id, actor_id, input, false)
        .await
        .map(|(cost, _)| cost)
}

async fn live_document(
    application_store: &ApplicationStore,
    project_id: Uuid,
    document_id: Uuid,
) -> Result<crate::assets::Asset, ProjectCostError> {
    let asset = crate::assets::find_by_id(application_store, document_id)
        .await?
        .ok_or(ProjectCostError::Invalid("receipt Document not found"))?;
    if asset.project_id != Some(project_id)
        || asset.kind.is_none()
        || asset.deleted_at.is_some()
        || asset.purged_at.is_some()
    {
        return Err(ProjectCostError::Invalid(
            "receipt must be a live Document on this Project",
        ));
    }
    Ok(asset)
}

/// Record the expense details a lawyer read off a receipt (amount, currency, payee, category) on the live Receipt
/// Document, replacing any it carried. A receipt uploaded, moved or reclassified into Costs carries none, so this is
/// what lets "Record expense" post it in one step (Waleed, 2026-12-05). A transaction the receipt already declared
/// stays declared unless the caller names another.
///
/// # Errors
/// [`ProjectCostError::Invalid`] for a document that is not a live receipt on this Project, or details that fail
/// validation.
pub async fn record_receipt_details(
    application_store: &ApplicationStore,
    project_id: Uuid,
    receipt_document_id: Uuid,
    mut details: model::documents::ReceiptMetadata,
) -> Result<model::documents::ReceiptMetadata, ProjectCostError> {
    let asset = live_document(application_store, project_id, receipt_document_id).await?;
    if asset.kind.as_deref() != Some("receipt") {
        return Err(ProjectCostError::Invalid("Document kind must be receipt"));
    }
    let prior =
        model::documents::ReceiptMetadata::from_asset_metadata("receipt", asset.metadata.as_ref())
            .ok()
            .flatten();
    if details.transaction_id.is_none() && details.journal_entry_id.is_none() {
        if let Some(prior) = prior.as_ref() {
            details.transaction_id.clone_from(&prior.transaction_id);
            details.journal_entry_id = prior.journal_entry_id;
        }
    }
    details.payee = details.payee.trim().to_owned();
    details.currency = details.currency.trim().to_ascii_uppercase();
    details.validate("receipt").map_err(|error| match error {
        model::documents::ReceiptMetadataError::Amount => {
            ProjectCostError::Invalid("enter a positive amount and a three-letter currency")
        }
        model::documents::ReceiptMetadataError::Payee => {
            ProjectCostError::Invalid("enter who was paid")
        }
        model::documents::ReceiptMetadataError::Description => {
            ProjectCostError::Invalid("describe the charge in at most 2000 characters")
        }
        _ => ProjectCostError::Invalid("invalid receipt details"),
    })?;
    if prior.as_ref() != Some(&details) {
        crate::assets::set_receipt_metadata(
            application_store,
            project_id,
            receipt_document_id,
            &details,
        )
        .await?;
    }
    Ok(details)
}

/// The expense evidence on a live, same-Project Receipt Document.
pub async fn receipt_metadata(
    application_store: &ApplicationStore,
    project_id: Uuid,
    receipt_document_id: Uuid,
) -> Result<model::documents::ReceiptMetadata, ProjectCostError> {
    let asset = live_document(application_store, project_id, receipt_document_id).await?;
    if asset.kind.as_deref() != Some("receipt") {
        return Err(ProjectCostError::Invalid("Document kind must be receipt"));
    }
    model::documents::ReceiptMetadata::from_asset_metadata("receipt", asset.metadata.as_ref())
        .map_err(|_| ProjectCostError::Invalid("invalid receipt metadata"))?
        .ok_or(ProjectCostError::Invalid("receipt metadata is required"))
}

/// Resolve the receipt's declared Cost Source Reference. A bare Mercury UUID
/// has the same identity as its canonical form.
pub fn receipt_source_reference(
    receipt: &model::documents::ReceiptMetadata,
) -> Result<Option<String>, ProjectCostError> {
    if receipt.journal_entry_id.is_some() {
        return Err(ProjectCostError::Invalid(
            "a Project Cost requires a transaction source",
        ));
    }
    match receipt.transaction_id.as_deref() {
        None => Ok(None),
        Some(reference) if validate_source_reference(reference) => Ok(Some(reference.to_owned())),
        Some(reference) => reference
            .parse::<Uuid>()
            .map(mercury_source_reference)
            .map(Some)
            .map_err(|_| {
                ProjectCostError::Invalid(
                "receipt transaction_id must be a canonical Cost Source Reference or Mercury UUID",
            )
            }),
    }
}

/// Post or reconcile a cost from a filed Receipt Document. Returns whether a
/// new row was created. A source-free receipt creates an estimated cost.
pub async fn create_from_receipt(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
) -> Result<(ProjectCost, bool), ProjectCostError> {
    let receipt = receipt_metadata(application_store, project_id, receipt_document_id).await?;
    let source = receipt_source_reference(&receipt)?;
    post_receipt_cost(
        pg,
        project_id,
        actor_id,
        receipt_document_id,
        occurred_on,
        receipt,
        source.as_deref(),
    )
    .await
}

/// Finalize the reviewed receipt against the chosen source under the same
/// project and source locks used by bulk posting.
pub async fn post_receipt_cost(
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    receipt: model::documents::ReceiptMetadata,
    source: Option<&str>,
) -> Result<(ProjectCost, bool), ProjectCostError> {
    let input = NewProjectCost {
        receipt_document_id,
        occurred_on,
        payee: receipt.payee,
        description: receipt.category.label().into(),
        amount_cents: receipt.amount_cents,
        currency: receipt.currency,
        amount_status: if source.is_some() {
            "confirmed"
        } else {
            "estimated"
        }
        .into(),
        idempotency_key: format!("receipt::{receipt_document_id}"),
        source_reference: source.unwrap_or_default().to_owned(),
    };
    validate_fields(&input)?;
    let mut tx = pg.0.begin().await?;
    lock_project(&mut tx, project_id).await?;
    if let Some(source) = source {
        if !validate_source_reference(source) {
            return Err(ProjectCostError::Invalid("source reference"));
        }
        lock_source(&mut tx, source).await?;
        let already_claimed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM project_costs WHERE source_reference=$1 AND project_id<>$2 AND billing_status<>'deleted')",
        )
        .bind(source)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
        if already_claimed {
            return Err(ProjectCostError::SourceTaken);
        }
        if let Some(result) =
            reconcile_receipt(&mut tx, project_id, actor_id, &input, source).await?
        {
            tx.commit().await?;
            return Ok(result);
        }
    }
    let result = insert_cost(&mut tx, project_id, actor_id, &input, source, true).await?;
    tx.commit().await?;
    Ok(result)
}

async fn reconcile_receipt(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectCost,
    source: &str,
) -> Result<Option<(ProjectCost, bool)>, ProjectCostError> {
    let prior = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM project_costs WHERE project_id=$1 AND receipt_document_id=$2 AND billing_status<>'deleted' FOR UPDATE",
    )
    .bind(project_id)
    .bind(input.receipt_document_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(id) = prior else { return Ok(None) };
    let prior = fetch_on(&mut **tx, id).await?;
    if prior.source_reference.as_deref() == Some(source) {
        return Ok(Some((prior, false)));
    }
    if prior.source_reference.is_some()
        || prior.amount_status != "estimated"
        || prior.billing_status != "unbilled"
        || prior.amount_cents != input.amount_cents
        || prior.currency != input.currency
        || prior.occurred_on != input.occurred_on
        || prior.payee != input.payee.trim()
        || prior.description != input.description.trim()
    {
        return Err(ProjectCostError::Conflict);
    }
    if source_settled_elsewhere(tx, project_id, source).await?
        || find_source(&mut **tx, project_id, source).await?.is_some()
    {
        return Err(ProjectCostError::SourceTaken);
    }
    set_audit_context(
        tx,
        actor_id,
        "amount_confirmed",
        Some("Receipt matched to a transaction"),
    )
    .await?;
    sqlx::query("UPDATE project_costs SET source_reference=$2, amount_status='confirmed', updated_at=now() WHERE id=$1")
        .bind(id).bind(source).execute(&mut **tx).await?;
    Ok(Some((fetch_on(&mut **tx, id).await?, false)))
}

/// An expense a lawyer enters by hand, with the receipt they attach.
#[derive(Debug, Clone)]
pub struct HandExpense<'a> {
    /// The entry's own key, minted when the form is drawn. It names the
    /// receipt and the cost, so a resubmitted form posts nothing new.
    pub key: Uuid,
    pub occurred_on: NaiveDate,
    pub payee: &'a str,
    pub category: ExpenseCategory,
    pub description: &'a str,
    pub amount_cents: i64,
    pub filename: &'a str,
    pub content_type: &'a str,
    pub bytes: &'a [u8],
}

#[derive(Debug, thiserror::Error)]
pub enum HandExpenseError {
    #[error(transparent)]
    Receipt(#[from] crate::assets::RevisionError),
    #[error(transparent)]
    Cost(#[from] ProjectCostError),
}

/// File the receipt on the Project, then post the confirmed, unbilled cost
/// it supports. The receipt is the cost's source: one receipt, one charge.
pub async fn create_hand_entered(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    expense: &HandExpense<'_>,
) -> Result<ProjectCost, HandExpenseError> {
    use crate::assets::Filed;
    use crate::documents::{DocumentIdentity, IngestArgs};

    let source_reference = hand_entry_source_reference(expense.key);
    let mut input = NewProjectCost {
        occurred_on: expense.occurred_on,
        payee: expense.payee.trim().into(),
        description: expense.description.trim().into(),
        amount_cents: expense.amount_cents,
        currency: "USD".into(),
        amount_status: "confirmed".into(),
        receipt_document_id: Uuid::nil(),
        idempotency_key: source_reference.clone(),
        source_reference: source_reference.clone(),
    };
    // Check the entry before filing anything, so a bad form leaves no
    // orphaned receipt behind.
    validate(&input)?;
    if expense.bytes.is_empty() || expense.filename.trim().is_empty() {
        return Err(ProjectCostError::Invalid("receipt").into());
    }
    let slug = format!("receipt-{}", expense.key);
    let identity = DocumentIdentity {
        slug: Some(&slug),
        metadata: Some(serde_json::json!({
            "receipt": model::documents::ReceiptMetadata {
                amount_cents: input.amount_cents,
                currency: input.currency.clone(),
                payee: input.payee.clone(),
                category: expense.category,
                description: Some(input.description.clone()),
                journal_entry_id: None,
                transaction_id: Some(source_reference),
            }
        })),
        ..DocumentIdentity::default()
    };
    let args = IngestArgs {
        project_id,
        source: crate::documents::source::UPLOAD,
        filename: expense.filename,
        kind: "receipt",
        content_type: expense.content_type,
        description: Some(&input.description),
        visibility: crate::documents::visibility::INTERNAL,
        secondary_storage_key: None,
    };
    input.receipt_document_id = match crate::assets::file_revision(
        application_store,
        storage,
        &args,
        &identity,
        expense.bytes,
    )
    .await?
    {
        Filed::Revision(document) => document.asset_id,
        Filed::Unchanged { asset_id } => asset_id,
    };
    Ok(create(application_store, pg, project_id, actor_id, &input).await?)
}

/// File a document as a receipt: one already filed as a receipt stays as it is, and one in Costs becomes a receipt.
async fn file_as_receipt(
    application_store: &ApplicationStore,
    project_id: Uuid,
    document_id: Uuid,
) -> Result<(), ProjectCostError> {
    let asset = live_document(application_store, project_id, document_id).await?;
    if asset.kind.as_deref() == Some("receipt") {
        return Ok(());
    }
    if !slug_in_costs(asset.slug.as_deref()) {
        return Err(ProjectCostError::Invalid(
            "only a receipt, or a document in Costs, can record an expense",
        ));
    }
    let accepted = asset
        .kind
        .as_deref()
        .and_then(rules::kind::Kind::parse)
        .is_some_and(|kind| kind.valid_for(rules::kind::Lane::Asset));
    let filed = if accepted {
        crate::assets::reclassify_accepted_kind(
            application_store,
            project_id,
            asset.id,
            "receipt",
            false,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
    } else {
        crate::assets::reclassify_kind(application_store, project_id, asset.id, "receipt", false)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    if let Err(error) = filed {
        tracing::warn!(%error, document = %asset.id, "could not file the Costs document as a receipt");
        return Err(ProjectCostError::Invalid(
            "the document could not be filed as a receipt",
        ));
    }
    Ok(())
}

/// What was read off a receipt still waiting for its expense (Waleed, 2026-12-07: everything in the portal reads at
/// a glance): amount, payee, category and a line on what it was for. Saved on the receipt, they show on its row and
/// fill "Record expense". A document in Costs becomes a receipt. A receipt that already supports an expense keeps
/// the details it was recorded with.
///
/// # Errors
/// [`ProjectCostError::Invalid`] for a document that is not a live receipt on this matter (or in its Costs folder),
/// or details that fail validation; [`ProjectCostError::ReceiptTaken`] when an expense already names the receipt.
pub async fn describe_receipt(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
    receipt_document_id: Uuid,
    details: model::documents::ReceiptMetadata,
) -> Result<model::documents::ReceiptMetadata, ProjectCostError> {
    let recorded: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM project_costs WHERE project_id=$1 AND receipt_document_id=$2 AND billing_status<>'deleted' LIMIT 1",
    )
    .bind(project_id)
    .bind(receipt_document_id)
    .fetch_optional(&pg.0)
    .await?;
    if recorded.is_some() {
        return Err(ProjectCostError::ReceiptTaken);
    }
    file_as_receipt(application_store, project_id, receipt_document_id).await?;
    record_receipt_details(application_store, project_id, receipt_document_id, details).await
}

/// An expense a lawyer records from a receipt already filed on the matter, in Costs or already filed as a receipt:
/// what they read off it.
#[derive(Debug, Clone)]
pub struct FiledReceiptExpense<'a> {
    pub receipt_document_id: Uuid,
    pub occurred_on: NaiveDate,
    pub payee: &'a str,
    pub category: ExpenseCategory,
    pub description: &'a str,
    pub amount_cents: i64,
}

/// The details saved on a receipt document, to show on its row and prefill "Record expense": amount in dollars
/// (`1875.00`), payee, the stored category (`deposition_and_court_reporter`), and what it was for (empty when none
/// was read).
#[must_use]
pub fn saved_receipt_details(
    metadata: Option<&serde_json::Value>,
) -> Option<(String, String, String, String)> {
    let saved = model::documents::ReceiptMetadata::from_asset_metadata("receipt", metadata)
        .ok()
        .flatten()?;
    let category = serde_json::to_value(saved.category)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    Some((
        format!(
            "{}.{:02}",
            saved.amount_cents / 100,
            saved.amount_cents % 100
        ),
        saved.payee,
        category,
        saved.description.unwrap_or_default(),
    ))
}

/// Whether a document's slug files it in the matter's Costs folder, where every document is a receipt.
#[must_use]
pub fn slug_in_costs(slug: Option<&str>) -> bool {
    slug.is_some_and(|slug| slug.starts_with("Costs/"))
}

/// Record the expense a filed receipt supports (Waleed, 2026-12-05): "Record expense" on a receipt in Costs. A
/// document in Costs that is not yet filed as a receipt becomes one; the details the lawyer read are stored on it;
/// and the confirmed, unbilled cost is posted, named by the receipt so one receipt is one charge. Recording the same
/// receipt again with the same details returns the cost it already posted.
///
/// # Errors
/// [`ProjectCostError::Invalid`] for a document that is not a live receipt on this matter (or in its Costs folder),
/// or details that fail validation; [`ProjectCostError::ReceiptTaken`] when the receipt already supports a different
/// cost.
pub async fn record_from_filed_receipt(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    expense: &FiledReceiptExpense<'_>,
) -> Result<ProjectCost, ProjectCostError> {
    let source_reference = hand_entry_source_reference(expense.receipt_document_id);
    let input = NewProjectCost {
        occurred_on: expense.occurred_on,
        payee: expense.payee.trim().into(),
        description: expense.description.trim().into(),
        amount_cents: expense.amount_cents,
        currency: "USD".into(),
        amount_status: "confirmed".into(),
        receipt_document_id: expense.receipt_document_id,
        idempotency_key: source_reference.clone(),
        source_reference: source_reference.clone(),
    };
    validate(&input)?;
    // A receipt that already supports another cost keeps its saved details untouched.
    let supported: Option<Option<String>> = sqlx::query_scalar(
        "SELECT source_reference FROM project_costs WHERE project_id=$1 AND receipt_document_id=$2 AND billing_status<>'deleted' LIMIT 1",
    )
    .bind(project_id)
    .bind(expense.receipt_document_id)
    .fetch_optional(&pg.0)
    .await?;
    if supported.is_some_and(|source| source.as_deref() != Some(source_reference.as_str())) {
        return Err(ProjectCostError::ReceiptTaken);
    }
    file_as_receipt(application_store, project_id, expense.receipt_document_id).await?;
    record_receipt_details(
        application_store,
        project_id,
        expense.receipt_document_id,
        model::documents::ReceiptMetadata {
            amount_cents: input.amount_cents,
            currency: input.currency.clone(),
            payee: input.payee.clone(),
            category: expense.category,
            description: Some(input.description.clone()),
            journal_entry_id: None,
            transaction_id: Some(source_reference),
        },
    )
    .await?;
    let (cost, _) = create_postgres(pg, project_id, actor_id, &input, true).await?;
    if cost.receipt_document_id != expense.receipt_document_id
        || cost.amount_cents != input.amount_cents
        || cost.payee != input.payee
        || cost.occurred_on != input.occurred_on
    {
        return Err(ProjectCostError::ReceiptTaken);
    }
    Ok(cost)
}

async fn create_postgres(
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectCost,
    skip_existing_source: bool,
) -> Result<(ProjectCost, bool), ProjectCostError> {
    let mut tx = pg.0.begin().await?;
    lock_project(&mut tx, project_id).await?;
    lock_source(&mut tx, &input.source_reference).await?;
    let result = create_on(&mut tx, project_id, actor_id, input, skip_existing_source).await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn lock_project(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
) -> Result<(), ProjectCostError> {
    sqlx::query("SELECT id FROM project WHERE id=$1 FOR UPDATE")
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ProjectCostError::Invalid(
            "Project is not mirrored to PostgreSQL",
        ))?;
    Ok(())
}

/// Serialize claims on one provider charge across Projects. Callers lock their
/// own Project first and treat this guard as a transaction-local reservation.
pub(crate) async fn lock_source(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    source: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 2148053987))")
        .bind(source)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Insert under the caller's Project and source locks, allowing envelope
/// settlement and Project Cost creation to share one transaction.
pub(crate) async fn create_on(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectCost,
    skip_existing_source: bool,
) -> Result<(ProjectCost, bool), ProjectCostError> {
    validate(input)?;
    insert_cost(
        tx,
        project_id,
        actor_id,
        input,
        Some(&input.source_reference),
        skip_existing_source,
    )
    .await
}

async fn source_settled_elsewhere(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    source: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM efiling_transactions WHERE fee_source_reference=$1 AND project_id<>$2)",
    )
    .bind(source)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await
}

async fn insert_cost(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectCost,
    source: Option<&str>,
    skip_existing_source: bool,
) -> Result<(ProjectCost, bool), ProjectCostError> {
    let mut source_taken = false;
    if let Some(source) = source {
        if source_settled_elsewhere(tx, project_id, source).await? {
            return Err(ProjectCostError::SourceTaken);
        }
        // The Project lock serializes claims on one source in this Project.
        if let Some(cost) = find_source(&mut **tx, project_id, source).await? {
            if skip_existing_source {
                return Ok((cost, false));
            }
            source_taken = true;
        }
    }
    let id = Uuid::new_v4();
    let now = Utc::now();
    let desired = serde_json::json!({
        "project_id": project_id, "occurred_on": input.occurred_on,
        "payee": input.payee.trim(), "description": input.description.trim(),
        "amount_cents": input.amount_cents, "currency": input.currency,
        "amount_status": input.amount_status, "billing_status": "unbilled",
        "receipt_document_id": input.receipt_document_id,
        "source_reference": source, "matter_invoice_id": null
    });
    let existing = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE project_id=$1 AND idempotency_key=$2 AND billing_status<>'deleted' FOR UPDATE")
        .bind(project_id).bind(input.idempotency_key.trim()).fetch_optional(&mut **tx).await?.as_ref().map(from_row).transpose()?;
    if let Some(cost) = existing {
        if source.is_none() && cost.source_reference.is_some() {
            return Ok((cost, false));
        }
        let payload: Option<(sqlx::types::Json<serde_json::Value>,)> = sqlx::query_as("SELECT after_state->'request' FROM project_cost_events WHERE project_cost_id=$1 AND event_kind='created' ORDER BY occurred_at,id LIMIT 1")
            .bind(cost.id).fetch_optional(&mut **tx).await?;
        return if payload.is_some_and(|(stored,)| stored.0 == desired) {
            Ok((cost, false))
        } else {
            Err(ProjectCostError::Conflict)
        };
    }
    if source_taken {
        return Err(ProjectCostError::SourceTaken);
    }
    set_audit_context(tx, actor_id, "created", None).await?;
    let result = sqlx::query("INSERT INTO project_costs(id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,idempotency_key,idempotency_payload,inserted_at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,'unbilled',$9,$10,$11,$12,$13,$13)")
        .bind(id).bind(project_id).bind(input.occurred_on).bind(input.payee.trim()).bind(input.description.trim()).bind(input.amount_cents).bind(&input.currency).bind(&input.amount_status).bind(input.receipt_document_id).bind(source).bind(input.idempotency_key.trim()).bind(sqlx::types::Json(desired.clone())).bind(now).execute(&mut **tx).await;
    if let Err(error) = result {
        if error.as_database_error().is_some_and(|e| {
            e.constraint() == Some("project_costs_project_id_receipt_document_id_key")
        }) {
            return Err(ProjectCostError::ReceiptTaken);
        }
        return Err(ProjectCostError::Database(error));
    }
    let cost = fetch_on(&mut **tx, id).await?;
    Ok((cost, true))
}

/// Confirm a pending amount. The prior amount and state remain in the event log.
pub async fn confirm_amount(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    amount_cents: i64,
) -> Result<ProjectCost, ProjectCostError> {
    if amount_cents <= 0 {
        return Err(ProjectCostError::Invalid("amount"));
    }
    let now = Utc::now();
    let mut tx = pg.0.begin().await?;
    let before = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.as_ref().map(from_row).transpose()?.ok_or(ProjectCostError::NotFound)?;
    if before.amount_status != "estimated" {
        return Err(ProjectCostError::Invalid(
            "only an estimated cost can be confirmed",
        ));
    }
    if before.source_reference.is_none() {
        return Err(ProjectCostError::Invalid(
            "match the receipt to its transaction before confirming",
        ));
    }
    // A reserved cost's amount is frozen in its billing batch's line items;
    // repricing it mid-batch would desynchronize the request from the rows.
    if before.billing_status != "unbilled" {
        return Err(ProjectCostError::Invalid(
            "cost is drawn into a billing batch",
        ));
    }
    set_audit_context(&mut tx, actor_id, "amount_confirmed", None).await?;
    sqlx::query("UPDATE project_costs SET amount_cents=$2,amount_status='confirmed',updated_at=$3 WHERE id=$1")
        .bind(id).bind(amount_cents).bind(now).execute(&mut *tx).await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// A lawyer's selection of the issued line that already billed a cost.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceCostLink {
    /// One-based line number, as reported by the cost audit.
    pub line: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvoiceCostLine {
    pub invoice_id: Uuid,
    pub line: usize,
    pub description: String,
    pub amount_cents: i64,
    pub currency: String,
    project_cost_id: Option<Uuid>,
    cost_source_reference: Option<String>,
    linked_cost_id: Option<Uuid>,
}

impl InvoiceCostLine {
    fn matches(&self, cost: &ProjectCost) -> bool {
        self.currency == cost.currency
            && self.amount_cents == cost.amount_cents
            && self.linked_cost_id.is_none_or(|id| id == cost.id)
            && match (self.project_cost_id, self.cost_source_reference.as_deref()) {
                (Some(id), _) => id == cost.id,
                (None, Some(source)) => cost.source_reference.as_deref() == Some(source),
                (None, None) => {
                    let description = self.description.trim();
                    description.eq_ignore_ascii_case(cost.description.trim())
                        || description.eq_ignore_ascii_case(&format!(
                            "{} — {}",
                            cost.description.trim(),
                            cost.payee.trim()
                        ))
                }
            }
    }

    fn identifies(&self, cost: &ProjectCost) -> bool {
        (self.project_cost_id.is_some() || self.cost_source_reference.is_some())
            && self.matches(cost)
    }
}

fn read_invoice_cost_lines(
    invoice_id: Uuid,
    currency: &str,
    composition: &Value,
) -> Vec<InvoiceCostLine> {
    composition["line_items"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, line)| {
            let line_number = index + 1;
            let amount_cents = line["unit_amount_cents"]
                .as_i64()?
                .checked_mul(line["quantity"].as_i64()?)?;
            if amount_cents <= 0 {
                return None;
            }
            let read_id = |value: &Value| value.as_str().and_then(|id| Uuid::parse_str(id).ok());
            Some(InvoiceCostLine {
                invoice_id,
                line: line_number,
                description: line["description"].as_str()?.to_owned(),
                amount_cents,
                currency: currency.to_owned(),
                project_cost_id: read_id(&line["project_cost_id"]),
                cost_source_reference: line["cost_source_reference"].as_str().map(str::to_owned),
                linked_cost_id: read_id(
                    &composition["project_cost_links"][line_number.to_string()],
                ),
            })
        })
        .collect()
}

async fn issued_cost_lines(
    conn: &mut sqlx::PgConnection,
    project_id: Uuid,
) -> Result<Vec<InvoiceCostLine>, sqlx::Error> {
    let rows: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT id, currency, composition FROM matter_invoice
         WHERE project_id=$1 AND status IN ('sent','paid') AND composition IS NOT NULL
         AND (composition->'advance') IS DISTINCT FROM 'true'::jsonb ORDER BY issued_on, id",
    )
    .bind(project_id)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .flat_map(|(id, currency, composition)| {
            read_invoice_cost_lines(id, &currency, &composition)
        })
        .collect())
}

#[derive(Debug, Serialize)]
pub struct CostInvoiceAudit {
    pub unbilled_matches: Vec<UnbilledInvoiceMatch>,
    pub unmatched_expense_lines: Vec<InvoiceCostLine>,
}

#[derive(Debug, Serialize)]
pub struct UnbilledInvoiceMatch {
    pub cost_id: Uuid,
    pub invoice_lines: Vec<InvoiceCostLine>,
}

/// Inspect issued expenses alongside this Project's posted charges.
pub async fn audit_invoice_costs(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<CostInvoiceAudit, ProjectCostError> {
    let costs = list_for_project(pg, project_id).await?;
    let mut conn = pg.pool().acquire().await?;
    let lines = issued_cost_lines(&mut conn, project_id).await?;
    let unbilled_matches = costs
        .iter()
        .filter(|cost| cost.billing_status == "unbilled")
        .filter_map(|cost| {
            let invoice_lines: Vec<_> = lines
                .iter()
                .filter(|line| line.matches(cost))
                .cloned()
                .collect();
            (!invoice_lines.is_empty()).then_some(UnbilledInvoiceMatch {
                cost_id: cost.id,
                invoice_lines,
            })
        })
        .collect();
    let unmatched_expense_lines = lines
        .into_iter()
        .filter(|line| line.project_cost_id.is_some() || line.cost_source_reference.is_some())
        .filter(|line| {
            !costs
                .iter()
                .any(|cost| cost.matter_invoice_id == Some(line.invoice_id) && line.matches(cost))
        })
        .collect();
    Ok(CostInvoiceAudit {
        unbilled_matches,
        unmatched_expense_lines,
    })
}

/// Link a cost to a Matter Invoice on the same Project.
pub async fn link_invoice(
    _application_store: &ApplicationStore,
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    invoice_id: Uuid,
    allow_reserved: bool,
) -> Result<ProjectCost, ProjectCostError> {
    link_invoice_line(pg, id, actor_id, invoice_id, allow_reserved, None).await
}

/// Link a reviewed issued line before marking its charge invoiced.
pub async fn link_invoice_line(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    invoice_id: Uuid,
    allow_reserved: bool,
    selection: Option<InvoiceCostLink>,
) -> Result<ProjectCost, ProjectCostError> {
    if selection.as_ref().is_some_and(|link| {
        link.line == 0 || link.reason.trim().is_empty() || link.reason.trim().len() > 1000
    }) {
        return Err(ProjectCostError::Invalid(
            "select an issued line and give a reason of 1 to 1000 characters",
        ));
    }
    let mut tx = pg.0.begin().await?;
    let before = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.as_ref().map(from_row).transpose()?.ok_or(ProjectCostError::NotFound)?;
    let (currency, status, issued_on, composition): (String, String, Option<NaiveDate>, Option<Value>) = sqlx::query_as(
        "SELECT currency,status,issued_on,composition FROM matter_invoice WHERE id=$1 AND project_id=$2 FOR UPDATE",
    )
    .bind(invoice_id)
    .bind(before.project_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ProjectCostError::Invalid("no such Matter Invoice on this Project"))?;
    let mut composition = composition.unwrap_or_else(|| json!({}));
    if composition["advance"].as_bool() == Some(true) {
        return Err(ProjectCostError::Invalid(
            "an advance deposit cannot invoice a Project Cost",
        ));
    }
    if currency != before.currency {
        return Err(ProjectCostError::Invalid(
            "invoice currency does not match the cost currency",
        ));
    }
    if status == "void" {
        return Err(ProjectCostError::Invalid("invoice is voided"));
    }
    if !allow_reserved && !matches!(status.as_str(), "sent" | "paid") {
        return Err(ProjectCostError::Invalid("select an issued invoice"));
    }
    if before.billing_status == "invoiced" {
        // Linked under the same invoice: the replay no-op — a resumed batch
        // re-links every cost it reserved, and the ones the first attempt
        // got to must not refuse it.
        if before.matter_invoice_id == Some(invoice_id) {
            // A replay already holds the unchanged row. Release the
            // transaction rather than acquiring a second pool connection.
            tx.commit().await?;
            return Ok(before);
        }
        return Err(ProjectCostError::Invalid("cost is already resolved"));
    }
    if before.amount_status != "confirmed" {
        return Err(ProjectCostError::Invalid("cost amount is not confirmed"));
    }
    if before.billing_status == "reserved" && !allow_reserved {
        // Reserved rows belong to their billing batch: a manual link must
        // not pull work out from under a pending invoice intent.
        return Err(ProjectCostError::Invalid(
            "cost is reserved by a pending billing batch",
        ));
    }
    if !matches!(before.billing_status.as_str(), "unbilled" | "reserved") {
        return Err(ProjectCostError::Invalid("cost is already resolved"));
    }
    if issued_on.is_some_and(|issued| issued < before.occurred_on) && selection.is_none() {
        return Err(ProjectCostError::Invalid(
            "select the earlier invoice line that billed this cost and give a reason",
        ));
    }
    if let Some(link) = selection.as_ref() {
        let line = read_invoice_cost_lines(invoice_id, &currency, &composition)
            .into_iter()
            .find(|line| line.line == link.line && line.matches(&before))
            .ok_or(ProjectCostError::Invalid(
                "the issued invoice line does not match this Project Cost or is already linked",
            ))?;
        let previous = sqlx::query(
            "SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at
             FROM project_costs WHERE matter_invoice_id=$1",
        )
        .bind(invoice_id)
        .fetch_all(&mut *tx)
        .await?;
        for row in &previous {
            if line.matches(&from_row(row)?) {
                return Err(ProjectCostError::Invalid(
                    "this issued line is already linked to a Project Cost",
                ));
            }
        }
        composition["project_cost_links"][link.line.to_string()] = json!(id);
        sqlx::query("UPDATE matter_invoice SET composition=$2 WHERE id=$1")
            .bind(invoice_id)
            .bind(composition)
            .execute(&mut *tx)
            .await?;
    }
    let now = Utc::now();
    set_audit_context(
        &mut tx,
        actor_id,
        "invoice_linked",
        selection.as_ref().map(|link| link.reason.trim()),
    )
    .await?;
    sqlx::query("UPDATE project_costs SET billing_status='invoiced',matter_invoice_id=$2,updated_at=$3 WHERE id=$1")
        .bind(id).bind(invoice_id).bind(now).execute(&mut *tx).await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// Resolve an unbilled cost without attaching it to a Matter Invoice, retaining the reason.
pub async fn resolve(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    reason: &str,
) -> Result<ProjectCost, ProjectCostError> {
    if reason.trim().is_empty() || reason.trim().len() > 1000 {
        return Err(ProjectCostError::Invalid("resolution reason"));
    }
    let now = Utc::now();
    let mut tx = pg.0.begin().await?;
    let before = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.as_ref().map(from_row).transpose()?.ok_or(ProjectCostError::NotFound)?;
    if before.billing_status != "unbilled" {
        return Err(ProjectCostError::Invalid("cost is already resolved"));
    }
    set_audit_context(&mut tx, actor_id, "resolved", Some(reason.trim())).await?;
    sqlx::query("UPDATE project_costs SET billing_status='resolved',updated_at=$2 WHERE id=$1")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// Delete an expense that should not be billed (Waleed, 2026-12-07: lawyers keep full control). It mirrors a deleted
/// time entry: the row stays, marked deleted, with a `deleted` event holding its whole state, and every read leaves it
/// out. An unbilled or resolved expense can be deleted; one drawn into a billing batch or invoiced cannot, and the
/// database refuses it too. Deleting frees the receipt, which can then record its expense again.
///
/// # Errors
/// [`ProjectCostError::NotFound`] when there is no such cost or it is already deleted;
/// [`ProjectCostError::Invalid`] for a cost that is reserved or invoiced.
pub async fn delete(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
) -> Result<ProjectCost, ProjectCostError> {
    let mut tx = pg.0.begin().await?;
    let before = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.as_ref().map(from_row).transpose()?.ok_or(ProjectCostError::NotFound)?;
    match before.billing_status.as_str() {
        "unbilled" | "resolved" => {}
        "deleted" => return Err(ProjectCostError::NotFound),
        _ => {
            return Err(ProjectCostError::Invalid(
                "an expense drawn into an invoice can no longer be deleted",
            ))
        }
    }
    set_audit_context(&mut tx, actor_id, "deleted", None).await?;
    sqlx::query("UPDATE project_costs SET billing_status='deleted',updated_at=$2 WHERE id=$1")
        .bind(id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// Draw unbilled confirmed costs into a pending billing batch: 'unbilled' →
/// 'reserved', all-or-nothing. A reserved cost cannot be resolved or
/// amount-confirmed — the batch's provider call bills it, or the batch
/// releases it back.
pub async fn reserve(
    pg: &PostgresDb,
    cost_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<Vec<ProjectCost>, ProjectCostError> {
    if cost_ids.is_empty() {
        return Err(ProjectCostError::Invalid("costs"));
    }
    let mut tx = pg.0.begin().await?;
    reserve_in_tx(&mut tx, cost_ids, actor_id).await?;
    tx.commit().await?;
    let mut costs = Vec::with_capacity(cost_ids.len());
    for cost_id in cost_ids {
        costs.push(fetch(pg, *cost_id).await?);
    }
    Ok(costs)
}

/// The reservation transition inside a caller's transaction — the billing
/// batch reserves its costs and persists its intent atomically.
pub(crate) async fn reserve_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    cost_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<(), ProjectCostError> {
    let before = sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id = ANY($1) FOR UPDATE")
        .bind(cost_ids).fetch_all(&mut **tx).await?;
    if before.len() != cost_ids.len() {
        return Err(ProjectCostError::NotFound);
    }
    let rows = before.iter().map(from_row).collect::<Result<Vec<_>, _>>()?;
    for cost in &rows {
        // Reserved (drawn by a live batch), invoiced, or resolved: the
        // caller is composing a different batch than the one that took it.
        if cost.billing_status != "unbilled" || cost.amount_status != "confirmed" {
            return Err(ProjectCostError::Conflict);
        }
    }
    let mut projects: Vec<_> = rows.iter().map(|cost| cost.project_id).collect();
    projects.sort_unstable();
    projects.dedup();
    for project in projects {
        let lines = issued_cost_lines(tx, project).await?;
        if rows
            .iter()
            .filter(|cost| cost.project_id == project)
            .any(|cost| lines.iter().any(|line| line.identifies(cost)))
        {
            return Err(ProjectCostError::Invalid(
                "an issued invoice already bills a selected Project Cost; link it or hold it out of this batch",
            ));
        }
    }
    set_audit_context(&mut *tx, actor_id, "reserved", None).await?;
    sqlx::query("UPDATE project_costs SET billing_status='reserved',updated_at=$2 WHERE id = ANY($1) AND billing_status='unbilled'")
        .bind(cost_ids).bind(Utc::now()).execute(&mut **tx).await?;
    Ok(())
}

/// Release reserved costs back to 'unbilled' — a batch abandoned before the
/// provider committed. Only reserved rows move, so the release is safe to
/// repeat; anything already invoiced or resolved stays as it is.
pub async fn unreserve(
    pg: &PostgresDb,
    cost_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<Vec<ProjectCost>, ProjectCostError> {
    if cost_ids.is_empty() {
        return Err(ProjectCostError::Invalid("costs"));
    }
    let mut tx = pg.0.begin().await?;
    set_audit_context(&mut tx, actor_id, "unreserved", None).await?;
    sqlx::query("UPDATE project_costs SET billing_status='unbilled',updated_at=$2 WHERE id = ANY($1) AND billing_status='reserved'")
        .bind(cost_ids).bind(Utc::now()).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut costs = Vec::with_capacity(cost_ids.len());
    for cost_id in cost_ids {
        costs.push(fetch(pg, *cost_id).await?);
    }
    Ok(costs)
}

pub async fn list_for_project(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<ProjectCost>, ProjectCostError> {
    sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE project_id=$1 AND billing_status<>'deleted' ORDER BY occurred_on DESC,id")
        .bind(project_id).fetch_all(&pg.0).await?.iter().map(from_row).collect::<Result<_,_>>().map_err(Into::into)
}

/// A charge with the category and the still-available receipt from its own Project.
pub struct ExpenseReviewRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub occurred_on: NaiveDate,
    pub payee: String,
    pub description: String,
    pub amount_cents: i64,
    pub currency: String,
    pub amount_status: String,
    pub unmatched: bool,
    pub billing_status: String,
    pub category: ExpenseCategory,
    pub receipt_id: Option<Uuid>,
}

/// Read a caller-authorized Project set. The unbilled view includes confirmed,
/// unbilled charges only. A retained receipt still supplies its category after
/// deletion, but its link is omitted. Legacy receipts without a category use Other.
pub async fn for_expense_review(
    pg: &PostgresDb,
    project_ids: &[Uuid],
    confirmed_unbilled_only: bool,
) -> Result<Vec<ExpenseReviewRow>, ProjectCostError> {
    let rows = sqlx::query(
        "SELECT c.id, c.project_id, c.occurred_on, c.payee, c.description, c.amount_cents,
                c.currency, c.amount_status, c.billing_status,
                (c.amount_status = 'estimated' AND c.source_reference IS NULL) AS unmatched,
                CASE WHEN a.kind = 'receipt' THEN a.metadata #> '{receipt,category}' END AS category,
                CASE WHEN a.kind IS NOT NULL AND a.deleted_at IS NULL AND a.purged_at IS NULL
                     THEN a.id END AS receipt_id
         FROM project_costs c
         LEFT JOIN efiling_transactions f ON f.fee_cost_id = c.id AND f.project_id = c.project_id
         LEFT JOIN asset a ON a.id = COALESCE(f.fee_receipt_document_id, c.receipt_document_id)
           AND a.project_id = c.project_id
         WHERE c.project_id = ANY($1) AND c.billing_status <> 'deleted'
           AND (NOT $2 OR (c.amount_status = 'confirmed' AND c.billing_status = 'unbilled'))
         ORDER BY c.project_id, c.occurred_on DESC, c.id",
    )
    .bind(project_ids)
    .bind(confirmed_unbilled_only)
    .fetch_all(&pg.0)
    .await?;
    rows.into_iter()
        .map(|row| {
            let category = row
                .try_get::<Option<serde_json::Value>, _>("category")?
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or(ExpenseCategory::Other);
            Ok(ExpenseReviewRow {
                id: row.try_get("id")?,
                project_id: row.try_get("project_id")?,
                occurred_on: row.try_get("occurred_on")?,
                payee: row.try_get("payee")?,
                description: row.try_get("description")?,
                amount_cents: row.try_get("amount_cents")?,
                currency: row.try_get("currency")?,
                amount_status: row.try_get("amount_status")?,
                unmatched: row.try_get("unmatched")?,
                billing_status: row.try_get("billing_status")?,
                category,
                receipt_id: row.try_get("receipt_id")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

/// Unmatched receipt-backed expenses eligible for bank reconciliation.
pub async fn awaiting_receipt_match(
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<Vec<ProjectCost>, ProjectCostError> {
    let rows = sqlx::query(
        "SELECT c.id,c.project_id,c.occurred_on,c.payee,c.description,c.amount_cents,c.currency,
                c.amount_status,c.billing_status,c.receipt_document_id,c.source_reference,
                c.matter_invoice_id,c.inserted_at,c.updated_at
           FROM project_costs c
           JOIN asset a ON a.project_id=c.project_id AND a.id=c.receipt_document_id
          WHERE c.project_id=ANY($1) AND c.amount_status='estimated' AND c.billing_status='unbilled'
            AND c.source_reference IS NULL AND c.currency='USD'
            AND a.kind='receipt' AND a.deleted_at IS NULL AND a.purged_at IS NULL",
    )
    .bind(project_ids)
    .fetch_all(&pg.0)
    .await?;
    rows.iter()
        .map(from_row)
        .collect::<Result<_, _>>()
        .map_err(Into::into)
}

/// A live cost by id; a deleted one is not found.
pub async fn find_by_id(pg: &PostgresDb, id: Uuid) -> Result<ProjectCost, ProjectCostError> {
    let cost = fetch(pg, id).await?;
    if cost.billing_status == "deleted" {
        return Err(ProjectCostError::NotFound);
    }
    Ok(cost)
}

/// The cost already imported for one provider transaction, if any. A bulk
/// import checks this before drafting so a rerun never double-charges.
pub async fn find_by_source_reference(
    pg: &PostgresDb,
    project_id: Uuid,
    source_reference: &str,
) -> Result<Option<ProjectCost>, ProjectCostError> {
    find_source(&pg.0, project_id, source_reference).await
}

async fn find_source<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    project_id: Uuid,
    source_reference: &str,
) -> Result<Option<ProjectCost>, ProjectCostError> {
    sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE project_id=$1 AND source_reference=$2 AND billing_status<>'deleted' ORDER BY inserted_at,id LIMIT 1")
        .bind(project_id)
        .bind(source_reference)
        .fetch_optional(executor)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
        .map_err(Into::into)
}

/// Read the immutable audit history of one Project cost.
pub async fn list_events(
    pg: &PostgresDb,
    id: Uuid,
) -> Result<Vec<ProjectCostEvent>, ProjectCostError> {
    let rows = sqlx::query("SELECT id,actor_person_id,event_kind,before_state,after_state,occurred_at FROM project_cost_events WHERE project_cost_id=$1 ORDER BY occurred_at,id")
        .bind(id)
        .fetch_all(&pg.0)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ProjectCostEvent {
                id: row.try_get("id")?,
                actor_person_id: row.try_get("actor_person_id")?,
                event_kind: row.try_get("event_kind")?,
                before_state: row
                    .try_get::<Option<sqlx::types::Json<serde_json::Value>>, _>("before_state")?
                    .map(|json| json.0),
                after_state: row
                    .try_get::<sqlx::types::Json<serde_json::Value>, _>("after_state")?
                    .0,
                occurred_at: row.try_get("occurred_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

/// Client lens: keep a cost visible only while its receipt Document is live and client-visible.
pub async fn list_client_visible(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<ProjectCost>, ProjectCostError> {
    let rows = list_for_project(pg, project_id).await?;
    let mut visible = Vec::new();
    for row in rows {
        if let Some(asset) =
            crate::assets::find_by_id(application_store, row.receipt_document_id).await?
        {
            if asset.project_id == Some(project_id)
                && asset.kind.is_some()
                && asset.visibility == crate::documents::visibility::CLIENT
                && asset.deleted_at.is_none()
                && asset.purged_at.is_none()
            {
                visible.push(row);
            }
        }
    }
    Ok(visible)
}

async fn fetch(pg: &PostgresDb, id: Uuid) -> Result<ProjectCost, ProjectCostError> {
    fetch_on(&pg.0, id).await
}

async fn fetch_on<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: Uuid,
) -> Result<ProjectCost, ProjectCostError> {
    sqlx::query("SELECT id,project_id,occurred_on,payee,description,amount_cents,currency,amount_status,billing_status,receipt_document_id,source_reference,matter_invoice_id,inserted_at,updated_at FROM project_costs WHERE id=$1")
        .bind(id).fetch_optional(executor).await?.as_ref().map(from_row).transpose()?.ok_or(ProjectCostError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::{
        cents_from_exact_decimal, draft_mercury_cost, mercury_source_reference,
        project_code_token_match, validate, validate_source_reference,
        vertex_usage_source_reference, MercuryCostDraft, NewProjectCost, ProjectCostError,
    };
    use chrono::NaiveDate;
    use uuid::Uuid;

    fn input() -> NewProjectCost {
        NewProjectCost {
            occurred_on: NaiveDate::from_ymd_opt(2026, 10, 16).unwrap(),
            payee: "Synthetic Vendor".into(),
            description: "Filing copy".into(),
            amount_cents: 1250,
            currency: "USD".into(),
            amount_status: "estimated".into(),
            receipt_document_id: Uuid::now_v7(),
            idempotency_key: "receipt:one".into(),
            source_reference: mercury_source_reference(Uuid::now_v7()),
        }
    }
    #[test]
    fn accepts_a_receipt_backed_estimate() {
        assert!(validate(&input()).is_ok());
    }
    #[test]
    fn refuses_invalid_amount_currency_status_and_source_reference() {
        let mut value = input();
        value.amount_cents = 0;
        assert!(matches!(
            validate(&value),
            Err(ProjectCostError::Invalid("amount"))
        ));
        let mut value = input();
        value.currency = "US".into();
        assert!(matches!(
            validate(&value),
            Err(ProjectCostError::Invalid("currency"))
        ));
        let mut value = input();
        value.amount_status = "paid".into();
        assert!(matches!(
            validate(&value),
            Err(ProjectCostError::Invalid("amount status"))
        ));
        let mut value = input();
        value.source_reference = "Mercury::ABCDEF01-0000-0000-0000-000000000000".into();
        assert!(matches!(
            validate(&value),
            Err(ProjectCostError::Invalid("source reference"))
        ));
        let mut value = input();
        value.source_reference = "bank::not-a-uuid".into();
        assert!(matches!(
            validate(&value),
            Err(ProjectCostError::Invalid("source reference"))
        ));
    }
    #[test]
    fn source_references_accept_only_the_canonical_lowercase_form() {
        let id = Uuid::now_v7();
        let canonical = mercury_source_reference(id);
        assert_eq!(canonical, format!("mercury::{id}"));
        assert!(validate_source_reference(&canonical));
        let upper = format!("mercury::{}", id.to_string().to_ascii_uppercase());
        assert!(!validate_source_reference(&upper));
        assert!(!validate_source_reference("mercury::"));
        assert!(!validate_source_reference("nv-estates"));
        assert!(!validate_source_reference("mercury::12"));
        let usage = vertex_usage_source_reference(id, "2026-11");
        assert_eq!(usage, format!("vertex-usage::{id}::2026-11"));
        assert!(validate_source_reference(&usage));
        assert!(!validate_source_reference(&format!(
            "vertex-usage::{id}::2026-13"
        )));
        assert!(!validate_source_reference(&format!("vertex-usage::{id}")));
        assert!(!validate_source_reference(
            "vertex-usage::nv-estates::2026-11"
        ));
    }
    #[tokio::test]
    async fn a_hand_entered_expense_files_its_receipt_and_posts_once() {
        crate::test_support::with_native_application_fixture(|db, pg| async move {
            let project = crate::test_support::seed_project_id(&db, "hand-expense").await;
            let lawyer = crate::assistant_turns::postgres_tests::person(&pg).await;
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(crate::test_support::MemoryStorage::default());
            let expense = super::HandExpense {
                key: Uuid::now_v7(),
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
                payee: " Clark County Clerk ",
                category: model::documents::ExpenseCategory::CourtFilingFee,
                description: "Filing fee for the answer",
                amount_cents: 27_000,
                filename: "clerk-receipt.pdf",
                content_type: "application/pdf",
                bytes: b"%PDF-1.4 synthetic receipt",
            };
            let cost = super::create_hand_entered(&db, &storage, &pg, project, lawyer, &expense)
                .await
                .unwrap();
            assert_eq!(cost.payee, "Clark County Clerk");
            assert_eq!(cost.description, "Filing fee for the answer");
            assert_eq!(cost.amount_cents, 27_000);
            assert_eq!(cost.amount_status, "confirmed");
            assert_eq!(cost.billing_status, "unbilled");
            assert_eq!(
                cost.source_reference.as_deref(),
                Some(super::hand_entry_source_reference(expense.key).as_str())
            );
            let receipt = crate::assets::find_by_id(&db, cost.receipt_document_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.kind.as_deref(), Some("receipt"));
            assert_eq!(receipt.project_id, Some(project));

            // A resubmitted form finds the same cost.
            let again = super::create_hand_entered(&db, &storage, &pg, project, lawyer, &expense)
                .await
                .unwrap();
            assert_eq!(again.id, cost.id);
            assert_eq!(
                super::list_for_project(&pg, project).await.unwrap().len(),
                1
            );

            // Its Mercury charge cannot post a second cost on the same receipt.
            let receipt_metadata = super::receipt_metadata(&db, project, cost.receipt_document_id)
                .await
                .unwrap();
            let charge = super::mercury_source_reference(Uuid::now_v7());
            assert!(super::post_receipt_cost(
                &pg,
                project,
                lawyer,
                cost.receipt_document_id,
                cost.occurred_on,
                receipt_metadata,
                Some(charge.as_str()),
            )
            .await
            .is_err());
            let costs = super::list_for_project(&pg, project).await.unwrap();
            assert_eq!(costs.len(), 1);
            assert_eq!(costs[0].amount_status, "confirmed");

            // A bad entry files nothing.
            let empty = super::HandExpense {
                key: Uuid::now_v7(),
                amount_cents: 0,
                ..expense
            };
            assert!(
                super::create_hand_entered(&db, &storage, &pg, project, lawyer, &empty,)
                    .await
                    .is_err()
            );
        })
        .await;
    }
    #[tokio::test]
    async fn a_document_in_costs_records_its_expense_as_a_receipt() {
        use crate::documents::{DocumentIdentity, IngestArgs};
        crate::test_support::with_native_application_fixture(|db, pg| async move {
            let project = crate::test_support::seed_project_id(&db, "costs-receipt").await;
            let lawyer = crate::assistant_turns::postgres_tests::person(&pg).await;
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(crate::test_support::MemoryStorage::default());
            let file = |slug: &'static str, bytes: &'static [u8]| {
                let db = db.clone();
                let storage = storage.clone();
                async move {
                    let identity = DocumentIdentity {
                        slug: Some(slug),
                        ..DocumentIdentity::default()
                    };
                    let args = IngestArgs {
                        project_id: project,
                        source: crate::documents::source::UPLOAD,
                        filename: slug.rsplit('/').next().unwrap(),
                        kind: "letter",
                        content_type: "application/pdf",
                        description: None,
                        visibility: crate::documents::visibility::INTERNAL,
                        secondary_storage_key: None,
                    };
                    match crate::assets::file_revision(&db, &storage, &args, &identity, bytes)
                        .await
                        .unwrap()
                    {
                        crate::assets::Filed::Revision(document) => document.asset_id,
                        crate::assets::Filed::Unchanged { asset_id } => asset_id,
                    }
                }
            };
            let in_costs = file("Costs/2026.11.20_regal-invoice.pdf", b"%PDF-1.4 regal").await;
            let elsewhere = file("Work Product/2026.11.20_memo.pdf", b"%PDF-1.4 memo").await;
            let expense = super::FiledReceiptExpense {
                receipt_document_id: in_costs,
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
                payee: " Regal Court Reporting ",
                category: model::documents::ExpenseCategory::DepositionAndCourtReporter,
                description: "Deposition transcript",
                amount_cents: 187_500,
            };
            let cost = super::record_from_filed_receipt(&db, &pg, project, lawyer, &expense)
                .await
                .unwrap();
            assert_eq!(cost.payee, "Regal Court Reporting");
            assert_eq!(cost.amount_status, "confirmed");
            assert_eq!(cost.billing_status, "unbilled");
            assert_eq!(cost.receipt_document_id, in_costs);
            let receipt = crate::assets::find_by_id(&db, in_costs)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.kind.as_deref(), Some("receipt"));
            let details = super::receipt_metadata(&db, project, in_costs)
                .await
                .unwrap();
            assert_eq!(details.amount_cents, 187_500);

            // Recording it again finds the same cost; a different amount on the same receipt is refused.
            let again = super::record_from_filed_receipt(&db, &pg, project, lawyer, &expense)
                .await
                .unwrap();
            assert_eq!(again.id, cost.id);
            let other = super::FiledReceiptExpense {
                amount_cents: 100,
                ..expense.clone()
            };
            assert!(
                super::record_from_filed_receipt(&db, &pg, project, lawyer, &other)
                    .await
                    .is_err()
            );
            assert_eq!(
                super::list_for_project(&pg, project).await.unwrap().len(),
                1
            );

            // A document outside Costs that is not a receipt cannot carry an expense.
            let memo = super::FiledReceiptExpense {
                receipt_document_id: elsewhere,
                ..expense
            };
            assert!(matches!(
                super::record_from_filed_receipt(&db, &pg, project, lawyer, &memo).await,
                Err(ProjectCostError::Invalid(_))
            ));
            let memo_row = crate::assets::find_by_id(&db, elsewhere)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(memo_row.kind.as_deref(), Some("letter"));
        })
        .await;
    }
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_deleted_expense_frees_its_receipt_and_leaves_every_read() {
        use crate::documents::{DocumentIdentity, IngestArgs};
        crate::test_support::with_native_application_fixture(|db, pg| async move {
            let project = crate::test_support::seed_project_id(&db, "costs-delete").await;
            let lawyer = crate::assistant_turns::postgres_tests::person(&pg).await;
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(crate::test_support::MemoryStorage::default());
            let file = |slug: &'static str, bytes: &'static [u8]| {
                let db = db.clone();
                let storage = storage.clone();
                async move {
                    let identity = DocumentIdentity {
                        slug: Some(slug),
                        ..DocumentIdentity::default()
                    };
                    let args = IngestArgs {
                        project_id: project,
                        source: crate::documents::source::UPLOAD,
                        filename: slug.rsplit('/').next().unwrap(),
                        kind: "receipt",
                        content_type: "application/pdf",
                        description: None,
                        visibility: crate::documents::visibility::INTERNAL,
                        secondary_storage_key: None,
                    };
                    match crate::assets::file_revision(&db, &storage, &args, &identity, bytes)
                        .await
                        .unwrap()
                    {
                        crate::assets::Filed::Revision(document) => document.asset_id,
                        crate::assets::Filed::Unchanged { asset_id } => asset_id,
                    }
                }
            };
            let deposit = file("Costs/2026.11.01_regal-deposit.pdf", b"%PDF-1.4 deposit").await;
            let copies = file("Costs/2026.11.02_copies.pdf", b"%PDF-1.4 copies").await;
            let expense = |receipt_document_id, amount_cents| super::FiledReceiptExpense {
                receipt_document_id,
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                payee: "Regal Court Reporting",
                category: model::documents::ExpenseCategory::DepositionAndCourtReporter,
                description: "Deposition deposit",
                amount_cents,
            };
            let recorded = super::record_from_filed_receipt(
                &db,
                &pg,
                project,
                lawyer,
                &expense(deposit, 187_500),
            )
            .await
            .unwrap();

            // An unbilled expense is deleted: it leaves every read and its history keeps it.
            let deleted = super::delete(&pg, recorded.id, lawyer).await.unwrap();
            assert_eq!(deleted.billing_status, "deleted");
            assert!(super::list_for_project(&pg, project)
                .await
                .unwrap()
                .is_empty());
            assert!(super::for_expense_review(&pg, &[project], false)
                .await
                .unwrap()
                .is_empty());
            assert!(matches!(
                super::find_by_id(&pg, recorded.id).await,
                Err(ProjectCostError::NotFound)
            ));
            assert!(matches!(
                super::delete(&pg, recorded.id, lawyer).await,
                Err(ProjectCostError::NotFound)
            ));
            let events = super::list_events(&pg, recorded.id).await.unwrap();
            assert_eq!(events.last().unwrap().event_kind, "deleted");
            assert_eq!(events.last().unwrap().actor_person_id, lawyer);

            // The freed receipt records its expense again, even with different details.
            let again = super::record_from_filed_receipt(
                &db,
                &pg,
                project,
                lawyer,
                &expense(deposit, 190_000),
            )
            .await
            .unwrap();
            assert_ne!(again.id, recorded.id);
            assert_eq!(again.amount_cents, 190_000);
            assert_eq!(again.amount_status, "confirmed");

            // A resolved expense can be deleted too, and its receipt is free again.
            super::resolve(&pg, again.id, lawyer, "Deposition rescheduled")
                .await
                .unwrap();
            super::delete(&pg, again.id, lawyer).await.unwrap();
            assert!(super::list_for_project(&pg, project)
                .await
                .unwrap()
                .is_empty());
            super::record_from_filed_receipt(&db, &pg, project, lawyer, &expense(deposit, 187_500))
                .await
                .unwrap();

            // An expense drawn into a billing batch is refused, by the store and by the database.
            let reserved = super::record_from_filed_receipt(
                &db,
                &pg,
                project,
                lawyer,
                &expense(copies, 1_200),
            )
            .await
            .unwrap();
            super::reserve(&pg, &[reserved.id], lawyer).await.unwrap();
            assert!(matches!(
                super::delete(&pg, reserved.id, lawyer).await,
                Err(ProjectCostError::Invalid(_))
            ));
            let mut tx = pg.0.begin().await.unwrap();
            super::set_audit_context(&mut tx, lawyer, "deleted", None)
                .await
                .unwrap();
            assert!(
                sqlx::query("UPDATE project_costs SET billing_status='deleted' WHERE id=$1")
                    .bind(reserved.id)
                    .execute(&mut *tx)
                    .await
                    .is_err()
            );
        })
        .await;
    }
    #[test]
    fn a_hand_entered_expense_is_sourced_by_its_receipt() {
        let key = Uuid::now_v7();
        let reference = super::hand_entry_source_reference(key);
        assert_eq!(reference, format!("receipt::{key}"));
        assert!(validate_source_reference(&reference));
        assert!(!validate_source_reference(&format!(
            "receipt::{}",
            key.to_string().to_ascii_uppercase()
        )));
        assert!(!validate_source_reference("receipt::"));
        assert!(!validate_source_reference("receipt::lunch"));
    }
    #[test]
    fn project_codes_match_only_as_standalone_tokens() {
        assert!(project_code_token_match(
            "nv-estates",
            "Retainer nv-estates filing"
        ));
        assert!(project_code_token_match(
            "nv-estates",
            "Vendor / nv-estates? yes"
        ));
        assert!(!project_code_token_match(
            "nv-estates",
            "Vendor / nv_estates underscores differ"
        ));
        assert!(!project_code_token_match(
            "nv-estates",
            "nv-estates-pro plus extras"
        ));
        assert!(!project_code_token_match(
            "nv-estates",
            "the nvestates matter"
        ));
        assert!(!project_code_token_match("", "nv-estates"));
        assert!(project_code_token_match("Nv-Estates", "nv-ESTATES"));
    }
    #[test]
    fn cents_refuse_rounding_and_keep_exact_two_decimal_syntax() {
        assert_eq!(cents_from_exact_decimal("12.34").unwrap(), 1234);
        assert_eq!(cents_from_exact_decimal("12").unwrap(), 1200);
        assert_eq!(cents_from_exact_decimal("0.05").unwrap(), 5);
        assert!(cents_from_exact_decimal("12.345").is_err());
        assert!(cents_from_exact_decimal("abc").is_err());
        assert!(cents_from_exact_decimal("").is_err());
    }
    #[test]
    fn drafts_are_confirmed_costs_with_the_provider_reference() {
        let draft = MercuryCostDraft {
            transaction_id: Uuid::now_v7(),
            occurred_on: NaiveDate::from_ymd_opt(2026, 10, 14).unwrap(),
            payee: "  Synthetic Vendor ".into(),
            description: " Court filing fee ".into(),
            amount_cents: 4321,
        };
        let receipt = Uuid::now_v7();
        let cost = draft_mercury_cost(&draft, receipt).unwrap();
        assert_eq!(cost.amount_cents, 4321);
        assert_eq!(cost.currency, "USD");
        assert_eq!(cost.amount_status, "confirmed");
        assert_eq!(cost.payee, "Synthetic Vendor");
        assert_eq!(cost.description, "Court filing fee");
        assert_eq!(cost.receipt_document_id, receipt);
        assert_eq!(
            cost.source_reference,
            mercury_source_reference(draft.transaction_id)
        );
        assert_eq!(
            cost.idempotency_key,
            format!("mercury-import::{}", draft.transaction_id)
        );
        assert!(validate(&cost).is_ok());
        let mut zero = draft.clone();
        zero.amount_cents = 0;
        assert!(matches!(
            draft_mercury_cost(&zero, receipt),
            Err(ProjectCostError::Invalid("amount"))
        ));
        let mut blank = draft;
        blank.payee = "   ".into();
        assert!(matches!(
            draft_mercury_cost(&blank, receipt),
            Err(ProjectCostError::Invalid("payee"))
        ));
    }
    async fn seed_expense_review(
        pg: &crate::postgres::PostgresDb,
        matter: &crate::firm_side::tests::Matter,
        other: Uuid,
    ) -> Vec<Uuid> {
        let fixtures = [
            (
                matter.project_id,
                "Live receipt",
                "confirmed",
                "unbilled",
                false,
            ),
            (
                matter.project_id,
                "Deleted receipt",
                "confirmed",
                "unbilled",
                true,
            ),
            (
                matter.project_id,
                "Estimated charge",
                "estimated",
                "unbilled",
                false,
            ),
            (
                matter.project_id,
                "Resolved charge",
                "confirmed",
                "resolved",
                false,
            ),
            (
                matter.project_id,
                "Legacy receipt",
                "confirmed",
                "unbilled",
                false,
            ),
            (other, "Outside scope", "confirmed", "unbilled", false),
        ];
        let mut tx = pg.pool().begin().await.unwrap();
        super::set_audit_context(&mut tx, matter.lawyer, "created", None)
            .await
            .unwrap();
        let mut receipt_ids = Vec::new();
        for (project, description, amount, billing, deleted) in fixtures {
            let category = (description != "Legacy receipt")
                .then(|| serde_json::json!({"receipt":{"category":"court_filing_fee"}}));
            let receipt = sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO asset (storage_key,content_type,byte_size,sha256_hex,project_id,kind,metadata,deleted_at)
                 VALUES ($1,'application/pdf',100,repeat('a',64),$2,'receipt',$3,
                         CASE WHEN $4 THEN now() END) RETURNING id",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(project)
            .bind(category)
            .bind(deleted)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO project_costs (id,project_id,occurred_on,payee,description,amount_cents,currency,
                  amount_status,billing_status,receipt_document_id,source_reference,idempotency_payload,
                  idempotency_key,inserted_at,updated_at)
                 VALUES (gen_random_uuid(),$1,current_date,'Synthetic vendor',$2,1200,'USD',$3,$4,$5,$6,
                         '{}'::jsonb,$2,now(),now())",
            )
            .bind(project)
            .bind(description)
            .bind(amount)
            .bind(billing)
            .bind(receipt)
            .bind(mercury_source_reference(Uuid::new_v4()))
            .execute(&mut *tx)
            .await
            .unwrap();
            receipt_ids.push(receipt);
        }
        tx.commit().await.unwrap();
        receipt_ids
    }

    #[tokio::test]
    async fn expense_review_keeps_unbilled_costs_and_flags_missing_receipt_evidence() {
        use crate::postgres::fixtures::{connect, fresh_schema};
        use model::documents::ExpenseCategory;

        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let matter = crate::firm_side::tests::matter(&pg).await;
        let other = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO project (code, name, status, entity_id, firm_id)
             SELECT 'synthetic-other-expenses', 'Synthetic Other', 'open', entity_id, firm_id
             FROM project WHERE id=$1 RETURNING id",
        )
        .bind(matter.project_id)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let receipt_ids = seed_expense_review(&pg, &matter, other).await;

        let rows = super::for_expense_review(&pg, &[matter.project_id], true)
            .await
            .unwrap();
        assert_eq!(rows.len(), 3);
        let live = rows
            .iter()
            .find(|row| row.description == "Live receipt")
            .unwrap();
        assert_eq!(live.receipt_id, Some(receipt_ids[0]));
        let deleted = rows
            .iter()
            .find(|row| row.description == "Deleted receipt")
            .unwrap();
        assert_eq!(deleted.receipt_id, None);
        assert_eq!(live.category, ExpenseCategory::CourtFilingFee);
        assert_eq!(deleted.category, ExpenseCategory::CourtFilingFee);
        assert!(rows.iter().any(
            |row| row.description == "Legacy receipt" && row.category == ExpenseCategory::Other
        ));
        assert_eq!(
            super::for_expense_review(&pg, &[matter.project_id], false)
                .await
                .unwrap()
                .len(),
            5
        );
        let invoice = Uuid::new_v4();
        sqlx::query("INSERT INTO matter_invoice
                     (id,project_id,source,external_id,reference,status,amount_cents,currency,issued_on,composition)
                     VALUES ($1,$2,'stripe','in_synthetic','Synthetic expense','sent',1200,'USD',$3,$4)")
            .bind(invoice)
            .bind(matter.project_id)
            .bind(live.occurred_on.pred_opt().unwrap())
            .bind(serde_json::json!({"line_items":[{"description":"Live receipt","unit_amount_cents":1200,"quantity":1}]}))
            .execute(pg.pool())
            .await
            .unwrap();
        let app = crate::application_store::ApplicationStore::from(pg.clone());
        assert!(
            super::link_invoice(&app, &pg, live.id, matter.lawyer, invoice, false)
                .await
                .is_err()
        );
        let audit = super::audit_invoice_costs(&pg, matter.project_id)
            .await
            .unwrap();
        assert!(audit
            .unbilled_matches
            .iter()
            .any(|row| row.cost_id == live.id));
        for _ in 0..2 {
            let linked = super::link_invoice_line(
                &pg,
                live.id,
                matter.lawyer,
                invoice,
                false,
                Some(super::InvoiceCostLink {
                    line: 1,
                    reason: "The issued invoice already billed this expense.".to_string(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(linked.matter_invoice_id, Some(invoice));
        }
        assert!(super::for_expense_review(&pg, &[matter.project_id], true)
            .await
            .unwrap()
            .iter()
            .all(|row| row.id != live.id));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM project_cost_events WHERE project_cost_id=$1 AND event_kind='invoice_linked'")
            .bind(live.id).fetch_one(pg.pool()).await.unwrap();
        assert_eq!(count, 1);
        let reason: String = sqlx::query_scalar("SELECT after_state->>'reason' FROM project_cost_events WHERE project_cost_id=$1 AND event_kind='invoice_linked'")
            .bind(live.id).fetch_one(pg.pool()).await.unwrap();
        assert_eq!(reason, "The issued invoice already billed this expense.");
    }
}
