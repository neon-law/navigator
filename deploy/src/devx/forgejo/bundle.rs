//! Portable Git recovery proof. Document bytes, LFS and forge metadata have separate stores.
//!
//! `hudson ops forgejo bundle <local-mirror> <new-output>` restores every
//! bundled ref into a scratch mirror before publishing. The caller supplies a
//! stable mirror; this command never fetches or changes a live forge. Only refs
//! already present in that mirror are covered, including explicitly fetched PR refs.

mod coverage;

pub(in crate::devx) use coverage::verify_backups;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::atomic_directory::publish_no_clobber as publish_mirror_no_clobber;
use anyhow::{ensure, Context, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

#[cfg(test)]
static CREDENTIALS_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use cloud::git_bundle::{
    archive_clients, archive_storage, create, publish, sha256_hex, text, verify_bundle_bytes,
    verify_receipt, BundleReceipt, BUNDLE_CONTENT_TYPE,
};
#[cfg(test)]
use cloud::git_bundle::{git, verify_object_permissions};

pub(in crate::devx) fn run(mirror: &Path, output: &Path) -> Result<()> {
    create(mirror, output)?;
    println!(
        "Git bundle verified: Git history restored and all ref hashes match. LFS, document objects and forge metadata require separate backups."
    );
    Ok(())
}

pub(in crate::devx) fn archive(
    mirror: &Path,
    object: &str,
    receipt_path: &Path,
    publish_receipt: bool,
) -> Result<()> {
    archive_from(mirror, object, receipt_path, publish_receipt, &|| {
        Box::pin(open_archive())
    })
}

fn archive_from(
    mirror: &Path,
    object: &str,
    receipt_path: &Path,
    publish_receipt: bool,
    open_archive: &dyn Fn() -> BoxFuture<'static, Result<ArchivePair>>,
) -> Result<()> {
    ensure!(
        coverage::project_key(object).is_some(),
        "use a Firm and Project Git bundle object key with a unique snapshot UUID"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let (writer, reader) = open_archive().await?;
        archive_once(
            mirror,
            object,
            receipt_path,
            publish_receipt,
            writer.as_ref(),
            reader.as_ref(),
        )
        .await
    })
}

/// Every ref of `repository` and the object it names, one per line.
fn ref_hashes(repository: &Path) -> Result<Vec<u8>> {
    text(
        repository,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )
}

/// Archive the mirror, or verify the receipt an earlier run left, then publish the receipt when asked.
async fn archive_once(
    mirror: &Path,
    object: &str,
    receipt_path: &Path,
    publish_receipt: bool,
    writer: &dyn cloud::StorageService,
    reader: &dyn cloud::StorageService,
) -> Result<()> {
    let receipt = if publish_receipt && receipt_path.exists() {
        let receipt: BundleReceipt = serde_json::from_slice(&std::fs::read(receipt_path)?)?;
        ensure!(
            receipt.object == object,
            "receipt does not name the requested bundle"
        );
        let temp = tempfile::tempdir()?;
        verify_receipt(&receipt, reader, temp.path()).await?;
        receipt
    } else {
        ensure!(!receipt_path.exists(), "receipt destination already exists");
        archive_with_storage(mirror, object, receipt_path, writer, reader).await?
    };
    if publish_receipt {
        publish(writer, reader, &receipt).await?;
    }
    Ok(())
}

async fn archive_with_storage(
    mirror: &Path,
    object: &str,
    receipt_path: &Path,
    writer: &dyn cloud::StorageService,
    reader: &dyn cloud::StorageService,
) -> Result<BundleReceipt> {
    let mirror = mirror.canonicalize().context("open local mirror")?;
    let temp = tempfile::tempdir().context("create private archive workspace")?;
    let bundle_path = temp.path().join("repository.bundle");
    let expected_refs = ref_hashes(&mirror)?;
    let expected_head = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    create(&mirror, &bundle_path)?;
    ensure!(
        ref_hashes(&mirror)? == expected_refs,
        "source refs changed during archive creation; retry from a stable mirror"
    );
    ensure!(
        text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])? == expected_head,
        "source default branch changed during archive creation; retry from a stable mirror"
    );
    let bytes = std::fs::read(&bundle_path).context("read verified bundle")?;
    let digest = sha256_hex(&bytes);
    let created = writer
        .put_immutable(object, &bytes, BUNDLE_CONTENT_TYPE)
        .await
        .context("create immutable archive object")?;
    let read = reader
        .get_generation(object, created.generation)
        .await
        .context("read back the exact archive generation")?;
    ensure!(
        read.generation == created.generation,
        "archive read-back generation changed"
    );
    ensure!(
        read.object.bytes.len() as u64 == created.size_bytes,
        "archive read-back size mismatch"
    );
    ensure!(
        sha256_hex(&read.object.bytes) == digest,
        "archive read-back digest mismatch"
    );
    verify_bundle_bytes(
        &read.object.bytes,
        temp.path(),
        &expected_refs,
        &expected_head,
    )?;
    let receipt = BundleReceipt {
        format: 1,
        object: object.to_owned(),
        generation: created.generation,
        size_bytes: created.size_bytes,
        sha256: digest,
        head: String::from_utf8(expected_head)?.trim().to_owned(),
        refs: String::from_utf8(expected_refs)?.trim_end().to_owned(),
    };
    write_receipt(receipt_path, &receipt)?;
    println!("Git bundle archive created and read-back restore verified. Receipt written.");
    Ok(receipt)
}

#[derive(Deserialize)]
struct ClosedProjectRow {
    code: String,
    firm_id: Option<uuid::Uuid>,
    status: String,
}

#[derive(Deserialize)]
struct ArchiveProject {
    id: uuid::Uuid,
    code: String,
    repository_url: Option<String>,
    firm_id: Option<uuid::Uuid>,
    status: String,
}

#[derive(Serialize)]
struct BackfillOutcome {
    project: String,
    outcome: &'static str,
}

#[derive(Deserialize)]
struct GitHubArchive {
    archived: bool,
}

type ArchivePair = (
    Box<dyn cloud::StorageService>,
    Box<dyn cloud::StorageService>,
);

pub(in crate::devx) fn backfill_closed(host: &str, receipts: &Path) -> Result<()> {
    backfill_closed_with(host, receipts, &|| Box::pin(open_archive()))
}

async fn open_archive() -> Result<ArchivePair> {
    let (writer, reader) = archive_clients().await?;
    Ok((Box::new(writer), Box::new(reader)))
}

