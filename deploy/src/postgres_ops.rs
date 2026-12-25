//! PostgreSQL application checks and graph maintenance.

use std::{process::ExitCode, time::Duration};

use anyhow::Context;
use clap::Subcommand;
use serde_json::json;
use store::postgres::PostgresDb;

/// `hudson ops postgres`.
#[derive(Debug, Subcommand)]
pub enum PostgresCmd {
    /// Generate or check the compiled native-origin release contract without connecting to any service.
    NativeOriginContract {
        /// Canonical restore artifact destination.
        #[arg(long)]
        out: std::path::PathBuf,
        /// Refuse when the existing artifact differs; write nothing.
        #[arg(long)]
        check: bool,
    },
    /// Verify completed application history using PostgreSQL alone; writes nothing.
    Ready {
        /// Print one content-free JSON object.
        #[arg(long)]
        json: bool,
    },
    /// Report connection counts, longest-running queries, and lock waits using only read-only statistics.
    Health,
    /// Activate DBOS ownership without copying workflow state.
    ActivateDbos {
        /// Environment label recorded in the ownership receipt.
        #[arg(long)]
        environment: String,
        /// Confirm previous writers are stopped and pending work drained.
        #[arg(long, required = true)]
        operator_writers_held: bool,
        /// Acknowledge discarding retained source workflow state.
        #[arg(long, required = true)]
        acknowledge_discard: bool,
    },
    /// Verify or rebuild the Apache AGE projection from PostgreSQL.
    #[command(subcommand)]
    Graph(GraphCmd),
}

/// `hudson ops postgres graph`.
#[derive(Debug, Subcommand)]
pub enum GraphCmd {
    /// Compare the graph with its relational sources without writing.
    Parity,
    /// Rebuild the projection using the migration login, then verify it.
    Rebuild,
}

const DRIFT: u8 = 1;
const UNAVAILABLE: u8 = 2;

fn native_origin_contract(out: &std::path::Path, check: bool) -> Result<(), &'static str> {
    let mut bytes = serde_json::to_vec_pretty(&store::postgres::native_origin::release_contract())
        .map_err(|_| "could not encode native-origin release contract")?;
    bytes.push(b'\n');
    if check {
        let actual = std::fs::read(out).map_err(|_| "native-origin release contract is missing")?;
        if actual != bytes {
            return Err("native-origin release contract differs from the current binary");
        }
    } else {
        std::fs::write(out, bytes).map_err(|_| "could not write native-origin release contract")?;
    }
    Ok(())
}

/// Run one `ops postgres` command.
pub fn run(command: PostgresCmd) -> ExitCode {
    match command {
        PostgresCmd::NativeOriginContract { out, check } => {
            match native_origin_contract(&out, check) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("navigator: {error}");
                    ExitCode::from(UNAVAILABLE)
                }
            }
        }
        PostgresCmd::Ready { json } => crate::postgres_admission::run(json),
        PostgresCmd::Health => run_on(command_runtime(), health()),
        PostgresCmd::ActivateDbos {
            environment,
            operator_writers_held: true,
            acknowledge_discard: true,
        } => run_on(command_runtime(), activate_dbos(&environment)),
        PostgresCmd::ActivateDbos { .. } => ExitCode::from(UNAVAILABLE),
        PostgresCmd::Graph(command) => run_on(command_runtime(), graph(&command)),
    }
}

/// Run one command's work on a runtime of its own. The work is separate so a
/// test awaits it on the runtime that owns the fixture's connections.
pub(crate) fn run_on(
    runtime: std::io::Result<tokio::runtime::Runtime>,
    work: impl std::future::Future<Output = ExitCode>,
) -> ExitCode {
    match runtime {
        Ok(runtime) => runtime.block_on(work),
        Err(error) => {
            eprintln!("hudson: could not start the PostgreSQL command runtime: {error}");
            ExitCode::from(UNAVAILABLE)
        }
    }
}

pub(crate) fn command_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

async fn health() -> ExitCode {
    report_health(Box::pin(health_snapshot())).await
}

async fn report_health(
    snapshot: std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<serde_json::Value>>>,
    >,
) -> ExitCode {
    match tokio::time::timeout(Duration::from_secs(5), snapshot).await {
        Ok(Ok(report)) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Ok(Err(error)) => {
            eprintln!("hudson: PostgreSQL health unavailable: {error}");
            ExitCode::from(UNAVAILABLE)
        }
        Err(_) => {
            eprintln!("hudson: PostgreSQL health check timed out");
            ExitCode::from(UNAVAILABLE)
        }
    }
}

