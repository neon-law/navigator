use super::*;
use arrow::array::Array;
use chrono::{Days, TimeDelta, TimeZone};
use cloud::FsStorage;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::PgPool;
use store::sent_emails::NewSentEmail;

const BASE: &str = "gs://synthetic-archives";

/// A fresh database with the canonical schema: the store handle the exporter
/// uses, and a raw pool for the assertions it cannot make.
async fn database() -> Option<(PostgresDb, PgPool)> {
    let port = store::test_support::postgres_test_port();
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("synthetic")
        .ssl_mode(PgSslMode::Disable);
    let admin = PgPool::connect_with(options.clone().database(
        &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
    ))
    .await
    .unwrap();
    let database = format!("sent_email_export_{}", uuid::Uuid::now_v7().simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let options = options
        .database(&database)
        .options([("session_preload_libraries", "age")]);
    let setup = PgPool::connect_with(options.clone()).await.unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS age; LOAD 'age';")
        .execute(&setup)
        .await
        .unwrap();
    sqlx::raw_sql(store::postgres_schema::canonical_schema())
        .execute(&setup)
        .await
        .unwrap();
    Some((PostgresDb::connect(options).await.unwrap(), setup))
}

async fn send(pg: &PostgresDb, sent_at: DateTime<Utc>) -> SentEmail {
    log::record(
        pg,
        &NewSentEmail {
            recipient: "recipient@example.com".into(),
            subject: "Synthetic subject".into(),
            sender: "sender@example.com".into(),
            project_id: None,
            person_id: Some(uuid::Uuid::now_v7()),
            template_slug: Some("welcome".into()),
            body: "Synthetic body".into(),
            outcome: "sent".into(),
            sg_message_id: Some("synthetic-receipt".into()),
            sent_at,
        },
    )
    .await
    .unwrap()
}

fn noon(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(12, 0, 0).unwrap().and_utc()
}

async fn table(storage: &FsStorage) -> Current {
    current(storage, BASE).await.unwrap().expect("table exists")
}

#[tokio::test]
async fn a_day_lands_once_in_a_day_partitioned_table_and_a_rerun_writes_nothing() {
    let Some((pg, _raw)) = database().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let now = Utc::now();
    let day = now.date_naive() - Days::new(1);
    let written = send(&pg, noon(day)).await;

    assert_eq!(
        log::pending_days(&pg, now.date_naive()).await.unwrap(),
        vec![day]
    );
    let first = export_day(&pg, &storage, BASE, day, now).await.unwrap();
    assert!(
        matches!(first, DayOutcome::Committed { rows: 1, .. }),
        "{first:?}"
    );
    assert!(log::pending_days(&pg, now.date_naive())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        export_day(&pg, &storage, BASE, day, now).await.unwrap(),
        DayOutcome::Unchanged { rows: 1 }
    );

    let current = table(&storage).await;
    assert_eq!(
        current.version, 1,
        "the re-run committed no second snapshot"
    );
    assert_eq!(current.manifests.len(), 1);
    let spec = current.metadata.default_partition_spec();
    assert_eq!(spec.fields().len(), 1);
    assert_eq!(spec.fields()[0].name, PARTITION_FIELD);
    assert_eq!(spec.fields()[0].transform, Transform::Day);

    let ledger = log::export_for(&pg, day).await.unwrap().unwrap();
    assert_eq!(ledger.row_count, 1);
    let key = key_of(BASE, &ledger.data_file).unwrap();
    assert!(key.starts_with(&format!("{TABLE_PREFIX}/data/sent_at_day={day}/")));
    let bytes = storage.get(key).await.unwrap().bytes;
    let batches: Vec<_> = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes))
        .unwrap()
        .build()
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let ids = batches[0]
        .column_by_name("id")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(ids.value(0), written.id.to_string());
    assert!(batches[0].column_by_name("person_id").is_some());
}

