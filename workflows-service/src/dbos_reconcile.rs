//! DBOS adapter for the nightly Trust account reconciliation.
//!
//! The existing provider-agnostic reconciliation remains the single source
//! for the business operation. DBOS journals the reconciliation result and
//! delivers the resulting finance notice with a slot-correlated Slack effect.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use dbos::{CancellationToken, StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use tokio::time::{sleep, Duration};
use workflows::SlackBot;

use billing::BillingProvider;
use billing_workflows::{reconcile_once, ReconcileReport};

pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_RECONCILE_INVOICES_ENABLED";
pub use workflows::flags::RECONCILE_INVOICES_SCHEDULE_ENABLED_ENV as SCHEDULE_ENABLED_ENV;
const WORKFLOW: &str = "ReconcileInvoices";
const NOTIFY_ATTEMPTS: u32 = 3;
const SLOT_HOUR_UTC: u32 = 11;
pub type ReconcileWorkflow = WorkflowRef<(), ReconcileReport, ReconcileDbosError>;

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum ReconcileDbosError {
    #[error("Trust account reconciliation failed")]
    Reconcile,
    #[error("finance notice delivery failed")]
    Notify,
}

#[async_trait::async_trait]
pub trait ReconcileRunner: Send + Sync + 'static {
    async fn run(&self) -> Result<ReconcileReport, ReconcileDbosError>;
}

struct ProviderReconcileRunner {
    application_store: ApplicationStore,
    postgres: store::postgres::PostgresDb,
    provider: Arc<dyn BillingProvider>,
}

#[async_trait::async_trait]
impl ReconcileRunner for ProviderReconcileRunner {
    async fn run(&self) -> Result<ReconcileReport, ReconcileDbosError> {
        store::postgres::PostgresDb::with_application_db(
            self.postgres.clone(),
            reconcile_once(self.provider.as_ref(), &self.application_store),
        )
        .await
        .map_err(|_| ReconcileDbosError::Reconcile)?
        .map_err(|_| ReconcileDbosError::Reconcile)
    }
}

#[derive(Clone)]
pub struct Context {
    runner: Arc<dyn ReconcileRunner>,
    slack: Arc<dyn SlackBot>,
    finance_channel: String,
    simulated: bool,
    schedule_enabled: bool,
}

impl Context {
    /// Reuse reconciliation with explicit providers and an owned application store.
    pub fn with_provider(
        application_store: ApplicationStore,
        postgres: store::postgres::PostgresDb,
        provider: Arc<dyn BillingProvider>,
        slack: Arc<dyn SlackBot>,
        finance_channel: String,
        simulated: bool,
    ) -> Self {
        Self::with_runner(
            Arc::new(ProviderReconcileRunner {
                application_store,
                postgres,
                provider,
            }),
            slack,
            finance_channel,
            simulated,
        )
    }

    pub fn with_runner(
        runner: Arc<dyn ReconcileRunner>,
        slack: Arc<dyn SlackBot>,
        finance_channel: String,
        simulated: bool,
    ) -> Self {
        Self {
            runner,
            slack,
            finance_channel,
            simulated,
            schedule_enabled: true,
        }
    }

    /// Keep manual ingress registered while choosing whether the daily loop runs.
    #[must_use]
    pub fn with_schedule_enabled(mut self, enabled: bool) -> Self {
        self.schedule_enabled = enabled;
        self
    }

    pub(crate) fn schedule_enabled(&self) -> bool {
        self.schedule_enabled
    }
}

pub(crate) fn schedule_starter(
    workflow: ReconcileWorkflow,
    enabled: bool,
) -> Option<workflows::dbos_engine::ScheduleStarter> {
    if !enabled {
        return None;
    }
    Some(Box::new(move |stop| tokio::spawn(schedule(workflow, stop))))
}

pub fn enabled(get: impl Fn(&str) -> Option<String>) -> Result<bool, &'static str> {
    workflows::flags::flag_enabled(ENABLED_ENV, get(ENABLED_ENV).as_deref())
        .map_err(|_| "invoice reconciliation is disabled")
}

#[must_use]
pub fn workflow_id(slot: DateTime<Utc>) -> String {
    format!("{WORKFLOW}:{}", slot.format("%Y-%m-%d"))
}

