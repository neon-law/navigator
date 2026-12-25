use super::*;

fn config(root: &Path) -> Config {
    Config {
        format_version: 1,
        object_store: None,
        local_root: root.to_owned(),
        source_project_number: None,
        source_identity_sha256: "ab".repeat(32),
        capture: CaptureScope::RegisteredNavigator,
        destinations: vec![Destination {
            project_number: 11,
            bucket: "example-backup-one".into(),
            location: "us-west4".into(),
            minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
        }],
    }
}

#[test]
fn config_cannot_retarget_a_journaled_request_or_lower_existing_locked_retention() {
    let mut request = Request {
        capture_id: None,
        delivery_attempt: 0,
        config: config(Path::new("/synthetic-private-archive")),
        config_sha256: String::new(),
        reuse_local: None,
    };
    request.config_sha256 = request.config.digest().unwrap();
    request.validate().unwrap();
    request.config.destinations[0].bucket = "different-example-bucket".into();
    assert!(request.validate().is_err());
    request.config.destinations[0].minimum_retention_seconds = 1;
    assert!(request.config.validate().is_err());
    let config = config(Path::new("/synthetic-private-archive"));
    let plan = provisioning_plan(
        &config,
        "serviceAccount:example-writer@example.iam.gserviceaccount.com",
        "serviceAccount:example-verifier@example.iam.gserviceaccount.com",
    )
    .unwrap();
    assert_eq!(
        plan["destinations"][0]["writer_binding"]["role"],
        "roles/storage.objectCreator"
    );
    assert_eq!(
        plan["destinations"][0]["bucket"]["iamConfiguration"]["uniformBucketLevelAccess"]
            ["enabled"],
        true
    );
    assert_eq!(plan["destinations"][0]["automatic_apply"], false);
}

#[test]
fn verifier_refuses_wrong_project_unlocked_short_retention_and_nonuniform_access() {
    let destination = &config(Path::new("/synthetic-private-archive")).destinations[0];
    let policy = serde_json::json!({"projectNumber":"11","location":"US-WEST4","iamConfiguration":{
        "uniformBucketLevelAccess":{"enabled":true},"publicAccessPrevention":"enforced"},
        "retentionPolicy":{"isLocked":true,"retentionPeriod":destination.minimum_retention_seconds.to_string()}});
    verify::policy(&policy, destination).unwrap();
    for (pointer, value) in [
        ("/projectNumber", serde_json::json!("12")),
        (
            "/iamConfiguration/uniformBucketLevelAccess/enabled",
            serde_json::json!(false),
        ),
        ("/retentionPolicy/isLocked", serde_json::json!(false)),
        ("/retentionPolicy/retentionPeriod", serde_json::json!("1")),
    ] {
        let mut changed = policy.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(verify::policy(&changed, destination).is_err());
    }
}

#[tokio::test]
async fn closed_source_reuses_only_sealed_local_rows_and_never_recaptures_missing_or_changed_copy()
{
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let storage = tempfile::tempdir().unwrap();
        let root = storage.path().canonicalize().unwrap();
        let mut config = config(&root);
        config.source_identity_sha256 = source_identity(pg.pool()).await.unwrap();
        let receipt = prepare(Some(&pg), &config, None).await.unwrap();
        pg.pool().close().await;
        assert_eq!(
            prepare(None, &config, Some(&receipt))
                .await
                .unwrap()
                .inventory_sha256,
            receipt.inventory_sha256
        );
        let prepared = prepare_destination(&receipt, &config, 0).await.unwrap();
        // A used marker refuses before GCS construction, with no ADC/network requirement.
        let marker = prepared
            .root
            .join(format!("{}.started", prepared.inventory_key));
        tokio::fs::write(marker, []).await.unwrap();
        assert!(matches!(
            upload(
                &prepared,
                &config,
                0,
                &receipt.inventory_sha256,
                &adc_target
            )
            .await
            .unwrap(),
            DestinationOutcome::Unconfirmed {
                acknowledged: 0,
                ..
            }
        ));
        let count = std::fs::read_dir(root.join("attempts")).unwrap().count();
        tokio::fs::write(root.join(&receipt.inventory_key), b"synthetic tampering")
            .await
            .unwrap();
        assert!(prepare(Some(&pg), &config, Some(&receipt)).await.is_err());
        assert_eq!(
            std::fs::read_dir(root.join("attempts")).unwrap().count(),
            count
        );
        tokio::fs::remove_file(root.join(&receipt.inventory_key))
            .await
            .unwrap();
        assert!(prepare(Some(&pg), &config, Some(&receipt)).await.is_err());
        assert_eq!(
            std::fs::read_dir(root.join("attempts")).unwrap().count(),
            count
        );
    })
    .await;
}

