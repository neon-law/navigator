//! Read/control-plane identity, run separately from the backup writer.
use std::collections::BTreeSet;

use anyhow::{ensure, Context, Result};
use cloud::StorageService as _;
use futures::TryStreamExt as _;
use serde::{Deserialize, Serialize};

use super::{Config, LocalReceipt};
use crate::write_only::Inventory;

#[derive(Debug, Serialize, Deserialize)]
pub struct QueryCount {
    pub metadata_uri: String,
    pub rows: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Verification {
    pub inventory_uri: String,
    pub inventory_sha256: String,
    pub objects: usize,
    pub query_counts: Vec<QueryCount>,
    /// Project/UBLA/locked retention checked by the verifier, not by the writer.
    pub bucket_policy_checked: bool,
    /// Effective inherited IAM and writer credential-denial acceptance is separate.
    pub writer_authorization_review_required: bool,
    /// This operation reads and verifies only. It never promotes a catalog.
    pub catalog_promoted: bool,
    pub restore_scope: RestoreScope,
    pub payloads: PayloadCoverage,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PayloadCoverage {
    pub copied: usize,
    pub referenced: usize,
    pub references_exhaustive: bool,
    pub missing_recovery_dependencies: Vec<String>,
}

impl From<&crate::write_only::payloads::Dependencies> for PayloadCoverage {
    fn from(value: &crate::write_only::payloads::Dependencies) -> Self {
        Self {
            copied: value.copied_external_payloads.len(),
            referenced: value.referenced.len(),
            references_exhaustive: value.references_exhaustive,
            missing_recovery_dependencies: value.missing.clone(),
        }
    }
}

/// A read-only scope inventory, not authorization to restore or activate a target.
#[derive(Debug, Serialize, Deserialize)]
pub struct RestoreScope {
    pub capture_kind: String,
    pub source_identity_sha256: Option<String>,
    pub forgejo_identity_sha256: Option<String>,
    pub cutoff_at: String,
    pub snapshot: String,
    /// Exact captured schemas, relation coverage, per-database cutoffs and repair obligations.
    pub paired_manifest: Option<serde_json::Value>,
    pub target_writes_authorized: bool,
    pub activation_accepted: bool,
    pub provider_effect_recovery_accepted: bool,
}

fn restore_scope(inventory: &Inventory) -> Result<RestoreScope> {
    Ok(RestoreScope {
        capture_kind: if inventory.paired.is_some() {
            "paired_relational"
        } else {
            "registered_navigator"
        }
        .into(),
        source_identity_sha256: inventory.source_identity_sha256.clone(),
        forgejo_identity_sha256: inventory.forgejo_identity_sha256.clone(),
        cutoff_at: inventory.cutoff_at.to_string(),
        snapshot: inventory.snapshot.clone(),
        paired_manifest: inventory
            .paired
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?,
        target_writes_authorized: false,
        activation_accepted: false,
        provider_effect_recovery_accepted: false,
    })
}

async fn queries(io: iceberg::io::FileIO, inventory: &Inventory) -> Result<Vec<QueryCount>> {
    let mut counts = Vec::new();
    for metadata in &inventory.metadata {
        let table = iceberg::table::StaticTable::from_metadata_file(
            metadata,
            iceberg::TableIdent::from_strs(["backup", "verification"])?,
            io.clone(),
        )
        .await?;
        let tasks = table.scan().build()?.plan_files().await?;
        let batches: Vec<_> = table
            .reader_builder()
            .build()
            .read(tasks)?
            .stream()
            .try_collect()
            .await?;
        counts.push(QueryCount {
            metadata_uri: metadata.clone(),
            rows: batches.into_iter().map(|batch| batch.num_rows()).sum(),
        });
    }
    if let Some(paired) = &inventory.paired {
        ensure!(
            !paired.cross_database_atomic && paired.databases.len() == 2,
            "invalid paired coverage claim"
        );
        for database in &paired.databases {
            ensure!(
                database.tables.len() == database.iceberg_metadata_keys.len(),
                "incomplete per-table metadata closure"
            );
            for (table, metadata) in database.tables.iter().zip(&database.iceberg_metadata_keys) {
                let count = counts
                    .iter()
                    .find(|count| count.metadata_uri.ends_with(&format!("/{metadata}")))
                    .context("paired Iceberg table is missing")?;
                ensure!(
                    count.rows == table.rows,
                    "Iceberg query row count differs from captured relation"
                );
                let object = inventory
                    .objects
                    .iter()
                    .find(|object| object.key == table.key)
                    .context("paired Parquet object is missing")?;
                ensure!(
                    object.bytes == table.bytes && object.sha256 == table.sha256,
                    "paired relation digest differs from sealed object"
                );
            }
        }
    }
    Ok(counts)
}

pub async fn local(
    receipt: &LocalReceipt,
    config: &Config,
) -> std::result::Result<Verification, crate::write_only::Error> {
    let result: anyhow::Result<_> = async {
        let bundle = super::open_local(receipt, &config.local_root).await?;
        super::validate_sources(&bundle.inventory, config)?;
        ensure!(
            bundle.root == format!("file://{}", receipt.root.display()),
            "not a raw readable local backup"
        );
        from_bundle(bundle, receipt).await
    }
    .await;
    result.map_err(|_| crate::write_only::Error::Verification)
}

pub(super) async fn from_store(
    store: &dyn super::object_store::Store,
    config: &Config,
    receipt: &LocalReceipt,
) -> Result<Verification> {
    from_bundle(
        super::object_store::open(store, config, receipt).await?,
        receipt,
    )
    .await
}

/// Query an exact sealed source generation; no destination credential is used.
pub async fn sealed(
    receipt: &LocalReceipt,
    config: &Config,
) -> std::result::Result<Verification, crate::write_only::Error> {
    if let Some(object) = &config.object_store {
        let result: Result<_> = async {
            let store = super::object_store::connect(object).await?;
            from_store(store.as_ref(), config, receipt).await
        }
        .await;
        result.map_err(|_| crate::write_only::Error::Verification)
    } else {
        local(receipt, config).await
    }
}

pub(crate) async fn from_bundle(
    bundle: super::Bundle,
    receipt: &LocalReceipt,
) -> Result<Verification> {
    // Query the exact validated bytes, not a second mutable filesystem read.
    let io = iceberg::io::FileIO::new_with_memory();
    for (key, bytes, _) in &bundle.files {
        io.new_output(format!("{}/{}", bundle.root, key))?
            .write(bytes.clone().into())
            .await?;
    }
    Ok(Verification {
        inventory_uri: format!("{}/{}", bundle.root, bundle.descriptor),
        inventory_sha256: receipt.inventory_sha256.clone(),
        objects: bundle.files.len(),
        query_counts: queries(io, &bundle.inventory).await?,
        bucket_policy_checked: false,
        writer_authorization_review_required: true,
        catalog_promoted: false,
        payloads: (&bundle.inventory.dependencies).into(),
        restore_scope: restore_scope(&bundle.inventory)?,
    })
}

fn integer(value: &serde_json::Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn policy(value: &serde_json::Value, destination: &super::Destination) -> Result<()> {
    ensure!(
        value["location"]
            .as_str()
            .is_some_and(|location| location.eq_ignore_ascii_case(&destination.location)),
        "wrong destination location"
    );
    ensure!(
        integer(&value["projectNumber"]) == Some(destination.project_number),
        "wrong destination project"
    );
    ensure!(
        value["iamConfiguration"]["uniformBucketLevelAccess"]["enabled"] == true,
        "archive destination requires uniform bucket-level access"
    );
    ensure!(
        value["iamConfiguration"]["publicAccessPrevention"] == "enforced",
        "archive destination requires public access prevention"
    );
    ensure!(
        value["retentionPolicy"]["isLocked"] == true
            && integer(&value["retentionPolicy"]["retentionPeriod"])
                .is_some_and(|seconds| seconds >= destination.minimum_retention_seconds),
        "archive destination retention is not locked to the required duration"
    );
    Ok(())
}

/// Uses this process's separate verifier ADC. No writer handle is accepted here.
/// The recorded inventory generation and SHA bind the exact acknowledgement/local intent.
pub async fn cloud(
    config: &Config,
    destination: usize,
    inventory_key: &str,
    generation: Option<u64>,
    inventory_sha256: &str,
    source_inventory_sha256: &str,
) -> std::result::Result<Verification, crate::write_only::Error> {
    let result: anyhow::Result<_> = async {
        config.validate()?;
        ensure!(
            super::safe_key(inventory_key) && generation != Some(0),
            "invalid exact inventory receipt"
        );
        let target = config
            .destinations
            .get(destination)
            .context("unknown destination")?;
        let storage = cloud::GcsStorage::archive_from_adc(target.bucket.clone()).await?;
        let expected = Expected {
            inventory_key,
            generation,
            inventory_sha256,
            source_inventory_sha256,
        };
        read_destination(&storage, config, target, &expected).await
    }
    .await;
    result.map_err(|_| crate::write_only::Error::Verification)
}

/// The exact acknowledged attempt the caller recorded for a destination.
struct Expected<'a> {
    inventory_key: &'a str,
    generation: Option<u64>,
    inventory_sha256: &'a str,
    source_inventory_sha256: &'a str,
}

async fn read_destination(
    storage: &cloud::GcsStorage,
    config: &Config,
    target: &super::Destination,
    expected: &Expected<'_>,
) -> Result<Verification> {
    let inventory_key = expected.inventory_key;
    policy(&storage.archive_policy_for_verifier().await?, target)?;
    let generation = match expected.generation {
        Some(generation) => generation,
        None => {
            storage
                .archive_generation_for_verifier(inventory_key)
                .await?
        }
    };
    let descriptor = storage.get_generation(inventory_key, generation).await?;
    ensure!(
        crate::postgres::sha256_hex(&descriptor.object.bytes) == expected.inventory_sha256,
        "destination inventory differs from sealed local intent"
    );
    let inventory: Inventory = serde_json::from_slice(&descriptor.object.bytes)?;
    super::validate_sources(&inventory, config)?;
    ensure!(
        inventory.local_generation_sha256.as_deref() == Some(expected.source_inventory_sha256),
        "remote attempt belongs to a different local generation"
    );
    ensure!(
        inventory.format_version == 1 && !inventory.metadata.is_empty(),
        "unsupported or empty archive inventory"
    );
    let attempt = inventory_key
        .strip_suffix("/inventory.json")
        .context("invalid inventory key")?;
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    let root = format!("gs://{}", target.bucket);
    for entry in &inventory.objects {
        ensure!(
            super::safe_key(&entry.key)
                && entry.key.starts_with(&format!("{attempt}/"))
                && seen.insert(&entry.key),
            "foreign or duplicate archive object"
        );
        let object = storage.get(&entry.key).await?;
        ensure!(
            object.bytes.len() == entry.bytes
                && crate::postgres::sha256_hex(&object.bytes) == entry.sha256,
            "destination archive object integrity mismatch"
        );
        files.push((entry.key.clone(), object.bytes, "application/octet-stream"));
    }
    for metadata in &inventory.metadata {
        let key = metadata
            .strip_prefix(&format!("{root}/"))
            .context("foreign metadata location")?;
        ensure!(
            seen.contains(&key.to_owned()),
            "metadata is outside the verified closure"
        );
    }
    // Pure metadata + Avro + Parquet validation precedes ANY StaticTable scan.
    super::super::closure::validate(&inventory, &root, inventory_key, &files)?;
    let io = iceberg::io::FileIO::new_with_memory();
    for (key, bytes, _) in files {
        io.new_output(format!("{root}/{key}"))?
            .write(bytes.into())
            .await?;
    }
    let query_counts = queries(io, &inventory).await?;
    // Recheck the control-plane state after reading the complete closure.
    policy(&storage.archive_policy_for_verifier().await?, target)?;
    Ok(Verification {
        inventory_uri: format!("{root}/{inventory_key}"),
        inventory_sha256: expected.inventory_sha256.to_owned(),
        objects: inventory.objects.len(),
        query_counts,
        bucket_policy_checked: true,
        writer_authorization_review_required: true,
        catalog_promoted: false,
        payloads: (&inventory.dependencies).into(),
        restore_scope: restore_scope(&inventory)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A credential whose token endpoint is a local listener answering once.
    fn synthetic_credential() -> (tempfile::NamedTempFile, std::sync::mpsc::Receiver<()>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let credential = tempfile::NamedTempFile::new().unwrap();
        let identity = serde_json::json!({
            "type": "authorized_user", "client_id": "synthetic-client",
            "client_secret": "synthetic", "refresh_token": "synthetic-refresh",
            "token_uri": format!("http://{}", listener.local_addr().unwrap()),
        });
        std::fs::write(credential.path(), identity.to_string()).unwrap();
        let (answered, exchanged) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [0; 4]).unwrap();
            let body = r#"{"access_token":"synthetic","token_type":"Bearer","expires_in":3600}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let _ = stream.read_to_end(&mut Vec::new());
            answered.send(()).unwrap();
        });
        (credential, exchanged)
    }

    fn destination() -> super::super::Destination {
        super::super::Destination {
            project_number: 11,
            bucket: "example-backup-one".into(),
            location: "us-west4".into(),
            minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
        }
    }

    fn locked_policy() -> serde_json::Value {
        serde_json::json!({
            "projectNumber": 11,
            "location": "us-west4",
            "iamConfiguration": {
                "uniformBucketLevelAccess": {"enabled": true},
                "publicAccessPrevention": "enforced"
            },
            "retentionPolicy": {
                "isLocked": true,
                "retentionPeriod": cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS
            }
        })
    }

    fn empty_inventory() -> Inventory {
        Inventory {
            format_version: 1,
            cutoff_at: chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, 2, 0, 0, 0)
                .unwrap(),
            snapshot: "synthetic-snapshot".into(),
            source_identity_sha256: Some("ab".repeat(32)),
            forgejo_identity_sha256: None,
            local_generation_sha256: None,
            server_version: "synthetic".into(),
            objects: vec![],
            metadata: vec![],
            paired: None,
            dependencies: crate::write_only::payloads::Dependencies::required(),
        }
    }

