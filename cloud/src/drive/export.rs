//! Writing a Firm's Drive Export to its shared drive.
//!
//! An export only ever writes. It addresses each item by the id Navigator
//! reserved before creating it, so a retry finds the item it already made,
//! and it checks what Drive stored against Navigator's own SHA-256.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use uuid::Uuid;

use super::{
    DriveError, DriveWorkspace, DriveWorkspaceConfig, GoogleDrive, DRIVE_BASE_URL, DRIVE_SCOPE,
    FOLDER_MIME_TYPE,
};

/// The private Drive property that names the Project an exported item belongs to.
const PROJECT_PROPERTY: &str = "navigatorProject";
const ITEM_FIELDS: &str = "id,name,mimeType,size,sha256Checksum,driveId,parents,trashed";
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// One item Navigator placed in an export drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportItem {
    pub id: String,
    pub name: String,
    pub parent_id: String,
    pub trashed: bool,
    pub size_bytes: Option<u64>,
    /// Drive's own lowercase hex SHA-256 of the stored bytes; absent for a folder.
    pub sha256: Option<String>,
}

/// Where a new item goes, under an id [`ExportDrive::allocate_id`] reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportPlacement<'a> {
    pub id: &'a str,
    pub project_id: Uuid,
    pub parent_id: &'a str,
    pub name: &'a str,
}

