//! [Workspace Credit](../../docs/glossary/workspace-credit.md): a Project's
//! prepaid balance for Matter Workspace usage, in integer USD micros.
//!
//! The balance is the sum of append-only movements. A completion first
//! reserves its worst-case cost, which succeeds only when the available
//! balance covers it, then settles to its actual cost and releases the rest.
//! A reservation nobody settles expires and [`sweep_expired`] releases it.
//!
//! The credit is client money held in trust. After every movement, the
//! Project's workspace funds in trust ([`trust_position`]) equal the settled
//! balance rounded down to the cent, which is also what the client is shown.
//! So a top-up deposits its whole amount, and a debit or refund moves out of
//! trust exactly the cents the rounded-down balance falls by. A reservation is
//! not a trust movement.
//!
//! Every accessor names the Project's Firm; a Project on another Firm reads as
//! [`CreditError::NotFound`].

use chrono::{DateTime, Duration, Utc};
use sqlx::{postgres::PgRow, Row};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;
use crate::trust::{self, Movement};

mod close_out;
mod reconcile;
pub use close_out::{close_out, CloseOut};
pub use reconcile::{month_book, Mismatch, ModelUsage, MonthBook};

/// The trust phase every Workspace Credit movement carries, so the
/// workspace's funds are told apart from a retainer's.
pub const TRUST_PHASE: &str = "matter_workspace";

/// How long a reservation holds balance before the sweep releases it.
pub const RESERVATION_TTL: Duration = Duration::minutes(15);

/// Micros in one cent.
pub const MICROS_PER_CENT: i64 = 10_000;

/// Errors reading or moving Workspace Credit.
#[derive(Debug, thiserror::Error)]
pub enum CreditError {
    /// No such Project on that Firm.
    #[error("no such Project on this Firm")]
    NotFound,
    /// The available balance does not cover the amount. Nothing was written.
    #[error("workspace credit is insufficient: {available_micros} micros available")]
    Insufficient { available_micros: i64 },
    /// A reservation was already settled, released, or swept.
    #[error("the reservation is no longer open")]
    ReservationClosed,
    /// The amount is negative, or a top-up is not whole cents.
    #[error("{0}")]
    Invalid(&'static str),
    /// The matter has no engagement notation to anchor trust postings to.
    #[error("the matter has no engagement to hold trust funds against")]
    NoTrustAnchor,
    #[error("trust ledger: {0}")]
    Trust(String),
    #[error("PostgreSQL query: {0}")]
    Sql(#[from] sqlx::Error),
}

impl From<Box<trust::TrustLedgerError>> for CreditError {
    fn from(error: Box<trust::TrustLedgerError>) -> Self {
        Self::Trust(error.to_string())
    }
}

/// A Project's Workspace Credit at one moment, in micros.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balance {
    /// Settled balance: top-ups and adjustments less debits and refunds.
    pub settled_micros: i64,
    /// Held by open reservations.
    pub reserved_micros: i64,
}

impl Balance {
    /// What a new reservation may draw on.
    #[must_use]
    pub fn available_micros(&self) -> i64 {
        self.settled_micros - self.reserved_micros
    }

    /// The balance the client sees: the settled balance rounded down to the
    /// cent.
    #[must_use]
    pub fn display_cents(&self) -> i64 {
        self.settled_micros.div_euclid(MICROS_PER_CENT)
    }
}

/// An open hold on available balance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub id: Uuid,
    pub project_id: Uuid,
    pub amount_micros: i64,
    pub expires_at: DateTime<Utc>,
}

const BALANCE: &str = "SELECT \
     coalesce(sum(CASE kind WHEN 'top_up' THEN amount_micros WHEN 'adjustment' THEN amount_micros \
                            WHEN 'debit' THEN -amount_micros WHEN 'refund' THEN -amount_micros \
                            ELSE 0 END), 0)::BIGINT AS settled, \
     coalesce(sum(CASE WHEN kind = 'reservation' AND NOT EXISTS ( \
                     SELECT 1 FROM workspace_credit_movement s WHERE s.reservation_id = m.id) \
                  THEN amount_micros ELSE 0 END), 0)::BIGINT AS reserved \
     FROM workspace_credit_movement m WHERE project_id = $1";

