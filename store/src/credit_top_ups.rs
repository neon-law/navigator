//! [Credit Top-Ups](../../docs/glossary/credit-top-up.md): one-time Purchases
//! that add [Workspace Credit](crate::workspace_credit) to one Project.
//!
//! A top-up is paid through hosted Checkout on the Stripe account of the matter
//! state's trust route. The client pays the top-up and, as its own line,
//! Stripe's processing fee at cost, so the whole top-up reaches trust. Verified
//! payment activates the Purchase once: it credits the top-up and deposits it
//! in trust, keyed on the Purchase id. The fee Stripe actually charged is kept
//! beside the fee line; a difference is reported for the lawyer and never
//! taken from trust.

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;
use crate::workspace_credit::{self, CreditError, MICROS_PER_CENT};

/// The Offering a Credit Top-Up is recorded under.
pub const OFFERING: &str = "workspace-credit";

/// The smallest top-up, in cents.
pub const MINIMUM_CENTS: i64 = 1_000;

/// Stripe's standard rate for a domestic card: 2.9% plus 30 cents.
pub const CARD_RATE_BASIS_POINTS: i64 = 290;
pub const CARD_FIXED_CENTS: i64 = 30;

/// The processing-fee line for a top-up of `top_up_cents`: the amount that,
/// charged on top, covers Stripe's card fee on the whole payment, so the
/// top-up arrives in full. Rounded up to the cent.
#[must_use]
pub fn processing_fee_cents(top_up_cents: i64) -> i64 {
    let net = 10_000 - CARD_RATE_BASIS_POINTS;
    let charged = ((top_up_cents + CARD_FIXED_CENTS) * 10_000 + net - 1) / net;
    charged - top_up_cents
}

/// Errors opening or activating a top-up.
#[derive(Debug, thiserror::Error)]
pub enum TopUpError {
    #[error("a top-up is at least $10.00")]
    BelowMinimum,
    /// The client already has an open top-up on another Project or amount.
    #[error("finish or let expire the open top-up first")]
    OpenTopUp,
    #[error("no such top-up")]
    NotFound,
    #[error(transparent)]
    Credit(#[from] CreditError),
    #[error("purchase store: {0}")]
    Sql(#[from] sqlx::Error),
}

/// One Credit Top-Up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreditTopUp {
    pub id: Uuid,
    pub person_id: Uuid,
    pub project_id: Uuid,
    pub firm_id: Uuid,
    /// The Stripe account of the matter state's trust route.
    pub account_id: String,
    /// What reaches trust and is credited.
    pub top_up_cents: i64,
    /// The processing-fee line the client paid.
    pub fee_cents: i64,
    /// The fee Stripe charged, once payment is verified.
    pub stripe_fee_cents: Option<i64>,
    pub state: String,
    pub checkout_session_id: Option<String>,
    pub checkout_url: Option<String>,
    pub inserted_at: DateTime<Utc>,
}

impl CreditTopUp {
    /// What the client pays in all.
    #[must_use]
    pub fn charge_cents(&self) -> i64 {
        self.top_up_cents + self.fee_cents
    }
}

/// A top-up to open.
pub struct NewTopUp<'a> {
    pub person_id: Uuid,
    pub email: &'a str,
    pub project_id: Uuid,
    pub firm_id: Uuid,
    pub account_id: &'a str,
    pub top_up_cents: i64,
}

const COLUMNS: &str = "id, person_id, project_id, stripe_firm_id, stripe_account_id, \
     amount_cents, processing_fee_cents, stripe_fee_cents, state, stripe_checkout_session_id, \
     invoice_url, inserted_at";

fn from_row(row: &sqlx::postgres::PgRow) -> Result<CreditTopUp, sqlx::Error> {
    Ok(CreditTopUp {
        id: row.try_get("id")?,
        person_id: row.try_get("person_id")?,
        project_id: row.try_get("project_id")?,
        firm_id: row.try_get("stripe_firm_id")?,
        account_id: row.try_get("stripe_account_id")?,
        top_up_cents: row.try_get("amount_cents")?,
        fee_cents: row.try_get("processing_fee_cents")?,
        stripe_fee_cents: row.try_get("stripe_fee_cents")?,
        state: row.try_get("state")?,
        checkout_session_id: row.try_get("stripe_checkout_session_id")?,
        checkout_url: row.try_get("invoice_url")?,
        inserted_at: row.try_get("inserted_at")?,
    })
}