fn sha(bytes: &[u8]) -> String {
    crate::postgres::sha256_hex(bytes)
}

fn paired_scope(config: &Config) -> Config {
    let mut paired = config.clone();
    paired.capture = CaptureScope::Paired {
        coverage: crate::coverage::ConfiguredCoverage {
            navigator: crate::coverage::CoverageManifest { relations: vec![] },
            forgejo: crate::coverage::CoverageManifest { relations: vec![] },
        },
        forgejo_identity_sha256: "cd".repeat(32),
    };
    paired
}

#[test]
#[allow(clippy::too_many_lines)]
fn configuration_refuses_unbound_roots_identities_locations_and_budgets() {
    let root = Path::new("/synthetic-private-archive");
    let mut relative = config(root);
    relative.local_root = PathBuf::from("relative-archive");
    assert!(relative
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("absolute"));
    assert!(matches!(
        relative.digest(),
        Err(crate::write_only::Error::Configuration)
    ));

    let mut version = config(root);
    version.format_version = 3;
    assert!(version
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("unsupported"));
    version.format_version = 2;
    version.local_root = PathBuf::new();
    assert!(version
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("unsupported"));
    version.object_store = Some(object_store::Config {
        bucket: "example-sealed-source".into(),
        prefix: "sealed".into(),
        authentication: object_store::Authentication::CredentialsFile,
        credentials_file: "/synthetic/source.json".into(),
        max_generation_bytes: 1024,
        max_object_bytes: 1024,
        max_objects: 1,
        max_rows_per_table: 10,
    });
    assert!(version
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("object budget"));
    version.local_root = root.to_owned();
    assert!(version
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("local mount"));

    let mut identity = config(root);
    identity.source_project_number = Some(0);
    assert!(identity
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("source project"));
    identity.source_project_number = None;
    identity.source_identity_sha256 = "AB".repeat(32);
    assert!(identity
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("SHA256"));
    identity.source_identity_sha256 = "ab".repeat(31);
    assert!(identity.validate_inner().is_err());

    let mut forgejo = paired_scope(&config(root));
    if let CaptureScope::Paired {
        forgejo_identity_sha256,
        ..
    } = &mut forgejo.capture
    {
        forgejo_identity_sha256.truncate(8);
    }
    assert!(forgejo
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("Forgejo"));

    let mut crowded = config(root);
    crowded.destinations = (0..5_u64)
        .map(|index| Destination {
            project_number: 20 + index,
            bucket: format!("example-backup-{index}"),
            location: "us-west4".into(),
            minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
        })
        .collect();
    assert!(crowded
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("too many"));

    let mut location = config(root);
    location.destinations[0].location.clear();
    assert!(location
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("location"));
    location.destinations[0].location = "us_west4".into();
    assert!(location.validate_inner().is_err());
    location.destinations[0].location = "a".repeat(64);
    assert!(location.validate_inner().is_err());

    let mut projects = config(root);
    projects.source_project_number = Some(11);
    assert!(projects
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("independent projects"));
    projects.source_project_number = None;
    projects.destinations.push(Destination {
        project_number: 11,
        bucket: "example-backup-two".into(),
        location: "us-west4".into(),
        minimum_retention_seconds: cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
    });
    assert!(projects
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("independent projects"));
    projects.destinations[1].project_number = 12;
    let shared_bucket = projects.destinations[0].bucket.clone();
    projects.destinations[1].bucket = shared_bucket;
    assert!(projects
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("distinct"));

    for bucket in ["Bad", "-ab", "ab-", "a", "has space"] {
        let mut unsafe_bucket = config(root);
        unsafe_bucket.destinations[0].bucket = bucket.into();
        assert!(
            unsafe_bucket.validate_inner().is_err(),
            "bucket {bucket} must be refused"
        );
    }

    let base = config(root);
    assert!(matches!(
        provisioning_plan(
            &base,
            "serviceAccount:writer@example.iam.gserviceaccount.com",
            "serviceAccount:writer@example.iam.gserviceaccount.com",
        ),
        Err(crate::write_only::Error::Configuration)
    ));
    assert!(matches!(
        provisioning_plan(
            &base,
            "user:writer@example.com",
            "serviceAccount:verifier@example.iam.gserviceaccount.com",
        ),
        Err(crate::write_only::Error::Configuration)
    ));

    let mut request = Request {
        capture_id: None,
        delivery_attempt: 4,
        config: base.clone(),
        config_sha256: base.digest().unwrap(),
        reuse_local: None,
    };
    assert!(request
        .validate()
        .unwrap_err()
        .to_string()
        .contains("delivery attempt"));
    request.delivery_attempt = 0;
    request.config_sha256 = "ab".repeat(32);
    assert!(request
        .validate()
        .unwrap_err()
        .to_string()
        .contains("configuration changed"));
}