fn balance_row(row: &PgRow) -> Result<Balance, sqlx::Error> {
    Ok(Balance {
        settled_micros: row.try_get("settled")?,
        reserved_micros: row.try_get("reserved")?,
    })
}

/// Confirm the Project belongs to the Firm.
async fn on_firm<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    firm_id: Uuid,
    project_id: Uuid,
) -> Result<(), CreditError> {
    let found: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM project WHERE id = $1 AND firm_id = $2")
            .bind(project_id)
            .bind(firm_id)
            .fetch_optional(executor)
            .await?;
    found.map(|_| ()).ok_or(CreditError::NotFound)
}

/// Open a transaction that holds the Project's credit lock, so balance checks
/// and writes for one Project never interleave.
async fn locked(
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, CreditError> {
    let mut tx = pg.0.begin().await?;
    on_firm(&mut *tx, firm_id, project_id).await?;
    lock_project(&mut tx, project_id).await?;
    Ok(tx)
}

async fn lock_project(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('workspace_credit:' || $1::TEXT, 0))",
    )
    .bind(project)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn balance_in(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    project_id: Uuid,
) -> Result<Balance, CreditError> {
    let row = sqlx::query(BALANCE)
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(balance_row(&row)?)
}

/// A Project's balance.
///
/// # Errors
///
/// [`CreditError::NotFound`] when the Project is not on the Firm.
pub async fn balance(
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
) -> Result<Balance, CreditError> {
    on_firm(&pg.0, firm_id, project_id).await?;
    let row = sqlx::query(BALANCE)
        .bind(project_id)
        .fetch_one(&pg.0)
        .await?;
    Ok(balance_row(&row)?)
}

/// The cents of trust that move when the settled balance goes from `before`
/// to `after`: the change in the rounded-down balance.
fn trust_delta_cents(before: i64, after: i64) -> i64 {
    after.div_euclid(MICROS_PER_CENT) - before.div_euclid(MICROS_PER_CENT)
}

/// One settled movement and its trust posting.
struct Settled {
    id: Uuid,
    trust_cents: i64,
    created: bool,
}

/// Write one settled movement (top-up, debit, or refund) under the lock,
/// idempotently on `(kind, key)`, recording the trust cents it moves.
async fn write_settled(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    project_id: Uuid,
    kind: &str,
    amount_micros: i64,
    key: &str,
    reservation_id: Option<Uuid>,
    personal: bool,
) -> Result<Settled, CreditError> {
    if let Some(row) = sqlx::query(
        "SELECT id, trust_cents FROM workspace_credit_movement \
         WHERE project_id = $1 AND kind = $2 AND idempotency_key = $3",
    )
    .bind(project_id)
    .bind(kind)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(Settled {
            id: row.try_get("id")?,
            trust_cents: row.try_get("trust_cents")?,
            created: false,
        });
    }
    let before = balance_in(tx, project_id).await?.settled_micros;
    let after = if kind == "top_up" {
        before + amount_micros
    } else {
        before - amount_micros
    };
    let trust_cents = trust_delta_cents(before, after).abs();
    let id = Uuid::now_v7();
    let trust_posting = if personal && trust_cents > 0 {
        Some(
            serde_json::to_value(trust_movement(project_id, kind, id, trust_cents))
                .expect("invariant: a movement has only string field names"),
        )
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO workspace_credit_movement \
         (id, project_id, kind, amount_micros, idempotency_key, reservation_id, trust_cents, trust_posting) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(project_id)
    .bind(kind)
    .bind(amount_micros)
    .bind(key)
    .bind(reservation_id)
    .bind(trust_cents)
    .bind(trust_posting)
    .execute(&mut **tx)
    .await?;
    Ok(Settled {
        id,
        trust_cents,
        created: true,
    })
}

