use super::*;
use crate::assets::{file_revision, set_legal_hold, soft_delete, Filed};
use crate::documents::{visibility, DocumentIdentity, IngestArgs};
use crate::test_support::{dri_person, seed_project, with_required_postgres, MemoryStorage};
use cloud::drive::FakeExportDrive;

const DRIVE: &str = "synthetic-export-drive";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

struct Matter {
    db: ApplicationStore,
    objects: Arc<MemoryStorage>,
    storage: Arc<dyn StorageService>,
    drive: FakeExportDrive,
    project: Project,
}

impl Matter {
    async fn new() -> Self {
        let db = crate::test_support::uninitialized_store();
        crate::test_support::seed_compiled_brands_postgres(&db).await;
        let project = seed_project(&db, "Synthetic Matter").await;
        let objects = Arc::new(MemoryStorage::default());
        Self {
            storage: objects.clone(),
            objects,
            db,
            drive: FakeExportDrive::default(),
            project,
        }
    }

    async fn file(&self, slug: &str, bytes: &[u8]) -> Uuid {
        let filed = file_revision(
            &self.db,
            &self.storage,
            &IngestArgs {
                project_id: self.project.id,
                source: "upload",
                filename: slug,
                kind: "unclassified",
                content_type: "text/plain",
                description: None,
                visibility: visibility::INTERNAL,
                secondary_storage_key: None,
            },
            &DocumentIdentity {
                slug: Some(slug),
                ..DocumentIdentity::default()
            },
            bytes,
        )
        .await
        .unwrap();
        match filed {
            Filed::Revision(document) => document.asset_id,
            Filed::Unchanged { asset_id } => asset_id,
        }
    }

    async fn export(&self) -> Result<ExportReport, DriveExportError> {
        let lock = take_lock(self.project.id).await;
        Export {
            application_store: &self.db,
            storage: &self.storage,
            drive: &self.drive,
            drive_id: DRIVE,
        }
        .run(&lock, &self.project)
        .await
    }

    fn only_file(&self) -> (String, ExportItem) {
        let mut files = self.drive.files();
        assert_eq!(files.len(), 1, "{files:?}");
        files.remove(0)
    }
}

/// A deployment whose Drive account is refused.
struct Unopened;

#[async_trait::async_trait]
impl ExportDrives for Unopened {
    async fn open(&self, _: &str) -> Result<Arc<dyn ExportDrive>, DriveError> {
        Err(DriveError::Authentication)
    }
}

/// PostgreSQL frees a dropped lock when it sees the connection close, which
/// can be a moment after the drop.
async fn take_lock(project_id: Uuid) -> ExportLock {
    for _ in 0..600 {
        if let Some(lock) = try_lock(project_id).await.unwrap() {
            return lock;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the export lock was never released");
}

fn assert_holds(item: &ExportItem, bytes: &[u8]) {
    assert_eq!(item.sha256.as_deref(), Some(&*assets::sha256_hex(bytes)));
}

#[tokio::test]
async fn a_revision_replaces_the_bytes_of_the_same_drive_file() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        matter.file("notice.txt", b"one").await;
        let report = matter.export().await.unwrap();
        assert_eq!((report.copied, report.unchanged), (1, 0));
        let (path, first) = matter.only_file();
        assert!(
            path.starts_with(&format!("{}/", matter.project.code)),
            "{path}"
        );
        assert!(path.ends_with("/notice.txt"), "{path}");

        let report = matter.export().await.unwrap();
        assert_eq!((report.copied, report.unchanged), (0, 1));
        assert_eq!(matter.drive.uploads(), 1);

        matter.file("notice.txt", b"two").await;
        assert_eq!(matter.export().await.unwrap().copied, 1);
        let (_, second) = matter.only_file();
        assert_eq!(second.id, first.id);
        assert_holds(&second, b"two");
    })
    .await;
}

