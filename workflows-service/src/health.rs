//! Liveness and PostgreSQL readiness for the DBOS executor.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tokio::{sync::watch, time::Instant};
use workflows::dbos_engine::ExecutorProbe;

const READY_DB_TIMEOUT: Duration = Duration::from_secs(2);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(60);

/// Most recent system-database probe, shared by both readiness endpoints.
#[derive(Clone, Copy)]
pub struct DbosHealth {
    /// A content-free executor or database status.
    pub status: &'static str,
    /// Time spent on the sampled check, in milliseconds.
    pub latency_ms: u128,
}

#[derive(Clone, Default)]
pub struct DbosReadiness {
    snapshot: Option<watch::Receiver<DbosHealth>>,
}

/// Listener for the DBOS ingress and its health probes.
const DEFAULT_HEALTH_LISTEN: &str = "0.0.0.0:9083";

pub fn router() -> Router {
    Router::new().route("/healthz", get(healthz))
}

pub fn router_with_dbos_ingress(
    ingress: crate::dbos_ingress::WorkerIngress,
    dbos: Option<DbosReadiness>,
) -> Router {
    // `/healthz` must survive the combination: both deployment manifests send
    // the liveness probe here, and the production worker always combines the
    // DBOS ingress, so a combined router without it restarts healthy workers.
    let router = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(dbos.map(Arc::new));
    crate::dbos_ingress::add_routes(router, ingress)
}

async fn healthz() -> StatusCode {
    StatusCode::OK
}

/// Report whether the DBOS executor is running and can reach its system database.
async fn readyz(State(dbos): State<Option<Arc<DbosReadiness>>>) -> axum::response::Response {
    let Some(readiness) = dbos.as_deref() else {
        return readiness_response(StatusCode::OK, "disabled");
    };
    let dbos = readiness.status().status;
    let status = if dbos == "ok" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    readiness_response(status, dbos)
}

impl DbosReadiness {
    /// Start one sampler per executor. HTTP probes only read its snapshot.
    #[must_use]
    pub fn monitor(probe: ExecutorProbe) -> Self {
        let sample = move || {
            let probe = probe.clone();
            async move {
                if !probe.is_running() {
                    return "stopped";
                }
                match tokio::time::timeout(READY_DB_TIMEOUT, probe.ping_system_database()).await {
                    Ok(Ok(())) => "ok",
                    Ok(Err(_)) => "system-database-unreachable",
                    Err(_) => "system-database-timeout",
                }
            }
        };
        Self::monitor_samples(sample)
    }

    fn monitor_samples<F>(mut sample: impl FnMut() -> F + Send + 'static) -> Self
    where
        F: Future<Output = &'static str> + Send + 'static,
    {
        let (updates, snapshot) = watch::channel(DbosHealth {
            status: "starting",
            latency_ms: 0,
        });
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    () = updates.closed() => break,
                    _ = interval.tick() => {}
                }
                let start = Instant::now();
                let status = sample().await;
                let latency_ms = start.elapsed().as_millis();
                let previous = updates
                    .send_replace(DbosHealth { status, latency_ms })
                    .status;
                if status != "ok" && matches!(previous, "starting" | "ok") {
                    tracing::warn!(dependency = "dbos", status, %latency_ms, "readyz: degraded");
                } else if status == "ok" && !matches!(previous, "starting" | "ok") {
                    tracing::info!(dependency = "dbos", %latency_ms, "readyz: recovered");
                }
            }
        });
        Self {
            snapshot: Some(snapshot),
        }
    }

    /// Read the latest sample without reaching the system database.
    #[must_use]
    pub fn status(&self) -> DbosHealth {
        self.snapshot.as_ref().map_or(
            DbosHealth {
                status: "system-database-unconfigured",
                latency_ms: 0,
            },
            |snapshot| *snapshot.borrow(),
        )
    }
}

fn readiness_response(status: StatusCode, dbos: &str) -> axum::response::Response {
    (status, Json(json!({ "dbos": dbos }))).into_response()
}

