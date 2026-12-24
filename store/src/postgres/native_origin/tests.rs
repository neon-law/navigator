use super::*;
use sha2::Digest as _;
use sqlx::postgres::PgSslMode;
use sqlx::SqlSafeStr;

pub(super) fn options() -> PgConnectOptions {
    PgConnectOptions::new()
        .host("127.0.0.1")
        .port(crate::test_support::postgres_test_port())
        .username("postgres")
        .password("synthetic")
        .database(
            &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
        )
        .ssl_mode(PgSslMode::Disable)
        .options([("session_preload_libraries", "age")])
}

pub(super) fn tier() -> TierBinding {
    TierBinding {
        tier_id: Uuid::new_v4(),
        namespace_uid: Uuid::new_v4(),
        cluster_name: "synthetic-native-tier".into(),
    }
}

pub(super) async fn cleanup(options: PgConnectOptions, pg: PostgresDb, operation: Uuid) {
    pg.pool().close().await;
    let admin = PostgresDb::connect(options).await.unwrap();
    // Only the exact UUID name this case created, never the shared test database.
    let name = database_name(operation).unwrap();
    sqlx::query(AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
        .execute(admin.pool())
        .await
        .unwrap();
    admin.pool().close().await;
}

#[test]
fn invalid_tier_and_nil_operation_fail_before_connecting() {
    let mut binding = tier();
    binding.namespace_uid = Uuid::nil();
    assert!(binding.validate().is_err());
    binding = tier();
    binding.cluster_name = "wrong'; DROP DATABASE x;--".into();
    assert!(binding.validate().is_err());
    assert!(database_name(Uuid::nil()).is_err());
}

#[tokio::test]
async fn actual_new_database_acquires_native_authority_without_any_capture_receipts() {
    let options = options();
    let operation = Uuid::new_v4();
    let binding = tier();
    let created = create(options.clone(), operation, binding.clone())
        .await
        .unwrap();
    assert!(matches!(
        admits(&created.postgres).await,
        Err(OriginError::Recovery)
    ));
    let native = created.initialize().await.unwrap();
    assert!(admits(native.postgres()).await.unwrap());
    native
        .postgres()
        .require_application_history()
        .await
        .unwrap();
    let history: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_backfill_run")
        .fetch_one(native.postgres().pool())
        .await
        .unwrap();
    assert_eq!(
        history, 0,
        "native origin never fabricates captured-source history"
    );
    assert_eq!(native.tier(), &binding);
    assert_eq!(native.operation(), operation);
    assert_eq!(native.database(), database_name(operation).unwrap());
    let mutation = sqlx::query("UPDATE database_origin SET cluster_name='changed'")
        .execute(native.postgres().pool())
        .await;
    assert!(mutation.is_err(), "initial authority is immutable");
    let resumed = resume(options.clone(), operation, binding).await.unwrap();
    assert!(admits(resumed.postgres()).await.unwrap());
    resumed.postgres.pool().close().await;
    cleanup(options, native.postgres, operation).await;
}

#[tokio::test]
async fn concurrent_creators_never_adopt_an_existing_empty_resource() {
    let options = options();
    let operation = Uuid::new_v4();
    let binding = tier();
    let (left, right) = tokio::join!(
        create(options.clone(), operation, binding.clone()),
        create(options.clone(), operation, binding.clone())
    );
    assert_ne!(
        left.is_ok(),
        right.is_ok(),
        "only successful CREATE mints a capability"
    );
    let ((Ok(created), Err(OriginError::Creation)) | (Err(OriginError::Creation), Ok(created))) =
        (left, right)
    else {
        panic!("one unique creation and one refused duplicate required");
    };
    assert!(matches!(
        resume(options.clone(), operation, binding.clone()).await,
        Err(OriginError::Recovery)
    ));
    assert!(matches!(
        create(options.clone(), operation, binding).await,
        Err(OriginError::Creation)
    ));
    assert!(matches!(
        admits(&created.postgres).await,
        Err(OriginError::Recovery)
    ));
    cleanup(options, created.postgres, operation).await;
}

#[tokio::test]
async fn resume_rejects_foreign_tier_schema_drift_and_mixed_capture_history() {
    let options = options();
    let operation = Uuid::new_v4();
    let binding = tier();
    let native = create(options.clone(), operation, binding.clone())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let mut foreign = binding.clone();
    foreign.namespace_uid = Uuid::new_v4();
    assert!(matches!(
        resume(options.clone(), operation, foreign).await,
        Err(OriginError::Identity)
    ));
    sqlx::query("INSERT INTO mirror_backfill_run(id,batch_size,status,scope) VALUES($1,1,'running','global')")
        .bind(Uuid::new_v4()).execute(native.postgres().pool()).await.unwrap();
    assert!(matches!(
        admits(native.postgres()).await,
        Err(OriginError::Authority)
    ));
    assert!(native
        .postgres()
        .require_application_history()
        .await
        .is_err());
    sqlx::query("DELETE FROM mirror_backfill_run")
        .execute(native.postgres().pool())
        .await
        .unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET success=false WHERE version=(SELECT max(version) FROM _sqlx_migrations)")
        .execute(native.postgres().pool()).await.unwrap();
    assert!(matches!(
        admits(native.postgres()).await,
        Err(OriginError::Authority)
    ));
    cleanup(options, native.postgres, operation).await;
}

#[tokio::test]
async fn restoring_only_origin_rows_cannot_attest_another_database() {
    let options = options();
    let source_operation = Uuid::new_v4();
    let source = create(options.clone(), source_operation, tier())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let origin: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(o) FROM database_origin o")
        .fetch_one(source.postgres().pool())
        .await
        .unwrap();
    let target_operation = Uuid::new_v4();
    let target = create(options.clone(), target_operation, tier())
        .await
        .unwrap();
    target.postgres.migrate_embedded(None).await.unwrap();
    sqlx::query(
        "INSERT INTO database_origin SELECT (jsonb_populate_record(NULL::database_origin,$1)).*",
    )
    .bind(origin)
    .execute(target.postgres.pool())
    .await
    .unwrap();
    assert!(matches!(
        admits(&target.postgres).await,
        Err(OriginError::Authority)
    ));
    assert!(target.postgres.require_application_history().await.is_err());
    cleanup(options.clone(), target.postgres, target_operation).await;
    cleanup(options, source.postgres, source_operation).await;
}

async fn assert_runtime_metadata_read_only(runtime: &PostgresDb) {
    for statement in [
        "INSERT INTO database_origin SELECT * FROM database_origin WHERE false",
        "UPDATE database_origin SET format_version=format_version WHERE false",
        "DELETE FROM database_origin WHERE false",
        "TRUNCATE database_origin",
        "INSERT INTO database_origin_upgrade SELECT * FROM database_origin_upgrade WHERE false",
        "UPDATE database_origin_upgrade SET completed_at=now() WHERE false",
        "DELETE FROM database_origin_upgrade WHERE false",
        "TRUNCATE database_origin_upgrade",
        "INSERT INTO durable_object_handover SELECT * FROM durable_object_handover WHERE false",
        "UPDATE durable_object_handover SET capture_version=capture_version WHERE false",
        "DELETE FROM durable_object_handover WHERE false",
        "TRUNCATE durable_object_handover",
        "INSERT INTO durable_object_ownership SELECT * FROM durable_object_ownership WHERE false",
        "UPDATE durable_object_ownership SET ownership_epoch=ownership_epoch WHERE false",
        "DELETE FROM durable_object_ownership WHERE false",
        "TRUNCATE durable_object_ownership",
        "SELECT public.protect_database_origin_runtime(current_user::regrole)",
    ] {
        let error = sqlx::query(statement)
            .execute(runtime.pool())
            .await
            .unwrap_err();
        assert_eq!(
            error
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::code)
                .as_deref(),
            Some("42501"),
            "runtime privileges must refuse before a trigger or row constraint"
        );
    }
}

