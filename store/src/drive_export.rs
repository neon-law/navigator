//! Copy a Project's current documents to its Firm's Drive Export.
//!
//! Navigator storage stays the authority. A run compares every current
//! document with the shared drive and sends only what is missing or changed,
//! so the first run also fills in older documents and a rerun after an
//! interruption repeats nothing. Each document keeps one Drive file: its id is
//! reserved and recorded before Drive is asked to create it.
//!
//! What a run writes is always the revision current when it holds the
//! Project's lock, never the revision its commit named, and the ledger
//! refuses to step back to an older revision. A late run therefore cannot
//! replace a newer export.
//!
//! A document purged from Navigator leaves Drive too unless a Legal Hold
//! protects it. A document whose pointer was removed stays in Drive and is
//! named in the report for a person to review.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use cloud::drive::{ExportDrive, ExportDrives, ExportItem, ExportPlacement};
use cloud::{DriveError, StorageService};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::assets::{self, Asset};
use crate::postgres::PostgresDb;
use crate::projects::Project;

const LOCK_NAMESPACE: i32 = 1_312_902_745;
const ATTEMPTS: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum DriveExportError {
    #[error("the export drive allows sharing outside its members or outside the organization")]
    SharingAllowed,
    #[error("the export did not finish in time")]
    TimedOut,
    #[error("Drive: {0}")]
    Drive(#[from] DriveError),
    #[error("document: {0}")]
    Asset(#[from] assets::AssetError),
    #[error("project: {0}")]
    Project(#[from] crate::projects::ProjectStoreError),
    #[error("Drive Export records are unavailable")]
    Postgres(#[from] crate::postgres::PostgresError),
    #[error("Drive Export records are unavailable")]
    Database(#[from] sqlx::Error),
}

/// Where one run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    /// Every current document is in Drive.
    Exported,
    /// At least one document is not in Drive.
    Failed,
    /// The drive's sharing settings are too open to receive documents.
    Refused,
    /// The Firm names no export drive.
    NoDestination,
}

impl RunStatus {
    const ALL: [Self; 5] = [
        Self::Running,
        Self::Exported,
        Self::Failed,
        Self::Refused,
        Self::NoDestination,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exported => "exported",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::NoDestination => "no_destination",
        }
    }
}

/// What one run did. Documents are named by their Project path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportReport {
    pub copied: usize,
    pub unchanged: usize,
    /// Purged documents this run deleted from Drive.
    pub purged: usize,
    /// Documents still in Drive that the Project no longer lists.
    pub removed: Vec<String>,
    /// Documents that did not reach Drive.
    pub failed: Vec<String>,
    /// Why the run as a whole stopped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One export run, as CI and `navigator push` read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRun {
    pub commit_sha: String,
    pub status: RunStatus,
    pub report: ExportReport,
}

type RunRow = (String, String, sqlx::types::Json<ExportReport>);

fn run_from((commit_sha, status, report): RunRow) -> ExportRun {
    ExportRun {
        commit_sha,
        status: RunStatus::ALL
            .into_iter()
            .find(|known| known.as_str() == status)
            .expect("invariant: drive_export_run checks its status values"),
        report: report.0,
    }
}

/// Record that the CI run `run_key` asked for an export of `commit_sha`, or
/// return the run already recorded under that key.
///
/// # Errors
/// [`DriveExportError`] when the record cannot be written.
pub async fn begin(
    project_id: Uuid,
    run_key: &str,
    commit_sha: &str,
) -> Result<ExportRun, DriveExportError> {
    let pg = PostgresDb::application().await?;
    Ok(run_from(
        sqlx::query_as(
            "INSERT INTO drive_export_run (project_id, run_key, commit_sha, status)
             VALUES ($1, $2, $3, 'running')
             ON CONFLICT (project_id, run_key) DO UPDATE SET run_key = EXCLUDED.run_key
             RETURNING commit_sha, status, report",
        )
        .bind(project_id)
        .bind(run_key)
        .bind(commit_sha)
        .fetch_one(pg.pool())
        .await?,
    ))
}

/// Record how the run ended.
///
/// # Errors
/// [`DriveExportError`] when the record cannot be written.
pub async fn finish(
    project_id: Uuid,
    run_key: &str,
    outcome: Result<ExportReport, DriveExportError>,
) -> Result<ExportRun, DriveExportError> {
    let (status, report) = match outcome {
        Ok(report) if report.failed.is_empty() => (RunStatus::Exported, report),
        Ok(report) => (RunStatus::Failed, report),
        Err(error) => (
            if matches!(error, DriveExportError::SharingAllowed) {
                RunStatus::Refused
            } else {
                RunStatus::Failed
            },
            ExportReport {
                reason: Some(error.to_string()),
                ..ExportReport::default()
            },
        ),
    };
    set_status(project_id, run_key, status, &report).await
}

/// Record that the Firm has no export drive, so nothing was copied.
///
/// # Errors
/// [`DriveExportError`] when the record cannot be written.
pub async fn finish_without_destination(
    project_id: Uuid,
    run_key: &str,
) -> Result<ExportRun, DriveExportError> {
    set_status(
        project_id,
        run_key,
        RunStatus::NoDestination,
        &ExportReport::default(),
    )
    .await
}

async fn set_status(
    project_id: Uuid,
    run_key: &str,
    status: RunStatus,
    report: &ExportReport,
) -> Result<ExportRun, DriveExportError> {
    let pg = PostgresDb::application().await?;
    Ok(run_from(
        sqlx::query_as(
            "UPDATE drive_export_run SET status = $3, report = $4, finished_at = now()
             WHERE project_id = $1 AND run_key = $2
             RETURNING commit_sha, status, report",
        )
        .bind(project_id)
        .bind(run_key)
        .bind(status.as_str())
        .bind(sqlx::types::Json(report))
        .fetch_one(pg.pool())
        .await?,
    ))
}

/// The latest run recorded for one merge commit.
///
/// # Errors
/// [`DriveExportError`] when the record cannot be read.
pub async fn for_commit(
    project_id: Uuid,
    commit_sha: &str,
) -> Result<Option<ExportRun>, DriveExportError> {
    let pg = PostgresDb::application().await?;
    Ok(sqlx::query_as(
        "SELECT commit_sha, status, report FROM drive_export_run
         WHERE project_id = $1 AND commit_sha = $2 ORDER BY started_at DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(commit_sha)
    .fetch_optional(pg.pool())
    .await?
    .map(run_from))
}

/// Sole permission to write one Project's export. The database connection
/// holds it, so it ends with the process that took it.
pub struct ExportLock(#[allow(dead_code)] sqlx::PgConnection);

/// Take the Project's export lock, or `None` while another run holds it.
///
/// # Errors
/// [`DriveExportError`] when PostgreSQL cannot be reached.
pub async fn try_lock(project_id: Uuid) -> Result<Option<ExportLock>, DriveExportError> {
    let pg = PostgresDb::application().await?;
    let mut connection = pg.pool().acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
        .bind(LOCK_NAMESPACE)
        .bind(project_id.to_string())
        .fetch_one(&mut *connection)
        .await?;
    // A detached connection closes with the lock instead of returning it to the pool.
    Ok(locked.then(|| ExportLock(connection.detach())))
}

/// A document's identity in the ledger. A blank slug names nothing, so rows
/// that share one stay separate documents.
fn document_key(asset: &Asset) -> String {
    asset
        .slug
        .clone()
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(|| asset.id.to_string())
}

/// Each current document with the path it takes in Drive. The oldest document
/// keeps a contested path; a later one carries part of its id.
fn current_documents(rows: Vec<Asset>) -> Vec<(String, Asset)> {
    let closed_repository = rules::kind::Kind::ClosedRepository.as_str();
    let mut current: BTreeMap<String, (Uuid, Asset)> = BTreeMap::new();
    for row in rows {
        if row.kind.as_deref() == Some(closed_repository) {
            continue;
        }
        let entry = current
            .entry(document_key(&row))
            .or_insert_with(|| (row.id, row.clone()));
        entry.0 = entry.0.min(row.id);
        if row.id > entry.1.id {
            entry.1 = row;
        }
    }
    let mut documents: Vec<_> = current.into_values().collect();
    documents.sort_by_key(|(first, _)| *first);
    let mut taken = HashSet::new();
    documents
        .into_iter()
        .map(|(first, asset)| {
            let path = named(&asset)
                .documents_path()
                .split('/')
                .filter(|part| !matches!(*part, "" | "." | ".."))
                .collect::<Vec<_>>()
                .join("/");
            let path = if !path.is_empty() && taken.insert(path.to_lowercase()) {
                path
            } else {
                let distinct = distinct_path(&path, first);
                taken.insert(distinct.to_lowercase());
                distinct
            };
            (path, asset)
        })
        .collect()
}

/// The document under a name Drive can show: its slug, its filename, or its id.
fn named(asset: &Asset) -> Asset {
    let name = [&asset.slug, &asset.filename]
        .into_iter()
        .flatten()
        .find(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| asset.id.to_string());
    Asset {
        slug: Some(name),
        ..asset.clone()
    }
}

fn distinct_path(path: &str, id: Uuid) -> String {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let name = format!("{stem} ({}){extension}", id.simple());
    if folder.is_empty() {
        name.trim_start().to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// One Project's export to one shared drive.
pub struct Export<'a> {
    pub application_store: &'a ApplicationStore,
    pub storage: &'a Arc<dyn StorageService>,
    pub drive: &'a dyn ExportDrive,
    pub drive_id: &'a str,
}

struct LedgerRow {
    drive_item_id: String,
    asset_id: Option<Uuid>,
    exported_at: Option<DateTime<Utc>>,
}

fn ledger_row(
    (drive_item_id, asset_id, exported_at): (String, Option<Uuid>, Option<DateTime<Utc>>),
) -> LedgerRow {
    LedgerRow {
        drive_item_id,
        asset_id,
        exported_at,
    }
}

/// What is already in Drive, and the folders this run has settled.
struct Remote {
    items: HashMap<String, ExportItem>,
    folders: HashMap<String, String>,
}

#[derive(PartialEq, Eq)]
enum Copied {
    Yes,
    Unchanged,
}

impl Export<'_> {
    /// Bring Drive in line with the Project's current documents. The caller
    /// holds the Project's lock.
    ///
    /// # Errors
    /// [`DriveExportError::SharingAllowed`] when the drive could expose the
    /// documents, and the other variants when the run cannot start. A single
    /// document that cannot be copied is named in the report instead.
    pub async fn run(
        &self,
        _lock: &ExportLock,
        project: &Project,
    ) -> Result<ExportReport, DriveExportError> {
        if !self.drive.sharing_is_restricted().await? {
            return Err(DriveExportError::SharingAllowed);
        }
        let mut report = ExportReport {
            purged: remove_purged(
                self.application_store,
                self.drive,
                self.drive_id,
                project.id,
            )
            .await?,
            ..ExportReport::default()
        };
        let mut documents =
            current_documents(assets::for_project(self.application_store, project.id).await?);
        let purged = purged_assets(project.id).await?;
        documents.retain(|(_, asset)| !purged.contains(&asset.id));
        let mut remote = Remote {
            items: self
                .drive
                .list_project(project.id)
                .await?
                .into_iter()
                .map(|item| (item.id.clone(), item))
                .collect(),
            folders: HashMap::new(),
        };
        let mut wanted = BTreeSet::new();
        for (path, asset) in &documents {
            wanted.insert(document_key(asset));
            match self
                .copy_with_retries(project, path, asset, &mut remote)
                .await
            {
                Ok(Copied::Yes) => report.copied += 1,
                Ok(Copied::Unchanged) => report.unchanged += 1,
                Err(reason) => {
                    tracing::warn!(project_id = %project.id, asset_id = %asset.id, reason, "Drive Export: document not copied");
                    report.failed.push(format!("{path}: {reason}"));
                }
            }
        }
        // A purge can land while the run is copying.
        report.purged += remove_purged(
            self.application_store,
            self.drive,
            self.drive_id,
            project.id,
        )
        .await?;
        report.removed = self
            .exported_documents(project.id)
            .await?
            .into_iter()
            .filter(|(key, _)| !wanted.contains(key))
            .map(|(_, path)| path)
            .collect();
        Ok(report)
    }

    async fn exported_documents(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(String, String)>, DriveExportError> {
        let pg = PostgresDb::application().await?;
        Ok(sqlx::query_as(
            "SELECT item_key, COALESCE(path, item_key) FROM drive_export_item
             WHERE project_id = $1 AND drive_id = $2 AND kind = 'document'
               AND exported_at IS NOT NULL
             ORDER BY 2",
        )
        .bind(project_id)
        .bind(self.drive_id)
        .fetch_all(pg.pool())
        .await?)
    }

    async fn copy_with_retries(
        &self,
        project: &Project,
        path: &str,
        asset: &Asset,
        remote: &mut Remote,
    ) -> Result<Copied, String> {
        let mut attempt = 1;
        loop {
            match self.copy(project, path, asset, remote).await {
                Err(CopyError::Export(DriveExportError::Drive(error)))
                    if attempt < ATTEMPTS && is_transient(&error) =>
                {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                    attempt += 1;
                }
                result => return result.map_err(|error| error.to_string()),
            }
        }
    }

    async fn copy(
        &self,
        project: &Project,
        path: &str,
        asset: &Asset,
        remote: &mut Remote,
    ) -> Result<Copied, CopyError> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = self.folder(project, folder, remote).await?;
        let key = document_key(asset);
        let (row, item) = self.locate(project.id, "document", &key, remote).await?;
        if row.asset_id.is_some_and(|exported| exported > asset.id) {
            return Ok(Copied::Unchanged);
        }
        let mut copied = Copied::Unchanged;
        let item = match item {
            Some(item) if holds(&item, asset) => item,
            _ if purged_assets(project.id).await?.contains(&asset.id) => {
                return Ok(Copied::Unchanged);
            }
            existing => {
                let bytes = self.source(asset).await?;
                copied = Copied::Yes;
                let stored = match existing {
                    // An interrupted run may have created the file with an earlier revision.
                    Some(item) => {
                        self.drive
                            .replace_file(&item.id, &asset.content_type, bytes)
                            .await
                    }
                    None => {
                        self.drive
                            .create_file(
                                ExportPlacement {
                                    id: &row.drive_item_id,
                                    project_id: project.id,
                                    parent_id: &parent,
                                    name,
                                },
                                &asset.content_type,
                                bytes,
                            )
                            .await
                    }
                }
                .map_err(DriveExportError::from)?;
                if !holds(&stored, asset) {
                    return Err(CopyError::Mismatch);
                }
                stored
            }
        };
        if item.trashed || item.name != name || item.parent_id != parent {
            self.drive
                .place(&item, name, &parent)
                .await
                .map_err(DriveExportError::from)?;
            copied = Copied::Yes;
        }
        self.record(project.id, "document", &key, path, Some(asset.id))
            .await?;
        Ok(copied)
    }

    /// The document's bytes, checked against the digest Navigator recorded.
    async fn source(&self, asset: &Asset) -> Result<Vec<u8>, CopyError> {
        let bytes = self
            .storage
            .get(&asset.storage_key)
            .await
            .map_err(|_| CopyError::Source)?
            .bytes;
        if assets::sha256_hex(&bytes) != asset.sha256_hex {
            return Err(CopyError::Source);
        }
        Ok(bytes)
    }

    /// The Drive folder for `path` below the Project's own folder, created or
    /// put back where it belongs as needed.
    async fn folder(
        &self,
        project: &Project,
        path: &str,
        remote: &mut Remote,
    ) -> Result<String, DriveExportError> {
        let mut parent = self.drive_id.to_string();
        let mut key = String::new();
        let parts = std::iter::once(project.code.as_str())
            .chain(path.split('/').filter(|part| !part.is_empty()));
        for (depth, name) in parts.enumerate() {
            if depth > 0 {
                key = format!("{key}/{name}");
            }
            if let Some(id) = remote.folders.get(&key) {
                parent.clone_from(id);
                continue;
            }
            let (row, item) = self.locate(project.id, "folder", &key, remote).await?;
            let item = match item {
                Some(item) => item,
                None => {
                    self.drive
                        .create_export_folder(ExportPlacement {
                            id: &row.drive_item_id,
                            project_id: project.id,
                            parent_id: &parent,
                            name,
                        })
                        .await?
                }
            };
            if item.trashed || item.name != name || item.parent_id != parent {
                self.drive.place(&item, name, &parent).await?;
            }
            self.record(project.id, "folder", &key, &key, None).await?;
            remote.folders.insert(key.clone(), item.id.clone());
            parent = item.id;
        }
        Ok(parent)
    }

    /// The ledger's Drive id for an item and what Drive holds under it. An id
    /// is reserved and recorded before anything is created with it. An item
    /// that was exported and then deleted from Drive for good gets a new id,
    /// because Drive never gives an old one back.
    async fn locate(
        &self,
        project_id: Uuid,
        kind: &str,
        key: &str,
        remote: &Remote,
    ) -> Result<(LedgerRow, Option<ExportItem>), DriveExportError> {
        let pg = PostgresDb::application().await?;
        let found = sqlx::query_as(
            "SELECT drive_item_id, asset_id, exported_at FROM drive_export_item
             WHERE project_id = $1 AND drive_id = $2 AND kind = $3 AND item_key = $4",
        )
        .bind(project_id)
        .bind(self.drive_id)
        .bind(kind)
        .bind(key)
        .fetch_optional(pg.pool())
        .await?
        .map(ledger_row);
        if let Some(row) = found {
            let item = match remote.items.get(&row.drive_item_id) {
                Some(item) => Some(item.clone()),
                None => self.drive.item(&row.drive_item_id).await?,
            };
            if item.is_some() || row.exported_at.is_none() {
                return Ok((row, item));
            }
        }
        let row = sqlx::query_as(
            "INSERT INTO drive_export_item (project_id, drive_id, kind, item_key, drive_item_id)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (project_id, drive_id, kind, item_key)
             DO UPDATE SET drive_item_id = EXCLUDED.drive_item_id, exported_at = NULL
             RETURNING drive_item_id, asset_id, exported_at",
        )
        .bind(project_id)
        .bind(self.drive_id)
        .bind(kind)
        .bind(key)
        .bind(self.drive.allocate_id().await?)
        .fetch_one(pg.pool())
        .await?;
        Ok((ledger_row(row), None))
    }

    async fn record(
        &self,
        project_id: Uuid,
        kind: &str,
        key: &str,
        path: &str,
        asset_id: Option<Uuid>,
    ) -> Result<(), DriveExportError> {
        let pg = PostgresDb::application().await?;
        sqlx::query(
            "UPDATE drive_export_item SET asset_id = $5, path = $6, exported_at = now()
             WHERE project_id = $1 AND drive_id = $2 AND kind = $3 AND item_key = $4
               AND (asset_id IS NULL OR asset_id <= $5)",
        )
        .bind(project_id)
        .bind(self.drive_id)
        .bind(kind)
        .bind(key)
        .bind(asset_id)
        .bind(path)
        .execute(pg.pool())
        .await?;
        Ok(())
    }
}

/// Why one document is not in Drive.
#[derive(Debug, thiserror::Error)]
enum CopyError {
    #[error("Navigator storage does not hold the document's recorded bytes")]
    Source,
    #[error("Drive stored different bytes")]
    Mismatch,
    #[error(transparent)]
    Export(#[from] DriveExportError),
}

fn holds(item: &ExportItem, asset: &Asset) -> bool {
    item.sha256.as_deref() == Some(asset.sha256_hex.as_str())
        && item.size_bytes == u64::try_from(asset.byte_size).ok()
}

fn is_transient(error: &DriveError) -> bool {
    matches!(
        error,
        DriveError::Request { .. }
            | DriveError::Response { .. }
            | DriveError::Api {
                status: 429 | 500..,
                ..
            }
    )
}

/// Ask for the documents `asset_ids` belong to to leave every export drive.
/// A purge records this before it destroys the bytes, so a Drive outage only
/// delays the deletion.
///
/// # Errors
/// [`DriveExportError`] when the request cannot be recorded.
pub async fn request_removal(
    application_store: &ApplicationStore,
    project_id: Uuid,
    asset_ids: &[Uuid],
) -> Result<(), DriveExportError> {
    let keys: Vec<String> = assets::find_by_ids(application_store, asset_ids)
        .await?
        .iter()
        .map(document_key)
        .collect();
    let pg = PostgresDb::application().await?;
    sqlx::query(
        "INSERT INTO drive_export_purge (asset_id, project_id) SELECT unnest($1::uuid[]), $2
         ON CONFLICT DO NOTHING",
    )
    .bind(asset_ids)
    .bind(project_id)
    .execute(pg.pool())
    .await?;
    sqlx::query(
        "UPDATE drive_export_item SET removal_requested_at = COALESCE(removal_requested_at, now())
         WHERE project_id = $1 AND kind = 'document' AND item_key = ANY($2)",
    )
    .bind(project_id)
    .bind(&keys)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Revisions a purge covers. A governed expunge can leave the document's row
/// in place, and its bytes when another matter needs them, so the export
/// skips these by id.
async fn purged_assets(project_id: Uuid) -> Result<HashSet<Uuid>, DriveExportError> {
    let pg = PostgresDb::application().await?;
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT asset_id FROM drive_export_purge WHERE project_id = $1")
            .bind(project_id)
            .fetch_all(pg.pool())
            .await?;
    Ok(ids.into_iter().collect())
}

/// Delete every pending purged document, drive by drive. A failure is logged
/// and stays recorded for the next pass.
///
/// # Errors
/// [`DriveExportError`] when the ledger cannot be read.
pub async fn remove_all_purged(
    application_store: &ApplicationStore,
    drives: &dyn ExportDrives,
) -> Result<usize, DriveExportError> {
    let mut removed = 0;
    for (project_id, drive_id) in pending_removals().await? {
        // A running export deletes purged documents itself when it ends.
        let Some(_lock) = try_lock(project_id).await? else {
            continue;
        };
        let result = match drives.open(&drive_id).await {
            Ok(drive) => {
                remove_purged(application_store, drive.as_ref(), &drive_id, project_id).await
            }
            Err(error) => Err(error.into()),
        };
        match result {
            Ok(count) => removed += count,
            Err(error) => {
                tracing::warn!(%project_id, %error, "Drive Export: purged document not yet deleted");
            }
        }
    }
    Ok(removed)
}

/// Every Project and drive with a purged document still to delete.
async fn pending_removals() -> Result<Vec<(Uuid, String)>, DriveExportError> {
    let pg = PostgresDb::application().await?;
    Ok(sqlx::query_as(
        "SELECT DISTINCT project_id, drive_id FROM drive_export_item
         WHERE removal_requested_at IS NOT NULL
            OR asset_id IN (SELECT asset_id FROM drive_export_purge)
         ORDER BY project_id, drive_id",
    )
    .fetch_all(pg.pool())
    .await?)
}

/// Delete the Project's purged documents from one drive, except those a Legal
/// Hold protects. Returns how many left.
///
/// # Errors
/// [`DriveExportError`] when a deletion fails; it stays recorded for the next pass.
pub async fn remove_purged(
    application_store: &ApplicationStore,
    drive: &dyn ExportDrive,
    drive_id: &str,
    project_id: Uuid,
) -> Result<usize, DriveExportError> {
    let pg = PostgresDb::application().await?;
    let pending: Vec<(String, String)> = sqlx::query_as(
        "SELECT item_key, drive_item_id FROM drive_export_item
         WHERE project_id = $1 AND drive_id = $2 AND (removal_requested_at IS NOT NULL
            OR asset_id IN (SELECT asset_id FROM drive_export_purge WHERE project_id = $1))
         ORDER BY item_key",
    )
    .bind(project_id)
    .bind(drive_id)
    .fetch_all(pg.pool())
    .await?;
    if pending.is_empty() {
        return Ok(0);
    }
    let held: HashSet<String> =
        assets::for_project_including_deleted(application_store, project_id)
            .await?
            .iter()
            .filter(|asset| asset.legal_hold_at.is_some())
            .map(document_key)
            .collect();
    let mut removed = 0;
    for (key, drive_item_id) in pending {
        if held.contains(&key) {
            continue;
        }
        drive.delete(&drive_item_id).await?;
        sqlx::query("DELETE FROM drive_export_item WHERE drive_id = $1 AND drive_item_id = $2")
            .bind(drive_id)
            .bind(&drive_item_id)
            .execute(pg.pool())
            .await?;
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
