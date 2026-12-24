use std::collections::BTreeMap;

use archives::coverage::{DatabaseManifest, PairedManifest};
use arrow::array::{Array, StringArray};
use futures::FutureExt as _;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use store::test_support::PostgresFixture;

use super::*;

pub(super) fn portable_rules() -> impl Iterator<Item = Rule> {
    let configured: archives::coverage::ConfiguredCoverage =
        serde_json::from_str(include_str!("../../../k8s/postgres/archive/coverage.json")).unwrap();
    configured.navigator.relations.into_iter().filter(|rule| {
        matches!(rule, Rule::Derived { relation, .. }
          if matches!(relation.name.as_str(), "graph_vertex" | "graph_edge"))
    })
}

#[tokio::test]
async fn publishes_portable_navigator_graph_and_refuses_a_dangling_edge() {
    let admin = PgPool::connect_with(
        PgConnectOptions::new()
            .host("127.0.0.1")
            .port(store::test_support::postgres_test_port())
            .username("postgres")
            .password("synthetic")
            .database("smoke"),
    )
    .await
    .unwrap();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let nav_name = format!("portable_graph_nav_{id}");
    let forge_name = format!("portable_graph_forge_{id}");
    let navigator = database(&admin, &nav_name).await;
    let forgejo = database(&admin, &forge_name).await;

    sqlx::raw_sql(
        "CREATE EXTENSION age; LOAD 'age'; SET search_path = ag_catalog, public;
         SELECT create_graph('navigator_graph');
         SELECT * FROM cypher('navigator_graph', $$
           CREATE (:Person {id: '00000000-0000-4000-8000-000000000001'})
             -[:HAS_ROLE {role: 'manager', active: true}]->
             (:Entity {id: '00000000-0000-4000-8000-000000000002'})
         $$) AS (value agtype)",
    )
    .execute(&navigator)
    .await
    .unwrap();

    let mut nav_coverage = manifest(&navigator).await;
    nav_coverage.relations.extend(portable_rules());
    let forge_coverage = manifest(&forgejo).await;
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let paired = export_pair(
        source("navigator", &navigator, &nav_coverage),
        source("forgejo", &forgejo, &forge_coverage),
        &storage,
        "memory://portable-graph",
    )
    .await
    .unwrap();
    let archive = &paired.databases[0];
    let vertices = archive
        .tables
        .iter()
        .find(|table| table.table == "navigator_graph.graph_vertex")
        .expect("publish portable vertices in the Navigator snapshot");
    assert_eq!(vertices.rows, 2);
    let edges = archive
        .tables
        .iter()
        .find(|table| table.table == "navigator_graph.graph_edge")
        .expect("publish portable edges in the Navigator snapshot");
    assert_eq!(edges.rows, 1);
    assert!(archive
        .tables
        .iter()
        .any(|table| table.table == "navigator_graph.HAS_ROLE"));
    assert_eq!(archive.iceberg_metadata_keys.len(), archive.tables.len());

    assert_portable_edge(&storage, &edges.key).await;

    for (mutation, failure) in [
        (
            r#"UPDATE navigator_graph."HAS_ROLE" SET properties = '{"amount": NaN}'::ag_catalog.agtype"#,
            "invalid input syntax for type json",
        ),
        (
            r#"UPDATE navigator_graph."HAS_ROLE" SET properties = '{}'::ag_catalog.agtype,
               end_id = '123'::ag_catalog.graphid"#,
            "end_label",
        ),
    ] {
        sqlx::query(mutation).execute(&navigator).await.unwrap();
        let refused_dir = tempfile::tempdir().unwrap();
        let refused_storage = FsStorage::new(refused_dir.path()).await.unwrap();
        let error = export_pair(
            source("navigator", &navigator, &nav_coverage),
            source("forgejo", &forgejo, &forge_coverage),
            &refused_storage,
            "memory://portable-graph",
        )
        .await
        .unwrap_err();
        let cause = format!("{error:#}");
        assert!(
            cause.contains("graph_edge") && cause.contains(failure),
            "{cause}"
        );
        assert!(refused_storage.list("").await.unwrap().is_empty());
    }

    for (pool, name) in [(navigator, nav_name), (forgejo, forge_name)] {
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {name}")))
            .execute(&admin)
            .await
            .unwrap();
    }
}

