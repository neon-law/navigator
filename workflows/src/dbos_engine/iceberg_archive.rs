//! Submit paired Iceberg captures, deliver their verified receipts to ops, and
//! tell ops when no scheduled generation has verified in 13 hours.
use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use dbos::{CancellationToken, StartOptions, StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::archive_receipts::{self, ArchiveReceipt, Phase, VerifiedFacts};
use store::postgres::PostgresDb;
use uuid::Uuid;

use super::{required_channel, ScheduleStarter};
use crate::{notify::OPS_CHANNEL_ENV, SlackBot};

pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_ICEBERG_ARCHIVE_ENABLED";
const CAPTURE_WORKFLOW: &str = "IcebergArchiveCapture";
const NOTICE_WORKFLOW: &str = "IcebergArchiveSlack";
const FRESHNESS_WORKFLOW: &str = "IcebergArchiveFreshness";
/// One missed 12-hour slot plus an hour for capture and verification.
const MAX_AGE: chrono::TimeDelta = chrono::TimeDelta::hours(13);
const TICK: Duration = Duration::from_mins(1);
const SLOT_SECONDS: i64 = 12 * 60 * 60;
const SLOT_OFFSET: i64 = (5 * 60 + 55) * 60;

pub struct Context {
    postgres: PostgresDb,
    environment: &'static str,
    release: String,
    slack: Arc<dyn SlackBot>,
    channel: String,
    tick: Duration,
    notice_retry: Duration,
}

impl Context {
    #[must_use]
    pub fn new(
        postgres: PostgresDb,
        environment: &'static str,
        release: String,
        slack: Arc<dyn SlackBot>,
        channel: String,
    ) -> Self {
        Self {
            postgres,
            environment,
            release,
            slack,
            channel,
            tick: TICK,
            notice_retry: Duration::from_secs(30),
        }
    }

    pub fn from_lookup(
        postgres: PostgresDb,
        slack: Arc<dyn SlackBot>,
        real_bot: bool,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Option<Self>> {
        if !super::flag_enabled(ENABLED_ENV, lookup(ENABLED_ENV).as_deref())? {
            return Ok(None);
        }
        anyhow::ensure!(real_bot, "{ENABLED_ENV} requires the deployment Slack bot");
        let channel = required_channel(&lookup, OPS_CHANNEL_ENV)?;
        let release = required_channel(&lookup, super::RELEASE_ENV)?;
        anyhow::ensure!(
            archive_receipts::valid_release(&release),
            "Iceberg archive requires a versioned release"
        );
        let environment = if store::config::staging_from(lookup)? {
            "staging"
        } else {
            "production"
        };
        Ok(Some(Self::new(
            postgres,
            environment,
            release,
            slack,
            channel,
        )))
    }
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum ArchiveError {
    #[error("archive receipt store is unavailable")]
    Store,
    #[error("verified Iceberg generation has no delivery receipt")]
    MissingVerification,
    #[error("Iceberg success notice was not confirmed by Slack")]
    Slack,
    #[error("Iceberg staleness alert was not confirmed by Slack")]
    StaleAlert,
}

type Capture = WorkflowRef<DateTime<Utc>, (), ArchiveError>;
type Notice = WorkflowRef<Uuid, (), ArchiveError>;

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<ScheduleStarter> {
    let context = Arc::new(context);
    let capture_context = Arc::clone(&context);
    let capture = dbos.register_workflow(CAPTURE_WORKFLOW, move |slot| {
        let context = Arc::clone(&capture_context);
        async move {
            dbos::step_with(
                "request-paired-capture",
                StepOptions {
                    max_attempts: 5,
                    ..StepOptions::default()
                },
                || async {
                    archive_receipts::request_scheduled(
                        &context.postgres,
                        context.environment,
                        &context.release,
                        slot,
                    )
                    .await
                    .map_err(|_| dbos::Error::Application(ArchiveError::Store))
                },
            )
            .await
        }
    })?;
    let notice_context = Arc::clone(&context);
    let notice = dbos.register_workflow(NOTICE_WORKFLOW, move |generation| {
        let context = Arc::clone(&notice_context);
        async move { deliver(&context, generation).await }
    })?;

    let freshness_context = Arc::clone(&context);
    let freshness = dbos.register_workflow(FRESHNESS_WORKFLOW, move |checked_at| {
        let context = Arc::clone(&freshness_context);
        async move { check_freshness(&context, checked_at).await }
    })?;

    Ok(Box::new(move |stop| {
        tokio::spawn(schedule(context, capture, notice, freshness, stop))
    }))
}

async fn deliver(context: &Context, generation: Uuid) -> dbos::Result<(), ArchiveError> {
    let receipt = dbos::step("read-verified-generation", || async {
        archive_receipts::slack_delivery_receipt(&context.postgres, context.environment, generation)
            .await
            .map_err(|_| dbos::Error::Application(ArchiveError::Store))
    })
    .await?;
    let Some(receipt) = receipt else {
        return Ok(());
    };
    let facts = receipt
        .verified
        .as_ref()
        .ok_or(dbos::Error::Application(ArchiveError::MissingVerification))?;
    let result = dbos::step_with(
        "post-verified-generation",
        StepOptions {
            max_attempts: 5,
            interval: context.notice_retry,
            max_interval: Duration::from_mins(2),
            should_retry: Some(Arc::new(|error| {
                matches!(error, dbos::Error::Application(ArchiveError::Slack))
            })),
            ..StepOptions::default()
        },
        || async {
            let posted = super::post_once(
                context.slack.as_ref(),
                &context.channel,
                &message(&receipt, facts),
                facts.verified_at - chrono::Duration::minutes(1),
            )
            .await;
            if posted {
                Ok(())
            } else {
                Err(dbos::Error::Application(ArchiveError::Slack))
            }
        },
    )
    .await;
    let delivered = match result {
        Ok(()) => true,
        Err(dbos::Error::MaxStepRetriesExceeded { .. }) => false,
        Err(error) => return Err(error),
    };
    dbos::step("record-slack-delivery", || async {
        archive_receipts::finish_slack_delivery(
            &context.postgres,
            context.environment,
            generation,
            delivered,
        )
        .await
        .map_err(|_| dbos::Error::Application(ArchiveError::Store))
    })
    .await?;
    if !delivered {
        tracing::error!(environment = context.environment, %generation, "Iceberg success notice exhausted Slack retries");
        return Err(dbos::Error::Application(ArchiveError::Slack));
    }
    tracing::info!(environment = context.environment, %generation, "verified Iceberg generation posted to ops Slack");
    Ok(())
}

/// The latest verified scheduled receipt records both sources' cutoffs from
/// the sealed objects' metadata. Its absence for 13 hours covers a failed
/// capture, a capture that never started, and a writer that skipped silently.
fn staleness(
    environment: &str,
    cutoff: &Result<Option<DateTime<Utc>>, archive_receipts::ReceiptError>,
    checked_at: DateTime<Utc>,
) -> Option<String> {
    match cutoff {
        Ok(Some(cutoff)) if checked_at - *cutoff <= MAX_AGE => None,
        Ok(_) => Some(format!(
            "Iceberg archive is stale in {environment}: no scheduled generation has verified in 13 hours."
        )),
        Err(_) => Some(format!(
            "Iceberg archive freshness in {environment} could not be read."
        )),
    }
}

async fn check_freshness(
    context: &Context,
    checked_at: DateTime<Utc>,
) -> dbos::Result<(), ArchiveError> {
    let problem = dbos::step("read-archive-freshness", || async {
        let cutoff = archive_receipts::latest_scheduled_cutoff(
            &context.postgres,
            context.environment,
            checked_at,
        )
        .await;
        Ok(staleness(context.environment, &cutoff, checked_at))
    })
    .await?;
    let Some(problem) = problem else {
        return Ok(());
    };
    tracing::warn!("{problem}");
    // One post per capture slot while the archive stays stale.
    let since = slot(checked_at);
    let key = format!(
        "{FRESHNESS_WORKFLOW}:{}:{}",
        context.environment,
        since.timestamp()
    );
    dbos::step_with(
        "alert-stale-archive",
        StepOptions {
            max_attempts: 3,
            interval: Duration::from_secs(10),
            ..StepOptions::default()
        },
        || async {
            if super::post_once_keyed(
                context.slack.as_ref(),
                &context.channel,
                &problem,
                &key,
                since,
            )
            .await
            {
                Ok(())
            } else {
                Err(dbos::Error::Application(ArchiveError::StaleAlert))
            }
        },
    )
    .await
}

fn message(receipt: &ArchiveReceipt, facts: &VerifiedFacts) -> String {
    let trigger = match receipt.phase {
        Phase::Pre => "pre-rollout",
        Phase::Post => "post-rollout",
        Phase::Scheduled => "scheduled",
    };
    format!(
        "Iceberg archive verified | {} | {} | generation {}\nVerified {} ({}) | {} tables, {} rows, {} objects",
        receipt.environment, trigger, facts.generation_id, facts.verified_at.to_rfc3339(),
        facts.verification_scope.as_str(), facts.tables, facts.rows, facts.objects,
    )
}

fn slot(now: DateTime<Utc>) -> DateTime<Utc> {
    let seconds = now.timestamp();
    let elapsed = (seconds - SLOT_OFFSET).rem_euclid(SLOT_SECONDS);
    DateTime::from_timestamp(seconds - elapsed, 0).unwrap_or(now)
}

async fn schedule(
    context: Arc<Context>,
    capture: Capture,
    notice: Notice,
    freshness: Capture,
    stop: CancellationToken,
) {
    let mut started_slot = None;
    let mut checked_hour = None;
    loop {
        let now = Utc::now();
        let hour =
            DateTime::from_timestamp(now.timestamp().div_euclid(3600) * 3600, 0).unwrap_or(now);
        if checked_hour != Some(hour) {
            let id = format!(
                "{FRESHNESS_WORKFLOW}:{}:{}",
                context.environment,
                hour.timestamp()
            );
            let options = StartOptions {
                workflow_id: Some(&id),
                ..StartOptions::default()
            };
            if freshness.start_with(hour, options).await.is_ok() {
                checked_hour = Some(hour);
            } else {
                tracing::error!(workflow_id = id, "Iceberg freshness check admission failed");
            }
        }
        let current = slot(now);
        if started_slot != Some(current) {
            let id = format!(
                "{CAPTURE_WORKFLOW}:{}:{}",
                context.environment,
                current.timestamp()
            );
            if capture
                .start_with(
                    current,
                    StartOptions {
                        workflow_id: Some(&id),
                        ..StartOptions::default()
                    },
                )
                .await
                .is_ok()
            {
                started_slot = Some(current);
            } else {
                tracing::error!(
                    workflow_id = id,
                    "Iceberg capture workflow admission failed"
                );
            }
        }
        if let Ok(generations) =
            archive_receipts::pending_slack_deliveries(&context.postgres, context.environment).await
        {
            for generation in generations {
                let id = format!("{NOTICE_WORKFLOW}:{}:{generation}", context.environment);
                if notice
                    .start_with(
                        generation,
                        StartOptions {
                            workflow_id: Some(&id),
                            ..StartOptions::default()
                        },
                    )
                    .await
                    .is_err()
                {
                    tracing::error!(%generation, "Iceberg Slack workflow admission failed");
                }
            }
        } else {
            let environment = context.environment;
            tracing::error!(environment, "Iceberg Slack delivery queue is unavailable");
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(context.tick) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const QUEUE_TABLE: &str = "archive_receipt_slack_delivery";

    #[tokio::test]
    async fn archive_scheduler_requires_a_real_bot_and_explicit_versioned_routing() {
        store::test_support::with_postgres(async {
            let postgres = PostgresDb::application().await.unwrap();
            let lookup = |real_bot,
                          flag: Option<&str>,
                          channel: Option<&str>,
                          release: Option<&str>,
                          staging| {
                Context::from_lookup(
                    postgres.clone(),
                    Arc::new(crate::CapturingSlackBot::new()),
                    real_bot,
                    |key| match key {
                        ENABLED_ENV => flag.map(str::to_owned),
                        OPS_CHANNEL_ENV => channel.map(str::to_owned),
                        super::super::RELEASE_ENV => release.map(str::to_owned),
                        store::config::NAVIGATOR_STAGING => {
                            Some(if staging { "true" } else { "false" }.into())
                        }
                        _ => None,
                    },
                )
            };
            let on = Some("true");
            let ops = Some("synthetic-ops");
            let version = Some("26.12.13");
            assert!(lookup(false, None, None, None, true).unwrap().is_none());
            assert!(lookup(false, on, ops, version, true).is_err());
            assert!(lookup(true, on, Some(" "), version, true).is_err());
            assert!(lookup(true, on, ops, Some("latest"), true).is_err());

            let staging = lookup(true, on, ops, version, true).unwrap().unwrap();
            assert_eq!(staging.environment, "staging");
            assert_eq!(staging.release, "26.12.13");
            assert_eq!(staging.channel, "synthetic-ops");
            let production = lookup(true, on, ops, version, false).unwrap().unwrap();
            assert_eq!(production.environment, "production");
        })
        .await;
    }

    #[test]
    fn a_verified_generation_older_than_13_hours_is_stale() {
        let checked = Utc.with_ymd_and_hms(2026, 12, 17, 19, 0, 0).unwrap();
        let cutoff = |hours| Ok(Some(checked - chrono::TimeDelta::hours(hours)));
        assert_eq!(staleness("staging", &cutoff(13), checked), None);
        let stale = "Iceberg archive is stale in staging: no scheduled generation has verified in 13 hours.";
        assert_eq!(
            staleness("staging", &cutoff(14), checked).as_deref(),
            Some(stale)
        );
        assert_eq!(
            staleness("staging", &Ok(None), checked).as_deref(),
            Some(stale)
        );
        assert!(staleness(
            "staging",
            &Err(archive_receipts::ReceiptError::InvalidRelease),
            checked
        )
        .is_some_and(|text| text.contains("could not be read")));
    }

    #[test]
    fn archive_schedule_uses_both_utc_slots_and_catches_up_to_the_most_recent() {
        let at = |day, hour, minute| {
            Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .unwrap()
        };
        assert_eq!(slot(at(13, 5, 54)), at(12, 17, 55));
        assert_eq!(slot(at(13, 5, 55)), at(13, 5, 55));
        assert_eq!(slot(at(13, 17, 54)), at(13, 5, 55));
        assert_eq!(slot(at(13, 17, 55)), at(13, 17, 55));
        assert_eq!(slot(at(13, 23, 59)), at(13, 17, 55));
    }

    async fn context(slack: Arc<dyn SlackBot>) -> Context {
        Context::new(
            PostgresDb::application().await.unwrap(),
            "staging",
            "26.12.13".into(),
            slack,
            "synthetic-ops".into(),
        )
    }

    /// Verify one scheduled generation and return its id.
    async fn verified_generation(postgres: &PostgresDb, cutoff: DateTime<Utc>) -> Uuid {
        archive_receipts::request_scheduled(postgres, "staging", "26.12.13", slot(cutoff))
            .await
            .unwrap();
        let claim = archive_receipts::claim_next(postgres, cutoff)
            .await
            .unwrap()
            .unwrap();
        let generation = Uuid::now_v7();
        archive_receipts::record_verified(
            postgres,
            claim.id,
            &VerifiedFacts {
                generation_id: generation,
                inventory_sha256: "0".repeat(64),
                navigator_cutoff_at: cutoff,
                forgejo_cutoff_at: cutoff,
                verified_at: cutoff,
                objects: 3,
                tables: 2,
                rows: 1,
                verification_scope: archive_receipts::VerificationScope::Offsite,
            },
            cutoff,
        )
        .await
        .unwrap();
        generation
    }

    /// A notice Slack does not acknowledge stays queued for the next run.
    #[tokio::test]
    async fn a_verified_generation_stays_queued_until_slack_acknowledges_it() {
        store::test_support::with_postgres(async {
            let cutoff = Utc.with_ymd_and_hms(2026, 12, 13, 6, 0, 0).unwrap();
            let refused = context(Arc::new(crate::dbos_engine::tests::unreachable_slack())).await;
            let generation = verified_generation(&refused.postgres, cutoff).await;
            assert!(matches!(
                deliver(&refused, generation).await,
                Err(dbos::Error::Application(ArchiveError::Slack))
            ));
            let queued =
                archive_receipts::slack_delivery_receipt(&refused.postgres, "staging", generation)
                    .await
                    .unwrap();
            assert!(queued.is_some());

            // A generation nobody verified has nothing to announce.
            deliver(&refused, Uuid::now_v7()).await.unwrap();
            refused.postgres.pool().close().await;
            assert!(matches!(
                deliver(&refused, generation).await,
                Err(dbos::Error::Application(ArchiveError::Store))
            ));
        })
        .await;
    }

    /// A fresh archive is quiet; a stale one fails the check until Slack
    /// acknowledges the alert.
    #[tokio::test]
    async fn freshness_is_quiet_after_a_recent_generation_and_alerts_after_a_gap() {
        store::test_support::with_postgres(async {
            let cutoff = Utc.with_ymd_and_hms(2026, 12, 13, 6, 0, 0).unwrap();
            let refused = context(Arc::new(crate::dbos_engine::tests::unreachable_slack())).await;
            verified_generation(&refused.postgres, cutoff).await;
            check_freshness(&refused, cutoff + chrono::TimeDelta::hours(1))
                .await
                .unwrap();
            assert!(matches!(
                check_freshness(&refused, cutoff + chrono::TimeDelta::hours(14)).await,
                Err(dbos::Error::Application(ArchiveError::StaleAlert))
            ));
        })
        .await;
    }

    /// With no executor and no database, one pass admits nothing and still
    /// stops with its token.
    #[tokio::test]
    async fn a_schedule_that_can_admit_nothing_still_stops() {
        store::test_support::with_postgres(async {
            let bot = crate::CapturingSlackBot::new();
            let context = context(Arc::new(bot.clone())).await;
            context.postgres.pool().close().await;
            let runtime = DBOS::new(super::super::config(
                "postgres://example.invalid/navigator",
                "iceberg-schedule-test",
            ));
            let stop = CancellationToken::new();
            stop.cancel();
            let running = register(&runtime, context).unwrap()(stop);
            tokio::time::timeout(Duration::from_secs(30), running)
                .await
                .unwrap()
                .unwrap();
            assert!(bot.posted_messages().is_empty());
        })
        .await;
    }

    #[test]
    fn a_notice_names_what_asked_for_the_capture() {
        let at = Utc.with_ymd_and_hms(2026, 12, 13, 6, 0, 0).unwrap();
        let facts = VerifiedFacts {
            generation_id: Uuid::from_u128(7),
            inventory_sha256: "0".repeat(64),
            navigator_cutoff_at: at,
            forgejo_cutoff_at: at,
            verified_at: at,
            objects: 3,
            tables: 2,
            rows: 1,
            verification_scope: archive_receipts::VerificationScope::Offsite,
        };
        for (phase, trigger) in [
            (Phase::Pre, "| pre-rollout |"),
            (Phase::Post, "| post-rollout |"),
            (Phase::Scheduled, "| scheduled |"),
        ] {
            let receipt = ArchiveReceipt {
                environment: "staging".into(),
                release: "26.12.13".into(),
                rollout_id: "sample-rollout".into(),
                phase,
                attempt: 1,
                state: archive_receipts::State::Verified,
                requested_at: at,
                verified: None,
                failure: None,
            };
            let text = message(&receipt, &facts);
            assert!(text.contains(trigger));
            assert!(text.contains("2 tables, 1 rows, 3 objects"));
        }
    }

    async fn runtime(label: &str) -> DBOS {
        use sqlx::ConnectOptions;
        let pg = PostgresDb::application().await.unwrap();
        let url = pg.pool().connect_options().to_url_lossy();
        DBOS::new(super::super::config(url.as_str(), label))
    }

    /// The error a scheduled run ends with.
    async fn failure(runtime: &DBOS, id: &str) -> String {
        crate::dbos_engine::schedule_loop_tests::started(runtime, id).await;
        let run = runtime.retrieve_workflow::<(), ArchiveError>(id).unwrap();
        run.result().await.unwrap_err().to_string()
    }

    /// Each turn starts what is still due: a refused start and an unreadable
    /// queue are logged and tried again, and a started slot is not.
    #[tokio::test]
    async fn a_schedule_tries_refused_starts_again_and_posts_a_generation_once() {
        store::test_support::with_postgres(async {
            const QUEUE_UNAVAILABLE: &str = "Iceberg Slack delivery queue is unavailable";
            let bot = crate::CapturingSlackBot::new();
            let mut context = context(Arc::new(bot.clone())).await;
            context.tick = Duration::from_millis(5);
            let pg = context.postgres.clone();
            let generation = verified_generation(&pg, Utc::now()).await;
            let runtime = runtime("iceberg-turns").await;
            let logs = crate::test_logs::capture();
            let stop = CancellationToken::new();
            let running = register(&runtime, context).unwrap()(stop.clone());
            let logged = |line: &'static str, minimum: usize| {
                let logs = &logs;
                async move {
                    while logs.text().matches(line).count() < minimum {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            };
            let posted = || {
                bot.posted_messages()
                    .iter()
                    .filter(|(_, text)| text.contains(&generation.to_string()))
                    .count()
            };
            tokio::time::timeout(Duration::from_secs(60), async {
                logged("Iceberg freshness check admission failed", 1).await;
                logged("Iceberg capture workflow admission failed", 1).await;
                logged("Iceberg Slack workflow admission failed", 1).await;
                store::test_support::hide_table(&pg, QUEUE_TABLE).await;
                logged(QUEUE_UNAVAILABLE, 1).await;
                store::test_support::restore_table(&pg, QUEUE_TABLE).await;
                runtime.launch().await.unwrap();

                let notice = format!("{NOTICE_WORKFLOW}:staging:{generation}");
                crate::dbos_engine::schedule_loop_tests::started(&runtime, &notice).await;
                runtime
                    .retrieve_workflow::<(), ArchiveError>(&notice)
                    .unwrap()
                    .result()
                    .await
                    .unwrap();
                for workflow in [FRESHNESS_WORKFLOW, CAPTURE_WORKFLOW] {
                    let filter = dbos::sysdb::types::WorkflowFilter {
                        names: vec![workflow],
                        limit: Some(1),
                        ..Default::default()
                    };
                    assert!(!runtime.list_workflows(&filter).await.unwrap().is_empty());
                }
                let before = logs.text().matches(QUEUE_UNAVAILABLE).count();
                pg.pool().close().await;
                logged(QUEUE_UNAVAILABLE, before + 2).await;
            })
            .await
            .unwrap();
            stop.cancel();
            running.await.unwrap();
            runtime.shutdown().await;
            assert_eq!(posted(), 1);
        })
        .await;
    }

    /// A posted notice whose delivery cannot be recorded fails its run and
    /// stays queued.
    #[tokio::test]
    async fn a_notice_that_cannot_be_marked_delivered_fails_its_run() {
        store::test_support::with_postgres(async {
            let mut context = context(Arc::new(crate::CapturingSlackBot::new())).await;
            context.notice_retry = Duration::ZERO;
            let pg = context.postgres.clone();
            let generation = verified_generation(&pg, Utc::now()).await;
            store::test_support::refuse_writes(&pg, QUEUE_TABLE).await;
            let runtime = runtime("iceberg-unrecorded").await;
            let stop = CancellationToken::new();
            let starter = register(&runtime, context).unwrap();
            runtime.launch().await.unwrap();
            let running = starter(stop.clone());
            let notice = format!("{NOTICE_WORKFLOW}:staging:{generation}");
            assert_eq!(
                failure(&runtime, &notice).await,
                ArchiveError::Store.to_string()
            );
            let queued = archive_receipts::pending_slack_deliveries(&pg, "staging").await;
            assert_eq!(queued.unwrap(), [generation]);
            stop.cancel();
            running.await.unwrap();
            runtime.shutdown().await;
        })
        .await;
    }

    /// A notice Slack never acknowledges ends as a recorded failure.
    #[tokio::test]
    async fn an_exhausted_notice_fails_its_run_and_leaves_the_queue() {
        store::test_support::with_postgres(async {
            let mut refused =
                context(Arc::new(crate::dbos_engine::tests::unreachable_slack())).await;
            refused.notice_retry = Duration::ZERO;
            let pg = refused.postgres.clone();
            let generation = verified_generation(&pg, Utc::now()).await;
            let runtime = runtime("iceberg-refused").await;
            let stop = CancellationToken::new();
            let running = register(&runtime, refused).unwrap()(stop.clone());
            runtime.launch().await.unwrap();
            let notice = format!("{NOTICE_WORKFLOW}:staging:{generation}");
            assert_eq!(
                failure(&runtime, &notice).await,
                ArchiveError::Slack.to_string()
            );
            assert!(archive_receipts::pending_slack_deliveries(&pg, "staging")
                .await
                .unwrap()
                .is_empty());
            stop.cancel();
            running.await.unwrap();
            runtime.shutdown().await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_capture_that_cannot_be_requested_fails_its_slot() {
        store::test_support::with_postgres(async {
            let closed = context(Arc::new(crate::CapturingSlackBot::new())).await;
            let runtime = runtime("iceberg-unrequested").await;
            closed.postgres.pool().close().await;
            let stop = CancellationToken::new();
            let current = slot(Utc::now()).timestamp();
            let starter = register(&runtime, closed).unwrap();
            runtime.launch().await.unwrap();
            let running = starter(stop.clone());
            let id = format!("{CAPTURE_WORKFLOW}:staging:{current}");
            let error = failure(&runtime, &id).await;
            assert!(error.contains("request-paired-capture"), "{error}");
            stop.cancel();
            running.await.unwrap();
            runtime.shutdown().await;
        })
        .await;
    }
}
