//! Matter billing batches — one persisted invoice intent per batch.
//!
//! A batch freezes the composed request (line items, reference, the row ids
//! it consumes) BEFORE the provider is called. The batch's own id is the
//! idempotency key passed to [`crate::billing`]'s `create_invoice`, so a
//! retry of the same generation re-mints the same invoice, and a later
//! billing batch — new work after an earlier invoice — composes a new one
//! instead of silently re-minting the first. While a batch is pending, its
//! rows are reserved: write-offs and cost resolution refuse them, so billed
//! work cannot be removed behind the provider's back.
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum BillingBatchError {
    #[error("invalid billing batch: {0}")]
    Invalid(&'static str),
    #[error("a pending batch already exists for this matter")]
    PendingExists,
    #[error("the matter's flat fee has already been billed")]
    FlatFeeAlreadyBilled,
    #[error("billing batch was not found")]
    NotFound,
    #[error("time entry store failed: {0}")]
    Time(#[from] crate::time_entries::TimeEntryError),
    #[error("project cost store failed: {0}")]
    Cost(#[from] crate::project_costs::ProjectCostError),
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
}

/// A conventional contingency agreement reserves fees for recovery. Current invoices may
/// itemize eligible costs. A signed hybrid term can additionally permit hourly billing.
pub async fn costs_only(
    pg: &PostgresDb,
    project: Uuid,
    on: chrono::NaiveDate,
) -> Result<bool, BillingBatchError> {
    Ok(sqlx::query_scalar::<_,bool>("SELECT rate_cents_per_hour IS NULL FROM contingency_term
        WHERE project_id=$1 AND effective_on<=$2 ORDER BY effective_on DESC, inserted_at DESC, id DESC LIMIT 1")
        .bind(project).bind(on).fetch_optional(&pg.0).await?.unwrap_or(false))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterBillingBatch {
    pub id: Uuid,
    pub project_id: Uuid,
    pub status: String,
    /// The human-facing matter reference shown on the invoice.
    pub reference: String,
    /// Frozen debtor details keep retries independent of later participation edits.
    pub contact_name: String,
    pub contact_email: String,
    /// The Person billed, whose Stripe Customer the draft reuses.
    pub billed_person_id: Option<Uuid>,
    pub stripe_account_id: Option<String>,
    pub stripe_iolta: bool,
    pub trust_state: Option<String>,
    pub stripe_invoice_id: Option<String>,
    /// The payment deadline frozen when the batch is created.
    pub due_date: chrono::NaiveDate,
    /// The first create attempt under this immutable batch idempotency key.
    pub first_attempted_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The frozen composed request: the exact line items the provider call
    /// carries, so a resume presents the same request under the same key.
    pub line_items: serde_json::Value,
    pub total_cents: i64,
    pub currency: String,
    pub entry_ids: Vec<Uuid>,
    pub cost_ids: Vec<Uuid>,
    /// The Matter Invoice the batch's draft became.
    pub matter_invoice_id: Option<Uuid>,
    /// A lawyer's recorded approval to collect into Operating (ENG-1343);
    /// absent for a trust draft.
    pub destination_approval_id: Option<Uuid>,
    /// The portion of the matter's agreed flat fee charged by this batch.
    pub flat_fee_cents: Option<i64>,
    pub actor_id: Uuid,
    pub inserted_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

fn from_row(row: &sqlx::postgres::PgRow) -> Result<MatterBillingBatch, sqlx::Error> {
    Ok(MatterBillingBatch {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        status: row.try_get("status")?,
        reference: row.try_get("reference")?,
        contact_name: row.try_get("contact_name")?,
        contact_email: row.try_get("contact_email")?,
        billed_person_id: row.try_get("billed_person_id")?,
        stripe_account_id: row.try_get("stripe_account_id")?,
        stripe_iolta: row.try_get("stripe_iolta")?,
        trust_state: row.try_get("trust_state")?,
        stripe_invoice_id: row.try_get("stripe_invoice_id")?,
        due_date: row.try_get("due_date")?,
        first_attempted_at: row.try_get("first_attempted_at")?,
        line_items: row.try_get("line_items")?,
        total_cents: row.try_get("total_cents")?,
        currency: row.try_get("currency")?,
        entry_ids: row.try_get("entry_ids")?,
        cost_ids: row.try_get("cost_ids")?,
        matter_invoice_id: row.try_get("matter_invoice_id")?,
        destination_approval_id: row.try_get("destination_approval_id")?,
        flat_fee_cents: row.try_get("flat_fee_cents")?,
        actor_id: row.try_get("actor_id")?,
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Persist a new pending batch. The caller has composed the request and
/// reserved its rows; the batch row makes the intent durable before the
/// provider call.
pub async fn insert(
    pg: &PostgresDb,
    batch: &MatterBillingBatch,
) -> Result<MatterBillingBatch, BillingBatchError> {
    if batch.total_cents <= 0 {
        return Err(BillingBatchError::Invalid("total"));
    }
    if batch.status != "pending" {
        return Err(BillingBatchError::Invalid("status"));
    }
    let mut tx = pg.0.begin().await?;
    let batch = insert_in_tx(&mut tx, batch).await?;
    tx.commit().await?;
    Ok(batch)
}

async fn insert_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    batch: &MatterBillingBatch,
) -> Result<MatterBillingBatch, BillingBatchError> {
    let row = sqlx::query(
        "INSERT INTO matter_billing_batch(id,project_id,status,reference,line_items,total_cents,currency,entry_ids,cost_ids,matter_invoice_id,flat_fee_cents,actor_id,inserted_at,updated_at,contact_name,contact_email,first_attempted_at,billed_person_id,due_date,stripe_account_id,stripe_iolta,stripe_invoice_id,trust_state,destination_approval_id) \
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24) RETURNING *",
    )
    .bind(batch.id)
    .bind(batch.project_id)
    .bind(&batch.status)
    .bind(&batch.reference)
    .bind(&batch.line_items)
    .bind(batch.total_cents)
    .bind(&batch.currency)
    .bind(&batch.entry_ids)
    .bind(&batch.cost_ids)
    .bind(batch.matter_invoice_id)
    .bind(batch.flat_fee_cents)
    .bind(batch.actor_id)
    .bind(batch.inserted_at)
    .bind(batch.updated_at)
    .bind(&batch.contact_name)
    .bind(&batch.contact_email)
    .bind(batch.first_attempted_at)
    .bind(batch.billed_person_id)
    .bind(batch.due_date)
    .bind(&batch.stripe_account_id)
    .bind(batch.stripe_iolta)
    .bind(&batch.stripe_invoice_id)
    .bind(&batch.trust_state)
    .bind(batch.destination_approval_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| {
        // The partial unique index enforces one pending batch per matter.
        if error.as_database_error().is_some_and(sqlx::error::DatabaseError::is_unique_violation) {
            BillingBatchError::PendingExists
        } else {
            BillingBatchError::Database(error)
        }
    })?;
    from_row(&row).map_err(BillingBatchError::Database)
}

/// Record the first create attempt once before crossing the provider boundary.
/// Concurrent callers keep the same timestamp and immutable batch key; a
/// saved invoice bypasses a new create attempt entirely.
pub async fn start_attempt(
    pg: &PostgresDb,
    id: Uuid,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<MatterBillingBatch, BillingBatchError> {
    let row = sqlx::query(
        "UPDATE matter_billing_batch SET \
         first_attempted_at=CASE WHEN stripe_invoice_id IS NULL THEN COALESCE(first_attempted_at,$2) ELSE first_attempted_at END, \
         updated_at=CASE WHEN stripe_invoice_id IS NULL AND first_attempted_at IS NULL THEN $2 ELSE updated_at END \
         WHERE id=$1 RETURNING *",
    )
    .bind(id).bind(now).fetch_optional(&pg.0).await?
    .ok_or(BillingBatchError::NotFound)?;
    from_row(&row).map_err(BillingBatchError::Database)
}

/// Bind the exact Stripe draft to the pending batch. Work stays reserved
/// for lawyer review and reconciliation with the provider.
pub async fn attach_stripe_draft(
    pg: &PostgresDb,
    id: Uuid,
    invoice_id: &str,
) -> Result<(), BillingBatchError> {
    let result = sqlx::query(
        "UPDATE matter_billing_batch SET stripe_invoice_id=$2, updated_at=$3
         WHERE id=$1 AND stripe_account_id IS NOT NULL
           AND (stripe_invoice_id IS NULL OR stripe_invoice_id=$2)",
    )
    .bind(id)
    .bind(invoice_id)
    .bind(chrono::Utc::now())
    .execute(&pg.0)
    .await?;
    if result.rows_affected() != 1 {
        return Err(BillingBatchError::NotFound);
    }
    Ok(())
}

/// Reserve the batch's rows and persist its intent in ONE transaction — the
/// other order (reserve, then insert) can crash in between and strand
/// reserved work with no batch to resume it.
pub async fn insert_with_reservations(
    pg: &PostgresDb,
    batch: &MatterBillingBatch,
    expected_billed_fee_cents: Option<i64>,
    operating: Option<&OperatingApproval<'_>>,
) -> Result<MatterBillingBatch, BillingBatchError> {
    if batch.total_cents <= 0 {
        return Err(BillingBatchError::Invalid("total"));
    }
    if batch.status != "pending" {
        return Err(BillingBatchError::Invalid("status"));
    }
    let mut tx = pg.0.begin().await?;
    // Serialize even fee-only batches, which have no work rows to lock.
    // Recheck under this lock: an earlier request may have completed since
    // the caller composed its invoice.
    sqlx::query("SELECT id FROM project WHERE id=$1 FOR UPDATE")
        .bind(batch.project_id)
        .fetch_one(&mut *tx)
        .await?;
    if let Some(expected) = expected_billed_fee_cents {
        let billed: i64 = sqlx::query_scalar(BILLED_FLAT_FEE_SQL)
            .bind(batch.project_id)
            .fetch_one(&mut *tx)
            .await?;
        if billed != expected {
            return Err(BillingBatchError::FlatFeeAlreadyBilled);
        }
    }
    if !batch.entry_ids.is_empty() {
        crate::time_entries::reserve_in_tx(&mut tx, &batch.entry_ids, batch.actor_id)
            .await
            .map_err(BillingBatchError::from)?;
    }
    if !batch.cost_ids.is_empty() {
        crate::project_costs::reserve_in_tx(&mut tx, &batch.cost_ids, batch.actor_id)
            .await
            .map_err(BillingBatchError::from)?;
    }
    let mut batch = batch.clone();
    if let Some(approval) = operating {
        // The approval and the batch it is for commit together (ENG-1343).
        let recorded = crate::invoice_destinations::record_in_tx(
            &mut tx,
            approval.firm_id,
            batch.project_id,
            batch.actor_id,
            approval.reason,
            approval.preview_digest,
        )
        .await
        .map_err(|error| match error {
            crate::invoice_destinations::DestinationError::Database(error) => {
                BillingBatchError::Database(error)
            }
            _ => BillingBatchError::Invalid("operating approval"),
        })?;
        batch.destination_approval_id = Some(recorded.id);
    }
    let batch = insert_in_tx(&mut tx, &batch).await?;
    tx.commit().await?;
    Ok(batch)
}

/// A lawyer's approval to collect one batch into Operating, recorded with
/// the batch it is for.
pub struct OperatingApproval<'a> {
    pub firm_id: Uuid,
    pub reason: &'a str,
    pub preview_digest: &'a str,
}

/// Link a batch to the Matter Invoice its draft became and complete it.
///
/// # Errors
/// [`BillingBatchError::NotFound`] for an unknown batch.
pub async fn settle(
    pg: &PostgresDb,
    id: Uuid,
    invoice: Uuid,
) -> Result<MatterBillingBatch, BillingBatchError> {
    let result = sqlx::query(
        "UPDATE matter_billing_batch SET matter_invoice_id=$2, updated_at=now()
         WHERE id=$1 AND (matter_invoice_id IS NULL OR matter_invoice_id=$2)",
    )
    .bind(id)
    .bind(invoice)
    .execute(&pg.0)
    .await?;
    if result.rows_affected() != 1 {
        return Err(BillingBatchError::NotFound);
    }
    complete(pg, id).await
}

const BILLED_FLAT_FEE_SQL: &str =
    "SELECT COALESCE(SUM(flat_fee_cents),0)::bigint FROM matter_billing_batch \
     WHERE project_id=$1 AND status='completed'";

/// The portions of the agreed flat fee already charged by completed batches.
/// An amended fee bills only the difference from this total.
pub async fn flat_fee_billed_cents(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<i64, BillingBatchError> {
    Ok(sqlx::query_scalar(BILLED_FLAT_FEE_SQL)
        .bind(project_id)
        .fetch_one(&pg.0)
        .await?)
}

/// Read an exact billing intent within its owning Project.
pub async fn by_id_for_project(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
) -> Result<Option<MatterBillingBatch>, BillingBatchError> {
    let row = sqlx::query("SELECT * FROM matter_billing_batch WHERE project_id=$1 AND id=$2")
        .bind(project)
        .bind(id)
        .fetch_optional(&pg.0)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// The matter's open invoice intent, if any — the batch a retry resumes.
pub async fn pending_for_project(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Option<MatterBillingBatch>, BillingBatchError> {
    let row = sqlx::query(
        "SELECT * FROM matter_billing_batch WHERE project_id=$1 AND status='pending' \
         ORDER BY inserted_at DESC, id LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&pg.0)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Complete a batch: its Stripe draft exists, its Matter Invoice is
/// recorded, and its rows are invoiced. The next generation composes a new
/// batch.
pub async fn complete(pg: &PostgresDb, id: Uuid) -> Result<MatterBillingBatch, BillingBatchError> {
    let mut tx = pg.0.begin().await?;
    // Completion releases the pending unique index, so it participates in
    // the same matter lock as insertion. Otherwise a stale fee composition
    // could recheck before completion and insert just after it.
    sqlx::query(
        "SELECT project.id FROM project JOIN matter_billing_batch batch \
         ON batch.project_id=project.id WHERE batch.id=$1 FOR UPDATE OF project",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(BillingBatchError::NotFound)?;
    let row = sqlx::query(
        "UPDATE matter_billing_batch SET status='completed',updated_at=$2 \
         WHERE id=$1 RETURNING *",
    )
    .bind(id)
    .bind(chrono::Utc::now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(BillingBatchError::NotFound)?;
    tx.commit().await?;
    from_row(&row).map_err(BillingBatchError::Database)
}

/// The currency a generated matter invoice bills in — the deployment's
/// receivables currency. An unbilled cost in any other currency refuses the
/// generation before anything is raised, and the compose preview refuses it
/// just as early, with the same sentence.
pub const INVOICE_CURRENCY: &str = "USD";

/// The reviewed compose, fingerprinted. The confirm step carries this digest,
/// and the generation command verifies it against a fresh compose before
/// anything is raised — a preview that changed re-opens the review instead of
/// billing charges nobody saw. Inputs are the effective compose sets: the
/// remaining fee, the covered-time-filtered entries, and the confirmed
/// unbilled costs, including the amount, payee, wording, and cost date.
#[must_use]
pub fn preview_digest(
    entries: &[crate::time_entries::TimeEntry],
    costs: &[crate::project_costs::ProjectCost],
    flat_fee_cents: Option<i64>,
) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let mut canonical = String::new();
    if let Some(fee) = flat_fee_cents {
        let _ = write!(canonical, "fee:{fee};");
    }
    // Length-prefix free text so punctuation cannot move a field boundary.
    for entry in entries {
        let _ = write!(
            canonical,
            "t:{};{};{};{};{}:{};",
            entry.id,
            entry.minutes,
            entry.rate_cents_per_hour,
            entry.performed_on,
            entry.description.len(),
            entry.description
        );
    }
    for cost in costs {
        let _ = write!(
            canonical,
            "c:{};{};{};{}:{};{}:{};",
            cost.id,
            cost.amount_cents,
            cost.occurred_on,
            cost.description.len(),
            cost.description,
            cost.payee.len(),
            cost.payee
        );
    }
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Extend the review digest with the Stripe destination that the lawyer saw.
#[must_use]
pub fn invoice_destination_digest(
    mut digest: String,
    stripe_iolta: Option<bool>,
    firm_id: Option<Uuid>,
) -> String {
    use std::fmt::Write as _;
    if let (Some(iolta), Some(firm_id)) = (stripe_iolta, firm_id) {
        let _ = write!(digest, "/stripe/{firm_id}/{iolta}");
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::preview_digest;
    use crate::project_costs::ProjectCost;
    use crate::time_entries::{BillingStatus, TimeEntry, TimeEntrySource};

    fn an_entry(minutes: i32, description: &str) -> TimeEntry {
        TimeEntry {
            id: uuid::Uuid::nil(),
            project_id: uuid::Uuid::nil(),
            attorney_id: uuid::Uuid::nil(),
            performed_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 4).unwrap_or_default(),
            minutes,
            description: description.to_string(),
            billable: true,
            rate_cents_per_hour: 25_000,
            source: TimeEntrySource::Timer,
            billing_status: BillingStatus::Unbilled,
            stage: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            activity: None,
        }
    }

    fn a_cost(amount_cents: i64, description: &str) -> ProjectCost {
        ProjectCost {
            id: uuid::Uuid::nil(),
            project_id: uuid::Uuid::nil(),
            occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 4).unwrap_or_default(),
            payee: "Hamilton County".to_string(),
            description: description.to_string(),
            amount_cents,
            currency: "USD".to_string(),
            amount_status: "confirmed".to_string(),
            billing_status: "unbilled".to_string(),
            receipt_document_id: uuid::Uuid::nil(),
            source_reference: None,
            matter_invoice_id: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_digest_is_stable_for_identical_composes_and_sensitive_to_inputs() {
        let entries = [an_entry(90, "Drafted the motion to compel")];
        let costs = [a_cost(12_000, "Filing fee")];
        let composed = || preview_digest(&entries, &costs, Some(48_000));
        assert_eq!(composed(), composed(), "identical composes share a digest");

        // A different minute count, description, fee remainder, or cost
        // amount is a different review — every one of them moves the digest.
        let longer = [an_entry(120, "Drafted the motion to compel")];
        assert_ne!(preview_digest(&longer, &costs, Some(48_000)), composed());

        let renamed = [an_entry(90, "Drafted the motion to dismiss")];
        assert_ne!(preview_digest(&renamed, &costs, Some(48_000)), composed());

        let mut rescheduled = entries.clone();
        rescheduled[0].performed_on = "2026-11-05".parse().unwrap();
        assert_ne!(
            preview_digest(&rescheduled, &costs, Some(48_000)),
            composed()
        );

        let cheaper = [a_cost(11_000, "Filing fee")];
        assert_ne!(preview_digest(&entries, &cheaper, Some(48_000)), composed());

        let mut redirected = costs.clone();
        redirected[0].payee = "Synthetic County Clerk".to_string();
        assert_ne!(
            preview_digest(&entries, &redirected, Some(48_000)),
            composed()
        );

        let mut redated = costs.clone();
        redated[0].occurred_on = "2026-11-05".parse().unwrap();
        assert_ne!(preview_digest(&entries, &redated, Some(48_000)), composed());

        assert_ne!(preview_digest(&entries, &costs, Some(47_000)), composed());
        assert_ne!(preview_digest(&entries, &costs, None), composed());
    }

    #[test]
    fn the_stripe_destination_extends_the_digest_only_when_it_is_fully_known() {
        use super::invoice_destination_digest as extend;
        let firm = uuid::Uuid::from_u128(7);
        assert_eq!(extend("abc".into(), None, Some(firm)), "abc");
        assert_eq!(extend("abc".into(), Some(true), None), "abc");
        assert_eq!(
            extend("abc".into(), Some(true), Some(firm)),
            format!("abc/stripe/{firm}/true")
        );
    }

    #[tokio::test]
    async fn only_the_contingency_term_in_force_reserves_fees_for_recovery() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (firm, author) = crate::test_support::seed_firm_with_new_brand(&db, "synthetic-batches").await;
            let project = crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Recovery")
                .await
                .id;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let on = |date: &str| date.parse::<chrono::NaiveDate>().unwrap();
            assert!(!super::costs_only(&pg, project, on("2026-11-04")).await.unwrap());
            for (effective_on, rate) in [("2026-11-01", None), ("2026-12-01", Some(25_000))] {
                sqlx::query(
                    "INSERT INTO contingency_term (project_id, effective_on, costs_deducted, rate_cents_per_hour,
                     fee_agreement_notation_id, author_person_id) VALUES ($1,$2,'after_fee',$3,$4,$5)",
                )
                .bind(project)
                .bind(on(effective_on))
                .bind(rate)
                .bind(uuid::Uuid::now_v7())
                .bind(author)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            assert!(!super::costs_only(&pg, project, on("2026-10-31")).await.unwrap());
            assert!(super::costs_only(&pg, project, on("2026-11-04")).await.unwrap());
            // The later hybrid term permits hourly billing again.
            assert!(!super::costs_only(&pg, project, on("2026-12-04")).await.unwrap());
            let unknown = super::by_id_for_project(&pg, project, uuid::Uuid::now_v7()).await;
            assert_eq!(unknown.unwrap(), None);
        })
        .await;
    }

    #[test]
    fn cost_review_distinguishes_delimiters_inside_description_and_payee() {
        let first = [a_cost(40_200, "Filing fee;County")];
        let mut second = [a_cost(40_200, "Filing fee")];
        second[0].payee = format!("County;{}", first[0].payee);
        assert_ne!(
            preview_digest(&[], &first, None),
            preview_digest(&[], &second, None)
        );
    }
}
