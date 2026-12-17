//! Paired receipt admission and Slack delivery on the real PostgreSQL/DBOS boundary.
use std::{sync::Arc, time::Duration};

use tokio::sync::Notify;

use chrono::Utc;
use store::archive_receipts::{self, State, VerificationScope, VerifiedFacts};
use uuid::Uuid;
use workflows::{
    dbos_engine::{self, iceberg_archive},
    CapturingSlackBot, SlackBot, SlackBotError, SlackChannel, SlackMessageReceipt,
};

use crate::support::{database, APP_VERSION, DEADLINE};

#[tokio::test]
#[allow(clippy::too_many_lines)] // One scenario spans capture admission, lost Slack acknowledgement, and replay.
async fn a_verified_generation_is_dispatched_once_across_scheduler_restarts() {
    let db = database().await.expect("owned disposable database");
    let pg = db.store();
    let slot = Utc::now() - chrono::Duration::days(2);

    let (first, duplicate) = tokio::join!(
        archive_receipts::request_scheduled(&pg, "staging", "26.12.13", slot),
        archive_receipts::request_scheduled(&pg, "staging", "26.12.14", slot),
    );
    first.expect("admit slot");
    duplicate.expect("same slot survives a release change");

    let capture = archive_receipts::claim_next(&pg, Utc::now())
        .await
        .expect("claim")
        .expect("one capture request");
    assert_eq!(capture.receipt.state, State::Capturing);
    assert!(archive_receipts::claim_next(&pg, Utc::now())
        .await
        .unwrap()
        .is_none());
    assert!(archive_receipts::pending_slack_deliveries(&pg, "staging")
        .await
        .unwrap()
        .is_empty());

    let failed_slot = slot - chrono::Duration::hours(12);
    archive_receipts::request_scheduled(&pg, "staging", "26.12.13", failed_slot)
        .await
        .unwrap();
    let failed = archive_receipts::claim_next(&pg, Utc::now())
        .await
        .unwrap()
        .unwrap();
    archive_receipts::record_failed(&pg, failed.id, "capture_failed", Utc::now())
        .await
        .unwrap();
    assert!(archive_receipts::pending_slack_deliveries(&pg, "staging")
        .await
        .unwrap()
        .is_empty());

    let now = Utc::now();
    let generation_id = Uuid::now_v7();
    let facts = VerifiedFacts {
        generation_id,
        inventory_sha256: "1".repeat(64),
        navigator_cutoff_at: now,
        forgejo_cutoff_at: now,
        verified_at: now,
        objects: 20,
        tables: 7,
        rows: 11,
        verification_scope: VerificationScope::SealedObjectStore,
    };
    archive_receipts::record_verified(&pg, capture.id, &facts, now)
        .await
        .unwrap();
    assert_eq!(
        archive_receipts::pending_slack_deliveries(&pg, "staging")
            .await
            .unwrap(),
        vec![generation_id],
    );
    assert!(
        archive_receipts::pending_slack_deliveries(&pg, "production")
            .await
            .unwrap()
            .is_empty()
    );

    let before_capture = now - chrono::Duration::seconds(1);
    assert!(
        archive_receipts::latest_scheduled_cutoff(&pg, "staging", before_capture)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        archive_receipts::latest_scheduled_cutoff(&pg, "staging", now)
            .await
            .unwrap()
            .map(|cutoff| cutoff.timestamp_micros()),
        Some(now.timestamp_micros()),
    );
    assert!(
        archive_receipts::latest_scheduled_cutoff(&pg, "production", now)
            .await
            .unwrap()
            .is_none()
    );

    let bot = CapturingSlackBot::new();
    let held = Arc::new(HeldSlackResponse {
        bot: bot.clone(),
        accepted: Notify::new(),
    });
    let channel = "synthetic-ops";
    let start_executor = |slack: Arc<dyn SlackBot>| {
        let postgres = pg.clone();
        let database_url = &db.url;
        async move {
            let executor = dbos::DBOS::new(dbos_engine::config(database_url, APP_VERSION));
            let start = iceberg_archive::register(
                &executor,
                iceberg_archive::Context::new(
                    postgres,
                    "staging",
                    "26.12.13".into(),
                    slack,
                    channel.into(),
                ),
            )
            .unwrap();
            executor.launch().await.unwrap();
            let stop = dbos::CancellationToken::new();
            let tasks = start(stop.clone());
            (executor, stop, tasks)
        }
    };
    let (executor, stop, tasks) = start_executor(held.clone()).await;
    tokio::time::timeout(DEADLINE, held.accepted.notified())
        .await
        .expect("Slack accepted the notice before its response was lost");
    stop.cancel();
    tasks.await.unwrap();
    executor.shutdown().await;
    assert_eq!(
        archive_receipts::pending_slack_deliveries(&pg, "staging")
            .await
            .unwrap(),
        vec![generation_id],
    );

    let (executor, stop, tasks) = start_executor(Arc::new(bot.clone())).await;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let captures: i64 = sqlx::query_scalar("SELECT count(*) FROM archive_receipt")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            if captures == 3
                && archive_receipts::pending_slack_deliveries(&pg, "staging")
                    .await
                    .unwrap()
                    .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled submission and recovered delivery settle");
    stop.cancel();
    tasks.await.unwrap();
    executor.shutdown().await;
    // The freshness check also posts here: an empty archive is stale.
    let messages: Vec<_> = bot
        .posted_messages()
        .into_iter()
        .filter(|(_, text)| text.starts_with("Iceberg archive verified"))
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, channel);
    assert!(messages[0]
        .1
        .contains(&format!("staging | scheduled | generation {generation_id}")));
    assert!(messages[0]
        .1
        .contains("(sealed_object_store) | 7 tables, 11 rows, 20 objects"));
    assert!(!messages[0].1.contains(&facts.inventory_sha256));
    assert_eq!(
        archive_receipts::latest(&pg, &capture.receipt.rollout_id, capture.receipt.phase)
            .await
            .unwrap()
            .unwrap()
            .verified
            .unwrap()
            .generation_id,
        generation_id,
    );
    drop(pg);
    db.close().await;
}

