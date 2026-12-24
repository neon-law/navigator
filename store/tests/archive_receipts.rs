//! Archive Receipts against real PostgreSQL: idempotent requests per rollout and phase, one worker claim at a time,
//! and final receipts that never change.
use chrono::{Duration, Utc};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::PgPool;
use store::archive_receipts::{
    self as receipts, Phase, ReceiptError, State, VerificationScope, VerifiedFacts,
};
use store::postgres::PostgresDb;
use uuid::Uuid;

async fn database() -> (PostgresDb, Uuid) {
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(store::test_support::postgres_test_port())
        .username("postgres")
        .password("synthetic")
        .database(
            &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
        )
        .ssl_mode(PgSslMode::Disable);
    let admin = PgPool::connect_with(options.clone()).await.unwrap();
    let name = format!("archive_receipt_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let pg = PostgresDb::connect(options.database(&name)).await.unwrap();
    pg.migrate_embedded(None).await.unwrap();
    let operator = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id, name, email) VALUES ($1, 'Operator', 'operator@example.com')",
    )
    .bind(operator)
    .execute(pg.pool())
    .await
    .unwrap();
    (pg, operator)
}

fn facts(generation: Uuid) -> VerifiedFacts {
    let now = Utc::now();
    VerifiedFacts {
        generation_id: generation,
        inventory_sha256: "a".repeat(64),
        navigator_cutoff_at: now - Duration::minutes(2),
        forgejo_cutoff_at: now - Duration::minutes(1),
        verified_at: now,
        objects: 2100,
        tables: 525,
        rows: 345_049,
        verification_scope: VerificationScope::SealedLocal,
    }
}

#[tokio::test]
async fn a_retried_request_returns_the_same_attempt_until_it_fails() {
    let (pg, operator) = database().await;
    let now = Utc::now();
    let request = |release: &'static str, phase| {
        receipts::request(
            &pg,
            "staging",
            release,
            "navigator-fleet-26.12.9",
            phase,
            operator,
            now,
        )
    };
    let first = request("26.12.9", Phase::Pre).await.unwrap();
    assert_eq!((first.state, first.attempt), (State::Pending, 1));
    assert_eq!(request("26.12.9", Phase::Pre).await.unwrap(), first);
    assert!(matches!(
        request("26.12.10", Phase::Post).await,
        Err(ReceiptError::ReleaseConflict(bound)) if bound == "26.12.9"
    ));

    let claim = receipts::claim_next(&pg, now)
        .await
        .unwrap()
        .expect("one pending");
    assert!(
        receipts::claim_next(&pg, now).await.unwrap().is_none(),
        "claimed once"
    );
    let failed = receipts::record_failed(&pg, claim.id, "capture_failed", now)
        .await
        .unwrap();
    assert_eq!(failed.failure.as_deref(), Some("capture_failed"));
    assert_eq!(
        receipts::latest(&pg, "navigator-fleet-26.12.9", Phase::Pre)
            .await
            .unwrap()
            .map(|receipt| receipt.state),
        Some(State::Failed),
        "a failure stays visible until a retry"
    );

    let retry = request("26.12.9", Phase::Pre).await.unwrap();
    assert_eq!((retry.state, retry.attempt), (State::Pending, 2));
    let claim = receipts::claim_next(&pg, now).await.unwrap().unwrap();
    receipts::record_sealed(&pg, claim.id, &serde_json::json!({"private": true}))
        .await
        .unwrap();
    let generation = Uuid::now_v7();
    let verified = receipts::record_verified(&pg, claim.id, &facts(generation), now)
        .await
        .unwrap();
    assert_eq!(verified.verified.unwrap().generation_id, generation);
    assert_eq!(
        request("26.12.9", Phase::Pre).await.unwrap().attempt,
        2,
        "a verified receipt is returned, not recaptured"
    );
}

#[tokio::test]
async fn completed_receipts_are_immutable_and_lost_claims_are_reclaimed() {
    let (pg, operator) = database().await;
    let now = Utc::now();
    receipts::request(
        &pg,
        "production",
        "26.12.9",
        "fleet-26.12.9",
        Phase::Post,
        operator,
        now,
    )
    .await
    .unwrap();
    let lost = receipts::claim_next(&pg, now - Duration::hours(1))
        .await
        .unwrap()
        .unwrap();
    let reclaimed = receipts::claim_next(&pg, now).await.unwrap().unwrap();
    assert_eq!(lost.id, reclaimed.id, "a stale claim is claimed again");
    receipts::record_verified(&pg, reclaimed.id, &facts(Uuid::now_v7()), now)
        .await
        .unwrap();
    assert!(matches!(
        receipts::record_failed(&pg, reclaimed.id, "late_worker", now).await,
        Err(ReceiptError::NotClaimed)
    ));
    for statement in [
        "UPDATE archive_receipt SET row_count = 1",
        "UPDATE archive_receipt SET release = '26.12.10'",
        "DELETE FROM archive_receipt",
    ] {
        assert!(
            sqlx::query(statement).execute(pg.pool()).await.is_err(),
            "{statement}"
        );
    }
    assert!(matches!(
        receipts::request(
            &pg,
            "production",
            "26.12.9",
            "Bad Id",
            Phase::Pre,
            operator,
            now
        )
        .await,
        Err(ReceiptError::InvalidRolloutId)
    ));
}

