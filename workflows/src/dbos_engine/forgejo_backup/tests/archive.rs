use super::*;
use std::sync::Mutex;
use wiremock::{
    matchers::{method, path, path_regex},
    Mock, MockServer, Request, ResponseTemplate,
};

#[derive(Default)]
struct Archive {
    objects: Mutex<BTreeMap<String, (u64, Vec<u8>)>>,
}

impl Archive {
    fn write(&self, request: &Request) -> ResponseTemplate {
        let query: BTreeMap<_, _> = request.url.query_pairs().collect();
        assert_eq!(query["ifGenerationMatch"], "0");
        let key = &query["name"];
        let mut objects = self.objects.lock().unwrap();
        if objects.contains_key(key.as_ref()) {
            return ResponseTemplate::new(412);
        }
        let generation = objects.len() as u64 + 1;
        objects.insert(key.to_string(), (generation, request.body.clone()));
        Self::metadata(key, generation, request.body.len())
    }

    fn read(&self, request: &Request) -> ResponseTemplate {
        let key = request
            .url
            .path()
            .split_once("/o/")
            .unwrap()
            .1
            .replace("%2F", "/");
        let query: BTreeMap<_, _> = request.url.query_pairs().collect();
        let objects = self.objects.lock().unwrap();
        let Some((generation, bytes)) = objects.get(&key) else {
            return ResponseTemplate::new(404);
        };
        let requested = query.get("generation").and_then(|value| value.parse().ok());
        if requested.is_some_and(|requested: u64| requested != *generation) {
            return ResponseTemplate::new(404);
        }
        if query.get("alt").is_some_and(|value| value == "media") {
            ResponseTemplate::new(200).set_body_bytes(bytes.clone())
        } else {
            Self::metadata(&key, *generation, bytes.len())
        }
    }

    fn metadata(key: &str, generation: u64, size: usize) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "selfLink": "http://localhost/",
            "mediaLink": "http://localhost/",
            "name": key,
            "id": key,
            "bucket": "fixture",
            "generation": generation.to_string(),
            "metageneration": "1",
            "size": size.to_string(),
        }))
    }
}

async fn archive_fixture() -> (MockServer, Arc<Archive>, GcsStorage) {
    let server = MockServer::start().await;
    let archive = Arc::new(Archive::default());
    let writer = Arc::clone(&archive);
    Mock::given(method("POST"))
        .and(path("/upload/storage/v1/b/fixture/o"))
        .respond_with(move |request: &Request| writer.write(request))
        .mount(&server)
        .await;
    let reader = Arc::clone(&archive);
    Mock::given(method("GET"))
        .and(path_regex("/storage/v1/b/fixture/o/.+"))
        .respond_with(move |request: &Request| reader.read(request))
        .mount(&server)
        .await;
    let storage = GcsStorage::new_from_config(cloud::GcsStorageConfig {
        bucket: "fixture".into(),
        endpoint: Some(server.uri()),
    })
    .await
    .unwrap();
    (server, archive, storage)
}

