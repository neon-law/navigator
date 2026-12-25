//! Local traffic admission and sampled dependency health for the web host.

use std::{future::Future, sync::Mutex, time::Duration};

use axum::{extract::Extension, http::StatusCode, response::IntoResponse};
use store::application_store::ApplicationStore;
use store::postgres::PostgresError;
use tokio::{sync::watch, time::Instant};
use workflows_service::health::{DbosHealth, DbosReadiness};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(15);
const POSTGRES_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
struct Measurement {
    status: &'static str,
    latency_ms: u128,
}

impl Measurement {
    async fn measure(check: impl Future<Output = &'static str>) -> Self {
        let start = Instant::now();
        let status = check.await;
        Self {
            status,
            latency_ms: start.elapsed().as_millis(),
        }
    }

    fn degradation(self, dependency: &str) -> Option<String> {
        (self.status != "ok")
            .then(|| format!("{dependency}: {} ({} ms)", self.status, self.latency_ms))
    }

    fn log_failure(self, dependency: &'static str) {
        if self.status != "ok" {
            tracing::warn!(
                dependency,
                status = self.status,
                latency_ms = %self.latency_ms,
                "readyz: degraded"
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DependencyHealth {
    postgres: Measurement,
    dbos: Measurement,
}

type Snapshot = watch::Receiver<Option<DependencyHealth>>;

/// Repo-storage admission for `/readyz`, evaluated once per process.
///
/// The root setting ([`repos::REPO_ROOT_ENV`]) cannot change in a running
/// process, so re-reading and reconstructing the store on every probe
/// re-opens a transient volume hiccup the configuration does not have:
/// one flapped probe tips Kubernetes into killing a pod whose git-repo
/// cache would have survived (ENG-1460). The check is sticky in both
/// directions; a configuration change takes a restart, like any other
/// process environment. Operators debugging a 503 here should look at
/// `NAVIGATOR_GIT_REPO_ROOT` and the `repos` volume — Postgres and DBOS
/// problems answer 200 with a `degraded` body by design.
static REPO_STORAGE: Mutex<Option<&'static str>> = Mutex::new(None);

fn repo_storage() -> Measurement {
    let start = Instant::now();
    let status = *REPO_STORAGE
        .lock()
        .expect("repo storage cache")
        .get_or_insert_with(|| {
            if repos::RepoStore::from_env().is_ok() {
                "ok"
            } else {
                tracing::warn!(
                    dependency = "git repo storage",
                    status = "unconfigured",
                    "readyz: degraded"
                );
                "unconfigured"
            }
        });
    Measurement {
        status,
        latency_ms: start.elapsed().as_millis(),
    }
}

#[cfg(test)]
fn reset_repo_storage() {
    *REPO_STORAGE.lock().expect("repo storage cache") = None;
}

async fn sample(
    postgres: impl Future<Output = Result<(), PostgresError>>,
    dbos: DbosHealth,
) -> DependencyHealth {
    let postgres = Measurement::measure(async {
        match tokio::time::timeout(POSTGRES_TIMEOUT, postgres).await {
            Ok(Ok(())) => "ok",
            Ok(Err(PostgresError::Configuration)) => "unconfigured",
            Ok(Err(PostgresError::History)) => "history unavailable",
            Ok(Err(_)) => "unavailable",
            Err(_) => "timeout",
        }
    });
    DependencyHealth {
        postgres: postgres.await,
        dbos: Measurement {
            status: dbos.status,
            latency_ms: dbos.latency_ms,
        },
    }
}

pub(super) fn monitor(application_store: ApplicationStore, dbos: DbosReadiness) -> Snapshot {
    let (updates, snapshot) = watch::channel(None);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = updates.closed() => break,
                _ = interval.tick() => {}
            }
            let health = Box::pin(sample(
                async { application_store.postgres().await?.ping().await },
                dbos.status(),
            ))
            .await;
            let previous = updates.send_replace(Some(health));
            if previous.is_none_or(|previous| previous.postgres.status == "ok") {
                health.postgres.log_failure("postgres");
            }
        }
    });
    snapshot
}