async fn assert_runtime_project_delivery(pg: &PostgresDb, runtime: &PostgresDb) {
    let kind = Uuid::new_v4();
    let jurisdiction = Uuid::new_v4();
    let entity = Uuid::new_v4();
    sqlx::query("INSERT INTO entity_type(id,name) VALUES($1,$2)")
        .bind(kind)
        .bind(kind.to_string())
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO jurisdiction(id,name) VALUES($1,$2)")
        .bind(jurisdiction)
        .bind(jurisdiction.to_string())
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES($1,'Synthetic native client',$2,$3)")
        .bind(entity).bind(kind).bind(jurisdiction).execute(pg.pool()).await.unwrap();
    let brand = format!("synthetic-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO brand(brand_key,name) VALUES($1,$2)")
        .bind(&brand)
        .bind(&brand)
        .execute(pg.pool())
        .await
        .unwrap();
    let source = crate::application_store::ApplicationStore::uninitialized();
    let input = crate::projects::NewProject {
        code: format!("synthetic-{}", Uuid::new_v4().simple()),
        name: "Synthetic native matter".into(),
        status: "open".into(),
        entity_id: entity,
        brand,
        ..Default::default()
    };
    let project =
        PostgresDb::with_test_db(runtime.clone(), crate::projects::create(&source, &input))
            .await
            .unwrap();
    assert!(matches!(
        crate::project_slack_deliveries::admission(
            runtime,
            project.id,
            "client_view",
            "client-view"
        )
        .await
        .unwrap(),
        crate::project_slack_deliveries::Admission::Allowed
    ));
    crate::project_slack_deliveries::record_posted(
        runtime,
        project.id,
        "client_view",
        "client-view",
    )
    .await
    .unwrap();
    assert!(matches!(
        crate::project_slack_deliveries::admission(
            runtime,
            project.id,
            "client_view",
            "client-view"
        )
        .await
        .unwrap(),
        crate::project_slack_deliveries::Admission::Posted
    ));
}

#[tokio::test]
async fn actual_runtime_login_admits_without_ledger_read_or_origin_write_rights() {
    let options = options();
    let operation = Uuid::new_v4();
    let native = create(options.clone(), operation, tier())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let role = format!("native_origin_app_{}", Uuid::new_v4().simple());
    let pg = native.postgres();
    sqlx::query(AssertSqlSafe(format!("CREATE ROLE \"{role}\" LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD 'synthetic'")))
        .execute(pg.pool()).await.unwrap();
    for statement in [
        format!(
            "GRANT CONNECT ON DATABASE \"{}\" TO \"{role}\"",
            native.database()
        ),
        format!("GRANT USAGE ON SCHEMA public TO \"{role}\""),
        format!("GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA public TO \"{role}\""),
        format!("REVOKE ALL ON TABLE _sqlx_migrations FROM \"{role}\""),
    ] {
        sqlx::query(AssertSqlSafe(statement))
            .execute(pg.pool())
            .await
            .unwrap();
    }
    // This is the SAME policy routine called by the actual role initializer
    // after generic grants, not a parallel test-only privilege implementation.
    sqlx::query("SELECT public.protect_database_origin_runtime($1::text::regrole)")
        .bind(&role)
        .execute(pg.pool())
        .await
        .unwrap();
    let runtime_options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(
            std::env::var("NAVIGATOR_TEST_POSTGRES_PORT")
                .unwrap()
                .parse()
                .unwrap(),
        )
        .username(&role)
        .password("synthetic")
        .database(&native.database())
        .ssl_mode(PgSslMode::Disable);
    let runtime = PostgresDb::connect(runtime_options).await.unwrap();
    let superuser: bool =
        sqlx::query_scalar("SELECT rolsuper FROM pg_roles WHERE rolname=current_user")
            .fetch_one(runtime.pool())
            .await
            .unwrap();
    assert!(!superuser);
    runtime.require_application_history().await.unwrap();
    assert!(sqlx::query("SELECT * FROM _sqlx_migrations")
        .fetch_all(runtime.pool())
        .await
        .is_err());
    assert_runtime_metadata_read_only(&runtime).await;
    // The normal Project path still initializes its own per-Project evidence,
    // and a native receipt still records a post without changing global ownership.
    assert_runtime_project_delivery(pg, &runtime).await;
    sqlx::query("UPDATE _sqlx_migrations SET success=false WHERE version=(SELECT max(version) FROM _sqlx_migrations)")
        .execute(pg.pool()).await.unwrap();
    assert!(runtime.require_application_history().await.is_err());
    sqlx::query("DELETE FROM _sqlx_migrations")
        .execute(pg.pool())
        .await
        .unwrap();
    let empty: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT public.database_origin_schema_contract()")
            .fetch_one(runtime.pool())
            .await
            .unwrap();
    assert!(empty.is_none());
    assert!(runtime.require_application_history().await.is_err());
    runtime.pool().close().await;
    sqlx::query(AssertSqlSafe(format!("DROP OWNED BY \"{role}\"")))
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query(AssertSqlSafe(format!("DROP ROLE \"{role}\"")))
        .execute(pg.pool())
        .await
        .unwrap();
    cleanup(options, native.postgres, operation).await;
}

