//! Purchases already sold directly to a Person, reconciled against real
//! PostgreSQL: active only once paid, and only for the paid period.
use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::PgPool;
use store::postgres::PostgresDb;
use store::purchases::{self, PurchaseError, PurchaseState};
use uuid::Uuid;

async fn database() -> PostgresDb {
    database_through(None).await
}

async fn database_through(through: Option<i64>) -> PostgresDb {
    let port = store::test_support::postgres_test_port();
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("synthetic")
        .database(
            &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
        )
        .ssl_mode(PgSslMode::Disable);
    let admin = PgPool::connect_with(options.clone()).await.unwrap();
    let name = format!("purchase_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let pg = PostgresDb::connect(options.database(&name)).await.unwrap();
    pg.migrate_embedded(through).await.unwrap();
    pg
}

const MONTHLY: &str = "delete-your-data-monthly";

/// A consultation Stripe invoiced, or a plan with an open hosted Checkout.
async fn sold(pg: &PostgresDb, offering: &str, now: DateTime<Utc>) -> purchases::Purchase {
    let id = Uuid::new_v4();
    let (cadence, invoice, checkout, terms) = match offering {
        "consultation" => ("once", Some(format!("in_{}", id.simple())), None, None),
        _ => (
            "month",
            None,
            Some(format!("cs_test_{}", id.simple())),
            Some("Accepted terms"),
        ),
    };
    sqlx::query(
        "INSERT INTO purchase (id, person_id, email, offering, offering_name, cadence, \
         amount_cents, currency, account_code, state, inserted_at, updated_at, stripe_firm_id, \
         stripe_account_id, stripe_invoice_id, stripe_checkout_session_id, renewal_terms, \
         renewal_consented_at) \
         VALUES ($1, $2, 'client@example.com', $3, $3, $4, 2900, 'USD', '200', 'invoiced', $5, $5, \
         $6, 'acct_synthetic', $7, $8, $9, CASE WHEN $9 IS NOT NULL THEN $5 END)",
    )
    .bind(id)
    .bind(Uuid::new_v4())
    .bind(offering)
    .bind(cadence)
    .bind(now)
    .bind(Uuid::new_v4())
    .bind(invoice)
    .bind(checkout)
    .bind(terms)
    .execute(pg.pool())
    .await
    .unwrap();
    purchases::get(pg, id).await.unwrap()
}

fn session(plan: &purchases::Purchase) -> String {
    let stripe = plan.stripe.as_ref().unwrap();
    stripe.checkout_session_id.clone().unwrap()
}

#[tokio::test]
async fn a_paid_invoice_activates_its_purchase_once() {
    let pg = database().await;
    let now = Utc.with_ymd_and_hms(2026, 10, 20, 12, 0, 0).unwrap();
    let consultation = sold(&pg, "consultation", now).await;
    let plan = sold(&pg, MONTHLY, now).await;
    let active = purchases::activate_stripe_invoice(&pg, consultation.id, now)
        .await
        .unwrap();
    assert!(active.is_active(now));
    let replay =
        purchases::activate_stripe_invoice(&pg, consultation.id, now + TimeDelta::minutes(5))
            .await
            .unwrap();
    assert_eq!(replay.activated_at, Some(now));
    assert!(
        matches!(
            purchases::activate_stripe_invoice(&pg, plan.id, now).await,
            Err(PurchaseError::NotFound)
        ),
        "a plan activates only through its verified subscription"
    );
    pg.pool().close().await;
}

/// The monthly credit reset needs every state: `active` makes a subscriber,
/// and an unpaid plan still names who an overage bills.
#[tokio::test]
async fn for_offerings_lists_plans_in_every_state_and_no_other_offering() {
    let pg = database().await;
    let now = Utc::now();
    let unpaid = sold(&pg, MONTHLY, now).await;
    let expired = sold(&pg, "delete-your-data-annual", now).await;
    purchases::expire_stripe_checkout(&pg, expired.id, &session(&expired), now)
        .await
        .unwrap();
    sold(&pg, "consultation", now).await;
    let listed: std::collections::BTreeSet<Uuid> =
        purchases::for_offerings(&pg, &purchases::DELETE_YOUR_DATA_OFFERINGS)
            .await
            .unwrap()
            .iter()
            .map(|purchase| purchase.id)
            .collect();
    assert_eq!(listed, [unpaid.id, expired.id].into());
    pg.pool().close().await;
}

#[tokio::test]
async fn verified_paid_time_and_cancellation_preserve_subscription_identity() {
    let pg = database().await;
    let now = Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap();
    let row = sold(&pg, MONTHLY, now).await;
    let end = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    let active = purchases::sync_stripe(
        &pg,
        row.id,
        purchases::StripeObservation {
            customer: "cus_synthetic",
            subscription: "sub_synthetic",
            paid_through: end,
            cancelling: false,
        },
        now,
    )
    .await
    .unwrap();
    assert!(active.is_active(end - TimeDelta::seconds(1)));
    assert!(!active.is_active(end));
    let attempted = now + TimeDelta::minutes(5);
    purchases::touch(&pg, row.id, attempted).await.unwrap();
    let refreshed_queue = purchases::payment_refresh_queue(&pg, 10).await.unwrap();
    assert_eq!(refreshed_queue.len(), 1);
    assert_eq!(refreshed_queue[0].id, row.id);
    assert_eq!(
        refreshed_queue[0].updated_at.timestamp_micros(),
        attempted.timestamp_micros()
    );
    assert!(purchases::sync_stripe(
        &pg,
        row.id,
        purchases::StripeObservation {
            customer: "cus_other",
            subscription: "sub_other",
            paid_through: end,
            cancelling: false,
        },
        now
    )
    .await
    .is_err());
    let cancelling = purchases::sync_stripe(
        &pg,
        row.id,
        purchases::StripeObservation {
            customer: "cus_synthetic",
            subscription: "sub_synthetic",
            paid_through: end,
            cancelling: true,
        },
        now,
    )
    .await
    .unwrap();
    assert!(cancelling.is_active(now));
    assert!(cancelling.is_active(end - TimeDelta::seconds(1)));
    assert!(!cancelling.is_active(end));
    assert!(cancelling.stripe.unwrap().cancel_at_period_end);
    pg.pool().close().await;
}

/// Migrating purchases retains paid access and releases unanswered reservations.
#[tokio::test]
async fn migrated_purchases_preserve_paid_access() {
    let pg = database_through(Some(20_261_128_010_000)).await;
    let now = Utc.with_ymd_and_hms(2026, 11, 1, 12, 0, 0).unwrap();
    let person = Uuid::new_v4();
    let insert = |offering: &str,
                  cadence: &str,
                  state: &str,
                  invoice: Option<&str>,
                  repeating: Option<&str>| {
        let (offering, cadence, state) =
            (offering.to_owned(), cadence.to_owned(), state.to_owned());
        let (invoice, repeating) = (invoice.map(str::to_owned), repeating.map(str::to_owned));
        let pg = pg.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO purchase VALUES ($1, $2, 'client@example.com', $3, $3, $4, \
                 2900, 'USD', '200', $5, 'contact-legacy', $6, NULL, $7, $8, $8, \
                 CASE WHEN $5 = 'active' THEN $8 ELSE NULL END)",
            )
            .bind(id)
            .bind(person)
            .bind(offering)
            .bind(cadence)
            .bind(state)
            .bind(invoice)
            .bind(repeating)
            .bind(now)
            .execute(pg.pool())
            .await
            .unwrap();
            id
        }
    };
    let unpaid = insert(
        "consultation",
        "once",
        "invoiced",
        Some("external-unpaid"),
        None,
    )
    .await;
    let unanswered = insert("second-consultation", "once", "invoicing", None, None).await;
    let paid_plan = insert(
        "delete-your-data-monthly",
        "month",
        "active",
        Some("external-paid"),
        Some("external-recurring"),
    )
    .await;
    pg.migrate_embedded(None).await.unwrap();

    for id in [unpaid, unanswered] {
        assert_eq!(
            purchases::get(&pg, id).await.unwrap().state,
            PurchaseState::Expired
        );
    }
    let plan_row = purchases::get(&pg, paid_plan).await.unwrap();
    assert_eq!(plan_row.state, PurchaseState::Active);
    assert!(plan_row.stripe.is_none() && plan_row.stripe_invoice.is_none());
    let history: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT external_invoice_id, external_recurring_invoice_id FROM purchase WHERE id = $1",
    )
    .bind(paid_plan)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(
        history,
        (
            Some("external-paid".into()),
            Some("external-recurring".into())
        )
    );
    pg.pool().close().await;
}