/// The local repository configuration gates traffic. Shared dependencies
/// are sampled independently of requests and their failures remain diagnostic.
pub(super) async fn readyz(snapshot: Option<Extension<Snapshot>>) -> impl IntoResponse {
    let storage = repo_storage();
    let mut failures = Vec::new();
    let status = if let Some(failure) = storage.degradation("git repo storage") {
        failures.push(failure);
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    if let Some(health) = snapshot.and_then(|Extension(snapshot)| *snapshot.borrow()) {
        failures.extend(health.postgres.degradation("postgres"));
        failures.extend(health.dbos.degradation("dbos"));
    }
    let body = if failures.is_empty() {
        "ready".to_owned()
    } else {
        format!("degraded\n{}", failures.join("\n"))
    };
    (status, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_degraded_dependency_is_logged() {
        for status in ["ok", "timeout"] {
            Measurement {
                status,
                latency_ms: 7,
            }
            .log_failure("synthetic");
        }
    }
    use axum::{body::Body, http::Request, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn probe(app: &Router) -> (StatusCode, String) {
        let response = tokio::time::timeout(
            Duration::from_secs(1),
            app.clone().oneshot(
                Request::builder()
                    .uri("/app/readyz")
                    .body(Body::empty())
                    .unwrap(),
            ),
        )
        .await
        .expect("readiness answers without waiting for the database")
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn dbos_health(status: &'static str) -> DbosHealth {
        DbosHealth {
            status,
            latency_ms: 0,
        }
    }

    #[tokio::test]
    async fn postgres_failures_have_content_free_statuses() {
        for (answer, status) in [
            (Some(Ok(())), "ok"),
            (Some(Err(PostgresError::Configuration)), "unconfigured"),
            (Some(Err(PostgresError::History)), "history unavailable"),
            (Some(Err(PostgresError::Connection)), "unavailable"),
            (None, "timeout"),
        ] {
            let answer = async move {
                match answer {
                    Some(answer) => answer,
                    None => std::future::pending().await,
                }
            };
            let health = sample(answer, dbos_health("ok")).await;
            assert_eq!(health.postgres.status, status);
        }
    }

    /// The sampler keeps answering while the database is away, and logs the
    /// change to degraded once.
    #[tokio::test(start_paused = true)]
    async fn the_sampler_repeats_and_logs_a_lost_database_once() {
        let logs = crate::test_tracing::capture_text();
        let dbos = DbosReadiness::default();
        let mut snapshot = monitor(ApplicationStore::uninitialized(), dbos);
        for _ in 0..2 {
            snapshot.changed().await.unwrap();
            let health = snapshot.borrow_and_update().unwrap();
            assert_ne!(health.postgres.status, "ok");
        }
        assert_eq!(logs.text().matches("readyz: degraded").count(), 1);
    }

    /// The repo-storage check caches its answer process-wide and these tests
    /// retarget `REPO_ROOT_ENV` while it runs; they serialize so one test's
    /// reset cannot answer another test's probe.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn readyz_stays_ready_during_a_slow_postgres_query() {
        let _serialized = ENV_LOCK.lock().await;
        let state = crate::test_support::app_state(ApplicationStore::uninitialized()).await;
        let (updates, snapshot) = watch::channel(None);
        let app = crate::public_ingress_routes()
            .layer(Extension(snapshot))
            .with_state(state);

        // Both storage cases run here because the setting is process-global;
        // the cache resets between them, as a process restart would.
        std::env::remove_var(repos::REPO_ROOT_ENV);
        reset_repo_storage();
        let (unconfigured_status, unconfigured_body) = probe(&app).await;

        let root = tempfile::tempdir().unwrap();
        std::env::set_var(repos::REPO_ROOT_ENV, root.path());
        reset_repo_storage();
        let (query_started, started) = tokio::sync::oneshot::channel();
        let sampling = tokio::spawn(async move {
            let health = sample(
                futures::FutureExt::then(async move { query_started.send(()).unwrap() }, |()| {
                    std::future::pending()
                }),
                dbos_health("ok"),
            )
            .await;
            updates.send_replace(Some(health));
            updates
        });
        started.await.unwrap();
        let during_query = probe(&app).await;
        let updates = sampling.await.unwrap();
        let after_timeout = probe(&app).await;
        updates.send_replace(Some(sample(async { Ok(()) }, dbos_health("stopped")).await));
        let dbos_stopped = probe(&app).await;
        updates.send_replace(Some(sample(async { Ok(()) }, dbos_health("ok")).await));
        let recovered = probe(&app).await;
        std::env::remove_var(repos::REPO_ROOT_ENV);

        assert_eq!(unconfigured_status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(unconfigured_body.contains("git repo storage: unconfigured ("));
        assert_eq!(during_query, (StatusCode::OK, "ready".to_owned()));
        assert_eq!(after_timeout.0, StatusCode::OK);
        assert!(after_timeout.1.starts_with("degraded\npostgres: timeout ("));
        let latency = after_timeout
            .1
            .trim_start_matches("degraded\npostgres: timeout (")
            .trim_end_matches(" ms)")
            .parse::<u128>()
            .unwrap();
        assert!(latency >= POSTGRES_TIMEOUT.as_millis());
        assert_eq!(dbos_stopped.0, StatusCode::OK);
        assert!(dbos_stopped.1.starts_with("degraded\ndbos: stopped ("));
        assert_eq!(recovered, (StatusCode::OK, "ready".to_owned()));
        reset_repo_storage();
    }

    #[tokio::test]
    async fn an_admitted_repo_storage_check_is_not_reopened_by_a_later_probe() {
        let _serialized = ENV_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        std::env::set_var(repos::REPO_ROOT_ENV, root.path());
        reset_repo_storage();
        let state = crate::test_support::app_state(ApplicationStore::uninitialized()).await;
        let app = crate::public_ingress_routes().with_state(state);

        let (admitted, admitted_body) = probe(&app).await;
        std::env::remove_var(repos::REPO_ROOT_ENV);
        let (sticky, _) = probe(&app).await;
        reset_repo_storage();

        assert_eq!(admitted, StatusCode::OK);
        assert_eq!(admitted_body, "ready");
        // A running process's environment cannot change, so the check is
        // answered from the cache instead of re-opening (ENG-1460).
        assert_eq!(sticky, StatusCode::OK);
    }
}
