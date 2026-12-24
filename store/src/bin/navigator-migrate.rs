//! `navigator-migrate`: the operator's PostgreSQL migration entrypoint.
//!
//! Applies the checked-in `store/postgres/migrations` compiled into this
//! binary through `SQLx`'s transactional, advisory-locked runner on a dedicated
//! connection, then exits. It reads the same discrete `NAVIGATOR_POSTGRES_*`
//! values as the application and runs before any service accepts requests;
//! no web process applies DDL. A complete run then seeds the `clause` read
//! model from the Clause library compiled into the same release. See
//! `docs/postgres-tooling.md`.
//!
//! ```text
//! navigator-migrate                   apply every pending migration, then seed Clauses
//! navigator-migrate --through <V>     apply pending migrations up to version V
//! navigator-migrate --dir <PATH>      apply the migrations in PATH instead
//! ```

use std::process::ExitCode;

use store::postgres::PostgresDb;

const USAGE: &str = "usage: navigator-migrate [--through <version>] [--dir <path>]";

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    through: Option<i64>,
    dir: Option<std::path::PathBuf>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(|| USAGE.to_string())?;
        match flag.as_str() {
            "--through" if options.through.is_none() => {
                options.through = Some(value.parse().map_err(|_| USAGE.to_string())?);
            }
            "--dir" if options.dir.is_none() => options.dir = Some(value.into()),
            _ => return Err(USAGE.to_string()),
        }
    }
    if options.through.is_some() && options.dir.is_some() {
        return Err(USAGE.to_string());
    }
    Ok(options)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    execute(std::env::args().skip(1)).await
}

async fn execute(args: impl Iterator<Item = String>) -> ExitCode {
    let options = match parse(args) {
        Ok(options) => options,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    match run(options).await {
        Ok(applied) => {
            println!(
                "PostgreSQL migrations are current through {}",
                applied
                    .last()
                    .expect("invariant: a run applies at least one migration or fails")
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator-migrate: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(options: Options) -> Result<Vec<i64>, store::clauses::ClauseError> {
    let db = PostgresDb::from_env().await?;
    match &options.dir {
        Some(dir) => db.migrate_directory(dir).await?,
        None => db.migrate_embedded(options.through).await?,
    }
    // A complete run of this release's migrations also refreshes the Clause
    // read model from the library compiled into the same release.
    if options == Options::default() {
        if let Some(report) = store::clauses::seed_library_from_env().await? {
            println!(
                "Clause library seeded: {} versions added, {} current versions moved, {} versions retired",
                report.inserted, report.current_changed, report.retired
            );
        }
    }
    Ok(db.applied_migrations().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> impl Iterator<Item = String> {
        values
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Every case reads the process environment, so they run in one test.
    #[tokio::test]
    async fn operator_runs_report_usage_failure_and_the_applied_versions() {
        use sqlx::postgres::{PgConnectOptions, PgPool, PgSslMode};
        assert_eq!(execute(args(&["--force", "1"])).await, ExitCode::from(2));

        let port = store::test_support::postgres_test_port();
        let admin_options = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("postgres")
            .password("synthetic")
            .database("smoke")
            .ssl_mode(PgSslMode::Disable);
        let admin = PgPool::connect_with(admin_options).await.unwrap();
        let name = format!("migrate_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await
            .unwrap();
        for (key, value) in [
            ("NAVIGATOR_POSTGRES_HOST", "127.0.0.1".to_owned()),
            ("NAVIGATOR_POSTGRES_PORT", port.to_string()),
            ("NAVIGATOR_POSTGRES_USER", "postgres".to_owned()),
            ("NAVIGATOR_POSTGRES_PASSWORD", "synthetic".to_owned()),
            ("NAVIGATOR_POSTGRES_DATABASE", name.clone()),
            ("NAVIGATOR_POSTGRES_SSLMODE", "disable".to_owned()),
        ] {
            std::env::set_var(key, value);
        }

        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            execute(args(&["--dir", empty.path().to_str().unwrap()])).await,
            ExitCode::FAILURE,
            "a directory with no migrations is refused"
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("20260101000000_probe.sql"),
            "CREATE TABLE migrate_probe (id integer PRIMARY KEY);\n",
        )
        .unwrap();
        let options = parse(args(&["--dir", dir.path().to_str().unwrap()])).unwrap();
        assert_eq!(run(options).await.unwrap(), vec![20_260_101_000_000]);
        assert_eq!(
            execute(args(&["--dir", dir.path().to_str().unwrap()])).await,
            ExitCode::SUCCESS,
            "a rerun is idempotent"
        );

        // This release's own migrations and Clause library fill an empty
        // database, and a second run finds nothing left to apply.
        for statement in [
            format!("DROP DATABASE {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name}"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        assert_eq!(
            execute(args(&["--through", "1"])).await,
            ExitCode::FAILURE,
            "a target that names no migration is refused"
        );
        let applied = run(Options::default()).await.unwrap();
        assert!(applied.len() > 1);
        assert_eq!(execute(args(&[])).await, ExitCode::SUCCESS);
        assert_eq!(run(Options::default()).await.unwrap(), applied);

        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE {name} WITH (FORCE)"
        )))
        .execute(&admin)
        .await
        .unwrap();
        admin.close().await;
    }

    #[test]
    fn parses_the_operator_flags_and_refuses_anything_else() {
        assert_eq!(parse(args(&[])), Ok(Options::default()));
        assert_eq!(
            parse(args(&["--through", "20261011200000"])),
            Ok(Options {
                through: Some(20_261_011_200_000),
                dir: None
            })
        );
        assert_eq!(
            parse(args(&["--dir", "store/postgres/migrations"])),
            Ok(Options {
                through: None,
                dir: Some("store/postgres/migrations".into())
            })
        );
        for refused in [
            &["--through"][..],
            &["--through", "latest"],
            &["--force", "1"],
            &["--dir", "a", "--dir", "b"],
            &["--dir", "a", "--through", "1"],
        ] {
            assert_eq!(parse(args(refused)), Err(USAGE.to_string()), "{refused:?}");
        }
    }
}