/// A Forgejo that serves one private repository, id 42, at `owner/code`.
async fn forge_fixture(owner: &str, code: &str) -> anyhow::Result<(MockServer, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let scratch = directory.path();
    let source = scratch.join("source");
    git_bundle::text(scratch, &["init", "-b", "main", "source"])?;
    std::fs::write(source.join("README.md"), "Synthetic backup fixture.\n")?;
    git_bundle::text(&source, &["add", "README.md"])?;
    git_bundle::text(
        &source,
        &[
            "-c",
            "user.name=Synthetic Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Fixture",
        ],
    )?;
    git_bundle::text(&source, &["tag", "v1"])?;
    git_bundle::text(&source, &["update-ref", "refs/pull/1/head", "HEAD"])?;
    git_bundle::text(&source, &["update-server-info"])?;
    let server = MockServer::start().await;
    let git = source.join(".git");
    Mock::given(method("GET"))
        .and(path_regex(format!(
            "^/{owner}/{code}.git/(HEAD|info/refs|objects/[-a-z0-9/]+)$"
        )))
        .respond_with(move |request: &Request| {
            let filename = request.url.path().split_once(".git/").unwrap().1;
            match std::fs::read(git.join(filename)) {
                Ok(bytes) => ResponseTemplate::new(200).set_body_bytes(bytes),
                Err(_) => ResponseTemplate::new(404),
            }
        })
        .mount(&server)
        .await;
    let repository = serde_json::json!({
        "name": code,
        "id": 42,
        "empty": false,
        "private": true,
        "html_url": format!("{}/{owner}/{code}", server.uri()),
        "owner": { "login": owner },
    });
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/repos/{owner}/{code}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(&repository))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/orgs/{owner}/repos")))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-total-count", "1")
                .set_body_json([repository]),
        )
        .mount(&server)
        .await;
    Ok((server, directory))
}

async fn git_fixture() -> anyhow::Result<(Prepared, Vec<u8>)> {
    let (server, _repository) = forge_fixture("fixture", "project").await?;
    let forge = ForgejoForge::new(&server.uri(), "fixture", "synthetic")?;
    assert_eq!(forge.backup_inventory().await?["project"].id, 42);
    assert!(prepare_repository(&forge, "project", 41).await.is_err());
    prepare_repository(&forge, "project", 42).await
}