#[tokio::test]
async fn raw_canonical_schema_accepts_origin_attestation_without_a_sqlx_ledger() {
    let options = options();
    let operation = Uuid::new_v4();
    let created = create(options.clone(), operation, tier()).await.unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS age; LOAD 'age';")
        .execute(created.postgres.pool())
        .await
        .unwrap();
    sqlx::raw_sql(crate::postgres_schema::canonical_schema())
        .execute(created.postgres.pool())
        .await
        .unwrap();
    let origin_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.database_origin') IS NOT NULL")
            .fetch_one(created.postgres.pool())
            .await
            .unwrap();
    assert!(
        origin_exists,
        "canonical schema must include Database Origin"
    );
    let ledger: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(created.postgres.pool())
            .await
            .unwrap();
    assert!(
        !ledger,
        "raw canonical fixtures do not manufacture SQLx bookkeeping"
    );
    assert!(!admits(&created.postgres).await.unwrap());
    let unattested = sqlx::query("SELECT public.database_origin_schema_contract()")
        .execute(created.postgres.pool())
        .await
        .unwrap_err();
    assert_eq!(
        unattested
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("42P01")
    );
    cleanup(options, created.postgres, operation).await;
}

fn future_schema(gated: bool) -> sqlx::migrate::Migrator {
    schema_after(if gated {
        "SELECT pg_advisory_xact_lock(617250019); CREATE TABLE native_origin_upgrade_probe(id UUID PRIMARY KEY);"
    } else {
        "CREATE TABLE native_origin_upgrade_probe(id UUID PRIMARY KEY);"
    })
}

/// This release's migrations followed by one more that runs `sql`.
fn schema_after(sql: &str) -> sqlx::migrate::Migrator {
    let mut migrations = embedded_migrator().iter().cloned().collect::<Vec<_>>();
    migrations.push(sqlx::migrate::Migration::new(
        migrations
            .iter()
            .map(|entry| entry.version)
            .max()
            .and_then(|version| version.checked_add(1))
            .expect("bounded future fixture version"),
        "synthetic native upgrade".into(),
        sqlx::migrate::MigrationType::Simple,
        AssertSqlSafe(sql.to_owned()).into_sql_str(),
        false,
    ));
    sqlx::migrate::Migrator::with_migrations(migrations)
}

#[test]
fn compiled_schema_contract_is_isolated_from_owned_values_and_future_runners() {
    let expected = schema_contract_for(&embedded_migrator());
    assert_eq!(schema_contract(), expected);
    let mut owned = schema_contract();
    owned
        .as_array_mut()
        .expect("migration contract array")
        .clear();
    assert_ne!(owned, expected);
    assert_eq!(schema_contract(), expected);
    let future = schema_contract_for(&future_schema(false));
    assert_ne!(future, expected);
    assert_eq!(schema_contract(), expected);
}

async fn wait_for(pg: &PostgresDb, sql: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let ready: bool = sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_one(pg.pool())
                .await
                .unwrap();
            if ready {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

// A completed upgrade attempt closes its dedicated advisory-lock lease on drop.
// Wait for that backend cleanup before the next intentionally sequential attempt.
async fn wait_upgrade_lease_released(pg: &PostgresDb) {
    wait_for(pg, "SELECT NOT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND database=(SELECT oid FROM pg_database WHERE datname=current_database()) AND classid=1869769063 AND objid=1768846704)").await;
}

async fn assert_completed_upgrade_receipt_and_schema(pg: &PostgresDb) {
    let receipts: (i64, i64) =
        sqlx::query_as("SELECT count(*),count(completed_at) FROM database_origin_upgrade")
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(receipts, (1, 1));
    let probe: bool =
        sqlx::query_scalar("SELECT to_regclass('public.native_origin_upgrade_probe') IS NOT NULL")
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert!(probe);
}

#[tokio::test]
async fn migration_commit_before_upgrade_completion_recovers_only_the_same_bound_operation() {
    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let operation = Uuid::new_v4();
    let native = create(options.clone(), creation, binding.clone())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let pg = native.postgres();
    let mut migration_gate = pg.pool().acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(617250019)")
        .execute(&mut *migration_gate)
        .await
        .unwrap();
    let owned_pg = pg.clone();
    let owned_tier = binding.clone();
    let task = tokio::spawn(async move {
        upgrade::upgrade_with(
            &owned_pg,
            creation,
            &owned_tier,
            operation,
            &future_schema(true),
        )
        .await
    });
    wait_for(
        pg,
        "SELECT EXISTS(SELECT 1 FROM database_origin_upgrade WHERE completed_at IS NULL)",
    )
    .await;
    assert!(matches!(admits(pg).await, Err(OriginError::Upgrade)));
    let mut completion_gate = pg.pool().begin().await.unwrap();
    sqlx::query("SELECT upgrade_operation FROM database_origin_upgrade WHERE upgrade_operation=$1 FOR UPDATE")
        .bind(operation).fetch_one(&mut *completion_gate).await.unwrap();
    sqlx::query("SELECT pg_advisory_unlock(617250019)")
        .execute(&mut *migration_gate)
        .await
        .unwrap();
    wait_for(
        pg,
        &format!(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version={} AND success)",
            future_schema(true)
                .iter()
                .map(|entry| entry.version)
                .max()
                .unwrap()
        ),
    )
    .await;
    let completed: bool = sqlx::query_scalar(
        "SELECT completed_at IS NOT NULL FROM database_origin_upgrade WHERE upgrade_operation=$1",
    )
    .bind(operation)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert!(
        !completed,
        "real migration committed before the blocked completion record"
    );
    assert!(matches!(
        admits_for(pg, &schema_contract_for(&future_schema(true))).await,
        Err(OriginError::Upgrade)
    ));
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    completion_gate.rollback().await.unwrap();
    drop(migration_gate);
    // Cancellation closes the dedicated lease instead of returning a locked
    // session to the pool. Observe that resource cleanup before resuming.
    wait_upgrade_lease_released(pg).await;
    assert!(matches!(
        upgrade::upgrade_with(pg, creation, &binding, Uuid::new_v4(), &future_schema(true)).await,
        Err(OriginError::Upgrade)
    ));
    wait_upgrade_lease_released(pg).await;
    assert!(
        matches!(
            upgrade::upgrade_with(pg, creation, &binding, operation, &future_schema(false)).await,
            Err(OriginError::Upgrade)
        ),
        "same version with a different checksum cannot resume the intent"
    );
    wait_upgrade_lease_released(pg).await;
    upgrade::upgrade_with(pg, creation, &binding, operation, &future_schema(true))
        .await
        .unwrap();
    assert!(admits_for(pg, &schema_contract_for(&future_schema(true)))
        .await
        .unwrap());
    wait_upgrade_lease_released(pg).await;
    upgrade::upgrade_with(pg, creation, &binding, operation, &future_schema(true))
        .await
        .unwrap();
    assert_completed_upgrade_receipt_and_schema(pg).await;
    cleanup(options, native.postgres, creation).await;
}

#[tokio::test]
async fn unregistered_advanced_schema_is_never_adopted_as_an_upgrade() {
    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let native = create(options.clone(), creation, binding.clone())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    native
        .postgres()
        .migrate(&future_schema(false), None)
        .await
        .unwrap();
    assert!(matches!(
        upgrade::upgrade_with(
            native.postgres(),
            creation,
            &binding,
            Uuid::new_v4(),
            &future_schema(false)
        )
        .await,
        Err(OriginError::Authority)
    ));
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM database_origin_upgrade")
        .fetch_one(native.postgres().pool())
        .await
        .unwrap();
    assert_eq!(
        intents, 0,
        "DDL without a prior bound intent cannot acquire an origin revision"
    );
    let probe: bool =
        sqlx::query_scalar("SELECT to_regclass('public.native_origin_upgrade_probe') IS NOT NULL")
            .fetch_one(native.postgres().pool())
            .await
            .unwrap();
    assert!(
        probe,
        "refusal preserves the advanced schema for explicit recovery"
    );
    cleanup(options, native.postgres, creation).await;
}

#[tokio::test]
async fn fresh_origin_and_object_epoch_commit_atomically_and_refuse_foreign_ownership() {
    let options = options();
    let operation = Uuid::new_v4();
    let native = create(options.clone(), operation, tier())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    crate::durable_object_handover::verify_runtime_ownership(native.postgres())
        .await
        .unwrap();
    let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM database_origin),(SELECT count(*) FROM durable_object_ownership)").fetch_one(native.postgres().pool()).await.unwrap();
    assert_eq!(counts, (1, 1));
    sqlx::query("UPDATE durable_object_handover SET origin='captured_source',source_environment='synthetic-foreign',capture_sha256=repeat('a',64) WHERE capture_id=(SELECT capture_id FROM durable_object_ownership)")
        .execute(native.postgres().pool()).await.unwrap();
    assert!(
        crate::durable_object_handover::verify_runtime_ownership(native.postgres())
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM durable_object_ownership")
        .execute(native.postgres().pool())
        .await
        .unwrap();
    assert!(
        crate::durable_object_handover::verify_runtime_ownership(native.postgres())
            .await
            .is_err()
    );
    cleanup(options.clone(), native.postgres, operation).await;

    let failed_operation = Uuid::new_v4();
    let binding = tier();
    let created = create(options.clone(), failed_operation, binding.clone())
        .await
        .unwrap();
    created.postgres.migrate_embedded(None).await.unwrap();
    sqlx::raw_sql("CREATE FUNCTION synthetic_epoch_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'synthetic epoch failure'; END $$; CREATE TRIGGER synthetic_epoch_failure BEFORE INSERT ON durable_object_ownership FOR EACH ROW EXECUTE FUNCTION synthetic_epoch_failure();")
        .execute(created.postgres.pool()).await.unwrap();
    let observer = created.postgres.clone();
    assert!(matches!(
        created.initialize().await,
        Err(OriginError::Storage)
    ));
    let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM database_origin),(SELECT count(*) FROM durable_object_ownership)").fetch_one(observer.pool()).await.unwrap();
    assert_eq!(
        counts,
        (0, 0),
        "failed object initialization must not leave admitted application origin"
    );
    assert!(matches!(
        resume(options.clone(), failed_operation, binding).await,
        Err(OriginError::Authority)
    ));
    cleanup(options, observer, failed_operation).await;
}

