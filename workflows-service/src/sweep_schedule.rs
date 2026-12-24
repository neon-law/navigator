//! Starts a sweep workflow once per period until the host stops.

use std::time::Duration;

use chrono::{DateTime, Utc};
use dbos::WorkflowRef;

/// Start `sweep` for the current slot, then for each later one. A workflow id
/// names its slot, so a restart or a replica joins the run already started.
pub(crate) async fn run<E: dbos::DurableError>(
    sweep: WorkflowRef<DateTime<Utc>, (), E>,
    period: Duration,
    stop: dbos::CancellationToken,
) {
    let seconds = i64::try_from(period.as_secs()).unwrap_or(i64::MAX);
    let mut ticks = tokio::time::interval(period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let now = Utc::now();
        let timestamp = now.timestamp().div_euclid(seconds) * seconds;
        let slot = DateTime::from_timestamp(timestamp, 0).unwrap_or(now);
        let id = format!("{}:{timestamp}", sweep.name());
        let options = dbos::StartOptions {
            workflow_id: Some(&id),
            ..Default::default()
        };
        if let Err(error) = sweep.start_with(slot, options).await {
            tracing::warn!(workflow_id = %id, %error, "sweep could not start");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dbos::EngineOnly;
    use store::application_store::ApplicationStore;

    use super::*;

    fn unlaunched() -> dbos::DBOS {
        dbos::DBOS::new(workflows::dbos_engine::config(
            "postgres://example.invalid/navigator",
            "sweep-schedule-test",
        ))
    }

    #[tokio::test]
    async fn a_refused_start_is_logged_and_the_schedule_keeps_running() {
        let dbos = unlaunched();
        let sweep = dbos
            .register_workflow("SyntheticSweep", |_: DateTime<Utc>| async {
                Ok::<(), dbos::Error<EngineOnly>>(())
            })
            .unwrap();
        let logs = crate::test_logs::capture();
        let stop = dbos::CancellationToken::new();
        let task = tokio::spawn(run(sweep, Duration::from_millis(1_000), stop.clone()));
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(!task.is_finished());
        stop.cancel();
        task.await.unwrap();
        let logs = logs.text();
        assert!(logs.matches("sweep could not start").count() >= 2, "{logs}");
        assert!(logs.contains("SyntheticSweep:"), "{logs}");
    }

    #[test]
    fn a_workflow_name_already_registered_refuses_the_sweep() {
        let bots = || {
            Arc::new(crate::firm_slack::SharedSlackBot(Arc::new(
                workflows::CapturingSlackBot::new(),
            )))
        };
        for name in [
            "ProjectChangeNotice",
            "ProjectChangeSweep",
            "ClientProjectOpenNotice",
            "ClientProjectOpenSweep",
            "DeadlineSlackReminder",
            "DeadlineSlackSweep",
            "DocumentIndexRead",
            "DocumentIndexSweep",
        ] {
            let dbos = unlaunched();
            dbos.register_workflow(name, |(): ()| async {
                Ok::<(), dbos::Error<EngineOnly>>(())
            })
            .unwrap();
            let store = ApplicationStore::uninitialized;
            let register = || {
                drop(crate::project_change_slack::register(
                    &dbos,
                    store(),
                    bots(),
                    None,
                )?);
                drop(crate::client_open_slack::register(&dbos, store(), bots())?);
                drop(crate::deadline_slack::register(
                    &dbos,
                    store(),
                    bots(),
                    None,
                )?);
                crate::document_index::register(
                    &dbos,
                    crate::document_index::Reader::new(
                        store(),
                        Arc::new(store::test_support::MemoryStorage::default()),
                        None,
                    ),
                )
            };
            let refused = register().err().map(|error| error.to_string());
            assert_eq!(
                refused.as_deref(),
                Some(format!("a workflow is already registered as {name}").as_str())
            );
        }
    }
}