/// Slack accepts the post, but the first executor dies before receiving its acknowledgement.
struct HeldSlackResponse {
    bot: CapturingSlackBot,
    accepted: Notify,
}

#[async_trait::async_trait]
impl SlackBot for HeldSlackResponse {
    async fn create_private_channel(&self, name: &str) -> Result<SlackChannel, SlackBotError> {
        self.bot.create_private_channel(name).await
    }

    async fn post_message(&self, channel: &str, text: &str) -> Result<(), SlackBotError> {
        self.bot.post_message(channel, text).await
    }

    async fn user_id_by_email(&self, email: &str) -> Result<Option<String>, SlackBotError> {
        self.bot.user_id_by_email(email).await
    }

    async fn channel_member_ids(&self, channel: &str) -> Result<Vec<String>, SlackBotError> {
        self.bot.channel_member_ids(channel).await
    }

    async fn invite_to_channel(
        &self,
        channel: &str,
        users: &[String],
    ) -> Result<(), SlackBotError> {
        self.bot.invite_to_channel(channel, users).await
    }

    async fn post_message_with_receipt(
        &self,
        channel: &str,
        text: &str,
        correlation: Option<&str>,
    ) -> Result<SlackMessageReceipt, SlackBotError> {
        self.bot
            .post_message_with_receipt(channel, text, correlation)
            .await?;
        self.accepted.notify_one();
        std::future::pending().await
    }

    async fn message_receipt_by_correlation_since(
        &self,
        channel: &str,
        correlation: &str,
        oldest: chrono::DateTime<Utc>,
    ) -> Result<Option<SlackMessageReceipt>, SlackBotError> {
        self.bot
            .message_receipt_by_correlation_since(channel, correlation, oldest)
            .await
    }
}