#[tokio::test]
async fn an_interrupted_run_recovers_without_a_duplicate() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        matter.file("notice.txt", b"one").await;
        // The file arrives but every reply is lost, so the run cannot record it.
        matter.drive.lose_replies(1);
        assert_eq!(matter.export().await.unwrap().failed, Vec::<String>::new());
        assert_eq!(matter.drive.uploads(), 1);
        matter.only_file();

        matter.file("notice.txt", b"two").await;
        matter.drive.refuse_uploads(3);
        let failed = matter.export().await.unwrap().failed;
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_holds(&matter.only_file().1, b"one");
        assert_eq!(matter.export().await.unwrap().copied, 1);
        assert_holds(&matter.only_file().1, b"two");
    })
    .await;
}

#[tokio::test]
async fn changes_made_in_drive_are_put_right() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        matter.file("notice.txt", b"one").await;
        matter.export().await.unwrap();
        let (path, file) = matter.only_file();

        // Drive's index lags: an unlisted file is looked up by id, not copied again.
        matter.drive.hide_from_listing(&file.id);
        assert_eq!(matter.export().await.unwrap().unchanged, 1);

        matter.drive.edit(&file.id, |item| {
            item.name = "renamed.txt".into();
            item.trashed = true;
        });
        matter
            .drive
            .edit(&file.parent_id, |folder| folder.name = "Moved".into());
        assert_eq!(matter.export().await.unwrap().copied, 1);
        let (restored, item) = matter.only_file();
        assert_eq!((restored, item.id.clone()), (path.clone(), file.id.clone()));

        matter
            .drive
            .edit(&file.id, |item| item.sha256 = Some("edited".into()));
        matter.export().await.unwrap();
        assert_holds(&matter.only_file().1, b"one");

        // Drive never reissues the id of a file deleted for good.
        matter.drive.destroy(&file.id);
        assert_eq!(matter.export().await.unwrap().copied, 1);
        let (again, item) = matter.only_file();
        assert_eq!(again, path);
        assert_ne!(item.id, file.id);
    })
    .await;
}

#[tokio::test]
async fn an_older_run_never_steps_back_from_a_newer_export() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let older = matter.file("notice.txt", b"one").await;
        matter.file("notice.txt", b"two").await;
        matter.export().await.unwrap();
        let stale = assets::find_by_id(&matter.db, older)
            .await
            .unwrap()
            .unwrap();
        let export = Export {
            application_store: &matter.db,
            storage: &matter.storage,
            drive: &matter.drive,
            drive_id: DRIVE,
        };
        let mut remote = Remote {
            items: HashMap::new(),
            folders: HashMap::new(),
        };
        let path = matter.only_file().0;
        let path = path.split_once('/').unwrap().1;
        let copied = export
            .copy_with_retries(&matter.project, path, &stale, &mut remote)
            .await;
        assert!(matches!(copied, Ok(Copied::Unchanged)));
        assert_holds(&matter.only_file().1, b"two");
    })
    .await;
}

#[tokio::test]
async fn one_run_at_a_time_holds_a_projects_lock() {
    with_required_postgres(async {
        let project = Uuid::new_v4();
        let lock = try_lock(project).await.unwrap();
        assert!(lock.is_some());
        assert!(try_lock(project).await.unwrap().is_none());
        assert!(try_lock(Uuid::new_v4()).await.unwrap().is_some());
        drop(lock);
        take_lock(project).await;
    })
    .await;
}

#[tokio::test]
async fn a_drive_open_to_outside_sharing_receives_nothing() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        matter.file("notice.txt", b"one").await;
        matter.drive.allow_outside_sharing(true);
        let refused = matter.export().await;
        assert!(matches!(refused, Err(DriveExportError::SharingAllowed)));
        assert!(matter.drive.files().is_empty());
        begin(matter.project.id, "7.1", SHA).await.unwrap();
        let run = finish(matter.project.id, "7.1", refused).await.unwrap();
        assert_eq!(run.status, RunStatus::Refused);
        assert!(run.report.reason.unwrap().contains("sharing"));
    })
    .await;
}

