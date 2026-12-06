//! One month's Workspace Credit book, for the monthly reconciliation against
//! the GCP billing export and the IOLTA mirror.
//!
//! Completion debits are what the export is compared to. Every debit's trust
//! cents must equal the month's earned workspace draws in trust, and each
//! Project's balance, rounded down to the cent, must equal its unearned
//! workspace funds in trust. A difference is reported, never corrected here.

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use super::{balance_in, trust_position, CreditError, MICROS_PER_CENT, TRUST_PHASE};
use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;
use crate::trust::{self, MovementKind};

/// A Project whose Workspace Credit and trust disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub project_id: Uuid,
    /// The settled balance rounded down to the cent.
    pub credit_cents: i64,
    pub trust_unearned_cents: i64,
}

/// One model's priced usage for the month, by SKU class, in micros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelUsage {
    pub model: String,
    pub input_micros: i64,
    pub output_micros: i64,
    pub cache_write_micros: i64,
    pub cache_read_micros: i64,
}

/// The month's book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonthBook {
    /// Completion debits: what the client paid for model usage.
    pub completion_debit_micros: i64,
    /// Cents every debit (completions and close-outs) drew from trust.
    pub debit_trust_cents: i64,
    /// Earned workspace draws the trust ledger holds for the month.
    pub trust_draw_cents: i64,
    pub usage: Vec<ModelUsage>,
    pub mismatches: Vec<Mismatch>,
}

/// The book for `period` (`YYYY-MM`), whose movements fall in `[from, to)`.
///
/// # Errors
///
/// [`CreditError::Sql`] or [`CreditError::Trust`] when a read fails.
pub async fn month_book(
    store: &ApplicationStore,
    pg: &PostgresDb,
    period: &str,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> Result<MonthBook, CreditError> {
    let row = sqlx::query(
        "SELECT coalesce(sum(amount_micros) FILTER (WHERE reservation_id IS NOT NULL), 0)::BIGINT AS completions, \
                coalesce(sum(trust_cents), 0)::BIGINT AS trust_cents \
         FROM workspace_credit_movement WHERE kind = 'debit' AND inserted_at >= $1 AND inserted_at < $2",
    )
    .bind(from)
    .bind(to)
    .fetch_one(&pg.0)
    .await?;
    let mut book = MonthBook {
        completion_debit_micros: row.try_get("completions")?,
        debit_trust_cents: row.try_get("trust_cents")?,
        usage: usage(pg, period).await?,
        ..MonthBook::default()
    };
    let projects: Vec<Uuid> =
        sqlx::query_scalar("SELECT DISTINCT project_id FROM workspace_credit_movement ORDER BY 1")
            .fetch_all(&pg.0)
            .await?;
    for project_id in projects {
        book.trust_draw_cents += draws(store, project_id, from, to).await?;
        let mut tx = pg.0.begin().await?;
        let credit_cents = balance_in(&mut tx, project_id)
            .await?
            .settled_micros
            .div_euclid(MICROS_PER_CENT);
        tx.commit().await?;
        let trust_unearned_cents = trust_position(store, project_id).await?.unearned_cents();
        if credit_cents != trust_unearned_cents {
            book.mismatches.push(Mismatch {
                project_id,
                credit_cents,
                trust_unearned_cents,
            });
        }
    }
    Ok(book)
}

async fn draws(
    store: &ApplicationStore,
    project_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<i64, CreditError> {
    Ok(trust::movements_for_project(store, project_id)
        .await
        .map_err(CreditError::Trust)?
        .into_iter()
        .filter(|movement| {
            movement.kind == MovementKind::EarnedDraw
                && movement.phase.as_deref() == Some(TRUST_PHASE)
                && DateTime::parse_from_rfc3339(&movement.occurred_at)
                    .is_ok_and(|at| (from..to).contains(&at.with_timezone(&Utc)))
        })
        .map(|movement| movement.usd_value_cents)
        .sum())
}

/// Usage priced by SKU class, each class rounded up once to the micro.
async fn usage(pg: &PostgresDb, period: &str) -> Result<Vec<ModelUsage>, CreditError> {
    let rows = sqlx::query(
        "SELECT model, \
           ceil(sum(input_tokens::NUMERIC * input_rate_micros_per_mtok) / 1000000)::BIGINT AS input, \
           ceil(sum(output_tokens::NUMERIC * output_rate_micros_per_mtok) / 1000000)::BIGINT AS output, \
           ceil(sum(cache_write_5m_tokens::NUMERIC * cache_write_5m_rate_micros_per_mtok \
                  + cache_write_1h_tokens::NUMERIC * cache_write_1h_rate_micros_per_mtok) / 1000000)::BIGINT AS cache_write, \
           ceil(sum(cache_read_tokens::NUMERIC * cache_read_rate_micros_per_mtok) / 1000000)::BIGINT AS cache_read \
         FROM matter_workspace_usage WHERE period = $1 GROUP BY model ORDER BY model",
    )
    .bind(period)
    .fetch_all(&pg.0)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ModelUsage {
                model: row.try_get("model")?,
                input_micros: row.try_get("input")?,
                output_micros: row.try_get("output")?,
                cache_write_micros: row.try_get("cache_write")?,
                cache_read_micros: row.try_get("cache_read")?,
            })
        })
        .collect()
}