#[tokio::test]
async fn execute_rejects_a_changed_request_without_opening_a_destination() {
    let mut request = Request {
        capture_id: Some("explicit-capture".into()),
        delivery_attempt: 0,
        config: config(Path::new("/synthetic-private-archive")),
        config_sha256: "ab".repeat(32),
        reuse_local: None,
    };
    assert!(matches!(
        execute(&request).await,
        Err(crate::write_only::Error::Generation)
    ));
    request.config = object_store::tests::configured();
    request
        .config
        .object_store
        .as_mut()
        .unwrap()
        .credentials_file = "/no/such/sealed-source-credentials.json".into();
    request.config.destinations.clear();
    request.config_sha256 = request.config.digest().unwrap();
    assert!(matches!(
        execute(&request).await,
        Err(crate::write_only::Error::Generation)
    ));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn sealed_local_generation_refuses_bad_manifests_checksums_symlinks_and_retargets() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let identity = database_identity(pg.pool()).await.unwrap();
        assert_eq!(identity.len(), 64);
        let storage = tempfile::tempdir().unwrap();
        let root = storage.path().canonicalize().unwrap();
        let mut config = config(&root);
        config.source_identity_sha256 = source_identity(pg.pool()).await.unwrap();
        assert!(prepare(None, &config, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("source PostgreSQL"));
        let mut wrong = config.clone();
        wrong.source_identity_sha256 = "cd".repeat(32);
        assert!(prepare(Some(&pg), &wrong, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("source database identity differs"));
        let capture_error = capture(&pg, &paired_scope(&config))
            .await
            .err()
            .expect("expected error")
            .to_string();
        if std::env::var("NAVIGATOR_ARCHIVE_POSTGRES_USER")
            .ok()
            .is_none_or(|value| value.is_empty())
        {
            assert!(
                capture_error.contains("required archive reader setting is missing"),
                "{capture_error}"
            );
        }
        if std::env::var("NAVIGATOR_ARCHIVE_FORGEJO_USER")
            .ok()
            .is_none_or(|value| value.is_empty())
        {
            assert!(matches!(
                forgejo_source_identity(&pg).await,
                Err(crate::write_only::Error::Source)
            ));
        }

        let mut receipt = prepare(Some(&pg), &config, None).await.unwrap();
        let prepared = prepare_destination(&receipt, &config, 0).await.unwrap();
        assert!(upload(&prepared, &config, 0, &"ab".repeat(32), &adc_target)
            .await
            .unwrap_err()
            .to_string()
            .contains("different sealed local generation"));
        assert!(upload(
            &prepared,
            &config,
            5,
            &receipt.inventory_sha256,
            &adc_target
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("unknown backup destination"));
        let mut retargeted = config.clone();
        retargeted.destinations[0].bucket = "example-backup-two".into();
        assert!(upload(
            &prepared,
            &retargeted,
            0,
            &receipt.inventory_sha256,
            &adc_target
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("prepared destination changed"));
        assert!(prepare_destination(&receipt, &config, 4)
            .await
            .unwrap_err()
            .to_string()
            .contains("unknown backup destination"));

        let mut bare = config.clone();
        bare.destinations.clear();
        let request = Request {
            capture_id: None,
            delivery_attempt: 0,
            config_sha256: bare.digest().unwrap(),
            config: bare,
            reuse_local: Some(receipt.clone()),
        };
        let report = execute(&request).await.unwrap();
        assert!(report.destinations.is_empty());
        assert!(report.all_destinations_acknowledged);
        assert!(!report.catalog_promoted);
        assert_eq!(report.local.inventory_sha256, receipt.inventory_sha256);

        let bundle = open_local(&receipt, &root).await.unwrap();
        let mut companion: Inventory =
            serde_json::from_slice(&serde_json::to_vec(&bundle.inventory).unwrap()).unwrap();
        companion.forgejo_identity_sha256 = Some("cd".repeat(32));
        assert!(validate_sources(&companion, &config)
            .unwrap_err()
            .to_string()
            .contains("unexpected companion source"));
        assert!(validate_sources(&bundle.inventory, &paired_scope(&config))
            .unwrap_err()
            .to_string()
            .contains("scope differs"));

        let inventory_path = root.join(&receipt.inventory_key);
        let original_inventory = tokio::fs::read(&inventory_path).await.unwrap();
        let original_sha = receipt.inventory_sha256.clone();
        let original_tables = receipt.tables;
        let original_rows = receipt.rows;
        let original_cutoff = receipt.cutoff_at;
        let original_root = receipt.root.clone();
        let rewrite = |receipt: &mut LocalReceipt, inventory: &Inventory| {
            let encoded = serde_json::to_vec(inventory).unwrap();
            std::fs::write(&inventory_path, &encoded).unwrap();
            receipt.inventory_sha256 = sha(&encoded);
        };
        let restore_inventory = |receipt: &mut LocalReceipt| {
            std::fs::write(&inventory_path, &original_inventory).unwrap();
            receipt.inventory_sha256.clone_from(&original_sha);
            receipt.tables = original_tables;
            receipt.rows = original_rows;
            receipt.cutoff_at = original_cutoff;
            receipt.root.clone_from(&original_root);
            receipt.inventory_key = bundle.descriptor.clone();
            receipt.object_store = None;
        };

        let mut inventory: Inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.format_version = 9;
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("unknown local inventory format"));
        restore_inventory(&mut receipt);

        receipt.cutoff_at += chrono::TimeDelta::seconds(1);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("cutoff differs"));
        restore_inventory(&mut receipt);
        receipt.tables = 0;
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("row counts differ"));
        restore_inventory(&mut receipt);
        receipt.root = PathBuf::from("/tmp/foreign-archive-root");
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("foreign local archive receipt"));
        restore_inventory(&mut receipt);
        receipt.object_store = Some(object_store::Receipt {
            format_version: 2,
            bucket: "example-sealed-source".into(),
            prefix: "sealed".into(),
            inventory_generation: 1,
        });
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("object-backed receipt"));
        restore_inventory(&mut receipt);

        let alt = "attempts/not-an-inventory-name.json";
        tokio::fs::write(root.join(alt), &original_inventory)
            .await
            .unwrap();
        receipt.inventory_key = alt.into();
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("invalid local inventory key"));
        restore_inventory(&mut receipt);

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.metadata.clear();
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("no Iceberg tables"));
        restore_inventory(&mut receipt);

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.metadata = vec!["https://example.invalid/foreign.json".into()];
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("foreign Iceberg metadata"));
        restore_inventory(&mut receipt);

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.metadata = vec![format!("{}/attempts/not-listed.json", receipt.root_uri)];
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("outside the sealed closure"));
        restore_inventory(&mut receipt);

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.objects.push(inventory.objects[0].clone());
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("invalid or duplicate"));
        restore_inventory(&mut receipt);

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        inventory.objects[0].key = "../outside".into();
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("invalid or duplicate"));
        restore_inventory(&mut receipt);

        let parquet = bundle
            .files
            .iter()
            .find(|(key, _, _)| key.ends_with(".parquet"))
            .unwrap();
        let parquet_path = root.join(&parquet.0);
        let parquet_bytes = tokio::fs::read(&parquet_path).await.unwrap();
        tokio::fs::write(&parquet_path, b"synthetic corruption")
            .await
            .unwrap();
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("object changed"));
        tokio::fs::remove_file(&parquet_path).await.unwrap();
        assert!(open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error")
            .to_string()
            .contains("missing"));
        let moved = parquet_path.with_extension("parquet.real");
        tokio::fs::write(&moved, &parquet_bytes).await.unwrap();
        std::os::unix::fs::symlink(&moved, &parquet_path).unwrap();
        let symlink_error = open_local(&receipt, &root)
            .await
            .err()
            .expect("expected error");
        assert!(
            format!("{symlink_error:#}").contains("symlink"),
            "{symlink_error:#}"
        );
        tokio::fs::remove_file(&parquet_path).await.unwrap();
        tokio::fs::rename(&moved, &parquet_path).await.unwrap();

        inventory = serde_json::from_slice(&original_inventory).unwrap();
        let declared = inventory
            .objects
            .iter_mut()
            .find(|object| object.key == parquet.0)
            .unwrap();
        declared.bytes = 11;
        declared.sha256 = sha(b"not parquet");
        tokio::fs::write(&parquet_path, b"not parquet")
            .await
            .unwrap();
        rewrite(&mut receipt, &inventory);
        assert!(open_local(&receipt, &root).await.is_err());
        tokio::fs::write(&parquet_path, &parquet_bytes)
            .await
            .unwrap();
        restore_inventory(&mut receipt);

        // An object no table refers to is outside the sealed closure.
        inventory = serde_json::from_slice(&original_inventory).unwrap();
        let attempt = receipt
            .inventory_key
            .strip_suffix("/inventory.json")
            .unwrap();
        let stray = format!("{attempt}/stray.json");
        tokio::fs::write(root.join(&stray), b"{}").await.unwrap();
        inventory.objects.push(crate::write_only::ObjectDigest {
            key: stray,
            bytes: 2,
            sha256: sha(b"{}"),
        });
        rewrite(&mut receipt, &inventory);
        let error = open_local(&receipt, &root).await.err().unwrap();
        assert!(error.to_string().contains("unreferenced object"), "{error}");
        restore_inventory(&mut receipt);

        let mut unreadable = open_local(&receipt, &root).await.unwrap();
        let first = unreadable.files.iter_mut();
        let first = first
            .into_iter()
            .find(|(key, _, _)| key.ends_with("/data/snapshot.parquet"));
        first.unwrap().1 = b"not parquet".to_vec();
        assert!(frozen_bundle(unreadable).is_err());
        assert_eq!(
            open_local(&receipt, &root).await.unwrap().descriptor,
            receipt.inventory_key
        );

        pg.pool().close().await;
        assert!(matches!(
            source_identity(pg.pool()).await,
            Err(crate::write_only::Error::Source)
        ));
    })
    .await;
}

