//! Attributed attorney time on a matter, stored relationally in PostgreSQL.
//!
//! A Time Entry records work one Person performed on a Project — billable or
//! non-billable, logged by hand or captured by a Timer (`crate::timers`) —
//! together with the hourly rate snapshotted at creation,
//! so a later fee-structure edit can never reprice captured work (the
//! `notation_meter_entry` precedent). Minutes are integers and money is
//! integer cents, never floats. A Time Entry is work done and priced; a
//! Project Task (`crate::tasks`) is work still to do. See
//! `docs/glossary/time-entry.md`.
//!
//! The model follows the `project_costs.rs` pattern: PostgreSQL-native, typed
//! errors, and an event-sourced audit trail whose writes the database itself
//! enforces (a mutation without an actor and event kind is refused; events
//! are immutable; rows are retained — a write-off, never a delete).
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Transaction};
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// One day of work, in whole minutes — the single-entry ceiling. A Timer
/// left running past it is refused at stop; discard it or log by hand.
pub const MAX_MINUTES_PER_DAY: i32 = 1_440;

#[derive(Debug, thiserror::Error)]
pub enum TimeEntryError {
    #[error("invalid Time Entry: {0}")]
    Invalid(&'static str),
    #[error("the attorney must be a participant on the Project")]
    NotParticipant,
    #[error("the entries are already invoiced under a different Matter Invoice")]
    Conflict,
    #[error("Time Entry was not found")]
    NotFound,
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("PostgreSQL is unavailable")]
    Postgres(#[from] crate::postgres::PostgresError),
}

/// Where a Time Entry came from: captured by a durable Timer or logged by
/// hand. Stored as its word; the distinction never changes the math.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeEntrySource {
    Timer,
    Manual,
    Jujutsu,
}

impl TimeEntrySource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Manual => "manual",
            Self::Jujutsu => "jujutsu",
        }
    }
}

/// What an entry owes: nothing yet, a Matter Invoice, or a deliberate write-off
/// that keeps its reason. The database enforces the evidence columns agree
/// with the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BillingStatus {
    Unbilled,
    /// Drawn into a pending billing batch: not yet invoiced, but no longer
    /// free to write off — the batch's provider call bills it or the batch
    /// releases it back here.
    Reserved,
    /// Billed on the Matter Invoice with this ledger id.
    Invoiced {
        invoice_id: Uuid,
    },
    WrittenOff {
        reason: String,
    },
}