#[tokio::test]
async fn inventory_reconciles_closed_projects_across_pages_and_reports_unavailable_firms(
) -> anyhow::Result<()> {
    use cloud::forgejo_forge::BackupRepository;
    use store::postgres::projects::FirmProjectSource;

    let firm = Uuid::new_v4();
    let unavailable_firm = Uuid::new_v4();
    let repositories = Repositories::from([
        (
            "eligible".into(),
            BackupRepository {
                id: 1,
                empty: false,
            },
        ),
        ("empty".into(), BackupRepository { id: 2, empty: true }),
        (
            store::firm_library::REPOSITORY.into(),
            BackupRepository {
                id: 3,
                empty: false,
            },
        ),
        (
            "unexpected".into(),
            BackupRepository {
                id: 4,
                empty: false,
            },
        ),
    ]);
    let initial = Uuid::from_u128(1);
    let last = Uuid::from_u128(5);
    let row = |id, code: &str, remote: Option<&str>| FirmProjectSource {
        id,
        code: code.into(),
        status: "closed".into(),
        repository_url: remote.map(str::to_owned),
    };
    let inventory = reconcile_inventory(
        [firm, unavailable_firm],
        |selected| {
            std::future::ready(if selected == firm {
                Ok(repositories.clone())
            } else {
                Err(anyhow::anyhow!("synthetic Firm credential unavailable"))
            })
        },
        |selected, after, limit| {
            assert_eq!(limit, 100);
            let rows = match (selected == firm, after) {
                (true, None) => vec![row(initial, "eligible", None)],
                (true, Some(cursor)) if cursor == initial => vec![
                    row(Uuid::from_u128(2), "empty", None),
                    row(Uuid::from_u128(3), "unprovisioned", None),
                    row(
                        Uuid::from_u128(4),
                        "snapshot",
                        Some("git@github.com:fixture/snapshot"),
                    ),
                    row(last, "other", Some("https://example.test/fixture/other")),
                ],
                (true, Some(cursor)) if cursor == last => Vec::new(),
                (false, None) => vec![row(initial, "unknown", None)],
                (false, Some(cursor)) if cursor == initial => Vec::new(),
                _ => panic!("unexpected inventory cursor"),
            };
            std::future::ready(Ok(rows))
        },
        &NonProjectRepositories::new(),
    )
    .await?;
    assert_eq!(inventory.eligible.len(), 1);
    assert_eq!(inventory.eligible[0].repository, 1);
    assert_eq!(inventory.eligible[0].firm, firm);
    assert_eq!(inventory.eligible[0].project, initial);
    assert_eq!(inventory.empty, 1);
    assert_eq!(inventory.unprovisioned, 1);
    assert_eq!(inventory.github_source, 1);
    assert_eq!(inventory.unavailable, 3);
    assert_eq!(inventory.firm_library, 1);
    assert_eq!(inventory.unexpected, 1);
    assert!(github_source("https://github.com/fixture/snapshot"));
    assert!(github_source("ssh://git@ssh.github.com/fixture/snapshot"));
    assert!(!github_source(
        "https://github.com.example.test/fixture/snapshot"
    ));
    Ok(())
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Capture, coverage, and alerting share one archive fixture.
async fn immutable_capture_is_reconciled_and_included_in_daily_coverage() -> anyhow::Result<()> {
    let (_server, stored, storage) = archive_fixture().await;
    let date = Utc.with_ymd_and_hms(2026, 12, 12, 3, 0, 0).unwrap();
    let source = Source {
        firm: Uuid::new_v4(),
        project: Uuid::new_v4(),
        repository: 42,
    };
    let (mut prepared, bytes) = git_fixture().await?;
    prepared.cutoff = date;
    let plan = prepared.clone();
    let mut changed = prepared.clone();
    changed.intent.sha256 = git_bundle::sha256_hex(b"different Git snapshot");
    assert!(matches!(
        publish_capture(&storage, &storage, source, &prepared, None, async {
            Ok((changed, Vec::new()))
        })
        .await?,
        Publication::Reprepare,
    ));

    let (executor, schema, url) = test_executor("forgejo-daily-archive");
    let backend = storage.clone();
    let capture = executor.register_workflow("DailyArchiveFixture", move |()| {
        let storage = backend.clone();
        let plan = plan.clone();
        let bytes = bytes.clone();
        async move {
            let inventory = Inventory {
                eligible: vec![source],
                ..Inventory::default()
            };
            let manifest = capture_inventory(inventory, date, &storage, &storage, |_| {
                std::future::ready(Ok((plan.clone(), bytes.clone())))
            })
            .await?;
            Ok::<_, dbos::Error<BackupError>>(manifest.verified.len())
        }
    })?;
    let slack = crate::notify::CapturingSlackBot::new();
    let monitor = register_monitor_fixture(&executor, source, storage.clone(), slack.clone())?;
    executor.launch().await?;
    let handle = capture.start(()).await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(30), handle.result()).await??,
        1
    );

    let inventory = Inventory {
        eligible: vec![source],
        ..Inventory::default()
    };
    let day = load_manifest(&storage, date)
        .await?
        .expect("published manifest");
    assert_eq!(day.verified[0].attempt, prepared.attempt);
    let bundle = bundle_key(source, prepared.attempt);
    assert_eq!(
        day.verified[0].generation,
        storage.archive_generation_for_verifier(&bundle).await?
    );
    let replay = publish_capture(&storage, &storage, source, &prepared, None, async {
        anyhow::bail!("existing capture should not be rebuilt")
    })
    .await?;
    assert!(matches!(replay, Publication::Verified(_)));
    store_manifest(&storage, &storage, &day).await?;
    assert_eq!(stored.objects.lock().unwrap().len(), 3);
    assert!(
        verify_coverage(&inventory, &storage, date + TimeDelta::hours(3))
            .await?
            .is_none()
    );

    let imported = Inventory {
        eligible: vec![
            source,
            Source {
                repository: 43,
                ..source
            },
        ],
        ..Inventory::default()
    };
    assert!(
        verify_coverage(&imported, &storage, date + TimeDelta::hours(3))
            .await?
            .is_none(),
        "a repository eligible only after the daily run waits for the next one"
    );

    let check_at = date + TimeDelta::hours(3);
    monitor.start(check_at).await?.result().await?;
    assert!(slack.posted_messages().is_empty());

    stored
        .objects
        .lock()
        .unwrap()
        .remove(&format!("{bundle}.receipt.json"));
    let alert = verify_coverage(&inventory, &storage, date + TimeDelta::hours(3))
        .await?
        .unwrap();
    assert!(alert.contains("Missing or stale: 1"));
    assert!(alert.contains("Overdue daily run: false"));
    monitor
        .start(check_at + TimeDelta::hours(1))
        .await?
        .result()
        .await?;
    monitor
        .start(check_at + TimeDelta::hours(2))
        .await?
        .result()
        .await?;
    assert_eq!(
        slack.posted_messages(),
        vec![("C000FIXTURE".to_owned(), alert)],
        "an unchanged problem posts once per daily slot"
    );
    let alert = verify_coverage(&inventory, &storage, date + TimeDelta::hours(27))
        .await?
        .unwrap();
    assert!(alert.contains("Overdue daily run: true"));
    executor.shutdown().await;
    drop_test_schema(&schema, &url).await?;
    Ok(())
}