fn backfill_closed_with(
    host: &str,
    receipts: &Path,
    open_archive: &dyn Fn() -> BoxFuture<'static, Result<ArchivePair>>,
) -> Result<()> {
    let receipts = receipts
        .canonicalize()
        .context("open private receipt directory")?;
    let metadata = receipts.metadata()?;
    ensure!(
        metadata.is_dir() && metadata.permissions().mode().trailing_zeros() >= 6,
        "receipt directory must be private (mode 0700)"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let (base, token) = cli::remote::resolve(Some(host))?;
        let client = cli::remote::authenticated_client_builder(&base)?
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        let lifecycle: Vec<ClosedProjectRow> = client
            .get(format!("{base}/app/api/project-lifecycle"))
            .bearer_auth(&token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let projects: Vec<ArchiveProject> =
            serde_json::from_str(&cli::remote::fetch_project_list(&client, &base, &token).await?)?;
        let mut archive = None;
        let mut report = Vec::new();
        for row in lifecycle.into_iter().filter(|row| row.status == "closed") {
            let matches: Vec<_> = projects.iter().filter(|project| {
                    project.code == row.code && project.firm_id == row.firm_id && project.status == "closed"
                }).collect();
            let outcome = match matches.as_slice() {
                [project] if project.repository_url.is_some() => {
                    if archive.is_none() {
                        archive = Some(open_archive().await?);
                    }
                    let (writer, reader) = archive.as_ref().context("initialize Git archive identities")?;
                    backfill_one(&base, project, &receipts, writer.as_ref(), reader.as_ref()).await
                }
                [_] => "repository-unrecorded",
                [] => "project-inaccessible",
                _ => "ambiguous-project",
            };
            report.push(BackfillOutcome { project: row.code, outcome });
        }
        let mut report_file = tempfile::Builder::new()
            .prefix("closed-project-export-")
            .suffix(".json")
            .tempfile_in(&receipts)?;
        serde_json::to_writer_pretty(report_file.as_file_mut(), &report)?;
        report_file.as_file().sync_all()?;
        report_file.keep()?;
        let verified = report.iter().filter(|row| row.outcome == "verified").count();
        println!("Closed Projects: {}. Verified exports: {verified}. Outcomes are in the private report.", report.len());
        ensure!(verified == report.len(), "some closed Projects require review");
        Ok(())
    })
}

/// The owner and name of a closed Project's archived GitHub repository.
fn github_owner_name(remote: &str) -> Option<(String, String)> {
    let path = remote
        .trim()
        .trim_end_matches(".git")
        .strip_prefix("https://github.com/")?;
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| (owner.to_owned(), name.to_owned()))
}

async fn backfill_one(
    base: &str,
    project: &ArchiveProject,
    receipts: &Path,
    writer: &dyn cloud::StorageService,
    reader: &dyn cloud::StorageService,
) -> &'static str {
    let Some(url) = project.repository_url.as_deref() else {
        return "repository-unrecorded";
    };
    let Some((owner, repo)) = github_owner_name(url) else {
        return "source-is-not-github";
    };
    if repo != project.code
        || !cloud::workspace::is_valid_slug(&project.code)
        || !cloud::workspace::is_valid_slug(&owner)
    {
        return "source-project-mismatch";
    }
    if let Err(outcome) = check_github_archive(&owner, &repo).await {
        return outcome;
    }

    let Ok(client) = cli::remote::DocumentClient::connect(Some(base), &project.code).await else {
        return "project-inaccessible";
    };
    if client.project_id() != project.id {
        return "ambiguous-project";
    }
    let Ok(documents) = client.list_documents().await else {
        return "documents-inaccessible";
    };
    let commits: std::collections::BTreeSet<_> = documents
        .iter()
        .filter(|document| document.kind.as_deref() == Some("closed_repository"))
        .filter_map(|document| document.metadata.as_ref()?.get("commit_sha")?.as_str())
        .collect();
    let Some(commit) = commits.first().filter(|_| commits.len() == 1) else {
        return "missing-or-ambiguous-close-commit";
    };
    export_closed_source(url, commit, project.id, receipts, writer, reader).await
}

/// Mirror `url`, confirm its HEAD is the filed close commit, and archive it once: a matching receipt is restored
/// from storage instead of archived again.
async fn export_closed_source(
    url: &str,
    commit: &str,
    project_id: uuid::Uuid,
    receipts: &Path,
    writer: &dyn cloud::StorageService,
    reader: &dyn cloud::StorageService,
) -> &'static str {
    let Ok(scratch) = tempfile::tempdir() else {
        return "workspace-unavailable";
    };
    let mirror = scratch.path().join("mirror");
    let clone = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        tokio::process::Command::new("git")
            .args(["clone", "--mirror", "--", url])
            .arg(&mirror)
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true)
            .output(),
    )
    .await;
    if !matches!(clone, Ok(Ok(output)) if output.status.success()) {
        return "clone-failed";
    }
    if !matches!(text(&mirror, &["rev-parse", "HEAD"]), Ok(head) if verify_close_head(commit, &head))
    {
        return "close-commit-mismatch";
    }
    let Ok(refs) = ref_hashes(&mirror) else {
        return "refs-unavailable";
    };
    let Ok(head) = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"]) else {
        return "refs-unavailable";
    };
    let fingerprint = sha256_hex(&[head.as_slice(), refs.as_slice()].concat());
    let object_prefix = format!("closed/{project_id}/{fingerprint}/");
    let key = format!("{object_prefix}{}.bundle", uuid::Uuid::new_v4());
    let receipt = receipts.join(format!("{project_id}-{fingerprint}.json"));
    let result = if receipt.exists() {
        if !receipt_matches_source(&receipt, &object_prefix, &head, &refs) {
            return "receipt-does-not-match-source";
        }
        restore_with_storage(&receipt, &scratch.path().join("restored"), reader).await
    } else {
        archive_with_storage(&mirror, &key, &receipt, writer, reader)
            .await
            .map(|_| ())
    };
    if result.is_ok() {
        "verified"
    } else {
        "archive-or-restore-failed"
    }
}

/// Whether the saved receipt names an object under this source's prefix with its exact refs.
fn receipt_matches_source(receipt: &Path, object_prefix: &str, head: &[u8], refs: &[u8]) -> bool {
    std::fs::read(receipt)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<BundleReceipt>(&bytes).ok())
        .is_some_and(|receipt| {
            receipt.object.starts_with(object_prefix)
                && format!("{}\n", receipt.head).as_bytes() == head
                && format!("{}\n", receipt.refs).as_bytes() == refs
        })
}

async fn check_github_archive(owner: &str, repo: &str) -> Result<(), &'static str> {
    let metadata = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::process::Command::new("gh")
            .args([
                "api",
                "--hostname",
                "github.com",
                &format!("repos/{owner}/{repo}"),
            ])
            .env("GH_PROMPT_DISABLED", "1")
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let Ok(Ok(metadata)) = metadata else {
        return Err("github-inaccessible");
    };
    if !metadata.status.success() {
        return Err("github-inaccessible");
    }
    archived(&metadata.stdout)
}

/// A closed Project's GitHub source is exported only once GitHub reports it archived.
fn archived(metadata: &[u8]) -> Result<(), &'static str> {
    match serde_json::from_slice::<GitHubArchive>(metadata) {
        Ok(GitHubArchive { archived: true }) => Ok(()),
        Ok(_) => Err("repository-not-archived"),
        Err(_) => Err("github-metadata-unavailable"),
    }
}

fn verify_close_head(filed: &str, actual: &[u8]) -> bool {
    matches!(filed.len(), 40 | 64)
        && filed.bytes().all(|byte| byte.is_ascii_hexdigit())
        && std::str::from_utf8(actual).is_ok_and(|head| head.trim_end().eq_ignore_ascii_case(filed))
}