#[tokio::test]
async fn each_snapshot_carries_earlier_days_and_a_late_row_replaces_only_its_day() {
    let Some((pg, _raw)) = database().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let now = Utc::now();
    let older = now.date_naive() - Days::new(3);
    let newer = now.date_naive() - Days::new(2);
    send(&pg, noon(older)).await;
    send(&pg, noon(newer)).await;
    for day in log::pending_days(&pg, now.date_naive()).await.unwrap() {
        export_day(&pg, &storage, BASE, day, now).await.unwrap();
    }
    let both = table(&storage).await;
    assert_eq!(both.version, 2);
    assert_eq!(
        both.manifests.len(),
        2,
        "the second snapshot lists both days"
    );

    send(&pg, noon(older) + TimeDelta::hours(1)).await;
    assert_eq!(
        log::pending_days(&pg, now.date_naive()).await.unwrap(),
        vec![older]
    );
    let late = export_day(&pg, &storage, BASE, older, now).await.unwrap();
    assert!(
        matches!(late, DayOutcome::Committed { rows: 2, .. }),
        "{late:?}"
    );
    let replaced = table(&storage).await;
    assert_eq!(replaced.version, 3);
    assert_eq!(
        replaced.manifests.len(),
        2,
        "the old day's manifest was replaced"
    );
    let summary = replaced.metadata.current_snapshot().unwrap().summary();
    assert_eq!(summary.operation, Operation::Overwrite);
    let older_manifests = replaced
        .manifests
        .iter()
        .filter(|m| m.manifest_path.contains(&day_manifest_marker(older)))
        .count();
    assert_eq!(older_manifests, 1);
}

#[tokio::test]
async fn a_commit_whose_ledger_write_was_lost_is_recorded_without_a_second_snapshot() {
    let Some((pg, raw)) = database().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let now = Utc::now();
    let day = now.date_naive() - Days::new(1);
    send(&pg, noon(day)).await;
    export_day(&pg, &storage, BASE, day, now).await.unwrap();
    sqlx::query("DELETE FROM sent_email_export WHERE day = $1")
        .bind(day)
        .execute(&raw)
        .await
        .unwrap();

    assert_eq!(
        export_day(&pg, &storage, BASE, day, now).await.unwrap(),
        DayOutcome::Recorded { rows: 1 }
    );
    assert_eq!(table(&storage).await.version, 1);
    assert!(log::export_for(&pg, day).await.unwrap().is_some());
}