#[tokio::test]
async fn daily_manifest_records_oversized_and_failed_captures() -> anyhow::Result<()> {
    let (_server, stored, storage) = archive_fixture().await;
    let date = Utc.with_ymd_and_hms(2026, 12, 12, 3, 0, 0).unwrap();
    let oversized = Source {
        firm: Uuid::new_v4(),
        project: Uuid::new_v4(),
        repository: 42,
    };
    let unavailable = Source {
        project: Uuid::new_v4(),
        repository: 43,
        ..oversized
    };
    let readable = Source {
        project: Uuid::new_v4(),
        repository: 44,
        ..oversized
    };
    let bundle = git_fixture().await?;
    let (executor, schema, url) = test_executor("forgejo-daily-failure-manifest");
    let backend = storage.clone();
    let capture = executor.register_workflow("DailyArchiveFailures", move |()| {
        let storage = backend.clone();
        let bundle = bundle.clone();
        async move {
            let inventory = Inventory {
                eligible: vec![oversized, unavailable, readable],
                ..Inventory::default()
            };
            capture_inventory(inventory, date, &storage, &storage, |source| {
                std::future::ready(if source.project == oversized.project {
                    Err(git_bundle::BundleTooLarge.into())
                } else if source.project == readable.project {
                    Ok(bundle.clone())
                } else {
                    Err(anyhow::anyhow!("synthetic source unavailable"))
                })
            })
            .await
            .map(|_| ())
        }
    })?;

    executor.launch().await?;
    let handle = capture.start(()).await?;
    let result = tokio::time::timeout(Duration::from_secs(75), handle.result()).await;
    executor.shutdown().await;
    drop_test_schema(&schema, &url).await?;
    result??;

    let manifest = load_manifest(&storage, date)
        .await?
        .expect("published manifest");
    assert_eq!(manifest.verified.len(), 1);
    assert_eq!(manifest.verified[0].source.project, readable.project);
    assert_eq!(manifest.inventory.eligible.len(), 3);
    assert_eq!(
        manifest
            .failed
            .into_iter()
            .map(|failure| (failure.source.project, failure.reason))
            .collect::<Vec<_>>(),
        [
            (oversized.project, FailureReason::BundleTooLarge),
            (unavailable.project, FailureReason::CaptureFailed),
        ]
    );
    assert_eq!(
        stored.objects.lock().unwrap().len(),
        3,
        "the manifest, the readable bundle, and its receipt"
    );
    Ok(())
}

