//! Daily restore-verified Git recovery points for Forgejo Project repositories.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context as _};
use chrono::{DateTime, TimeDelta, Utc};
use cloud::{
    forgejo_organization::FORGEJO_NON_PROJECT_REPOSITORIES,
    git_bundle::{self, BundleIntent},
    ForgejoForge, GcsStorage, StorageError, StorageService,
};
use dbos::{
    CancellationToken, QueueConflict, QueueOptions, QueueRequest, StartOptions, StepOptions,
    WorkflowRef, DBOS,
};
use serde::{Deserialize, Serialize};
use store::{
    application_store::ApplicationStore,
    postgres::{projects, PostgresDb},
};
use uuid::Uuid;

use super::{required_channel, ScheduleStarter};
use crate::{notify::OPS_CHANNEL_ENV, SlackBot};

pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_FORGEJO_BACKUP_ENABLED";
const WORKFLOW: &str = "ForgejoRepositoryBackup";
const MONITOR: &str = "ForgejoRepositoryBackupMonitor";
const QUEUE: &str = "forgejo-repository-backup";
const TICK: Duration = Duration::from_secs(60);
const MAX_AGE: TimeDelta = TimeDelta::hours(26);
const MANIFEST_LIMIT: usize = 8 * 1024 * 1024;

pub struct Context {
    postgres: PostgresDb,
    slack: Arc<dyn SlackBot>,
    channel: String,
    non_project: NonProjectRepositories,
}

