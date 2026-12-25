//! Discover the versioned Clause library shipped with this binary or stored
//! in the configured PostgreSQL read model.

use std::process::ExitCode;

use store::postgres::PostgresDb;

struct ListedClause {
    code: String,
    version: i32,
    kind: String,
    is_current: bool,
    retired: bool,
}

pub fn list() -> ExitCode {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(list_sources()))
    {
        Ok(clauses) => {
            for clause in clauses {
                println!(
                    "{}@{} — {} — {}",
                    clause.code,
                    clause.version,
                    clause.kind,
                    if clause.retired {
                        "retired"
                    } else if clause.is_current {
                        "current"
                    } else {
                        "not current"
                    }
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error}");
            ExitCode::from(1)
        }
    }
}

pub fn show(source: &str) -> ExitCode {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(show_source(source)))
    {
        Ok(yaml) => {
            print!("{yaml}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error}");
            ExitCode::from(1)
        }
    }
}

async fn list_sources() -> Result<Vec<ListedClause>, String> {
    let catalog = if std::env::var_os("NAVIGATOR_POSTGRES_HOST").is_some() {
        store::clauses::catalog().await
    } else {
        store::clauses::bundled_catalog()
    };
    catalog
        .map(|clauses| {
            clauses
                .into_iter()
                .map(|clause| ListedClause {
                    code: clause.code,
                    version: clause.version,
                    kind: clause.kind,
                    is_current: clause.is_current,
                    retired: clause.retired_at.is_some(),
                })
                .collect()
        })
        .map_err(|error| error.to_string())
}

async fn show_source(source: &str) -> Result<String, String> {
    if std::env::var_os("NAVIGATOR_POSTGRES_HOST").is_some() {
        let db = PostgresDb::application()
            .await
            .map_err(|error| error.to_string())?;
        let (code, version) = parse_source(source)?;
        let clause = store::clauses::get(&db, code, version)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("unknown Clause version `{source}`"))?;
        let shown = serde_yaml::to_string(&serde_json::json!({
            "retired_at": clause.retired_at,
            "kind": clause.kind,
            "inputs": clause.inputs,
            "body": clause.body,
        }));
        return Ok(shown.expect("invariant: a JSON object of plain fields renders as YAML"));
    }
    rules::clauses::show(source)
}

fn parse_source(source: &str) -> Result<(&str, i32), String> {
    let (code, version) = source
        .rsplit_once('@')
        .and_then(|(code, version)| Some((code, version.parse::<i32>().ok()?)))
        .filter(|(code, version)| !code.is_empty() && *version > 0)
        .ok_or_else(|| format!("invalid Clause source `{source}`; use code@version"))?;
    Ok((code, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_source_splits_code_and_positive_version() {
        assert_eq!(parse_source("engagement@2"), Ok(("engagement", 2)));
        assert_eq!(parse_source("a@b@3"), Ok(("a@b", 3)));
        for bad in [
            "engagement",
            "@1",
            "engagement@0",
            "engagement@x",
            "engagement@-1",
        ] {
            assert_eq!(
                parse_source(bad).unwrap_err(),
                format!("invalid Clause source `{bad}`; use code@version")
            );
        }
    }

    #[test]
    fn bundled_library_lists_and_shows_without_postgres() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let listed = runtime.block_on(list_sources()).unwrap();
        assert!(!listed.is_empty());
        assert!(listed.iter().all(|clause| clause.version > 0));
        let first = format!("{}@{}", listed[0].code, listed[0].version);
        let yaml = runtime.block_on(show_source(&first)).unwrap();
        assert!(yaml.contains("body"), "{yaml}");
        assert_eq!(
            runtime.block_on(show_source("missing@1")).unwrap_err(),
            "unknown Clause version `missing@1`"
        );
        assert_eq!(format!("{:?}", list()), format!("{:?}", ExitCode::SUCCESS));
        assert_eq!(
            format!("{:?}", show(&first)),
            format!("{:?}", ExitCode::SUCCESS)
        );
        assert_eq!(
            format!("{:?}", show("missing@1")),
            format!("{:?}", ExitCode::from(1))
        );
    }

    #[tokio::test]
    async fn a_configured_database_serves_the_seeded_library_instead_of_the_bundle() {
        std::env::set_var("NAVIGATOR_POSTGRES_HOST", "127.0.0.1");
        store::test_support::with_postgres(async {
            assert!(list_sources().await.unwrap().is_empty());
            let seeded = store::clauses::seed_library_from_env().await.unwrap();
            assert!(seeded.is_some());
            let listed = list_sources().await.unwrap();
            let bundled = store::clauses::bundled_catalog().unwrap();
            assert_eq!(listed.len(), bundled.len());
            let first = format!("{}@{}", listed[0].code, listed[0].version);
            let yaml = show_source(&first).await.unwrap();
            assert!(
                yaml.contains("body:") && yaml.contains("retired_at:"),
                "{yaml}"
            );
            assert_eq!(
                show_source("missing@1").await.unwrap_err(),
                "unknown Clause version `missing@1`"
            );
            assert_eq!(
                show_source("missing").await.unwrap_err(),
                "invalid Clause source `missing`; use code@version"
            );
            let pg = PostgresDb::from_env().await.unwrap();
            sqlx::query("ALTER TABLE clause RENAME TO clause_offline")
                .execute(pg.pool())
                .await
                .unwrap();
            let unread = show_source(&first).await.unwrap_err();
            assert!(!unread.starts_with("unknown Clause"), "{unread}");
        })
        .await;
    }
}
