//! PostgreSQL accessors for Archive Receipts (`archive_receipt`).
//!
//! An operator's request records durable intent; the archive worker claims it, captures and verifies the paired
//! generation, and records one final, immutable outcome. Requests are idempotent under `(rollout_id, phase)`: an
//! open or verified attempt is returned as it stands, and only a failed attempt opens the next one.
use chrono::{DateTime, Utc};
use sqlx::Row as _;
use uuid::Uuid;

pub use model::archive_receipts::*;

use crate::postgres::PostgresDb;

/// A `capturing` claim older than this is presumed lost with its worker and is claimed again.
pub const STALE_CLAIM: chrono::Duration = chrono::Duration::minutes(45);

#[derive(Debug, thiserror::Error)]
pub enum ReceiptError {
    #[error("rollout IDs are 3 to 96 lowercase letters, digits, '.', '_' or '-'")]
    InvalidRolloutId,
    #[error("scheduled archive requests are reserved for the deployment scheduler")]
    ReservedSchedule,
    #[error("releases are YY.M.D, optionally -rc.N")]
    InvalidRelease,
    #[error("the rollout already names release {0}")]
    ReleaseConflict(String),
    #[error("the archive receipt was not in the expected state")]
    NotClaimed,
    #[error("archive receipt store: {0}")]
    Store(#[from] sqlx::Error),
}

/// A request the worker has claimed. `sealed_report` is the worker's own retry state and never leaves the worker.
#[derive(Debug, Clone)]
pub struct Claim {
    pub id: Uuid,
    pub receipt: ArchiveReceipt,
    pub sealed_report: Option<serde_json::Value>,
}

const COLUMNS: &str = "id, environment, release, rollout_id, phase, attempt, state, requested_at, \
     generation_id, inventory_sha256, navigator_cutoff_at, forgejo_cutoff_at, verified_at, object_count, \
     table_count, row_count, verification_scope, failure";

fn receipt_from(row: &sqlx::postgres::PgRow) -> Result<(Uuid, ArchiveReceipt), ReceiptError> {
    let corrupt = |column: &str| {
        ReceiptError::Store(sqlx::Error::ColumnDecode {
            index: column.into(),
            source: "unknown archive receipt value".into(),
        })
    };
    let state = State::parse(row.try_get("state")?).ok_or_else(|| corrupt("state"))?;
    let verified = if state == State::Verified {
        let count = |column: &str| -> Result<u64, ReceiptError> {
            u64::try_from(row.try_get::<i64, _>(column)?).map_err(|_| corrupt(column))
        };
        Some(VerifiedFacts {
            generation_id: row.try_get("generation_id")?,
            inventory_sha256: row.try_get("inventory_sha256")?,
            navigator_cutoff_at: row.try_get("navigator_cutoff_at")?,
            forgejo_cutoff_at: row.try_get("forgejo_cutoff_at")?,
            verified_at: row.try_get("verified_at")?,
            objects: count("object_count")?,
            tables: count("table_count")?,
            rows: count("row_count")?,
            verification_scope: VerificationScope::parse(row.try_get("verification_scope")?)
                .ok_or_else(|| corrupt("verification_scope"))?,
        })
    } else {
        None
    };
    Ok((
        row.try_get("id")?,
        ArchiveReceipt {
            environment: row.try_get("environment")?,
            release: row.try_get("release")?,
            rollout_id: row.try_get("rollout_id")?,
            phase: Phase::parse(row.try_get("phase")?).ok_or_else(|| corrupt("phase"))?,
            attempt: row.try_get("attempt")?,
            state,
            requested_at: row.try_get("requested_at")?,
            verified,
            failure: row.try_get("failure")?,
        },
    ))
}

/// The latest attempt for `(rollout_id, phase)`, or none.
pub async fn latest(
    pg: &PostgresDb,
    rollout_id: &str,
    phase: Phase,
) -> Result<Option<ArchiveReceipt>, ReceiptError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM archive_receipt WHERE rollout_id = $1 AND phase = $2 \
         ORDER BY attempt DESC LIMIT 1"
    )))
    .bind(rollout_id)
    .bind(phase.as_str())
    .fetch_optional(pg.pool())
    .await?;
    row.map(|row| receipt_from(&row).map(|(_, receipt)| receipt))
        .transpose()
}