/// A footer can claim a row count no archive holds.
#[test]
fn a_negative_row_count_is_refused() {
    use parquet::file::metadata::{
        FileMetaData, ParquetMetaData, ParquetMetaDataWriter, RowGroupMetaData,
    };
    use parquet::schema::types::{SchemaDescriptor, Type};
    let schema = Type::group_type_builder("schema").build().unwrap();
    let schema = Arc::new(SchemaDescriptor::new(Arc::new(schema)));
    let metadata = |rows| {
        let file = FileMetaData::new(1, rows, None, None, Arc::clone(&schema), None);
        let mut bytes = b"PAR1".to_vec();
        let group = RowGroupMetaData::builder(Arc::clone(&schema))
            .set_num_rows(rows)
            .build()
            .unwrap();
        ParquetMetaDataWriter::new(&mut bytes, &ParquetMetaData::new(file, vec![group]))
            .finish()
            .unwrap();
        [(
            "probe.parquet".to_owned(),
            bytes,
            "application/vnd.apache.parquet",
        )]
    };
    assert_eq!(cardinality(&metadata(3)).unwrap(), (1, 3));
    assert!(cardinality(&metadata(-1)).is_err());
}

#[test]
fn a_paired_scope_validates_and_its_coverage_counts_against_the_object_budget() {
    let root = Path::new("/synthetic-private-archive");
    let paired = paired_scope(&config(root));
    paired.validate_inner().unwrap();
    let mut sealed = paired_scope(&object_store::tests::configured());
    sealed.validate_inner().unwrap();
    if let CaptureScope::Paired { coverage, .. } = &mut sealed.capture {
        let rule = crate::coverage::Rule::Export(crate::coverage::Relation {
            schema: "public".into(),
            name: "synthetic".into(),
            kind: crate::coverage::RelationKind::Table,
            accessible: true,
        });
        let budget = sealed.object_store.as_ref().unwrap().max_objects;
        coverage.navigator.relations = vec![rule; budget];
    }
    assert!(sealed
        .validate_inner()
        .unwrap_err()
        .to_string()
        .contains("object budget"));
}