/// Reserve a top-up before the provider call. A client's open top-up of the
/// same amount on the same Project is returned again, so a retry reuses its
/// Checkout.
///
/// # Errors
///
/// [`TopUpError::BelowMinimum`] under $10; [`TopUpError::OpenTopUp`] while a
/// different top-up is open.
pub async fn open(
    pg: &PostgresDb,
    new: &NewTopUp<'_>,
    now: DateTime<Utc>,
) -> Result<CreditTopUp, TopUpError> {
    if new.top_up_cents < MINIMUM_CENTS {
        return Err(TopUpError::BelowMinimum);
    }
    sqlx::query(
        "INSERT INTO purchase (id, person_id, email, offering, offering_name, cadence, \
         amount_cents, currency, account_code, state, inserted_at, updated_at, \
         stripe_firm_id, stripe_account_id, project_id, processing_fee_cents) \
         VALUES ($1, $2, $3, $4, 'Workspace credit', 'once', $5, 'USD', 'trust', 'invoicing', \
         $6, $6, $7, $8, $9, $10) \
         ON CONFLICT (person_id, offering) WHERE state IN ('invoicing', 'invoiced') DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(new.person_id)
    .bind(new.email)
    .bind(OFFERING)
    .bind(new.top_up_cents)
    .bind(now)
    .bind(new.firm_id)
    .bind(new.account_id)
    .bind(new.project_id)
    .bind(processing_fee_cents(new.top_up_cents))
    .execute(pg.pool())
    .await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM purchase WHERE person_id = $1 AND offering = $2 \
         AND state IN ('invoicing', 'invoiced')"
    )))
    .bind(new.person_id)
    .bind(OFFERING)
    .fetch_one(pg.pool())
    .await?;
    let open = from_row(&row)?;
    if open.project_id != new.project_id
        || open.top_up_cents != new.top_up_cents
        || open.firm_id != new.firm_id
        || open.account_id != new.account_id
    {
        return Err(TopUpError::OpenTopUp);
    }
    Ok(open)
}

/// One top-up, or `None` when the Purchase is not a top-up.
///
/// # Errors
///
/// [`TopUpError::Sql`] when the read fails.
pub async fn get(pg: &PostgresDb, id: Uuid) -> Result<Option<CreditTopUp>, TopUpError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM purchase WHERE id = $1 AND project_id IS NOT NULL"
    )))
    .bind(id)
    .fetch_optional(pg.pool())
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// The Project's top-ups waiting on Stripe, oldest first.
///
/// # Errors
///
/// [`TopUpError::Sql`] when the read fails.
pub async fn pending_for_project(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<CreditTopUp>, TopUpError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM purchase WHERE project_id = $1 AND state = 'invoiced' \
         ORDER BY inserted_at, id"
    )))
    .bind(project_id)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

/// What activating a top-up did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activation {
    /// Whether this call credited the top-up (false on a replay).
    pub credited: bool,
    /// Stripe's fee less the fee line the client paid. Non-zero is reported
    /// for the lawyer; trust is unchanged either way.
    pub fee_difference_cents: i64,
}

/// Activate a top-up whose Checkout `session` Stripe confirmed paid in full,
/// with `stripe_fee_cents` read from its balance transaction: credit the
/// top-up and deposit it in trust, once.
///
/// # Errors
///
/// [`TopUpError::NotFound`] when the top-up is not bound to that session;
/// [`TopUpError::Credit`] when crediting or the trust deposit fails.
pub async fn activate(
    store: &ApplicationStore,
    pg: &PostgresDb,
    id: Uuid,
    session: &str,
    stripe_fee_cents: i64,
    now: DateTime<Utc>,
) -> Result<Activation, TopUpError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE purchase SET state = 'active', activated_at = COALESCE(activated_at, $3), \
         stripe_fee_cents = COALESCE(stripe_fee_cents, $4), updated_at = $3 \
         WHERE id = $1 AND project_id IS NOT NULL AND stripe_checkout_session_id = $2 \
         AND state IN ('invoiced', 'active') RETURNING {COLUMNS}"
    )))
    .bind(id)
    .bind(session)
    .bind(now)
    .bind(stripe_fee_cents)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(TopUpError::NotFound)?;
    let top_up = from_row(&row)?;
    let credited = workspace_credit::top_up(
        store,
        pg,
        top_up.firm_id,
        top_up.project_id,
        top_up.top_up_cents * MICROS_PER_CENT,
        &top_up.id.to_string(),
    )
    .await?;
    let fee_difference_cents =
        top_up.stripe_fee_cents.unwrap_or(stripe_fee_cents) - top_up.fee_cents;
    if fee_difference_cents != 0 {
        tracing::warn!(
            purchase = %top_up.id,
            fee_difference_cents,
            "credit top-up: Stripe's fee differs from the fee line; trust is unchanged"
        );
    }
    Ok(Activation {
        credited,
        fee_difference_cents,
    })
}

/// Active top-ups on the Firm whose Stripe fee differs from the fee line the
/// client paid, for the lawyer: (Purchase, Project, fee line, Stripe's fee).
///
/// # Errors
///
/// [`TopUpError::Sql`] when the read fails.
pub async fn fee_differences(
    pg: &PostgresDb,
    firm_id: Uuid,
) -> Result<Vec<(Uuid, Uuid, i64, i64)>, TopUpError> {
    Ok(sqlx::query_as(
        "SELECT id, project_id, processing_fee_cents, stripe_fee_cents FROM purchase \
         WHERE stripe_firm_id = $1 AND project_id IS NOT NULL AND state = 'active' \
         AND stripe_fee_cents <> processing_fee_cents ORDER BY activated_at, id",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?)
}

#[cfg(test)]
#[path = "credit_top_ups_tests.rs"]
mod tests;
