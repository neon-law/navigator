//! Cloud-provider abstractions for the Neon Law Navigator workspace.
//!
//! This is the one crate that depends on a cloud-provider SDK
//! (`google-cloud-storage`). Everything else in the workspace
//! depends on the [`StorageService`] trait and stays
//! provider-agnostic.
//!
//! Two backends ship behind the trait:
//!
//! - [`FsStorage`] (in [`fs`]) writes to a filesystem directory —
//!   used by local dev, the integration test rig, and small
//!   production deployments where a single PVC is enough.
//! - [`GcsStorage`] writes to Google Cloud Storage.
//! - [`S3Storage`] writes to the object store or any conforming S3-compatible service.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use thiserror::Error;

pub mod archives_project;
pub mod attachment_scanner;
pub mod audio;
pub mod calendar;
pub mod contacts;
pub mod delegation;
pub mod drive;
pub mod forge;
#[cfg(feature = "forge-sync")]
pub mod forge_sync;
pub mod forgejo_forge;
pub mod forgejo_governance;
pub mod forgejo_operator;
pub mod forgejo_organization;
pub mod forgejo_push_analysis;
pub mod forgejo_user_keys;
pub mod fs;
pub mod gcloud;
pub mod gcs;
#[cfg(feature = "git-bundle")]
pub mod git_bundle;
pub mod kms;
pub mod notion;
pub mod notion_reconcile;
pub mod pull_request_notice;
pub mod redirect;
pub mod s3;
pub mod slack;
pub mod speech;
#[cfg(test)]
mod test_http;
pub mod vertex;
pub use model::{forgejo_projection, workspace};

pub use audio::{decode_to_mono_pcm16, AudioError, DecodedAudio};
pub use calendar::{
    AttorneyCalendars, CalendarError, CalendarGap, CalendarMember, CalendarRole, CalendarService,
    CalendarWindow, EventRead, FakeAttorneyCalendars, FakeCalendar, FreeBusyBlock, GoogleCalendar,
    ProjectCalendar, ProjectCalendarEvent, ProjectCalendarEventTime, CALENDAR_EVENTS_SCOPE,
    CALENDAR_FREEBUSY_SCOPE,
};
pub use contacts::{
    ContactBook, ContactBooks, ContactPhone, ContactsError, FakeContactBooks, GoogleContactBooks,
    ManagedContact, StoredContact,
};
pub use drive::{
    md5_hex, DriveError, DriveFile, DriveFileDownload, DriveFolder, DriveMember, DriveMemberKind,
    DriveRole, DriveService, DriveWorkspace, DriveWorkspaceConfig, FakeDrive, GoogleDrive,
    MAX_DRIVE_DOWNLOAD_BYTES,
};
pub use forge::{
    FakeForge, ForgeError, ForgeRepository, ForgeService, GitHubForge, GITHUB_API_BASE_ENV,
    GITHUB_TOKEN_ENV, NAVIGATOR_GITHUB_APP_ID_ENV, NAVIGATOR_GITHUB_APP_PRIVATE_KEY_ENV,
    NAVIGATOR_GITHUB_INSTALLATION_ID_ENV, NAVIGATOR_GITHUB_TOKEN_ENV,
};
pub use forgejo_forge::ForgejoForge;
pub use fs::FsStorage;
pub use gcs::{GcsStorage, GcsStorageConfig};
pub use kms::{
    open, runtime_kms_from_env, seal, AdcTokenSource, FakeKms, GoogleKms, GoogleKmsConfig,
    KmsContext, KmsError, KmsTokenSource, NoRuntimeKms, RuntimeKms, WrappedDataKey,
    RUNTIME_KMS_KEY_ENV,
};
pub use notion::{
    ensure_private_page, extract_page_id as notion_page_id_from_url, FakeNotion, NotionClient,
    NotionError, NotionPage, NotionService,
};
pub use notion_reconcile::{
    reconcile as reconcile_notion_project, NotionPageSnapshot, NotionProjectInput,
    NotionRepairDecision,
};
pub use s3::{S3Storage, S3StorageConfig};
pub use slack::{
    blocks_to_fallback_text, channel_url as slack_channel_url, converge_recorded_channel,
    ensure_private_channel, labels_slack_from_staging_env, labels_slack_from_staging_from,
    outbound_slack_text, ChannelLifecycle, FakeSlack, SlackChannel as FirmSlackChannel,
    SlackClient, SlackError, SlackMemberId, SlackService, SLACK_STAGING_MARK,
};
pub use speech::{GoogleSpeechConfig, GoogleSpeechTranscriptProvider, SpeechError};
pub use vertex::{
    ClaudeChatRequest, ClaudeMessage, ClaudeReply, ClaudeRole, ClaudeToolResult, ClaudeToolUse,
    ClaudeVertexAdapter, EmbeddingRequest, EmbeddingTask, GeminiVertexAdapter, MetadataTokenSource,
    StaticTokenSource, VertexError, VertexRequest, VertexResponse, VertexTokenSource,
    DEFAULT_CLAUDE_CHAT_LOCATION, DEFAULT_CLAUDE_CHAT_MODEL, DEFAULT_GEMINI_SUMMARY_LOCATION,
    DEFAULT_GEMINI_SUMMARY_MODEL, DEFAULT_GEMINI_TRIAGE_LOCATION, DEFAULT_GEMINI_TRIAGE_MODEL,
    DEFAULT_METADATA_TOKEN_URL,
};
pub use workspace::{
    documents_prefix, is_navigator_repository, is_valid_slug, DeploymentWorkspace,
    DriveCoordinates, DriveSetup, GoogleWorkspace, WorkspaceConfig, WorkspaceConfigError,
    WorkspaceCustomer, DEFAULT_GIT_HOST, NAVIGATOR_E2E_BOT_EMAIL, NAVIGATOR_E2E_BOT_PERSON_ID,
    NAVIGATOR_E2E_EXPECTED_REPOSITORY, NAVIGATOR_GCP_PROJECT_ID, NAVIGATOR_GITHUB_ORG,
    NAVIGATOR_GIT_HOST, NAVIGATOR_REPOSITORY_URL, PORTAL_MOUNT_SEGMENT, RESERVED_PROJECT_CODES,
    SLUG_MAX_LEN,
};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("io error on {key}: {source}")]
    Io {
        key: String,
        #[source]
        source: std::io::Error,
    },
    #[error("object not found: {0}")]
    NotFound(String),
    #[error("missing required env var: {0}")]
    MissingEnv(&'static str),
    #[error("gcs error on {key}: {message}")]
    Gcs { key: String, message: String },
    #[error("s3 error on {key}: {message}")]
    S3 { key: String, message: String },
    /// The backend does not support this operation. Returned by
    /// [`FsStorage::signed_url`] — local filesystem objects don't
    /// have a network address to sign. Callers fall back to
    /// proxying the bytes through the app.
    #[error("operation not supported on this storage backend: {0}")]
    Unsupported(&'static str),
    /// The archived-projects lane named a bucket or root another lane uses.
    #[error("the archived-projects lane must not share {0}")]
    SharedArchiveBucket(&'static str),
}

#[derive(Debug, Clone)]
pub struct StoredObject {
    pub key: String,
    pub bytes: Vec<u8>,
    pub content_type: String,
    /// When the backend last wrote the object, where it records one. The
    /// public-assets route sends it as `Last-Modified`.
    pub modified: Option<std::time::SystemTime>,
}

/// One object returned by [`StorageService::list`] — its key and byte size,
/// without the bytes. Enough for the nightly Iceberg authoring to build a
/// manifest entry (path + `file_size_in_bytes`) per data file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectListing {
    pub key: String,
    pub size_bytes: u64,
}

/// Metadata for one object, without its bytes.
///
/// [`StorageService::head`] returns this so a caller can confirm an object
/// exists and compare its size without downloading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectHead {
    pub size_bytes: u64,
}

