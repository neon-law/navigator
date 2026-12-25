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

    fn synthetic(
        dbos: &dbos::DBOS,
        name: &'static str,
        ran: tokio::sync::mpsc::UnboundedSender<DateTime<Utc>>,
    ) -> WorkflowRef<DateTime<Utc>, (), EngineOnly> {
        dbos.register_workflow(name, move |slot| {
            ran.send(slot).unwrap();
            std::future::ready(Ok(()))
        })
        .unwrap()
    }

    #[tokio::test]
    async fn a_refused_start_is_logged_and_the_schedule_keeps_running_until_one_starts() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let dbos = crate::launched_dbos::launch(&pg, "sweep-schedule-test");
            let (ran, mut slots) = tokio::sync::mpsc::unbounded_channel();
            let sweep = synthetic(&dbos, "SyntheticSweep", ran);
            let logs = crate::test_logs::capture();
            let stop = dbos::CancellationToken::new();
            let task = tokio::spawn(run(sweep, Duration::from_secs(1), stop.clone()));
            tokio::time::timeout(Duration::from_secs(30), async {
                while logs.text().matches("sweep could not start").count() < 2 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                dbos.launch().await.unwrap();
                assert_eq!(slots.recv().await.unwrap().timestamp_subsec_nanos(), 0);
            })
            .await
            .unwrap();
            stop.cancel();
            task.await.unwrap();
            crate::launched_dbos::release(dbos).await;
            assert!(logs.text().contains("SyntheticSweep:"), "{}", logs.text());
        })
        .await;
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
            let _registered = synthetic(&dbos, name, tokio::sync::mpsc::unbounded_channel().0);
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
