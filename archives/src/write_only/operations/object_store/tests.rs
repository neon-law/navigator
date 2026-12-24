mod restore;
use super::*;

#[test]
fn object_store_does_not_alias_an_offsite_bucket_or_accept_v1_config() {
    let local: crate::write_only::operations::Config = serde_json::from_value(serde_json::json!({
        "format_version": 1, "local_root": "/synthetic-private-archive",
        "source_project_number": null, "source_identity_sha256": "ab".repeat(32),
        "capture": {"scope":"registered_navigator"}, "destinations": [],
    }))
    .unwrap();
    local.validate().unwrap();
    let mut configured = local.clone();
    configured.object_store = Some(Config {
        bucket: "example-source-sealed".into(),
        prefix: "sealed".into(),
        authentication: Authentication::CredentialsFile,
        credentials_file: "/synthetic-private/source-credential.json".into(),
        max_generation_bytes: 64 * 1024 * 1024,
        max_object_bytes: 16 * 1024 * 1024,
        max_objects: 4096,
        max_rows_per_table: 100_000,
    });
    assert!(
        configured.validate().is_err(),
        "v1 local configuration must not be reinterpreted"
    );
    configured.format_version = 2;
    configured.local_root = std::path::PathBuf::new();
    configured.validate().unwrap();
    configured
        .destinations
        .push(crate::write_only::operations::Destination {
            bucket: "example-source-sealed".into(),
            project_number: 11,
            location: "us-west4".into(),
            minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
        });
    assert!(
        configured.validate().is_err(),
        "source read privileges must not reach a destination"
    );
}