async fn health_snapshot() -> anyhow::Result<serde_json::Value> {
    let db = PostgresDb::from_env().await?;
    let mut transaction = db
        .pool()
        .begin_with("BEGIN READ ONLY")
        .await
        .context("begin read-only statistics transaction")?;
    sqlx::query("SET LOCAL statement_timeout = '3s'")
        .execute(&mut *transaction)
        .await
        .context("set statistics query timeout")?;
    let report = sqlx::query_scalar(include_str!("postgres_health.sql"))
        .fetch_one(&mut *transaction)
        .await
        .context("read PostgreSQL activity and lock waits")?;
    transaction
        .rollback()
        .await
        .context("close statistics transaction")?;
    Ok(report)
}

async fn activate_dbos(environment: &str) -> ExitCode {
    let result = async {
        let postgres = PostgresDb::application()
            .await
            .map_err(|_| anyhow::anyhow!("admitted PostgreSQL unavailable"))?;
        anyhow::Ok(
            store::durable_object_handover::activate_without_capture(&postgres, environment)
                .await?,
        )
    }
    .await;
    match result {
        Ok(projects) => {
            println!(
                "{}",
                json!({ "native_activation": true, "historical_projects": projects })
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("hudson: DBOS activation failed: {error:#}");
            ExitCode::from(UNAVAILABLE)
        }
    }
}

async fn graph(command: &GraphCmd) -> ExitCode {
    let result = async {
        let pg = PostgresDb::from_env().await?;
        if matches!(command, GraphCmd::Rebuild) {
            store::postgres_graph::project_graph(&pg).await?;
        }
        anyhow::Ok(store::postgres_graph::validate_graph(&pg).await?)
    }
    .await;
    match result {
        Ok(validation) => {
            println!(
                "{}",
                json!({
                    "clean": validation.is_clean(),
                    "vertices": validation.vertices,
                    "source_vertices": validation.source_vertices,
                    "edges": validation.edges,
                    "source_edges": validation.source_edges,
                    "broken_endpoints": validation.broken_endpoints
                })
            );
            if validation.is_clean() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(DRIFT)
            }
        }
        Err(error) => {
            eprintln!("navigator: graph operation failed: {error:#}");
            ExitCode::from(UNAVAILABLE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract_bytes() -> Vec<u8> {
        let mut bytes =
            serde_json::to_vec_pretty(&store::postgres::native_origin::release_contract())
                .expect("release contract encodes");
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn native_origin_contract_writes_the_release_document_and_a_matching_check_passes() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("native-origin.json");
        assert_eq!(
            run(PostgresCmd::NativeOriginContract {
                out: out.clone(),
                check: false,
            }),
            ExitCode::SUCCESS
        );
        let written = std::fs::read(&out).unwrap();
        assert_eq!(written, contract_bytes());
        let document: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(document["format_version"], 1);
        assert!(document["schema_contract"].is_array());
        assert!(document["authority_contract"].is_array());
        assert_eq!(
            run(PostgresCmd::NativeOriginContract {
                out: out.clone(),
                check: true,
            }),
            ExitCode::SUCCESS
        );
        assert_eq!(std::fs::read(&out).unwrap(), written);
    }

    #[test]
    fn native_origin_check_refuses_a_mismatch_or_a_missing_file_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("native-origin.json");
        assert_eq!(
            run(PostgresCmd::NativeOriginContract {
                out: out.clone(),
                check: true,
            }),
            ExitCode::from(UNAVAILABLE)
        );
        assert!(!out.exists());

        std::fs::write(&out, b"{}\n").unwrap();
        assert_eq!(
            run(PostgresCmd::NativeOriginContract {
                out: out.clone(),
                check: true,
            }),
            ExitCode::from(UNAVAILABLE)
        );
        assert_eq!(std::fs::read(&out).unwrap(), b"{}\n");

        let missing_parent = dir.path().join("missing").join("native-origin.json");
        assert_eq!(
            run(PostgresCmd::NativeOriginContract {
                out: missing_parent.clone(),
                check: false,
            }),
            ExitCode::from(UNAVAILABLE)
        );
        assert!(!missing_parent.exists());
    }

    #[test]
    fn activation_refuses_unless_both_operator_acknowledgements_are_set() {
        for (writers, discard) in [(false, true), (true, false), (false, false)] {
            assert_eq!(
                run(PostgresCmd::ActivateDbos {
                    environment: String::new(),
                    operator_writers_held: writers,
                    acknowledge_discard: discard,
                }),
                ExitCode::from(UNAVAILABLE),
                "writers={writers} discard={discard}"
            );
        }
    }

    #[tokio::test]
    async fn health_reports_the_blocker_without_exposing_query_text() {
        store::test_support::with_postgres(async {
            let db = PostgresDb::from_env().await.unwrap();
            let mut blocker = db.pool().begin().await.unwrap();
            let blocker_pid: i64 = sqlx::query_scalar("SELECT pg_backend_pid()::bigint")
                .fetch_one(&mut *blocker)
                .await
                .unwrap();
            sqlx::query("SELECT pg_advisory_xact_lock(1)")
                .execute(&mut *blocker)
                .await
                .unwrap();

            let mut waiting = db.pool().acquire().await.unwrap();
            let waiting_pid: i64 = sqlx::query_scalar("SELECT pg_backend_pid()::bigint")
                .fetch_one(&mut *waiting)
                .await
                .unwrap();
            let is_waiting = |snapshot: &serde_json::Value| {
                let waits = snapshot["waiting_on_locks"].as_array().unwrap();
                waits.iter().any(|wait| wait["pid"] == waiting_pid)
            };
            let mut snapshot = health_snapshot().await.unwrap();
            assert!(!is_waiting(&snapshot));
            let waiter = tokio::spawn(async move {
                sqlx::query("SELECT pg_advisory_xact_lock(1) /* synthetic health query */")
                    .execute(&mut *waiting)
                    .await
            });
            let report = tokio::time::timeout(Duration::from_secs(10), async {
                while !is_waiting(&snapshot) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    snapshot = health_snapshot().await?;
                }
                Ok::<_, anyhow::Error>(snapshot)
            })
            .await;
            blocker.rollback().await.unwrap();
            waiter.await.unwrap().unwrap();

            let report = report.expect("observe the PostgreSQL lock wait").unwrap();
            let wait = report["waiting_on_locks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|wait| wait["pid"] == waiting_pid)
                .unwrap();
            assert_eq!(wait["blocking_pids"], json!([blocker_pid]));
            assert!(report["client_connections"].as_u64().unwrap() >= 2);
            assert!(!report.to_string().contains("synthetic health query"));
        })
        .await;
    }

    #[tokio::test]
    async fn commands_read_the_admitted_database_and_report_its_graph() {
        store::test_support::with_postgres(async {
            assert_eq!(health().await, ExitCode::SUCCESS);
            assert_eq!(graph(&GraphCmd::Rebuild).await, ExitCode::SUCCESS);
            assert_eq!(graph(&GraphCmd::Parity).await, ExitCode::SUCCESS);
            let pg = PostgresDb::from_env().await.unwrap();
            sqlx::query("INSERT INTO person (name,email,role) VALUES ('Synthetic','graph-drift@example.test','client')")
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(graph(&GraphCmd::Parity).await, ExitCode::from(DRIFT));
            assert_eq!(activate_dbos("staging").await, ExitCode::from(UNAVAILABLE));
        })
        .await;
    }

    #[test]
    fn a_command_whose_runtime_cannot_start_is_unavailable() {
        let work = std::future::ready(ExitCode::SUCCESS);
        let refused = run_on(Err(std::io::Error::other("no threads")), work);
        assert_eq!(refused, ExitCode::from(UNAVAILABLE));
    }

    /// A health query that never answers is reported after five seconds.
    #[tokio::test(start_paused = true)]
    async fn a_health_check_that_never_answers_times_out() {
        let waited = report_health(Box::pin(std::future::pending())).await;
        assert_eq!(waited, ExitCode::from(UNAVAILABLE));
    }

    #[test]
    fn postgres_commands_fail_closed_when_postgres_is_unconfigured() {
        let _restore = crate::test_env::RestoreEnv::of(["NAVIGATOR_POSTGRES_HOST"]);
        std::env::remove_var("NAVIGATOR_POSTGRES_HOST");
        assert_eq!(
            run(PostgresCmd::Ready { json: false }),
            ExitCode::from(UNAVAILABLE)
        );
        assert_eq!(
            run(PostgresCmd::Ready { json: true }),
            ExitCode::from(UNAVAILABLE)
        );
        assert_eq!(run(PostgresCmd::Health), ExitCode::from(UNAVAILABLE));
        assert_eq!(
            run(PostgresCmd::ActivateDbos {
                environment: String::new(),
                operator_writers_held: true,
                acknowledge_discard: true,
            }),
            ExitCode::from(UNAVAILABLE)
        );
        assert_eq!(
            run(PostgresCmd::Graph(GraphCmd::Parity)),
            ExitCode::from(UNAVAILABLE)
        );
        assert_eq!(
            run(PostgresCmd::Graph(GraphCmd::Rebuild)),
            ExitCode::from(UNAVAILABLE)
        );
    }

    /// A database whose earlier workflow history was captured is activated
    /// once; a second activation finds the recorded owner.
    #[tokio::test]
    async fn a_captured_database_activates_dbos_ownership() {
        store::test_support::with_captured_postgres(async {
            assert_eq!(activate_dbos("synthetic").await, ExitCode::SUCCESS);
            let pg = PostgresDb::from_env().await.unwrap();
            store::durable_object_handover::verify_runtime_ownership(&pg)
                .await
                .unwrap();
        })
        .await;
    }
}