#[tokio::test]
async fn the_run_purges_an_exported_day_past_the_year_but_the_table_keeps_it() {
    let Some((pg, raw)) = database().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> = Arc::new(FsStorage::new(dir.path()).await.unwrap());
    let now = Utc::now();
    let (_, last_day) = log::retention_cutoff(now);
    let old_day = last_day - Days::new(2);
    send(&pg, noon(old_day)).await;
    send(&pg, Utc::now()).await;
    let source = StoreExportSource {
        pg,
        storage: Arc::clone(&storage),
        location_base: BASE.into(),
    };

    let days = source.pending(now).await.unwrap();
    assert_eq!(
        days,
        vec![old_day],
        "today's rows wait for the day to close"
    );
    for day in days {
        source.export(day, now).await.unwrap();
    }
    let purged = source.purge(now).await.unwrap();
    assert_eq!(purged.len(), 1);
    assert!(purged[0].1.starts_with("purged 1 rows"), "{purged:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sent_email")
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(left, 1, "only this year's row stays in PostgreSQL");
    let current = current(storage.as_ref(), BASE).await.unwrap().unwrap();
    assert_eq!(
        current.manifests.len(),
        1,
        "the purged day is still in Iceberg"
    );
    assert!(source.pending(now).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_retention_locked_bucket_gets_only_new_objects_and_no_version_hint() {
    let Some((pg, _raw)) = database().await else {
        return;
    };
    let storage = crate::test_support::CollisionStorage::locked();
    let now = Utc::now();
    let day = now.date_naive() - Days::new(2);
    send(&pg, noon(day)).await;
    // `CollisionStorage::locked` panics on a plain `put` or `delete`, and its
    // `put_immutable` refuses an existing key.
    export_day(&pg, storage.as_ref(), BASE, day, now)
        .await
        .unwrap();
    send(&pg, noon(day) + TimeDelta::hours(1)).await;
    let late = export_day(&pg, storage.as_ref(), BASE, day, now)
        .await
        .unwrap();
    assert!(
        matches!(late, DayOutcome::Committed { rows: 2, .. }),
        "{late:?}"
    );

    assert!(!storage.contains(&format!("{TABLE_PREFIX}/metadata/version-hint.text")));
    let current = current(storage.as_ref(), BASE).await.unwrap().unwrap();
    assert_eq!(current.version, 2, "the reader found v2 without a hint");
    assert_eq!(current.manifests.len(), 1, "the late row replaced its day");
    assert_eq!(
        export_day(&pg, storage.as_ref(), BASE, day, now)
            .await
            .unwrap(),
        DayOutcome::Unchanged { rows: 2 }
    );
}

#[test]
fn the_schedule_has_one_slot_a_day_and_only_true_enables_it() {
    let slot = daily::slot(
        Utc.with_ymd_and_hms(2026, 11, 4, 0, 0, 0).unwrap(),
        slot_time(),
    );
    assert_eq!(slot, Utc.with_ymd_and_hms(2026, 11, 4, 2, 41, 0).unwrap());
    assert_eq!(workflow_id(slot), "SentEmailExport-2026-11-04");
    assert_eq!(slot_of("SentEmailExport-2026-11-04"), Some(slot));
    assert_eq!(slot_of("Archives-2026-11-04"), None);
    assert!(!enabled(|_| None).unwrap());
    assert!(enabled(|_| Some(" true ".into())).unwrap());
    assert!(enabled(|_| Some("1".into())).is_err());
}

#[test]
fn the_snapshot_id_is_positive_and_names_the_content() {
    let digest = log::content_sha256([uuid::Uuid::now_v7()]);
    let id = snapshot_id_for(&digest).unwrap();
    assert!(id > 0);
    assert_eq!(id, snapshot_id_for(&digest).unwrap());
    assert_eq!(
        days_since_epoch(NaiveDate::from_ymd_opt(1970, 1, 2).unwrap()),
        1
    );
}

#[test]
fn every_exported_column_carries_its_field_id() {
    let schema = arrow_schema();
    for (i, field) in schema.fields().iter().enumerate() {
        assert_eq!(
            field.metadata().get(PARQUET_FIELD_ID_KEY),
            Some(&(i + 1).to_string()),
            "{}",
            field.name()
        );
    }
    let iceberg = crate::arrow_schema_to_iceberg(&schema).unwrap();
    assert!(iceberg.field_by_name("sent_at").is_some());
}

#[test]
fn identity_helpers_refuse_short_digests_bad_slots_and_foreign_keys() {
    assert!(!enabled(|_| Some("false".into())).unwrap());
    assert!(!enabled(|_| Some("  ".into())).unwrap());
    assert!(enabled(|_| Some("FALSE".into())).is_err());
    assert!(snapshot_id_for("abc").is_err());
    assert!(snapshot_id_for("zzzzzzzzzzzzzzz").is_err());
    assert_eq!(
        days_since_epoch(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()),
        0
    );
    let day = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    assert_eq!(
        manifest_name(day, "abc", "attempt"),
        "day-2026-01-02-abc-attempt-m0.avro"
    );
    assert!(content_manifest_marker(day, "abc").contains("day-2026-01-02-abc"));
    assert!(day_manifest_marker(day).contains("day-2026-01-02"));
    assert_eq!(slot_of("SentEmailExport-2026-02-31"), None);
    assert_eq!(slot_of("SentEmailExport-"), None);
    assert_eq!(
        key_of(BASE, &format!("{BASE}/email/sent_email/object")).unwrap(),
        "email/sent_email/object"
    );
    assert!(key_of(BASE, "https://example.invalid/object").is_err());
    assert_eq!(content_type("part.avro"), "application/avro");
    assert_eq!(content_type("v1.metadata.json"), "application/json");
    assert_eq!(
        content_type("part.parquet"),
        "application/vnd.apache.parquet"
    );
    assert_eq!(content_type("metadata/version-hint.text"), "text/plain");
    assert_eq!(
        DayOutcome::Unchanged { rows: 2 }.line(),
        "unchanged (2 rows)"
    );
    assert_eq!(
        DayOutcome::Committed {
            rows: 3,
            snapshot_id: 9
        }
        .line(),
        "exported 3 rows in snapshot 9"
    );
    assert_eq!(
        DayOutcome::Recorded { rows: 4 }.line(),
        "recorded 4 rows already in the table"
    );
}

#[test]
fn a_batch_keeps_optional_ids_null_and_an_empty_day_has_no_rows() {
    let instant = Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap();
    let row = SentEmail {
        id: uuid::Uuid::nil(),
        recipient: "recipient@example.com".into(),
        subject: "Subject".into(),
        sender: "sender@example.com".into(),
        project_id: Some(uuid::Uuid::from_u128(7)),
        person_id: None,
        template_slug: None,
        body: "Body".into(),
        outcome: "sent".into(),
        sg_message_id: None,
        sent_at: instant,
        inserted_at: instant,
        updated_at: instant,
    };
    let rows = batch(&[row]).unwrap();
    assert_eq!(rows.num_rows(), 1);
    assert_eq!(rows.num_columns(), 12);
    let projects = rows
        .column_by_name("project_id")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(projects.value(0), uuid::Uuid::from_u128(7).to_string());
    let people = rows
        .column_by_name("person_id")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert!(people.is_null(0));
    assert_eq!(batch(&[]).unwrap().num_rows(), 0);
}

#[tokio::test]
async fn an_empty_day_commits_and_a_blocked_path_or_bad_manifest_does_not() {
    let Some((pg, raw)) = database().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let now = Utc::now();
    let empty = now.date_naive() - Days::new(4);
    let committed = export_day(&pg, &storage, BASE, empty, now).await.unwrap();
    assert!(
        matches!(committed, DayOutcome::Committed { rows: 0, .. }),
        "{committed:?}"
    );

    let day = now.date_naive() - Days::new(1);
    send(&pg, noon(day)).await;
    let day_dir = tempfile::tempdir().unwrap();
    let day_storage = FsStorage::new(day_dir.path()).await.unwrap();
    export_day(&pg, &day_storage, BASE, day, now).await.unwrap();
    let metadata = day_dir
        .path()
        .join(format!("{TABLE_PREFIX}/metadata/v1.metadata.json.bin"));
    let saved = std::fs::read(&metadata).unwrap();
    std::fs::write(&metadata, b"not-json").unwrap();
    sqlx::query("DELETE FROM sent_email_export WHERE day = $1")
        .bind(day)
        .execute(&raw)
        .await
        .unwrap();
    assert!(export_day(&pg, &day_storage, BASE, day, now).await.is_err());
    std::fs::write(&metadata, saved).unwrap();

    let blocked = tempfile::tempdir().unwrap();
    std::fs::write(blocked.path().join("email"), b"not a directory").unwrap();
    let blocked_storage = FsStorage::new(blocked.path()).await.unwrap();
    let err = export_day(&pg, &blocked_storage, BASE, day, now)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("persist") || err.to_string().contains("email"),
        "{err}"
    );
}

#[tokio::test]
async fn a_changed_schema_and_a_mismatched_purge_are_refused() {
    let Some((pg, _raw)) = database().await else {
        return;
    };
    let arrow = ArrowSchema::new(vec![Field::new("id", DataType::Utf8, false)]);
    let schema = crate::arrow_schema_to_iceberg(&arrow).unwrap();
    let spec = PartitionSpec::builder(schema.clone())
        .with_spec_id(0)
        .build()
        .unwrap();
    let metadata = TableMetadataBuilder::new(
        schema,
        spec.into_unbound(),
        SortOrder::unsorted_order(),
        format!("{BASE}/{TABLE_PREFIX}"),
        FormatVersion::V2,
        HashMap::new(),
    )
    .unwrap()
    .build()
    .unwrap()
    .metadata;
    let current = Current {
        metadata,
        version: 1,
        manifests: Vec::new(),
    };
    let day = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let err = author_day(
        &DayCommit {
            table_location: &format!("{BASE}/{TABLE_PREFIX}"),
            day,
            digest: &"ab".repeat(32),
            attempt: "attempt",
            data_file: &format!("{BASE}/{TABLE_PREFIX}/data/part.parquet"),
            rows: 0,
            file_size: 0,
            timestamp_ms: 0,
        },
        Some(&current),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("schema changed"), "{err}");

    let dir = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> = Arc::new(FsStorage::new(dir.path()).await.unwrap());
    let now = Utc::now();
    let (_, last_day) = log::retention_cutoff(now);
    let old_day = last_day - Days::new(2);
    send(&pg, noon(old_day)).await;
    let source = StoreExportSource {
        pg: pg.clone(),
        storage: Arc::clone(&storage),
        location_base: BASE.into(),
    };
    source.export(old_day, now).await.unwrap();
    send(&pg, noon(old_day) + TimeDelta::hours(1)).await;
    let purged = source.purge(now).await.unwrap();
    assert_eq!(purged.len(), 1);
    assert_eq!(purged[0].1, "skipped: rows not yet exported");
}

struct Scripted {
    pending: std::sync::Mutex<Result<Vec<NaiveDate>, String>>,
    export_line: std::sync::Mutex<Result<String, String>>,
    purge: std::sync::Mutex<Result<Vec<(NaiveDate, String)>, String>>,
}

#[async_trait::async_trait]
impl ExportSource for Scripted {
    async fn pending(&self, _now: DateTime<Utc>) -> Result<Vec<NaiveDate>, String> {
        self.pending.lock().unwrap().clone()
    }
    async fn export(&self, _day: NaiveDate, _now: DateTime<Utc>) -> Result<String, String> {
        self.export_line.lock().unwrap().clone()
    }
    async fn purge(&self, _now: DateTime<Utc>) -> Result<Vec<(NaiveDate, String)>, String> {
        self.purge.lock().unwrap().clone()
    }
}

fn slot_on(year: i32, month: u32, day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, 2, 41, 0).unwrap()
}