#[derive(Default)]
pub(crate) struct Memory {
    objects: std::sync::Mutex<std::collections::BTreeMap<String, (u64, Vec<u8>)>>,
    lost_ack: std::sync::Mutex<Option<String>>,
    pub(crate) pause_after_seal: std::sync::atomic::AtomicBool,
    pub(crate) sealed: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl Store for Memory {
    async fn read(
        &self,
        key: &str,
        generation: Option<u64>,
        limit: usize,
    ) -> Result<Option<VersionedObject>> {
        let objects = self.objects.lock().unwrap();
        let Some((version, bytes)) = objects.get(key) else {
            return Ok(None);
        };
        ensure!(
            bytes.len() <= limit && generation.is_none_or(|wanted| wanted == *version),
            "source bound/version mismatch"
        );
        Ok(Some(VersionedObject {
            object: cloud::StoredObject {
                modified: None,
                key: key.to_owned(),
                bytes: bytes.clone(),
                content_type: "application/octet-stream".into(),
            },
            generation: *version,
        }))
    }
    async fn create(&self, key: &str, bytes: &[u8], _: &str) -> Result<ImmutableObject> {
        let generation = {
            let mut objects = self.objects.lock().unwrap();
            ensure!(
                !objects.contains_key(key),
                "source create precondition failed"
            );
            let generation = objects.len() as u64 + 1;
            objects.insert(key.to_owned(), (generation, bytes.to_vec()));
            generation
        };
        if key.ends_with("inventory.json")
            && self
                .pause_after_seal
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.sealed.notify_one();
            std::future::pending::<()>().await;
        }
        let lost = self
            .lost_ack
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|part| key.contains(part));
        ensure!(!lost, "synthetic source acknowledgement lost");
        Ok(ImmutableObject {
            generation,
            size_bytes: bytes.len() as u64,
        })
    }
}
pub(crate) fn configured() -> crate::write_only::operations::Config {
    crate::write_only::operations::Config {
        format_version: 2,
        local_root: PathBuf::new(),
        object_store: Some(Config {
            bucket: "example-sealed-source".into(),
            prefix: "sealed".into(),
            authentication: Authentication::CredentialsFile,
            credentials_file: "/private/synthetic-source-credentials.json".into(),
            max_generation_bytes: 64 * 1024 * 1024,
            max_object_bytes: 16 * 1024 * 1024,
            max_objects: 4096,
            max_rows_per_table: 100_000,
        }),
        source_project_number: None,
        source_identity_sha256: "ab".repeat(32),
        capture: crate::write_only::operations::CaptureScope::RegisteredNavigator,
        destinations: vec![crate::write_only::operations::Destination {
            project_number: 11,
            bucket: "example-independent-one".into(),
            location: "us-west4".into(),
            minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
        }],
    }
}
#[tokio::test]
async fn interrupted_capture_fence_refuses_new_rows_and_old_filesystem_receipts() {
    let config = configured();
    let source = Memory::default();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    for _ in 0..2 {
        assert!(prepare(&source, &config, "same-request", None, || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            anyhow::bail!("synthetic extraction interruption")
        })
        .await
        .is_err());
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let local:LocalReceipt=serde_json::from_value(serde_json::json!({"root":"/synthetic/local","root_uri":"file:///synthetic/local","inventory_key":"attempts/example/inventory.json","inventory_sha256":"ab".repeat(32),"cutoff_at":"2026-11-01T00:00:00Z","tables":1,"rows":0})).unwrap();
    assert!(local.object_store.is_none());
    assert!(open(&source, &config, &local).await.is_err());
}
#[tokio::test]
#[allow(clippy::too_many_lines)] // One sealed capture is replayed, uploaded, restored, then damaged.
async fn sealed_objects_replay_without_files_or_source_and_destinations_never_read() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let person=uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO person(id,name,email) VALUES($1,'Synthetic archived person','archive-person@example.invalid')").bind(person).execute(pg.pool()).await.unwrap();
        let restore_options=pg.pool().connect_options().as_ref().clone();
        let mut config = configured();
        config.source_identity_sha256 = super::super::source_identity(pg.pool()).await.unwrap();
        let source = Memory::default();
        *source.lost_ack.lock().unwrap() = Some("inventory.json".into());
        let saved = prepare(&source, &config, "frozen-request", None, || {
            capture_native(&pg, &config)
        })
        .await
        .unwrap();
        assert!(saved.root.as_os_str().is_empty());
        assert_eq!(saved.object_store.as_ref().unwrap().format_version, 2);
        let count = source.objects.lock().unwrap().len();
        pg.pool().close().await;
        let replay = prepare(&source, &config, "frozen-request", None, || async {
            panic!("checkpoint loss must not reextract")
        })
        .await
        .unwrap();
        assert_eq!(saved.inventory_sha256, replay.inventory_sha256);
        assert_eq!(source.objects.lock().unwrap().len(), count);
        let parquet_count = source
            .objects
            .lock()
            .unwrap()
            .keys()
            .filter(|key| key.ends_with("snapshot.parquet"))
            .count();
        let prepared = prepare_destination(&source, &config, &saved, 0, 0)
            .await
            .unwrap();
        assert_eq!(
            source
                .objects
                .lock()
                .unwrap()
                .keys()
                .filter(|key| key.ends_with("snapshot.parquet"))
                .count(),
            parquet_count,
            "preparing a destination must not copy source Parquet again"
        );
        // Repeating either step from its receipt answers from the sealed objects.
        let count = source.objects.lock().unwrap().len();
        let reused = prepare(&source, &config, "frozen-request", Some(&saved), || async {
            panic!("a saved receipt must not reextract")
        })
        .await
        .unwrap();
        assert_eq!(reused.inventory_sha256, saved.inventory_sha256);
        let again = prepare_destination(&source, &config, &saved, 0, 0)
            .await
            .unwrap();
        assert_eq!(again.inventory_sha256, prepared.inventory_sha256);
        assert_eq!(source.objects.lock().unwrap().len(), count);
        let target = crate::write_only::tests::CreateOnly::default();
        let acknowledged = upload(
            &source,
            &config,
            &prepared,
            0,
            &saved.inventory_sha256,
            &target,
        )
        .await
        .unwrap();
        assert!(matches!(
            acknowledged,
            DestinationOutcome::Acknowledged { .. }
        ));
        let count = target.objects.lock().unwrap().len();
        assert!(matches!(
            upload(
                &source,
                &config,
                &prepared,
                0,
                &saved.inventory_sha256,
                &target
            )
            .await
            .unwrap(),
            DestinationOutcome::Acknowledged { .. }
        ));
        assert_eq!(
            target.objects.lock().unwrap().len(),
            count,
            "completed receipt must prevent repeat creates"
        );
        restore::person_from_destination(&target,&prepared,restore_options,person).await;
        let bundle = open(&source, &config, &saved).await.unwrap();
        let verified = super::super::verify::from_bundle(bundle, &saved)
            .await
            .unwrap();
        assert_eq!(verified.query_counts.len(), saved.tables);
        assert!(!verified.bucket_policy_checked);
        // A changed source object is refused before a target can be reached.
        let key = source
            .objects
            .lock()
            .unwrap()
            .keys()
            .find(|key| key.ends_with("snapshot.parquet"))
            .unwrap()
            .clone();
        source.objects.lock().unwrap().get_mut(&key).unwrap().1 = b"synthetic corruption".to_vec();
        assert!(open(&source, &config, &saved).await.is_err());
        assert_eq!(target.objects.lock().unwrap().len(), count);
    })
    .await;
}
#[tokio::test]
async fn destination_lost_ack_and_started_without_outcome_never_retry_target_calls() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let mut config = configured();
        config.source_identity_sha256 = super::super::source_identity(pg.pool()).await.unwrap();
        let source = Memory::default();
        let saved = prepare(&source, &config, "lost-target-ack", None, || {
            capture_native(&pg, &config)
        })
        .await
        .unwrap();
        let prepared = prepare_destination(&source, &config, &saved, 0, 0)
            .await
            .unwrap();
        let target = crate::write_only::tests::CreateOnly {
            lost_ack: Some(0),
            ..Default::default()
        };
        assert!(matches!(
            upload(
                &source,
                &config,
                &prepared,
                0,
                &saved.inventory_sha256,
                &target
            )
            .await
            .unwrap(),
            DestinationOutcome::Unconfirmed { .. }
        ));
        let count = target.objects.lock().unwrap().len();
        assert!(matches!(
            upload(
                &source,
                &config,
                &prepared,
                0,
                &saved.inventory_sha256,
                &target
            )
            .await
            .unwrap(),
            DestinationOutcome::Unconfirmed { .. }
        ));
        assert_eq!(target.objects.lock().unwrap().len(), count);
        // Lose the SDK checkpoint and the source outcome after a begun attempt.
        source
            .objects
            .lock()
            .unwrap()
            .retain(|key, _| !key.contains("/outcomes/"));
        assert!(matches!(
            upload(
                &source,
                &config,
                &prepared,
                0,
                &saved.inventory_sha256,
                &target
            )
            .await
            .unwrap(),
            DestinationOutcome::Unconfirmed {
                acknowledged: 0,
                ..
            }
        ));
        assert_eq!(target.objects.lock().unwrap().len(), count);
    })
    .await;
}