#[tokio::test]
async fn missing_invalid_and_unavailable_ownership_refuse_startup() {
    let options = options();
    let inactive = crate::test_support::PostgresFixture::create_capture_target(options.clone())
        .await
        .unwrap();
    assert!(
        crate::durable_object_handover::verify_runtime_ownership(inactive.postgres())
            .await
            .is_err()
    );
    inactive.close().await.unwrap();
    let active = crate::test_support::PostgresFixture::create(options)
        .await
        .unwrap();
    crate::durable_object_handover::verify_runtime_ownership(active.postgres())
        .await
        .unwrap();
    sqlx::query("UPDATE durable_object_ownership SET ownership_epoch=$1")
        .bind(Uuid::nil())
        .execute(active.postgres().pool())
        .await
        .unwrap();
    assert!(
        crate::durable_object_handover::verify_runtime_ownership(active.postgres())
            .await
            .is_err()
    );
    // An origin naming another tier's database conflicts; only an unreadable one is a storage failure.
    sqlx::raw_sql(
        "ALTER TABLE database_origin DISABLE TRIGGER USER; \
         UPDATE database_origin SET database_name='synthetic-elsewhere'",
    )
    .execute(active.postgres().pool())
    .await
    .unwrap();
    assert!(matches!(
        crate::durable_object_handover::verify_runtime_ownership(active.postgres()).await,
        Err(crate::durable_object_handover::HandoverError::Conflict)
    ));
    active.postgres().pool().close().await;
    assert!(
        crate::durable_object_handover::verify_runtime_ownership(active.postgres())
            .await
            .is_err()
    );
    active.close().await.unwrap();
}