impl Context {
    pub fn from_lookup(
        postgres: PostgresDb,
        slack: Arc<dyn SlackBot>,
        real_bot: bool,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Option<Self>> {
        if !enabled(&lookup)? {
            return Ok(None);
        }
        ensure!(real_bot, "{ENABLED_ENV} requires the deployment Slack bot");
        let channel = required_channel(&lookup, OPS_CHANNEL_ENV)?;
        cloud::GcsStorageConfig::forgejo_archives_from_lookup(&lookup)?;
        required_channel(&lookup, "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS")?;
        required_channel(
            &lookup,
            cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
        )?;
        required_channel(&lookup, cloud::forgejo_organization::FORGEJO_IDENTITY_DIR)?;
        let git = std::process::Command::new("git")
            .arg("--version")
            .output()?;
        ensure!(git.status.success(), "{ENABLED_ENV} requires Git");
        let non_project = non_project_repositories(&lookup)?;
        Ok(Some(Self {
            postgres,
            slack,
            channel,
            non_project,
        }))
    }

    async fn forge(&self, firm: Uuid) -> anyhow::Result<ForgejoForge> {
        let app = ApplicationStore::from(self.postgres.clone());
        Ok(PostgresDb::with_application_db(
            self.postgres.clone(),
            store::project_surfaces::forgejo_for_firm(
                &app,
                Some(firm),
                &cloud::NoRuntimeKms,
                environment,
            ),
        )
        .await??)
    }
}

fn enabled(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<bool> {
    Ok(super::flag_enabled(
        ENABLED_ENV,
        lookup(ENABLED_ENV).as_deref(),
    )?)
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum BackupError {
    #[error("Forgejo backup inventory unavailable")]
    Inventory,
    #[error("Forgejo backup archive preflight failed")]
    Archive,
    #[error("Forgejo backup source capture failed")]
    Capture,
    #[error("Forgejo Git bundle exceeds the scheduled archive size limit")]
    BundleTooLarge,
    #[error("Forgejo backup publication or verification failed")]
    Publish,
    #[error("Forgejo backup operations alert was not acknowledged")]
    Alert,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Source {
    firm: Uuid,
    project: Uuid,
    repository: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Inventory {
    eligible: Vec<Source>,
    empty: usize,
    github_source: usize,
    unprovisioned: usize,
    unavailable: usize,
    unexpected: usize,
    firm_library: usize,
    /// Repositories the deployment lists as holding no Project. Archived
    /// manifests can lack this count.
    #[serde(default)]
    non_project: usize,
}

type Repositories = BTreeMap<String, cloud::forgejo_forge::BackupRepository>;
type NonProjectRepositories = BTreeMap<Uuid, BTreeSet<String>>;

fn non_project_repositories(
    lookup: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<NonProjectRepositories> {
    lookup(FORGEJO_NON_PROJECT_REPOSITORIES)
        .filter(|value| !value.trim().is_empty())
        .map_or_else(
            || Ok(NonProjectRepositories::new()),
            |value| {
                serde_json::from_str(&value)
                    .with_context(|| format!("invalid {FORGEJO_NON_PROJECT_REPOSITORIES}"))
            },
        )
}

impl Inventory {
    fn record_project(
        &mut self,
        firm: Uuid,
        project: Uuid,
        code: &str,
        remote: Option<&str>,
        repositories: Option<&mut Repositories>,
    ) {
        let Some(repositories) = repositories else {
            tracing::warn!(%firm, %project, "Forgejo backup Project unavailable: Firm inventory unreadable");
            self.unavailable += 1;
            return;
        };
        match repositories.remove(code) {
            Some(repository) if repository.empty => self.empty += 1,
            Some(repository) => self.eligible.push(Source {
                firm,
                project,
                repository: repository.id,
            }),
            None if remote.is_none() => self.unprovisioned += 1,
            None if remote.is_some_and(github_source) => self.github_source += 1,
            None => {
                tracing::warn!(%firm, %project, "Forgejo backup Project unavailable: remote is not a repository in the Firm's Forgejo organization");
                self.unavailable += 1;
            }
        }
    }

    fn record_other_repositories(
        &mut self,
        firm: Uuid,
        mut repositories: Repositories,
        non_project: Option<&BTreeSet<String>>,
    ) {
        if repositories
            .remove(store::firm_library::REPOSITORY)
            .is_some()
        {
            self.firm_library += 1;
        }
        for name in non_project.into_iter().flatten() {
            self.non_project += usize::from(repositories.remove(name).is_some());
        }
        for repository in repositories.values() {
            tracing::warn!(%firm, repository = repository.id, "Forgejo repository matches no Project of its Firm");
        }
        self.unexpected += repositories.len();
    }
}

async fn inventory(context: &Context) -> anyhow::Result<Inventory> {
    let app = ApplicationStore::from(context.postgres.clone());
    let firms = PostgresDb::with_application_db(context.postgres.clone(), store::firms::all(&app))
        .await??;
    reconcile_inventory(
        firms.into_iter().map(|firm| firm.id),
        |firm| async move { Ok(context.forge(firm).await?.backup_inventory().await?) },
        |firm, after, limit| {
            projects::firm_project_sources_on(&context.postgres, firm, after, limit)
        },
        &context.non_project,
    )
    .await
}

async fn reconcile_inventory<Forge, ForgeResult, Projects, ProjectsResult>(
    firms: impl IntoIterator<Item = Uuid> + Send,
    repositories_for: Forge,
    projects_for: Projects,
    non_project: &NonProjectRepositories,
) -> anyhow::Result<Inventory>
where
    Forge: Fn(Uuid) -> ForgeResult + Sync,
    ForgeResult: std::future::Future<Output = anyhow::Result<Repositories>> + Send,
    Projects: Fn(Uuid, Option<Uuid>, i64) -> ProjectsResult + Sync,
    ProjectsResult: std::future::Future<
            Output = Result<Vec<projects::FirmProjectSource>, projects::ProjectError>,
        > + Send,
{
    let mut inventory = Inventory::default();
    for firm in firms {
        let repositories =
            tokio::time::timeout(Duration::from_secs(120), repositories_for(firm)).await;
        let mut repositories = match repositories {
            Ok(Ok(repositories)) => Some(repositories),
            Ok(Err(error)) => {
                let reason = inventory_failure(&error);
                tracing::warn!(%firm, reason, "Forgejo backup Firm inventory unavailable");
                None
            }
            Err(_) => {
                tracing::warn!(%firm, "Forgejo backup Firm inventory timed out");
                None
            }
        };
        // A Firm without Projects has nothing to back up, so only a Firm with
        // Projects makes an unreadable inventory a coverage gap.
        let mut unreadable = repositories.is_none();
        let mut after = None;
        loop {
            let page = projects_for(firm, after, 100).await?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|project| project.id);
            inventory.unavailable += usize::from(std::mem::take(&mut unreadable));
            for project in page {
                inventory.record_project(
                    firm,
                    project.id,
                    &project.code,
                    project.repository_url.as_deref(),
                    repositories.as_mut(),
                );
            }
        }
        if let Some(repositories) = repositories {
            inventory.record_other_repositories(firm, repositories, non_project.get(&firm));
        }
    }
    Ok(inventory)
}

/// Why a Firm's inventory could not be read, without the repository name a
/// forge error may carry.
fn inventory_failure(error: &anyhow::Error) -> &'static str {
    use cloud::ForgeError;
    let forge = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ForgeError>());
    match forge {
        Some(ForgeError::NotPrivate { .. }) => "a repository in the organization is not private",
        Some(ForgeError::ForeignRepository { .. }) => {
            "a repository in the organization does not match its listed identity"
        }
        Some(ForgeError::Authentication) => "Forgejo refused the Firm's credential",
        Some(ForgeError::Api { status: 403, .. }) => {
            "the Firm's credential may not list the organization's repositories"
        }
        Some(ForgeError::InvalidConfig(_)) => {
            "the Firm's Forgejo identity is not mounted or is not valid"
        }
        Some(_) => "the Forgejo inventory request failed",
        None => "the Firm's Forgejo identity could not be loaded",
    }
}

fn github_source(remote: &str) -> bool {
    remote.starts_with("git@github.com:")
        || remote.starts_with("git@ssh.github.com:")
        || url::Url::parse(remote).is_ok_and(|url| {
            matches!(
                (url.scheme(), url.host_str()),
                ("https", Some("github.com")) | ("ssh", Some("github.com" | "ssh.github.com"))
            )
        })
}

#[derive(Clone, Serialize, Deserialize)]
struct Prepared {
    attempt: Uuid,
    cutoff: DateTime<Utc>,
    intent: BundleIntent,
}

#[derive(Clone, Serialize, Deserialize)]
struct Verified {
    source: Source,
    attempt: Uuid,
    cutoff: DateTime<Utc>,
    generation: u64,
    receipt_generation: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FailureReason {
    BundleTooLarge,
    CaptureFailed,
    PublicationFailed,
    BundleChanged,
    StepFailed,
}

#[derive(Serialize, Deserialize)]
struct FailedCapture {
    source: Source,
    reason: FailureReason,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    slot: DateTime<Utc>,
    inventory: Inventory,
    verified: Vec<Verified>,
    #[serde(default)]
    failed: Vec<FailedCapture>,
}

fn capture_step_error(error: &anyhow::Error, fallback: BackupError) -> dbos::Error<BackupError> {
    dbos::Error::Application(if error.is::<git_bundle::BundleTooLarge>() {
        BackupError::BundleTooLarge
    } else {
        fallback
    })
}

async fn prepare(context: &Context, source: Source) -> anyhow::Result<(Prepared, Vec<u8>)> {
    let project = projects::find_by_id_on(&context.postgres, source.project)
        .await?
        .filter(|project| project.firm_id == Some(source.firm))
        .context("Forgejo backup Project binding changed")?;
    let forge = context.forge(source.firm).await?;
    prepare_repository(&forge, &project.code, source.repository).await
}

async fn prepare_repository(
    forge: &ForgejoForge,
    code: &str,
    repository: u64,
) -> anyhow::Result<(Prepared, Vec<u8>)> {
    let scratch = tempfile::tempdir()?;
    let expected = cloud::forgejo_forge::BackupRepository {
        id: repository,
        empty: false,
    };
    ensure!(
        forge.backup_repository(code).await? == expected,
        "Forgejo repository identity changed"
    );
    let cutoff = Utc::now();
    let mirror = git_bundle::clone_backup_mirror(forge, code, scratch.path()).await?;
    ensure!(
        forge.backup_repository(code).await? == expected,
        "Forgejo repository identity changed"
    );
    let (intent, bytes) =
        tokio::task::spawn_blocking(move || git_bundle::prepared_bundle(&mirror, scratch.path()))
            .await??;
    Ok((
        Prepared {
            attempt: Uuid::new_v4(),
            cutoff,
            intent,
        },
        bytes,
    ))
}

fn bundle_key(source: Source, attempt: Uuid) -> String {
    format!(
        "forgejo/{}/{}/{attempt}.bundle",
        source.firm, source.project
    )
}

#[derive(Serialize, Deserialize)]
enum Publication {
    Verified(Verified),
    Reprepare,
}

async fn uploaded(
    writer: &GcsStorage,
    reader: &GcsStorage,
    key: &str,
    bytes: &[u8],
) -> anyhow::Result<cloud::VersionedObject> {
    let write = writer
        .put_immutable(key, bytes, git_bundle::BUNDLE_CONTENT_TYPE)
        .await;
    let generation = write.as_ref().ok().map(|object| object.generation);
    let read = git_bundle::read_prepared_upload(reader, key, generation).await?;
    read.context("immutable Forgejo upload could not be read back")
}

async fn publish_capture(
    writer: &GcsStorage,
    reader: &GcsStorage,
    source: Source,
    plan: &Prepared,
    bytes: Option<Vec<u8>>,
    prepare_again: impl std::future::Future<Output = anyhow::Result<(Prepared, Vec<u8>)>>,
) -> anyhow::Result<Publication> {
    let key = bundle_key(source, plan.attempt);
    let object = if let Some(object) = git_bundle::read_prepared_upload(reader, &key, None).await? {
        object
    } else {
        let bytes = if let Some(bytes) = bytes {
            bytes
        } else {
            let (rebuilt, bytes) = prepare_again.await?;
            if rebuilt.intent != plan.intent {
                return Ok(Publication::Reprepare);
            }
            bytes
        };
        uploaded(writer, reader, &key, &bytes).await?
    };
    let intent = plan.intent.clone();
    let receipt = tokio::task::spawn_blocking(move || {
        git_bundle::verify_uploaded_bundle(key, object, &intent)
    })
    .await??;
    let generation = receipt.generation;
    git_bundle::publish(writer, reader, &receipt).await?;
    let stored = reader
        .archive_read_bounded(
            &format!("{}.receipt.json", receipt.object),
            None,
            MANIFEST_LIMIT,
        )
        .await?;
    ensure!(
        stored.object.bytes == serde_json::to_vec(&receipt)?,
        "published receipt changed"
    );
    Ok(Publication::Verified(Verified {
        source,
        attempt: plan.attempt,
        cutoff: plan.cutoff,
        generation,
        receipt_generation: stored.generation,
    }))
}

fn retries() -> StepOptions<BackupError> {
    StepOptions {
        max_attempts: 3,
        interval: Duration::from_secs(10),
        ..StepOptions::default()
    }
}

async fn capture_project<Prepare, PrepareResult, Publish, PublishResult>(
    prepare: Prepare,
    publish: Publish,
) -> dbos::Result<Option<Verified>, BackupError>
where
    Prepare: Fn() -> PrepareResult + Sync,
    PrepareResult: std::future::Future<Output = anyhow::Result<(Prepared, Vec<u8>)>> + Send,
    Publish: Fn(Prepared, Option<Vec<u8>>) -> PublishResult + Sync,
    PublishResult: std::future::Future<Output = anyhow::Result<Publication>> + Send,
{
    for _ in 0..2 {
        // Save only the attempt and fingerprints in DBOS. Keep the prepared bytes
        // in memory until upload; a replacement process reads or rebuilds them.
        let bytes = Arc::new(tokio::sync::Mutex::new(None));
        let prepare = &prepare;
        let plan = dbos::step_with("prepare-git-bundle", retries(), || {
            let bytes = Arc::clone(&bytes);
            async move {
                let (plan, prepared) = prepare()
                    .await
                    .map_err(|error| capture_step_error(&error, BackupError::Capture))?;
                *bytes.lock().await = Some(prepared);
                Ok(plan)
            }
        })
        .await?;
        let publish = &publish;
        let result = dbos::step_with("publish-and-restore-git-bundle", retries(), || {
            let bytes = Arc::clone(&bytes);
            let plan = plan.clone();
            async move {
                let bytes = bytes.lock().await.take();
                publish(plan, bytes)
                    .await
                    .map_err(|error| capture_step_error(&error, BackupError::Publish))
            }
        })
        .await?;
        if let Publication::Verified(verified) = result {
            return Ok(Some(verified));
        }
    }
    Ok(None)
}

fn manifest_key(slot: DateTime<Utc>) -> String {
    format!("forgejo-runs/{}.json", slot.format("%Y-%m-%d"))
}

async fn store_manifest(
    writer: &GcsStorage,
    reader: &GcsStorage,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let key = manifest_key(manifest.slot);
    let bytes = serde_json::to_vec(manifest)?;
    ensure!(
        bytes.len() <= MANIFEST_LIMIT,
        "Forgejo backup inventory exceeds manifest limit"
    );
    let write = writer.put_immutable(&key, &bytes, "application/json").await;
    let generation = write.as_ref().ok().map(|object| object.generation);
    let read = reader
        .archive_read_bounded(&key, generation, MANIFEST_LIMIT)
        .await?;
    ensure!(
        read.object.bytes == bytes,
        "Forgejo backup manifest readback mismatch"
    );
    Ok(())
}

fn environment(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

async fn capture(context: &Context, selected_slot: DateTime<Utc>) -> dbos::Result<(), BackupError> {
    let archive = verified_archive(git_bundle::archive_clients(), environment);
    capture_into(context, selected_slot, archive).await
}

/// The archive's writer and reader, once its bucket is in the expected project.
async fn verified_archive(
    clients: impl std::future::Future<Output = anyhow::Result<(GcsStorage, GcsStorage)>>,
    lookup: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<(GcsStorage, GcsStorage)> {
    let (writer, reader) = clients.await?;
    cloud::archives_project::verify_archives_project(&reader, lookup).await?;
    Ok((writer, reader))
}

async fn capture_into(
    context: &Context,
    selected_slot: DateTime<Utc>,
    archive: impl std::future::Future<Output = anyhow::Result<(GcsStorage, GcsStorage)>>,
) -> dbos::Result<(), BackupError> {
    let inventory = dbos::step_with("read-forgejo-backup-inventory", retries(), || async {
        inventory(context)
            .await
            .map_err(|_| dbos::Error::Application(BackupError::Inventory))
    })
    .await?;
    let (writer, reader) = archive
        .await
        .map_err(|_| dbos::Error::Application(BackupError::Archive))?;
    let manifest = capture_inventory(inventory, selected_slot, &writer, &reader, |source| {
        prepare(context, source)
    })
    .await?;
    let (verified, failed) = (manifest.verified.len(), manifest.failed.len());
    let eligible = manifest.inventory.eligible.len();
    tracing::info!(
        eligible,
        verified,
        failed,
        empty = manifest.inventory.empty,
        github_source = manifest.inventory.github_source,
        unprovisioned = manifest.inventory.unprovisioned,
        unavailable = manifest.inventory.unavailable,
        unexpected = manifest.inventory.unexpected,
        firm_library = manifest.inventory.firm_library,
        non_project = manifest.inventory.non_project,
        "daily Forgejo Git backup inventory recorded"
    );
    Ok(())
}

/// The recorded outcome of one repository's capture. Only an exhausted step or
/// a repository that keeps moving is a failed capture; any other error ends the
/// run so that DBOS resumes it.
fn settled(
    captured: dbos::Result<Option<Verified>, BackupError>,
) -> dbos::Result<Result<Verified, FailureReason>, BackupError> {
    let errors = match captured {
        Ok(verified) => return Ok(verified.ok_or(FailureReason::BundleChanged)),
        Err(dbos::Error::MaxStepRetriesExceeded { errors, .. }) => errors,
        Err(error) => return Err(error),
    };
    Ok(Err(match errors.last() {
        Some(dbos::Error::Application(BackupError::BundleTooLarge)) => {
            FailureReason::BundleTooLarge
        }
        Some(dbos::Error::Application(BackupError::Capture)) => FailureReason::CaptureFailed,
        Some(dbos::Error::Application(BackupError::Publish)) => FailureReason::PublicationFailed,
        _ => FailureReason::StepFailed,
    }))
}

async fn capture_inventory<Prepare, PrepareResult>(
    inventory: Inventory,
    selected_slot: DateTime<Utc>,
    writer: &GcsStorage,
    reader: &GcsStorage,
    prepare: Prepare,
) -> dbos::Result<Manifest, BackupError>
where
    Prepare: Fn(Source) -> PrepareResult + Sync,
    PrepareResult: std::future::Future<Output = anyhow::Result<(Prepared, Vec<u8>)>> + Send,
{
    let mut verified = Vec::new();
    let mut failed = Vec::new();
    for source in inventory.eligible.iter().copied() {
        let prepare = &prepare;
        let captured = capture_project(
            || prepare(source),
            |plan, bytes| async move {
                publish_capture(writer, reader, source, &plan, bytes, prepare(source)).await
            },
        )
        .await;
        match settled(captured)? {
            Ok(result) => verified.push(result),
            Err(reason) => failed.push(FailedCapture { source, reason }),
        }
    }
    let manifest = Manifest {
        slot: selected_slot,
        inventory,
        verified,
        failed,
    };
    dbos::step_with("publish-daily-git-backup-manifest", retries(), || async {
        store_manifest(writer, reader, &manifest)
            .await
            .map_err(|_| dbos::Error::Application(BackupError::Publish))
    })
    .await?;
    Ok(manifest)
}

async fn load_manifest(
    reader: &GcsStorage,
    slot: DateTime<Utc>,
) -> anyhow::Result<Option<Manifest>> {
    match reader
        .archive_read_bounded(&manifest_key(slot), None, MANIFEST_LIMIT)
        .await
    {
        Ok(object) => {
            let manifest: Manifest = serde_json::from_slice(&object.object.bytes)?;
            ensure!(
                manifest.slot == slot,
                "Forgejo backup manifest slot mismatch"
            );
            Ok(Some(manifest))
        }
        Err(StorageError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn check_coverage(
    context: &Context,
    checked_at: DateTime<Utc>,
    reader: impl std::future::Future<Output = anyhow::Result<GcsStorage>>,
) -> anyhow::Result<Option<String>> {
    let inventory = inventory(context).await?;
    verify_coverage(&inventory, &reader.await?, checked_at).await
}

async fn verify_coverage(
    inventory: &Inventory,
    reader: &GcsStorage,
    checked_at: DateTime<Utc>,
) -> anyhow::Result<Option<String>> {
    let current = slot(checked_at);
    let previous = current - TimeDelta::days(1);
    let manifests = [
        load_manifest(reader, current).await?,
        load_manifest(reader, previous).await?,
    ];
    let mut latest = BTreeMap::new();
    for entry in manifests
        .iter()
        .flatten()
        .flat_map(|manifest| &manifest.verified)
    {
        let key = (
            entry.source.firm,
            entry.source.project,
            entry.source.repository,
        );
        if entry.cutoff >= checked_at - MAX_AGE && entry.cutoff <= checked_at {
            latest.entry(key).or_insert(entry);
        }
    }
    // A repository that became eligible after the latest daily run, such as a
    // Project imported from GitHub, waits for the next run instead of alerting.
    let inventoried: std::collections::BTreeSet<_> = manifests
        .iter()
        .flatten()
        .flat_map(|manifest| &manifest.inventory.eligible)
        .map(|source| (source.firm, source.project, source.repository))
        .collect();
    let mut stale = 0;
    let mut awaiting = 0;
    for source in &inventory.eligible {
        let key = (source.firm, source.project, source.repository);
        let Some(entry) = latest.get(&key) else {
            if inventoried.contains(&key) {
                tracing::warn!(firm = %source.firm, project = %source.project, repository = source.repository, "Forgejo Git backup is missing or stale");
                stale += 1;
            } else {
                awaiting += 1;
            }
            continue;
        };
        let bundle = bundle_key(*source, entry.attempt);
        let receipt = format!("{bundle}.receipt.json");
        let (stored_bundle, stored_receipt) = tokio::join!(
            reader.archive_generation_for_verifier(&bundle),
            reader.archive_generation_for_verifier(&receipt),
        );
        if !stored_bundle.is_ok_and(|generation| generation == entry.generation)
            || !stored_receipt.is_ok_and(|generation| generation == entry.receipt_generation)
        {
            tracing::warn!(firm = %source.firm, project = %source.project, repository = source.repository, "Forgejo Git backup is missing or stale");
            stale += 1;
        }
    }
    if awaiting > 0 {
        tracing::info!(
            awaiting,
            "Forgejo repositories await their first daily Git backup"
        );
    }
    let overdue_slot = slot(checked_at - TimeDelta::hours(2));
    let due = manifests
        .iter()
        .flatten()
        .find(|manifest| manifest.slot == overdue_slot);
    let missed = due.is_none();
    let failed = due.map_or(0, |manifest| {
        manifest
            .inventory
            .eligible
            .len()
            .saturating_sub(manifest.verified.len())
    });
    if stale == 0
        && failed == 0
        && !missed
        && inventory.unavailable == 0
        && inventory.unexpected == 0
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "Forgejo Git backup coverage needs attention. Missing or stale: {stale}. Failed captures: {failed}. Unavailable: {}. Unexpected: {}. Overdue daily run: {missed}.",
        inventory.unavailable, inventory.unexpected
    )))
}

async fn monitor(context: &Context, checked_at: DateTime<Utc>) -> dbos::Result<(), BackupError> {
    monitor_coverage(context.slack.as_ref(), &context.channel, checked_at, || {
        check_coverage(context, checked_at, git_bundle::archive_storage())
    })
    .await
}

async fn monitor_coverage<Check, CheckResult>(
    slack: &dyn SlackBot,
    channel: &str,
    checked_at: DateTime<Utc>,
    check: Check,
) -> dbos::Result<(), BackupError>
where
    Check: Fn() -> CheckResult + Sync,
    CheckResult: std::future::Future<Output = anyhow::Result<Option<String>>> + Send,
{
    let problem = dbos::step("read-daily-git-backup-coverage", || async {
        let problem = check().await.unwrap_or_else(|_| {
            Some("Forgejo Git backup coverage could not be verified.".to_owned())
        });
        Ok(problem)
    })
    .await?;
    let Some(problem) = problem else {
        tracing::info!("Forgejo Git backup coverage is current");
        return Ok(());
    };
    tracing::warn!("{problem}");
    // The monitor runs hourly; an unchanged problem posts once per daily slot.
    let day = slot(checked_at);
    let key = format!(
        "{MONITOR}:{}:{}",
        day.timestamp(),
        &git_bundle::sha256_hex(problem.as_bytes())[..16]
    );
    dbos::step_with("alert-forgejo-backup-gap", retries(), || async {
        if super::post_once_keyed(slack, channel, &problem, &key, day).await {
            Ok(())
        } else {
            Err(dbos::Error::Application(BackupError::Alert))
        }
    })
    .await
}

type Scheduled = WorkflowRef<DateTime<Utc>, (), BackupError>;

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<ScheduleStarter> {
    let context = Arc::new(context);
    let capture_context = Arc::clone(&context);
    let capture = dbos.register_workflow(WORKFLOW, move |slot| {
        let context = Arc::clone(&capture_context);
        async move { capture(&context, slot).await }
    })?;
    let monitor = dbos.register_workflow(MONITOR, move |hour| {
        let context = Arc::clone(&context);
        async move { monitor(&context, hour).await }
    })?;
    let dbos = dbos.clone();
    Ok(Box::new(move |stop| {
        tokio::spawn(schedule(dbos, capture, monitor, TICK, stop))
    }))
}

pub(super) fn slot(now: DateTime<Utc>) -> DateTime<Utc> {
    const OFFSET: i64 = 3 * 3600;
    let elapsed = (now.timestamp() - OFFSET).rem_euclid(86400);
    DateTime::from_timestamp(now.timestamp() - elapsed, 0).unwrap_or(now)
}

async fn schedule(
    dbos: DBOS,
    capture: Scheduled,
    monitor: Scheduled,
    tick: Duration,
    stop: CancellationToken,
) {
    let mut queued = false;
    let mut last_capture = None;
    let mut last_monitor = None;
    loop {
        if !queued {
            queued = dbos
                .register_queue(
                    QUEUE,
                    QueueOptions {
                        concurrency: Some(1),
                        ..QueueOptions::default()
                    },
                    QueueConflict::UpdateIfLatestVersion,
                )
                .await
                .is_ok();
        }
        let now = Utc::now();
        let current = slot(now);
        if queued && last_capture != Some(current) {
            let id = format!("{WORKFLOW}:staging:{}", current.timestamp());
            if capture
                .start_with(
                    current,
                    StartOptions {
                        workflow_id: Some(&id),
                        queue: Some(QueueRequest::new(QUEUE)),
                        ..StartOptions::default()
                    },
                )
                .await
                .is_ok()
            {
                last_capture = Some(current);
            } else {
                tracing::error!("daily Forgejo Git backup admission failed");
            }
        }
        let hour =
            DateTime::from_timestamp(now.timestamp().div_euclid(3600) * 3600, 0).unwrap_or(now);
        if last_monitor != Some(hour) {
            let id = format!("{MONITOR}:staging:{}", hour.timestamp());
            if monitor
                .start_with(
                    hour,
                    StartOptions {
                        workflow_id: Some(&id),
                        ..StartOptions::default()
                    },
                )
                .await
                .is_ok()
            {
                last_monitor = Some(hour);
            } else {
                tracing::error!("Forgejo Git backup monitor admission failed");
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(tick) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    mod archive;

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // Both executor lifetimes are part of the same recovery drill.
    async fn a_replacement_executor_reuses_an_upload_after_its_acknowledgement_is_lost() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Upload {
            prepared: AtomicUsize,
            committed: tokio::sync::Mutex<Option<(Uuid, Vec<u8>)>>,
            accepted: tokio::sync::Notify,
        }

        let port = store::test_support::postgres_test_port();
        let database =
            std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into());
        let url =
            format!("postgresql://postgres:synthetic@127.0.0.1:{port}/{database}?sslmode=disable");
        let mut config = crate::dbos_engine::config(&url, "forgejo-backup-restart-test");
        config.schema = format!("forgejo_backup_{}", Uuid::new_v4().simple());

        let state = Arc::new(Upload {
            prepared: AtomicUsize::new(0),
            committed: tokio::sync::Mutex::new(None),
            accepted: tokio::sync::Notify::new(),
        });
        let source = Source {
            firm: Uuid::new_v4(),
            project: Uuid::new_v4(),
            repository: 42,
        };
        let register = |executor: &DBOS, interrupt| {
            let state = Arc::clone(&state);
            executor
                .register_workflow("TestForgejoBackupReplay", move |()| {
                    let state = Arc::clone(&state);
                    async move {
                        let result = capture_project(
                            || async {
                                state.prepared.fetch_add(1, Ordering::Relaxed);
                                let bytes = b"synthetic immutable upload".to_vec();
                                Ok((
                                    Prepared {
                                        attempt: Uuid::new_v4(),
                                        cutoff: Utc::now(),
                                        intent: BundleIntent {
                                            size_bytes: bytes.len() as u64,
                                            sha256: git_bundle::sha256_hex(&bytes),
                                            refs_sha256: "synthetic".into(),
                                            head_sha256: "synthetic".into(),
                                        },
                                    },
                                    bytes,
                                ))
                            },
                            |plan, bytes| {
                                let state = Arc::clone(&state);
                                async move {
                                    if interrupt {
                                        let bytes =
                                            bytes.expect("initial process holds the bundle");
                                        assert!(state
                                            .committed
                                            .lock()
                                            .await
                                            .replace((plan.attempt, bytes))
                                            .is_none());
                                        state.accepted.notify_one();
                                        return std::future::pending().await;
                                    }
                                    assert!(
                                        bytes.is_none(),
                                        "replacement has only durable fingerprints"
                                    );
                                    let committed = state.committed.lock().await;
                                    let (attempt, bytes) =
                                        committed.as_ref().expect("upload survived");
                                    assert_eq!(*attempt, plan.attempt);
                                    assert_eq!(git_bundle::sha256_hex(bytes), plan.intent.sha256);
                                    Ok(Publication::Verified(Verified {
                                        source,
                                        attempt: *attempt,
                                        cutoff: plan.cutoff,
                                        generation: 17,
                                        receipt_generation: 18,
                                    }))
                                }
                            },
                        )
                        .await?;
                        Ok::<_, dbos::Error<BackupError>>(result.expect("verified archive").attempt)
                    }
                })
                .unwrap()
        };
        let first = DBOS::new(config.clone());
        let workflow = register(&first, true);
        first.launch().await.unwrap();
        let options = || StartOptions {
            workflow_id: Some("daily-synthetic-backup"),
            ..StartOptions::default()
        };
        workflow.start_with((), options()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), state.accepted.notified())
            .await
            .unwrap();
        first.shutdown().await;

        let second = DBOS::new(config.clone());
        let workflow = register(&second, false);
        second.launch().await.unwrap();
        let handle = workflow.start_with((), options()).await.unwrap();
        let attempt = tokio::time::timeout(Duration::from_secs(30), handle.result())
            .await
            .unwrap()
            .unwrap();
        let committed = state.committed.lock().await;
        assert_eq!(attempt, committed.as_ref().unwrap().0);
        assert_eq!(state.prepared.load(Ordering::Relaxed), 1);
        second.shutdown().await;

        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        // The schema name is derived only from a synthetic UUID above.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            config.schema
        )))
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    #[test]
    fn the_switch_alone_admits_the_backup_schedule() {
        for (staging, value, expected) in [
            ("false", Some("true"), Some(true)),
            ("true", Some("true"), Some(true)),
            ("false", None, Some(false)),
            ("true", Some("false"), Some(false)),
            ("true", Some("perhaps"), None),
        ] {
            let mut settings = vec![("NAVIGATOR_STAGING", staging)];
            settings.extend(value.map(|value| (ENABLED_ENV, value)));
            let admitted = enabled(crate::test_lookup::lookup(&settings)).ok();
            assert_eq!(admitted, expected, "{staging} {value:?}");
        }
    }

    #[test]
    fn inventory_failures_name_a_reason_but_never_the_repository() {
        let public = anyhow::Error::from(store::project_surfaces::SurfaceError::Forge(
            cloud::ForgeError::NotPrivate {
                name: "client-code".into(),
            },
        ));
        let reason = inventory_failure(&public);
        assert_eq!(reason, "a repository in the organization is not private");
        assert!(!reason.contains("client-code"));
        assert_eq!(
            inventory_failure(&anyhow::anyhow!("synthetic identity missing")),
            "the Firm's Forgejo identity could not be loaded"
        );
    }

    #[test]
    fn every_forge_failure_kind_has_a_reason_without_the_repository_name() {
        for (error, reason) in [
            (
                cloud::ForgeError::ForeignRepository {
                    name: "client-code".into(),
                },
                "a repository in the organization does not match its listed identity",
            ),
            (
                cloud::ForgeError::Authentication,
                "Forgejo refused the Firm's credential",
            ),
            (
                cloud::ForgeError::Api {
                    action: "listing client-code",
                    status: 500,
                },
                "the Forgejo inventory request failed",
            ),
            (
                cloud::ForgeError::Api {
                    action: "listing client-code",
                    status: 403,
                },
                "the Firm's credential may not list the organization's repositories",
            ),
            (
                cloud::ForgeError::InvalidConfig("client-code"),
                "the Firm's Forgejo identity is not mounted or is not valid",
            ),
        ] {
            assert_eq!(inventory_failure(&anyhow::Error::from(error)), reason);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn inventory_sorts_each_project_and_counts_unreadable_firms_and_stray_repositories() {
        let readable = Uuid::from_u128(1);
        let unreadable = Uuid::from_u128(2);
        let without_projects = Uuid::from_u128(3);
        let unresponsive = Uuid::from_u128(4);
        let project = |id: u128, code: &str, remote: Option<&str>| projects::FirmProjectSource {
            id: Uuid::from_u128(id),
            code: code.into(),
            status: "open".into(),
            repository_url: remote.map(str::to_owned),
        };
        let repository = |id, empty| cloud::forgejo_forge::BackupRepository { id, empty };
        let inventory = reconcile_inventory(
            [readable, unreadable, without_projects, unresponsive],
            |firm| async move {
                if firm == unresponsive {
                    std::future::pending::<()>().await;
                }
                if firm != readable {
                    return Err(anyhow::Error::from(cloud::ForgeError::Authentication));
                }
                Ok(Repositories::from([
                    ("eligible".to_owned(), repository(7, false)),
                    ("empty".to_owned(), repository(8, true)),
                    (
                        store::firm_library::REPOSITORY.to_owned(),
                        repository(9, false),
                    ),
                    ("stray".to_owned(), repository(10, false)),
                    ("shared-rules".to_owned(), repository(17, false)),
                ]))
            },
            |firm, after, _limit| async move {
                Ok(match (firm == readable, after) {
                    (true, None) => vec![
                        project(
                            11,
                            "eligible",
                            Some("https://forgejo.example.com/x/eligible.git"),
                        ),
                        project(12, "empty", None),
                        project(13, "unprovisioned", None),
                        project(14, "imported", Some("git@github.com:example/imported.git")),
                    ],
                    (true, Some(_)) => vec![project(
                        15,
                        "elsewhere",
                        Some("https://forgejo.example.com/y/elsewhere.git"),
                    )],
                    (false, None) if firm != without_projects => {
                        vec![project(16, "eligible", None)]
                    }
                    (false, _) => vec![],
                }
                .into_iter()
                .filter(|project| after.is_none_or(|after| project.id > after))
                .collect())
            },
            // `stray` is listed for another Firm, and listing a Project's own
            // repository never hides it.
            &non_project_repositories(|_| {
                Some(
                    serde_json::json!({
                        readable.to_string(): ["shared-rules", "eligible", "absent"],
                        unreadable.to_string(): ["stray"],
                    })
                    .to_string(),
                )
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(inventory.eligible.len(), 1);
        assert_eq!(inventory.eligible[0].repository, 7);
        assert_eq!(
            (
                inventory.empty,
                inventory.unprovisioned,
                inventory.github_source,
                inventory.unavailable,
                inventory.unexpected,
                inventory.firm_library,
                inventory.non_project,
            ),
            (1, 1, 1, 5, 1, 1, 1)
        );
    }

    #[test]
    fn non_project_repositories_are_optional_and_refuse_an_unreadable_map() {
        for unset in [None, Some(" ".to_owned())] {
            assert!(non_project_repositories(|_| unset.clone())
                .unwrap()
                .is_empty());
        }
        let error = non_project_repositories(|_| Some("shared-rules".into())).unwrap_err();
        assert!(error
            .to_string()
            .contains("NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES"));
    }

    #[test]
    fn exactly_one_slot_per_utc_day_with_latest_slot_catchup() {
        let at = |day, hour| Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap();

        assert_eq!(slot(at(12, 2)), at(11, 3));
        assert_eq!(slot(at(12, 3)), at(12, 3));
        assert_eq!(slot(at(12, 23)), at(12, 3));
        assert_eq!(slot(at(13, 0)), at(12, 3));
    }

    #[tokio::test]
    async fn a_firm_without_a_forgejo_identity_is_unavailable_and_a_rebound_project_is_never_prepared(
    ) {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "backup").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Backup inventory")
                    .await;
            let context = Context {
                postgres: PostgresDb::application().await.unwrap(),
                slack: Arc::new(crate::CapturingSlackBot::new()),
                channel: "C-OPS".into(),
                non_project: BTreeMap::new(),
            };

            let inventory = inventory(&context).await.unwrap();
            assert!(
                inventory.unavailable >= 1,
                "the seeded Firm has no Forgejo identity"
            );
            assert!(inventory.eligible.is_empty());

            let rebound = prepare(
                &context,
                Source {
                    firm: Uuid::now_v7(),
                    project: project.id,
                    repository: 1,
                },
            )
            .await
            .err()
            .expect("a Project bound to another Firm is refused");
            assert_eq!(
                rebound.to_string(),
                "Forgejo backup Project binding changed"
            );
            assert!(
                prepare(
                    &context,
                    Source {
                        firm,
                        project: project.id,
                        repository: 1,
                    },
                )
                .await
                .is_err(),
                "a Firm without a Forgejo identity has no forge to read"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn without_archive_credentials_capture_refuses_and_the_monitor_reports_a_gap() {
        assert!(
            std::env::var_os("NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS").is_none(),
            "this test runs without the archive credentials"
        );
        store::test_support::with_postgres(async {
            let slack = Arc::new(crate::CapturingSlackBot::new());
            let context = Context {
                postgres: PostgresDb::application().await.unwrap(),
                slack: slack.clone(),
                channel: "C-OPS".into(),
                non_project: BTreeMap::new(),
            };
            let checked_at = Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap();
            assert!(matches!(
                capture(&context, slot(checked_at)).await,
                Err(dbos::Error::Application(BackupError::Archive))
            ));
            monitor(&context, checked_at).await.unwrap();
            let posted = slack.posted_messages();
            assert_eq!(posted.len(), 1);
            assert_eq!(posted[0].0, "C-OPS");
            assert!(posted[0].1.contains("could not be verified"));

            monitor_coverage(slack.as_ref(), "C-OPS", checked_at, || async { Ok(None) })
                .await
                .unwrap();
            assert_eq!(
                slack.posted_messages().len(),
                1,
                "current coverage posts nothing"
            );

            let dbos = DBOS::new(super::super::config(
                "postgres://example.invalid/navigator",
                "forgejo-backup-test",
            ));
            let starter = register(&dbos, context).unwrap();
            let stop = CancellationToken::new();
            stop.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(5), starter(stop))
                .await
                .unwrap()
                .unwrap();
        })
        .await;
    }

    #[test]
    fn only_an_exhausted_step_or_a_moving_repository_is_a_failed_capture() {
        let exhausted = |error: Option<BackupError>| {
            settled(Err(dbos::Error::MaxStepRetriesExceeded {
                step: "synthetic".into(),
                attempts: 3,
                errors: error.map(dbos::Error::Application).into_iter().collect(),
            }))
            .unwrap()
            .err()
        };
        for (error, reason) in [
            (
                Some(BackupError::BundleTooLarge),
                FailureReason::BundleTooLarge,
            ),
            (Some(BackupError::Capture), FailureReason::CaptureFailed),
            (Some(BackupError::Publish), FailureReason::PublicationFailed),
            (Some(BackupError::Alert), FailureReason::StepFailed),
            (None, FailureReason::StepFailed),
        ] {
            assert_eq!(exhausted(error), Some(reason));
        }
        assert_eq!(
            settled(Ok(None)).unwrap().err(),
            Some(FailureReason::BundleChanged)
        );
        let ended = settled(Err(dbos::Error::Application(BackupError::Archive)));
        assert!(matches!(
            ended,
            Err(dbos::Error::Application(BackupError::Archive))
        ));
    }
}