/// Record a capture request for this deployment's `environment`. Repeating it returns the open or verified attempt;
/// after a failed attempt it opens the next. A rollout ID is bound to the release it was first requested for.
pub async fn request(
    pg: &PostgresDb,
    environment: &str,
    release: &str,
    rollout_id: &str,
    phase: Phase,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> Result<ArchiveReceipt, ReceiptError> {
    if phase == Phase::Scheduled || rollout_id.starts_with("scheduled-archive-") {
        return Err(ReceiptError::ReservedSchedule);
    }
    if !valid_rollout_id(rollout_id) {
        return Err(ReceiptError::InvalidRolloutId);
    }
    if !valid_release(release) {
        return Err(ReceiptError::InvalidRelease);
    }
    let mut tx = pg.pool().begin().await?;
    // One request at a time per rollout, so two retries cannot both open an attempt.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('archive_receipt:' || $1, 0))")
        .bind(rollout_id)
        .execute(&mut *tx)
        .await?;
    let bound: Option<String> =
        sqlx::query_scalar("SELECT release FROM archive_receipt WHERE rollout_id = $1 LIMIT 1")
            .bind(rollout_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(bound) = bound.filter(|bound| bound != release) {
        return Err(ReceiptError::ReleaseConflict(bound));
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM archive_receipt WHERE rollout_id = $1 AND phase = $2 \
         ORDER BY attempt DESC LIMIT 1"
    )))
    .bind(rollout_id)
    .bind(phase.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let previous = row.map(|row| receipt_from(&row)).transpose()?;
    if let Some((_, receipt)) = &previous {
        if receipt.state != State::Failed {
            tx.commit().await?;
            return Ok(receipt.clone());
        }
    }
    let attempt = previous.map_or(1, |(_, receipt)| receipt.attempt + 1);
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO archive_receipt (id, environment, release, rollout_id, phase, attempt, state, \
         requested_by_person_id, requested_at) VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7, $8) \
         RETURNING {COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(environment)
    .bind(release)
    .bind(rollout_id)
    .bind(phase.as_str())
    .bind(attempt)
    .bind(person_id)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(receipt_from(&row)?.1)
}

/// Claim the oldest pending request, or one whose claim went stale, for this worker.
pub async fn claim_next(
    pg: &PostgresDb,
    now: DateTime<Utc>,
) -> Result<Option<Claim>, ReceiptError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE archive_receipt SET state = 'capturing', claimed_at = $1 WHERE id = ( \
           SELECT id FROM archive_receipt \
           WHERE state = 'pending' OR (state = 'capturing' AND claimed_at < $2) \
           ORDER BY requested_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         RETURNING {COLUMNS}, sealed_report"
    )))
    .bind(now)
    .bind(now - STALE_CLAIM)
    .fetch_optional(pg.pool())
    .await?;
    row.map(|row| {
        let sealed_report = row.try_get("sealed_report")?;
        let (id, receipt) = receipt_from(&row)?;
        Ok(Claim {
            id,
            receipt,
            sealed_report,
        })
    })
    .transpose()
}

/// Keep the sealed capture report so a retried claim reuses the generation instead of extracting again.
pub async fn record_sealed(
    pg: &PostgresDb,
    id: Uuid,
    report: &serde_json::Value,
) -> Result<(), ReceiptError> {
    let updated = sqlx::query(
        "UPDATE archive_receipt SET sealed_report = $2 WHERE id = $1 AND state = 'capturing'",
    )
    .bind(id)
    .bind(report)
    .execute(pg.pool())
    .await?;
    if updated.rows_affected() == 1 {
        Ok(())
    } else {
        Err(ReceiptError::NotClaimed)
    }
}

/// Seal the claim as verified. The row is immutable afterwards.
pub async fn record_verified(
    pg: &PostgresDb,
    id: Uuid,
    facts: &VerifiedFacts,
    now: DateTime<Utc>,
) -> Result<ArchiveReceipt, ReceiptError> {
    let count = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE archive_receipt SET state = 'verified', generation_id = $2, inventory_sha256 = $3, \
         navigator_cutoff_at = $4, forgejo_cutoff_at = $5, verified_at = $6, object_count = $7, \
         table_count = $8, row_count = $9, verification_scope = $10, completed_at = $11 \
         WHERE id = $1 AND state = 'capturing' RETURNING {COLUMNS}"
    )))
    .bind(id)
    .bind(facts.generation_id)
    .bind(&facts.inventory_sha256)
    .bind(facts.navigator_cutoff_at)
    .bind(facts.forgejo_cutoff_at)
    .bind(facts.verified_at)
    .bind(count(facts.objects))
    .bind(count(facts.tables))
    .bind(count(facts.rows))
    .bind(facts.verification_scope.as_str())
    .bind(now)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(ReceiptError::NotClaimed)?;
    Ok(receipt_from(&row)?.1)
}

