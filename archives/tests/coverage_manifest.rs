//! The committed archive coverage manifest (`k8s/postgres/archive/coverage.json`)
//! against the database this release creates.
//!
//! A deployed Archives run refuses a generation when the live database holds a
//! relation the manifest does not name. The PostgreSQL test builds a fresh
//! database the way production does — every embedded migration, then the DBOS
//! SDK's own schema — and checks the Navigator half against it, so a migration
//! that adds a table fails here instead of at the next scheduled run. On
//! failure it prints a review draft of the observed inventory.
//!
//! The PostgreSQL test fails without `NAVIGATOR_TEST_POSTGRES_PORT`.

use std::sync::Arc;

use archives::coverage::{
    draft, inventory, ConfiguredCoverage, CoverageManifest, RelationKind, Rule,
};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use workflows::dbos_engine;

const COMMITTED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../k8s/postgres/archive/coverage.json"
));

fn committed() -> ConfiguredCoverage {
    serde_json::from_str(COMMITTED).expect("coverage.json is a coverage manifest")
}

fn relations(manifest: &CoverageManifest) -> Vec<archives::coverage::Relation> {
    manifest
        .relations
        .iter()
        .map(|rule| match rule {
            Rule::Export(relation)
            | Rule::AssistantChatRetention { relation, .. }
            | Rule::Derived { relation, .. } => relation.clone(),
        })
        .filter(|relation| relation.kind != RelationKind::Derived)
        .collect()
}

/// Check relation identities, reviewed projections, view reasons, and large-object coverage.
#[test]
fn the_committed_manifest_is_well_formed() {
    let coverage = committed();
    for (name, manifest) in [
        ("navigator", &coverage.navigator),
        ("forgejo", &coverage.forgejo),
    ] {
        manifest
            .verify(&relations(manifest))
            .unwrap_or_else(|error| panic!("{name} coverage: {error}"));
        for catalog in ["pg_largeobject", "pg_largeobject_metadata"] {
            assert!(
                manifest.relations.iter().any(|rule| matches!(
                    rule,
                    Rule::Export(relation)
                        if relation.schema == "pg_catalog" && relation.name == catalog
                )),
                "{name} coverage must export pg_catalog.{catalog}"
            );
        }
    }
    let chat_retention: Vec<_> = coverage
        .navigator
        .relations
        .iter()
        .filter_map(|rule| match rule {
            Rule::AssistantChatRetention { relation, .. } => {
                Some((relation.schema.as_str(), relation.name.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        chat_retention,
        [("public", "assistant_chat"), ("public", "assistant_turn")]
    );
    assert!(coverage
        .forgejo
        .relations
        .iter()
        .all(|rule| !matches!(rule, Rule::AssistantChatRetention { .. })));
    let graph_projections = coverage
        .navigator
        .relations
        .iter()
        .filter_map(|rule| match rule {
            Rule::Derived { relation, .. } if relation.kind == RelationKind::Derived => {
                Some(relation.name.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(graph_projections, ["graph_edge", "graph_vertex"]);

    let schemas = |manifest: &CoverageManifest| {
        relations(manifest)
            .into_iter()
            .map(|relation| relation.schema)
            .collect::<std::collections::BTreeSet<_>>()
    };
    for schema in ["public", "dbos", "ag_catalog", "navigator_graph"] {
        assert!(
            schemas(&coverage.navigator).contains(schema),
            "navigator coverage must name the {schema} schema"
        );
    }
}

/// A fresh database, or `None` when no test PostgreSQL is set.
async fn database() -> Option<(PgConnectOptions, u16, String)> {
    let port = store::test_support::postgres_test_port();
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("synthetic")
        .database(
            &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
        )
        .ssl_mode(PgSslMode::Disable);
    let admin = sqlx::PgPool::connect_with(options.clone())
        .await
        .expect("connect to the test server");
    let name = format!("archive_coverage_{}", uuid::Uuid::now_v7().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create the test database");
    admin.close().await;
    Some((options.database(&name), port, name))
}

#[tokio::test]
async fn the_navigator_manifest_names_every_relation_this_release_creates() {
    let Some((options, port, name)) = database().await else {
        return;
    };
    let db = store::postgres::PostgresDb::connect(options.clone())
        .await
        .expect("connect to the fresh database");
    db.migrate_embedded(None)
        .await
        .expect("apply every embedded migration");

    // DBOS creates its `dbos` schema when it launches, as `web` does.
    let settings = dbos_engine::Settings::from_lookup(|key| {
        Some(match key {
            dbos_engine::HOST_ENV => "127.0.0.1".to_owned(),
            dbos_engine::PORT_ENV => port.to_string(),
            dbos_engine::USER_ENV => "postgres".to_owned(),
            dbos_engine::PASSWORD_ENV => "synthetic".to_owned(),
            dbos_engine::DATABASE_ENV => name.clone(),
            dbos_engine::SSLMODE_ENV => "disable".to_owned(),
            dbos_engine::RELEASE_ENV => "test".to_owned(),
            dbos_engine::EXECUTOR_ID_ENV => "archive-coverage-test".to_owned(),
            _ => return None,
        })
    })
    .expect("DBOS settings");
    dbos_engine::Executor::launch(&settings, Arc::new(workflows::CapturingNotifier::new()))
        .await
        .expect("launch DBOS")
        .shutdown()
        .await;

    let pool = sqlx::PgPool::connect_with(options)
        .await
        .expect("connect to the fresh database");
    let mut tx = pool.begin().await.expect("begin");
    let observed = inventory(&mut tx).await.expect("read the inventory");
    tx.rollback().await.expect("rollback");
    if let Err(error) = committed().navigator.verify(&observed) {
        panic!(
            "k8s/postgres/archive/coverage.json no longer matches the migrated database ({error}).\n\
             Review this draft and update the `navigator` half:\n{}",
            serde_json::to_string_pretty(&draft(observed)).expect("draft serializes")
        );
    }
}