#[tokio::test]
async fn only_an_unpaid_checkout_expires_and_only_by_its_own_session() {
    let pg = database().await;
    let now = Utc::now();
    let row = sold(&pg, MONTHLY, now).await;
    assert!(
        purchases::expire_stripe_checkout(&pg, row.id, "cs_test_other", now)
            .await
            .is_err()
    );
    let paid = purchases::StripeObservation {
        customer: "cus_synthetic",
        subscription: "sub_synthetic",
        paid_through: now + TimeDelta::days(30),
        cancelling: false,
    };
    purchases::sync_stripe(&pg, row.id, paid, now)
        .await
        .unwrap();
    assert!(
        purchases::expire_stripe_checkout(&pg, row.id, &session(&row), now)
            .await
            .is_err()
    );
    pg.pool().close().await;
}

#[tokio::test]
async fn a_clients_purchases_list_newest_first_and_an_unreadable_store_is_an_error() {
    let pg = database().await;
    let now = Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap();
    let first = sold(&pg, "consultation", now).await;
    let second = sold(&pg, "consultation", now + TimeDelta::days(1)).await;
    let other = sold(&pg, "consultation", now).await;
    sqlx::query("UPDATE purchase SET person_id=$1, offering='delete-your-data-annual' WHERE id=$2")
        .bind(first.person_id)
        .bind(second.id)
        .execute(pg.pool())
        .await
        .unwrap();
    let listed: Vec<Uuid> = purchases::for_person(&pg, first.person_id)
        .await
        .unwrap()
        .iter()
        .map(|purchase| purchase.id)
        .collect();
    assert_eq!(listed, [second.id, first.id]);
    assert!(!listed.contains(&other.id));

    // A state this release does not know is refused, never read as paid.
    sqlx::raw_sql(
        "ALTER TABLE purchase DROP CONSTRAINT purchase_state_check; UPDATE purchase SET state='held'",
    )
    .execute(pg.pool())
    .await
    .unwrap();
    assert!(matches!(
        purchases::get(&pg, first.id).await,
        Err(PurchaseError::Store(reason)) if reason == "unrecognized purchase state"
    ));
    pg.pool().close().await;
    assert!(matches!(
        purchases::for_person(&pg, first.person_id).await,
        Err(PurchaseError::Store(_))
    ));
}