async fn assert_portable_edge(storage: &FsStorage, key: &str) {
    let (graphids, edges) = read_edges(storage, key).await;
    assert!(graphids[0].parse::<i64>().is_ok());
    assert_eq!(
        edges,
        [Edge {
            label: "HAS_ROLE".into(),
            start: (
                "Person".into(),
                "00000000-0000-4000-8000-000000000001".into()
            ),
            end: (
                "Entity".into(),
                "00000000-0000-4000-8000-000000000002".into()
            ),
            properties: r#"{"active":true,"role":"manager"}"#.into(),
        }],
    );
}

#[tokio::test]
async fn reconciles_portable_edges_with_a_rebuild_from_archived_relations() {
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(store::test_support::postgres_test_port())
        .username("postgres")
        .password("synthetic")
        .database("smoke")
        .options([("session_preload_libraries", "age")]);
    let source = PostgresFixture::create(options.clone()).await.unwrap();
    let target = PostgresFixture::create(options.clone()).await.unwrap();
    let admin = PgPool::connect_with(options).await.unwrap();
    let name = format!("reconcile_graph_forge_{}", uuid::Uuid::new_v4().simple());
    let forge = database(&admin, &name).await;

    let result = std::panic::AssertUnwindSafe(reconcile_archive(
        source.postgres(),
        target.postgres(),
        &forge,
    ))
    .catch_unwind()
    .await;
    forge.close().await;
    let forge_cleanup = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {name}")))
        .execute(&admin)
        .await;
    let source_cleanup = source.close().await;
    let target_cleanup = target.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    forge_cleanup.unwrap();
    source_cleanup.unwrap();
    target_cleanup.unwrap();
}

async fn reconcile_archive(original: &PostgresDb, target: &PostgresDb, forge: &PgPool) {
    const LOCATION: &str = "memory://graph-reconciliation";
    sqlx::raw_sql(
        "INSERT INTO person (name,email) VALUES ('Synthetic Person','graph@example.test');
         INSERT INTO entity_type (name) VALUES ('Synthetic Type');
         INSERT INTO jurisdiction (name) VALUES ('Synthetic Jurisdiction');
         INSERT INTO entity (name,entity_type_id,jurisdiction_id)
             SELECT 'Synthetic Entity', e.id, j.id FROM entity_type e CROSS JOIN jurisdiction j;
         INSERT INTO entity_role (person_id,entity_id,role)
             SELECT p.id,e.id,roles.role FROM person p CROSS JOIN entity e
             CROSS JOIN (VALUES ('director'), ('manager')) AS roles(role);
         INSERT INTO firm (name,status,slug) VALUES ('Synthetic Firm','active','synthetic-firm');
         INSERT INTO person_firm_role (person_id,firm_id,membership)
             SELECT p.id,f.id,'lawyer' FROM person p CROSS JOIN firm f",
    )
    .execute(original.pool())
    .await
    .unwrap();
    store::postgres_graph::project_graph(original)
        .await
        .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let paired = export_graph(original.pool(), forge, &storage, LOCATION).await;
    let mut relational = paired.clone();
    retain_graph_sources(&mut relational);
    restore::restore_pair(
        &relational,
        &storage,
        LOCATION,
        target.pool(),
        forge,
        target,
    )
    .await;
    // Advance the target's graph IDs before taking the independent rebuild.
    store::postgres_graph::project_graph(target).await.unwrap();
    store::postgres_graph::project_graph(target).await.unwrap();
    let rebuilt = export_graph(target.pool(), forge, &storage, LOCATION).await;

    let (old_ids, archived) = read_edges(&storage, graph_edge_key(&paired.databases[0])).await;
    let (new_ids, mut rebuilt) = read_edges(&storage, graph_edge_key(&rebuilt.databases[0])).await;
    assert_eq!(archived.len(), 3);
    assert_ne!(old_ids, new_ids);
    assert_eq!(edge_differences(&archived, &rebuilt), BTreeMap::new());

    let edge = rebuilt
        .iter_mut()
        .find(|edge| edge.label == "HAS_ROLE")
        .unwrap();
    edge.properties = r#"{"role":"synthetic renamed role"}"#.into();
    assert_eq!(
        edge_differences(&archived, &rebuilt),
        BTreeMap::from([(
            "HAS_ROLE",
            EdgeDifference {
                missing: 1,
                unexpected: 1
            }
        )]),
    );
}