#[tokio::test]
async fn a_scheduled_capture_is_admitted_once_per_slot_and_queues_one_slack_delivery() {
    let (pg, operator) = database().await;
    let now = Utc::now();
    let slot = now - Duration::hours(1);
    assert!(matches!(
        receipts::request_scheduled(&pg, "staging", "not a release", slot).await,
        Err(ReceiptError::InvalidRelease)
    ));
    let reserved = |rollout: &'static str, release: &'static str, phase| {
        receipts::request(&pg, "staging", release, rollout, phase, operator, now)
    };
    assert!(matches!(
        reserved("fleet-26.12.9", "26.12.9", Phase::Scheduled).await,
        Err(ReceiptError::ReservedSchedule)
    ));
    assert!(matches!(
        reserved("scheduled-archive-staging-1", "26.12.9", Phase::Pre).await,
        Err(ReceiptError::ReservedSchedule)
    ));
    assert!(matches!(
        reserved("fleet-26.12.9", "december", Phase::Pre).await,
        Err(ReceiptError::InvalidRelease)
    ));
    assert_eq!(
        receipts::latest_scheduled_cutoff(&pg, "staging", now)
            .await
            .unwrap(),
        None
    );

    for _ in 0..2 {
        receipts::request_scheduled(&pg, "staging", "26.12.9", slot)
            .await
            .unwrap();
    }
    let claim = receipts::claim_next(&pg, now).await.unwrap().unwrap();
    assert_eq!(claim.receipt.phase, Phase::Scheduled);
    assert!(receipts::claim_next(&pg, now).await.unwrap().is_none());
    assert!(matches!(
        receipts::record_sealed(&pg, Uuid::now_v7(), &serde_json::json!({})).await,
        Err(ReceiptError::NotClaimed)
    ));
    assert!(receipts::pending_slack_deliveries(&pg, "staging")
        .await
        .unwrap()
        .is_empty());

    let generation = Uuid::now_v7();
    let verified = facts(generation);
    receipts::record_verified(&pg, claim.id, &verified, now)
        .await
        .unwrap();
    // PostgreSQL keeps microseconds, so the cutoff is compared at that precision.
    let cutoff = receipts::latest_scheduled_cutoff(&pg, "staging", now)
        .await
        .unwrap();
    assert_eq!(
        cutoff.map(|at| at.timestamp_micros()),
        Some(verified.navigator_cutoff_at.timestamp_micros())
    );
    assert_eq!(
        receipts::latest_scheduled_cutoff(&pg, "production", now)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        receipts::pending_slack_deliveries(&pg, "staging")
            .await
            .unwrap(),
        [generation]
    );
    let queued = receipts::slack_delivery_receipt(&pg, "staging", generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.verified.unwrap().generation_id, generation);

    receipts::finish_slack_delivery(&pg, "staging", generation, true)
        .await
        .unwrap();
    assert!(receipts::pending_slack_deliveries(&pg, "staging")
        .await
        .unwrap()
        .is_empty());
    assert!(receipts::slack_delivery_receipt(&pg, "staging", generation)
        .await
        .unwrap()
        .is_none());
}

/// Two workers that ask for one slot at once can collide on the open-attempt
/// index before the attempt number. A slot already open under another attempt
/// meets that index alone.
#[tokio::test]
async fn a_scheduled_capture_leaves_a_slot_that_is_already_open_alone() {
    let (pg, _) = database().await;
    let slot = Utc::now() - Duration::hours(1);
    let rollout = format!("scheduled-archive-staging-{}", slot.timestamp());
    let open = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO archive_receipt (id, environment, release, rollout_id, phase, attempt, state, requested_at) \
         VALUES ($1, 'staging', '26.12.9', $2, 'scheduled', 2, 'pending', now())",
    )
    .bind(open)
    .bind(&rollout)
    .execute(pg.pool())
    .await
    .unwrap();
    receipts::request_scheduled(&pg, "staging", "26.12.9", slot)
        .await
        .unwrap();
    let held: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM archive_receipt WHERE rollout_id = $1")
            .bind(&rollout)
            .fetch_all(pg.pool())
            .await
            .unwrap();
    assert_eq!(held, [open]);
}