#[tokio::test]
async fn execute_without_destinations_seals_one_generation_and_reuses_it_on_retry() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let storage = tempfile::tempdir().unwrap();
        let root = storage.path().canonicalize().unwrap();
        let mut config = config(&root);
        config.destinations.clear();
        config.source_identity_sha256 = source_identity(pg.pool()).await.unwrap();
        let mut request = Request {
            capture_id: None,
            delivery_attempt: 0,
            config_sha256: config.digest().unwrap(),
            config,
            reuse_local: None,
        };
        let report = execute(&request).await.unwrap();
        assert!(report.destinations.is_empty());
        assert!(report.all_destinations_acknowledged);
        assert!(
            !report.catalog_promoted,
            "transport never promotes a catalog"
        );
        assert_eq!(report.config_sha256, request.config_sha256);
        request.reuse_local = Some(report.local.clone());
        let retried = execute(&request).await.unwrap();
        assert_eq!(
            retried.local.inventory_sha256,
            report.local.inventory_sha256
        );
        assert_eq!(retried.local.rows, report.local.rows);
        request.delivery_attempt = 4;
        assert!(execute(&request).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_paired_capture_reads_only_the_two_databases_the_request_names() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let settings = [
            "NAVIGATOR_ARCHIVE_POSTGRES_USER",
            "NAVIGATOR_ARCHIVE_POSTGRES_PASSWORD",
            "NAVIGATOR_ARCHIVE_FORGEJO_USER",
            "NAVIGATOR_ARCHIVE_FORGEJO_PASSWORD",
        ];
        for name in settings {
            std::env::set_var(name, "");
        }
        assert!(forgejo_source_identity(&pg).await.is_err());
        for name in settings {
            let user = name.ends_with("_USER");
            std::env::set_var(name, if user { "postgres" } else { "synthetic" });
        }
        let forgejo = crate::postgres::tests::ForgejoDatabase::create().await;
        let forgejo_identity = forgejo_source_identity(&pg).await.unwrap();
        let reviewed = crate::write_only::behavior::reviewed;
        let coverage = crate::coverage::ConfiguredCoverage {
            navigator: reviewed(pg.pool()).await,
            forgejo: reviewed(&forgejo.pool).await,
        };
        let navigator_identity = source_identity(pg.pool()).await.unwrap();
        let mut config = config(Path::new("/synthetic-private-archive"));
        config.source_identity_sha256 = navigator_identity;
        let foreign = "cd".repeat(32);
        let mut elsewhere = config.clone();
        elsewhere.source_identity_sha256 = foreign.clone();
        let wrong_navigator = capture_pair(&pg, &elsewhere, &coverage, &forgejo_identity).await;
        let wrong_forgejo = capture_pair(&pg, &config, &coverage, &foreign).await;
        let captured = capture_pair(&pg, &config, &coverage, &forgejo_identity).await;
        config.object_store = object_store::tests::configured().object_store;
        let bounded = capture_pair(&pg, &config, &coverage, &forgejo_identity).await;
        forgejo.remove().await;
        for name in settings {
            std::env::remove_var(name);
        }
        let refusal = |outcome: Result<Capture>| outcome.err().unwrap().to_string();
        assert!(refusal(wrong_navigator).contains("different Navigator source"));
        assert!(refusal(wrong_forgejo).contains("different bound source"));
        let paired = captured.unwrap().1.unwrap();
        let names: Vec<_> = paired
            .databases
            .iter()
            .map(|db| db.database.as_str())
            .collect();
        assert_eq!(names, ["navigator", "forgejo"]);
        let probe = |table: &crate::postgres::PostgresTableEntry| table.table == "public.probe";
        assert!(paired.databases[1].tables.iter().any(probe));
        assert!(bounded.unwrap().1.is_some());
    })
    .await;
}