async fn export_graph(
    navigator: &PgPool,
    forge: &PgPool,
    storage: &FsStorage,
    base: &str,
) -> PairedManifest {
    let mut navigator_manifest = manifest(navigator).await;
    navigator_manifest.relations.extend(portable_rules());
    export_pair(
        source("navigator", navigator, &navigator_manifest),
        source("forgejo", forge, &manifest(forge).await),
        storage,
        base,
    )
    .await
    .unwrap()
}

// Restore source rows only so the comparison cannot read back copied AGE edges.
fn retain_graph_sources(paired: &mut PairedManifest) {
    let navigator = &mut paired.databases[0];
    let selected = navigator
        .schemas
        .iter()
        .enumerate()
        .filter_map(|(index, schema)| {
            (schema.relation.schema == "public"
                && [
                    "entity",
                    "entity_role",
                    "entity_type",
                    "firm",
                    "jurisdiction",
                    "person",
                    "person_firm_role",
                ]
                .contains(&schema.relation.name.as_str()))
            .then_some(index)
        })
        .collect::<Vec<_>>();
    navigator.tables = selected
        .iter()
        .map(|&i| navigator.tables[i].clone())
        .collect();
    navigator.iceberg_metadata_keys = selected
        .iter()
        .map(|&i| navigator.iceberg_metadata_keys[i].clone())
        .collect();
    navigator.schemas = selected
        .iter()
        .map(|&i| navigator.schemas[i].clone())
        .collect();
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    label: String,
    // Each endpoint is identified by its label and stable source key.
    start: (String, String),
    end: (String, String),
    properties: String,
}

fn graph_edge_key(archive: &DatabaseManifest) -> &str {
    &archive
        .tables
        .iter()
        .find(|table| table.table == "navigator_graph.graph_edge")
        .unwrap()
        .key
}

async fn read_edges(storage: &FsStorage, key: &str) -> (Vec<String>, Vec<Edge>) {
    let file = storage.get(key).await.unwrap();
    let mut graphids = Vec::new();
    let mut edges = Vec::new();
    for batch in ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(file.bytes))
        .unwrap()
        .build()
        .unwrap()
    {
        let batch = batch.unwrap();
        let columns = [
            "label",
            "start_label",
            "start_key",
            "end_label",
            "end_key",
            "properties",
            "graphid",
        ]
        .map(|name| {
            batch
                .column_by_name(name)
                .unwrap()
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
        });
        for row in 0..batch.num_rows() {
            assert!(columns.iter().all(|column| !column.is_null(row)));
            let [label, from, from_key, to, to_key, properties, graphid] =
                columns.map(|column| column.value(row));
            let mut properties: serde_json::Value = serde_json::from_str(properties).unwrap();
            properties.sort_all_objects();
            edges.push(Edge {
                label: label.into(),
                start: (from.into(), from_key.into()),
                end: (to.into(), to_key.into()),
                properties: properties.to_string(),
            });
            graphids.push(graphid.into());
        }
    }
    graphids.sort_unstable();
    (graphids, edges)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct EdgeDifference {
    missing: u64,
    unexpected: u64,
}

// Report edge counts by label without printing graph contents.
fn edge_differences<'a>(
    archived: &'a [Edge],
    rebuilt: &'a [Edge],
) -> BTreeMap<&'a str, EdgeDifference> {
    let mut unmatched = BTreeMap::<&Edge, i64>::new();
    for (edges, delta) in [(archived, 1), (rebuilt, -1)] {
        for edge in edges {
            *unmatched.entry(edge).or_default() += delta;
        }
    }
    let mut labels = BTreeMap::<&str, EdgeDifference>::new();
    for (edge, delta) in unmatched.into_iter().filter(|(_, delta)| *delta != 0) {
        let difference = labels.entry(&edge.label).or_default();
        if delta > 0 {
            difference.missing += delta.unsigned_abs();
        } else {
            difference.unexpected += delta.unsigned_abs();
        }
    }
    labels
}