#[must_use]
pub fn daily_slot(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive()
        .and_hms_opt(SLOT_HOUR_UTC, 0, 0)
        .expect("valid UTC hour")
        .and_utc()
}

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<ReconcileWorkflow> {
    dbos.register_workflow(WORKFLOW, move |()| {
        let context = context.clone();
        async move {
            let runner = Arc::clone(&context.runner);
            let report = dbos::step("reconcile", move || {
                let runner = Arc::clone(&runner);
                async move { runner.run().await.map_err(dbos::Error::Application) }
            })
            .await?;

            let correlation = format!(
                "reconcile-invoices-{}-finance",
                dbos::workflow_id().unwrap_or_default()
            );
            let report_for_notify = report.clone();
            let slack = Arc::clone(&context.slack);
            let channel = context.finance_channel.clone();
            let simulated = context.simulated;
            dbos::step_with(
                "notify_finance",
                StepOptions {
                    max_attempts: NOTIFY_ATTEMPTS,
                    ..StepOptions::default()
                },
                move || {
                    let report = report_for_notify.clone();
                    let slack = Arc::clone(&slack);
                    let channel = channel.clone();
                    let correlation = correlation.clone();
                    async move {
                        if slack
                            .message_receipt_by_correlation(&channel, &correlation)
                            .await
                            .map_err(|_| dbos::Error::Application(ReconcileDbosError::Notify))?
                            .is_none()
                        {
                            let message =
                                billing_workflows::reconcile::finance_message(&report, simulated);
                            slack
                                .post_message_with_receipt(&channel, &message, Some(&correlation))
                                .await
                                .map_err(|_| {
                                    dbos::Error::Application(ReconcileDbosError::Notify)
                                })?;
                        }
                        Ok(())
                    }
                },
            )
            .await?;
            dbos::Result::<_, ReconcileDbosError>::Ok(report)
        }
    })
}

pub async fn fire(
    workflow: &ReconcileWorkflow,
    slot: DateTime<Utc>,
) -> dbos::Result<dbos::WorkflowHandle<ReconcileReport, ReconcileDbosError>, ReconcileDbosError> {
    let id = workflow_id(slot);
    workflow
        .start_with(
            (),
            dbos::StartOptions {
                workflow_id: Some(&id),
                ..Default::default()
            },
        )
        .await
}

pub async fn schedule(workflow: ReconcileWorkflow, stop: CancellationToken) {
    schedule_by(workflow, Utc::now, stop).await;
}

async fn schedule_by(
    workflow: ReconcileWorkflow,
    clock: impl Fn() -> DateTime<Utc>,
    stop: CancellationToken,
) {
    loop {
        let now = clock();
        let slot = daily_slot(now);
        let wait = if now >= slot {
            let id = workflow_id(slot);
            if let Err(error) = fire(&workflow, slot).await {
                tracing::error!(workflow_id = %id, %error, "DBOS ReconcileInvoices schedule start failed");
                Duration::from_secs(60)
            } else {
                (slot + chrono::Duration::days(1) - clock())
                    .to_std()
                    .unwrap_or(Duration::from_secs(1))
            }
        } else {
            (slot - now).to_std().unwrap_or(Duration::from_secs(1))
        };
        tokio::select! {
            () = sleep(wait) => {},
            () = stop.cancelled() => return,
        }
    }
}

/// A registered workflow on a DBOS instance that never launches, so a start
/// fails before reaching PostgreSQL. For route and schedule tests only.
#[cfg(test)]
pub(crate) fn unlaunched_workflow() -> ReconcileWorkflow {
    let dbos = DBOS::new(workflows::dbos_engine::config(
        "postgres://localhost/navigator?sslmode=disable",
        "test",
    ));
    register(
        &dbos,
        Context::with_runner(
            Arc::new(tests::Quiet),
            Arc::new(workflows::CapturingSlackBot::new()),
            "C_FINANCE".to_owned(),
            true,
        ),
    )
    .expect("register on an unlaunched executor")
}

#[cfg(test)]
mod tests {
    use super::{
        daily_slot, enabled, fire, schedule, unlaunched_workflow, workflow_id, ReconcileDbosError,
        ENABLED_ENV,
    };
    use chrono::{TimeZone, Utc};
    use dbos::CancellationToken;
    use std::time::Duration;

    #[tokio::test]
    async fn registered_manual_reconcile_keeps_its_handle_without_an_automatic_loop() {
        let workflow = unlaunched_workflow();
        assert!(super::schedule_starter(workflow.clone(), false).is_none());
        let starter = super::schedule_starter(workflow, true)
            .expect("explicit timer activation produces a launcher");
        let stop = CancellationToken::new();
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(2), starter(stop))
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn every_instant_of_a_utc_day_shares_one_slot() {
        let expected = Utc.with_ymd_and_hms(2026, 10, 22, 11, 0, 0).unwrap();
        for hour in [0, 10, 11, 23] {
            let now = Utc.with_ymd_and_hms(2026, 10, 22, hour, 59, 59).unwrap();
            assert_eq!(daily_slot(now), expected);
            assert_eq!(workflow_id(daily_slot(now)), "ReconcileInvoices:2026-10-22");
        }
    }

    #[test]
    fn errors_name_the_failed_phase_only() {
        assert_eq!(
            ReconcileDbosError::Reconcile.to_string(),
            "Trust account reconciliation failed"
        );
        assert_eq!(
            ReconcileDbosError::Notify.to_string(),
            "finance notice delivery failed"
        );
    }