/// A newly created immutable object, identified by the backend's version token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImmutableObject {
    pub generation: u64,
    pub size_bytes: u64,
}

/// Object bytes read from one exact immutable generation.
#[derive(Debug, Clone)]
pub struct VersionedObject {
    pub object: StoredObject,
    pub generation: u64,
}

#[async_trait]
pub trait StorageService: Send + Sync {
    async fn put(&self, key: &str, bytes: &[u8], content_type: &str) -> Result<(), StorageError>;

    /// Like [`put`](Self::put), but also stamps an HTTP `Cache-Control`
    /// directive on the stored object (e.g. `public, max-age=604800`).
    ///
    /// The default implementation ignores `cache_control` and delegates
    /// to [`put`](Self::put), so backends with no notion of HTTP cache
    /// metadata — [`FsStorage`], used by dev and tests — need no change.
    /// Only [`GcsStorage`] overrides it to set the header on the
    /// uploaded object, which is what lets the public assets bucket
    /// serve photos under a bounded TTL without a cache-bust token.
    async fn put_cached(
        &self,
        key: &str,
        bytes: &[u8],
        content_type: &str,
        cache_control: &str,
    ) -> Result<(), StorageError> {
        let _ = cache_control;
        self.put(key, bytes, content_type).await
    }

    async fn get(&self, key: &str) -> Result<StoredObject, StorageError>;