/// A day with nothing to bundle still records what the inventory held, so the
/// coverage check can tell a quiet day from a run that never happened.
#[tokio::test]
async fn a_capture_records_its_inventory_and_an_unreadable_one_records_nothing() {
    store::test_support::with_postgres(async {
        let (_server, stored, storage) = archive_fixture().await;
        let date = Utc.with_ymd_and_hms(2026, 12, 12, 3, 0, 0).unwrap();
        let db = ApplicationStore::uninitialized();
        let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "backup").await;
        store::test_support::seed_project_on_firm(&db, Some(firm), "Backup inventory").await;
        let context = Context {
            postgres: PostgresDb::application().await.unwrap(),
            slack: Arc::new(crate::CapturingSlackBot::new()),
            channel: "C000FIXTURE".into(),
            non_project: BTreeMap::new(),
        };
        let open = || std::future::ready(Ok((storage.clone(), storage.clone())));
        let logs = crate::test_logs::capture();
        capture_into(&context, date, open()).await.unwrap();
        assert!(logs.text().contains(
            "daily Forgejo Git backup inventory recorded eligible=0 verified=0 failed=0"
        ));
        let manifest = load_manifest(&storage, date).await.unwrap().unwrap();
        assert!(manifest.inventory.unavailable >= 1);
        assert!(manifest.verified.is_empty() && manifest.failed.is_empty());

        context.postgres.pool().close().await;
        let next = date + TimeDelta::days(1);
        assert!(matches!(
            capture_into(&context, next, open()).await,
            Err(dbos::Error::Application(BackupError::Inventory))
        ));
        assert_eq!(stored.objects.lock().unwrap().len(), 1);
    })
    .await;
}

/// A replacement process rebuilds a lost bundle and uploads it only when the
/// repository still matches the durable fingerprints.
#[tokio::test]
async fn a_rebuilt_bundle_with_the_same_fingerprints_is_uploaded() -> anyhow::Result<()> {
    let (_server, stored, storage) = archive_fixture().await;
    let source = Source {
        firm: Uuid::new_v4(),
        project: Uuid::new_v4(),
        repository: 42,
    };
    let (plan, bytes) = git_fixture().await?;
    let publish = |plan: &Prepared, held, rebuilt: Option<(Prepared, Vec<u8>)>| {
        let (storage, plan) = (storage.clone(), plan.clone());
        async move {
            publish_capture(&storage, &storage, source, &plan, held, async {
                rebuilt.context("the bundle must not be rebuilt")
            })
            .await
        }
    };
    let mut moved = plan.clone();
    moved.intent.refs_sha256 = "different".into();
    assert!(matches!(
        publish(&plan, None, Some((moved, bytes.clone()))).await?,
        Publication::Reprepare
    ));
    assert!(stored.objects.lock().unwrap().is_empty());

    let held = Prepared {
        attempt: Uuid::new_v4(),
        ..plan.clone()
    };
    for (plan, held, rebuilt) in [
        (&plan, None, Some((plan.clone(), bytes.clone()))),
        // The upload is already in the archive.
        (&plan, None, None),
        // This process still holds the bytes it prepared.
        (&held, Some(bytes), None),
    ] {
        let Publication::Verified(verified) = publish(plan, held, rebuilt).await? else {
            anyhow::bail!("the bundle was not published");
        };
        assert_eq!(verified.attempt, plan.attempt);
        assert!(stored
            .objects
            .lock()
            .unwrap()
            .contains_key(&bundle_key(source, plan.attempt)));
    }
    Ok(())
}

/// An archive that refuses its credential is an error, never a missing run.
#[tokio::test]
async fn a_refusing_archive_is_neither_a_missing_manifest_nor_a_recorded_run() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let storage = GcsStorage::new_from_config(cloud::GcsStorageConfig {
        bucket: "fixture".into(),
        endpoint: Some(server.uri()),
    })
    .await
    .unwrap();
    let date = Utc.with_ymd_and_hms(2026, 12, 12, 3, 0, 0).unwrap();
    assert!(load_manifest(&storage, date).await.is_err());
    let recorded = capture_inventory(Inventory::default(), date, &storage, &storage, |_| async {
        anyhow::bail!("nothing is eligible")
    })
    .await;
    assert!(matches!(
        recorded,
        Err(dbos::Error::Application(BackupError::Publish))
    ));
}

