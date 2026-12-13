//! Submit paired Iceberg captures and deliver their verified receipts to ops.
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
const TICK: Duration = Duration::from_mins(1);
const SLOT_SECONDS: i64 = 12 * 60 * 60;
const SLOT_OFFSET: i64 = (5 * 60 + 55) * 60;

pub struct Context {
    postgres: PostgresDb,
    environment: &'static str,
    release: String,
    slack: Arc<dyn SlackBot>,
    channel: String,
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

    Ok(Box::new(move |stop| {
        tokio::spawn(schedule(context, capture, notice, stop))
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
            interval: Duration::from_secs(30),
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
    stop: CancellationToken,
) {
    let mut started_slot = None;
    loop {
        let current = slot(Utc::now());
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
            tracing::error!(
                environment = context.environment,
                "Iceberg Slack delivery queue is unavailable"
            );
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(TICK) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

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
}