pub(in crate::devx) fn restore(receipt_path: &Path, output: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let storage = archive_storage().await?;
        restore_with_storage(receipt_path, output, &storage).await
    })
}

async fn restore_with_storage(
    receipt_path: &Path,
    output: &Path,
    reader: &dyn cloud::StorageService,
) -> Result<()> {
    let receipt: BundleReceipt = serde_json::from_slice(
        &std::fs::read(receipt_path).context("read private bundle receipt")?,
    )
    .context("parse bundle receipt")?;
    ensure!(!output.exists(), "restore destination already exists");
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .context("open restore directory")?;
    let temp = tempfile::tempdir_in(&parent).context("create private restore workspace")?;
    let restored = verify_receipt(&receipt, reader, temp.path()).await?;
    publish_mirror_no_clobber(&restored, output)?;
    println!("Git bundle restored and verified from the receipt's exact generation.");
    Ok(())
}

#[cfg(test)]
#[test]
fn archive_iam_refuses_each_excess_permission() {
    let creator = String::from("storage.objects.create");
    assert!(verify_object_permissions(std::slice::from_ref(&creator), true).is_ok());
    for operation in ["get", "list", "update", "delete", "move", "restore"] {
        let elevated = [creator.clone(), format!("storage.objects.{operation}")];
        assert!(
            verify_object_permissions(&elevated, true).is_err(),
            "{operation}"
        );
    }
    let reader = ["storage.objects.get".into(), "storage.objects.list".into()];
    assert!(verify_object_permissions(&reader, false).is_ok());
    assert!(
        verify_object_permissions(&[reader[0].clone(), reader[1].clone(), creator], false).is_err()
    );
}