/// A repository that moves is prepared once more and given up for the day when
/// it moves again; a refused publication is an error.
#[tokio::test]
async fn a_moved_repository_is_prepared_again_once_and_then_left_for_the_next_day() {
    let source = Source {
        firm: Uuid::nil(),
        project: Uuid::nil(),
        repository: 42,
    };
    for (published, attempts, outcome) in [
        (["moved", "moved"], 2, Ok(None)),
        (["moved", "verified"], 2, Ok(Some(source.repository))),
        (["refused", "verified"], 1, Err(())),
    ] {
        let prepared = std::sync::atomic::AtomicUsize::new(0);
        let result = capture_project(
            || async {
                prepared.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok((
                    Prepared {
                        attempt: Uuid::new_v4(),
                        cutoff: Utc::now(),
                        intent: BundleIntent {
                            size_bytes: 0,
                            sha256: "synthetic".into(),
                            refs_sha256: "synthetic".into(),
                            head_sha256: "synthetic".into(),
                        },
                    },
                    Vec::new(),
                ))
            },
            |plan, _| {
                let turn = prepared.load(std::sync::atomic::Ordering::Relaxed) - 1;
                async move {
                    match published[turn] {
                        "moved" => Ok(Publication::Reprepare),
                        "verified" => Ok(Publication::Verified(Verified {
                            source,
                            attempt: plan.attempt,
                            cutoff: plan.cutoff,
                            generation: 1,
                            receipt_generation: 2,
                        })),
                        refusal => Err(anyhow::anyhow!(refusal)),
                    }
                }
            },
        )
        .await;
        assert_eq!(
            result
                .map(|verified| verified.map(|verified| verified.source.repository))
                .map_err(|error| assert!(matches!(
                    error,
                    dbos::Error::Application(BackupError::Publish)
                ))),
            outcome,
            "{published:?}"
        );
        assert_eq!(
            prepared.load(std::sync::atomic::Ordering::Relaxed),
            attempts
        );
    }
}

/// The daily run reads the Firm's repositories with its projected identity,
/// bundles each one, and leaves the day's coverage current.
#[tokio::test]
async fn a_daily_run_bundles_a_firms_repository_with_its_projected_identity() {
    store::test_support::with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "backup").await;
        let slug = store::firms::find_by_id(&db, firm)
            .await
            .unwrap()
            .unwrap()
            .slug;
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Backup run").await;
        let (forge, _repository) = forge_fixture(&slug, &project.code).await.unwrap();

        let _identities = crate::dbos_engine::tests::project_forge_identity(firm, &forge.uri());
        let context = Context {
            postgres: PostgresDb::application().await.unwrap(),
            slack: Arc::new(crate::CapturingSlackBot::new()),
            channel: "C000FIXTURE".into(),
            non_project: BTreeMap::new(),
        };
        let (_server, _stored, storage) = archive_fixture().await;
        let archive = |expected: Option<&'static str>| {
            let clients = std::future::ready(Ok((storage.clone(), storage.clone())));
            verified_archive(clients, move |_| expected.map(str::to_owned))
        };
        assert!(
            archive(Some("1")).await.is_err(),
            "an archive whose project cannot be confirmed is refused"
        );
        let today = slot(Utc::now());
        capture_into(&context, today, archive(None)).await.unwrap();
        let manifest = load_manifest(&storage, today).await.unwrap().unwrap();
        assert!(manifest.failed.is_empty());
        assert_eq!(manifest.verified.len(), 1);
        assert_eq!(manifest.verified[0].source.project, project.id);
        assert_eq!(manifest.verified[0].source.repository, 42);

        let checked_at = Utc::now().max(today + TimeDelta::hours(2));
        let coverage = check_coverage(&context, checked_at, std::future::ready(Ok(storage)))
            .await
            .unwrap();
        assert_eq!(coverage, None);
    })
    .await;
}

