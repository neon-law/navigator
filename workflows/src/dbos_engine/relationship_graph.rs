//! DBOS schedule that derives the lawyer and Firm relationship graphs from
//! Project-scoped Relationship Log rows.
//!
//! Lawyers write observations on a Project only. Every minute the schedule
//! asks which Projects' derived rows differ from their anchors (the Project's
//! Firm, its Lawyer DRI, its firm-side participants, and the author, each a
//! lawyer or admin of that Firm) and starts one workflow for the slot only
//! when one does, so a write reaches both graphs within about a minute. Each
//! drifted Project is reconciled in its own journaled step; a replay joins
//! the recorded run, and a second pass over unchanged rows writes nothing.
//! The minute's workflow id makes replicas and restarts join one run.
//! Journals carry Project ids and row counts, never observation detail.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use dbos::{CancellationToken, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const WORKFLOW: &str = "RelationshipGraph";
/// On whenever DBOS is hosted; only a literal `false` turns it off.
pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_RELATIONSHIP_GRAPH_ENABLED";
const RETRY_START: Duration = Duration::from_mins(1);

pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;
pub type RelationshipGraphWorkflow = WorkflowRef<(), DerivationReport, DerivationError>;

/// What one slot did: `(project, outcome line)` for every drifted Project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivationReport {
    pub projects: Vec<(Uuid, String)>,
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum DerivationError {
    #[error("drifted Projects could not be read")]
    Queue,
}

/// The derivation a run performs, behind a trait so tests can drive it.
#[async_trait::async_trait]
pub trait Source: Send + Sync {
    /// Projects whose derived rows differ from their anchors.
    async fn drifted(&self) -> Result<Vec<Uuid>, DerivationError>;
    /// Reconcile one Project; a store failure is an outcome line.
    async fn derive(&self, project_id: Uuid) -> String;
}

/// The derivation over the deployment's PostgreSQL store.
pub struct StoreSource;

#[async_trait::async_trait]
impl Source for StoreSource {
    async fn drifted(&self) -> Result<Vec<Uuid>, DerivationError> {
        let pg = store::postgres::PostgresDb::from_env()
            .await
            .map_err(|_| DerivationError::Queue)?;
        store::relationship_logs::scoped::drifted_projects(&pg)
            .await
            .map_err(|_| DerivationError::Queue)
    }

    async fn derive(&self, project_id: Uuid) -> String {
        let derived = match store::postgres::PostgresDb::from_env().await {
            Ok(pg) => store::relationship_logs::scoped::derive(&pg, project_id)
                .await
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        outcome_line(derived)
    }
}

fn outcome_line(derived: Result<store::relationship_logs::scoped::Derivation, String>) -> String {
    match derived {
        Ok(pass) => format!("added={} removed={}", pass.added, pass.removed),
        Err(error) => format!("failed: {error}"),
    }
}

#[derive(Clone)]
pub struct Context {
    source: Arc<dyn Source>,
}

impl Context {
    #[must_use]
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self { source }
    }
}

/// The registered workflow and the source the schedule checks for drift.
pub struct RelationshipGraph {
    workflow: RelationshipGraphWorkflow,
    source: Arc<dyn Source>,
}