fn write_receipt(path: &Path, receipt: &BundleReceipt) -> Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .context("open receipt directory")?;
    ensure!(!path.exists(), "receipt destination already exists");
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(&serde_json::to_vec_pretty(receipt)?)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .context("publish private archive receipt without overwrite")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn restores_refs_to_relative_output_and_never_overwrites() -> Result<()> {
        let work = tempfile::tempdir_in(".")?;
        text(work.path(), &["init", "--initial-branch=main", "source"])?;
        let root = work.path().canonicalize()?;
        let source = root.join("source");
        text(
            &source,
            &[
                "-c",
                "user.name=Synthetic",
                "-c",
                "user.email=synthetic@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "Synthetic backup fixture",
            ],
        )?;
        text(&source, &["branch", "feature"])?;
        text(&source, &["tag", "v1"])?;
        text(&source, &["update-ref", "refs/pull/1/head", "HEAD"])?;
        let mirror = root.join("mirror.git");
        git(
            work.path(),
            &[
                "clone".as_ref(),
                "--mirror".as_ref(),
                source.as_os_str(),
                mirror.as_os_str(),
            ],
        )?;
        let output = work.path().join("backup.bundle");
        let expected_refs = ref_hashes(&mirror)?;
        let expected_head = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
        create(&mirror, &output)?;
        let proof = tempfile::tempdir_in(&root)?;
        let restored_from_bytes = verify_bundle_bytes(
            &std::fs::read(&output)?,
            proof.path(),
            &expected_refs,
            &expected_head,
        )?;
        assert_eq!(ref_hashes(&restored_from_bytes)?, expected_refs);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&output)?.permissions().mode() & 0o777,
                0o600
            );
        }
        let before = std::fs::read(&output)?;
        assert!(create(&mirror, &output).is_err());
        assert_eq!(std::fs::read(&output)?, before);
        let published = output.canonicalize()?;
        let restored = root.join("independent.git");
        git(
            work.path(),
            &[
                "clone".as_ref(),
                "--mirror".as_ref(),
                published.as_os_str(),
                restored.as_os_str(),
            ],
        )?;
        let refs = text(&restored, &["for-each-ref", "--format=%(refname)"])?;
        assert_eq!(
            String::from_utf8(refs)?,
            "refs/heads/feature\nrefs/heads/main\nrefs/pull/1/head\nrefs/tags/v1\n"
        );
        std::fs::write(
            mirror.join("shallow"),
            text(&mirror, &["rev-parse", "main"])?,
        )?;
        let shallow_output = work.path().join("shallow.bundle");
        assert!(create(&mirror, &shallow_output).is_err());
        assert!(!shallow_output.exists());
        Ok(())
    }

    #[test]
    fn rejects_non_mirror_and_empty_repository_without_publishing() -> Result<()> {
        let work = tempfile::tempdir()?;
        text(work.path(), &["init", "--bare", "source.git"])?;
        let source = work.path().join("source.git");
        let output = work.path().join("backup.bundle");
        assert!(create(&source, &output).is_err());
        text(&source, &["config", "remote.origin.mirror", "true"])?;
        assert!(create(&source, &output).is_err());
        assert!(!output.exists());
        Ok(())
    }

    #[derive(Clone, Default)]
    struct MemoryStorage {
        bytes: std::sync::Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        corrupt_read: bool,
    }

    #[async_trait::async_trait]
    impl cloud::StorageService for MemoryStorage {
        async fn put(
            &self,
            _key: &str,
            _bytes: &[u8],
            _content_type: &str,
        ) -> std::result::Result<(), cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("overwrite put"))
        }
        async fn get(
            &self,
            key: &str,
        ) -> std::result::Result<cloud::StoredObject, cloud::StorageError> {
            let bytes = self
                .bytes
                .lock()
                .expect("lock")
                .get(key)
                .cloned()
                .ok_or_else(|| cloud::StorageError::NotFound(key.into()))?;
            Ok(cloud::StoredObject {
                modified: None,
                key: key.into(),
                bytes,
                content_type: BUNDLE_CONTENT_TYPE.into(),
            })
        }
        async fn delete(&self, _key: &str) -> std::result::Result<(), cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("delete"))
        }
        async fn signed_url(
            &self,
            _key: &str,
            _expires_in: std::time::Duration,
        ) -> std::result::Result<String, cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("signed_url"))
        }
        async fn put_immutable(
            &self,
            key: &str,
            bytes: &[u8],
            _content_type: &str,
        ) -> std::result::Result<cloud::ImmutableObject, cloud::StorageError> {
            let mut slot = self.bytes.lock().expect("lock");
            if slot.contains_key(key) {
                return Err(cloud::StorageError::Gcs {
                    key: key.into(),
                    message: "precondition failed".into(),
                });
            }
            slot.insert(key.to_owned(), bytes.to_vec());
            Ok(cloud::ImmutableObject {
                generation: 23,
                size_bytes: bytes.len() as u64,
            })
        }
        async fn get_generation(
            &self,
            key: &str,
            generation: u64,
        ) -> std::result::Result<cloud::VersionedObject, cloud::StorageError> {
            if generation != 23 {
                return Err(cloud::StorageError::NotFound(key.into()));
            }
            let mut object = self.get(key).await?;
            if self.corrupt_read && !object.bytes.is_empty() {
                object.bytes[0] ^= 1;
            }
            Ok(cloud::VersionedObject { object, generation })
        }
    }

    fn synthetic_mirror(root: &Path) -> Result<std::path::PathBuf> {
        text(root, &["init", "--initial-branch=main", "source"])?;
        let source = root.join("source");
        text(
            &source,
            &[
                "-c",
                "user.name=Synthetic",
                "-c",
                "user.email=synthetic@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "Synthetic archive fixture",
            ],
        )?;
        text(&source, &["branch", "feature"])?;
        text(&source, &["tag", "v1"])?;
        text(&source, &["update-ref", "refs/pull/9/head", "HEAD"])?;
        let mirror = root.join("mirror.git");
        git(
            root,
            &[
                "clone".as_ref(),
                "--mirror".as_ref(),
                source.as_os_str(),
                mirror.as_os_str(),
            ],
        )?;
        Ok(mirror)
    }

    #[tokio::test]
    async fn firm_coverage_restores_fresh_generations_and_reports_inventory_gaps() -> Result<()> {
        use chrono::{TimeDelta, Utc};
        use cloud::{gcs::ArchiveObject, StorageService};
        use coverage::Disposition;
        use uuid::Uuid;

        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let storage = MemoryStorage::default();
        let firm = Uuid::new_v4();
        let fresh = Uuid::new_v4();
        let stale = Uuid::new_v4();
        let wrong_generation = Uuid::new_v4();
        let unexpected = Uuid::new_v4();
        let now = Utc::now();
        let mut objects = Vec::new();
        for project in [fresh, stale, wrong_generation, unexpected] {
            let key = format!("forgejo/{firm}/{project}/{}.bundle", Uuid::new_v4());
            let receipt_path = work.path().join(project.to_string());
            let receipt =
                archive_with_storage(&mirror, &key, &receipt_path, &storage, &storage).await?;
            publish(&storage, &storage, &receipt).await?;
            publish(&storage, &storage, &receipt).await?;
            assert!(storage
                .put_immutable(&key, b"replacement", BUNDLE_CONTENT_TYPE)
                .await
                .is_err());
            assert!(storage.delete(&key).await.is_err());
            objects.push(ArchiveObject {
                key: format!("{key}.receipt.json"),
                generation: 23,
                created_at: now,
            });
            objects.push(ArchiveObject {
                key,
                generation: if project == wrong_generation {
                    24
                } else {
                    receipt.generation
                },
                created_at: if project == stale {
                    now - TimeDelta::hours(27)
                } else {
                    now
                },
            });
        }
        let projects = [
            (fresh, Disposition::BundleRequired),
            (stale, Disposition::BundleRequired),
            (wrong_generation, Disposition::BundleRequired),
            (Uuid::new_v4(), Disposition::BundleRequired),
            (Uuid::new_v4(), Disposition::Empty),
            (Uuid::new_v4(), Disposition::GithubSource),
        ]
        .into_iter()
        .collect();

        let (counts, gaps) = coverage::report(&storage, firm, &projects, &objects, now).await;
        assert!(gaps);
        for outcome in [
            "verified",
            "stale_bundle",
            "invalid_receipt",
            "missing_bundle",
            "empty",
            "github_source",
            "unexpected_receipt",
        ] {
            assert_eq!(counts.get(outcome), Some(&1), "{outcome}");
        }
        Ok(())
    }

    #[tokio::test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn archive_receipt_and_restore_follow_the_complete_verified_round_trip() -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let receipt = work.path().join("archive.receipt");
        let output = work.path().join("restored.git");
        let storage = MemoryStorage::default();
        archive_with_storage(&mirror, "opaque-object-key", &receipt, &storage, &storage).await?;
        restore_with_storage(&receipt, &output, &storage).await?;
        assert_eq!(ref_hashes(&mirror)?, ref_hashes(&output)?);
        assert_eq!(
            text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?,
            text(&output, &["rev-parse", "--symbolic-full-name", "HEAD"])?
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_closed_project_without_a_matching_github_source_is_never_cloned() {
        let project = |repository_url: Option<&str>| ArchiveProject {
            id: uuid::Uuid::nil(),
            code: "sample-estate".to_owned(),
            repository_url: repository_url.map(str::to_owned),
            firm_id: None,
            status: "closed".to_owned(),
        };
        let receipts = tempfile::tempdir().unwrap();
        let storage = MemoryStorage::default();
        for (repository_url, outcome) in [
            (None, "repository-unrecorded"),
            (
                Some("https://forge.example.com/example-firm/sample-estate"),
                "source-is-not-github",
            ),
            (
                Some("https://github.com/example-firm/another-matter"),
                "source-project-mismatch",
            ),
            (
                Some("https://github.com/Example_Firm/sample-estate"),
                "source-project-mismatch",
            ),
        ] {
            assert_eq!(
                backfill_one(
                    "https://navigator.example.com",
                    &project(repository_url),
                    receipts.path(),
                    &storage,
                    &storage
                )
                .await,
                outcome
            );
        }
        assert_eq!(std::fs::read_dir(receipts.path()).unwrap().count(), 0);
        assert!(storage.bytes.lock().unwrap().is_empty());
    }

    #[test]
    fn closed_project_backfill_requires_an_existing_private_receipt_directory() {
        let work = tempfile::tempdir().unwrap();
        let host = "https://navigator.example.com";
        assert!(backfill_closed(host, &work.path().join("missing")).is_err());
        let shared = work.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert_eq!(
            backfill_closed(host, &shared).unwrap_err().to_string(),
            "receipt directory must be private (mode 0700)"
        );
        assert_eq!(std::fs::read_dir(&shared).unwrap().count(), 0);
    }

    #[test]
    fn a_receipt_is_published_private_and_never_replaced() -> Result<()> {
        let work = tempfile::tempdir()?;
        let path = work.path().join("archive.receipt");
        let receipt = BundleReceipt {
            format: 1,
            object: "opaque-object-key".to_owned(),
            generation: 7,
            size_bytes: 3,
            sha256: sha256_hex(b"abc"),
            head: "refs/heads/main".to_owned(),
            refs: String::new(),
        };
        write_receipt(&path, &receipt)?;
        assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
        let before = std::fs::read(&path)?;
        assert_eq!(
            write_receipt(&path, &receipt).unwrap_err().to_string(),
            "receipt destination already exists"
        );
        assert_eq!(std::fs::read(&path)?, before);

        let (head, refs) = (b"refs/heads/main\n".as_slice(), b"\n".as_slice());
        assert!(receipt_matches_source(&path, "opaque-", head, refs));
        assert!(!receipt_matches_source(&path, "closed/", head, refs));
        assert!(!receipt_matches_source(
            &path,
            "opaque-",
            b"refs/heads/trunk\n",
            refs
        ));
        assert!(!receipt_matches_source(
            &path,
            "opaque-",
            head,
            b"refs/heads/main 0\n"
        ));
        assert!(!receipt_matches_source(work.path(), "opaque-", head, refs));
        assert_eq!(
            receipt.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        Ok(())
    }

    #[tokio::test]
    async fn restore_refuses_receipts_it_cannot_honor_before_reading_storage() -> Result<()> {
        let work = tempfile::tempdir()?;
        let storage = MemoryStorage::default();
        let receipt = work.path().join("archive.receipt");
        let refusal = |output: std::path::PathBuf| {
            let (receipt, storage) = (&receipt, &storage);
            async move {
                restore_with_storage(receipt, &output, storage)
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };
        assert_eq!(
            refusal(work.path().join("restored.git")).await,
            "read private bundle receipt"
        );
        std::fs::write(&receipt, "not a receipt")?;
        assert_eq!(
            refusal(work.path().join("restored.git")).await,
            "parse bundle receipt"
        );
        let saved = |format: u32| {
            serde_json::json!({
                "format": format, "object": "opaque-object-key", "generation": 1,
                "size_bytes": 0, "sha256": "", "head": "", "refs": ""
            })
            .to_string()
        };
        std::fs::write(&receipt, saved(2))?;
        assert_eq!(
            refusal(work.path().join("restored.git")).await,
            "unsupported bundle receipt format"
        );
        std::fs::write(&receipt, saved(1))?;
        assert_eq!(
            refusal(work.path().to_path_buf()).await,
            "restore destination already exists"
        );
        assert!(storage.bytes.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn failed_read_back_never_publishes_a_receipt() -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let receipt = work.path().join("archive.receipt");
        let storage = MemoryStorage {
            bytes: std::sync::Arc::default(),
            corrupt_read: true,
        };
        assert!(
            archive_with_storage(&mirror, "opaque-object-key", &receipt, &storage, &storage)
                .await
                .is_err()
        );
        assert!(!receipt.exists());
        assert!(
            !storage.bytes.lock().expect("lock").is_empty(),
            "an immutable failed read-back may leave an orphan object"
        );
        Ok(())
    }

    #[test]
    fn read_back_verifier_rejects_ref_and_default_branch_mismatches() -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let bundle = work.path().join("verified.bundle");
        create(&mirror, &bundle)?;
        let bytes = std::fs::read(bundle)?;
        let refs = ref_hashes(&mirror)?;
        let head = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
        let wrong_refs = tempfile::tempdir_in(work.path())?;
        assert!(verify_bundle_bytes(
            &bytes,
            wrong_refs.path(),
            b"refs/heads/main deadbeef\n",
            &head
        )
        .is_err());
        let wrong_head = tempfile::tempdir_in(work.path())?;
        assert!(
            verify_bundle_bytes(&bytes, wrong_head.path(), &refs, b"refs/heads/other\n").is_err()
        );
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn no_clobber_publication_refuses_an_existing_empty_directory() -> Result<()> {
        let work = tempfile::tempdir()?;
        let source = work.path().join("verified.git");
        std::fs::create_dir(&source)?;
        std::fs::write(source.join("proof"), b"verified")?;
        let destination = work.path().join("restore.git");
        std::fs::create_dir(&destination)?;
        let error = publish_mirror_no_clobber(&source, &destination)
            .expect_err("existing empty path must not be replaced");
        assert!(error.to_string().contains("publish verified restore"));
        assert!(std::fs::read_dir(&destination)?.next().is_none());
        assert_eq!(std::fs::read(source.join("proof"))?, b"verified");
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn no_clobber_publication_is_explicitly_unsupported() {
        let error = publish_mirror_no_clobber(Path::new("source"), Path::new("destination"))
            .expect_err("unsupported platform must not use a weaker rename");
        assert!(error.to_string().contains("unsupported"));
    }

    struct DivergentStorage {
        bytes: Vec<u8>,
        generation: u64,
    }

    #[async_trait::async_trait]
    impl cloud::StorageService for DivergentStorage {
        async fn put(
            &self,
            _key: &str,
            _bytes: &[u8],
            _content_type: &str,
        ) -> std::result::Result<(), cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("overwrite put"))
        }
        async fn get(
            &self,
            key: &str,
        ) -> std::result::Result<cloud::StoredObject, cloud::StorageError> {
            Ok(cloud::StoredObject {
                modified: None,
                key: key.into(),
                bytes: self.bytes.clone(),
                content_type: BUNDLE_CONTENT_TYPE.into(),
            })
        }
        async fn delete(&self, _key: &str) -> std::result::Result<(), cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("delete"))
        }
        async fn signed_url(
            &self,
            _key: &str,
            _expires_in: std::time::Duration,
        ) -> std::result::Result<String, cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("signed_url"))
        }
        async fn get_generation(
            &self,
            key: &str,
            _generation: u64,
        ) -> std::result::Result<cloud::VersionedObject, cloud::StorageError> {
            Ok(cloud::VersionedObject {
                object: self.get(key).await?,
                generation: self.generation,
            })
        }
    }

    fn saved_receipt(generation: u64, size_bytes: u64, sha256: &str) -> BundleReceipt {
        BundleReceipt {
            format: 1,
            object: "opaque-object-key".into(),
            generation,
            size_bytes,
            sha256: sha256.into(),
            head: String::new(),
            refs: String::new(),
        }
    }

    #[test]
    fn git_failures_and_missing_paths_publish_nothing() -> Result<()> {
        let work = tempfile::tempdir()?;
        let git = text(
            work.path(),
            &["rev-parse", "--verify", "refs/does-not-exist"],
        )
        .unwrap_err();
        assert_eq!(git.to_string(), "Git recovery check failed");

        let output = work.path().join("backup.bundle");
        let missing = create(work.path().join("absent").as_path(), &output).unwrap_err();
        assert!(
            missing.to_string().contains("open local mirror"),
            "{missing}"
        );
        assert!(!output.exists());

        text(work.path(), &["init", "--initial-branch=main", "checkout"])?;
        let checkout = create(&work.path().join("checkout"), &output).unwrap_err();
        assert!(checkout.to_string().contains("bare mirror"), "{checkout}");

        let mirror = synthetic_mirror(work.path())?;
        run(&mirror, &work.path().join("verified.bundle"))?;
        assert!(work.path().join("verified.bundle").is_file());
        let nested = create(&mirror, &work.path().join("missing/backup.bundle")).unwrap_err();
        assert!(
            nested
                .to_string()
                .contains("open backup destination directory"),
            "{nested}"
        );

        let receipt = BundleReceipt {
            format: 1,
            object: "opaque".into(),
            generation: 1,
            size_bytes: 0,
            sha256: String::new(),
            head: String::new(),
            refs: String::new(),
        };
        let unpublished =
            write_receipt(&work.path().join("missing/receipt.json"), &receipt).unwrap_err();
        assert!(
            unpublished.to_string().contains("open receipt directory"),
            "{unpublished}"
        );
        Ok(())
    }

    #[test]
    fn archive_and_restore_fail_before_a_bucket_or_a_bad_key_is_used() {
        let key = archive(
            Path::new("unused"),
            "not-a-project-key",
            Path::new("receipt.json"),
            true,
        )
        .unwrap_err();
        assert_eq!(
            key.to_string(),
            "use a Firm and Project Git bundle object key with a unique snapshot UUID"
        );

        let object = format!(
            "forgejo/{}/{}/{}.bundle",
            uuid::Uuid::nil(),
            uuid::Uuid::from_u128(1),
            uuid::Uuid::from_u128(2)
        );
        let archived = archive(
            Path::new("unused"),
            &object,
            Path::new("receipt.json"),
            false,
        )
        .unwrap_err();
        assert!(
            format!("{archived:#}").contains("NAVIGATOR_FORGEJO_ARCHIVES_BUCKET"),
            "{archived:#}"
        );
        let restored = restore(Path::new("receipt.json"), Path::new("restored.git")).unwrap_err();
        assert!(
            format!("{restored:#}").contains("NAVIGATOR_FORGEJO_ARCHIVES_BUCKET"),
            "{restored:#}"
        );
    }

    #[tokio::test]
    async fn restore_reports_a_generation_size_or_digest_mismatch() -> Result<()> {
        let work = tempfile::tempdir()?;
        let receipt = work.path().join("archive.receipt");
        let output = work.path().join("missing/restored.git");
        std::fs::write(&receipt, serde_json::to_vec(&saved_receipt(1, 0, ""))?)?;
        let storage = MemoryStorage::default();
        let parent = restore_with_storage(&receipt, &output, &storage)
            .await
            .unwrap_err();
        assert!(
            parent.to_string().contains("open restore directory"),
            "{parent}"
        );

        let output = work.path().join("restored.git");
        std::fs::write(&receipt, serde_json::to_vec(&saved_receipt(23, 0, ""))?)?;
        let missing = restore_with_storage(&receipt, &output, &storage)
            .await
            .unwrap_err();
        assert_eq!(
            missing.to_string(),
            "read the receipt's exact archive generation"
        );
        assert!(!output.exists());

        let cases = [
            (
                DivergentStorage {
                    bytes: b"abcd".to_vec(),
                    generation: 9,
                },
                saved_receipt(5, 4, "00"),
                "archive generation does not match receipt",
            ),
            (
                DivergentStorage {
                    bytes: b"abcd".to_vec(),
                    generation: 5,
                },
                saved_receipt(5, 9, "00"),
                "archive size does not match receipt",
            ),
            (
                DivergentStorage {
                    bytes: b"abcd".to_vec(),
                    generation: 5,
                },
                saved_receipt(5, 4, "00"),
                "archive digest does not match receipt",
            ),
        ];
        for (storage, saved, expected) in cases {
            std::fs::write(&receipt, serde_json::to_vec(&saved)?)?;
            let error = restore_with_storage(&receipt, &output, &storage)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), expected);
            assert!(!output.exists());
        }
        Ok(())
    }

    struct LoginFile {
        _restore: crate::test_env::RestoreEnv,
        _dir: tempfile::TempDir,
    }

    impl LoginFile {
        fn host(base: &str) -> Self {
            let dir = tempfile::tempdir().expect("credentials dir");
            let path = dir.path().join("navigator.json");
            let mut creds = cli::credentials::Credentials::default();
            creds.set(
                base,
                cli::credentials::HostCredential {
                    token: "synthetic-operator".into(),
                    person_email: None,
                    role: None,
                    expires_at: chrono::Utc::now().timestamp() + 3_600,
                },
            );
            cli::credentials::save(&path, &creds).expect("save credentials");
            let restore = crate::test_env::RestoreEnv::of(["NAVIGATOR_CREDENTIALS_FILE"]);
            std::env::set_var("NAVIGATOR_CREDENTIALS_FILE", &path);
            Self {
                _restore: restore,
                _dir: dir,
            }
        }
    }

    fn private_dir(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("mode");
    }

    #[test]
    fn closed_project_backfill_writes_a_private_report_and_refuses_unverified_rows() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let _credentials = runtime.block_on(CREDENTIALS_ENV_LOCK.lock());
        let receipts = tempfile::tempdir().expect("receipts");
        private_dir(receipts.path());
        let (server, _login) = runtime.block_on(async {
            let server = MockServer::start().await;
            let login = LoginFile::host(&server.uri());
            Mock::given(method("GET"))
                .and(path("/app/api/project-lifecycle"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"code": "open-matter", "firm_id": null, "status": "open"},
                    {"code": "sample-estate", "firm_id": null, "status": "closed"},
                    {"code": "sample-estate", "firm_id": null, "status": "closed"},
                    {"code": "missing-matter", "firm_id": null, "status": "closed"},
                    {"code": "sample-divorce", "firm_id": null, "status": "closed"}
                ])))
                .mount(&server)
                .await;
            let project = uuid::Uuid::now_v7();
            Mock::given(method("GET"))
                .and(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {
                        "id": project,
                        "code": "sample-estate",
                        "repository_url": null,
                        "firm_id": null,
                        "status": "closed"
                    },
                    {
                        "id": uuid::Uuid::now_v7(),
                        "code": "sample-estate",
                        "repository_url": null,
                        "firm_id": null,
                        "status": "closed"
                    },
                    {
                        "id": uuid::Uuid::now_v7(),
                        "code": "sample-divorce",
                        "repository_url": null,
                        "firm_id": null,
                        "status": "closed"
                    }
                ])))
                .mount(&server)
                .await;
            (server, login)
        });
        let uri = server.uri();
        drop(runtime);
        let error = backfill_closed(&uri, receipts.path()).unwrap_err();
        assert!(
            format!("{error:#}").contains("some closed Projects require review"),
            "{error:#}"
        );
        let report = std::fs::read_dir(receipts.path())
            .expect("report dir")
            .next()
            .expect("report file")
            .expect("entry");
        let rows: Vec<serde_json::Value> =
            serde_json::from_reader(std::fs::File::open(report.path()).expect("open report"))
                .expect("report json");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3]["outcome"], "repository-unrecorded");
        assert!(rows.iter().any(|row| row["outcome"] == "ambiguous-project"));
        assert!(rows
            .iter()
            .any(|row| row["outcome"] == "project-inaccessible"));
        assert!(rows.iter().all(|row| row["outcome"] != "verified"));
    }

    #[tokio::test]
    #[allow(clippy::items_after_statements)]
    #[allow(clippy::too_many_lines)]
    async fn backfill_stops_before_clone_when_github_or_the_documents_do_not_match() {
        let _credentials = CREDENTIALS_ENV_LOCK.lock().await;
        let bin = tempfile::tempdir().expect("gh dir");
        let script = bin.path().join("gh");
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ \"${GH_FAKE_STATUS:-0}\" != 0 ]; then\n  exit \"$GH_FAKE_STATUS\"\nfi\ncat \"$GH_FAKE_BODY\"\n",
        )
        .expect("gh script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let _restore = crate::test_env::RestoreEnv::of([
            "PATH",
            "GH_FAKE_STATUS",
            "GH_FAKE_BODY",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
        ]);
        let previous_path = std::env::var_os("PATH");
        let inherited = previous_path
            .as_deref()
            .map(std::ffi::OsStr::to_string_lossy)
            .unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{inherited}", bin.path().display()));
        let body = bin.path().join("body.json");
        std::env::set_var("GH_FAKE_BODY", &body);

        let server = MockServer::start().await;
        let _login = LoginFile::host(&server.uri());
        let listed = uuid::Uuid::now_v7();
        let failing = uuid::Uuid::now_v7();
        let ambiguous = uuid::Uuid::now_v7();
        let exported = uuid::Uuid::now_v7();
        let work = tempfile::tempdir().expect("mirror workspace");
        let mirror = synthetic_mirror(work.path()).expect("mirror");
        let close_commit =
            String::from_utf8(text(&mirror, &["rev-parse", "HEAD"]).expect("head")).expect("utf-8");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": listed, "code": "sample-estate", "repository_url": null, "firm_id": null, "status": "closed"},
                {"id": failing, "code": "docs-fail", "repository_url": null, "firm_id": null, "status": "closed"},
                {"id": ambiguous, "code": "two-commits", "repository_url": null, "firm_id": null, "status": "closed"},
                {"id": exported, "code": "one-commit", "repository_url": null, "firm_id": null, "status": "closed"}
            ])))
            .mount(&server)
            .await;
        let document = |sha: &str| {
            serde_json::json!({
                "id": uuid::Uuid::now_v7(),
                "byte_size": 1,
                "sha256_hex": "ab",
                "filename": null,
                "kind": "closed_repository",
                "visibility": "firm",
                "slug": null,
                "inserted_at": "2026-01-01T00:00:00Z",
                "metadata": {"commit_sha": sha}
            })
        };
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{listed}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{exported}/documents")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([document(close_commit.trim())])),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{failing}/documents")))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ambiguous}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                document(&"a".repeat(40)),
                document(&"b".repeat(40))
            ])))
            .mount(&server)
            .await;

        let receipts = tempfile::tempdir().expect("receipts");
        let storage = MemoryStorage::default();
        // The owner and repository in the URL must match the project code for the
        // GitHub check to run. docs-fail and two-commits therefore use their own codes.
        fn github(code: &str, id: uuid::Uuid) -> ArchiveProject {
            ArchiveProject {
                id,
                code: code.to_owned(),
                repository_url: Some(format!("https://github.com/example-firm/{code}")),
                firm_id: None,
                status: "closed".into(),
            }
        }

        let with_gh = std::env::var_os("PATH").expect("PATH");
        std::env::set_var("PATH", bin.path().join("absent"));
        assert_eq!(
            check_github_archive("example-firm", "sample-estate").await,
            Err("github-inaccessible")
        );
        std::env::set_var("PATH", with_gh);
        std::env::set_var("GH_FAKE_STATUS", "1");
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("sample-estate", listed),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "github-inaccessible"
        );
        std::env::remove_var("GH_FAKE_STATUS");
        std::fs::write(&body, b"{\"archived\":false}").expect("body");
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("sample-estate", listed),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "repository-not-archived"
        );
        std::fs::write(&body, b"{").expect("broken");
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("sample-estate", listed),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "github-metadata-unavailable"
        );
        std::fs::write(&body, b"{\"archived\":true}").expect("archived");
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("missing-matter", uuid::Uuid::now_v7()),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "project-inaccessible"
        );
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("sample-estate", uuid::Uuid::now_v7()),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "ambiguous-project"
        );
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("sample-estate", listed),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "missing-or-ambiguous-close-commit"
        );
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("docs-fail", failing),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "documents-inaccessible"
        );
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("two-commits", ambiguous),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "missing-or-ambiguous-close-commit"
        );
        assert!(storage.bytes.lock().expect("lock").is_empty());
        assert_eq!(
            std::fs::read_dir(receipts.path())
                .expect("receipts")
                .count(),
            0
        );

        // Git reads the recorded URL from the local mirror instead of the network.
        std::env::set_var("GIT_CONFIG_COUNT", "1");
        std::env::set_var(
            "GIT_CONFIG_KEY_0",
            format!("url.{}.insteadOf", mirror.display()),
        );
        std::env::set_var(
            "GIT_CONFIG_VALUE_0",
            "https://github.com/example-firm/one-commit",
        );
        assert_eq!(
            backfill_one(
                &server.uri(),
                &github("one-commit", exported),
                receipts.path(),
                &storage,
                &storage
            )
            .await,
            "verified"
        );
        assert!(!storage.bytes.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn a_closed_source_is_exported_once_at_its_filed_head_and_later_restored_from_its_receipt(
    ) -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let url = mirror.to_str().context("utf-8 fixture path")?;
        let head = String::from_utf8(text(&mirror, &["rev-parse", "HEAD"])?)?;
        let head = head.trim();
        let receipts = work.path().join("receipts");
        std::fs::create_dir(&receipts)?;
        let storage = MemoryStorage::default();
        let project = uuid::Uuid::now_v7();

        let corrupt = MemoryStorage {
            bytes: std::sync::Arc::default(),
            corrupt_read: true,
        };
        assert_eq!(
            export_closed_source(url, head, project, &receipts, &corrupt, &corrupt).await,
            "archive-or-restore-failed"
        );
        let missing = work.path().join("absent.git");
        assert_eq!(
            export_closed_source(
                missing.to_str().context("utf-8")?,
                head,
                project,
                &receipts,
                &storage,
                &storage
            )
            .await,
            "clone-failed"
        );
        assert_eq!(
            export_closed_source(url, &"0".repeat(40), project, &receipts, &storage, &storage)
                .await,
            "close-commit-mismatch"
        );
        assert_eq!(std::fs::read_dir(&receipts)?.count(), 0, "nothing archived");

        assert_eq!(
            export_closed_source(url, head, project, &receipts, &storage, &storage).await,
            "verified"
        );
        let written: Vec<_> = std::fs::read_dir(&receipts)?.collect::<std::io::Result<_>>()?;
        assert_eq!(written.len(), 1);
        let receipt = written[0].path();
        let name = receipt
            .file_name()
            .and_then(|name| name.to_str())
            .context("receipt name")?;
        assert!(name.starts_with(&format!("{project}-")), "{name}");
        let stored = storage.bytes.lock().expect("lock").len();

        assert_eq!(
            export_closed_source(url, head, project, &receipts, &storage, &storage).await,
            "verified",
            "a rerun restores the existing receipt"
        );
        assert_eq!(
            storage.bytes.lock().expect("lock").len(),
            stored,
            "a rerun uploads nothing new"
        );

        let mut tampered: serde_json::Value = serde_json::from_slice(&std::fs::read(&receipt)?)?;
        tampered["object"] = serde_json::Value::String("elsewhere/object.bundle".into());
        std::fs::write(&receipt, serde_json::to_vec(&tampered)?)?;
        assert_eq!(
            export_closed_source(url, head, project, &receipts, &storage, &storage).await,
            "receipt-does-not-match-source"
        );
        Ok(())
    }

    /// An open Project is not exported, so a deployment with nothing closed is a complete run.
    #[test]
    fn a_backfill_with_nothing_closed_succeeds_with_an_empty_report() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _credentials = runtime.block_on(CREDENTIALS_ENV_LOCK.lock());
        let receipts = tempfile::tempdir().unwrap();
        private_dir(receipts.path());
        let (server, _login) = runtime.block_on(async {
            let server = MockServer::start().await;
            let login = LoginFile::host(&server.uri());
            Mock::given(method("GET"))
                .and(path("/app/api/project-lifecycle"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"code": "open-matter", "firm_id": null, "status": "open"}
                ])))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&server)
                .await;
            (server, login)
        });
        backfill_closed(&server.uri(), receipts.path()).unwrap();
        let report = std::fs::read_dir(receipts.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(report.path()).unwrap(), b"[]");
    }

    /// The command end to end against stored bytes: archive once and publish,
    /// verify the saved receipt on a rerun, and never replace a receipt.
    #[tokio::test]
    async fn an_archive_is_created_once_and_a_rerun_only_verifies_its_receipt() -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let receipt = work.path().join("archive.receipt");
        let storage = MemoryStorage::default();
        let object = "forgejo/firm/project/object.bundle";
        let count = || storage.bytes.lock().expect("lock").len();

        archive_once(&mirror, object, &receipt, false, &storage, &storage).await?;
        assert_eq!(count(), 1, "the bundle alone");
        let repeated = archive_once(&mirror, object, &receipt, false, &storage, &storage).await;
        assert_eq!(
            repeated.unwrap_err().to_string(),
            "receipt destination already exists"
        );
        archive_once(&mirror, object, &receipt, true, &storage, &storage).await?;
        assert_eq!(count(), 2, "the bundle and its published receipt");
        archive_once(&mirror, object, &receipt, true, &storage, &storage).await?;
        assert_eq!(count(), 2, "a rerun uploads nothing");

        let other = "forgejo/firm/project/other.bundle";
        let foreign = archive_once(&mirror, other, &receipt, true, &storage, &storage).await;
        assert_eq!(
            foreign.unwrap_err().to_string(),
            "receipt does not name the requested bundle"
        );
        storage
            .bytes
            .lock()
            .expect("lock")
            .insert(object.into(), b"changed".to_vec());
        let changed = archive_once(&mirror, object, &receipt, true, &storage, &storage).await;
        assert!(changed.is_err());
        assert_eq!(count(), 2);
        Ok(())
    }

    /// The archive opens only for a recorded repository, and a source outside
    /// GitHub or an archive that will not open exports nothing.
    #[test]
    fn a_recorded_repository_opens_the_archive_once_and_a_refused_one_stops_the_run() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let _credentials = runtime.block_on(CREDENTIALS_ENV_LOCK.lock());
        let receipts = tempfile::tempdir().expect("receipts");
        private_dir(receipts.path());
        let closed =
            |code: &str| serde_json::json!({"code": code, "firm_id": null, "status": "closed"});
        let recorded = |code: &str| {
            serde_json::json!({
                "id": uuid::Uuid::now_v7(), "code": code, "firm_id": null, "status": "closed",
                "repository_url": "https://forge.example.test/firm/source.git"
            })
        };
        let (server, _login) = runtime.block_on(async {
            let server = MockServer::start().await;
            let login = LoginFile::host(&server.uri());
            for (route, body) in [
                (
                    "/app/api/project-lifecycle",
                    serde_json::json!([closed("sample-one"), closed("sample-two")]),
                ),
                (
                    "/app/api/projects",
                    serde_json::json!([recorded("sample-one"), recorded("sample-two")]),
                ),
            ] {
                Mock::given(method("GET"))
                    .and(path(route))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            (server, login)
        });
        let refused = backfill_closed_with(&server.uri(), receipts.path(), &|| {
            Box::pin(async { anyhow::bail!("archive identity refused") })
        });
        assert_eq!(refused.unwrap_err().to_string(), "archive identity refused");
        assert_eq!(std::fs::read_dir(receipts.path()).unwrap().count(), 0);

        let opened = std::cell::Cell::new(0);
        let reviewed = backfill_closed_with(&server.uri(), receipts.path(), &|| {
            opened.set(opened.get() + 1);
            Box::pin(async {
                let pair: ArchivePair = (
                    Box::new(MemoryStorage::default()),
                    Box::new(MemoryStorage::default()),
                );
                Ok(pair)
            })
        });
        assert!(reviewed.unwrap_err().to_string().contains("require review"));
        assert_eq!(opened.get(), 1);
        let report = std::fs::read_dir(receipts.path()).unwrap().next();
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(report.unwrap().unwrap().path()).unwrap())
                .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|row| row["outcome"] == "source-is-not-github"));
    }

    /// The command opens its archive only for a well-formed key, and stores through the pair it opened.
    #[test]
    fn the_archive_command_stores_through_the_archive_it_opened() -> Result<()> {
        let work = tempfile::tempdir()?;
        let mirror = synthetic_mirror(work.path())?;
        let receipt = work.path().join("archive.receipt");
        let id = uuid::Uuid::now_v7();
        let object = format!("forgejo/{id}/{id}/{id}.bundle");
        let storage = MemoryStorage::default();
        let opened = std::cell::Cell::new(0);
        let open = || -> BoxFuture<'static, Result<ArchivePair>> {
            opened.set(opened.get() + 1);
            let (writer, reader) = (storage.clone(), storage.clone());
            Box::pin(async move { Ok((Box::new(writer) as _, Box::new(reader) as _)) })
        };
        assert!(archive_from(&mirror, "loose.bundle", &receipt, false, &open).is_err());
        assert_eq!(opened.get(), 0);
        archive_from(&mirror, &object, &receipt, false, &open)?;
        assert_eq!(opened.get(), 1);
        assert!(storage.bytes.lock().expect("lock").contains_key(&object));
        let saved: BundleReceipt = serde_json::from_slice(&std::fs::read(&receipt)?)?;
        assert_eq!(saved.object, object);
        Ok(())
    }
}

#[cfg(test)]
mod close_tests {
    use super::{archived, verify_close_head};

    #[test]
    fn only_a_source_github_reports_archived_is_exported() {
        assert_eq!(
            archived(br#"{"archived":true,"name":"sample-estate"}"#),
            Ok(())
        );
        assert_eq!(
            archived(br#"{"archived":false}"#),
            Err("repository-not-archived")
        );
        assert_eq!(
            archived(br#"{"message":"Not Found"}"#),
            Err("github-metadata-unavailable")
        );
    }

    #[test]
    fn closed_source_requires_the_exact_filed_head() {
        let filed = "a".repeat(40);
        assert!(verify_close_head(&filed, format!("{filed}\n").as_bytes()));
        assert!(!verify_close_head(&filed, "b".repeat(40).as_bytes()));
        assert!(!verify_close_head("aaaa", b"aaaa\n"));
        let digest = "ab".repeat(32);
        assert!(verify_close_head(
            &digest,
            format!("{}\n", digest.to_ascii_uppercase()).as_bytes()
        ));
        assert!(!verify_close_head(&"g".repeat(40), b"gggg\n"));
        assert!(!verify_close_head(&filed, b"\xff\n"));
    }
}