#[tokio::test]
async fn a_coverage_gap_posts_and_one_slack_does_not_acknowledge_fails_the_monitor() {
    let at = Utc.with_ymd_and_hms(2026, 12, 12, 6, 0, 0).unwrap();
    let slack = crate::notify::CapturingSlackBot::new();
    let refusing = crate::dbos_engine::tests::unreachable_slack();
    for (bot, gap, delivered, posts) in [
        (&slack as &dyn SlackBot, None, true, 0),
        (&refusing, None, true, 0),
        (&slack, Some("a synthetic gap"), true, 1),
        (&refusing, Some("a synthetic gap"), false, 1),
    ] {
        let outcome = monitor_coverage(bot, "C000FIXTURE", at, move || async move {
            Ok(gap.map(str::to_owned))
        })
        .await;
        match outcome {
            Ok(()) => assert!(delivered),
            Err(dbos::Error::Application(BackupError::Alert)) => assert!(!delivered),
            Err(other) => panic!("{other}"),
        }
        assert_eq!(slack.posted_messages().len(), posts);
    }
}

fn register_monitor_fixture(
    executor: &DBOS,
    source: Source,
    storage: GcsStorage,
    slack: crate::notify::CapturingSlackBot,
) -> dbos::Result<Scheduled> {
    executor.register_workflow("DailyArchiveMonitorFixture", move |checked_at| {
        let slack = slack.clone();
        let storage = storage.clone();
        async move {
            monitor_coverage(&slack, "C000FIXTURE", checked_at, || async {
                let inventory = Inventory {
                    eligible: vec![source],
                    ..Inventory::default()
                };
                verify_coverage(&inventory, &storage, checked_at).await
            })
            .await
        }
    })
}

#[tokio::test]
async fn only_switched_on_rows_register_the_backup_workflows() -> anyhow::Result<()> {
    let (executor, _, url) = test_executor("forgejo-startup");
    let postgres = PostgresDb::connect(url.parse()?).await?;
    let slack = Arc::new(crate::notify::CapturingSlackBot::new());
    let settings = BTreeMap::from([
        (ENABLED_ENV, "true"),
        ("NAVIGATOR_STAGING", "false"),
        (OPS_CHANNEL_ENV, "C000FIXTURE"),
        ("NAVIGATOR_FORGEJO_ARCHIVES_BUCKET", "fixture"),
        (
            "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS",
            "/fixture/verifier.json",
        ),
        (
            cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
            "https://forge.example.test",
        ),
        (
            cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
            "/fixture/identity",
        ),
    ]);
    let lookup = |excluded, key: &str| {
        settings
            .get(key)
            .filter(|_| key != excluded)
            .map(ToString::to_string)
    };
    let context = |real_bot, excluded: &'static str| {
        Context::from_lookup(postgres.clone(), slack.clone(), real_bot, |key| {
            lookup(excluded, key)
        })
    };
    assert!(context(true, ENABLED_ENV)?.is_none());
    for missing in [
        OPS_CHANNEL_ENV,
        "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET",
        "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS",
        cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
        cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
    ] {
        assert!(context(true, missing).is_err(), "{missing}");
    }
    assert!(context(false, "").is_err());
    let context = context(true, "")?.unwrap();
    let _starter = register(&executor, context)?;
    Ok(())
}