    #[tokio::test]
    async fn an_unlaunched_executor_refuses_to_fire_the_daily_slot() {
        let workflow = unlaunched_workflow();
        let slot = Utc.with_ymd_and_hms(2026, 10, 22, 11, 0, 0).unwrap();
        assert!(fire(&workflow, slot).await.is_err());
    }

    #[tokio::test]
    async fn the_schedule_returns_when_the_host_stops_it() {
        let stop = CancellationToken::new();
        stop.cancel();
        tokio::time::timeout(
            Duration::from_secs(10),
            schedule(unlaunched_workflow(), stop),
        )
        .await
        .expect("a cancelled schedule returns instead of sleeping to the next slot");
    }

    #[test]
    fn reconcile_uses_explicit_opt_in_and_namespaced_daily_ids() {
        assert!(!enabled(|_| None).unwrap());
        assert!(!enabled(|_| Some("false".into())).unwrap());
        assert!(!enabled(|_| Some("true".into())).unwrap());
        assert_eq!(ENABLED_ENV, "NAVIGATOR_DBOS_RECONCILE_INVOICES_ENABLED");
        let morning = Utc.with_ymd_and_hms(2026, 10, 22, 11, 0, 0).unwrap();
        assert_eq!(workflow_id(morning), "ReconcileInvoices:2026-10-22");
        assert_eq!(
            daily_slot(Utc.with_ymd_and_hms(2026, 10, 22, 18, 0, 0).unwrap()),
            morning
        );
    }

    pub(super) struct Quiet;

    #[async_trait::async_trait]
    impl super::ReconcileRunner for Quiet {
        async fn run(&self) -> Result<super::ReconcileReport, ReconcileDbosError> {
            Ok(super::ReconcileReport::default())
        }
    }

    #[tokio::test]
    async fn a_finance_channel_slack_cannot_read_fails_the_run_without_a_post() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let dbos = crate::launched_dbos::launch(&pg, "reconcile-slack-down");
            let slack = wiremock::MockServer::start().await;
            let workflow = super::register(
                &dbos,
                super::Context::with_runner(
                    std::sync::Arc::new(Quiet),
                    std::sync::Arc::new(workflows::SlackBotClient::with_base_url(
                        "synthetic",
                        slack.uri(),
                    )),
                    "C_FINANCE".into(),
                    false,
                ),
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let failed = workflow.run(()).await;
            crate::launched_dbos::release(dbos).await;
            assert!(failed.is_err());
            assert!(slack
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| request.url.path() != "/chat.postMessage"));
        })
        .await;
    }

    /// After the daily hour the day's run starts once under its own id, and a
    /// start the executor refuses leaves the loop stoppable.
    #[tokio::test]
    async fn the_schedule_starts_the_day_once_its_hour_has_passed() {
        struct Quiet(tokio::sync::mpsc::UnboundedSender<()>);
        #[async_trait::async_trait]
        impl super::ReconcileRunner for Quiet {
            async fn run(&self) -> Result<super::ReconcileReport, ReconcileDbosError> {
                self.0.send(()).unwrap();
                Err(ReconcileDbosError::Reconcile)
            }
        }
        let early: fn() -> chrono::DateTime<Utc> =
            || Utc.with_ymd_and_hms(2026, 10, 22, 10, 0, 0).unwrap();
        let noon: fn() -> chrono::DateTime<Utc> =
            || Utc.with_ymd_and_hms(2026, 10, 22, 12, 0, 0).unwrap();
        let logs = crate::test_logs::capture();
        for (clock, refusals) in [(early, 0), (noon, 1)] {
            let stopped = CancellationToken::new();
            stopped.cancel();
            super::schedule_by(unlaunched_workflow(), clock, stopped).await;
            let refused = "DBOS ReconcileInvoices schedule start failed";
            assert_eq!(logs.text().matches(refused).count(), refusals);
        }

        store::test_support::with_postgres(async {
            use sqlx::ConnectOptions as _;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let runtime = dbos::DBOS::new(workflows::dbos_engine::config(
                url.as_str(),
                "reconcile-schedule-test",
            ));
            let (ran, mut runs) = tokio::sync::mpsc::unbounded_channel();
            let workflow = super::register(
                &runtime,
                super::Context::with_runner(
                    std::sync::Arc::new(Quiet(ran)),
                    std::sync::Arc::new(workflows::CapturingSlackBot::new()),
                    "C_FINANCE".to_owned(),
                    true,
                ),
            )
            .unwrap();
            runtime.launch().await.unwrap();
            let stop = CancellationToken::new();
            let running = tokio::spawn(super::schedule_by(workflow, noon, stop.clone()));
            tokio::time::timeout(Duration::from_secs(30), runs.recv())
                .await
                .unwrap()
                .unwrap();
            stop.cancel();
            running.await.unwrap();
            let ids: Vec<String> =
                sqlx::query_scalar("SELECT workflow_uuid FROM dbos.workflow_status")
                    .fetch_all(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(ids, ["ReconcileInvoices:2026-10-22"]);
            runtime.shutdown().await;
        })
        .await;
    }
}
