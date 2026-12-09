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