#[tokio::test]
async fn damaged_bytes_are_never_reported_as_exported() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let id = matter.file("notice.txt", b"one").await;
        matter.drive.corrupt_uploads(1);
        let report = matter.export().await.unwrap();
        assert!(report.failed[0].contains("different bytes"), "{report:?}");
        assert_eq!(matter.export().await.unwrap().copied, 1);
        assert_holds(&matter.only_file().1, b"one");

        let key = assets::find_by_id(&matter.db, id)
            .await
            .unwrap()
            .unwrap()
            .storage_key;
        let file = matter.only_file().1;
        matter.drive.destroy(&file.id);
        matter.objects.corrupt(&key);
        assert!(matter.export().await.unwrap().failed[0].contains("recorded bytes"));
        matter.objects.remove(&key);
        assert!(matter.export().await.unwrap().failed[0].contains("recorded bytes"));
        assert!(matter.drive.files().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_removed_document_is_reported_and_a_purged_one_leaves_drive() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let id = matter.file("notice.txt", b"one").await;
        matter.export().await.unwrap();
        let person = dri_person(&matter.db).await;
        let project = matter.project.id;
        soft_delete(&matter.db, project, id, person, None, Utc::now())
            .await
            .unwrap();
        let report = matter.export().await.unwrap();
        assert_eq!(report.removed.len(), 1);
        assert!(report.removed[0].ends_with("notice.txt"));
        matter.only_file();

        set_legal_hold(&matter.db, project, id, true, Utc::now())
            .await
            .unwrap();
        request_removal(&matter.db, project, &[id]).await.unwrap();
        assert_eq!(
            pending_removals().await.unwrap(),
            [(project, DRIVE.to_string())]
        );
        assert_eq!(matter.export().await.unwrap().purged, 0);
        matter.only_file();

        set_legal_hold(&matter.db, project, id, false, Utc::now())
            .await
            .unwrap();
        matter.drive.refuse_deletes(true);
        assert!(remove_purged(&matter.db, &matter.drive, DRIVE, project)
            .await
            .is_err());
        assert_eq!(pending_removals().await.unwrap().len(), 1);
        matter.drive.refuse_deletes(false);
        let report = matter.export().await.unwrap();
        assert_eq!((report.purged, report.removed.len()), (1, 0));
        assert!(matter.drive.files().is_empty());
        assert!(pending_removals().await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_run_is_recorded_once_and_read_back_by_commit() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let project = matter.project.id;
        assert_eq!(for_commit(project, SHA).await.unwrap(), None);
        assert_eq!(
            begin(project, "7.1", SHA).await.unwrap().status,
            RunStatus::Running
        );
        let done = finish(project, "7.1", Ok(ExportReport::default()))
            .await
            .unwrap();
        assert_eq!(done.status, RunStatus::Exported);
        assert_eq!(begin(project, "7.1", SHA).await.unwrap(), done);

        begin(project, "8.1", SHA).await.unwrap();
        let failed = ExportReport {
            failed: vec!["notice.txt: synthetic".into()],
            ..ExportReport::default()
        };
        finish(project, "8.1", Ok(failed)).await.unwrap();
        assert_eq!(
            for_commit(project, SHA).await.unwrap().unwrap().status,
            RunStatus::Failed
        );
        begin(project, "9.1", SHA).await.unwrap();
        let none = finish_without_destination(project, "9.1").await.unwrap();
        assert_eq!(none.status, RunStatus::NoDestination);
        begin(project, "9.2", SHA).await.unwrap();
        let lost = finish(
            project,
            "9.2",
            Err(DriveExportError::Drive(DriveError::Authentication)),
        )
        .await
        .unwrap();
        assert_eq!(lost.status, RunStatus::Failed);
    })
    .await;
}

/// A Project whose export is running deletes its own purged documents, so the
/// sweep passes it by and takes it on the next turn.
#[tokio::test]
async fn the_sweep_leaves_a_running_projects_documents_to_that_run() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let ids = [
            matter.file("notice.txt", b"one").await,
            matter.file("letter.txt", b"two").await,
        ];
        matter.export().await.unwrap();
        request_removal(&matter.db, matter.project.id, &ids)
            .await
            .unwrap();
        let running = take_lock(matter.project.id).await;
        let sweep = || remove_all_purged(&matter.db, &matter.drive);
        assert_eq!(sweep().await.unwrap(), 0);
        assert_eq!(matter.drive.files().len(), 2);
        drop(running);
        drop(take_lock(matter.project.id).await);
        let unopened = remove_all_purged(&matter.db, &Unopened).await;
        assert_eq!(
            unopened.unwrap(),
            0,
            "a drive that cannot open is tried again"
        );
        drop(take_lock(matter.project.id).await);
        while sweep().await.unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(matter.drive.files().is_empty());
    })
    .await;
}