#[tokio::test]
async fn existing_esign_ledger_accepts_earlier_handover_migrations_without_native_origin() {
    let options = options();
    let operation = Uuid::new_v4();
    let name = database_name(operation).unwrap();
    let admin = PostgresDb::connect(options.clone()).await.unwrap();
    sqlx::query(AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(admin.pool())
        .await
        .unwrap();
    admin.pool().close().await;
    let pg = PostgresDb::connect(options.clone().database(&name))
        .await
        .unwrap();
    let held_back = [
        20_261_119_030_000_i64,
        20_261_119_040_000,
        20_261_119_050_000,
        20_261_121_000_000,
        20_261_126_230_000,
    ];
    let existing = sqlx::migrate::Migrator::with_migrations(
        embedded_migrator()
            .iter()
            .filter(|migration| !held_back.contains(&migration.version))
            .cloned()
            .collect(),
    );
    assert!(
        existing.version_exists(20_261_119_180_000),
        "run after the final migration union"
    );
    existing.run(pg.pool()).await.unwrap();
    let checksum: Vec<u8> = sqlx::query_scalar(
        "SELECT checksum FROM _sqlx_migrations WHERE version=20261119180000 AND success",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert!(matches!(admits(&pg).await, Err(OriginError::Recovery)));
    pg.migrate_embedded(None).await.unwrap();
    pg.migrate_embedded(None).await.unwrap();
    let applied = pg.applied_migrations().await.unwrap();
    for version in held_back {
        assert!(applied.contains(&version));
    }
    let preserved: Vec<u8> = sqlx::query_scalar(
        "SELECT checksum FROM _sqlx_migrations WHERE version=20261119180000 AND success",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(preserved, checksum);
    for table in [
        "durable_object_handover",
        "durable_object_ownership",
        "project_slack_handover",
        "project_slack_delivery",
        "project_slack_delivery_reconciliation",
        "database_origin",
        "database_origin_upgrade",
        "database_recovery",
    ] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert!(exists, "{table} must be created by the real migrations");
    }
    let origins: i64 = sqlx::query_scalar("SELECT count(*) FROM database_origin")
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        origins, 0,
        "schema migration never attests fresh-native creation"
    );
    assert!(!admits(&pg).await.unwrap());
    assert!(matches!(
        pg.require_application_history().await,
        Err(crate::postgres::PostgresError::History)
    ));
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_backfill_run")
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(receipts, 0, "no captured-source receipts were manufactured");
    cleanup(options, pg, operation).await;
}

/// Recovery never turns copied source identity into target creation authority.
#[tokio::test]
async fn recovery_target_is_bound_pending_and_has_no_fresh_ownership_epoch() {
    use futures::FutureExt as _;
    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let manifest = b"synthetic unverified manifest bytes".to_vec();
    let source = b"synthetic unverified source identity bytes".to_vec();
    let recovery_operation = Uuid::new_v4();
    let created = create(options.clone(), creation, binding.clone())
        .await
        .unwrap();
    let pending = created
        .initialize_recovery(
            recovery::RecoveryInput::new(recovery_operation, manifest.clone(), source.clone())
                .unwrap(),
        )
        .await
        .unwrap();
    let pg = pending.postgres().clone();
    let result = std::panic::AssertUnwindSafe(async {
        assert_eq!(pending.creation_operation(), creation);
        let origin: (Uuid, String, i64) = sqlx::query_as("SELECT creation_operation,database_name,database_oid FROM database_origin WHERE singleton")
            .fetch_one(pg.pool()).await.unwrap();
        let actual = identity(&pg).await.unwrap();
        assert_eq!(origin, (creation, actual.0, actual.1));
        let captured: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_backfill_run")
            .fetch_one(pg.pool()).await.unwrap();
        assert_eq!(captured, 0);
        let ownership: i64 = sqlx::query_scalar("SELECT count(*) FROM durable_object_ownership")
            .fetch_one(pg.pool()).await.unwrap();
        assert_eq!(ownership, 0, "restore must supply genuine checkpoint ownership, not a new epoch");
        let retained: (Uuid, Uuid, Vec<u8>, Vec<u8>, String) = sqlx::query_as("SELECT recovery_operation,creation_operation,manifest_bytes,source_identity_bytes,manifest_sha256 FROM database_recovery")
            .fetch_one(pg.pool()).await.unwrap();
        assert_eq!(retained, (recovery_operation, creation, manifest.clone(), source.clone(), hex::encode(sha2::Sha256::digest(&manifest))));
        sqlx::query("ALTER TABLE public.database_recovery RENAME TO missing_recovery_fence").execute(pg.pool()).await.unwrap();
        assert!(matches!(admits(&pg).await, Err(OriginError::Recovery)), "current real migration evidence requires the recovery fence");
        sqlx::query("ALTER TABLE public.database_origin RENAME TO missing_origin_too").execute(pg.pool()).await.unwrap();
        assert!(matches!(admits(&pg).await,Err(OriginError::Recovery)),"missing both tables cannot hide the actual current migration ledger");
        sqlx::query("ALTER TABLE public.missing_origin_too RENAME TO database_origin").execute(pg.pool()).await.unwrap();
        sqlx::query("CREATE TABLE public.database_recovery (LIKE public.missing_recovery_fence INCLUDING ALL)").execute(pg.pool()).await.unwrap();
        assert!(admits(&pg).await.is_err(),"an empty replacement fence never establishes absence of the bound recovery");
        sqlx::query("DROP TABLE public.database_recovery").execute(pg.pool()).await.unwrap();
        sqlx::query("ALTER TABLE public.missing_recovery_fence RENAME TO database_recovery").execute(pg.pool()).await.unwrap();
        let original_function:String=sqlx::query_scalar("SELECT pg_get_functiondef('public.database_recovery_pending()'::regprocedure)").fetch_one(pg.pool()).await.unwrap();
        sqlx::raw_sql("CREATE OR REPLACE FUNCTION public.database_recovery_pending() RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$ SELECT false $$").execute(pg.pool()).await.unwrap();
        assert!(matches!(admits(&pg).await,Err(OriginError::Recovery)),"replacement predicate is not trusted as absence proof");
        sqlx::raw_sql(sqlx::AssertSqlSafe(original_function)).execute(pg.pool()).await.unwrap();
        assert!(matches!(admits(&pg).await, Err(OriginError::Recovery)));
        assert!(pg.require_application_history().await.is_err());
        assert!(crate::postgres::history::require_scope(&pg, crate::postgres::history::Family::Satellites).await.is_err());
        for sql in ["DELETE FROM database_recovery", "UPDATE database_recovery SET manifest_bytes='changed'::bytea", "TRUNCATE database_recovery"] {
            assert!(sqlx::raw_sql(sql).execute(pg.pool()).await.is_err());
        }
        assert!(matches!(admits(&pg).await, Err(OriginError::Recovery)));
        assert!(resume(options.clone(), creation, binding).await.is_err());
    }).catch_unwind().await;
    drop(pending);
    cleanup(options, pg, creation).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn recovery_input_rejects_nil_empty_and_unbounded_input() {
    use recovery::RecoveryInput;
    assert!(RecoveryInput::new(Uuid::nil(), vec![1], vec![1]).is_err());
    assert!(RecoveryInput::new(Uuid::new_v4(), vec![], vec![1]).is_err());
    assert!(RecoveryInput::new(Uuid::new_v4(), vec![1], vec![]).is_err());
    assert!(RecoveryInput::new(Uuid::new_v4(), vec![1], vec![0; 1024 * 1024 + 1]).is_err());
}

#[tokio::test]
async fn genuine_pre_recovery_origin_upgrades_without_missing_fence_bypass() {
    use futures::FutureExt as _;
    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let old = embedded_migrator()
        .iter()
        .filter(|m| m.version < 20_261_121_000_000)
        .map(|m| m.version)
        .max()
        .unwrap();
    let native = create(options.clone(), creation, binding.clone())
        .await
        .unwrap()
        .initialize_through(Some(old), None)
        .await
        .unwrap();
    let pg = native.postgres().clone();
    let result = std::panic::AssertUnwindSafe(async {
        let absent: bool =
            sqlx::query_scalar("SELECT to_regclass('public.database_recovery') IS NULL")
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert!(absent);
        recovery::require_no_pending(&pg).await.unwrap();
        assert!(matches!(admits(&pg).await, Err(OriginError::Authority)));
        let upgraded = upgrade(options.clone(), creation, binding, Uuid::new_v4())
            .await
            .unwrap();
        assert!(admits(upgraded.postgres()).await.unwrap());
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('public.database_recovery') IS NOT NULL")
                .fetch_one(upgraded.postgres().pool())
                .await
                .unwrap();
        assert!(exists);
        upgraded.postgres().pool().close().await;
    })
    .catch_unwind()
    .await;
    drop(native);
    cleanup(options, pg, creation).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
async fn native_upgrade_preserves_a_staged_certificate_without_inventing_a_case_number() {
    use futures::FutureExt as _;

    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let prior_version = 20_261_122_000_300;
    let native = create(options.clone(), creation, binding.clone())
        .await
        .unwrap()
        .initialize_through(Some(prior_version), None)
        .await
        .unwrap();
    let pg = native.postgres().clone();
    let result = std::panic::AssertUnwindSafe(async {
        let prior_schema = schema_contract();
        let prior_schema = serde_json::Value::Array(
            prior_schema
                .as_array()
                .unwrap()
                .iter()
                .take_while(|migration| migration[0].as_i64().unwrap() <= prior_version)
                .cloned()
                .collect(),
        );
        assert!(admits_for(&pg, &prior_schema).await.unwrap());
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'public' \
             AND table_name = 'plan_intake' AND column_name = 'plan_case_number')",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap());

        let notice = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO plan_intake (id, firm_id, conversation_id, source_message_id, provider, \
             plan_member_id, plan_number, plan_matter_type, assigned_at, plan_portal_only, \
             conflict_summary, conflict_blocking, conflict_checked, status) VALUES \
             ($1, gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), 'legal_ease', \
              'SYN-MEMBER', 'SYN-CERTIFICATE', '', now(), false, '', false, false, 'staged')",
        )
        .bind(notice)
        .execute(pg.pool())
        .await
        .unwrap();

        let upgraded = upgrade(options.clone(), creation, binding, Uuid::new_v4())
            .await
            .unwrap();
        assert!(admits(upgraded.postgres()).await.unwrap());
        let row = sqlx::query_as::<_, (String, String, String, Option<String>)>(
            "SELECT status, plan_member_id, plan_number, plan_case_number FROM plan_intake WHERE id = $1",
        )
        .bind(notice)
        .fetch_one(upgraded.postgres().pool())
        .await
        .unwrap();
        assert_eq!(
            row,
            ("staged".into(), "SYN-MEMBER".into(), "SYN-CERTIFICATE".into(), None),
        );
        upgraded.postgres().pool().close().await;
    })
    .catch_unwind()
    .await;
    drop(native);
    cleanup(options, pg, creation).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// An acknowledged name can be reused by another acknowledged creation;
/// the stale capability must compare its retained OID before administrative ALTER.
#[tokio::test]
async fn recovery_stale_creation_oid_refuses_before_sealing_same_name_replacement() {
    use futures::FutureExt as _;
    let options = options();
    let creation = Uuid::new_v4();
    let recovery_operation = Uuid::new_v4();
    let name = database_name(creation).unwrap();
    let admin = PostgresDb::connect(options.clone()).await.unwrap();
    let mut acknowledged = false;
    let mut first_pool = None;
    let mut replacement_pool = None;
    let mut stale = None;
    let result=std::panic::AssertUnwindSafe(async {
        let created=create(options.clone(),creation,tier()).await.unwrap();
        acknowledged=true;
        first_pool=Some(created.postgres.clone());
        let pending=created.initialize_recovery(recovery::RecoveryInput::new(
            recovery_operation,b"synthetic unverified first manifest".to_vec(),b"synthetic first identity".to_vec(),
        ).unwrap()).await.unwrap();
        let first=pending.postgres().clone();
        let (_,first_oid,first_marker)=identity(&first).await.unwrap();
        let first_marker=first_marker.unwrap();
        assert_eq!(first_marker,recovery::marker(creation,recovery_operation));
        stale=Some(pending);
        // Default min_connections is zero. Drain every positively owned session,
        // keeping the OLD POOL OPEN so verification can reconnect to A2. Closing
        // the pool here would only test PoolClosed, never the retained OID guard.
        while first.pool().size()>0 {
            first.pool().acquire().await.unwrap().close().await.unwrap();
        }
        assert!(!first.pool().is_closed());
        // Only our drained sessions used A1. A closed session leaves
        // `pg_stat_activity` when its backend exits, after the client returns.
        wait_for(&admin,&format!("SELECT NOT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datid=(SELECT oid FROM pg_database WHERE datname='{name}'))")).await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE \"{name}\""))).execute(admin.pool()).await.unwrap();
        acknowledged=false;
        let created=create(options.clone(),creation,tier()).await.unwrap();
        acknowledged=true;
        replacement_pool=Some(created.postgres.clone());
        let replacement=created.initialize_recovery(recovery::RecoveryInput::new(
            Uuid::new_v4(),b"synthetic unverified replacement manifest".to_vec(),b"synthetic replacement identity".to_vec(),
        ).unwrap()).await.unwrap();
        let replacement_oid=identity(replacement.postgres()).await.unwrap().1;
        assert_ne!(first_oid,replacement_oid);
        let origin:serde_json::Value=sqlx::query_scalar("SELECT to_jsonb(o) FROM public.database_origin o").fetch_one(replacement.postgres().pool()).await.unwrap();
        // Both schemas came from real migrations. Copy ONLY the old resource
        // comment, not Origin/ledger rows, so name+marker alone cannot decide.
        sqlx::query(AssertSqlSafe(format!("COMMENT ON DATABASE \"{name}\" IS '{}'",first_marker.replace('\'', "''"))))
            .execute(admin.pool()).await.unwrap();
        let before:bool=sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname=$1").bind(&name).fetch_one(admin.pool()).await.unwrap();
        assert!(before);
        assert!(!first.pool().is_closed());
        let outcome=stale.take().unwrap().verify_and_complete().await;
        assert!(matches!(outcome,Err(OriginError::Recovery)));
        assert!(first.pool().is_closed(),"actual fixed-predicate reads and pool drain must run before the OID refusal");
        let after:(i64,bool)=sqlx::query_as("SELECT oid::bigint,datallowconn FROM pg_database WHERE datname=$1").bind(&name).fetch_one(admin.pool()).await.unwrap();
        assert_eq!(after,(replacement_oid,true),"a stale capability must not seal the positively owned replacement");
        let preserved:serde_json::Value=sqlx::query_scalar("SELECT to_jsonb(o) FROM public.database_origin o").fetch_one(replacement.postgres().pool()).await.unwrap();
        assert_eq!(preserved,origin);
        let value:i32=sqlx::query_scalar("SELECT 1").fetch_one(replacement.postgres().pool()).await.unwrap();
        assert_eq!(value,1);
    }).catch_unwind().await;
    // No FORCE, backend termination, shared roles or unacknowledged DROP.
    if let Some(pg) = first_pool {
        pg.pool().close().await;
    }
    if let Some(pg) = replacement_pool {
        pg.pool().close().await;
    }
    drop(stale);
    let cleanup = if acknowledged {
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
            .execute(admin.pool())
            .await
            .map(|_| ())
    } else {
        Ok(())
    };
    admin.pool().close().await;
    if let Err(panic) = result {
        if cleanup.is_err() {
            eprintln!("owned replacement cleanup also failed");
        }
        std::panic::resume_unwind(panic);
    }
    cleanup.unwrap();
}