    /// Create an object only when no live object already has this key.
    /// Backends that cannot guarantee atomic create-only behavior must reject it.
    async fn put_immutable(
        &self,
        key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<ImmutableObject, StorageError> {
        let _ = (key, bytes, content_type);
        Err(StorageError::Unsupported(
            "create-only immutable object upload",
        ))
    }

    /// Read bytes from the exact generation returned by `put_immutable`.
    async fn get_generation(
        &self,
        key: &str,
        generation: u64,
    ) -> Result<VersionedObject, StorageError> {
        let _ = (key, generation);
        Err(StorageError::Unsupported("generation-pinned object read"))
    }

    /// Whether this handle's bucket carries a **locked** object retention
    /// policy — the GCS Bucket Lock condition under which replacement as
    /// well as deletion of an object is rejected. Callers choose
    /// create-only writes ([`put_immutable`](Self::put_immutable) under
    /// attempt-unique keys) when it answers true and the documented
    /// within-generation overwrite when it answers false.
    ///
    /// The default answers "no policy" for backends with no bucket-policy
    /// surface (filesystem, S3). A backend that cannot determine its
    /// bucket's policy reports the error rather than silently reading as
    /// unlocked — an unprobeable locked bucket must fail the run, not
    /// overwrite an immutable object.
    async fn retention_locked(&self) -> Result<bool, StorageError> {
        let _ = self;
        Ok(false)
    }

    /// The numeric id of the GCP project that owns this handle's bucket —
    /// the only project identity GCS reports to a storage-scoped credential
    /// (`buckets.get` returns the number, never the project id). The
    /// archive-project verification (`crate::archives_project`) compares it
    /// against `NAVIGATOR_ARCHIVES_GCP_PROJECT_ID` and refuses archive
    /// writes when the match cannot be confirmed.
    ///
    /// The default reports [`StorageError::Unsupported`]: backends with no
    /// owning-project concept (filesystem, S3) cannot confirm anything, and
    /// the caller fails closed while the seam is set.
    async fn bucket_project_number(&self) -> Result<i64, StorageError> {
        Err(StorageError::Unsupported("bucket owning-project probe"))
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError>;

    /// List objects whose key starts with `prefix`, with their byte sizes.
    /// Used by the nightly Iceberg authoring to discover the day's Parquet
    /// data files under `<lane>/<table>/data/dt=<date>/` (`lane` is
    /// `application/` or `telemetry/`). Order is unspecified. The default
    /// returns [`StorageError::Unsupported`]; the real backends
    /// ([`FsStorage`], [`GcsStorage`]) override it.
    async fn list(&self, prefix: &str) -> Result<Vec<ObjectListing>, StorageError> {
        let _ = prefix;
        Err(StorageError::Unsupported("list"))
    }

    /// Whether an object exists at `key`.
    ///
    /// This is [`head`](Self::head) reduced to a boolean. Used as a cheap
    /// readiness probe before a downstream step reads the object (e.g.
    /// confirming the worker has rendered and persisted a notation's PDF
    /// before dispatching it for signature).
    async fn exists(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.head(key).await?.is_some())
    }

    /// Metadata for the object at `key`, or `None` when the key is absent.
    ///
    /// The default reads the object and reports its byte length. Backends
    /// that can answer from object metadata override it so the cheap
    /// integrity check does not download the bytes. [`GcsStorage`] and
    /// [`S3Storage`] do.
    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError> {
        match self.get(key).await {
            Ok(object) => Ok(Some(ObjectHead {
                size_bytes: u64::try_from(object.bytes.len()).unwrap_or(u64::MAX),
            })),
            Err(StorageError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Generate a time-limited URL that lets a client (typically a
    /// browser) fetch an object directly from the backend without
    /// proxying through the app. `expires_in` is the validity
    /// window; the caller picks a duration short enough that link
    /// sharing isn't a concern.
    ///
    /// Backends that have no concept of a signed URL (i.e.
    /// [`FsStorage`]) return [`StorageError::Unsupported`] so the
    /// caller knows to fall back to streaming the bytes.
    async fn signed_url(&self, key: &str, expires_in: Duration) -> Result<String, StorageError>;
}

/// Pick a backend from `NAVIGATOR_STORAGE_BACKEND`, which must be set.
///
/// The GCS bucket is the documents-preferred one
/// ([`GcsStorageConfig::from_env`]): `NAVIGATOR_DOCUMENTS_BUCKET` when set,
/// else `NAVIGATOR_STORAGE_BUCKET`. This is what `web` and the worker's
/// `generate_pdf__*` render lane use. The Archives snapshot lane wants the
/// exports bucket instead — see [`exports_from_env`].
pub async fn from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    backend_from_env(GcsStorageConfig::from_env, S3StorageConfig::from_env).await
}

/// Like [`from_env`], but the GCS bucket comes from
/// `NAVIGATOR_STORAGE_BUCKET` ONLY ([`GcsStorageConfig::exports_from_env`]).
///
/// For the Archives exports lane on the `workflows-service` worker, which
/// also carries `NAVIGATOR_DOCUMENTS_BUCKET` for its document-render lane:
/// the two must resolve to different buckets on the same pod. The `fs`
/// backend is identical to [`from_env`] — dev/KIND keep one storage root.
pub async fn exports_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    backend_from_env(
        GcsStorageConfig::exports_from_env,
        S3StorageConfig::exports_from_env,
    )
    .await
}

/// Resolve the dedicated Iceberg-archive bucket the nightly `archives`
/// promotion writes application and telemetry tables into
/// (`NAVIGATOR_ARCHIVES_BUCKET`). Every deployment names it explicitly, and
/// KIND provisions its own dedicated `SeaweedFS` bucket and key pair (ENG-214),
/// so neither backend falls back to `NAVIGATOR_STORAGE_BUCKET`.
pub async fn archives_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    archives_from_lookup(|key| std::env::var(key).ok()).await
}

/// [`archives_from_env`] with every environment read through `get`, so the
/// lane's fail-closed project verification is testable without mutating
/// process env.
///
/// The verification runs here — the single choke point every archives-lane
/// caller resolves its handle through — so a
/// `NAVIGATOR_ARCHIVES_GCP_PROJECT_ID` naming a project the resolved bucket
/// does not belong to (or that the storage credential cannot confirm) fails
/// the lane before any object write, rather than after the first archive
/// object has landed in-project. See [`archives_project`].
pub async fn archives_from_lookup<F>(get: F) -> Result<Arc<dyn StorageService>, StorageError>
where
    F: Fn(&str) -> Option<String>,
{
    let storage = backend_from_lookup(
        &get,
        || GcsStorageConfig::archives_from_lookup(&get),
        || S3StorageConfig::archives_from_lookup(&get),
    )
    .await?;
    archives_project::verify_archives_project(storage.as_ref(), &get).await?;
    Ok(storage)
}

/// Like [`from_env`], but the GCS bucket comes from
/// `NAVIGATOR_ASSETS_BUCKET` (falling back to `NAVIGATOR_STORAGE_BUCKET`
/// — see [`GcsStorageConfig::assets_from_env`]).
///
/// The public-assets lane: blank government forms live only in the
/// public `<project>-assets` bucket, and `web` pulls them through this
/// handle at fill time. The `fs` backend is identical to [`from_env`] —
/// dev/KIND keep one storage root.
pub async fn assets_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    backend_from_env(
        GcsStorageConfig::assets_from_env,
        S3StorageConfig::assets_from_env,
    )
    .await
}

/// Like [`assets_from_env`], but every environment lookup goes through
/// `get`. The `navigator forms` CLI uses this to honor a `--bucket`
/// override for the assets lane while still resolving the backend
/// (`NAVIGATOR_STORAGE_BACKEND`) and the lane's own bucket fallbacks the
/// same way `web` does — so `forms sync` writes to whatever object store
/// the deps actually run (S3/`SeaweedFS` locally, GCS in prod), not GCS alone.
pub async fn assets_from_lookup<F>(get: F) -> Result<Arc<dyn StorageService>, StorageError>
where
    F: Fn(&str) -> Option<String>,
{
    backend_from_lookup(
        &get,
        || GcsStorageConfig::assets_from_lookup(&get),
        || S3StorageConfig::assets_from_lookup(&get),
    )
    .await
}

/// Like [`from_env`], but the GCS bucket comes from
/// `NAVIGATOR_APPLICATIONS_BUCKET` (falling back to
/// `NAVIGATOR_STORAGE_BUCKET` — see
/// [`GcsStorageConfig::applications_from_env`]).
///
/// The Project-application lane: each Project's published portal bundle
/// lives in the private, per-deployment `<project>-applications` bucket,
/// and `web` streams it through this handle at
/// `/app/projects/{code}/portal`. The bytes are streamed, never redirected
/// to a signed URL, so the session cookie and participation gate stay on
/// every request. The `fs` backend is identical to [`from_env`] — dev/KIND
/// keep one storage root.
pub async fn applications_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    backend_from_env(
        GcsStorageConfig::applications_from_env,
        S3StorageConfig::applications_from_env,
    )
    .await
}