/// Resolve the probe's listen address from `WORKFLOWS_SERVICE_HEALTH_LISTEN`,
/// defaulting to [`DEFAULT_HEALTH_LISTEN`].
///
/// # Errors
///
/// Returns an error when the configured value is not a valid socket address.
pub fn health_listen_addr(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<SocketAddr> {
    get("WORKFLOWS_SERVICE_HEALTH_LISTEN")
        .unwrap_or_else(|| DEFAULT_HEALTH_LISTEN.to_owned())
        .parse()
        .context("parse WORKFLOWS_SERVICE_HEALTH_LISTEN")
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::sync::watch;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use tower::ServiceExt;

    use super::{health_listen_addr, router, router_with_dbos_ingress, DbosReadiness};
    use crate::dbos_ingress::WorkerIngress;

    #[test]
    fn listen_addr_defaults_when_unset() {
        let addr = health_listen_addr(|_| None).expect("default parses");
        assert_eq!(addr.to_string(), "0.0.0.0:9083");
    }

    #[test]
    fn listen_addr_honours_the_override() {
        let addr = health_listen_addr(|key| {
            (key == "WORKFLOWS_SERVICE_HEALTH_LISTEN").then(|| "127.0.0.1:7001".to_owned())
        })
        .expect("override parses");
        assert_eq!(addr.to_string(), "127.0.0.1:7001");
    }

    #[test]
    fn listen_addr_rejects_a_malformed_value() {
        assert!(health_listen_addr(|_| Some("not-an-address".to_owned())).is_err());
    }

    #[tokio::test]
    async fn healthz_responds_ok() {
        let request = Request::builder()
            .method("GET")
            .uri("/healthz")
            .body(Body::empty())
            .expect("unsigned health request builds");
        let response = router().oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    fn readiness_router(dbos: Option<DbosReadiness>) -> Router {
        router_with_dbos_ingress(WorkerIngress::default(), dbos)
    }

    fn readiness_request() -> Request<Body> {
        Request::builder()
            .method("GET")
            .uri("/readyz")
            .body(Body::empty())
            .expect("unsigned readiness request builds")
    }

    fn readiness_with(status: &'static str) -> DbosReadiness {
        let (_, snapshot) = watch::channel(super::DbosHealth {
            status,
            latency_ms: 0,
        });
        DbosReadiness {
            snapshot: Some(snapshot),
        }
    }

    #[tokio::test]
    async fn readyz_reads_disabled_without_a_configured_executor() {
        let response = readiness_router(None)
            .oneshot(readiness_request())
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn readyz_fails_when_the_executor_is_stopped() {
        let readiness = readiness_with("stopped");
        let response = readiness_router(Some(readiness))
            .oneshot(readiness_request())
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readyz_fails_when_the_system_database_is_unreachable() {
        let readiness = readiness_with("system-database-unreachable");
        let response = readiness_router(Some(readiness))
            .oneshot(readiness_request())
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readyz_fails_without_a_configured_system_database() {
        let readiness = DbosReadiness::default();
        let response = readiness_router(Some(readiness))
            .oneshot(readiness_request())
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn combined_router_exposes_liveness() {
        // The manifests pin the liveness probe to /healthz on the SAME
        // listener the DBOS ingress and /readyz share; dropping it restarts
        // healthy workers.
        let healthz_request = Request::builder()
            .method("GET")
            .uri("/healthz")
            .body(Body::empty())
            .expect("unsigned liveness request builds");
        let response = readiness_router(None)
            .oneshot(healthz_request)
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn readiness_requests_share_a_single_database_sample() {
        let calls = Arc::new(AtomicUsize::new(0));
        let readiness = DbosReadiness::monitor_samples({
            let calls = calls.clone();
            move || {
                calls.fetch_add(1, Ordering::Relaxed);
                std::future::ready("ok")
            }
        });
        let mut first = readiness.snapshot.as_ref().unwrap().clone();
        first
            .wait_for(|health| health.status == "ok")
            .await
            .unwrap();
        let router = readiness_router(Some(readiness));
        for _ in 0..10 {
            let response = router.clone().oneshot(readiness_request()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_outage_is_logged_when_it_starts_and_when_it_ends() {
        let logs = crate::test_logs::capture();
        let samples = ["ok", "stopped", "stopped", "ok"].into_iter();
        let samples = Arc::new(std::sync::Mutex::new(samples));
        let sampling = Arc::downgrade(&samples);
        let readiness = DbosReadiness::monitor_samples(move || {
            std::future::ready(samples.lock().unwrap().next().unwrap())
        });
        let mut health = readiness.snapshot.clone().unwrap();
        for expected in ["ok", "stopped", "stopped", "ok"] {
            health.changed().await.unwrap();
            assert_eq!(health.borrow_and_update().status, expected);
        }
        drop((health, readiness));
        while sampling.upgrade().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let logs = logs.text();
        assert_eq!(logs.matches("readyz: degraded").count(), 1);
        assert_eq!(logs.matches("readyz: recovered").count(), 1);
    }

    #[tokio::test]
    async fn the_probe_reports_a_running_executor_ok_and_a_stopped_one_stopped() {
        use workflows::dbos_engine::{Executor, Settings};
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let options = pg.pool().connect_options();
            let settings = Settings::from_lookup(|key| {
                Some(match key {
                    workflows::dbos_engine::HOST_ENV => "127.0.0.1".into(),
                    workflows::dbos_engine::PORT_ENV => options.get_port().to_string(),
                    workflows::dbos_engine::USER_ENV => "postgres".into(),
                    workflows::dbos_engine::PASSWORD_ENV => "synthetic".into(),
                    workflows::dbos_engine::DATABASE_ENV => {
                        options.get_database().unwrap_or_default().to_owned()
                    }
                    workflows::dbos_engine::SSLMODE_ENV => "disable".into(),
                    workflows::dbos_engine::RELEASE_ENV => "health-test".into(),
                    workflows::dbos_engine::EXECUTOR_ID_ENV => "local".into(),
                    _ => return None,
                })
            })
            .unwrap();
            let executor =
                Executor::launch(&settings, Arc::new(workflows::CapturingNotifier::new()))
                    .await
                    .unwrap();
            let probe = executor.probe();
            let sampled = |expected: &'static str| {
                let readiness = DbosReadiness::monitor(probe.clone());
                async move {
                    let mut snapshot = readiness.snapshot.unwrap();
                    let status = snapshot.wait_for(|health| health.status != "starting");
                    assert_eq!(status.await.unwrap().status, expected);
                }
            };
            sampled("ok").await;

            // A system database that holds the read past the limit, or that
            // refuses it, is not ready.
            let mut held = pg.pool().begin().await.unwrap();
            sqlx::query("LOCK TABLE dbos.workflow_status IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *held)
                .await
                .unwrap();
            sampled("system-database-timeout").await;
            held.rollback().await.unwrap();
            sqlx::query("ALTER TABLE dbos.workflow_status RENAME TO hidden_status")
                .execute(pg.pool())
                .await
                .unwrap();
            sampled("system-database-unreachable").await;
            sqlx::query("ALTER TABLE dbos.hidden_status RENAME TO workflow_status")
                .execute(pg.pool())
                .await
                .unwrap();
            executor.shutdown().await;
            sampled("stopped").await;
        })
        .await;
    }
}