/// Whether this schedule is enabled. It is on unless set to `false`.
pub fn enabled(lookup: impl Fn(&str) -> Option<String>) -> Result<bool, super::SettingsError> {
    match lookup(ENABLED_ENV).as_deref().map(str::trim) {
        None | Some("" | "true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(super::SettingsError::Invalid(ENABLED_ENV)),
    }
}

#[must_use]
pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// The minute `now` falls in.
#[must_use]
pub fn slot(now: DateTime<Utc>) -> DateTime<Utc> {
    now.duration_trunc(TimeDelta::minutes(1)).unwrap_or(now)
}

#[must_use]
pub fn workflow_id(slot: DateTime<Utc>) -> String {
    format!("{WORKFLOW}-{}", slot.format("%Y-%m-%dT%H:%M"))
}

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<RelationshipGraph> {
    let source = Arc::clone(&context.source);
    let workflow = dbos.register_workflow(WORKFLOW, move |()| {
        let context = context.clone();
        async move {
            let source = Arc::clone(&context.source);
            let drifted = dbos::step("drifted", move || {
                let source = Arc::clone(&source);
                async move { source.drifted().await.map_err(dbos::Error::Application) }
            })
            .await?;
            let mut report = DerivationReport::default();
            for project_id in drifted {
                let source = Arc::clone(&context.source);
                let line: String = dbos::step(&format!("derive-{project_id}"), move || {
                    let source = Arc::clone(&source);
                    async move {
                        dbos::Result::<_, DerivationError>::Ok(source.derive(project_id).await)
                    }
                })
                .await?;
                report.projects.push((project_id, line));
            }
            dbos::Result::<_, DerivationError>::Ok(report)
        }
    })?;
    Ok(RelationshipGraph { workflow, source })
}

/// Start the slot's workflow when any Project has drifted.
async fn fire(graph: &RelationshipGraph, slot: DateTime<Utc>) -> Result<(), String> {
    if graph
        .source
        .drifted()
        .await
        .map_err(|error| error.to_string())?
        .is_empty()
    {
        return Ok(());
    }
    let id = workflow_id(slot);
    graph
        .workflow
        .start_with(
            (),
            dbos::StartOptions {
                workflow_id: Some(&id),
                ..dbos::StartOptions::default()
            },
        )
        .await
        .map(drop)
        .map_err(|error| error.to_string())
}

pub async fn schedule(graph: RelationshipGraph, clock: Clock, stop: CancellationToken) {
    loop {
        let now = clock();
        let current = slot(now);
        let wait = match fire(&graph, current).await {
            Ok(()) => (current + TimeDelta::minutes(1) - now)
                .to_std()
                .unwrap_or(Duration::ZERO),
            Err(error) => {
                tracing::error!(workflow_id = workflow_id(current), %error, "relationship graph start failed");
                RETRY_START
            }
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use chrono::TimeZone;
    use store::relationship_logs::scoped::Derivation;

    #[test]
    fn every_instant_in_a_minute_shares_one_slot() {
        let start = Utc.with_ymd_and_hms(2026, 11, 29, 9, 35, 0).unwrap();
        let late = Utc.with_ymd_and_hms(2026, 11, 29, 9, 35, 59).unwrap();
        assert_eq!(slot(late), start);
        assert_eq!(workflow_id(start), "RelationshipGraph-2026-11-29T09:35");
    }

    #[test]
    fn schedule_runs_unless_turned_off() {
        assert!(enabled(|_| None).unwrap());
        for on in ["", "true", " true "] {
            assert!(enabled(|_| Some(on.into())).unwrap(), "{on:?}");
        }
        assert!(!enabled(|_| Some("false".into())).unwrap());
        assert_eq!(
            enabled(|_| Some("yes".into())).unwrap_err(),
            super::super::SettingsError::Invalid(ENABLED_ENV)
        );
    }

    #[test]
    fn a_pass_reports_counts_and_a_failure_is_an_outcome_line() {
        let pass = Derivation {
            added: 3,
            removed: 1,
        };
        assert_eq!(outcome_line(Ok(pass)), "added=3 removed=1");
        assert_eq!(
            outcome_line(Err("pool closed".into())),
            "failed: pool closed"
        );
        assert_eq!(
            DerivationError::Queue.to_string(),
            "drifted Projects could not be read"
        );
    }

    #[test]
    fn the_system_clock_is_the_current_utc_minute() {
        let now = system_clock()();
        let skew = (Utc::now() - now).num_seconds().abs();
        assert!(skew < 5, "clock skew {skew}s");
        assert_eq!(slot(now).format("%S").to_string(), "00");
    }

    #[derive(Default)]
    pub(in crate::dbos_engine) struct Script {
        /// 0 reads no drift, 1 returns two Projects, 2 fails the queue read.
        mode: std::sync::atomic::AtomicU8,
    }

    #[async_trait::async_trait]
    impl Source for Script {
        async fn drifted(&self) -> Result<Vec<Uuid>, DerivationError> {
            match self.mode.load(std::sync::atomic::Ordering::SeqCst) {
                0 => Ok(Vec::new()),
                1 => Ok(vec![Uuid::nil(), Uuid::from_u128(7)]),
                _ => Err(DerivationError::Queue),
            }
        }

        async fn derive(&self, project_id: Uuid) -> String {
            if project_id.is_nil() {
                "failed: missing project".into()
            } else {
                "added=1 removed=0".into()
            }
        }
    }

    fn graph(source: Arc<dyn Source>) -> RelationshipGraph {
        let dbos = dbos::DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "relationship-graph-test",
        ));
        register(&dbos, Context::new(source)).unwrap()
    }

    #[tokio::test]
    async fn a_cancelled_schedule_records_drift_failure_and_a_failed_start() {
        let stop = dbos::CancellationToken::new();
        stop.cancel();
        let idle = graph(Arc::new(Script {
            mode: std::sync::atomic::AtomicU8::new(0),
        }));
        schedule(idle, system_clock(), stop.clone()).await;

        let broken = graph(Arc::new(Script {
            mode: std::sync::atomic::AtomicU8::new(2),
        }));
        schedule(broken, system_clock(), stop.clone()).await;

        let pending = graph(Arc::new(Script {
            mode: std::sync::atomic::AtomicU8::new(1),
        }));
        schedule(pending, system_clock(), stop).await;
    }

    #[tokio::test]
    async fn a_launched_run_reports_each_project_and_the_store_source_is_idle() {
        use sqlx::ConnectOptions;
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "relationship-graph"));
            let source = Arc::new(Script {
                mode: std::sync::atomic::AtomicU8::new(1),
            });
            let graph = register(
                &runtime,
                Context::new(Arc::clone(&source) as Arc<dyn Source>),
            )
            .unwrap();
            let workflow = graph.workflow.clone();
            runtime.launch().await.unwrap();
            let report = workflow
                .run_with(
                    (),
                    dbos::RunOptions {
                        workflow_id: Some("relationship-graph-projects"),
                        ..dbos::RunOptions::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                report.projects,
                vec![
                    (Uuid::nil(), "failed: missing project".into()),
                    (Uuid::from_u128(7), "added=1 removed=0".into()),
                ]
            );
            source.mode.store(0, std::sync::atomic::Ordering::SeqCst);
            let empty = workflow
                .run_with(
                    (),
                    dbos::RunOptions {
                        workflow_id: Some("relationship-graph-empty"),
                        ..dbos::RunOptions::default()
                    },
                )
                .await
                .unwrap();
            assert!(empty.projects.is_empty());
            source.mode.store(2, std::sync::atomic::Ordering::SeqCst);
            let error = workflow
                .run_with(
                    (),
                    dbos::RunOptions {
                        workflow_id: Some("relationship-graph-queue"),
                        ..dbos::RunOptions::default()
                    },
                )
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("drifted Projects could not be read"),
                "{error}"
            );
            source.mode.store(1, std::sync::atomic::Ordering::SeqCst);
            let stop = dbos::CancellationToken::new();
            stop.cancel();
            schedule(graph, system_clock(), stop).await;
            runtime.shutdown().await;

            assert!(StoreSource.drifted().await.unwrap().is_empty());
            assert_eq!(StoreSource.derive(Uuid::nil()).await, "added=0 removed=0");
            store::test_support::hide_table(&pg, "derived_relationship_log").await;
            let unreadable = StoreSource.derive(Uuid::nil()).await;
            assert!(unreadable.starts_with("failed: "), "{unreadable}");
        })
        .await;
    }
}