/// The bucket that names the private archived-projects lane.
pub const ARCHIVED_PROJECTS_BUCKET_ENV: &str = "NAVIGATOR_ARCHIVED_PROJECTS_BUCKET";
/// The filesystem root of the archived-projects lane under the `fs` backend.
pub const ARCHIVED_PROJECTS_FS_ROOT_ENV: &str = "NAVIGATOR_ARCHIVED_PROJECTS_FS_ROOT";

/// Every other lane's bucket setting. The archived-projects bucket must name
/// none of them: recovery archives never land beside documents, exports,
/// public assets, published applications, or analytical archives.
const NON_ARCHIVE_BUCKET_ENVS: &[&str] = &[
    "NAVIGATOR_STORAGE_BUCKET",
    "NAVIGATOR_DOCUMENTS_BUCKET",
    "NAVIGATOR_ASSETS_BUCKET",
    "NAVIGATOR_APPLICATIONS_BUCKET",
    "NAVIGATOR_ARCHIVES_BUCKET",
    "NAVIGATOR_LFS_BUCKET",
];

/// Resolve the archived-projects bucket, refusing an unset value and any value
/// another lane already names.
pub(crate) fn archived_projects_bucket<F: Fn(&str) -> Option<String>>(
    get: &F,
) -> Result<String, StorageError> {
    let bucket = get(ARCHIVED_PROJECTS_BUCKET_ENV)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or(StorageError::MissingEnv(ARCHIVED_PROJECTS_BUCKET_ENV))?;
    if let Some(shared) = NON_ARCHIVE_BUCKET_ENVS
        .iter()
        .find(|key| get(key).is_some_and(|value| value.trim() == bucket))
    {
        return Err(StorageError::SharedArchiveBucket(shared));
    }
    Ok(bucket)
}

/// Resolve the private archived-projects lane: Project Recovery Archive
/// generations and soft-deleted document revisions.
///
/// It fails closed. `gcs` and `s3` need [`ARCHIVED_PROJECTS_BUCKET_ENV`], which
/// must differ from every other lane's bucket; `fs` needs its own
/// [`ARCHIVED_PROJECTS_FS_ROOT_ENV`] rather than the shared storage root. No
/// setting falls back to another lane.
pub async fn archived_projects_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    archived_projects_from_lookup(|key| std::env::var(key).ok()).await
}

/// [`archived_projects_from_env`] with every lookup through `get`.
pub async fn archived_projects_from_lookup<F>(
    get: F,
) -> Result<Arc<dyn StorageService>, StorageError>
where
    F: Fn(&str) -> Option<String>,
{
    let backend = get("NAVIGATOR_STORAGE_BACKEND")
        .ok_or(StorageError::MissingEnv("NAVIGATOR_STORAGE_BACKEND"))?;
    match backend.as_str() {
        "gcs" | "google" => Ok(Arc::new(
            GcsStorage::new_from_config(GcsStorageConfig::archived_projects_from_lookup(&get)?)
                .await?,
        )),
        "s3" => {
            let config = S3StorageConfig::archived_projects_from_lookup(&get)?;
            Ok(Arc::new(S3Storage::new(config)?))
        }
        "fs" => {
            let root = get(ARCHIVED_PROJECTS_FS_ROOT_ENV)
                .filter(|value| !value.trim().is_empty())
                .ok_or(StorageError::MissingEnv(ARCHIVED_PROJECTS_FS_ROOT_ENV))?;
            if get("NAVIGATOR_STORAGE_FS_ROOT").is_some_and(|shared| shared == root) {
                return Err(StorageError::SharedArchiveBucket(
                    "NAVIGATOR_STORAGE_FS_ROOT",
                ));
            }
            Ok(Arc::new(FsStorage::new(root).await?))
        }
        other => Err(unknown_backend(other)),
    }
}

/// Resolve the dedicated Git LFS lane. S3 deployments require their own
/// bucket and credentials; filesystem and GCS retain their existing document
/// storage behavior.
pub async fn lfs_from_env() -> Result<Arc<dyn StorageService>, StorageError> {
    backend_from_env(GcsStorageConfig::from_env, S3StorageConfig::lfs_from_env).await
}