    #[test]
    fn policy_accepts_numeric_retention_and_refuses_location_and_public_access() {
        let destination = destination();
        policy(&locked_policy(), &destination).unwrap();
        assert_eq!(integer(&serde_json::json!(11)), Some(11));
        assert_eq!(integer(&serde_json::json!("11")), Some(11));
        assert_eq!(integer(&serde_json::json!("no")), None);
        assert_eq!(integer(&serde_json::json!(null)), None);
        assert_eq!(integer(&serde_json::json!(-1)), None);

        let mut wrong_location = locked_policy();
        wrong_location["location"] = serde_json::json!("europe-west1");
        assert!(policy(&wrong_location, &destination)
            .unwrap_err()
            .to_string()
            .contains("location"));
        let mut public = locked_policy();
        public["iamConfiguration"]["publicAccessPrevention"] = serde_json::json!("inherited");
        assert!(policy(&public, &destination)
            .unwrap_err()
            .to_string()
            .contains("public access prevention"));
        let mut unlocked = locked_policy();
        unlocked["retentionPolicy"]["retentionPeriod"] = serde_json::json!(1);
        assert!(policy(&unlocked, &destination)
            .unwrap_err()
            .to_string()
            .contains("retention"));
    }

    #[test]
    fn restore_scope_names_the_capture_and_refuses_activation() {
        let mut inventory = empty_inventory();
        let registered = restore_scope(&inventory).unwrap();
        assert_eq!(registered.capture_kind, "registered_navigator");
        assert!(!registered.target_writes_authorized);
        assert!(!registered.activation_accepted);
        assert!(!registered.provider_effect_recovery_accepted);
        assert!(registered.paired_manifest.is_none());
        inventory.paired = Some(crate::coverage::PairedManifest {
            format_version: 1,
            generation: uuid::Uuid::nil(),
            databases: vec![],
            cross_database_atomic: false,
        });
        let paired = restore_scope(&inventory).unwrap();
        assert_eq!(paired.capture_kind, "paired_relational");
        assert!(paired.paired_manifest.is_some());
    }