#[tokio::test]
async fn execute_reports_each_destination_as_acknowledged_unconfirmed_or_unprepared() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let storage = tempfile::tempdir().unwrap();
        let root = storage.path().canonicalize().unwrap();
        let mut config = config(&root);
        config.source_identity_sha256 = source_identity(pg.pool()).await.unwrap();
        let mut request = Request {
            capture_id: None,
            delivery_attempt: 0,
            config_sha256: config.digest().unwrap(),
            config,
            reuse_local: None,
        };
        let memory = Arc::new(crate::write_only::tests::CreateOnly::default());
        let target = Arc::clone(&memory);
        let accept = move |bucket: String| -> futures::future::BoxFuture<'static, _> {
            assert_eq!(bucket, "example-backup-one");
            let target: Arc<dyn cloud::StorageService> = target.clone();
            Box::pin(async move { Ok(target) })
        };
        let report = execute_to(&request, &accept).await.unwrap();
        assert!(report.all_destinations_acknowledged);
        let sent = memory.objects.lock().unwrap().len();
        assert!(sent > 0);

        request.reuse_local = Some(report.local.clone());
        let unavailable = |_: String| -> futures::future::BoxFuture<'static, _> {
            Box::pin(async { anyhow::bail!("synthetic destination outage") })
        };
        let report = execute_to(&request, &unavailable).await.unwrap();
        assert!(!report.all_destinations_acknowledged);
        assert!(matches!(
            report.destinations[0].outcome,
            Some(DestinationOutcome::Unconfirmed {
                acknowledged: 0,
                ..
            })
        ));

        // An answer lost after the object landed leaves the delivery unknown.
        let lost = Arc::new(crate::write_only::tests::CreateOnly {
            lost_ack: Some(0),
            ..Default::default()
        });
        let interrupted = move |_: String| -> futures::future::BoxFuture<'static, _> {
            let target: Arc<dyn cloud::StorageService> = lost.clone();
            Box::pin(async move { Ok(target) })
        };
        let report = execute_to(&request, &interrupted).await.unwrap();
        assert!(matches!(
            report.destinations[0].outcome,
            Some(DestinationOutcome::Unconfirmed {
                acknowledged: 0,
                ..
            })
        ));

        // Without its started marker an upload opens no destination.
        let (local, destinations) = (&report.local, &request.config);
        let prepared = prepare_destination(local, destinations, 0).await.unwrap();
        let marker = root.join(format!("{}.started", prepared.inventory_key));
        let folder = marker.parent().unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode;
        std::fs::set_permissions(folder, mode(0o500)).unwrap();
        let sha256 = &local.inventory_sha256;
        let refused = upload(&prepared, destinations, 0, sha256, &unavailable).await;
        std::fs::set_permissions(folder, mode(0o700)).unwrap();
        let error = refused.unwrap_err();
        let error = error.downcast_ref::<std::io::Error>().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        let expected = format!("{}/{}", prepared.root_uri, prepared.inventory_key);
        assert!(matches!(
            outcome_of(Err(anyhow::anyhow!("synthetic refusal")), &prepared),
            DestinationOutcome::Refused { inventory_uri } if inventory_uri == expected
        ));

        // The first upload loses the sealed copy, so the second destination cannot be prepared.
        request.config.destinations.push(Destination {
            bucket: "example-backup-two".into(),
            project_number: request.config.destinations[0].project_number + 1,
            ..request.config.destinations[0].clone()
        });
        request.config_sha256 = request.config.digest().unwrap();
        let inventory = root.join(&report.local.inventory_key);
        let damaged = move |_: String| -> futures::future::BoxFuture<'static, _> {
            std::fs::write(&inventory, b"synthetic tampering").unwrap();
            Box::pin(async { anyhow::bail!("synthetic destination outage") })
        };
        let report = execute_to(&request, &damaged).await.unwrap();
        assert!(!report.destinations[0].preparation_failed);
        assert!(report.destinations[1].preparation_failed);
        assert!(report.destinations[1].outcome.is_none());
        assert!(!report.all_destinations_acknowledged);
        assert_eq!(memory.objects.lock().unwrap().len(), sent);
    })
    .await;
}