/// Past its slot the day still runs, whatever hour this test itself runs at.
async fn assert_a_late_start_catches_up(
    workflow: SentEmailExportWorkflow,
    options: PgConnectOptions,
) {
    let slot = slot_on(2030, 1, 6);
    let late = slot + chrono::TimeDelta::hours(1);
    let stop = dbos::CancellationToken::new();
    let running = tokio::spawn(schedule_from(workflow, move || late, stop.clone()));
    let journal = PgPool::connect_with(options).await.unwrap();
    let started = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM dbos.workflow_status WHERE workflow_uuid = $1)",
        )
        .bind(workflow_id(slot))
        .fetch_one(&journal)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), started)
        .await
        .unwrap();
    stop.cancel();
    running.await.unwrap();
    journal.close().await;
}

#[tokio::test]
async fn the_workflow_records_each_step_and_a_stopped_schedule_returns() {
    let port = store::test_support::postgres_test_port();
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("synthetic")
        .ssl_mode(PgSslMode::Disable);
    let admin = PgPool::connect_with(options.clone().database(
        &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
    ))
    .await
    .unwrap();
    let name = format!("sent_email_workflow_{}", uuid::Uuid::now_v7().simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .unwrap();
    let url = format!("postgresql://postgres:synthetic@127.0.0.1:{port}/{name}");
    let mut config = dbos::Config::new("sent-email-export-test", &url);
    config.schema = "dbos".into();
    config.app_version = Some("synthetic-v1".into());
    let runtime = dbos::DBOS::new(config);
    let source = Arc::new(Scripted {
        pending: std::sync::Mutex::new(Ok(vec![])),
        export_line: std::sync::Mutex::new(Ok("exported 1 rows in snapshot 1".into())),
        purge: std::sync::Mutex::new(Ok(vec![])),
    });
    let workflow = register(&runtime, source.clone()).unwrap();
    let log = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Arc::new(log.reopen().unwrap()));
    let _logging = tracing::subscriber::set_default(subscriber.finish());
    runtime.launch().await.unwrap();

    *source.pending.lock().unwrap() = Err("pending unreadable".into());
    let pending = fire(&workflow, slot_on(2030, 1, 2))
        .await
        .unwrap()
        .result()
        .await
        .unwrap_err();
    assert!(matches!(
        pending,
        dbos::Error::Application(ExportError::Pending)
    ));

    let day = NaiveDate::from_ymd_opt(2030, 1, 3).unwrap();
    *source.pending.lock().unwrap() = Ok(vec![day]);
    *source.export_line.lock().unwrap() = Err("export failed".into());
    let export = fire(&workflow, slot_on(2030, 1, 3))
        .await
        .unwrap()
        .result()
        .await
        .unwrap_err();
    assert!(matches!(
        export,
        dbos::Error::Application(ExportError::Export)
    ));

    *source.export_line.lock().unwrap() = Ok("exported 1 rows in snapshot 1".into());
    *source.purge.lock().unwrap() = Err("purge failed".into());
    let purge = fire(&workflow, slot_on(2030, 1, 4))
        .await
        .unwrap()
        .result()
        .await
        .unwrap_err();
    assert!(matches!(
        purge,
        dbos::Error::Application(ExportError::Purge)
    ));

    *source.pending.lock().unwrap() = Ok(vec![day]);
    *source.purge.lock().unwrap() = Ok(vec![(
        day,
        "purged 1 rows, kept 0 as service evidence".into(),
    )]);
    let report = fire(&workflow, slot_on(2030, 1, 5))
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(
        report.exported,
        vec![(day, "exported 1 rows in snapshot 1".into())]
    );
    assert_eq!(report.purged.len(), 1);

    let stop = dbos::CancellationToken::new();
    let cancel = stop.clone();
    let running = tokio::spawn(schedule(workflow.clone(), stop));
    cancel.cancel();
    running.await.unwrap();

    assert_a_late_start_catches_up(workflow, options.database(&name)).await;
    runtime.shutdown().await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
}