/// The write side of one export shared drive.
#[async_trait]
pub trait ExportDrive: Send + Sync {
    /// Whether only members of the drive, and only people inside the
    /// organization, can be given its files.
    async fn sharing_is_restricted(&self) -> Result<bool, DriveError>;
    async fn allocate_id(&self) -> Result<String, DriveError>;
    /// Every untrashed item exported for `project_id`. Drive's index can lag
    /// a recent write, so an absent item is looked up by id before it is
    /// treated as missing.
    async fn list_project(&self, project_id: Uuid) -> Result<Vec<ExportItem>, DriveError>;
    async fn item(&self, id: &str) -> Result<Option<ExportItem>, DriveError>;
    /// Create the folder, or return the one an interrupted run already created.
    async fn create_export_folder(&self, at: ExportPlacement<'_>)
        -> Result<ExportItem, DriveError>;
    /// Create the file, or return the one an interrupted run already created.
    async fn create_file(
        &self,
        at: ExportPlacement<'_>,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError>;
    /// Replace the bytes of an existing file; its id stays the same.
    async fn replace_file(
        &self,
        id: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError>;
    /// Restore the item to `name` under `parent_id`, out of the trash.
    async fn place(
        &self,
        item: &ExportItem,
        name: &str,
        parent_id: &str,
    ) -> Result<ExportItem, DriveError>;
    /// Delete the file permanently. A file that is already gone is a success.
    async fn delete(&self, id: &str) -> Result<(), DriveError>;
}

/// Opens the export drive a Firm chose.
#[async_trait]
pub trait ExportDrives: Send + Sync {
    async fn open(&self, drive_id: &str) -> Result<Arc<dyn ExportDrive>, DriveError>;
}

/// Export drives in Google Drive, reached as the deployment's Drive account.
pub struct GoogleExportDrives;

#[async_trait]
impl ExportDrives for GoogleExportDrives {
    async fn open(&self, drive_id: &str) -> Result<Arc<dyn ExportDrive>, DriveError> {
        Ok(Arc::new(GoogleDrive::for_export(drive_id).await?))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiItem {
    id: String,
    name: String,
    size: Option<String>,
    sha256_checksum: Option<String>,
    drive_id: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default)]
    trashed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiItems {
    #[serde(default)]
    files: Vec<ApiItem>,
    next_page_token: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Restrictions {
    domain_users_only: bool,
    drive_members_only: bool,
}

#[derive(Deserialize)]
struct SharedDrive {
    #[serde(default)]
    restrictions: Restrictions,
}

async fn json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    action: &'static str,
) -> Result<T, DriveError> {
    response
        .json()
        .await
        .map_err(|source| DriveError::Response { action, source })
}

impl GoogleDrive {
    /// A client for one Firm's export shared drive, signed in as the
    /// deployment's Drive service account.
    ///
    /// # Errors
    /// [`DriveError::MissingConfig`] when the deployment configures no Drive
    /// account, and [`DriveError::TreeBoundary`] when `drive_id` is the
    /// Projects drive that ingest reads.
    pub async fn for_export(drive_id: &str) -> Result<Self, DriveError> {
        let config = DriveWorkspaceConfig::from_env(DriveWorkspace::NeonLaw)?;
        if config.projects_drive_id == drive_id {
            return Err(DriveError::TreeBoundary);
        }
        let token_source = crate::delegation::WorkspaceDelegation {
            service_account: config.service_account,
            delegated_user: config.delegated_user,
        }
        .token_source(&[DRIVE_SCOPE])
        .await
        .map_err(|_| DriveError::Authentication)?;
        Ok(Self::from_parts(
            drive_id.to_string(),
            token_source,
            DRIVE_BASE_URL,
        ))
    }

    fn upload_url(&self) -> String {
        self.base_url.strip_suffix("/drive/v3").map_or_else(
            || format!("{}/upload/files", self.base_url),
            |host| format!("{host}/upload/drive/v3/files"),
        )
    }

    /// Accept only an item of this shared drive.
    fn export_item(&self, item: ApiItem) -> Result<ExportItem, DriveError> {
        let [parent_id] = item.parents.as_slice() else {
            return Err(DriveError::TreeBoundary);
        };
        if item.drive_id.as_deref() != Some(self.projects_drive_id.as_str()) {
            return Err(DriveError::TreeBoundary);
        }
        Ok(ExportItem {
            parent_id: parent_id.clone(),
            size_bytes: item.size.and_then(|size| size.parse().ok()),
            sha256: item.sha256_checksum,
            id: item.id,
            name: item.name,
            trashed: item.trashed,
        })
    }

    async fn send_item(
        &self,
        request: reqwest::RequestBuilder,
        action: &'static str,
    ) -> Result<ExportItem, DriveError> {
        let response = Self::checked(
            request
                .bearer_auth(self.token().await?)
                .query(&[("supportsAllDrives", "true"), ("fields", ITEM_FIELDS)])
                .send()
                .await,
            action,
        )?;
        self.export_item(json(response, action).await?)
    }

    /// The item a create request made, or the one that already holds its id.
    async fn created(
        &self,
        id: &str,
        created: Result<ExportItem, DriveError>,
    ) -> Result<ExportItem, DriveError> {
        match created {
            Err(DriveError::Api { status: 409, .. }) => {
                self.item(id).await?.ok_or(DriveError::TreeBoundary)
            }
            other => other,
        }
    }

    /// Send `bytes` through an upload session. Drive stores nothing until the
    /// whole body has arrived, so an interrupted upload leaves no partial file.
    async fn upload(
        &self,
        session: reqwest::RequestBuilder,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError> {
        const ACTION: &str = "uploading exported file";
        let started = Self::checked(
            session
                .bearer_auth(self.token().await?)
                .query(&[
                    ("uploadType", "resumable"),
                    ("supportsAllDrives", "true"),
                    ("fields", ITEM_FIELDS),
                ])
                .header("X-Upload-Content-Type", content_type)
                .header("X-Upload-Content-Length", bytes.len())
                .send()
                .await,
            "starting exported file upload",
        )?;
        let location = started
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or(DriveError::TreeBoundary)?
            .to_string();
        let stored = Self::checked(
            self.http
                .put(location)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .timeout(UPLOAD_TIMEOUT)
                .body(bytes)
                .send()
                .await,
            ACTION,
        )?;
        self.export_item(json(stored, ACTION).await?)
    }
}

fn metadata(at: ExportPlacement<'_>) -> serde_json::Value {
    serde_json::json!({
        "id": at.id,
        "name": at.name,
        "parents": [at.parent_id],
        "appProperties": { PROJECT_PROPERTY: at.project_id },
    })
}

#[async_trait]
impl ExportDrive for GoogleDrive {
    async fn sharing_is_restricted(&self) -> Result<bool, DriveError> {
        const ACTION: &str = "reading export drive restrictions";
        let response = Self::checked(
            self.http
                .get(format!(
                    "{}/drives/{}",
                    self.base_url, self.projects_drive_id
                ))
                .bearer_auth(self.token().await?)
                .query(&[("fields", "restrictions")])
                .send()
                .await,
            ACTION,
        )?;
        let restrictions = json::<SharedDrive>(response, ACTION).await?.restrictions;
        Ok(restrictions.domain_users_only && restrictions.drive_members_only)
    }

    async fn allocate_id(&self) -> Result<String, DriveError> {
        self.tree_allocate_id().await
    }

    async fn list_project(&self, project_id: Uuid) -> Result<Vec<ExportItem>, DriveError> {
        const ACTION: &str = "listing exported items";
        let query = format!(
            "appProperties has {{ key='{PROJECT_PROPERTY}' and value='{project_id}' }} \
             and trashed = false"
        );
        let mut items = Vec::new();
        let mut page_token: Option<String> = None;
        let mut seen = BTreeSet::new();
        loop {
            let mut request = self
                .http
                .get(self.files_url())
                .bearer_auth(self.token().await?)
                .query(&[
                    ("q", query.as_str()),
                    ("corpora", "drive"),
                    ("driveId", self.projects_drive_id.as_str()),
                    ("includeItemsFromAllDrives", "true"),
                    ("supportsAllDrives", "true"),
                    ("pageSize", "1000"),
                    ("fields", &format!("nextPageToken,files({ITEM_FIELDS})")),
                ]);
            if let Some(token) = &page_token {
                request = request.query(&[("pageToken", token)]);
            }
            let page: ApiItems = json(Self::checked(request.send().await, ACTION)?, ACTION).await?;
            for item in page.files {
                items.push(self.export_item(item)?);
            }
            match page.next_page_token {
                None => return Ok(items),
                Some(token) if seen.insert(token.clone()) => page_token = Some(token),
                Some(_) => return Err(DriveError::TreeBoundary),
            }
        }
    }

    async fn item(&self, id: &str) -> Result<Option<ExportItem>, DriveError> {
        match self
            .send_item(self.http.get(self.file_url(id)), "reading exported item")
            .await
        {
            Ok(item) => Ok(Some(item)),
            Err(DriveError::Api { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn create_export_folder(
        &self,
        at: ExportPlacement<'_>,
    ) -> Result<ExportItem, DriveError> {
        let mut body = metadata(at);
        body["mimeType"] = FOLDER_MIME_TYPE.into();
        let created = self
            .send_item(
                self.http.post(self.files_url()).json(&body),
                "creating export folder",
            )
            .await;
        self.created(at.id, created).await
    }

    async fn create_file(
        &self,
        at: ExportPlacement<'_>,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError> {
        let session = self.http.post(self.upload_url()).json(&metadata(at));
        let created = self.upload(session, content_type, bytes).await;
        self.created(at.id, created).await
    }

    async fn replace_file(
        &self,
        id: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError> {
        let session = self
            .http
            .patch(format!("{}/{id}", self.upload_url()))
            .json(&serde_json::json!({}));
        self.upload(session, content_type, bytes).await
    }

    async fn place(
        &self,
        item: &ExportItem,
        name: &str,
        parent_id: &str,
    ) -> Result<ExportItem, DriveError> {
        let mut request = self.http.patch(self.file_url(&item.id));
        if item.parent_id != parent_id {
            request = request.query(&[
                ("addParents", parent_id),
                ("removeParents", item.parent_id.as_str()),
            ]);
        }
        self.send_item(
            request.json(&serde_json::json!({ "name": name, "trashed": false })),
            "placing exported item",
        )
        .await
    }

    async fn delete(&self, id: &str) -> Result<(), DriveError> {
        let deleted = Self::checked(
            self.http
                .delete(self.file_url(id))
                .bearer_auth(self.token().await?)
                .query(&[("supportsAllDrives", "true")])
                .send()
                .await,
            "deleting exported file",
        );
        match deleted {
            Ok(_) | Err(DriveError::Api { status: 404, .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// In-memory export drive for store and portal tests.
#[derive(Clone, Default)]
pub struct FakeExportDrive {
    state: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
struct FakeState {
    open_sharing: bool,
    next_id: usize,
    items: BTreeMap<String, (Uuid, ExportItem)>,
    unlisted: BTreeSet<String>,
    lost_replies: usize,
    refused_uploads: usize,
    corrupt_uploads: usize,
    refuse_deletes: bool,
    uploads: usize,
}

impl FakeExportDrive {
    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Let the drive's files be shared with anyone, or restrict them again.
    pub fn allow_outside_sharing(&self, open: bool) {
        self.state().open_sharing = open;
    }

    /// Store the next `count` uploads but lose the reply, as a dropped connection does.
    pub fn lose_replies(&self, count: usize) {
        self.state().lost_replies = count;
    }

    /// Refuse the next `count` uploads before storing anything.
    pub fn refuse_uploads(&self, count: usize) {
        self.state().refused_uploads = count;
    }

    /// Store damaged bytes for the next `count` uploads.
    pub fn corrupt_uploads(&self, count: usize) {
        self.state().corrupt_uploads = count;
    }

    pub fn refuse_deletes(&self, refuse: bool) {
        self.state().refuse_deletes = refuse;
    }

    /// Leave `id` out of listings, as Drive's lagging index does.
    pub fn hide_from_listing(&self, id: &str) {
        self.state().unlisted.insert(id.to_string());
    }

    /// Change an item the way a person working in Drive could.
    pub fn edit(&self, id: &str, edit: impl FnOnce(&mut ExportItem)) {
        if let Some((_, item)) = self.state().items.get_mut(id) {
            edit(item);
        }
    }

    /// Remove an item for good, the way a drive manager could.
    pub fn destroy(&self, id: &str) {
        self.state().items.remove(id);
    }

    #[must_use]
    pub fn uploads(&self) -> usize {
        self.state().uploads
    }

    /// Every file as `folder/…/name`, with its item.
    #[must_use]
    pub fn files(&self) -> Vec<(String, ExportItem)> {
        let state = self.state();
        let mut files: Vec<_> = state
            .items
            .values()
            .filter(|(_, item)| item.sha256.is_some())
            .map(|(_, item)| {
                let mut path = item.name.clone();
                let mut parent = &item.parent_id;
                while let Some((_, folder)) = state.items.get(parent) {
                    path = format!("{}/{path}", folder.name);
                    parent = &folder.parent_id;
                }
                (path, item.clone())
            })
            .collect();
        files.sort_by(|left, right| left.0.cmp(&right.0));
        files
    }
}

#[async_trait]
impl ExportDrives for FakeExportDrive {
    async fn open(&self, _drive_id: &str) -> Result<Arc<dyn ExportDrive>, DriveError> {
        Ok(Arc::new(self.clone()))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

const fn fake_failure(status: u16) -> DriveError {
    DriveError::Api {
        action: "uploading exported file",
        status,
    }
}

impl FakeState {
    fn store(&mut self, project_id: Uuid, item: ExportItem) -> Result<ExportItem, DriveError> {
        self.items
            .insert(item.id.clone(), (project_id, item.clone()));
        if item.sha256.is_some() && self.lost_replies > 0 {
            self.lost_replies -= 1;
            return Err(fake_failure(503));
        }
        Ok(item)
    }

    fn receive(&mut self, mut bytes: Vec<u8>) -> Result<(Option<u64>, Option<String>), DriveError> {
        if self.refused_uploads > 0 {
            self.refused_uploads -= 1;
            return Err(fake_failure(503));
        }
        if self.corrupt_uploads > 0 {
            self.corrupt_uploads -= 1;
            bytes.push(0);
        }
        self.uploads += 1;
        Ok((u64::try_from(bytes.len()).ok(), Some(sha256_hex(&bytes))))
    }
}

#[async_trait]
impl ExportDrive for FakeExportDrive {
    async fn sharing_is_restricted(&self) -> Result<bool, DriveError> {
        Ok(!self.state().open_sharing)
    }

    async fn allocate_id(&self) -> Result<String, DriveError> {
        let mut state = self.state();
        state.next_id += 1;
        Ok(format!("export-{}", state.next_id))
    }

    async fn list_project(&self, project_id: Uuid) -> Result<Vec<ExportItem>, DriveError> {
        let state = self.state();
        Ok(state
            .items
            .values()
            .filter(|(project, item)| {
                *project == project_id && !item.trashed && !state.unlisted.contains(&item.id)
            })
            .map(|(_, item)| item.clone())
            .collect())
    }

    async fn item(&self, id: &str) -> Result<Option<ExportItem>, DriveError> {
        Ok(self.state().items.get(id).map(|(_, item)| item.clone()))
    }

    async fn create_export_folder(
        &self,
        at: ExportPlacement<'_>,
    ) -> Result<ExportItem, DriveError> {
        let mut state = self.state();
        if let Some((_, item)) = state.items.get(at.id) {
            return Ok(item.clone());
        }
        state.store(at.project_id, new_item(at, None, None))
    }

    async fn create_file(
        &self,
        at: ExportPlacement<'_>,
        _content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError> {
        let mut state = self.state();
        if let Some((_, item)) = state.items.get(at.id) {
            return Ok(item.clone());
        }
        let (size, sha256) = state.receive(bytes)?;
        state.store(at.project_id, new_item(at, size, sha256))
    }

    async fn replace_file(
        &self,
        id: &str,
        _content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ExportItem, DriveError> {
        let mut state = self.state();
        let (project_id, mut item) = state.items.get(id).cloned().ok_or(fake_failure(404))?;
        (item.size_bytes, item.sha256) = state.receive(bytes)?;
        state.store(project_id, item)
    }

    async fn place(
        &self,
        item: &ExportItem,
        name: &str,
        parent_id: &str,
    ) -> Result<ExportItem, DriveError> {
        let mut state = self.state();
        let (_, stored) = state.items.get_mut(&item.id).ok_or(fake_failure(404))?;
        stored.name = name.to_string();
        stored.parent_id = parent_id.to_string();
        stored.trashed = false;
        Ok(stored.clone())
    }

    async fn delete(&self, id: &str) -> Result<(), DriveError> {
        let mut state = self.state();
        if state.refuse_deletes {
            return Err(fake_failure(403));
        }
        state.items.remove(id);
        Ok(())
    }
}

fn new_item(at: ExportPlacement<'_>, size: Option<u64>, sha256: Option<String>) -> ExportItem {
    ExportItem {
        id: at.id.to_string(),
        name: at.name.to_string(),
        parent_id: at.parent_id.to_string(),
        trashed: false,
        size_bytes: size,
        sha256,
    }
}

#[cfg(test)]
mod tests;