/// Seal the claim as failed with a stable code; a later request opens the next attempt.
pub async fn record_failed(
    pg: &PostgresDb,
    id: Uuid,
    code: &str,
    now: DateTime<Utc>,
) -> Result<ArchiveReceipt, ReceiptError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE archive_receipt SET state = 'failed', failure = $2, completed_at = $3 \
         WHERE id = $1 AND state = 'capturing' RETURNING {COLUMNS}"
    )))
    .bind(id)
    .bind(code)
    .bind(now)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(ReceiptError::NotClaimed)?;
    Ok(receipt_from(&row)?.1)
}

/// Admit one paired capture for a UTC schedule slot, independently of the deployed release.
pub async fn request_scheduled(
    pg: &PostgresDb,
    environment: &str,
    release: &str,
    slot: DateTime<Utc>,
) -> Result<(), ReceiptError> {
    if !valid_release(release) {
        return Err(ReceiptError::InvalidRelease);
    }
    // Two workers asking at once can meet either unique index, so neither is named.
    sqlx::query(
        "INSERT INTO archive_receipt (id, environment, release, rollout_id, phase, attempt, state, requested_at) \
         VALUES ($1, $2, $3, $4, 'scheduled', 1, 'pending', now()) \
         ON CONFLICT DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(environment)
    .bind(release)
    .bind(format!("scheduled-archive-{environment}-{}", slot.timestamp()))
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// List verified generations awaiting delivery, oldest first. A new verification
/// queues its notice in the transaction that seals the corresponding receipt.
pub async fn pending_slack_deliveries(
    pg: &PostgresDb,
    environment: &str,
) -> Result<Vec<Uuid>, ReceiptError> {
    Ok(sqlx::query_scalar(
        "SELECT generation_id FROM archive_receipt_slack_delivery \
         WHERE environment = $1 AND delivered_at IS NULL AND failed_at IS NULL \
         ORDER BY queued_at, generation_id LIMIT 32",
    )
    .bind(environment)
    .fetch_all(pg.pool())
    .await?)
}

/// Read the immutable evidence for a queued generation. Do not fetch its sealed report.
pub async fn slack_delivery_receipt(
    pg: &PostgresDb,
    environment: &str,
    generation: Uuid,
) -> Result<Option<ArchiveReceipt>, ReceiptError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM archive_receipt WHERE id = ( \
         SELECT archive_receipt_id FROM archive_receipt_slack_delivery \
         WHERE environment = $1 AND generation_id = $2 AND delivered_at IS NULL AND failed_at IS NULL)"
    )))
    .bind(environment)
    .bind(generation)
    .fetch_optional(pg.pool())
    .await?;
    row.map(|row| receipt_from(&row).map(|(_, receipt)| receipt))
        .transpose()
}

/// Record a terminal delivery outcome without changing capture state.
pub async fn finish_slack_delivery(
    pg: &PostgresDb,
    environment: &str,
    generation: Uuid,
    delivered: bool,
) -> Result<(), ReceiptError> {
    sqlx::query(
        "UPDATE archive_receipt_slack_delivery SET \
            delivered_at = CASE WHEN $3 THEN now() END, failed_at = CASE WHEN NOT $3 THEN now() END \
         WHERE environment = $1 AND generation_id = $2 AND delivered_at IS NULL AND failed_at IS NULL",
    )
    .bind(environment)
    .bind(generation)
    .bind(delivered)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// The oldest database cutoff of the newest verified scheduled pair.
/// Rollout receipts and pairs with a future source cutoff are excluded.
pub async fn latest_scheduled_cutoff(
    pg: &PostgresDb,
    environment: &str,
    as_of: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, ReceiptError> {
    Ok(sqlx::query_scalar(
        "SELECT max(least(navigator_cutoff_at, forgejo_cutoff_at)) FROM archive_receipt \
         WHERE environment = $1 AND phase = 'scheduled' AND state = 'verified' \
         AND navigator_cutoff_at <= $2 AND forgejo_cutoff_at <= $2",
    )
    .bind(environment)
    .bind(as_of)
    .fetch_one(pg.pool())
    .await?)
}