/// Shared backend selection, driven entirely by `NAVIGATOR_STORAGE_BACKEND`;
/// when it names GCS or S3 the bucket comes from the lane's config resolver.
async fn backend_from_env<G, S>(
    gcs_config: G,
    s3_config: S,
) -> Result<Arc<dyn StorageService>, StorageError>
where
    G: FnOnce() -> Result<GcsStorageConfig, StorageError>,
    S: FnOnce() -> Result<S3StorageConfig, StorageError>,
{
    backend_from_lookup(|key| std::env::var(key).ok(), gcs_config, s3_config).await
}

/// [`backend_from_env`] with the environment read through `get` instead
/// of `std::env` directly — the backend selector and `fs` root resolve
/// through the same lookup as the lane config, so a caller can override
/// any of them (e.g. the assets bucket from a CLI `--bucket` flag).
///
/// The selector fails closed. An unset `NAVIGATOR_STORAGE_BACKEND` is
/// [`StorageError::MissingEnv`], not an implicit `fs`: a process with no
/// storage configuration would otherwise write objects to a local
/// `./var/storage` that whatever reads them (the deployed `web`, a
/// networked `SeaweedFS`/GCS bucket) never looks at, turning a boot-time
/// misconfiguration into a far-away "missing data" symptom (#618). Local
/// filesystem storage stays available — a caller that wants it names `fs`.
async fn backend_from_lookup<F, G, S>(
    get: F,
    gcs_config: G,
    s3_config: S,
) -> Result<Arc<dyn StorageService>, StorageError>
where
    F: Fn(&str) -> Option<String>,
    G: FnOnce() -> Result<GcsStorageConfig, StorageError>,
    S: FnOnce() -> Result<S3StorageConfig, StorageError>,
{
    let backend = get("NAVIGATOR_STORAGE_BACKEND")
        .ok_or(StorageError::MissingEnv("NAVIGATOR_STORAGE_BACKEND"))?;
    match backend.as_str() {
        "gcs" | "google" => Ok(Arc::new(GcsStorage::new_from_config(gcs_config()?).await?)),
        "s3" => Ok(Arc::new(S3Storage::new(s3_config()?)?)),
        "fs" => Ok(Arc::new(FsStorage::new(fs_root(&get)).await?)),
        other => Err(unknown_backend(other)),
    }
}

/// The shared filesystem root, or the local default when a deployment names none.
fn fs_root<F>(get: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    get("NAVIGATOR_STORAGE_FS_ROOT").unwrap_or_else(|| "./var/storage".to_string())
}

fn unknown_backend(name: &str) -> StorageError {
    StorageError::S3 {
        key: "<backend>".into(),
        message: format!(
            "unknown NAVIGATOR_STORAGE_BACKEND `{name}` (expected fs, gcs/google, or s3)"
        ),
    }
}

/// Validate an explicit backend selector. Unknown values are errors rather
/// than an accidental fallback to local filesystem storage.
pub fn validate_backend_name(value: &str) -> Result<(), StorageError> {
    match value {
        "fs" | "gcs" | "google" | "s3" => Ok(()),
        other => Err(unknown_backend(other)),
    }
}

/// A key that never exists — [`wait_until_ready`] probes it so the check
/// forces a real round-trip to the backend without depending on any object
/// having been written yet.
const READINESS_PROBE_KEY: &str = "__navigator_readiness_probe__";

/// Block until the object store answers a probe, or `timeout` elapses.
///
/// Boot-time guard. In KIND the `web` pod can start before
/// the object store is reachable, and the canonical seed writes template
/// bodies as blobs to the store — so without this, the first seed fails on
/// a connection error and the pod crash-loops (with a growing backoff)
/// until the dependency happens to come up. That is exactly what made the
/// KIND e2e flake: the suite runs seconds after bring-up, while `web` is
/// still in `CrashLoopBackOff`.
///
/// [`exists`](StorageService::exists) round-trips the backend and maps a
/// missing key to `Ok(false)`, so any `Ok` means the store is reachable; an
/// `Err` means not-yet, retried with a short fixed backoff until the
/// deadline, after which the last error propagates. The filesystem backend
/// answers instantly, so this is a no-op for local/`fs` dev.
pub async fn wait_until_ready(
    storage: &Arc<dyn StorageService>,
    timeout: Duration,
) -> Result<(), StorageError> {
    wait_until_ready_with(storage, timeout, Duration::from_millis(1500)).await
}