    #[tokio::test]
    async fn queries_return_no_counts_for_an_empty_manifest_list() {
        let io = iceberg::io::FileIO::new_with_memory();
        assert!(queries(io, &empty_inventory()).await.unwrap().is_empty());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn local_verification_reads_the_sealed_rows_and_refuses_a_changed_copy() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let storage = tempfile::tempdir().unwrap();
            let root = storage.path().canonicalize().unwrap();
            let mut config = super::super::Config {
                format_version: 1,
                object_store: None,
                local_root: root.clone(),
                source_project_number: None,
                source_identity_sha256: super::super::source_identity(pg.pool()).await.unwrap(),
                capture: super::super::CaptureScope::RegisteredNavigator,
                destinations: vec![destination()],
            };
            let receipt = super::super::prepare(Some(&pg), &config, None)
                .await
                .unwrap();
            let verified = local(&receipt, &config).await.unwrap();
            assert_eq!(verified.inventory_sha256, receipt.inventory_sha256);
            assert!(!verified.bucket_policy_checked);
            assert!(!verified.catalog_promoted);
            assert!(verified.writer_authorization_review_required);
            assert_eq!(verified.query_counts.len(), receipt.tables);
            assert_eq!(verified.restore_scope.capture_kind, "registered_navigator");
            assert!(!verified.restore_scope.target_writes_authorized);
            assert_eq!(verified.payloads.copied, 0);
            let sealed_view = sealed(&receipt, &config).await.unwrap();
            assert_eq!(sealed_view.inventory_sha256, verified.inventory_sha256);

            let bundle = super::super::open_local(&receipt, &root).await.unwrap();
            let sample = &verified.query_counts[0];
            let relative = sample
                .metadata_uri
                .strip_prefix(&format!("{}/", bundle.root))
                .unwrap();
            let table_prefix = relative.trim_end_matches("/metadata/v1.metadata.json");
            let parquet_key = format!("{table_prefix}/data/snapshot.parquet");
            let object = bundle
                .inventory
                .objects
                .iter()
                .find(|object| object.key == parquet_key)
                .unwrap();
            let entry = crate::postgres::PostgresTableEntry {
                table: "public.probe".into(),
                rows: sample.rows,
                bytes: object.bytes,
                key: parquet_key,
                sha256: object.sha256.clone(),
            };
            let metadata = relative.to_owned();
            let database =
                |name: &str, physical: &str, sha: String| crate::coverage::DatabaseManifest {
                    database: name.into(),
                    database_name: physical.into(),
                    cutoff_at: bundle.inventory.cutoff_at,
                    snapshot: bundle.inventory.snapshot.clone(),
                    server_version: bundle.inventory.server_version.clone(),
                    extensions: vec![],
                    column_schema_sha256: "ab".repeat(32),
                    coverage: crate::coverage::CoverageManifest { relations: vec![] },
                    tables: vec![crate::postgres::PostgresTableEntry {
                        sha256: sha,
                        ..entry.clone()
                    }],
                    non_mvcc_relations: vec![],
                    iceberg_metadata_keys: vec![metadata.clone()],
                    schemas: vec![],
                    recovery_plan: None,
                };
            let mut paired_bundle = super::super::open_local(&receipt, &root).await.unwrap();
            paired_bundle.inventory.paired = Some(crate::coverage::PairedManifest {
                format_version: 1,
                generation: uuid::Uuid::nil(),
                databases: vec![
                    database("navigator", "navigator-physical", entry.sha256.clone()),
                    database("forgejo", "forgejo-physical", entry.sha256.clone()),
                ],
                cross_database_atomic: false,
            });
            let paired = from_bundle(paired_bundle, &receipt).await.unwrap();
            assert_eq!(paired.restore_scope.capture_kind, "paired_relational");
            assert!(paired.restore_scope.paired_manifest.is_some());
            assert!(!paired.restore_scope.activation_accepted);

            let mut mismatched = super::super::open_local(&receipt, &root).await.unwrap();
            mismatched.inventory.paired = Some(crate::coverage::PairedManifest {
                format_version: 1,
                generation: uuid::Uuid::nil(),
                databases: vec![
                    database("navigator", "navigator-physical", entry.sha256.clone()),
                    database("forgejo", "forgejo-physical", "cd".repeat(32)),
                ],
                cross_database_atomic: false,
            });
            assert!(from_bundle(mismatched, &receipt)
                .await
                .unwrap_err()
                .to_string()
                .contains("digest differs"));

            let mut atomic = super::super::open_local(&receipt, &root).await.unwrap();
            atomic.inventory.paired = Some(crate::coverage::PairedManifest {
                format_version: 1,
                generation: uuid::Uuid::nil(),
                databases: vec![],
                cross_database_atomic: true,
            });
            assert!(from_bundle(atomic, &receipt)
                .await
                .unwrap_err()
                .to_string()
                .contains("invalid paired"));

            let parquet = root.join(&entry.key);
            let bytes = tokio::fs::read(&parquet).await.unwrap();
            tokio::fs::write(&parquet, b"synthetic corruption")
                .await
                .unwrap();
            let err = local(&receipt, &config).await.unwrap_err();
            assert_eq!(err.to_string(), "archive verification refused");
            tokio::fs::write(&parquet, bytes).await.unwrap();

            config.local_root = std::path::PathBuf::from("/no/such/private-archive");
            assert!(matches!(
                local(&receipt, &config).await,
                Err(crate::write_only::Error::Verification)
            ));
            config.local_root = root;
            config.object_store = Some(super::super::object_store::Config {
                bucket: "example-sealed-source".into(),
                prefix: "sealed".into(),
                authentication: super::super::object_store::Authentication::CredentialsFile,
                credentials_file: "/no/such/sealed-source-credentials.json".into(),
                max_generation_bytes: 1024,
                max_object_bytes: 1024,
                max_objects: 8192,
                max_rows_per_table: 100,
            });
            config.format_version = 2;
            config.local_root = std::path::PathBuf::new();
            assert!(matches!(
                sealed(&receipt, &config).await,
                Err(crate::write_only::Error::Verification)
            ));
            // With a usable credential, a filesystem receipt still never opens
            // the object store.
            let (credential, exchanged) = synthetic_credential();
            let object = config.object_store.as_mut().unwrap();
            object.credentials_file = credential.path().canonicalize().unwrap();
            assert!(matches!(
                sealed(&receipt, &config).await,
                Err(crate::write_only::Error::Verification)
            ));
            exchanged
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap();
            assert!(matches!(
                cloud(
                    &config,
                    9,
                    "attempts/example/inventory.json",
                    Some(1),
                    &"ab".repeat(32),
                    &"cd".repeat(32),
                )
                .await,
                Err(crate::write_only::Error::Verification)
            ));
            assert!(matches!(
                cloud(
                    &config,
                    0,
                    "../outside",
                    Some(0),
                    &"ab".repeat(32),
                    &"cd".repeat(32),
                )
                .await,
                Err(crate::write_only::Error::Verification)
            ));
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One uploaded attempt is verified, then altered in each way.
    async fn a_destination_verifies_only_the_exact_uploaded_attempt() {
        use super::super::tests::{FakeBucket, FAKE_GENERATION};
        use std::sync::{Arc, Mutex};
        type Alter = fn(&mut serde_json::Value);
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let local_storage = tempfile::tempdir().unwrap();
            let root = local_storage.path().canonicalize().unwrap();
            let config = super::super::Config {
                format_version: 1,
                object_store: None,
                local_root: root.clone(),
                source_project_number: None,
                source_identity_sha256: super::super::source_identity(pg.pool()).await.unwrap(),
                capture: super::super::CaptureScope::RegisteredNavigator,
                destinations: vec![destination()],
            };
            let source = super::super::prepare(Some(&pg), &config, None)
                .await
                .unwrap();
            let prepared = super::super::prepare_destination(&source, &config, 0)
                .await
                .unwrap();
            let bundle = super::super::open_local(&prepared, &root).await.unwrap();
            let mut locked = locked_policy();
            for (field, value) in [
                ("id", "example-backup-one"),
                ("name", "example-backup-one"),
                ("metageneration", "1"),
                ("locationType", "region"),
                ("storageClass", "STANDARD"),
                ("etag", "CAE="),
            ] {
                locked[field] = value.into();
            }
            // The JSON API sends 64-bit integers as strings.
            locked["projectNumber"] = "11".into();
            locked["retentionPolicy"]["retentionPeriod"] =
                cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS
                    .to_string()
                    .into();
            let mut objects: std::collections::BTreeMap<String, Vec<u8>> = bundle
                .files
                .iter()
                .map(|(key, bytes, _)| (key.clone(), bytes.clone()))
                .collect();
            let key = prepared.inventory_key.clone();
            let descriptor = serde_json::to_vec(&bundle.inventory).unwrap();
            objects.insert(key.clone(), descriptor.clone());
            let bucket = Arc::new(Mutex::new(FakeBucket {
                objects: objects.clone(),
                policies: vec![locked.clone()],
            }));
            let origin = FakeBucket::serve(bucket.clone()).await;
            let storage = FakeBucket::storage(&origin, "example-backup-one").await;
            let target = destination();
            let check = |key: String, sha: String, source: String, generation| {
                let (storage, config, target) = (&storage, &config, &target);
                async move {
                    let expected = Expected {
                        inventory_key: &key,
                        generation,
                        inventory_sha256: &sha,
                        source_inventory_sha256: &source,
                    };
                    read_destination(storage, config, target, &expected).await
                }
            };
            let sha = prepared.inventory_sha256.clone();
            let from = source.inventory_sha256.clone();
            for generation in [None, Some(FAKE_GENERATION)] {
                let verified = check(key.clone(), sha.clone(), from.clone(), generation)
                    .await
                    .unwrap();
                assert!(verified.bucket_policy_checked);
                assert!(!verified.catalog_promoted);
                assert_eq!(verified.objects, bundle.files.len());
                assert_eq!(verified.query_counts.len(), source.tables);
                assert!(verified
                    .inventory_uri
                    .starts_with("gs://example-backup-one/"));
            }
            let refusal = |outcome: Result<Verification>| outcome.unwrap_err().to_string();
            let other = "cd".repeat(32);
            let wrong = check(key.clone(), other.clone(), from.clone(), None).await;
            assert!(refusal(wrong).contains("differs from sealed local intent"));
            let wrong = check(key.clone(), sha.clone(), other, None).await;
            assert!(refusal(wrong).contains("different local generation"));

            // A retention lock lost while the objects were read is refused too.
            let mut unlocked = locked.clone();
            unlocked["retentionPolicy"]["isLocked"] = false.into();
            bucket.lock().unwrap().policies = vec![locked.clone(), unlocked];
            let wrong = check(key.clone(), sha.clone(), from.clone(), None).await;
            assert!(refusal(wrong).contains("not locked"));
            bucket.lock().unwrap().policies = vec![locked];

            let changed = bundle.files[0].0.clone();
            bucket
                .lock()
                .unwrap()
                .objects
                .insert(changed, b"synthetic corruption".to_vec());
            let wrong = check(key.clone(), sha.clone(), from.clone(), None).await;
            assert!(refusal(wrong).contains("integrity mismatch"));
            bucket.lock().unwrap().objects = objects;

            let alter: [(&str, Alter); 4] = [
                ("unsupported or empty", |value| {
                    value["metadata"] = serde_json::json!([]);
                }),
                ("foreign or duplicate", |value| {
                    value["objects"][0]["key"] = "attempts/other/data".into();
                }),
                ("foreign metadata location", |value| {
                    value["metadata"][0] = "gs://example-other/v1.metadata.json".into();
                }),
                ("outside the verified closure", |value| {
                    value["metadata"][0] = "gs://example-backup-one/v1.metadata.json".into();
                }),
            ];
            for (reason, edit) in alter {
                let mut value: serde_json::Value = serde_json::from_slice(&descriptor).unwrap();
                edit(&mut value);
                let bytes = serde_json::to_vec(&value).unwrap();
                let sha = crate::postgres::sha256_hex(&bytes);
                bucket.lock().unwrap().objects.insert(key.clone(), bytes);
                let wrong = check(key.clone(), sha, from.clone(), None).await;
                assert!(refusal(wrong).contains(reason));
            }
            let renamed = "attempts/sample/listing.json".to_string();
            bucket
                .lock()
                .unwrap()
                .objects
                .insert(renamed.clone(), descriptor.clone());
            let wrong = check(renamed, sha, from, None).await;
            assert!(refusal(wrong).contains("invalid inventory key"));
        })
        .await;
    }
}