/// The bucket half of the GCS JSON API: a policy, exact object reads, and refused creates.
/// Every token exchange succeeds, so a credential file can name it as its issuer.
#[derive(Default)]
pub(crate) struct FakeBucket {
    pub(crate) objects: std::collections::BTreeMap<String, Vec<u8>>,
    /// One answer per policy read; the last one repeats.
    pub(crate) policies: Vec<serde_json::Value>,
}

pub(crate) const FAKE_GENERATION: u64 = 7;

impl FakeBucket {
    fn answer(&mut self, request: &str) -> (u16, Vec<u8>) {
        let mut line = request.split(' ');
        let (method, target) = (line.next().unwrap(), line.next().unwrap());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path == "/exchange" {
            let token = serde_json::json!({
                "access_token": "synthetic", "token_type": "Bearer", "expires_in": 3600
            });
            return (200, token.to_string().into_bytes());
        }
        if method != "GET" {
            return (412, b"{}".to_vec());
        }
        let Some((_, key)) = path.split_once("/o/") else {
            let policy = match self.policies.len() {
                1 => self.policies[0].clone(),
                _ => self.policies.remove(0),
            };
            return (200, policy.to_string().into_bytes());
        };
        let key = key.replace("%2F", "/");
        let Some(bytes) = self.objects.get(&key) else {
            return (404, b"{}".to_vec());
        };
        if query.contains("alt=media") {
            return (200, bytes.clone());
        }
        let metadata = serde_json::json!({
            "selfLink": "http://127.0.0.1/object", "mediaLink": "http://127.0.0.1/media",
            "name": key, "id": key, "bucket": "example", "metageneration": "1",
            "generation": FAKE_GENERATION.to_string(), "size": bytes.len().to_string(),
        });
        (200, metadata.to_string().into_bytes())
    }

    /// Serve on loopback for the rest of the test and return the origin.
    pub(crate) async fn serve(state: Arc<std::sync::Mutex<Self>>) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                let head = loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .split("content-length: ")
                            .nth(1)
                            .and_then(|rest| rest.lines().next()?.parse::<usize>().ok());
                        if request.len() >= end + 4 + length.unwrap_or(0) {
                            break String::from_utf8_lossy(&request[..end]).into_owned();
                        }
                    }
                    if read == 0 {
                        break String::new();
                    }
                };
                if head.is_empty() {
                    continue;
                }
                let (status, body) = state.lock().unwrap().answer(&head);
                let header = format!(
                    "HTTP/1.1 {status} Synthetic\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        origin
    }

    pub(crate) async fn storage(origin: &str, bucket: &str) -> cloud::GcsStorage {
        cloud::GcsStorage::new_from_config(cloud::GcsStorageConfig {
            bucket: bucket.into(),
            endpoint: Some(origin.into()),
        })
        .await
        .unwrap()
    }
}