impl BillingStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Unbilled => "unbilled",
            Self::Reserved => "reserved",
            Self::Invoiced { .. } => "invoiced",
            Self::WrittenOff { .. } => "written_off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeEntry {
    pub id: Uuid,
    pub project_id: Uuid,
    pub attorney_id: Uuid,
    pub performed_on: NaiveDate,
    pub minutes: i32,
    pub description: String,
    /// The kind of work (Research, Drafting, …), apart from the description the client sees.
    #[serde(default)]
    pub activity: Option<String>,
    pub billable: bool,
    /// Snapshotted from the attorney's fee structure at creation; a later
    /// rate edit never reprices this row.
    pub rate_cents_per_hour: i32,
    pub source: TimeEntrySource,
    pub billing_status: BillingStatus,
    /// Which step the minutes belong to, from the Firm's own Case Stage
    /// vocabulary (ENG-1269). Optional: a captured entry keeps its minutes
    /// while the nightly update nags for the missing stage, and a stage
    /// change is an audited reclassification, never a silent edit.
    pub stage: Option<Uuid>,
    pub inserted_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeEntryEvent {
    pub id: Uuid,
    pub actor_person_id: Uuid,
    pub event_kind: String,
    pub before_state: Option<serde_json::Value>,
    pub after_state: serde_json::Value,
    pub occurred_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTimeEntry {
    /// A participant on the same Project; refused otherwise.
    pub attorney_id: Uuid,
    pub performed_on: NaiveDate,
    /// Whole minutes of work, 1..=1440 — one day's work on one entry.
    pub minutes: i32,
    pub description: String,
    /// The kind of work, up to 40 characters; blank is none.
    #[serde(default)]
    pub activity: Option<String>,
    pub billable: bool,
    /// The snapshot: integer cents per hour, frozen at creation.
    pub rate_cents_per_hour: i32,
    pub source: TimeEntrySource,
}

/// An activity as stored: trimmed, blank as none, at most 40 characters (longer is cut at a character boundary).
#[must_use]
pub fn clean_activity(activity: Option<&str>) -> Option<String> {
    let activity = activity?.trim();
    (!activity.is_empty()).then(|| {
        activity
            .chars()
            .take(40)
            .collect::<String>()
            .trim_end()
            .to_owned()
    })
}

#[must_use]
pub fn entry_amount_cents(minutes: i32, rate_cents_per_hour: i32) -> i64 {
    // i32 * i32 fits i64 with room to spare; the fractional cent truncates so
    // the composed invoice sums the same per-entry amounts WIP shows.
    (i64::from(minutes) * i64::from(rate_cents_per_hour)) / 60
}

fn parse_source(raw: &str) -> Result<TimeEntrySource, TimeEntryError> {
    match raw {
        "timer" => Ok(TimeEntrySource::Timer),
        "jujutsu" => Ok(TimeEntrySource::Jujutsu),
        "manual" => Ok(TimeEntrySource::Manual),
        _ => Err(TimeEntryError::Invalid("source")),
    }
}

fn parse_billing_status(
    status: &str,
    invoice_id: Option<Uuid>,
    written_off_reason: Option<String>,
) -> Result<BillingStatus, TimeEntryError> {
    match status {
        "unbilled" => Ok(BillingStatus::Unbilled),
        "reserved" => {
            // Reserved rows carry no external ID and no write-off reason — the
            // status-evidence constraint holds the same line.
            if invoice_id.is_some() || written_off_reason.is_some() {
                return Err(TimeEntryError::Invalid("billing status"));
            }
            Ok(BillingStatus::Reserved)
        }
        "invoiced" => invoice_id
            .map(|invoice_id| BillingStatus::Invoiced { invoice_id })
            .ok_or(TimeEntryError::Invalid("billing status")),
        "written_off" => written_off_reason
            .map(|reason| BillingStatus::WrittenOff { reason })
            .ok_or(TimeEntryError::Invalid("billing status")),
        _ => Err(TimeEntryError::Invalid("billing status")),
    }
}

fn from_row(row: &sqlx::postgres::PgRow) -> Result<TimeEntry, TimeEntryError> {
    let status: String = row.try_get("billing_status")?;
    let invoice_id: Option<Uuid> = row.try_get("matter_invoice_id")?;
    let written_off_reason: Option<String> = row.try_get("written_off_reason")?;
    Ok(TimeEntry {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        attorney_id: row.try_get("attorney_id")?,
        performed_on: row.try_get("performed_on")?,
        minutes: row.try_get("minutes")?,
        description: row.try_get("description")?,
        activity: row.try_get("activity")?,
        billable: row.try_get("billable")?,
        rate_cents_per_hour: row.try_get("rate_cents_per_hour")?,
        source: parse_source(&row.try_get::<String, _>("source")?)?,
        billing_status: parse_billing_status(&status, invoice_id, written_off_reason)?,
        stage: row.try_get("stage")?,
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn validate(input: &NewTimeEntry) -> Result<(), TimeEntryError> {
    if !minutes_allowed(input.minutes, input.billable) {
        return Err(TimeEntryError::Invalid("minutes"));
    }
    if input.description.trim().is_empty() || input.description.trim().len() > 2000 {
        return Err(TimeEntryError::Invalid("description"));
    }
    if input.rate_cents_per_hour < 0 {
        return Err(TimeEntryError::Invalid("rate"));
    }
    Ok(())
}

/// Up to a day of time; 0 only for no-charge time, which notes the work without billing it.
#[must_use]
pub const fn minutes_allowed(minutes: i32, billable: bool) -> bool {
    minutes <= MAX_MINUTES_PER_DAY && (minutes >= 1 || (minutes == 0 && !billable))
}

async fn set_audit_context(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    actor_id: Uuid,
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config('navigator.time_entry_actor',$1,true), \
         set_config('navigator.time_entry_event_kind',$2,true)",
    )
    .bind(actor_id.to_string())
    .bind(kind)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The assignee must already hold a participation row on the Project. The
/// composite foreign key refuses an outsider at the database too; this check
/// gives the caller a typed denial instead of a constraint violation.
async fn require_participant(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    person_id: Uuid,
) -> Result<(), TimeEntryError> {
    sqlx::query("SELECT id FROM person_project_role WHERE project_id=$1 AND person_id=$2")
        .bind(project_id)
        .bind(person_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(TimeEntryError::NotParticipant)?;
    Ok(())
}

/// Insert one entry inside a caller's transaction, starting `unbilled`, and
/// write its `created` audit event. Callers that already hold a transaction
/// (the Timer's atomic stop) compose this so the entry and their own writes
/// commit together. The participation check is the caller's: `create` makes
/// it typed, and a Timer row already carries the composite foreign key.
pub(crate) async fn create_in_transaction(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewTimeEntry,
) -> Result<Uuid, TimeEntryError> {
    insert_time_entry(tx, project_id, actor_id, input, None, None).await
}

async fn insert_time_entry(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewTimeEntry,
    request_id: Option<Uuid>,
    rate_source: Option<&str>,
) -> Result<Uuid, TimeEntryError> {
    validate(input)?;
    let rate_source = match rate_source {
        Some(source) => Some(source.to_owned()),
        None => frozen_rate_source(tx, project_id, input).await?,
    };
    let id = Uuid::new_v4();
    set_audit_context(tx, actor_id, "created").await?;
    sqlx::query(
        "INSERT INTO time_entry(id,project_id,attorney_id,performed_on,minutes,description,billable,\
         rate_cents_per_hour,source,billing_status,inserted_at,updated_at,activity,request_id,rate_source) \
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'unbilled',$10,$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(project_id)
    .bind(input.attorney_id)
    .bind(input.performed_on)
    .bind(input.minutes)
    .bind(input.description.trim())
    .bind(input.billable)
    .bind(input.rate_cents_per_hour)
    .bind(input.source.as_str())
    .bind(Utc::now())
    .bind(clean_activity(input.activity.as_deref()))
    .bind(request_id)
    .bind(rate_source)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Which Attorney Rate scope priced the entry: `matter` or `firm` when the governing rate for the date of service is the
/// frozen rate and no contingency agreement sets the matter's hourly fee, `not_billable` for unpriced non-billable
/// time, and none when another rate (a legal plan claim or a contingency fee) priced it.
async fn frozen_rate_source(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    input: &NewTimeEntry,
) -> Result<Option<String>, TimeEntryError> {
    if !input.billable {
        return Ok((input.rate_cents_per_hour == 0).then(|| "not_billable".to_owned()));
    }
    attorney_rate_source(
        tx,
        project_id,
        input.attorney_id,
        input.performed_on,
        input.rate_cents_per_hour,
    )
    .await
}

async fn attorney_rate_source(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    attorney_id: Uuid,
    performed_on: NaiveDate,
    rate_cents_per_hour: i32,
) -> Result<Option<String>, TimeEntryError> {
    Ok(sqlx::query_scalar(
        "SELECT CASE WHEN rate.project_id IS NULL THEN 'firm' ELSE 'matter' END FROM (
             SELECT project_id, hourly_rate_cents FROM attorney_rate
             WHERE person_id=$2 AND (project_id=$1 OR project_id IS NULL) AND effective_on<=$3
             ORDER BY project_id NULLS LAST, effective_on DESC, inserted_at DESC LIMIT 1
         ) AS rate
         WHERE rate.hourly_rate_cents=$4
           AND NOT EXISTS (SELECT 1 FROM contingency_term WHERE project_id=$1 AND effective_on<=$3)",
    )
    .bind(project_id)
    .bind(attorney_id)
    .bind(performed_on)
    .bind(rate_cents_per_hour)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Log time on a Project. The Project must already be mirrored to PostgreSQL;
/// the row starts `unbilled` with its rate frozen.
pub async fn create(
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewTimeEntry,
) -> Result<TimeEntry, TimeEntryError> {
    let mut tx = pg.0.begin().await?;
    sqlx::query("SELECT id FROM project WHERE id=$1")
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(TimeEntryError::Invalid(
            "Project is not mirrored to PostgreSQL",
        ))?;
    require_participant(&mut tx, project_id, input.attorney_id).await?;
    let id = create_in_transaction(&mut tx, project_id, actor_id, input).await?;
    tx.commit().await?;
    fetch(pg, id).await
}

#[derive(Debug, Clone, Serialize)]
pub struct TimeEntryRate {
    pub rate_cents_per_hour: i32,
    pub source: &'static str,
}

/// Resolve a matter rate or an unambiguous single-Firm default. A global
/// default for a timekeeper associated with several Firms has no Firm owner.
pub async fn connector_rate(
    pg: &PostgresDb,
    firm: Uuid,
    project: Uuid,
    attorney: Uuid,
    performed_on: NaiveDate,
) -> Result<Option<TimeEntryRate>, TimeEntryError> {
    connector_rate_on(pg.pool(), firm, project, attorney, performed_on).await
}

async fn connector_rate_on<'c>(
    read: impl sqlx::Executor<'c, Database = sqlx::Postgres>,
    firm: Uuid,
    project: Uuid,
    attorney: Uuid,
    performed_on: NaiveDate,
) -> Result<Option<TimeEntryRate>, TimeEntryError> {
    let rate: Option<(i32, bool)> = sqlx::query_as(
        "SELECT rate.hourly_rate_cents, rate.project_id IS NOT NULL
         FROM attorney_rate AS rate
         JOIN project ON project.id = $2 AND project.firm_id = $1
         JOIN person_project_role AS member ON member.project_id = project.id AND member.person_id = $3
         WHERE rate.person_id = $3 AND rate.effective_on <= $4
           AND member.participation NOT IN ('client', 'counterparty') AND NOT member.is_client_dri
           AND (rate.project_id = project.id OR (rate.project_id IS NULL
              AND EXISTS (SELECT 1 FROM person_firm_role WHERE person_id = $3 AND firm_id = $1)
              AND NOT EXISTS (SELECT 1 FROM person_firm_role WHERE person_id = $3 AND firm_id <> $1)
              AND NOT EXISTS (SELECT 1 FROM person_project_role AS other
                  JOIN project AS other_project ON other_project.id = other.project_id
                  WHERE other.person_id = $3 AND other.participation NOT IN ('client', 'counterparty')
                     AND other_project.firm_id <> $1)))
         ORDER BY rate.project_id NULLS LAST, rate.effective_on DESC, rate.inserted_at DESC LIMIT 1",
    )
    .bind(firm)
    .bind(project)
    .bind(attorney)
    .bind(performed_on)
    .fetch_optional(read)
    .await?;
    Ok(rate.map(|(rate_cents_per_hour, matter)| TimeEntryRate {
        rate_cents_per_hour,
        source: if matter { "matter" } else { "firm" },
    }))
}

/// Capture the connector's request and rate source with the unbilled Time
/// Entry and its single creation event.
pub async fn create_connector_entry(
    pg: &PostgresDb,
    firm: Uuid,
    project: Uuid,
    actor: Uuid,
    request: Uuid,
    mut input: NewTimeEntry,
) -> Result<TimeEntry, TimeEntryError> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"navigator:time-request:v1");
    hash.update(actor.as_bytes());
    hash.update(request.as_bytes());
    let mut key = [0; 16];
    key.copy_from_slice(&hash.finalize()[..16]);
    key[6] = (key[6] & 0x0f) | 0x80;
    key[8] = (key[8] & 0x3f) | 0x80;
    let request = Uuid::from_bytes(key);

    let mut tx = pg.pool().begin().await?;
    sqlx::query("SELECT id FROM project WHERE id=$1 AND firm_id=$2 FOR UPDATE")
        .bind(project)
        .bind(firm)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(TimeEntryError::NotFound)?;
    require_participant(&mut tx, project, input.attorney_id).await?;
    if let Some(id) =
        sqlx::query_scalar("SELECT id FROM time_entry WHERE project_id=$1 AND request_id=$2")
            .bind(project)
            .bind(request)
            .fetch_optional(&mut *tx)
            .await?
    {
        tx.commit().await?;
        return fetch(pg, id).await;
    }
    let rate = if input.billable {
        connector_rate_on(
            &mut *tx,
            firm,
            project,
            input.attorney_id,
            input.performed_on,
        )
        .await?
        .ok_or(TimeEntryError::Invalid(
            "no unambiguous Attorney Rate covers the date of service",
        ))?
    } else {
        TimeEntryRate {
            rate_cents_per_hour: 0,
            source: "not_billable",
        }
    };
    input.rate_cents_per_hour = rate.rate_cents_per_hour;
    let id = insert_time_entry(
        &mut tx,
        project,
        actor,
        &input,
        Some(request),
        Some(rate.source),
    )
    .await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// Read frozen rate provenance where it was recorded, without inferring a
/// source from later Attorney Rates.
pub async fn recorded_rate_sources(
    pg: &PostgresDb,
    project: Uuid,
) -> Result<std::collections::HashMap<Uuid, String>, TimeEntryError> {
    Ok(sqlx::query_as("SELECT id, rate_source FROM time_entry WHERE project_id=$1 AND rate_source IS NOT NULL AND billing_status<>'deleted'")
        .bind(project)
        .fetch_all(pg.pool())
        .await?
        .into_iter()
        .collect())
}

/// Flip unbilled entries to `invoiced` under one Matter Invoice. Replaying
/// the same call is a no-op — an entry already invoiced under the same id is
/// left alone — so a retried generation cannot double-mark; the same entries
/// under a different invoice id is a `Conflict`. Returns every entry named,
/// in the order given.
pub async fn mark_invoiced(
    pg: &PostgresDb,
    entry_ids: &[Uuid],
    actor_id: Uuid,
    invoice_id: Uuid,
    allow_reserved: bool,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    if entry_ids.is_empty() {
        return Err(TimeEntryError::Invalid("entries"));
    }
    let mut tx = pg.0.begin().await?;
    let invoice: Option<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT project_id,status,COALESCE(composition->'advance' = 'true'::jsonb,false)
         FROM matter_invoice WHERE id=$1 FOR SHARE",
    )
    .bind(invoice_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((invoice_project, invoice_status, advance)) = invoice else {
        return Err(TimeEntryError::Invalid("no such Matter Invoice"));
    };
    if advance {
        return Err(TimeEntryError::Invalid(
            "an advance deposit cannot invoice time",
        ));
    }
    if invoice_status == "void" {
        return Err(TimeEntryError::Invalid("the invoice is void"));
    }
    if !allow_reserved && !matches!(invoice_status.as_str(), "sent" | "paid") {
        return Err(TimeEntryError::Invalid("select an issued invoice"));
    }
    let before = sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE id = ANY($1) AND billing_status<>'deleted' \
         ORDER BY performed_on, id FOR UPDATE",
    )
    .bind(entry_ids)
    .fetch_all(&mut *tx)
    .await?;
    if before.len() != entry_ids.len() {
        return Err(TimeEntryError::NotFound);
    }
    refuse_claim_time(&mut tx, entry_ids).await?;
    let rows = before.iter().map(from_row).collect::<Result<Vec<_>, _>>()?;
    if rows.iter().any(|entry| entry.project_id != invoice_project) {
        return Err(TimeEntryError::Invalid(
            "invoice belongs to another Project",
        ));
    }
    for entry in &rows {
        if !entry.billable {
            return Err(TimeEntryError::Invalid("entry is not billable"));
        }
        match &entry.billing_status {
            // Unbilled: nothing to check yet.
            BillingStatus::Unbilled => {}
            // Reserved by the batch now completing: the mark closes it — but
            // only the owning batch may close it. A manual link cannot pull
            // a reserved entry out from under a pending invoice intent.
            BillingStatus::Reserved => {
                if !allow_reserved {
                    return Err(TimeEntryError::Conflict);
                }
            }
            // Already invoiced under the same invoice id: the replay no-op.
            BillingStatus::Invoiced { invoice_id: id } if *id == invoice_id => {}
            // Invoiced under a different invoice, or written off: the caller
            // is composing a different batch than the one that marked these.
            BillingStatus::Invoiced { .. } => return Err(TimeEntryError::Conflict),
            BillingStatus::WrittenOff { .. } => {
                return Err(TimeEntryError::Invalid("entry is already resolved"));
            }
        }
    }
    let markable = rows
        .iter()
        .filter(|entry| {
            matches!(
                entry.billing_status,
                BillingStatus::Unbilled | BillingStatus::Reserved
            )
        })
        .count();
    if markable > 0 {
        set_audit_context(&mut tx, actor_id, "invoiced").await?;
        sqlx::query(
            "UPDATE time_entry SET billing_status='invoiced',matter_invoice_id=$2,updated_at=$3 \
             WHERE id = ANY($1) AND billing_status IN ('unbilled','reserved')",
        )
        .bind(entry_ids)
        .bind(invoice_id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let mut entries = Vec::with_capacity(entry_ids.len());
    for entry_id in entry_ids {
        entries.push(fetch(pg, *entry_id).await?);
    }
    Ok(entries)
}

/// Resolve an unbilled entry as a deliberate write-off, retaining the reason.
pub async fn write_off(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    reason: &str,
) -> Result<TimeEntry, TimeEntryError> {
    if reason.trim().is_empty() || reason.trim().len() > 1000 {
        return Err(TimeEntryError::Invalid("write-off reason"));
    }
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.billing_status.as_str() != "unbilled" {
        return Err(TimeEntryError::Invalid("entry is already resolved"));
    }
    set_audit_context(&mut tx, actor_id, "written_off").await?;
    sqlx::query(
        "UPDATE time_entry SET billing_status='written_off',written_off_reason=$2,updated_at=$3 \
         WHERE id=$1",
    )
    .bind(id)
    .bind(reason.trim())
    .bind(Utc::now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// A lawyer's correction to an entry before it is invoiced: the date, the minutes, the description, the activity and
/// whether it bills. Everything else (matter, attorney, source, stage, status) stays; the database refuses otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TimeEntryEdit {
    pub performed_on: NaiveDate,
    pub minutes: i32,
    pub description: String,
    pub activity: Option<String>,
    pub billable: bool,
    /// The rate an entry takes when it turns billable (it keeps its saved rate otherwise). Ignored unless the edit
    /// turns a non-billable entry billable.
    pub rate_when_newly_billable: Option<i32>,
}

/// Edit an unbilled entry, journaled as an `edited` event with the whole before and after state. An entry drawn into a
/// billing batch, invoiced or written off is refused, and so is an edit that changes nothing.
///
/// # Errors
///
/// [`TimeEntryError::Invalid`] for out-of-range minutes, a blank description, a resolved entry, an edit that changes
/// nothing, or an entry turned billable with no rate; [`TimeEntryError::NotFound`] when there is no such entry.
pub async fn edit(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    change: &TimeEntryEdit,
) -> Result<TimeEntry, TimeEntryError> {
    if !minutes_allowed(change.minutes, change.billable) {
        return Err(TimeEntryError::Invalid("minutes"));
    }
    let description = change.description.trim();
    if description.is_empty() || description.len() > 2000 {
        return Err(TimeEntryError::Invalid("description"));
    }
    let activity = clean_activity(change.activity.as_deref());
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.billing_status != BillingStatus::Unbilled {
        return Err(TimeEntryError::Invalid("entry is no longer editable"));
    }
    let newly_billable = change.billable && !before.billable;
    let rate = if newly_billable {
        match change.rate_when_newly_billable {
            Some(rate) if rate >= 0 => rate,
            _ => return Err(TimeEntryError::Invalid("rate")),
        }
    } else {
        before.rate_cents_per_hour
    };
    if before.performed_on == change.performed_on
        && before.minutes == change.minutes
        && before.description == description
        && before.activity == activity
        && before.billable == change.billable
    {
        return Err(TimeEntryError::Invalid("nothing changed"));
    }
    let rate_source = if newly_billable {
        attorney_rate_source(
            &mut tx,
            before.project_id,
            before.attorney_id,
            change.performed_on,
            rate,
        )
        .await?
    } else {
        sqlx::query_scalar("SELECT rate_source FROM time_entry WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
    };
    set_audit_context(&mut tx, actor_id, "edited").await?;
    sqlx::query(
        "UPDATE time_entry SET performed_on=$2,minutes=$3,description=$4,activity=$5,billable=$6,\
         rate_cents_per_hour=$7,updated_at=$8,rate_source=$9 WHERE id=$1",
    )
    .bind(id)
    .bind(change.performed_on)
    .bind(change.minutes)
    .bind(description)
    .bind(activity)
    .bind(change.billable)
    .bind(rate)
    .bind(Utc::now())
    .bind(rate_source)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    fetch(pg, id).await
}

/// Delete an unbilled entry a lawyer recorded by mistake. The row stays, marked deleted, with a `deleted` event holding
/// its whole state, and every read leaves it out. Time drawn into a billing batch, invoiced or written off is never
/// deleted; the database refuses it too.
///
/// # Errors
///
/// [`TimeEntryError::Invalid`] for an entry that is no longer unbilled; [`TimeEntryError::NotFound`] when there is no
/// such entry or it is already deleted.
pub async fn delete(pg: &PostgresDb, id: Uuid, actor_id: Uuid) -> Result<(), TimeEntryError> {
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.billing_status != BillingStatus::Unbilled {
        return Err(TimeEntryError::Invalid("entry is no longer deletable"));
    }
    refuse_claim_time(&mut tx, &[id]).await?;
    set_audit_context(&mut tx, actor_id, "deleted").await?;
    sqlx::query("UPDATE time_entry SET billing_status='deleted',updated_at=$2 WHERE id=$1")
        .bind(id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Draw unbilled entries into a pending billing batch: Unbilled → Reserved,
/// all-or-nothing. A reserved entry cannot be written off — the batch's
/// provider call bills it, or the batch releases it back here.
pub async fn reserve(
    pg: &PostgresDb,
    entry_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    if entry_ids.is_empty() {
        return Err(TimeEntryError::Invalid("entries"));
    }
    let mut tx = pg.0.begin().await?;
    reserve_in_tx(&mut tx, entry_ids, actor_id).await?;
    tx.commit().await?;
    let mut entries = Vec::with_capacity(entry_ids.len());
    for entry_id in entry_ids {
        entries.push(fetch(pg, *entry_id).await?);
    }
    Ok(entries)
}

/// The reservation transition inside a caller's transaction — the billing
/// batch reserves its rows and persists its intent atomically, so a crash
/// between the two cannot strand reserved work without a batch to resume.
pub(crate) async fn reserve_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    entry_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<(), TimeEntryError> {
    let before = sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE id = ANY($1) AND billing_status<>'deleted' \
         ORDER BY performed_on, id FOR UPDATE",
    )
    .bind(entry_ids)
    .fetch_all(&mut **tx)
    .await?;
    if before.len() != entry_ids.len() {
        return Err(TimeEntryError::NotFound);
    }
    refuse_claim_time(tx, entry_ids).await?;
    let rows = before.iter().map(from_row).collect::<Result<Vec<_>, _>>()?;
    for entry in &rows {
        // Reserved (already drawn by a live batch) or resolved work: the
        // caller is composing a different batch than the one that took it.
        if !matches!(entry.billing_status, BillingStatus::Unbilled) {
            return Err(TimeEntryError::Conflict);
        }
    }
    set_audit_context(&mut *tx, actor_id, "reserved").await?;
    sqlx::query(
        "UPDATE time_entry SET billing_status='reserved',updated_at=$2 \
         WHERE id = ANY($1) AND billing_status='unbilled'",
    )
    .bind(entry_ids)
    .bind(Utc::now())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Invoice writers call this after locking their Time Entries.
async fn refuse_claim_time(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    entry_ids: &[Uuid],
) -> Result<(), TimeEntryError> {
    let allocated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM time_entry t JOIN legal_plan_claim c ON c.project_id=t.project_id
         WHERE t.id=ANY($1) AND (c.state->'work'->'time_entry_ids') ? t.id::text)",
    ).bind(entry_ids).fetch_one(&mut **tx).await?;
    if allocated {
        return Err(TimeEntryError::Invalid(
            "time is allocated to a legal plan claim",
        ));
    }
    Ok(())
}

/// Release reserved entries back to Unbilled — a batch abandoned before the
/// provider committed. Only Reserved rows move, so the release is safe to
/// repeat; anything already invoiced or written off stays as it is.
pub async fn unreserve(
    pg: &PostgresDb,
    entry_ids: &[Uuid],
    actor_id: Uuid,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    if entry_ids.is_empty() {
        return Err(TimeEntryError::Invalid("entries"));
    }
    let mut tx = pg.0.begin().await?;
    set_audit_context(&mut tx, actor_id, "unreserved").await?;
    sqlx::query(
        "UPDATE time_entry SET billing_status='unbilled',updated_at=$2 \
         WHERE id = ANY($1) AND billing_status='reserved'",
    )
    .bind(entry_ids)
    .bind(Utc::now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut entries = Vec::with_capacity(entry_ids.len());
    for entry_id in entry_ids {
        entries.push(fetch(pg, *entry_id).await?);
    }
    Ok(entries)
}

/// A Project's unbilled billable time — what an invoice would draw from,
/// oldest work first.
/// The matter's billable work in progress: unbilled entries plus entries
/// drawn into a pending batch. Reserved work carries no invoice yet, so it
/// stays part of the matter's WIP until an invoice holds it.
pub async fn wip_billable(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry t \
         WHERE project_id=$1 AND billable AND billing_status IN ('unbilled','reserved') \
         AND NOT EXISTS (SELECT 1 FROM legal_plan_claim c WHERE c.project_id=t.project_id \
             AND (c.state->'work'->'time_entry_ids') ? t.id::text) \
         ORDER BY performed_on, id",
    )
    .bind(project_id)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// Direct-client time still in Work In Progress across the authorized matters.
pub async fn wip_totals(
    pg: &PostgresDb,
    projects: &[Uuid],
) -> Result<Vec<(Uuid, i64)>, TimeEntryError> {
    Ok(sqlx::query_as(
        "SELECT t.project_id, sum(t.minutes::bigint * t.rate_cents_per_hour / 60)::bigint
         FROM time_entry t
         WHERE t.project_id=ANY($1) AND t.billable AND t.billing_status IN ('unbilled','reserved')
         AND NOT EXISTS (SELECT 1 FROM legal_plan_claim c WHERE c.project_id=t.project_id
             AND (c.state->'work'->'time_entry_ids') ? t.id::text)
         GROUP BY t.project_id",
    )
    .bind(projects)
    .fetch_all(&pg.0)
    .await?)
}

pub async fn unbilled_billable(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry t \
         WHERE project_id=$1 AND billable AND billing_status='unbilled' \
         AND NOT EXISTS (SELECT 1 FROM legal_plan_claim c WHERE c.project_id=t.project_id \
             AND (c.state->'work'->'time_entry_ids') ? t.id::text) \
         ORDER BY performed_on, id",
    )
    .bind(project_id)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// A Project's entries, newest work first.
pub async fn list_for_project(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE project_id=$1 AND billing_status<>'deleted' \
         ORDER BY performed_on DESC, id",
    )
    .bind(project_id)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// The reviewer and attorneys with recorded work on their visible Projects.
pub async fn project_timekeepers(
    pg: &PostgresDb,
    projects: &[Uuid],
    reviewer: Uuid,
) -> Result<Vec<(Uuid, String)>, TimeEntryError> {
    Ok(sqlx::query_as(
        "SELECT id, name FROM person WHERE id=$1 OR id IN
         (SELECT attorney_id FROM time_entry WHERE project_id = ANY($2) AND billing_status<>'deleted')
         ORDER BY name, id",
    )
    .bind(reviewer)
    .bind(projects)
    .fetch_all(&pg.0)
    .await?)
}

/// A day's ledger across the Projects already scoped to the reviewing lawyer.
pub async fn for_project_day(
    pg: &PostgresDb,
    projects: &[Uuid],
    day: NaiveDate,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    let mut rows = for_project_period(pg, projects, day, day).await?;
    rows.sort_unstable_by_key(|row| (row.inserted_at, row.id));
    Ok(rows)
}

/// The ledger for an inclusive date range on Projects the caller has scoped.
pub async fn for_project_period(
    pg: &PostgresDb,
    projects: &[Uuid],
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE project_id = ANY($1) AND performed_on BETWEEN $2 AND $3 \
         AND billing_status<>'deleted' \
         ORDER BY performed_on DESC, inserted_at DESC, id",
    )
    .bind(projects)
    .bind(start)
    .bind(end)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub(crate) async fn for_billing(
    connection: &mut sqlx::PgConnection,
    project_id: Uuid,
    attorney_id: Option<Uuid>,
    on: NaiveDate,
) -> Result<Vec<TimeEntry>, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry
         WHERE project_id=$1 AND ($2::uuid IS NULL OR attorney_id=$2)
         AND billing_status<>'deleted' AND performed_on<=$3 ORDER BY performed_on DESC,id",
    )
    .bind(project_id)
    .bind(attorney_id)
    .bind(on)
    .fetch_all(connection)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// Reclassify one entry's stage (ENG-1269). The stage must come from the
/// matter Firm's own Case Stage vocabulary — checked here for a typed
/// denial, and again by the database trigger for any writer that skips this
/// accessor. The change journals a `stage_changed` audit event through the
/// entry's existing audit path; replaying the same stage changes nothing
/// and journals nothing.
///
/// # Errors
///
/// [`TimeEntryError::NotFound`] for an unknown entry,
/// [`TimeEntryError::Invalid`] for a stage outside the Project Firm's
/// vocabulary, and [`TimeEntryError::Database`] on a database failure.
pub async fn set_stage(
    pg: &PostgresDb,
    entry_id: Uuid,
    actor_id: Uuid,
    stage: Option<Uuid>,
) -> Result<TimeEntry, TimeEntryError> {
    let mut tx = pg.0.begin().await?;
    let entry = fetch_for_update(&mut tx, entry_id).await?;
    if entry.stage == stage {
        // Nothing changes, so the audit trigger would refuse the no-op
        // event; return the entry as it stands.
        return Ok(entry);
    }
    if let Some(stage_id) = stage {
        let in_firm: Option<Uuid> = sqlx::query_scalar(
            "SELECT s.id FROM stage_definition s \
             JOIN project p ON p.id = $1 \
             WHERE s.id = $2 AND s.firm_id = p.firm_id",
        )
        .bind(entry.project_id)
        .bind(stage_id)
        .fetch_optional(&mut *tx)
        .await?;
        if in_firm.is_none() {
            return Err(TimeEntryError::Invalid("stage"));
        }
    }
    set_audit_context(&mut tx, actor_id, "stage_changed").await?;
    sqlx::query("UPDATE time_entry SET stage=$2, updated_at=$3 WHERE id=$1")
        .bind(entry_id)
        .bind(stage)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    fetch(pg, entry_id).await
}

pub async fn find_by_id(pg: &PostgresDb, id: Uuid) -> Result<TimeEntry, TimeEntryError> {
    fetch(pg, id).await
}

/// Read the immutable audit history of one Time Entry.
pub async fn list_events(pg: &PostgresDb, id: Uuid) -> Result<Vec<TimeEntryEvent>, TimeEntryError> {
    let rows = sqlx::query(
        "SELECT id,actor_person_id,event_kind,before_state,after_state,occurred_at \
         FROM time_entry_events WHERE time_entry_id=$1 ORDER BY occurred_at,id",
    )
    .bind(id)
    .fetch_all(&pg.0)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(TimeEntryEvent {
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

async fn fetch_for_update(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<TimeEntry, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE id=$1 AND billing_status<>'deleted' FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()?
    .ok_or(TimeEntryError::NotFound)
}

async fn fetch(pg: &PostgresDb, id: Uuid) -> Result<TimeEntry, TimeEntryError> {
    sqlx::query(
        "SELECT id,project_id,attorney_id,performed_on,minutes,description,activity,billable,\
         rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,stage,\
         inserted_at,updated_at FROM time_entry WHERE id=$1 AND billing_status<>'deleted'",
    )
    .bind(id)
    .fetch_optional(&pg.0)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()?
    .ok_or(TimeEntryError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::{
        entry_amount_cents, parse_source, validate, NewTimeEntry, TimeEntryError, TimeEntrySource,
    };
    use chrono::NaiveDate;
    use uuid::Uuid;

    #[test]
    fn an_activity_is_trimmed_blank_as_none_and_cut_at_forty_characters() {
        use super::clean_activity;
        assert_eq!(clean_activity(None), None);
        assert_eq!(clean_activity(Some("   ")), None);
        assert_eq!(
            clean_activity(Some("  Drafting  ")).as_deref(),
            Some("Drafting")
        );
        let long = format!("{} tail", "é".repeat(39));
        let cut = clean_activity(Some(&long)).unwrap();
        assert_eq!(cut, "é".repeat(39), "the cut drops the trailing space");
        assert_eq!(clean_activity(Some(&"a".repeat(45))).unwrap().len(), 40);
    }

    #[test]
    fn a_day_of_time_is_allowed_and_zero_only_without_charge() {
        use super::{minutes_allowed, MAX_MINUTES_PER_DAY};
        assert!(minutes_allowed(1, true));
        assert!(minutes_allowed(MAX_MINUTES_PER_DAY, true));
        assert!(!minutes_allowed(MAX_MINUTES_PER_DAY + 1, false));
        assert!(minutes_allowed(0, false));
        assert!(!minutes_allowed(0, true));
        assert!(!minutes_allowed(-1, false));
    }

    fn input() -> NewTimeEntry {
        NewTimeEntry {
            attorney_id: Uuid::new_v4(),
            performed_on: NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
            minutes: 90,
            description: "Drafted the motion to compel".into(),
            billable: true,
            rate_cents_per_hour: 25_000,
            source: TimeEntrySource::Manual,
            activity: None,
        }
    }

    #[test]
    fn accepts_a_valid_entry() {
        assert!(validate(&input()).is_ok());
    }

    #[test]
    fn refuses_minutes_outside_one_day() {
        for minutes in [0, -1, 1441] {
            let mut value = input();
            value.minutes = minutes;
            assert!(matches!(
                validate(&value),
                Err(TimeEntryError::Invalid("minutes"))
            ));
        }
        let mut value = input();
        value.minutes = 1440;
        assert!(validate(&value).is_ok());
    }

    #[test]
    fn refuses_a_blank_or_oversized_description() {
        let mut value = input();
        value.description = "   ".into();
        assert!(matches!(
            validate(&value),
            Err(TimeEntryError::Invalid("description"))
        ));
        let mut value = input();
        value.description = "x".repeat(2001);
        assert!(matches!(
            validate(&value),
            Err(TimeEntryError::Invalid("description"))
        ));
    }

    #[test]
    fn refuses_a_negative_rate() {
        let mut value = input();
        value.rate_cents_per_hour = -1;
        assert!(matches!(
            validate(&value),
            Err(TimeEntryError::Invalid("rate"))
        ));
        let mut value = input();
        value.rate_cents_per_hour = 0;
        assert!(validate(&value).is_ok(), "a pro bono rate is legitimate");
    }

    #[test]
    fn line_amounts_stay_in_integer_cents() {
        assert_eq!(entry_amount_cents(60, 25_000), 25_000);
        assert_eq!(entry_amount_cents(90, 25_000), 37_500);
        assert_eq!(
            entry_amount_cents(1, 25_000),
            416,
            "the fractional cent truncates"
        );
        assert_eq!(entry_amount_cents(30, 12_345), 6_172);
        assert_eq!(entry_amount_cents(120, 0), 0);
    }

    #[test]
    fn source_round_trips_through_its_stored_word() {
        for source in [TimeEntrySource::Timer, TimeEntrySource::Manual] {
            assert!(matches!(parse_source(source.as_str()), Ok(parsed) if parsed == source));
        }
        assert!(matches!(
            parse_source("stopwatch"),
            Err(TimeEntryError::Invalid("source"))
        ));
        assert!(matches!(
            parse_source(TimeEntrySource::Jujutsu.as_str()),
            Ok(TimeEntrySource::Jujutsu)
        ));
    }

    #[test]
    fn billing_status_requires_the_evidence_its_word_names() {
        use super::{parse_billing_status, BillingStatus};
        let invoice = Uuid::now_v7();
        assert_eq!(
            parse_billing_status("unbilled", None, None).unwrap(),
            BillingStatus::Unbilled
        );
        assert_eq!(
            parse_billing_status("reserved", None, None).unwrap(),
            BillingStatus::Reserved
        );
        assert_eq!(
            parse_billing_status("invoiced", Some(invoice), None).unwrap(),
            BillingStatus::Invoiced {
                invoice_id: invoice
            }
        );
        assert_eq!(
            parse_billing_status("written_off", None, Some("courtesy".into())).unwrap(),
            BillingStatus::WrittenOff {
                reason: "courtesy".into()
            }
        );
        for (status, invoice_id, reason) in [
            ("reserved", Some(invoice), None),
            ("reserved", None, Some("courtesy".into())),
            ("invoiced", None, None),
            ("written_off", None, None),
            ("draft", None, None),
        ] {
            assert!(matches!(
                parse_billing_status(status, invoice_id, reason),
                Err(TimeEntryError::Invalid("billing status"))
            ));
        }
        assert_eq!(BillingStatus::Reserved.as_str(), "reserved");
    }

    // The remaining assertions need a live PostgreSQL: participant-only
    // attribution, the invoice replay contract, and the trigger-written audit
    // rows. They share the canonical-schema fixture used across the store
    // crate.
    mod database {
        use super::super::{
            create, edit, list_events, list_for_project, mark_invoiced, set_audit_context,
            set_stage, unbilled_billable, wip_billable, write_off, BillingStatus, NewTimeEntry,
            TimeEntryEdit, TimeEntryError, TimeEntrySource,
        };
        use crate::postgres::fixtures::{connect, fresh_schema};
        use crate::postgres::PostgresDb;
        use sqlx::Row;
        use uuid::Uuid;

        struct Seed {
            project_id: Uuid,
            attorney: Uuid,
            outsider: Uuid,
        }

        async fn person(pg: &PostgresDb, name: &str) -> Uuid {
            let unique = Uuid::new_v4().simple().to_string();
            let id: Uuid = sqlx::query(
                "INSERT INTO person (id,name,email,role) VALUES ($1,$2,$3,'lawyer') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("Synthetic {name}"))
            .bind(format!("{unique}@example.com"))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            id
        }

        async fn seed(pg: &PostgresDb) -> Seed {
            let jurisdiction: Uuid = sqlx::query(
                "INSERT INTO jurisdiction (id,name,code) VALUES ($1,'Synthetic Time Jurisdiction','TME') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let entity_type: Uuid = sqlx::query(
                "INSERT INTO entity_type (id,name) VALUES ($1,'Synthetic Time Entity Type') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let entity: Uuid = sqlx::query(
                "INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Time Entity',$2,$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(entity_type)
            .bind(jurisdiction)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let project_id: Uuid = sqlx::query(
                "INSERT INTO project (id,code,name,status,entity_id) VALUES ($1,$2,'Synthetic Time Matter','open',$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("time-{}", Uuid::new_v4().simple()))
            .bind(entity)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let attorney = person(pg, "Attorney").await;
            let outsider = person(pg, "Outsider").await;
            sqlx::query(
                "INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')",
            )
            .bind(attorney)
            .bind(project_id)
            .execute(pg.pool())
            .await
            .unwrap();
            Seed {
                project_id,
                attorney,
                outsider,
            }
        }

        fn entry(attorney: Uuid, minutes: i32, billable: bool) -> NewTimeEntry {
            NewTimeEntry {
                attorney_id: attorney,
                performed_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                minutes,
                description: "Drafted the motion to compel".into(),
                billable,
                rate_cents_per_hour: 25_000,
                source: TimeEntrySource::Manual,
                activity: None,
            }
        }

        #[tokio::test]
        async fn daily_time_review_preserves_the_cutoff_and_scopes_the_total() {
            use crate::time_review::{capture, for_attorney};
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let input = entry(seed.attorney, 36, true);
            let day = input.performed_on;
            let saved = create(&pg, seed.project_id, seed.attorney, &input)
                .await
                .unwrap();
            let projects = [seed.project_id];
            assert_eq!(
                for_attorney(&pg, day, seed.attorney, &projects)
                    .await
                    .unwrap(),
                None
            );

            let cutoff = saved.inserted_at;
            let late = create(
                &pg,
                seed.project_id,
                seed.attorney,
                &entry(seed.attorney, 24, false),
            )
            .await
            .unwrap();
            assert!(late.inserted_at > cutoff);
            capture(&pg, day, cutoff).await.unwrap();
            capture(&pg, day, cutoff + chrono::TimeDelta::hours(1))
                .await
                .unwrap();

            assert_eq!(
                for_attorney(&pg, day, seed.attorney, &projects)
                    .await
                    .unwrap(),
                Some(36)
            );
            assert_eq!(
                for_attorney(&pg, day, seed.outsider, &projects)
                    .await
                    .unwrap(),
                Some(0)
            );
            assert_eq!(
                for_attorney(&pg, day, seed.attorney, &[]).await.unwrap(),
                Some(0)
            );
        }

        #[tokio::test]
        async fn daily_billing_limits_entries_and_timekeepers_to_the_scoped_projects() {
            use super::super::{for_project_day, project_timekeepers};
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let input = entry(seed.attorney, 36, true);
            let saved = create(&pg, seed.project_id, seed.attorney, &input)
                .await
                .unwrap();
            let projects = [seed.project_id];
            assert_eq!(
                for_project_day(&pg, &projects, input.performed_on)
                    .await
                    .unwrap(),
                [saved]
            );
            assert!(for_project_day(&pg, &[], input.performed_on)
                .await
                .unwrap()
                .is_empty());
            assert!(
                for_project_day(&pg, &projects, input.performed_on.succ_opt().unwrap())
                    .await
                    .unwrap()
                    .is_empty()
            );
            let visible = project_timekeepers(&pg, &projects, seed.outsider)
                .await
                .unwrap();
            assert!(visible.iter().any(|(id, _)| *id == seed.attorney));
            let hidden = project_timekeepers(&pg, &[], seed.outsider).await.unwrap();
            assert_eq!(
                hidden.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                [seed.outsider]
            );
        }

        #[tokio::test]
        async fn connector_time_replay_keeps_one_entry_and_the_frozen_matter_rate() {
            let (options, database) = fresh_schema().await.expect("disposable PostgreSQL");
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = seed.attorney;
            let firm = Uuid::new_v4();
            sqlx::query("INSERT INTO firm (id,name,slug,status) VALUES ($1,'Synthetic Time Firm',$2,'active')")
                .bind(firm).bind(format!("mtp-{}", firm.simple()))
                .execute(pg.pool()).await.unwrap();
            sqlx::query("UPDATE project SET firm_id=$1 WHERE id=$2")
                .bind(firm)
                .bind(seed.project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let performed_on = "2026-01-15".parse().unwrap();
            crate::attorney_rates::set_hourly_rate(
                &pg,
                crate::attorney_rates::NewAttorneyRate {
                    person_id: actor,
                    project_id: Some(seed.project_id),
                    hourly_rate_cents: 70_000,
                    effective_on: performed_on,
                },
            )
            .await
            .unwrap();
            let input = NewTimeEntry {
                attorney_id: actor,
                performed_on,
                minutes: 30,
                description: "Review synthetic pleading".into(),
                activity: None,
                billable: true,
                rate_cents_per_hour: 0,
                source: TimeEntrySource::Manual,
            };
            let request = Uuid::new_v4();
            let record = || {
                super::super::create_connector_entry(
                    &pg,
                    firm,
                    seed.project_id,
                    actor,
                    request,
                    input.clone(),
                )
            };
            let (first, second) = tokio::join!(record(), record());
            let first = first.unwrap();
            assert_eq!(first.id, second.unwrap().id);
            assert_eq!(first.rate_cents_per_hour, 70_000);
            assert_eq!(
                super::super::entry_amount_cents(first.minutes, first.rate_cents_per_hour),
                35_000
            );
            assert_eq!(list_events(&pg, first.id).await.unwrap().len(), 1);

            let edited = edit(
                &pg,
                first.id,
                actor,
                &TimeEntryEdit {
                    performed_on,
                    minutes: 6,
                    description: first.description,
                    activity: None,
                    billable: true,
                    rate_when_newly_billable: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                super::super::entry_amount_cents(edited.minutes, edited.rate_cents_per_hour),
                7_000
            );
            assert_eq!(
                super::super::recorded_rate_sources(&pg, seed.project_id)
                    .await
                    .unwrap()[&first.id],
                "matter"
            );
            assert_eq!(
                list_for_project(&pg, seed.project_id).await.unwrap().len(),
                1
            );
        }

        #[tokio::test]
        async fn billing_annotation_review_is_atomic_and_rewrites_do_not_duplicate_time() {
            use crate::billing_annotations::{pending, review, stage, Annotation, Decision};
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let project = seed.project_id;
            let actor = seed.attorney;
            let mut a = Annotation {
                id: Uuid::new_v4(),
                change_id: "k".repeat(32),
                commit_id: "a".repeat(40),
                tenths: 2,
                performed_on: "2026-01-01".parse().unwrap(),
            };
            stage(&pg, project, actor, &a).await.unwrap();
            a.commit_id = "b".repeat(40);
            stage(&pg, project, actor, &a).await.unwrap();
            a.tenths = 3;
            assert!(matches!(
                stage(&pg, project, actor, &a).await,
                Err(TimeEntryError::Conflict)
            ));
            assert_eq!(pending(&pg, project).await.unwrap().len(), 1);
            assert!(unbilled_billable(&pg, project).await.unwrap().is_empty());
            assert!(review(
                &pg,
                Uuid::new_v4(),
                actor,
                a.id,
                Decision::Bill,
                "Reviewed exhibit"
            )
            .await
            .is_err());
            assert!(review(
                &pg,
                project,
                actor,
                a.id,
                Decision::Bill,
                "Reviewed exhibit"
            )
            .await
            .is_err());
            crate::attorney_rates::set_hourly_rate(
                &pg,
                crate::attorney_rates::NewAttorneyRate {
                    person_id: actor,
                    project_id: Some(project),
                    hourly_rate_cents: 25000,
                    effective_on: a.performed_on,
                },
            )
            .await
            .unwrap();
            let approve = || {
                review(
                    &pg,
                    project,
                    actor,
                    a.id,
                    Decision::Bill,
                    "Reviewed exhibit",
                )
            };
            let (one, two) = tokio::join!(approve(), approve());
            assert_ne!(one.is_ok(), two.is_ok());
            let entries = unbilled_billable(&pg, project).await.unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].minutes, 12);
            assert_eq!(entries[0].rate_cents_per_hour, 25000);
            assert_eq!(entries[0].source, TimeEntrySource::Jujutsu);
            assert_eq!(entries[0].description, "Reviewed exhibit");
            for (letter, decision) in [('m', Decision::Deny), ('p', Decision::NoCharge)] {
                a.id = Uuid::new_v4();
                a.change_id = letter.to_string().repeat(32);
                stage(&pg, project, actor, &a).await.unwrap();
                review(&pg, project, actor, a.id, decision, "Internal review")
                    .await
                    .unwrap();
                stage(&pg, project, actor, &a).await.unwrap();
            }
            assert!(pending(&pg, project).await.unwrap().is_empty());
            assert_eq!(list_for_project(&pg, project).await.unwrap().len(), 2);
            assert_eq!(unbilled_billable(&pg, project).await.unwrap().len(), 1);
        }

        #[tokio::test]
        async fn attribution_requires_a_project_participant() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;

            assert!(matches!(
                create(&pg, seed.project_id, actor, &entry(seed.outsider, 60, true)).await,
                Err(TimeEntryError::NotParticipant)
            ));

            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 90, true))
                .await
                .unwrap();
            assert_eq!(created.attorney_id, seed.attorney);
            assert_eq!(created.minutes, 90);
            assert_eq!(
                created.rate_cents_per_hour, 25_000,
                "the rate is snapshotted"
            );
            assert_eq!(created.source, TimeEntrySource::Manual);
            assert_eq!(created.billing_status, BillingStatus::Unbilled);
        }

        #[tokio::test]
        async fn an_attorney_who_logged_time_leaves_the_matter_and_their_entries_stay() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let logged = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();
            let removed =
                sqlx::query("DELETE FROM person_project_role WHERE project_id=$1 AND person_id=$2")
                    .bind(seed.project_id)
                    .bind(seed.attorney)
                    .execute(pg.pool())
                    .await
                    .expect("a timekeeper can leave the matter")
                    .rows_affected();
            assert_eq!(removed, 1);
            let kept = super::super::find_by_id(&pg, logged.id).await.unwrap();
            assert_eq!(
                kept.attorney_id, seed.attorney,
                "the entry still names who did the work"
            );
            assert!(
                create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                    .await
                    .is_err(),
                "someone no longer on the matter cannot log new time on it"
            );
        }

        #[tokio::test]
        async fn an_unbilled_entry_is_edited_with_its_history_and_a_resolved_one_is_not() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 90, true))
                .await
                .unwrap();
            let mut change = TimeEntryEdit {
                performed_on: created.performed_on,
                minutes: 60,
                description: "Drafted the motion to compel (reduced)".into(),
                activity: Some("Drafting".into()),
                billable: true,
                rate_when_newly_billable: Some(1),
            };
            let edited = edit(&pg, created.id, actor, &change).await.unwrap();
            assert_eq!(edited.minutes, 60);
            assert_eq!(edited.activity.as_deref(), Some("Drafting"));
            assert_eq!(
                edited.rate_cents_per_hour, 25_000,
                "an edit keeps the saved rate"
            );
            let events = list_events(&pg, created.id).await.unwrap();
            let last = events.last().unwrap();
            assert_eq!(last.event_kind, "edited");
            assert_eq!(
                last.before_state.as_ref().unwrap()["minutes"],
                90,
                "the history keeps the original time"
            );
            assert_eq!(last.after_state["minutes"], 60);

            assert!(
                matches!(
                    edit(&pg, created.id, actor, &change).await,
                    Err(TimeEntryError::Invalid("nothing changed"))
                ),
                "an edit must change something"
            );

            // Turned non-billable and back: billable again takes the rate given then.
            change.billable = false;
            edit(&pg, created.id, actor, &change).await.unwrap();
            change.billable = true;
            change.rate_when_newly_billable = Some(30_000);
            let rebilled = edit(&pg, created.id, actor, &change).await.unwrap();
            assert_eq!(rebilled.rate_cents_per_hour, 30_000);

            // An invoiced entry is locked, and the database refuses a hand-written edit of the matter too.
            let invoice = ledger_invoice(&pg, seed.project_id).await;
            mark_invoiced(&pg, &[created.id], actor, invoice, false)
                .await
                .unwrap();
            change.minutes = 30;
            assert!(matches!(
                edit(&pg, created.id, actor, &change).await,
                Err(TimeEntryError::Invalid("entry is no longer editable"))
            ));
            let other = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();
            let mut tx = pg.0.begin().await.unwrap();
            set_audit_context(&mut tx, actor, "edited").await.unwrap();
            let moved = sqlx::query("UPDATE time_entry SET rate_cents_per_hour=1 WHERE id=$1")
                .bind(other.id)
                .execute(&mut *tx)
                .await;
            assert!(moved.is_err(), "an edit never reprices a saved entry");
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)]
        async fn an_unbilled_entry_is_deleted_with_its_history_and_leaves_every_read() {
            use super::super::{
                delete, find_by_id, for_project_period, project_timekeepers, wip_totals,
            };
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let kept = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();
            let mistake = create(&pg, seed.project_id, actor, &entry(seed.attorney, 90, true))
                .await
                .unwrap();

            delete(&pg, mistake.id, actor).await.unwrap();

            // The history keeps the whole entry and who deleted it.
            let events = list_events(&pg, mistake.id).await.unwrap();
            let last = events.last().unwrap();
            assert_eq!(last.event_kind, "deleted");
            assert_eq!(last.actor_person_id, actor);
            assert_eq!(last.before_state.as_ref().unwrap()["minutes"], 90);

            // Every read leaves it out.
            assert!(matches!(
                find_by_id(&pg, mistake.id).await,
                Err(TimeEntryError::NotFound)
            ));
            let listed = list_for_project(&pg, seed.project_id).await.unwrap();
            assert_eq!(
                listed.iter().map(|e| e.id).collect::<Vec<_>>(),
                vec![kept.id]
            );
            let day = kept.performed_on;
            let period = for_project_period(&pg, &[seed.project_id], day, day)
                .await
                .unwrap();
            assert_eq!(period.len(), 1);
            assert_eq!(
                unbilled_billable(&pg, seed.project_id).await.unwrap().len(),
                1
            );
            let wip = wip_totals(&pg, &[seed.project_id]).await.unwrap();
            assert_eq!(
                wip,
                vec![(seed.project_id, 12_500)],
                "only the kept half hour"
            );
            let other = person(&pg, "Other").await;
            sqlx::query(
                "INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')",
            )
            .bind(other)
            .bind(seed.project_id)
            .execute(pg.pool())
            .await
            .unwrap();
            let only_deleted = create(&pg, seed.project_id, actor, &entry(other, 10, true))
                .await
                .unwrap();
            delete(&pg, only_deleted.id, actor).await.unwrap();
            let keepers = project_timekeepers(&pg, &[seed.project_id], actor)
                .await
                .unwrap();
            assert!(
                keepers.iter().all(|(id, _)| *id != other),
                "a timekeeper whose only entry was deleted drops off"
            );

            // A deleted entry is gone for good: no second delete, no edit.
            assert!(matches!(
                delete(&pg, mistake.id, actor).await,
                Err(TimeEntryError::NotFound)
            ));
            let change = TimeEntryEdit {
                performed_on: mistake.performed_on,
                minutes: 15,
                description: "Brought back".into(),
                activity: None,
                billable: true,
                rate_when_newly_billable: None,
            };
            assert!(matches!(
                edit(&pg, mistake.id, actor, &change).await,
                Err(TimeEntryError::NotFound)
            ));
            let mut tx = pg.0.begin().await.unwrap();
            set_audit_context(&mut tx, actor, "edited").await.unwrap();
            let revived = sqlx::query(
                "UPDATE time_entry SET billing_status='unbilled',minutes=15 WHERE id=$1",
            )
            .bind(mistake.id)
            .execute(&mut *tx)
            .await;
            assert!(
                revived.is_err(),
                "the database never changes a deleted entry"
            );
            drop(tx);

            // Billed or written-off time is never deleted.
            let invoice = ledger_invoice(&pg, seed.project_id).await;
            mark_invoiced(&pg, &[kept.id], actor, invoice, false)
                .await
                .unwrap();
            assert!(matches!(
                delete(&pg, kept.id, actor).await,
                Err(TimeEntryError::Invalid("entry is no longer deletable"))
            ));
            let written = create(&pg, seed.project_id, actor, &entry(seed.attorney, 20, true))
                .await
                .unwrap();
            write_off(&pg, written.id, actor, "courtesy").await.unwrap();
            assert!(matches!(
                delete(&pg, written.id, actor).await,
                Err(TimeEntryError::Invalid("entry is no longer deletable"))
            ));
            let mut tx = pg.0.begin().await.unwrap();
            set_audit_context(&mut tx, actor, "deleted").await.unwrap();
            let forced = sqlx::query(
                "UPDATE time_entry SET billing_status='deleted',matter_invoice_id=NULL WHERE id=$1",
            )
            .bind(kept.id)
            .execute(&mut *tx)
            .await;
            assert!(
                forced.is_err(),
                "the database refuses to delete billed time"
            );
        }

        #[tokio::test]
        async fn zero_hours_is_only_for_no_charge_time() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let noted = create(&pg, seed.project_id, actor, &entry(seed.attorney, 0, false))
                .await
                .unwrap();
            assert_eq!(noted.minutes, 0);
            assert!(matches!(
                create(&pg, seed.project_id, actor, &entry(seed.attorney, 0, true)).await,
                Err(TimeEntryError::Invalid("minutes"))
            ));
            let mut change = TimeEntryEdit {
                performed_on: noted.performed_on,
                minutes: 0,
                description: "Noted the call".into(),
                activity: None,
                billable: true,
                rate_when_newly_billable: Some(25_000),
            };
            assert!(
                matches!(
                    edit(&pg, noted.id, actor, &change).await,
                    Err(TimeEntryError::Invalid("minutes"))
                ),
                "turning 0 hours billable is refused"
            );
            change.billable = false;
            edit(&pg, noted.id, actor, &change).await.unwrap();
            let mut tx = pg.0.begin().await.unwrap();
            set_audit_context(&mut tx, actor, "edited").await.unwrap();
            let forced = sqlx::query("UPDATE time_entry SET billable=true WHERE id=$1")
                .bind(noted.id)
                .execute(&mut *tx)
                .await;
            assert!(forced.is_err(), "the database refuses billable 0 hours");
        }

        #[tokio::test]
        async fn unbilled_billable_omits_resolved_and_non_billable_work() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;

            let kept = create(&pg, seed.project_id, actor, &entry(seed.attorney, 60, true))
                .await
                .unwrap();
            let invoiced = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();
            let non_billable = create(
                &pg,
                seed.project_id,
                actor,
                &entry(seed.attorney, 45, false),
            )
            .await
            .unwrap();
            let written_off = create(&pg, seed.project_id, actor, &entry(seed.attorney, 15, true))
                .await
                .unwrap();

            let invoice_1 = ledger_invoice(&pg, seed.project_id).await;
            mark_invoiced(&pg, &[invoiced.id], actor, invoice_1, false)
                .await
                .unwrap();
            write_off(&pg, written_off.id, actor, "Included in the flat fee")
                .await
                .unwrap();
            drop(non_billable);

            let outstanding = unbilled_billable(&pg, seed.project_id).await.unwrap();
            assert_eq!(
                outstanding.len(),
                1,
                "only the unbilled billable entry remains"
            );
            assert_eq!(outstanding[0].id, kept.id);
        }

        /// A Matter Invoice on `project` to bill work under.
        async fn ledger_invoice(pg: &PostgresDb, project: Uuid) -> Uuid {
            sqlx::query_scalar(
                "INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,currency)
                 VALUES ($1,$2,'stripe',$3,'Matter synthetic','sent',1000,'USD') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(format!("in_{}", Uuid::new_v4().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap()
        }

        #[tokio::test]
        async fn an_edit_needs_a_description_and_a_rate_and_an_advance_deposit_invoices_no_time() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let free = create(
                &pg,
                seed.project_id,
                actor,
                &entry(seed.attorney, 30, false),
            )
            .await
            .unwrap();
            let mut change = TimeEntryEdit {
                performed_on: free.performed_on,
                minutes: 30,
                description: "  ".into(),
                activity: None,
                billable: true,
                rate_when_newly_billable: None,
            };
            let blank = edit(&pg, free.id, actor, &change).await;
            assert!(matches!(blank, Err(TimeEntryError::Invalid("description"))));
            change.description = "Drafted the motion to compel".into();
            let unpriced = edit(&pg, free.id, actor, &change).await;
            assert!(matches!(unpriced, Err(TimeEntryError::Invalid("rate"))));

            let advance = ledger_invoice(&pg, seed.project_id).await;
            sqlx::query("UPDATE matter_invoice SET composition='{\"advance\":true}' WHERE id=$1")
                .bind(advance)
                .execute(pg.pool())
                .await
                .unwrap();
            let refused = mark_invoiced(&pg, &[free.id], actor, advance, false).await;
            assert!(matches!(
                refused,
                Err(TimeEntryError::Invalid(
                    "an advance deposit cannot invoice time"
                ))
            ));
        }

        #[tokio::test]
        async fn invoicing_flips_with_the_ledger_invoice_and_replays_cleanly() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let first = create(&pg, seed.project_id, actor, &entry(seed.attorney, 60, true))
                .await
                .unwrap();
            let second = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();

            let invoice_42 = ledger_invoice(&pg, seed.project_id).await;
            let no_charge = create(
                &pg,
                seed.project_id,
                actor,
                &entry(seed.attorney, 15, false),
            )
            .await
            .unwrap();
            assert!(
                mark_invoiced(&pg, &[first.id, no_charge.id], actor, invoice_42, false)
                    .await
                    .is_err()
            );
            assert_eq!(wip_billable(&pg, seed.project_id).await.unwrap().len(), 2);

            let marked = mark_invoiced(&pg, &[first.id, second.id], actor, invoice_42, false)
                .await
                .unwrap();
            assert_eq!(marked.len(), 2);
            for entry in &marked {
                assert_eq!(
                    entry.billing_status,
                    BillingStatus::Invoiced {
                        invoice_id: invoice_42
                    }
                );
            }

            assert!(wip_billable(&pg, seed.project_id).await.unwrap().is_empty());
            assert!(unbilled_billable(&pg, seed.project_id)
                .await
                .unwrap()
                .is_empty());
            // A replay under the same invoice id changes nothing.
            let events_after_first_pass = list_events(&pg, first.id).await.unwrap().len();
            let replayed = mark_invoiced(&pg, &[first.id, second.id], actor, invoice_42, false)
                .await
                .unwrap();
            assert_eq!(replayed.len(), 2);
            assert_eq!(
                list_events(&pg, first.id).await.unwrap().len(),
                events_after_first_pass,
                "the replay appends no event"
            );

            // The same entries under a different invoice id are a conflict.
            let invoice_43 = ledger_invoice(&pg, seed.project_id).await;
            assert!(matches!(
                mark_invoiced(&pg, &[first.id], actor, invoice_43, false).await,
                Err(TimeEntryError::Conflict)
            ));

            // An unknown entry id is not found.
            let invoice_44 = ledger_invoice(&pg, seed.project_id).await;
            assert!(matches!(
                mark_invoiced(&pg, &[Uuid::new_v4()], actor, invoice_44, false).await,
                Err(TimeEntryError::NotFound)
            ));
        }

        #[tokio::test]
        async fn a_write_off_keeps_its_reason_and_cannot_reopen() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 15, true))
                .await
                .unwrap();

            let written_off = write_off(&pg, created.id, actor, "Absorbed by the flat fee")
                .await
                .unwrap();
            assert_eq!(
                written_off.billing_status,
                BillingStatus::WrittenOff {
                    reason: "Absorbed by the flat fee".into()
                }
            );

            assert!(matches!(
                write_off(&pg, created.id, actor, "Again").await,
                Err(TimeEntryError::Invalid("entry is already resolved"))
            ));
            let invoice_7 = ledger_invoice(&pg, seed.project_id).await;
            assert!(matches!(
                mark_invoiced(&pg, &[created.id], actor, invoice_7, false).await,
                Err(TimeEntryError::Invalid("entry is already resolved"))
            ));
        }

        #[tokio::test]
        async fn every_mutation_appends_an_audited_event() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 60, true))
                .await
                .unwrap();
            let invoice_9 = ledger_invoice(&pg, seed.project_id).await;
            mark_invoiced(&pg, &[created.id], actor, invoice_9, false)
                .await
                .unwrap();

            let events = list_events(&pg, created.id).await.unwrap();
            let kinds: Vec<&str> = events
                .iter()
                .map(|event| event.event_kind.as_str())
                .collect();
            assert_eq!(kinds, ["created", "invoiced"]);
            assert!(
                events[0].before_state.is_none(),
                "creation has no prior state"
            );
            assert_eq!(
                events[0].actor_person_id, actor,
                "every event names its actor"
            );
            assert_eq!(
                events[1].after_state["matter_invoice_id"],
                serde_json::json!(invoice_9)
            );

            // The database itself refuses a mutation that carries no audit
            // context, so the event log cannot be bypassed.
            let bypass = sqlx::query("UPDATE time_entry SET minutes=61 WHERE id=$1")
                .bind(created.id)
                .execute(pg.pool())
                .await;
            assert!(bypass.is_err(), "an unaudited update must be refused");

            // The audit log itself is immutable.
            let tamper = sqlx::query("DELETE FROM time_entry_events WHERE id=$1")
                .bind(events[0].id)
                .execute(pg.pool())
                .await;
            assert!(tamper.is_err(), "audit events must be immutable");

            // The row itself is retained — a write-off, never a delete.
            let removed = sqlx::query("DELETE FROM time_entry WHERE id=$1")
                .bind(created.id)
                .execute(pg.pool())
                .await;
            assert!(removed.is_err(), "a Time Entry can never be deleted");
        }

        #[tokio::test]
        async fn entries_list_newest_work_first() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let mut earlier = entry(seed.attorney, 60, true);
            earlier.performed_on = chrono::NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
            let first = create(&pg, seed.project_id, actor, &earlier).await.unwrap();
            let second = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();

            let listed = list_for_project(&pg, seed.project_id).await.unwrap();
            let ids: Vec<Uuid> = listed.iter().map(|entry| entry.id).collect();
            assert_eq!(ids, [second.id, first.id]);
        }

        /// Points the seeded matter at a Firm of its own and adds one stage
        /// to that Firm's vocabulary. Returns the stage id.
        async fn stage_for(pg: &PostgresDb, project_id: Uuid, label: &str) -> Uuid {
            let firm: Uuid = sqlx::query(
                "INSERT INTO firm (id,name,slug,status) VALUES ($1,'Synthetic Time Firm',$2,'active') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("st-{}", Uuid::new_v4().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            sqlx::query("UPDATE project SET firm_id=$2 WHERE id=$1")
                .bind(project_id)
                .bind(firm)
                .execute(pg.pool())
                .await
                .unwrap();
            let stage: Uuid = sqlx::query(
                "INSERT INTO stage_definition (id,firm_id,label,position,inserted_at,updated_at) \
                 VALUES ($1,$2,$3,0,now(),now()) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(firm)
            .bind(label)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            stage
        }

        #[tokio::test]
        async fn a_stage_change_is_a_journaled_reclassification() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let stage = stage_for(&pg, seed.project_id, "Draft").await;
            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 60, true))
                .await
                .unwrap();
            assert_eq!(created.stage, None, "an entry starts unstaged");

            let staged = set_stage(&pg, created.id, actor, Some(stage))
                .await
                .unwrap();
            assert_eq!(staged.stage, Some(stage));

            let events = list_events(&pg, created.id).await.unwrap();
            let last = events.last().unwrap();
            assert_eq!(last.event_kind, "stage_changed");
            assert_eq!(
                last.before_state.as_ref().unwrap()["stage"],
                serde_json::Value::Null
            );
            assert_eq!(
                last.after_state["stage"],
                serde_json::json!(stage.to_string()),
                "the journal records the new stage"
            );

            // Replaying the same reclassification changes nothing and
            // journals nothing.
            let events_before = list_events(&pg, created.id).await.unwrap().len();
            let replay = set_stage(&pg, created.id, actor, Some(stage))
                .await
                .unwrap();
            assert_eq!(replay.stage, Some(stage));
            assert_eq!(
                list_events(&pg, created.id).await.unwrap().len(),
                events_before,
                "a no-op reclassification journals nothing"
            );

            // Clearing the stage is a change again, and it is journaled.
            let cleared = set_stage(&pg, created.id, actor, None).await.unwrap();
            assert_eq!(cleared.stage, None);
            let events = list_events(&pg, created.id).await.unwrap();
            assert_eq!(events.last().unwrap().event_kind, "stage_changed");
            assert_eq!(
                events.last().unwrap().after_state["stage"],
                serde_json::Value::Null
            );
        }

        #[tokio::test]
        async fn a_stage_must_come_from_the_matters_own_firm() {
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &entry(seed.attorney, 60, true))
                .await
                .unwrap();

            // A stage from another Firm's vocabulary is refused with a typed
            // denial by the accessor...
            let other_firm: Uuid = sqlx::query(
                "INSERT INTO firm (id,name,slug,status) VALUES ($1,'Synthetic Other Firm',$2,'active') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("so-{}", Uuid::new_v4().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let foreign_stage: Uuid = sqlx::query(
                "INSERT INTO stage_definition (id,firm_id,label,position,inserted_at,updated_at) \
                 VALUES ($1,$2,'Foreign Draft',0,now(),now()) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(other_firm)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            assert!(matches!(
                set_stage(&pg, created.id, actor, Some(foreign_stage)).await,
                Err(TimeEntryError::Invalid("stage"))
            ));

            // ...and by the database trigger for a writer that skips the
            // accessor.
            let raw = sqlx::query("UPDATE time_entry SET stage=$2 WHERE id=$1")
                .bind(created.id)
                .bind(foreign_stage)
                .execute(pg.pool())
                .await;
            assert!(raw.is_err(), "the trigger refuses a foreign stage");

            // The same Firm's stage goes through both.
            let stage = stage_for(&pg, seed.project_id, "Draft").await;
            let staged = set_stage(&pg, created.id, actor, Some(stage))
                .await
                .unwrap();
            assert_eq!(staged.stage, Some(stage));
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)]
        async fn reservation_release_and_invoice_guards_cover_the_remaining_transitions() {
            use super::super::{
                find_by_id, for_billing, for_project_period, reserve, unreserve, wip_totals,
            };
            let (options, database) = fresh_schema().await.unwrap();
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;

            assert!(matches!(
                create(&pg, Uuid::now_v7(), actor, &entry(seed.attorney, 60, true)).await,
                Err(TimeEntryError::Invalid(
                    "Project is not mirrored to PostgreSQL"
                ))
            ));
            let mut blank = entry(seed.attorney, 0, true);
            blank.description = "   ".into();
            assert!(matches!(
                create(&pg, seed.project_id, actor, &blank).await,
                Err(TimeEntryError::Invalid("minutes"))
            ));

            let mut timed = entry(seed.attorney, 60, true);
            timed.source = TimeEntrySource::Timer;
            let timed = create(&pg, seed.project_id, actor, &timed).await.unwrap();
            assert_eq!(timed.source, TimeEntrySource::Timer);
            assert_eq!(find_by_id(&pg, timed.id).await.unwrap().id, timed.id);
            assert!(matches!(
                find_by_id(&pg, Uuid::now_v7()).await,
                Err(TimeEntryError::NotFound)
            ));
            let other = create(&pg, seed.project_id, actor, &entry(seed.attorney, 30, true))
                .await
                .unwrap();

            assert!(matches!(
                reserve(&pg, &[], actor).await,
                Err(TimeEntryError::Invalid("entries"))
            ));
            assert!(matches!(
                reserve(&pg, &[Uuid::now_v7()], actor).await,
                Err(TimeEntryError::NotFound)
            ));
            let reserved = reserve(&pg, &[timed.id, other.id], actor).await.unwrap();
            assert!(reserved
                .iter()
                .all(|row| row.billing_status == BillingStatus::Reserved));
            assert!(matches!(
                reserve(&pg, &[timed.id], actor).await,
                Err(TimeEntryError::Conflict)
            ));
            let totals = wip_totals(&pg, &[seed.project_id]).await.unwrap();
            assert_eq!(totals, vec![(seed.project_id, 25_000 + 12_500)]);
            assert!(wip_totals(&pg, &[]).await.unwrap().is_empty());

            assert!(matches!(
                unreserve(&pg, &[], actor).await,
                Err(TimeEntryError::Invalid("entries"))
            ));
            assert!(matches!(
                unreserve(&pg, &[Uuid::now_v7()], actor).await,
                Err(TimeEntryError::NotFound)
            ));
            let released = unreserve(&pg, &[timed.id], actor).await.unwrap();
            assert_eq!(released[0].billing_status, BillingStatus::Unbilled);
            assert!(matches!(
                write_off(&pg, timed.id, actor, "   ").await,
                Err(TimeEntryError::Invalid("write-off reason"))
            ));
            assert!(matches!(
                write_off(&pg, other.id, actor, "already reserved").await,
                Err(TimeEntryError::Invalid("entry is already resolved"))
            ));
            assert!(matches!(
                write_off(&pg, Uuid::now_v7(), actor, "missing").await,
                Err(TimeEntryError::NotFound)
            ));

            assert!(matches!(
                mark_invoiced(&pg, &[], actor, Uuid::now_v7(), false).await,
                Err(TimeEntryError::Invalid("entries"))
            ));
            assert!(matches!(
                mark_invoiced(&pg, &[timed.id], actor, Uuid::now_v7(), false).await,
                Err(TimeEntryError::Invalid("no such Matter Invoice"))
            ));
            let voided: Uuid = sqlx::query_scalar(
                "INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,currency)
                 VALUES ($1,$2,'check',$3,'Matter synthetic','void',1000,'USD') RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(seed.project_id)
            .bind(format!("in_{}", Uuid::now_v7().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert!(matches!(
                mark_invoiced(&pg, &[timed.id], actor, voided, true).await,
                Err(TimeEntryError::Invalid("the invoice is void"))
            ));
            let pending: Uuid = sqlx::query_scalar(
                "INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,currency)
                 VALUES ($1,$2,'stripe',$3,'Matter synthetic','pending',1000,'USD') RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(seed.project_id)
            .bind(format!("in_{}", Uuid::now_v7().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert!(matches!(
                mark_invoiced(&pg, &[timed.id], actor, pending, false).await,
                Err(TimeEntryError::Invalid("select an issued invoice"))
            ));
            let issued = ledger_invoice(&pg, seed.project_id).await;
            assert!(matches!(
                mark_invoiced(&pg, &[other.id], actor, issued, false).await,
                Err(TimeEntryError::Conflict)
            ));
            let marked = mark_invoiced(&pg, &[other.id], actor, pending, true)
                .await
                .unwrap();
            assert!(matches!(
                marked[0].billing_status,
                BillingStatus::Invoiced { invoice_id } if invoice_id == pending
            ));

            let other_project: Uuid = sqlx::query_scalar(
                "INSERT INTO project (id,code,name,status,entity_id)
                 SELECT $1,$2,'Synthetic Other Matter','open',entity_id FROM project WHERE id=$3
                 RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(format!("time-{}", Uuid::now_v7().simple()))
            .bind(seed.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let elsewhere = ledger_invoice(&pg, other_project).await;
            assert!(matches!(
                mark_invoiced(&pg, &[timed.id], actor, elsewhere, false).await,
                Err(TimeEntryError::Invalid(
                    "invoice belongs to another Project"
                ))
            ));
            assert!(matches!(
                mark_invoiced(
                    &pg,
                    &[timed.id, timed.id],
                    actor,
                    ledger_invoice(&pg, seed.project_id).await,
                    false
                )
                .await,
                Err(TimeEntryError::NotFound)
            ));

            let firm: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (id,name,slug,status) VALUES ($1,'Synthetic Plan Firm',$2,'active') RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(format!("plan-{}", Uuid::now_v7().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let plan: Uuid = sqlx::query_scalar(
                "INSERT INTO legal_plan (id,firm_id,name,acceptance_sla_hours,turnaround_sla_days)
                 VALUES ($1,$2,$3,24,5) RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(firm)
            .bind(format!("Plan {}", Uuid::now_v7().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let claimed = create(&pg, seed.project_id, actor, &entry(seed.attorney, 15, true))
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO legal_plan_claim (id,project_id,legal_plan_id,plan_case_number,state)
                 VALUES ($1,$2,$3,'CASE-1',$4)",
            )
            .bind(Uuid::now_v7())
            .bind(seed.project_id)
            .bind(plan)
            .bind(serde_json::json!({"work": {"time_entry_ids": [claimed.id.to_string()]}}))
            .execute(pg.pool())
            .await
            .unwrap();
            assert!(matches!(
                reserve(&pg, &[claimed.id], actor).await,
                Err(TimeEntryError::Invalid(
                    "time is allocated to a legal plan claim"
                ))
            ));
            assert_eq!(
                wip_totals(&pg, &[seed.project_id]).await.unwrap(),
                vec![(seed.project_id, 25_000)]
            );

            let day = timed.performed_on;
            let period = for_project_period(&pg, &[seed.project_id], day, day)
                .await
                .unwrap();
            assert!(period.iter().any(|row| row.id == timed.id));
            assert!(for_project_period(
                &pg,
                &[seed.project_id],
                day.succ_opt().unwrap(),
                day.succ_opt().unwrap()
            )
            .await
            .unwrap()
            .is_empty());
            let mut connection = pg.pool().acquire().await.expect("a connection");
            let billed = for_billing(&mut connection, seed.project_id, Some(seed.attorney), day)
                .await
                .unwrap();
            assert!(billed.iter().any(|row| row.id == timed.id));
            assert!(
                for_billing(&mut connection, seed.project_id, Some(seed.outsider), day,)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(matches!(
                set_stage(&pg, Uuid::now_v7(), actor, None).await,
                Err(TimeEntryError::NotFound)
            ));
        }
    }
}
