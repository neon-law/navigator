//! The Billing page's snapshot of confirmed Time Entries at the daily cutoff.

use chrono::{DateTime, NaiveDate, Utc};
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The calendar and cutoff used by the daily review.
pub const TIME_ZONE: chrono_tz::Tz = chrono_tz::America::New_York;

/// Capture the date once. The review marker and its totals commit together, including on a zero-entry day.
///
/// # Errors
/// Returns the database error if the snapshot cannot be recorded.
pub async fn capture(
    pg: &PostgresDb,
    day: NaiveDate,
    cutoff: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH review AS (
            INSERT INTO daily_time_review (performed_on, cutoff_at)
            VALUES ($1, $2)
            ON CONFLICT (performed_on) DO NOTHING
            RETURNING performed_on, cutoff_at
        )
        INSERT INTO daily_time_review_total (performed_on, attorney_id, project_id, minutes)
        SELECT e.performed_on, e.attorney_id, e.project_id, SUM(e.minutes)
          FROM review r
          JOIN time_entry e ON e.performed_on = r.performed_on AND e.inserted_at <= r.cutoff_at
         WHERE e.billing_status <> 'deleted'
         GROUP BY e.performed_on, e.attorney_id, e.project_id",
    )
    .bind(day)
    .bind(cutoff)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Return the review for the requested date, scoped to the signed-in attorney and visible Projects.
/// A completed review with no matching entries returns zero.
///
/// # Errors
/// Returns the database error if the review cannot be read.
pub async fn for_attorney(
    pg: &PostgresDb,
    day: NaiveDate,
    attorney: Uuid,
    projects: &[Uuid],
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(t.minutes), 0)::bigint
           FROM daily_time_review r
           LEFT JOIN daily_time_review_total t
             ON t.performed_on = r.performed_on AND t.attorney_id = $2 AND t.project_id = ANY($3)
          WHERE r.performed_on = $1
          GROUP BY r.cutoff_at",
    )
    .bind(day)
    .bind(attorney)
    .bind(projects)
    .fetch_optional(pg.pool())
    .await
}