/// Post a settled movement's trust leg, idempotently on the movement id.
async fn post_trust(
    store: &ApplicationStore,
    project_id: Uuid,
    kind: &str,
    settled: &Settled,
) -> Result<(), CreditError> {
    if settled.trust_cents == 0 {
        return Ok(());
    }
    let movement = trust_movement(project_id, kind, settled.id, settled.trust_cents);
    match trust::record_project_movement(store, project_id, &movement)
        .await
        .map_err(CreditError::Trust)?
    {
        trust::Recorded::NoAnchor => Err(CreditError::NoTrustAnchor),
        trust::Recorded::Posted | trust::Recorded::AlreadyRecorded => Ok(()),
    }
}

fn trust_movement(project_id: Uuid, kind: &str, id: Uuid, cents: i64) -> Movement {
    let now = Utc::now().to_rfc3339();
    let movement = match kind {
        "top_up" => Movement::deposit(project_id, "USD", usd(cents), cents, now),
        "refund" => Movement::refund(project_id, cents, now),
        _ => Movement::earned_draw(project_id, cents, now),
    };
    movement
        .with_phase(TRUST_PHASE)
        .with_external_ref(format!("workspace-credit:{id}"))
}

pub(crate) async fn project_trust_movements(
    store: &ApplicationStore,
    project: Uuid,
) -> Result<Vec<Movement>, String> {
    let pg = store.postgres().await.map_err(|error| error.to_string())?;
    let postings: Vec<sqlx::types::Json<Movement>> = sqlx::query_scalar(
        "SELECT trust_posting FROM workspace_credit_movement
         WHERE project_id=$1 AND trust_posting IS NOT NULL ORDER BY id",
    )
    .bind(project)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| error.to_string())?;
    Ok(postings.into_iter().map(|posting| posting.0).collect())
}

fn usd(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

async fn require_anchor(store: &ApplicationStore, project_id: Uuid) -> Result<(), CreditError> {
    trust::engagement_anchor(store, project_id)
        .await
        .map_err(CreditError::Trust)?
        .map(|_| ())
        .ok_or(CreditError::NoTrustAnchor)
}

/// Credit a top-up of `amount_micros` (whole cents) and deposit it in trust,
/// once per `key`. Returns whether this call credited it.
///
/// # Errors
///
/// [`CreditError::Invalid`] for an amount that is not positive whole cents;
/// [`CreditError::NoTrustAnchor`] for a matter with no engagement.
pub async fn top_up(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    amount_micros: i64,
    key: &str,
) -> Result<bool, CreditError> {
    if amount_micros <= 0 || amount_micros % MICROS_PER_CENT != 0 {
        return Err(CreditError::Invalid(
            "a top-up is a positive amount of whole cents",
        ));
    }
    settle_movement(store, pg, firm_id, project_id, "top_up", amount_micros, key).await
}

/// Refund `amount_micros` to the client out of credit and trust, once per
/// `key`. Returns whether this call refunded it.
///
/// # Errors
///
/// [`CreditError::Insufficient`] when the settled balance is smaller.
pub async fn refund(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    amount_micros: i64,
    key: &str,
) -> Result<bool, CreditError> {
    settle_movement(store, pg, firm_id, project_id, "refund", amount_micros, key).await
}

/// Debit `amount_micros` straight from the settled balance, once per `key`,
/// drawing the earned cents from trust: the close-out's application of the
/// balance to an outstanding invoice.
///
/// # Errors
///
/// [`CreditError::Insufficient`] when the settled balance is smaller.
pub async fn debit(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    amount_micros: i64,
    key: &str,
) -> Result<bool, CreditError> {
    settle_movement(store, pg, firm_id, project_id, "debit", amount_micros, key).await
}

async fn settle_movement(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    kind: &str,
    amount_micros: i64,
    key: &str,
) -> Result<bool, CreditError> {
    if amount_micros < 0 {
        return Err(CreditError::Invalid("an amount is never negative"));
    }
    let mut tx = locked(pg, firm_id, project_id).await?;
    let personal = crate::personal_projects::has_credit_jurisdiction(&mut tx, project_id).await?;
    if !personal {
        require_anchor(store, project_id).await?;
    }
    if kind != "top_up" {
        let available = balance_in(&mut tx, project_id).await?.available_micros();
        if available < amount_micros && !already(&mut tx, project_id, kind, key).await? {
            return Err(CreditError::Insufficient {
                available_micros: available,
            });
        }
    }
    let settled = write_settled(
        &mut tx,
        project_id,
        kind,
        amount_micros,
        key,
        None,
        personal,
    )
    .await?;
    tx.commit().await?;
    if !personal {
        post_trust(store, project_id, kind, &settled).await?;
    }
    Ok(settled.created)
}

async fn already(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    project_id: Uuid,
    kind: &str,
    key: &str,
) -> Result<bool, CreditError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM workspace_credit_movement \
         WHERE project_id = $1 AND kind = $2 AND idempotency_key = $3)",
    )
    .bind(project_id)
    .bind(kind)
    .bind(key)
    .fetch_one(&mut **tx)
    .await?)
}

