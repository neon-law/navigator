use arrow::array::StringArray;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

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
    let file = storage.get(key).await.unwrap();
    let batch = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(file.bytes))
        .unwrap()
        .build()
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let string = |column: &str| {
        batch
            .column_by_name(column)
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0)
    };
    assert_eq!(string("label"), "HAS_ROLE");
    assert_eq!(string("start_label"), "Person");
    assert_eq!(string("start_key"), "00000000-0000-4000-8000-000000000001");
    assert_eq!(string("end_label"), "Entity");
    assert_eq!(string("end_key"), "00000000-0000-4000-8000-000000000002");
    assert!(string("graphid").parse::<i64>().is_ok());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(string("properties")).unwrap(),
        serde_json::json!({"role": "manager", "active": true})
    );
}