/// [`wait_until_ready`] with an explicit retry backoff, so tests can drive
/// the retry loop without real-time sleeps.
async fn wait_until_ready_with(
    storage: &Arc<dyn StorageService>,
    timeout: Duration,
    backoff: Duration,
) -> Result<(), StorageError> {
    let deadline = Instant::now() + timeout;
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        match storage.exists(READINESS_PROBE_KEY).await {
            Ok(_) => {
                if attempt > 1 {
                    tracing::info!(attempt, "object storage ready");
                }
                return Ok(());
            }
            Err(e) => {
                if Instant::now() >= deadline {
                    return Err(e);
                }
                tracing::warn!(attempt, error = %e, "object storage not ready yet, retrying");
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

#[cfg(test)]
mod ready_tests {
    use super::{wait_until_ready_with, FsStorage, StorageError, StorageService, StoredObject};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// An object store that comes up partway through web boot: its first
    /// `fail_for` requests fail as connection errors, and it then serves an
    /// empty folder.
    struct FlakyStore {
        requests: AtomicU32,
        fail_for: u32,
        objects: FsStorage,
    }

    impl FlakyStore {
        fn connect(&self, key: &str) -> Result<&FsStorage, StorageError> {
            if self.requests.fetch_add(1, Ordering::SeqCst) < self.fail_for {
                return Err(StorageError::Gcs {
                    key: key.to_string(),
                    message: "connection refused".to_string(),
                });
            }
            Ok(&self.objects)
        }
    }

    #[async_trait::async_trait]
    impl StorageService for FlakyStore {
        async fn get(&self, key: &str) -> Result<StoredObject, StorageError> {
            self.connect(key)?.get(key).await
        }
        async fn put(&self, key: &str, bytes: &[u8], kind: &str) -> Result<(), StorageError> {
            self.connect(key)?.put(key, bytes, kind).await
        }
        async fn delete(&self, key: &str) -> Result<(), StorageError> {
            self.connect(key)?.delete(key).await
        }
        async fn signed_url(&self, key: &str, ttl: Duration) -> Result<String, StorageError> {
            self.connect(key)?.signed_url(key, ttl).await
        }
    }

    async fn store(fail_for: u32) -> (Arc<dyn StorageService>, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let flaky = FlakyStore {
            requests: AtomicU32::new(0),
            fail_for,
            objects: FsStorage::new(folder.path()).await.unwrap(),
        };
        (Arc::new(flaky), folder)
    }

    #[tokio::test]
    async fn returns_ok_once_the_store_answers() {
        // Errors twice, then ready — wait should ride out the retries.
        let (s, _folder) = store(2).await;
        let r = wait_until_ready_with(&s, Duration::from_secs(5), Duration::from_millis(1)).await;
        assert!(r.is_ok(), "expected ready after retries, got {r:?}");
        // The seed that follows the wait stores and reads its first object.
        s.put("templates/first", b"body", "text/plain")
            .await
            .unwrap();
        assert_eq!(s.get("templates/first").await.unwrap().bytes, b"body");
        s.delete("templates/first").await.unwrap();
        assert!(!s.exists("templates/first").await.unwrap());
    }

    #[tokio::test]
    async fn the_public_wait_and_the_trait_defaults_answer_without_a_bucket() {
        let (s, _folder) = store(0).await;
        assert!(super::wait_until_ready(&s, Duration::from_secs(5))
            .await
            .is_ok());
        assert!(!s.retention_locked().await.unwrap());
        assert!(matches!(
            s.list("application/").await,
            Err(StorageError::Unsupported("list"))
        ));
        let unsigned = s.signed_url("any", Duration::from_mins(1)).await;
        assert!(matches!(unsigned, Err(StorageError::Unsupported(_))));
    }

    #[tokio::test]
    async fn ready_on_first_probe_returns_immediately() {
        let (s, _folder) = store(0).await;
        assert!(
            wait_until_ready_with(&s, Duration::from_secs(5), Duration::from_millis(1))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn times_out_with_the_last_error_when_never_ready() {
        // Never answers — the probe key is irrelevant; we just need the
        // deadline to win and the connection error to propagate.
        let (s, _folder) = store(u32::MAX).await;
        let err = wait_until_ready_with(&s, Duration::from_millis(20), Duration::from_millis(1))
            .await
            .expect_err("never-ready store must time out");
        assert!(
            matches!(err, StorageError::Gcs { .. }),
            "expected the last connection error to propagate, got {err:?}"
        );
    }
}

#[cfg(test)]
mod backend_tests {
    use super::{
        applications_from_env, archived_projects_from_lookup, archives_from_env, assets_from_env,
        assets_from_lookup, exports_from_env, from_env, lfs_from_env, validate_backend_name,
        GcsStorageConfig, S3StorageConfig, StorageError, ARCHIVED_PROJECTS_BUCKET_ENV,
        ARCHIVED_PROJECTS_FS_ROOT_ENV,
    };
    use crate::test_http::lookup;

    #[tokio::test]
    async fn assets_from_lookup_selects_the_backend_from_the_supplied_getter() {
        // A pure injected environment — no process-global mutation, so this
        // runs in parallel with every other test. This is the seam the
        // `navigator forms` CLI uses so `forms sync` writes to whatever
        // object store the deps run (S3/SeaweedFS locally), not GCS alone.
        let s3_env = |key: &str| match key {
            "NAVIGATOR_STORAGE_BACKEND" => Some("s3".to_string()),
            "NAVIGATOR_STORAGE_ENDPOINT" => Some("http://seaweedfs:8333".to_string()),
            "NAVIGATOR_STORAGE_ACCESS_KEY" => Some("access".to_string()),
            "NAVIGATOR_STORAGE_SECRET_KEY" => Some("secret".to_string()),
            "NAVIGATOR_ASSETS_BUCKET" => Some("navigator-assets".to_string()),
            _ => None,
        };
        // The S3/SeaweedFS assets lane builds (lazily connected). The pre-fix
        // GCS-only path could not reach this arm at all.
        assert!(assets_from_lookup(s3_env).await.is_ok());

        // `fs` with a root reaches the filesystem arm through the same getter.
        let root = tempfile::tempdir().unwrap();
        let fs_root = root.path().to_str().unwrap().to_string();
        let fs = [
            ("NAVIGATOR_STORAGE_BACKEND", "fs"),
            ("NAVIGATOR_STORAGE_FS_ROOT", fs_root.as_str()),
        ];
        assert!(assets_from_lookup(lookup(&fs)).await.is_ok());
        assert_eq!(super::fs_root(lookup(&fs)), fs_root);
        assert_eq!(super::fs_root(lookup(&[])), "./var/storage");

        // A `gcs` lane that names no assets bucket is refused by name.
        let gcs = lookup(&[("NAVIGATOR_STORAGE_BACKEND", "gcs")]);
        assert!(matches!(
            assets_from_lookup(gcs).await,
            Err(StorageError::MissingEnv(_))
        ));

        // An unknown selector is a hard error, not a silent fs fallback.
        let typo = lookup(&[("NAVIGATOR_STORAGE_BACKEND", "typo")]);
        for opened in [
            assets_from_lookup(&typo).await,
            archived_projects_from_lookup(&typo).await,
        ] {
            assert!(matches!(opened, Err(StorageError::S3 { .. })));
        }
    }

    /// The selector fails closed: with no `NAVIGATOR_STORAGE_BACKEND` there is
    /// no backend to pick, so opening storage errors by name instead of
    /// quietly writing to a local `./var/storage` nothing else reads. A
    /// process that means to use the filesystem says so (`fs`); one that
    /// forgot to configure storage learns at boot, not when a reader 404s
    /// every blob it was handed (#618).
    #[tokio::test]
    async fn an_unset_backend_selector_is_an_error_naming_the_variable() {
        // Injected environment — nothing is set, exactly as a runtime binary
        // started with no storage configuration sees it.
        let unset_env = |_: &str| None;
        let error = assets_from_lookup(unset_env)
            .await
            .err()
            .expect("an unset NAVIGATOR_STORAGE_BACKEND opens no storage backend");
        assert!(matches!(
            error,
            StorageError::MissingEnv("NAVIGATOR_STORAGE_BACKEND")
        ));
        assert!(error.to_string().contains("NAVIGATOR_STORAGE_BACKEND"));

        // An `fs` root alone does not revive the old implicit default: the
        // selector still has to be named.
        let root_only = lookup(&[("NAVIGATOR_STORAGE_FS_ROOT", "/tmp/navigator-storage")]);
        assert!(matches!(
            assets_from_lookup(root_only).await,
            Err(StorageError::MissingEnv("NAVIGATOR_STORAGE_BACKEND"))
        ));
    }

    #[test]
    fn backend_selector_is_strict() {
        for value in ["fs", "gcs", "google", "s3"] {
            assert!(validate_backend_name(value).is_ok());
        }
        let error = validate_backend_name("typo").unwrap_err();
        assert!(matches!(error, StorageError::S3 { .. }));
        assert!(error
            .to_string()
            .contains("unknown NAVIGATOR_STORAGE_BACKEND"));
    }

    /// Every `NAVIGATOR_STORAGE_*` var this crate's selection code reads.
    /// Cleared before and after so this test leaves the process env pristine.
    const STORAGE_VARS: &[&str] = &[
        "NAVIGATOR_STORAGE_BACKEND",
        "NAVIGATOR_STORAGE_FS_ROOT",
        "NAVIGATOR_STORAGE_ENDPOINT",
        "NAVIGATOR_STORAGE_ACCESS_KEY",
        "NAVIGATOR_STORAGE_SECRET_KEY",
        "NAVIGATOR_STORAGE_BUCKET",
        "NAVIGATOR_DOCUMENTS_BUCKET",
        "NAVIGATOR_ARCHIVES_BUCKET",
        "NAVIGATOR_ASSETS_BUCKET",
        "NAVIGATOR_APPLICATIONS_BUCKET",
        "NAVIGATOR_LFS_BUCKET",
    ];

    fn clear_storage_vars() {
        for key in STORAGE_VARS {
            std::env::remove_var(key);
        }
    }

    /// Exercises the env-reading selection surface end to end. Kept as one
    /// test because it mutates process-global `NAVIGATOR_STORAGE_*` vars —
    /// no other cloud test reads them, so a single serial test needs no lock
    /// (and avoids holding one across `.await`).
    #[tokio::test]
    async fn backend_and_lane_selection_reads_process_environment() {
        clear_storage_vars();
        std::env::set_var("NAVIGATOR_STORAGE_ENDPOINT", "http://seaweedfs:8333");
        std::env::set_var("NAVIGATOR_STORAGE_ACCESS_KEY", "access");
        std::env::set_var("NAVIGATOR_STORAGE_SECRET_KEY", "secret");
        std::env::set_var("NAVIGATOR_STORAGE_BUCKET", "navigator-exports");
        std::env::set_var("NAVIGATOR_DOCUMENTS_BUCKET", "navigator-documents");
        std::env::set_var("NAVIGATOR_ARCHIVES_BUCKET", "navigator-iceberg-archives");
        std::env::set_var("NAVIGATOR_ASSETS_BUCKET", "navigator-assets");
        std::env::set_var("NAVIGATOR_APPLICATIONS_BUCKET", "navigator-applications");
        std::env::set_var("NAVIGATOR_LFS_BUCKET", "navigator-lfs");

        // Each lane's `*_from_env` wrapper resolves its own bucket.
        assert_eq!(
            S3StorageConfig::from_env().unwrap().bucket,
            "navigator-documents"
        );
        assert_eq!(
            S3StorageConfig::exports_from_env().unwrap().bucket,
            "navigator-exports"
        );
        assert_eq!(
            S3StorageConfig::archives_from_env().unwrap().bucket,
            "navigator-iceberg-archives"
        );
        assert_eq!(
            S3StorageConfig::assets_from_env().unwrap().bucket,
            "navigator-assets"
        );
        assert_eq!(
            S3StorageConfig::applications_from_env().unwrap().bucket,
            "navigator-applications"
        );
        assert_eq!(
            S3StorageConfig::lfs_from_env().unwrap().bucket,
            "navigator-lfs"
        );

        // With `s3` selected, every lane reaches the `s3` match arm and
        // builds a (lazily-connected) client without a live endpoint.
        std::env::set_var("NAVIGATOR_STORAGE_BACKEND", "s3");
        assert!(from_env().await.is_ok());
        assert!(exports_from_env().await.is_ok());
        assert!(archives_from_env().await.is_ok());
        assert!(assets_from_env().await.is_ok());
        assert!(applications_from_env().await.is_ok());
        assert!(lfs_from_env().await.is_ok());

        // Explicit `fs` with a root reaches the filesystem arm.
        let root = tempfile::tempdir().unwrap();
        std::env::set_var("NAVIGATOR_STORAGE_BACKEND", "fs");
        std::env::set_var("NAVIGATOR_STORAGE_FS_ROOT", root.path().to_str().unwrap());
        assert!(from_env().await.is_ok());

        // An unrecognized selector is a hard error, not a silent fs fallback.
        std::env::set_var("NAVIGATOR_STORAGE_BACKEND", "typo");
        assert!(matches!(from_env().await, Err(StorageError::S3 { .. })));

        // And so is no selector at all — every lane fails closed.
        std::env::remove_var("NAVIGATOR_STORAGE_BACKEND");
        for opened in [
            from_env().await,
            exports_from_env().await,
            archives_from_env().await,
            assets_from_env().await,
            applications_from_env().await,
            lfs_from_env().await,
        ] {
            assert!(matches!(
                opened,
                Err(StorageError::MissingEnv("NAVIGATOR_STORAGE_BACKEND"))
            ));
        }

        clear_storage_vars();
    }

    /// The archived-projects lane is resolved through a lookup, so these cases
    /// never touch the process environment the serial test above owns.
    #[tokio::test]
    async fn archived_projects_lane_fails_closed_and_never_borrows_another_bucket() {
        let s3 = [
            ("NAVIGATOR_STORAGE_BACKEND", "s3"),
            ("NAVIGATOR_STORAGE_ENDPOINT", "http://seaweedfs:8333"),
            ("NAVIGATOR_STORAGE_ACCESS_KEY", "access"),
            ("NAVIGATOR_STORAGE_SECRET_KEY", "secret"),
            ("NAVIGATOR_DOCUMENTS_BUCKET", "navigator-documents"),
        ];
        assert!(matches!(
            archived_projects_from_lookup(lookup(&s3)).await,
            Err(StorageError::MissingEnv(ARCHIVED_PROJECTS_BUCKET_ENV))
        ));

        // Neither does a lane without credentials, or an unknown backend.
        let keyless = [
            ("NAVIGATOR_STORAGE_BACKEND", "s3"),
            (ARCHIVED_PROJECTS_BUCKET_ENV, "navigator-archived-projects"),
        ];
        assert!(archived_projects_from_lookup(lookup(&keyless))
            .await
            .is_err());
        let typo = lookup(&[("NAVIGATOR_STORAGE_BACKEND", "typo")]);
        assert!(matches!(
            archived_projects_from_lookup(typo).await,
            Err(StorageError::S3 { .. })
        ));

        let mut shared = s3.to_vec();
        shared.push((ARCHIVED_PROJECTS_BUCKET_ENV, "navigator-documents"));
        assert!(matches!(
            archived_projects_from_lookup(lookup(&shared)).await,
            Err(StorageError::SharedArchiveBucket(
                "NAVIGATOR_DOCUMENTS_BUCKET"
            ))
        ));

        let mut own = s3.to_vec();
        own.push((ARCHIVED_PROJECTS_BUCKET_ENV, "navigator-archived-projects"));
        own.push(("NAVIGATOR_ARCHIVED_PROJECTS_ACCESS_KEY", "archive-access"));
        let config = S3StorageConfig::archived_projects_from_lookup(lookup(&own)).unwrap();
        assert_eq!(config.bucket, "navigator-archived-projects");
        assert_eq!(config.access_key, "archive-access");
        assert!(archived_projects_from_lookup(lookup(&own)).await.is_ok());
        own[0] = ("NAVIGATOR_STORAGE_BACKEND", "gcs");
        assert!(archived_projects_from_lookup(lookup(&own)).await.is_ok());
        assert_eq!(
            GcsStorageConfig::archived_projects_from_lookup(lookup(&own))
                .unwrap()
                .bucket,
            "navigator-archived-projects"
        );

        let shared_root = [
            ("NAVIGATOR_STORAGE_BACKEND", "fs"),
            ("NAVIGATOR_STORAGE_FS_ROOT", "/tmp/navigator-shared"),
            (ARCHIVED_PROJECTS_FS_ROOT_ENV, "/tmp/navigator-shared"),
        ];
        assert!(matches!(
            archived_projects_from_lookup(lookup(&shared_root)).await,
            Err(StorageError::SharedArchiveBucket(
                "NAVIGATOR_STORAGE_FS_ROOT"
            ))
        ));
        assert!(matches!(
            archived_projects_from_lookup(lookup(&[("NAVIGATOR_STORAGE_BACKEND", "fs")])).await,
            Err(StorageError::MissingEnv(ARCHIVED_PROJECTS_FS_ROOT_ENV))
        ));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().display().to_string();
        let fs_lane = [
            ("NAVIGATOR_STORAGE_BACKEND", "fs"),
            (ARCHIVED_PROJECTS_FS_ROOT_ENV, root.as_str()),
        ];
        assert!(archived_projects_from_lookup(lookup(&fs_lane))
            .await
            .is_ok());
    }
}

/// Bounded read-only banking evidence.
pub mod mercury;

/// Explicit finalized Solana transaction and instruction evidence.
pub mod solana_evidence;