#[tokio::test]
async fn from_env_requires_an_archive_bucket() {
    let bucket = std::env::var("NAVIGATOR_ARCHIVES_BUCKET").ok();
    std::env::set_var("NAVIGATOR_ARCHIVES_BUCKET", " ");
    let err = StoreExportSource::from_env()
        .await
        .err()
        .expect("expected error");
    match bucket {
        Some(value) => std::env::set_var("NAVIGATOR_ARCHIVES_BUCKET", value),
        None => std::env::remove_var("NAVIGATOR_ARCHIVES_BUCKET"),
    }
    assert!(
        err.to_string().contains("NAVIGATOR_ARCHIVES_BUCKET"),
        "{err}"
    );
}

#[tokio::test]
async fn a_snapshotless_table_lists_no_manifests_and_pending_days_are_readable() {
    use cloud::StorageService;
    let dir = tempfile::tempdir().unwrap();
    let storage = FsStorage::new(dir.path()).await.unwrap();
    let metadata = new_table(&format!("{BASE}/{TABLE_PREFIX}")).unwrap();
    storage
        .put(
            &format!("{TABLE_PREFIX}/metadata/v1.metadata.json"),
            &serde_json::to_vec(&metadata).unwrap(),
            "application/json",
        )
        .await
        .unwrap();
    storage
        .put(
            &format!("{TABLE_PREFIX}/metadata/version-hint.text"),
            b"1",
            "text/plain",
        )
        .await
        .unwrap();
    let found = current(&storage, BASE).await.unwrap().unwrap();
    assert!(found.manifests.is_empty());
    assert_eq!(found.version, 1);
    assert!(key_of(BASE, BASE).is_err());

    let Some((pg, _)) = database().await else {
        return;
    };
    let source = StoreExportSource {
        pg,
        storage: Arc::new(storage),
        location_base: BASE.into(),
    };
    assert!(source.pending(Utc::now()).await.unwrap().is_empty());

    // An unreachable database stops each step rather than reporting no work.
    source.pg.pool().close().await;
    let now = Utc::now();
    assert!(source.pending(now).await.is_err());
    assert!(source.export(now.date_naive(), now).await.is_err());
    assert!(source.purge(now).await.is_err());
    let hint = format!("{TABLE_PREFIX}/metadata/version-hint.text");
    assert_eq!(source.storage.get(&hint).await.unwrap().bytes, b"1");
}