#[tokio::test]
async fn scheduler_admits_only_one_capture_and_monitor_for_the_current_slots() -> anyhow::Result<()>
{
    let (executor, schema, url) = test_executor("forgejo-schedule");
    let (capture_times, mut captures) = tokio::sync::mpsc::unbounded_channel();
    let (monitor_times, mut monitors) = tokio::sync::mpsc::unbounded_channel();
    let capture = executor.register_workflow(WORKFLOW, move |at| {
        let sender = capture_times.clone();
        async move {
            sender.send(at).unwrap();
            Ok::<_, dbos::Error<BackupError>>(())
        }
    })?;
    let monitor = executor.register_workflow(MONITOR, move |at| {
        let sender = monitor_times.clone();
        async move {
            sender.send(at).unwrap();
            Ok::<_, dbos::Error<BackupError>>(())
        }
    })?;
    executor.launch().await?;
    let stop = CancellationToken::new();
    let task = tokio::spawn(schedule(
        executor.clone(),
        capture.clone(),
        monitor.clone(),
        Duration::from_millis(5),
        stop.clone(),
    ));
    let capture_at = tokio::time::timeout(Duration::from_secs(30), captures.recv())
        .await?
        .unwrap();
    let monitor_at = tokio::time::timeout(Duration::from_secs(30), monitors.recv())
        .await?
        .unwrap();
    assert_eq!(capture_at, slot(monitor_at));
    assert_eq!(
        monitor_at,
        DateTime::from_timestamp(monitor_at.timestamp().div_euclid(3600) * 3600, 0).unwrap()
    );
    // Later turns find both slots started.
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop.cancel();
    task.await?;

    // Wait for the exact workflows admitted by the scheduler. Reusing their
    // IDs must resolve their recorded results without another invocation.
    let capture_id = format!("{WORKFLOW}:staging:{}", capture_at.timestamp());
    let monitor_id = format!("{MONITOR}:staging:{}", monitor_at.timestamp());
    capture
        .start_with(
            capture_at,
            StartOptions {
                workflow_id: Some(&capture_id),
                ..StartOptions::default()
            },
        )
        .await?
        .result()
        .await?;
    monitor
        .start_with(
            monitor_at,
            StartOptions {
                workflow_id: Some(&monitor_id),
                ..StartOptions::default()
            },
        )
        .await?
        .result()
        .await?;
    assert!(captures.try_recv().is_err());
    assert!(monitors.try_recv().is_err());
    executor.shutdown().await;
    drop_test_schema(&schema, &url).await
}

fn test_executor(label: &str) -> (DBOS, String, String) {
    let port = store::test_support::postgres_test_port();
    let database =
        std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into());
    let url =
        format!("postgresql://postgres:synthetic@127.0.0.1:{port}/{database}?sslmode=disable");
    let mut config = crate::dbos_engine::config(&url, label);
    config.schema = format!("forgejo_backup_{}", Uuid::new_v4().simple());
    let schema = config.schema.clone();
    (DBOS::new(config), schema, url)
}

async fn drop_test_schema(schema: &str, url: &str) -> anyhow::Result<()> {
    let pool = sqlx::PgPool::connect(url).await?;
    // Only the synthetic UUID-derived schema minted by the fixture is supplied.
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

/// With its queue registered, a refused start is logged and tried again.
#[tokio::test]
async fn a_refused_start_is_tried_again_on_the_next_turn() -> anyhow::Result<()> {
    let (executor, schema, url) = test_executor("forgejo-refused");
    executor.launch().await?;
    let unlaunched = DBOS::new(crate::dbos_engine::config(&url, "forgejo-unlaunched"));
    let logs = crate::test_logs::capture();
    let stop = CancellationToken::new();
    let task = tokio::spawn(schedule(
        executor.clone(),
        crate::dbos_engine::schedule_loop_tests::stub(&unlaunched, WORKFLOW),
        crate::dbos_engine::schedule_loop_tests::stub(&unlaunched, MONITOR),
        Duration::from_millis(5),
        stop.clone(),
    ));
    let refusals = |line: &str| logs.text().matches(line).count();
    tokio::time::timeout(Duration::from_secs(30), async {
        while refusals("daily Forgejo Git backup admission failed") < 2
            || refusals("Forgejo Git backup monitor admission failed") < 2
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    stop.cancel();
    task.await?;
    executor.shutdown().await;
    drop_test_schema(&schema, &url).await
}