#[test]
fn the_newest_revision_of_a_document_is_the_one_exported() {
    let older = asset(Some("notice"), "notice.txt", "unclassified");
    let newer = asset(Some("notice"), "notice.txt", "unclassified");
    let newest = newer.id;
    let current = current_documents(vec![older, newer]);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].1.id, newest);
}

fn asset(slug: Option<&str>, filename: &str, kind: &str) -> Asset {
    serde_json::from_value(serde_json::json!({
        "id": Uuid::now_v7(), "storage_key": "key", "content_type": "text/plain",
        "byte_size": 3, "sha256_hex": "00", "visibility": "internal", "slug": slug,
        "filename": filename, "kind": kind,
        "inserted_at": Utc::now(), "updated_at": Utc::now()
    }))
    .unwrap()
}

#[test]
fn documents_that_share_a_path_stay_separate() {
    let first = asset(None, "scan.pdf", "unclassified");
    let second = asset(Some(""), "Scan.pdf", "unclassified");
    let bare = asset(None, "", "unclassified");
    let archive = asset(None, "repository.bundle", "closed_repository");
    let nameless = bare.id.to_string();
    let distinct = format!("Scan ({}).pdf", second.id.simple());
    let paths: Vec<String> = current_documents(vec![second, first, bare, archive])
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert!(paths[0].ends_with("scan.pdf"));
    assert!(paths[1].ends_with(&distinct), "{paths:?}");
    assert!(paths[2].ends_with(&nameless), "{paths:?}");
    assert_eq!(
        distinct_path("README", Uuid::nil()),
        format!("README ({})", Uuid::nil().simple())
    );
}

#[test]
fn only_a_passing_fault_is_tried_again() {
    let api = |status| DriveError::Api {
        action: "synthetic",
        status,
    };
    assert!(is_transient(&api(429)) && is_transient(&api(503)));
    assert!(!is_transient(&api(403)) && !is_transient(&DriveError::TreeBoundary));
}

/// A purge that lands while a run is copying never leaves a copy behind.
#[tokio::test]
async fn a_purge_during_a_run_still_removes_the_copy() {
    with_required_postgres(async {
        let matter = Matter::new().await;
        let id = matter.file("notice.txt", b"one").await;
        let project = matter.project.id;
        let asset = assets::find_by_id(&matter.db, id).await.unwrap().unwrap();
        let export = Export {
            application_store: &matter.db,
            storage: &matter.storage,
            drive: &matter.drive,
            drive_id: DRIVE,
        };
        let mut remote = Remote {
            items: HashMap::new(),
            folders: HashMap::new(),
        };
        export
            .copy_with_retries(&matter.project, "notice.txt", &asset, &mut remote)
            .await
            .unwrap();
        // The purge was requested before the run recorded this document.
        sqlx::query("INSERT INTO drive_export_purge (asset_id, project_id) VALUES ($1, $2)")
            .bind(id)
            .bind(project)
            .execute(PostgresDb::application().await.unwrap().pool())
            .await
            .unwrap();

        let lock = try_lock(project).await.unwrap();
        assert_eq!(
            remove_all_purged(&matter.db, &matter.drive).await.unwrap(),
            0
        );
        drop(lock);
        for _ in 0..600 {
            if remove_all_purged(&matter.db, &matter.drive).await.unwrap() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(matter.drive.files().is_empty());

        // The document's row is still current, and the run it reaches skips it.
        export
            .copy_with_retries(&matter.project, "notice.txt", &asset, &mut remote)
            .await
            .unwrap();
        assert!(matter.drive.files().is_empty());
    })
    .await;
}
