//! Coordinate the application and the complete workflow host in one process.

use anyhow::Context;
use dbos::CancellationToken;
use std::{future::Future, sync::Arc};
use tokio::sync::oneshot;
use workflows::dbos_engine;
use workflows_service::health::DbosReadiness;

pub(super) async fn run<F: Future<Output = anyhow::Result<()>>>(
    schedules: dbos_engine::Schedules,
    sent_email_export: Option<Arc<dyn archives::sent_email_export::ExportSource>>,
    register_application: impl FnOnce(&dbos::DBOS) -> dbos::Result<()> + Send + 'static,
    stop: CancellationToken,
    server: impl FnOnce(DbosReadiness) -> F,
) -> anyhow::Result<()> {
    telemetry::register_nightly_project_update();
    serve(
        stop,
        super::shutdown_signal(),
        server,
        move |stop, ready| {
            workflows_service::host::run_embedded(
                async move {
                    stop.cancelled().await;
                    Ok(())
                },
                schedules,
                move |dbos| {
                    register_application(dbos)?;
                    super::register_archive_schedules(dbos, sent_email_export)
                },
                ready,
            )
        },
    )
    .await
}

pub(super) async fn serve<W, F, S>(
    stop: CancellationToken,
    signal: impl Future<Output = ()>,
    serve: impl FnOnce(DbosReadiness) -> S,
    worker: F,
) -> anyhow::Result<()>
where
    W: Future<Output = anyhow::Result<()>>,
    F: FnOnce(CancellationToken, oneshot::Sender<DbosReadiness>) -> W,
    S: Future<Output = anyhow::Result<()>>,
{
    let (ready, started) = oneshot::channel();
    let worker_stop = CancellationToken::new();
    let worker = worker(worker_stop.clone(), ready);
    tokio::pin!(worker, signal);
    // HTTP never accepts traffic until the sole executor has launched.
    let readiness = tokio::select! {
        biased;
        result = &mut worker => return result.and_then(|()| Err(anyhow::anyhow!("workflow host stopped before readiness"))),
        result = started => match result {
            Ok(readiness) => readiness,
            Err(error) => {
                worker_stop.cancel();
                return worker.await.and_then(|()| Err(error.into()));
            }
        },
        () = &mut signal => {
            worker_stop.cancel();
            return worker.await;
        }
    };
    let serve = serve(readiness);
    tokio::pin!(serve);
    tokio::select! {
        result = &mut worker => {
            stop.cancel();
            let drained = serve.await.context("drain application listener");
            result.and(drained).and_then(|()| Err(anyhow::anyhow!("workflow host stopped")))
        },
        result = &mut serve => {
            stop.cancel();
            worker_stop.cancel();
            let drained = worker.await.context("drain workflow host");
            result.and(drained)
        },
        () = &mut signal => {
            stop.cancel();
            // In-flight app requests may still call authenticated workflow ingress.
            // Keep that listener and the executor alive until the app has drained.
            let app = serve.await;
            worker_stop.cancel();
            app.and(worker.await)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    fn test_readiness() -> DbosReadiness {
        DbosReadiness::default()
    }

    #[tokio::test]
    async fn startup_failure_never_polls_the_application() {
        let served = Arc::new(AtomicBool::new(false));
        let observed = served.clone();
        let result = serve(
            CancellationToken::new(),
            std::future::pending(),
            |_| async move {
                observed.store(true, Ordering::SeqCst);
                Ok(())
            },
            |_, _| async { anyhow::bail!("registration failed") },
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("registration failed"));
        assert!(!served.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn application_failure_cancels_and_joins_the_worker() {
        let drained = Arc::new(AtomicBool::new(false));
        let observed = drained.clone();
        let result = serve(
            CancellationToken::new(),
            std::future::pending(),
            |_| async { anyhow::bail!("listener failed") },
            move |stop, ready| async move {
                assert!(ready.send(test_readiness()).is_ok());
                stop.cancelled().await;
                observed.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("listener failed"));
        assert!(drained.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn shutdown_drains_both_hosts_after_readiness() {
        let stop = CancellationToken::new();
        let app_stop = stop.clone();
        let (signal, shutdown) = oneshot::channel();
        let app_drained = Arc::new(AtomicBool::new(false));
        let worker_drained = Arc::new(AtomicBool::new(false));
        let app = app_drained.clone();
        let worker = worker_drained.clone();
        let app_before_worker = app_drained.clone();
        serve(
            stop,
            async {
                shutdown.await.unwrap();
            },
            |_| async move {
                signal.send(()).unwrap();
                app_stop.cancelled().await;
                app.store(true, Ordering::SeqCst);
                Ok(())
            },
            move |stop, ready| async move {
                assert!(ready.send(test_readiness()).is_ok());
                stop.cancelled().await;
                assert!(
                    app_before_worker.load(Ordering::SeqCst),
                    "workflow ingress stays up until the app drains"
                );
                worker.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(app_drained.load(Ordering::SeqCst));
        assert!(worker_drained.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_worker_that_returns_before_readiness_is_a_startup_failure() {
        let early = serve(
            CancellationToken::new(),
            std::future::pending(),
            |_| async { Ok(()) },
            |_, _| async { Ok(()) },
        )
        .await;
        assert!(early
            .unwrap_err()
            .to_string()
            .contains("stopped before readiness"));
    }

    #[tokio::test]
    async fn a_dropped_readiness_channel_cancels_and_joins_the_worker() {
        let dropped = serve(
            CancellationToken::new(),
            std::future::pending(),
            |_| async { Ok(()) },
            |stop, ready| async move {
                drop(ready);
                stop.cancelled().await;
                Ok(())
            },
        )
        .await;
        assert!(dropped.is_err());
    }

    #[tokio::test]
    async fn a_signal_before_readiness_stops_only_the_worker() {
        let result = serve(
            CancellationToken::new(),
            async {},
            |_| async { anyhow::bail!("the application must not start") },
            |stop, ready| async move {
                let _held = ready;
                stop.cancelled().await;
                Ok(())
            },
        )
        .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn a_worker_that_stops_after_readiness_drains_the_application() {
        let stop = CancellationToken::new();
        let app_stop = stop.clone();
        let result = serve(
            stop,
            std::future::pending(),
            |_| async move {
                app_stop.cancelled().await;
                Ok(())
            },
            |_, ready| async move {
                assert!(ready.send(test_readiness()).is_ok());
                // Yield so the host observes readiness before this worker returns.
                tokio::task::yield_now().await;
                Ok(())
            },
        )
        .await;
        let message = result.unwrap_err().to_string();
        assert!(message.contains("workflow host stopped"), "{message}");
        assert!(!message.contains("before readiness"), "{message}");
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Ends {
        Signal,
        SignalBeforeReadiness,
        WorkerBeforeReadiness,
        ReadinessDropped,
        Worker,
        Application,
    }

    /// Run both hosts until `ends` stops one of them. Returns the outcome,
    /// and whether the application and the worker each drained.
    async fn stopped_by(ends: Ends) -> (Option<String>, bool, bool) {
        let stop = CancellationToken::new();
        let app_stop = stop.clone();
        let serving = Arc::new(tokio::sync::Notify::new());
        let signalled = serving.clone();
        let app = Arc::new(AtomicBool::new(false));
        let worker = Arc::new(AtomicBool::new(false));
        let (app_drained, worker_drained) = (app.clone(), worker.clone());
        let result = serve(
            stop,
            async move {
                match ends {
                    Ends::SignalBeforeReadiness => {}
                    Ends::Signal => signalled.notified().await,
                    _ => std::future::pending().await,
                }
            },
            move |_| async move {
                serving.notify_one();
                if ends == Ends::Application {
                    anyhow::bail!("listener failed");
                }
                app_stop.cancelled().await;
                app_drained.store(true, Ordering::SeqCst);
                Ok(())
            },
            move |stop, ready| async move {
                match ends {
                    Ends::WorkerBeforeReadiness => return Ok(()),
                    Ends::SignalBeforeReadiness => {
                        let _held = ready;
                        stop.cancelled().await;
                    }
                    Ends::ReadinessDropped => {
                        drop(ready);
                        stop.cancelled().await;
                    }
                    Ends::Worker => {
                        assert!(ready.send(test_readiness()).is_ok());
                        tokio::task::yield_now().await;
                        return Ok(());
                    }
                    Ends::Signal | Ends::Application => {
                        assert!(ready.send(test_readiness()).is_ok());
                        stop.cancelled().await;
                    }
                }
                worker_drained.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        (
            result.err().map(|error| error.to_string()),
            app.load(Ordering::SeqCst),
            worker.load(Ordering::SeqCst),
        )
    }

    /// Whichever host stops first, the other drains before the process
    /// returns, and only a signal counts as a clean stop.
    #[tokio::test]
    async fn either_host_stopping_drains_the_other_and_only_a_signal_is_clean() {
        for (ends, clean, app, worker) in [
            (Ends::Signal, true, true, true),
            (Ends::SignalBeforeReadiness, true, false, true),
            (Ends::WorkerBeforeReadiness, false, false, false),
            (Ends::ReadinessDropped, false, false, true),
            (Ends::Worker, false, true, false),
            (Ends::Application, false, false, true),
        ] {
            let (error, app_drained, worker_drained) = stopped_by(ends).await;
            assert_eq!(error.is_none(), clean);
            assert_eq!((app_drained, worker_drained), (app, worker));
        }
    }
}