/// A refused write names the object, on a locked bucket and an open one.
#[tokio::test]
async fn a_refused_write_names_the_object_it_could_not_persist() {
    let locked = crate::test_support::CollisionStorage::locked();
    let rel = "metadata/probe.json";
    persist(locked.as_ref(), true, rel, b"one").await.unwrap();
    let refused = persist(locked.as_ref(), true, rel, b"two").await;
    assert!(refused.unwrap_err().to_string().contains(rel));

    let dir = tempfile::tempdir().unwrap();
    let open = cloud::FsStorage::new(dir.path()).await.unwrap();
    let blocked = dir.path().join(format!("{TABLE_PREFIX}/{rel}.bin/child"));
    std::fs::create_dir_all(blocked).unwrap();
    let refused = persist(&open, false, rel, b"one").await;
    assert!(refused.unwrap_err().to_string().contains(rel));
}

#[tokio::test]
async fn from_env_opens_the_configured_archive_bucket_and_database() {
    store::test_support::with_postgres(async {
        let root = tempfile::tempdir().unwrap();
        let settings = [
            ("NAVIGATOR_ARCHIVES_BUCKET", "example-archives"),
            ("NAVIGATOR_STORAGE_BACKEND", "fs"),
            ("NAVIGATOR_STORAGE_FS_ROOT", root.path().to_str().unwrap()),
        ];
        for (name, value) in settings {
            std::env::set_var(name, value);
        }
        let source = StoreExportSource::from_env().await;
        for (name, _) in settings {
            std::env::remove_var(name);
        }
        let source = source.unwrap();
        assert_eq!(source.location_base, "gs://example-archives");
        assert!(source.pending(Utc::now()).await.unwrap().is_empty());
        assert!(source.storage.list("").await.unwrap().is_empty());
    })
    .await;
}