/// Hold `amount_micros` of available balance for one completion, keyed by
/// `key`. Succeeds only when the available balance covers it; otherwise
/// returns [`CreditError::Insufficient`] and writes nothing. A replayed key
/// returns the reservation it made.
///
/// # Errors
///
/// [`CreditError::Insufficient`], [`CreditError::NotFound`].
pub async fn reserve(
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    amount_micros: i64,
    key: &str,
) -> Result<Reservation, CreditError> {
    if amount_micros < 0 {
        return Err(CreditError::Invalid("an amount is never negative"));
    }
    let mut tx = locked(pg, firm_id, project_id).await?;
    let existing = sqlx::query(
        "SELECT id, amount_micros, expires_at FROM workspace_credit_movement \
         WHERE project_id = $1 AND kind = 'reservation' AND idempotency_key = $2",
    )
    .bind(project_id)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = existing {
        return Ok(Reservation {
            id: row.try_get("id")?,
            project_id,
            amount_micros: row.try_get("amount_micros")?,
            expires_at: row.try_get("expires_at")?,
        });
    }
    let available = balance_in(&mut tx, project_id).await?.available_micros();
    if available < amount_micros {
        return Err(CreditError::Insufficient {
            available_micros: available,
        });
    }
    let reservation = Reservation {
        id: Uuid::now_v7(),
        project_id,
        amount_micros,
        expires_at: Utc::now() + RESERVATION_TTL,
    };
    sqlx::query(
        "INSERT INTO workspace_credit_movement \
         (id, project_id, kind, amount_micros, idempotency_key, expires_at) \
         VALUES ($1, $2, 'reservation', $3, $4, $5)",
    )
    .bind(reservation.id)
    .bind(project_id)
    .bind(amount_micros)
    .bind(key)
    .bind(reservation.expires_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(reservation)
}

/// Turn a reservation into a debit of `actual_micros`, which releases the
/// rest, and draw the earned cents from trust. A replay changes nothing.
///
/// # Errors
///
/// [`CreditError::ReservationClosed`] when the reservation was released or
/// swept; [`CreditError::Invalid`] when the actual cost exceeds it.
pub async fn settle(
    store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    reservation: &Reservation,
    actual_micros: i64,
) -> Result<(), CreditError> {
    if !(0..=reservation.amount_micros).contains(&actual_micros) {
        return Err(CreditError::Invalid(
            "a settlement is between zero and the reservation",
        ));
    }
    let project_id = reservation.project_id;
    let key = reservation.id.to_string();
    let mut tx = locked(pg, firm_id, project_id).await?;
    let personal = crate::personal_projects::has_credit_jurisdiction(&mut tx, project_id).await?;
    let closed_by: Option<String> =
        sqlx::query_scalar("SELECT kind FROM workspace_credit_movement WHERE reservation_id = $1")
            .bind(reservation.id)
            .fetch_optional(&mut *tx)
            .await?;
    let settled = match closed_by.as_deref() {
        Some("debit") => {
            write_settled(&mut tx, project_id, "debit", 0, &key, None, personal).await?
        }
        Some(_) => return Err(CreditError::ReservationClosed),
        None => {
            write_settled(
                &mut tx,
                project_id,
                "debit",
                actual_micros,
                &key,
                Some(reservation.id),
                personal,
            )
            .await?
        }
    };
    tx.commit().await?;
    if !personal {
        post_trust(store, project_id, "debit", &settled).await?;
    }
    Ok(())
}

/// Release a whole reservation, as when the completion failed: it costs
/// nothing. Releasing a closed reservation changes nothing.
///
/// # Errors
///
/// [`CreditError::NotFound`] when the Project is not on the Firm.
pub async fn release(
    pg: &PostgresDb,
    firm_id: Uuid,
    reservation: &Reservation,
) -> Result<(), CreditError> {
    let mut tx = locked(pg, firm_id, reservation.project_id).await?;
    insert_release(&mut tx, reservation.project_id, reservation.id).await?;
    tx.commit().await?;
    Ok(())
}

async fn insert_release(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    project_id: Uuid,
    reservation_id: Uuid,
) -> Result<u64, CreditError> {
    Ok(sqlx::query(
        "INSERT INTO workspace_credit_movement \
         (id, project_id, kind, amount_micros, idempotency_key, reservation_id) \
         SELECT $1, $2, 'release', r.amount_micros, r.id::TEXT, r.id \
         FROM workspace_credit_movement r WHERE r.id = $3 AND r.kind = 'reservation' \
         ON CONFLICT DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(reservation_id)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

/// Release every reservation that expired before `now` unsettled. Returns how
/// many it released.
///
/// # Errors
///
/// [`CreditError::Sql`] when a read or write fails.
pub async fn sweep_expired(pg: &PostgresDb, now: DateTime<Utc>) -> Result<u64, CreditError> {
    let expired: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.id, r.project_id FROM workspace_credit_movement r \
         WHERE r.kind = 'reservation' AND r.expires_at < $1 \
           AND NOT EXISTS (SELECT 1 FROM workspace_credit_movement s WHERE s.reservation_id = r.id)",
    )
    .bind(now)
    .fetch_all(&pg.0)
    .await?;
    let mut released = 0;
    for (reservation_id, project_id) in expired {
        let mut tx = pg.0.begin().await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('workspace_credit:' || $1::TEXT, 0))",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        released += insert_release(&mut tx, project_id, reservation_id).await?;
        tx.commit().await?;
    }
    Ok(released)
}

/// Transfer a reviewed matter balance into its client lead's personal Project.
pub async fn transfer_to_personal_project(
    pg: &PostgresDb,
    firm: Uuid,
    source: Uuid,
    destination: Uuid,
) -> Result<i64, CreditError> {
    if source == destination {
        return Err(CreditError::Invalid("a transfer requires two Projects"));
    }
    let mut tx = pg.pool().begin().await?;
    lock_transfer_projects(&mut tx, firm, source, destination).await?;
    let key = format!("workspace-credit-transfer:{source}");
    let source_balance = balance_in(&mut tx, source).await?;
    if already(&mut tx, source, "adjustment", &key).await? {
        if source_balance.settled_micros != 0 {
            return Err(CreditError::Invalid(
                "a new balance requires separate reconciliation",
            ));
        }
        return Ok(0);
    }
    let pending_purchase: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM purchase
        WHERE project_id=$1 AND processing_fee_cents IS NOT NULL AND state IN ('invoicing','invoiced'))")
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
    if source_balance.reserved_micros != 0 || pending_purchase {
        return Err(CreditError::Invalid(
            "wait for pending charges and top-ups to settle",
        ));
    }
    let micros = source_balance.settled_micros;
    if micros == 0 {
        return Ok(0);
    }
    let cents = source_balance.display_cents();
    let destination_balance = balance_in(&mut tx, destination).await?;
    if micros < 0
        || cents
            != trust_delta_cents(
                destination_balance.settled_micros,
                destination_balance.settled_micros + micros,
            )
    {
        return Err(CreditError::Invalid(
            "reconcile fractional-cent credit before transferring",
        ));
    }
    let mut movement = Movement::refund(source, cents, Utc::now().to_rfc3339())
        .with_phase(TRUST_PHASE)
        .with_external_ref(&key);
    movement.to_account = trust::trust_account(destination);
    for (project, delta, kind) in [
        (source, -micros, trust::MovementKind::TransferOut),
        (destination, micros, trust::MovementKind::TransferIn),
    ] {
        movement.kind = kind;
        movement.validate_for_project(project)?;
        let posting = (cents > 0).then(|| {
            serde_json::to_value(&movement)
                .expect("invariant: a movement has only string field names")
        });
        sqlx::query(
            "INSERT INTO workspace_credit_movement
            (id, project_id, kind, amount_micros, idempotency_key, trust_cents, trust_posting)
            VALUES ($1,$2,'adjustment',$3,$4,$5,$6)",
        )
        .bind(Uuid::now_v7())
        .bind(project)
        .bind(delta)
        .bind(&key)
        .bind(cents)
        .bind(posting)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(micros)
}

async fn lock_transfer_projects(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    firm: Uuid,
    source: Uuid,
    destination: Uuid,
) -> Result<(), CreditError> {
    let mut projects = [source, destination];
    projects.sort_unstable();
    for project in projects {
        lock_project(tx, project).await?;
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM project WHERE id=$1 AND firm_id=$2 FOR UPDATE")
                .bind(project)
                .bind(firm)
                .fetch_optional(&mut **tx)
                .await?;
        if found.is_none() {
            return Err(CreditError::NotFound);
        }
    }
    let eligible: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM project s JOIN project d ON d.id=$2
         WHERE s.id=$1 AND NOT s.self_serve AND d.self_serve AND d.status='open'
           AND s.jurisdiction_id=d.jurisdiction_id
           AND EXISTS(SELECT 1 FROM person_project_role r
              WHERE r.project_id=s.id AND r.is_client_dri AND r.person_id=d.client_dri_person_id)
           AND NOT EXISTS(SELECT 1 FROM person_project_role r
              WHERE r.project_id=s.id AND r.is_client_dri AND r.person_id<>d.client_dri_person_id)
           AND NOT EXISTS(SELECT 1 FROM purchase p WHERE p.project_id=s.id
              AND p.processing_fee_cents IS NOT NULL AND p.state='active'
              AND p.person_id<>d.client_dri_person_id))",
    )
    .bind(source)
    .bind(destination)
    .fetch_one(&mut **tx)
    .await?;
    if !eligible || !crate::personal_projects::has_credit_jurisdiction(tx, destination).await? {
        return Err(CreditError::Invalid(
            "transfer requires the client's personal Project and the same IOLTA jurisdiction",
        ));
    }
    Ok(())
}

/// The Project's workspace funds in trust: its trust movements in the
/// [`TRUST_PHASE`].
///
/// # Errors
///
/// [`CreditError::Trust`] when the trust ledger cannot be read.
pub async fn trust_position(
    store: &ApplicationStore,
    project_id: Uuid,
) -> Result<trust::Position, CreditError> {
    let movements: Vec<Movement> = trust::movements_for_project(store, project_id)
        .await
        .map_err(CreditError::Trust)?
        .into_iter()
        .filter(|movement| movement.phase.as_deref() == Some(TRUST_PHASE))
        .collect();
    Ok(trust::position(&movements)?)
}

#[cfg(test)]
#[path = "workspace_credit_tests.rs"]
mod tests;