/// A target someone else can reach, or whose sealed input was altered, never
/// becomes an admitted database.
#[tokio::test]
async fn recovery_refuses_shared_access_open_sessions_and_altered_input() {
    use sqlx::Connection as _;
    let options = options();
    let admin = PostgresDb::connect(options.clone()).await.unwrap();
    let input = |operation: Uuid| {
        recovery::RecoveryInput::new(operation, b"synthetic".to_vec(), b"synthetic".to_vec())
            .unwrap()
    };
    let same = Uuid::new_v4();
    let created = create(options.clone(), same, tier()).await.unwrap();
    let reused = created.postgres.clone();
    assert!(matches!(
        created.initialize_recovery(input(same)).await,
        Err(OriginError::Recovery)
    ));
    cleanup(options.clone(), reused, same).await;
    let mut outcomes = Vec::new();
    for case in ["granted", "session", "digest", "lineage", "predicate"] {
        let operation = Uuid::new_v4();
        let name = database_name(operation).unwrap();
        let pending = create(options.clone(), operation, tier())
            .await
            .unwrap()
            .initialize_recovery(input(Uuid::new_v4()))
            .await
            .unwrap();
        let pg = pending.postgres().clone();
        let mut session = None;
        match case {
            "granted" => {
                sqlx::raw_sql(AssertSqlSafe(format!(
                    "GRANT CONNECT ON DATABASE \"{name}\" TO PUBLIC"
                )))
                .execute(admin.pool())
                .await
                .unwrap();
            }
            "session" => {
                let target = options.clone().database(&name);
                session = Some(sqlx::PgConnection::connect_with(&target).await.unwrap());
            }
            "lineage" => {
                sqlx::raw_sql(
                    "ALTER TABLE public.database_recovery DISABLE TRIGGER USER; \
                     UPDATE public.database_recovery SET recovery_operation=gen_random_uuid(); \
                     ALTER TABLE public.database_recovery ENABLE TRIGGER USER",
                )
                .execute(pg.pool())
                .await
                .unwrap();
            }
            "predicate" => {
                sqlx::raw_sql("DROP FUNCTION public.database_recovery_pending()")
                    .execute(pg.pool())
                    .await
                    .unwrap();
            }
            _ => {
                sqlx::raw_sql(
                    "ALTER TABLE public.database_recovery DISABLE TRIGGER USER; \
                     UPDATE public.database_recovery SET manifest_sha256=repeat('0',64); \
                     ALTER TABLE public.database_recovery ENABLE TRIGGER USER",
                )
                .execute(pg.pool())
                .await
                .unwrap();
            }
        }
        let recovery_refused = matches!(
            pending.verify_and_complete().await,
            Err(OriginError::Recovery)
        );
        if let Some(session) = session {
            session.close().await.unwrap();
        }
        let open: bool =
            sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname=$1")
                .bind(&name)
                .fetch_one(admin.pool())
                .await
                .unwrap();
        cleanup(options.clone(), pg, operation).await;
        outcomes.push((case, recovery_refused, open));
    }
    admin.pool().close().await;
    // Only the target refused before it was sealed still accepts connections.
    assert_eq!(
        outcomes,
        [
            ("granted", true, true),
            ("session", true, false),
            ("digest", true, false),
            ("lineage", true, false),
            ("predicate", true, true)
        ]
    );
}