#[tokio::test]
async fn raw_and_encoded_bounds_refuse_before_a_generation_can_be_published() {
    store::test_support::with_postgres(async {
        let pg=store::postgres::PostgresDb::application().await.unwrap();
        sqlx::raw_sql("CREATE TABLE synthetic_archive_limit(payload text); INSERT INTO synthetic_archive_limit VALUES('one'),('two')").execute(pg.pool()).await.unwrap();
        for limits in [crate::postgres::ExportBounds {generation_bytes:1024,object_bytes:1024,rows_per_table:1},crate::postgres::ExportBounds {generation_bytes:32,object_bytes:32,rows_per_table:2}] {
            let mut tx=pg.pool().begin().await.unwrap();
            assert!(crate::postgres::export_table_bounded(&mut tx,"public","synthetic_archive_limit",None,Some(&limits),store::postgres::archive_rows::ArchiveRows::All).await.is_err());
            tx.rollback().await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn duplicate_source_claims_enter_extraction_once() {
    let config = configured();
    let source = Memory::default();
    let entered = tokio::sync::Notify::new();
    let release = tokio::sync::Notify::new();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let first = prepare(&source, &config, "concurrent-request", None, || async {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        entered.notify_one();
        release.notified().await;
        anyhow::bail!("synthetic interruption after ownership")
    });
    let duplicate = async {
        entered.notified().await;
        let result = prepare(&source, &config, "concurrent-request", None, || async {
            panic!("duplicate claim must not extract")
        })
        .await;
        release.notify_one();
        result
    };
    let (first, duplicate) = tokio::join!(first, duplicate);
    assert!(first.is_err() && duplicate.is_err());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn v1_request_roundtrip_preserves_its_config_digest_and_local_backing() {
    let old_config = format!(
        r#"{{"format_version":1,"local_root":"/synthetic/private","source_project_number":null,"source_identity_sha256":"{}","capture":{{"scope":"registered_navigator"}},"destinations":[]}}"#,
        "ab".repeat(32)
    );
    let old_digest = crate::postgres::sha256_hex(old_config.as_bytes());
    let old_request =
        format!(r#"{{"config":{old_config},"config_sha256":"{old_digest}","reuse_local":null}}"#);
    let request: crate::write_only::operations::Request =
        serde_json::from_str(&old_request).unwrap();
    request.validate().unwrap();
    assert_eq!(request.config.digest().unwrap(), old_digest);
    assert_eq!(
        serde_json::to_vec(&request.config).unwrap(),
        old_config.as_bytes()
    );
    let serialized = serde_json::to_value(&request).unwrap();
    assert!(serialized.get("capture_id").is_none() && serialized.get("delivery_attempt").is_none());
    assert!(serialized["config"].get("object_store").is_none());
    let restored: crate::write_only::operations::Request =
        serde_json::from_value(serialized).unwrap();
    restored.validate().unwrap();
    assert_eq!(
        serde_json::to_vec(&restored.config).unwrap(),
        old_config.as_bytes()
    );
    assert_eq!(restored.config_sha256, old_digest);
    assert!(restored.config.object_store.is_none());
}

#[test]
fn explicit_file_v2_digest_survives_metadata_mode_and_ambiguous_modes_refuse() {
    let source = r#"{"bucket":"example-sealed-source","prefix":"sealed","credentials_file":"/private/synthetic-source-credentials.json","max_generation_bytes":67108864,"max_object_bytes":16777216,"max_objects":4096,"max_rows_per_table":100000}"#;
    let original = format!(
        r#"{{"format_version":2,"object_store":{source},"local_root":"","source_project_number":null,"source_identity_sha256":"{}","capture":{{"scope":"registered_navigator"}},"destinations":[]}}"#,
        "ab".repeat(32)
    );
    let mut config: crate::write_only::operations::Config =
        serde_json::from_str(&original).unwrap();
    config.validate().unwrap();
    assert_eq!(serde_json::to_vec(&config).unwrap(), original.as_bytes());
    assert_eq!(
        config.digest().unwrap(),
        crate::postgres::sha256_hex(original.as_bytes())
    );
    let before = config.digest().unwrap();
    config.object_store.as_mut().unwrap().authentication = Authentication::GkeMetadata;
    assert!(
        config.validate().is_err(),
        "metadata mode must reject an ambiguous file credential"
    );
    config
        .object_store
        .as_mut()
        .unwrap()
        .credentials_file
        .clear();
    config.validate().unwrap();
    assert_ne!(
        config.digest().unwrap(),
        before,
        "source identity mode is bound by the request digest"
    );
    let serialized = serde_json::to_value(&config).unwrap();
    assert_eq!(serialized["object_store"]["authentication"], "gke_metadata");
    assert!(serialized["object_store"].get("credentials_file").is_none());
}

fn probe() -> crate::write_only::Capture {
    let rows = [serde_json::json!({"id": "synthetic", "name": "frozen"})];
    let batch = crate::batch_from_rows(&rows).unwrap().unwrap();
    crate::write_only::Capture(
        crate::postgres::Extracted {
            cutoff_at: chrono::Utc::now(),
            snapshot: "synthetic-unit-snapshot".into(),
            server_version: "synthetic-unit-version".into(),
            tables: vec![("probe".into(), 1, crate::encode_parquet(&batch).unwrap())],
        },
        None,
    )
}

struct ScriptedStore {
    fail_create: bool,
    generation: u64,
    size_override: Option<u64>,
    objects: std::sync::Mutex<std::collections::BTreeMap<String, (u64, Vec<u8>)>>,
}

#[async_trait::async_trait]
impl Store for ScriptedStore {
    async fn read(
        &self,
        key: &str,
        generation: Option<u64>,
        limit: usize,
    ) -> Result<Option<VersionedObject>> {
        let objects = self.objects.lock().unwrap();
        let Some((version, bytes)) = objects.get(key) else {
            return Ok(None);
        };
        ensure!(
            bytes.len() <= limit && generation.is_none_or(|wanted| wanted == *version),
            "source bound/version mismatch"
        );
        Ok(Some(VersionedObject {
            object: cloud::StoredObject {
                modified: None,
                key: key.to_owned(),
                bytes: bytes.clone(),
                content_type: "application/octet-stream".into(),
            },
            generation: *version,
        }))
    }

    async fn create(&self, key: &str, bytes: &[u8], _: &str) -> Result<ImmutableObject> {
        ensure!(!self.fail_create, "synthetic create failed");
        self.objects
            .lock()
            .unwrap()
            .insert(key.to_owned(), (self.generation.max(1), bytes.to_vec()));
        Ok(ImmutableObject {
            generation: self.generation,
            size_bytes: self.size_override.unwrap_or(bytes.len() as u64),
        })
    }
}

fn object_config() -> Config {
    configured().object_store.unwrap()
}

#[test]
#[allow(clippy::too_many_lines)]
fn source_config_refuses_bad_locations_credentials_and_bounds() {
    let mut store = object_config();
    store.bucket = "Bad".into();
    assert!(store
        .validate()
        .unwrap_err()
        .to_string()
        .contains("sealed source location"));
    store = object_config();
    store.prefix = format!("sealed/{}", "p".repeat(130));
    assert!(store.validate().is_err());
    store.prefix = "sealed/../outside".into();
    assert!(store.validate().is_err());
    store = object_config();
    store.credentials_file = PathBuf::from("relative.json");
    assert!(store
        .validate()
        .unwrap_err()
        .to_string()
        .contains("credentials differ"));
    store.authentication = Authentication::GkeMetadata;
    store.credentials_file = PathBuf::from("/still/set.json");
    assert!(store.validate().is_err());
    store = object_config();
    store.max_generation_bytes = 0;
    assert!(store
        .validate()
        .unwrap_err()
        .to_string()
        .contains("generation byte"));
    store.max_generation_bytes = 128 * 1024 * 1024 + 1;
    assert!(store.validate().is_err());
    store = object_config();
    store.max_object_bytes = 0;
    assert!(store
        .validate()
        .unwrap_err()
        .to_string()
        .contains("object byte"));
    store.max_object_bytes = store.max_generation_bytes + 1;
    assert!(store.validate().is_err());
    store = object_config();
    store.max_objects = 0;
    assert!(store
        .validate()
        .unwrap_err()
        .to_string()
        .contains("object/row"));
    store.max_objects = 8193;
    store.max_rows_per_table = 0;
    assert!(store.validate().is_err());
    store.max_rows_per_table = 1_000_001;
    store.max_objects = 1;
    assert!(store.validate().is_err());

    store = object_config();
    assert!(store.key("../outside").is_err());
    assert!(store.key(&"a".repeat(2000)).is_err());
    assert_eq!(
        store.key("attempts/example").unwrap(),
        "sealed/attempts/example"
    );

    let config = configured();
    assert!(super::identity(&config, "")
        .unwrap_err()
        .to_string()
        .contains("capture identity"));
    assert!(super::identity(&config, &"x".repeat(513)).is_err());
    let id = super::identity(&config, "same-request").unwrap();
    assert_eq!(id.len(), 64);
    assert_eq!(id, super::identity(&config, "same-request").unwrap());
    assert_ne!(id, super::identity(&config, "other-request").unwrap());

    let local = crate::write_only::operations::Config {
        format_version: 1,
        object_store: None,
        local_root: PathBuf::from("/synthetic-private-archive"),
        source_project_number: None,
        source_identity_sha256: "ab".repeat(32),
        capture: crate::write_only::operations::CaptureScope::RegisteredNavigator,
        destinations: vec![],
    };
    assert!(super::settings(&local)
        .unwrap_err()
        .to_string()
        .contains("object storage configuration required"));

    let inventory = |bytes: usize, count: usize| crate::write_only::Inventory {
        format_version: 1,
        cutoff_at: chrono::Utc::now(),
        snapshot: "synthetic".into(),
        source_identity_sha256: None,
        forgejo_identity_sha256: None,
        local_generation_sha256: None,
        server_version: "0".into(),
        objects: (0..count)
            .map(|index| crate::write_only::ObjectDigest {
                key: format!("attempts/example/{index}.parquet"),
                bytes,
                sha256: "ab".repeat(32),
            })
            .collect(),
        metadata: vec!["gs://example/metadata.json".into()],
        paired: None,
        dependencies: crate::write_only::payloads::Dependencies::required(),
    };
    store = object_config();
    store.max_objects = 4;
    store.max_object_bytes = 8;
    store.max_generation_bytes = 8;
    assert!(super::bounds(&store, &inventory(9, 1))
        .unwrap_err()
        .to_string()
        .contains("object byte bound"));
    assert!(super::bounds(&store, &inventory(1, 5))
        .unwrap_err()
        .to_string()
        .contains("object bound exceeded"));
    assert!(super::bounds(&store, &inventory(5, 2))
        .unwrap_err()
        .to_string()
        .contains("generation byte bound"));
}

#[tokio::test]
async fn exact_and_claim_recover_a_lost_ack_and_refuse_collisions() {
    let source = Memory::default();
    source
        .objects
        .lock()
        .unwrap()
        .insert("sealed/objects/a".into(), (4, b"expected".to_vec()));
    let recovered = super::exact(&source, "sealed/objects/a", b"expected", "application/json")
        .await
        .unwrap();
    assert_eq!(recovered.generation, 4);
    assert_eq!(recovered.size_bytes, b"expected".len() as u64);
    source
        .objects
        .lock()
        .unwrap()
        .insert("sealed/objects/b".into(), (2, b"other".to_vec()));
    assert!(
        super::exact(&source, "sealed/objects/b", b"expected", "application/json")
            .await
            .unwrap_err()
            .to_string()
            .contains("collision")
    );
    source
        .objects
        .lock()
        .unwrap()
        .insert("sealed/fences/owned".into(), (1, b"someone-else".to_vec()));
    assert!(!super::claim(&source, "sealed/fences/owned").await.unwrap());

    let unconfirmed = ScriptedStore {
        fail_create: true,
        generation: 1,
        size_override: None,
        objects: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    };
    assert!(super::claim(&unconfirmed, "sealed/fences/missing")
        .await
        .unwrap_err()
        .to_string()
        .contains("unconfirmed"));
    let zero = ScriptedStore {
        fail_create: false,
        generation: 0,
        size_override: None,
        objects: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    };
    assert!(
        super::exact(&zero, "sealed/objects/c", b"bytes", "application/json")
            .await
            .unwrap_err()
            .to_string()
            .contains("invalid sealed source acknowledgement")
    );
    assert!(super::claim(&zero, "sealed/fences/zero")
        .await
        .unwrap_err()
        .to_string()
        .contains("invalid attempt acknowledgement"));
    let short = ScriptedStore {
        fail_create: false,
        generation: 3,
        size_override: Some(0),
        objects: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    };
    assert!(
        super::exact(&short, "sealed/objects/d", b"bytes", "application/json")
            .await
            .is_err()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn sealed_probe_refuses_bad_manifests_foreign_receipts_and_incomplete_replays() {
    let config = configured();
    let source = Memory::default();
    let extractions = std::sync::atomic::AtomicUsize::new(0);
    let prepared = async |existing| {
        let capture = || async {
            extractions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(probe())
        };
        prepare(&source, &config, "probe-request", existing, capture).await
    };
    let saved = prepared(None).await.unwrap();
    let again = prepared(Some(&saved)).await.unwrap();
    assert_eq!(again.inventory_sha256, saved.inventory_sha256);
    let repeated = prepared(None).await.unwrap();
    assert_eq!(repeated.inventory_sha256, saved.inventory_sha256);
    assert_eq!(
        extractions.into_inner(),
        1,
        "neither a receipt nor its sealed request is extracted again"
    );
    let never = || async { anyhow::bail!("a sealed request reads its own generation") };
    let verified = crate::write_only::operations::verify::from_store(&source, &config, &saved);
    assert_eq!(verified.await.unwrap().query_counts[0].rows, 1);
    let replayed = prepare(&source, &config, "probe-request", None, never).await;
    assert_eq!(replayed.unwrap().inventory_sha256, saved.inventory_sha256);

    let prefix = "attempts/stray";
    let root = super::settings(&config).unwrap().root();
    let mut stray = probe().bundle_at(&root, prefix).await.unwrap();
    crate::write_only::operations::bind_sources(&mut stray, &config);
    stray.add(
        format!("{prefix}/stray.json"),
        b"{}".to_vec(),
        "application/json",
    );
    let error = super::seal(&source, &config, stray, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unreferenced object"), "{error}");

    let mut filesystem = saved.clone();
    filesystem.object_store = None;
    assert!(open(&source, &config, &filesystem)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("filesystem receipt"));
    let mut foreign = saved.clone();
    foreign.object_store.as_mut().unwrap().bucket = "other-sealed-source".into();
    assert!(open(&source, &config, &foreign)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("foreign object-backed receipt"));
    foreign = saved.clone();
    foreign.object_store.as_mut().unwrap().inventory_generation = 0;
    assert!(open(&source, &config, &foreign).await.is_err());
    foreign = saved.clone();
    foreign.root_uri = "gs://example-independent-one".into();
    assert!(open(&source, &config, &foreign)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("sealed URI differs"));

    let full_key = format!("sealed/{}", saved.inventory_key);
    let original = source
        .objects
        .lock()
        .unwrap()
        .get(&full_key)
        .unwrap()
        .1
        .clone();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let restore = |source: &Memory, bytes: &[u8]| {
        source.objects.lock().unwrap().get_mut(&full_key).unwrap().1 = bytes.to_vec();
    };
    value["format_version"] = serde_json::json!(9);
    restore(&source, &serde_json::to_vec(&value).unwrap());
    assert!(open(&source, &config, &saved)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("unsupported sealed inventory"));
    restore(&source, &original);

    value = serde_json::from_slice(&original).unwrap();
    let generation_key = value["object_generations"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    value["object_generations"][&generation_key] = serde_json::json!(0);
    restore(&source, &serde_json::to_vec(&value).unwrap());
    assert!(open(&source, &config, &saved)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("invalid source object versions"));
    restore(&source, &original);

    value = serde_json::from_slice(&original).unwrap();
    let duplicate = value["inventory"]["objects"][0].clone();
    value["inventory"]["objects"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    restore(&source, &serde_json::to_vec(&value).unwrap());
    assert!(open(&source, &config, &saved).await.is_err());
    restore(&source, &original);

    value = serde_json::from_slice(&original).unwrap();
    value["inventory"]["objects"][0]["bytes"] = serde_json::json!(99_999_999);
    restore(&source, &serde_json::to_vec(&value).unwrap());
    assert!(open(&source, &config, &saved)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("byte bound"));
    restore(&source, &original);

    value = serde_json::from_slice(&original).unwrap();
    value["parquet_source"] = serde_json::json!({
        "inventory_key": "attempts/other/inventory.json",
        "inventory_generation": 1,
        "inventory_sha256": "ab".repeat(32)
    });
    restore(&source, &serde_json::to_vec(&value).unwrap());
    assert!(open(&source, &config, &saved)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("cannot reference another generation"));
    restore(&source, &original);

    let parquet = source
        .objects
        .lock()
        .unwrap()
        .keys()
        .find(|key| key.ends_with("snapshot.parquet"))
        .unwrap()
        .clone();
    let parquet_bytes = source
        .objects
        .lock()
        .unwrap()
        .get(&parquet)
        .unwrap()
        .1
        .clone();
    source.objects.lock().unwrap().get_mut(&parquet).unwrap().1 = b"synthetic corruption".to_vec();
    assert!(open(&source, &config, &saved)
        .await
        .err()
        .expect("expected error")
        .to_string()
        .contains("changed"));
    source.objects.lock().unwrap().get_mut(&parquet).unwrap().1 = parquet_bytes;
    assert_eq!(
        open(&source, &config, &saved).await.unwrap().descriptor,
        saved.inventory_key
    );

    assert!(prepare_destination(&source, &config, &saved, 0, 4)
        .await
        .unwrap_err()
        .to_string()
        .contains("delivery attempt"));
    assert!(prepare_destination(&source, &config, &saved, 3, 0)
        .await
        .unwrap_err()
        .to_string()
        .contains("unknown destination"));
    assert!(prepare_destination(&source, &config, &saved, 0, 0)
        .await
        .unwrap_err()
        .to_string()
        .contains("incomplete frozen export"));
    let target = crate::write_only::tests::CreateOnly::default();
    assert!(upload(
        &source,
        &config,
        &saved,
        0,
        &saved.inventory_sha256,
        &target
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("prepared destination"));
    assert!(target.objects.lock().unwrap().is_empty());

    let junk = ScriptedStore {
        fail_create: false,
        generation: 0,
        size_override: None,
        objects: std::sync::Mutex::new(std::collections::BTreeMap::from([(
            "sealed/attempts/example/inventory.json".into(),
            (0, b"not-json".to_vec()),
        )])),
    };
    assert!(
        super::read_seal(&junk, &config, "attempts/example/inventory.json", None)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("invalid sealed inventory")
    );

    let mut missing = object_config();
    missing.credentials_file = "/no/such/sealed-source-credentials.json".into();
    assert!(connect(&missing).await.is_err());
    missing.credentials_file = PathBuf::from("relative.json");
    assert!(connect(&missing).await.is_err());
}

#[tokio::test]
async fn a_request_captures_once_and_delivers_each_destination() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let mut config = configured();
        config.source_identity_sha256 = super::super::source_identity(pg.pool()).await.unwrap();
        let mut request = crate::write_only::operations::Request {
            capture_id: None,
            delivery_attempt: 0,
            config_sha256: config.digest().unwrap(),
            config,
            reuse_local: None,
        };
        let source = Memory::default();
        let memory = Arc::new(crate::write_only::tests::CreateOnly::default());
        let target = Arc::clone(&memory);
        let accept = move |bucket: String| -> futures::future::BoxFuture<'static, _> {
            assert_eq!(bucket, "example-independent-one");
            let target: Arc<dyn StorageService> = target.clone();
            Box::pin(async move { Ok(target) })
        };
        let unnamed = deliver(&request, &source, &accept).await.unwrap_err();
        assert!(unnamed.to_string().contains("explicit capture identity"));
        assert!(source.objects.lock().unwrap().is_empty());

        request.capture_id = Some("sample-request".into());
        let report = deliver(&request, &source, &accept).await.unwrap();
        assert!(report.all_destinations_acknowledged);
        assert!(!report.catalog_promoted);
        assert_eq!(report.config_sha256, request.config_sha256);
        let (stored, sent) = (
            source.objects.lock().unwrap().len(),
            memory.objects.lock().unwrap().len(),
        );
        // A retry of the same request reads its own receipts and sends nothing again.
        let again = deliver(&request, &source, &accept).await.unwrap();
        assert!(again.all_destinations_acknowledged);
        assert_eq!(again.local.inventory_sha256, report.local.inventory_sha256);
        assert_eq!(source.objects.lock().unwrap().len(), stored);
        assert_eq!(memory.objects.lock().unwrap().len(), sent);
    })
    .await;
}

#[tokio::test]
async fn the_source_bucket_answers_absence_and_refuses_an_unreadable_or_repeated_object() {
    use crate::write_only::operations::tests::{FakeBucket, FAKE_GENERATION};
    let state = FakeBucket {
        objects: std::collections::BTreeMap::from([(
            "sealed/sample".to_string(),
            b"data".to_vec(),
        )]),
        ..FakeBucket::default()
    };
    let origin = FakeBucket::serve(Arc::new(std::sync::Mutex::new(state))).await;
    let source = Gcs(FakeBucket::storage(&origin, "example-sealed-source").await);
    let found = source
        .read("sealed/sample", None, 4)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.object.bytes, b"data");
    assert_eq!(found.generation, FAKE_GENERATION);
    assert!(source
        .read("sealed/absent", None, 4)
        .await
        .unwrap()
        .is_none());
    let oversized = source.read("sealed/sample", None, 3).await.unwrap_err();
    assert!(oversized.to_string().contains("read unavailable"));
    let refused = source.create("sealed/sample", b"data", "text/plain").await;
    assert!(refused.unwrap_err().to_string().contains("unconfirmed"));

    // A credential file reaches the source bucket; the pod's metadata identity is refused
    // when no metadata server answers.
    let private = tempfile::tempdir().unwrap();
    let subject = private.path().join("subject");
    std::fs::write(&subject, "synthetic").unwrap();
    let mut config = object_config();
    config.credentials_file = private.path().join("source.json");
    let external = serde_json::json!({
        "type": "external_account", "audience": "synthetic",
        "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
        "token_url": format!("{origin}/exchange"),
        "credential_source": {"file": subject, "format": {"type": "text"}},
    });
    std::fs::write(&config.credentials_file, external.to_string()).unwrap();
    assert!(connect(&config).await.is_ok());
    // A request that names no capture reaches its source and is refused before any read.
    let mut sealed = configured();
    sealed.object_store = Some(config.clone());
    let request = crate::write_only::operations::Request {
        capture_id: None,
        delivery_attempt: 0,
        config_sha256: sealed.digest().unwrap(),
        config: sealed,
        reuse_local: None,
    };
    let target = |_: String| -> futures::future::BoxFuture<'static, _> {
        Box::pin(async { anyhow::bail!("no destination is opened") })
    };
    let refused = super::execute(&request, &target).await.unwrap_err();
    assert!(
        refused.to_string().contains("explicit capture identity"),
        "{refused}"
    );
    config.authentication = Authentication::GkeMetadata;
    config.credentials_file = PathBuf::new();
    std::env::set_var("GCE_METADATA_HOST", "127.0.0.1:1");
    let refused = connect(&config).await;
    std::env::remove_var("GCE_METADATA_HOST");
    assert!(refused.is_err());
}