/// An upgrade changes only the database it names, one runner at a time.
#[tokio::test]
async fn an_upgrade_refuses_a_foreign_target_and_a_second_runner() {
    let options = options();
    let creation = Uuid::new_v4();
    let binding = tier();
    let native = create(options.clone(), creation, binding.clone())
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let pg = native.postgres();
    let run = async |tier: TierBinding, operation: Uuid| {
        upgrade::upgrade_with(pg, creation, &tier, operation, &future_schema(false)).await
    };
    for operation in [Uuid::nil(), creation] {
        assert!(matches!(
            run(binding.clone(), operation).await,
            Err(OriginError::Identity)
        ));
    }
    assert!(matches!(
        run(tier(), Uuid::new_v4()).await,
        Err(OriginError::Identity)
    ));
    wait_upgrade_lease_released(pg).await;
    let foreign = upgrade(options.clone(), creation, tier(), Uuid::new_v4()).await;
    assert!(matches!(foreign, Err(OriginError::Identity)));
    wait_upgrade_lease_released(pg).await;
    let mut other = pg.pool().acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock((1869769063::bigint << 32) | 1768846704)")
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(matches!(
        run(binding, Uuid::new_v4()).await,
        Err(OriginError::Busy)
    ));
    drop(other);
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM database_origin_upgrade")
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(intents, 0);
    assert!(admits(pg).await.unwrap());
    cleanup(options, native.postgres, creation).await;
}

/// The recorded upgrades form one unbroken chain from the creation. A row that
/// belongs elsewhere, forks, or hangs loose stops the database being admitted.
#[tokio::test]
async fn an_upgrade_record_that_forks_or_hangs_loose_is_refused() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let current = origin(&pg).await.unwrap().unwrap();
        let first = future_schema(false);
        let to = schema_contract_for(&first);
        let mut target = to.clone();
        target
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!([29_991_231_000_000_i64, "synthetic"]));
        assert!(matches!(
            upgrade::chain(&pg, &current, &serde_json::json!("not a contract")).await,
            Err(OriginError::Authority)
        ));
        sqlx::raw_sql(
            "ALTER TABLE database_origin_upgrade DISABLE TRIGGER USER; \
             ALTER TABLE database_origin_upgrade DROP CONSTRAINT database_origin_upgrade_predecessor_operation_key",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        let authority = authority_contract();
        let foreign = serde_json::json!([]);
        let loose = Uuid::new_v4();
        let cases = [
            vec![(current.operation, &foreign, true)],
            vec![(current.operation, &authority, true), (current.operation, &authority, true)],
            vec![(current.operation, &authority, false), (loose, &authority, true)],
            vec![(loose, &authority, true)],
        ];
        for rows in cases {
            for (predecessor, authority, completed) in rows {
                sqlx::query(
                    "INSERT INTO database_origin_upgrade(upgrade_operation,creation_operation,predecessor_operation, \
                     from_schema_contract,to_schema_contract,authority_contract,completed_at) \
                     VALUES($1,$2,$3,$4,$5,$6,CASE WHEN $7 THEN now() END)",
                )
                .bind(Uuid::new_v4())
                .bind(current.operation)
                .bind(predecessor)
                .bind(&current.schema)
                .bind(&to)
                .bind(authority)
                .bind(completed)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            assert!(matches!(
                upgrade::chain(&pg, &current, &target).await,
                Err(OriginError::Upgrade)
            ));
            sqlx::query("DELETE FROM database_origin_upgrade")
                .execute(pg.pool())
                .await
                .unwrap();
        }
        assert!(upgrade::chain(&pg, &current, &target).await.unwrap().pending.is_none());
        sqlx::query(
            "INSERT INTO database_origin_upgrade(upgrade_operation,creation_operation,predecessor_operation, \
             from_schema_contract,to_schema_contract,authority_contract) \
             SELECT gen_random_uuid(),$1,gen_random_uuid(),$2,$3,$4 FROM generate_series(1,1025)",
        )
        .bind(current.operation)
        .bind(serde_json::json!([]))
        .bind(serde_json::json!([[1, "synthetic"]]))
        .bind(&authority)
        .execute(pg.pool())
        .await
        .unwrap();
        let endless = upgrade::chain(&pg, &current, &target).await.map(drop);
        assert!(matches!(endless, Err(OriginError::Upgrade)));
    })
    .await;
}

/// A migration that rewrites the provenance it runs under never completes its own upgrade.
#[tokio::test]
async fn an_upgrade_that_rewrites_its_own_provenance_is_refused() {
    let unlock = "ALTER TABLE database_origin DISABLE TRIGGER USER; \
                  ALTER TABLE database_origin_upgrade DISABLE TRIGGER USER;";
    let cases = [
        (
            "UPDATE database_origin SET tier_id=gen_random_uuid()",
            "Identity",
        ),
        ("DELETE FROM database_origin_upgrade", "Upgrade"),
        (
            "CREATE FUNCTION synthetic_keep() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RETURN NULL; END $$; \
             CREATE TRIGGER synthetic_keep BEFORE UPDATE ON database_origin_upgrade \
             FOR EACH ROW EXECUTE FUNCTION synthetic_keep()",
            "Upgrade",
        ),
    ];
    for (change, expected) in cases {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let current = origin(&pg).await.unwrap().unwrap();
            let runner = schema_after(&format!("{unlock} {change}"));
            let upgraded = upgrade::upgrade_with(
                &pg,
                current.operation,
                &current.tier,
                Uuid::new_v4(),
                &runner,
            );
            assert_eq!(format!("{:?}", upgraded.await.unwrap_err()), expected);
            assert!(admits(&pg).await.is_err());
        })
        .await;
    }
}

/// A database whose marker names another creation is not this Origin.
#[tokio::test]
async fn an_origin_refuses_the_marker_of_another_creation() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        origin(&pg).await.unwrap().unwrap();
        let (name, _, _) = identity(&pg).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "COMMENT ON DATABASE \"{name}\" IS '{}'",
            marker(Uuid::new_v4())
        )))
        .execute(pg.pool())
        .await
        .unwrap();
        assert!(matches!(origin(&pg).await, Err(OriginError::Authority)));
    })
    .await;
}

/// An interrupted upgrade resumes only over the schema it recorded.
#[tokio::test]
async fn an_interrupted_upgrade_refuses_a_schema_it_did_not_record() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let current = origin(&pg).await.unwrap().unwrap();
        let operation = Uuid::new_v4();
        let runner = schema_after("SELECT 1/0");
        let run = async || {
            wait_upgrade_lease_released(&pg).await;
            upgrade::upgrade_with(&pg, current.operation, &current.tier, operation, &runner).await
        };
        assert!(matches!(run().await, Err(OriginError::Migration)));
        assert!(matches!(run().await, Err(OriginError::Migration)));
        sqlx::query(
            "UPDATE _sqlx_migrations SET checksum='\\x00' \
             WHERE version=(SELECT max(version) FROM _sqlx_migrations)",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        assert!(matches!(run().await, Err(OriginError::Authority)));
    })
    .await;
}

/// A database whose origin is doubled or absent has no provenance to admit.
#[tokio::test]
async fn a_doubled_or_absent_origin_is_never_admitted() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        sqlx::raw_sql(
            "ALTER TABLE database_origin DISABLE TRIGGER USER; \
             DO $$ DECLARE c text; BEGIN \
             FOR c IN SELECT conname FROM pg_constraint \
             WHERE conrelid='database_origin'::regclass AND contype<>'n' LOOP \
             EXECUTE format('ALTER TABLE database_origin DROP CONSTRAINT IF EXISTS %I CASCADE',c); \
             END LOOP; END $$; \
             INSERT INTO database_origin SELECT * FROM database_origin",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        assert!(matches!(admits(&pg).await, Err(OriginError::Authority)));
        sqlx::raw_sql("DELETE FROM database_origin")
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(!admits(&pg).await.unwrap());
        let native = NativeDatabase {
            postgres: pg.clone(),
            operation: Uuid::new_v4(),
            tier: tier(),
        };
        let upgrading = fixture_upgrade::pending(&native).await;
        assert!(matches!(upgrading, Err(OriginError::Authority)));
    })
    .await;
}

/// A database renamed or restamped after its creation never receives an origin.
#[tokio::test]
async fn a_restamped_database_never_receives_an_origin() {
    let options = options();
    let operation = Uuid::new_v4();
    let created = create(options.clone(), operation, tier()).await.unwrap();
    let pg = created.postgres.clone();
    let name = database_name(operation).unwrap();
    sqlx::query(AssertSqlSafe(format!(
        "COMMENT ON DATABASE \"{name}\" IS 'synthetic restamp'"
    )))
    .execute(pg.pool())
    .await
    .unwrap();
    let refused = created.initialize().await.map(drop);
    let origins: i64 = sqlx::query_scalar("SELECT count(*) FROM database_origin")
        .fetch_one(pg.pool())
        .await
        .unwrap();
    cleanup(options, pg, operation).await;
    assert!(matches!(refused, Err(OriginError::Identity)));
    assert_eq!(origins, 0);
}

/// The transport fixture stops after its migration commits, and completes only the operation it began.
#[tokio::test]
async fn the_upgrade_fixture_stops_before_completion_and_reports_a_runner_that_ends_early() {
    let options = options();
    let operation = Uuid::new_v4();
    let created = create(options.clone(), operation, tier()).await.unwrap();
    let native = created.initialize().await.unwrap();
    let pg = native.postgres().clone();
    let mut other = pg.pool().acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock((1869769063::bigint << 32) | 1768846704)")
        .execute(&mut *other)
        .await
        .unwrap();
    let busy = fixture_upgrade::pending(&native).await;
    assert!(matches!(busy, Err(OriginError::Upgrade)));
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *other)
        .await
        .unwrap();
    drop(other);
    wait_upgrade_lease_released(&pg).await;
    let begun = fixture_upgrade::pending(&native).await.unwrap();
    assert!(matches!(admits(&pg).await, Err(OriginError::Upgrade)));
    fixture_upgrade::complete(&native, begun).await.unwrap();
    let receipts: (i64, i64) =
        sqlx::query_as("SELECT count(*),count(completed_at) FROM database_origin_upgrade")
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(receipts, (1, 1));
    drop(native);
    cleanup(options, pg, operation).await;
}
