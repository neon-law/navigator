//! Format and restore verification shared by the operator and scheduled Git archives.

use std::path::Path;
use std::process::Command;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::StorageService;

pub const BUNDLE_CONTENT_TYPE: &str = "application/x-git-bundle";

/// Private, durable facts needed to fetch and verify one exact archived object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleReceipt {
    pub format: u32,
    pub object: String,
    pub generation: u64,
    pub size_bytes: u64,
    pub sha256: String,
    pub head: String,
    pub refs: String,
}

pub fn git(repository: &Path, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("run Git recovery check")?;
    // Git diagnostics can contain remote credentials or source paths.
    ensure!(output.status.success(), "Git recovery check failed");
    Ok(output.stdout)
}

pub fn text(repository: &Path, args: &[&str]) -> Result<Vec<u8>> {
    git(
        repository,
        &args.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
    )
}

pub async fn verify_receipt(
    receipt: &BundleReceipt,
    reader: &dyn StorageService,
    scratch: &Path,
) -> Result<std::path::PathBuf> {
    ensure!(receipt.format == 1, "unsupported bundle receipt format");
    let expected_generation = receipt.generation;
    let read = reader
        .get_generation(&receipt.object, expected_generation)
        .await
        .context("read the receipt's exact archive generation")?;
    ensure!(
        read.generation == expected_generation,
        "archive generation does not match receipt"
    );
    ensure!(
        read.object.bytes.len() as u64 == receipt.size_bytes,
        "archive size does not match receipt"
    );
    ensure!(
        sha256_hex(&read.object.bytes) == receipt.sha256,
        "archive digest does not match receipt"
    );
    let refs = format!("{}\n", receipt.refs).into_bytes();
    let head = format!("{}\n", receipt.head).into_bytes();
    verify_bundle_bytes(&read.object.bytes, scratch, &refs, &head)
}

pub async fn archive_storage() -> Result<crate::GcsStorage> {
    let config = bundle_bucket()?;
    let path = std::env::var_os("NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS")
        .context("configure the dedicated Git archive verifier credential")?;
    let reader = crate::GcsStorage::archive_from_credentials(config, Path::new(&path)).await?;
    verify_object_permissions(&reader.archive_object_permissions().await?, false)?;
    Ok(reader)
}

fn bundle_bucket() -> Result<String> {
    let config = crate::GcsStorageConfig::forgejo_archives_from_env()
        .context("configure the explicit private Git archive bucket")?;
    ensure!(
        config.endpoint.is_none(),
        "Git bundle archive requires the real storage endpoint"
    );
    Ok(config.bucket)
}

pub async fn archive_clients() -> Result<(crate::GcsStorage, crate::GcsStorage)> {
    use crate::StorageService as _;
    let bucket = bundle_bucket()?;
    // Never the pod's own Workload Identity: that principal is not the
    // create-only uploader the bucket grants.
    let path = std::env::var_os("NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS")
        .context("configure the dedicated Git archive uploader credential")?;
    let writer = crate::GcsStorage::archive_from_credentials(bucket, Path::new(&path)).await?;
    let reader = archive_storage().await?;
    verify_object_permissions(&writer.archive_object_permissions().await?, true)?;
    ensure!(
        reader.retention_locked().await?,
        "Git bundle archive bucket must have locked retention"
    );
    Ok((writer, reader))
}

pub fn verify_object_permissions(permissions: &[String], uploader: bool) -> Result<()> {
    let actual: std::collections::BTreeSet<_> = permissions.iter().map(String::as_str).collect();
    let allowed = if uploader {
        std::collections::BTreeSet::from(["storage.objects.create"])
    } else {
        std::collections::BTreeSet::from(["storage.objects.get", "storage.objects.list"])
    };
    ensure!(
        actual == allowed,
        "effective Git archive {} permissions differ: expected {allowed:?}, found {actual:?}",
        if uploader { "uploader" } else { "verifier" }
    );
    Ok(())
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

pub fn verify_bundle_bytes(
    bytes: &[u8],
    workspace: &Path,
    expected_refs: &[u8],
    expected_head: &[u8],
) -> Result<std::path::PathBuf> {
    let restored = restore_bundle_bytes(bytes, workspace)?;
    ensure!(
        text(&restored, &["rev-parse", "--symbolic-full-name", "HEAD"])? == expected_head,
        "restored default branch does not match receipt"
    );
    ensure!(
        text(
            &restored,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        )? == expected_refs,
        "restored refs do not match receipt"
    );
    Ok(restored)
}

fn restore_bundle_bytes(bytes: &[u8], workspace: &Path) -> Result<std::path::PathBuf> {
    let bundle = workspace.join("readback.bundle");
    std::fs::write(&bundle, bytes).context("write private bundle read-back")?;
    let verifier = workspace.join("verifier.git");
    git(
        workspace,
        &["init".as_ref(), "--bare".as_ref(), verifier.as_os_str()],
    )?;
    git(
        &verifier,
        &["bundle".as_ref(), "verify".as_ref(), bundle.as_os_str()],
    )?;
    let restored = workspace.join("restored.git");
    git(
        workspace,
        &[
            "clone".as_ref(),
            "--mirror".as_ref(),
            bundle.as_os_str(),
            restored.as_os_str(),
        ],
    )?;
    text(&restored, &["fsck", "--full", "--strict"])?;
    Ok(restored)
}

pub fn create(mirror: &Path, output: &Path) -> Result<()> {
    let mirror = mirror.canonicalize().context("open local mirror")?;
    ensure!(!output.exists(), "bundle destination already exists");
    ensure!(
        text(&mirror, &["rev-parse", "--is-bare-repository"])? == b"true\n",
        "backup source must be a bare mirror"
    );
    ensure!(
        text(&mirror, &["config", "--bool", "remote.origin.mirror"])? == b"true\n",
        "backup source must be made with git clone --mirror"
    );
    ensure!(
        text(&mirror, &["rev-parse", "--is-shallow-repository"])? == b"false\n",
        "shallow repositories cannot provide a complete backup"
    );
    text(&mirror, &["fsck", "--full", "--strict"])?;
    let refs = text(
        &mirror,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )?;
    let head = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    ensure!(!refs.is_empty(), "cannot back up a repository without refs");
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .context("open backup destination directory")?;
    let work = tempfile::tempdir_in(parent).context("create private backup workspace")?;
    let bundle = work.path().join("repository.bundle");
    git(
        &mirror,
        &[
            "bundle".as_ref(),
            "create".as_ref(),
            bundle.as_os_str(),
            "--all".as_ref(),
        ],
    )?;
    git(
        &mirror,
        &["bundle".as_ref(), "verify".as_ref(), bundle.as_os_str()],
    )?;
    let restored = work.path().join("restored.git");
    git(
        work.path(),
        &[
            "clone".as_ref(),
            "--mirror".as_ref(),
            bundle.as_os_str(),
            restored.as_os_str(),
        ],
    )?;
    text(&restored, &["fsck", "--full", "--strict"])?;
    ensure!(
        text(&restored, &["rev-parse", "--symbolic-full-name", "HEAD"])? == head,
        "restored default branch does not match the backup source"
    );
    ensure!(
        text(
            &restored,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        )? == refs,
        "restored refs do not match the backup source"
    );
    ensure!(
        text(
            &mirror,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        )? == refs,
        "source refs changed during backup; retry from a stable mirror"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o600))?;
    }
    // Flush through a writable handle before publishing the file.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&bundle)?
        .sync_all()?;
    // A hard link publishes the verified file atomically without replacing any destination.
    std::fs::hard_link(&bundle, output).context("publish verified bundle without overwrite")?;
    Ok(())
}

pub async fn publish(
    writer: &dyn StorageService,
    reader: &dyn StorageService,
    receipt: &BundleReceipt,
) -> Result<()> {
    let key = format!("{}.receipt.json", receipt.object);
    let bytes = serde_json::to_vec(receipt)?;
    let stored = match writer.put_immutable(&key, &bytes, "application/json").await {
        Ok(created) => {
            let uploaded = reader.get_generation(&key, created.generation).await?;
            ensure!(
                uploaded.generation == created.generation,
                "immutable bundle receipt generation does not match"
            );
            uploaded.object
        }
        Err(_) => reader
            .get(&key)
            .await
            .context("reconcile immutable bundle receipt")?,
    };
    ensure!(
        stored.bytes == bytes,
        "immutable bundle receipt does not match"
    );
    Ok(())
}

/// Facts that a durable caller can checkpoint before attempting an upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleIntent {
    pub size_bytes: u64,
    pub sha256: String,
    pub refs_sha256: String,
    pub head_sha256: String,
}

const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("Git bundle exceeds scheduled archive size limit")]
pub struct BundleTooLarge;

pub fn prepared_bundle(mirror: &Path, scratch: &Path) -> Result<(BundleIntent, Vec<u8>)> {
    let refs = text(
        mirror,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )?;
    let head = text(mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    let output = scratch.join("prepared.bundle");
    create(mirror, &output)?;
    let size_bytes = std::fs::metadata(&output)?.len();
    if size_bytes > MAX_BUNDLE_BYTES as u64 {
        return Err(BundleTooLarge.into());
    }
    let bytes = std::fs::read(output)?;
    ensure!(
        text(
            mirror,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        )? == refs,
        "source refs changed during preparation"
    );
    ensure!(
        text(mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])? == head,
        "source default branch changed during preparation"
    );
    let intent = BundleIntent {
        size_bytes,
        sha256: sha256_hex(&bytes),
        refs_sha256: sha256_hex(&refs),
        head_sha256: sha256_hex(&head),
    };
    Ok((intent, bytes))
}

/// Recover a persisted upload using only its prepared fingerprints and exact object bytes.
pub fn verify_uploaded_bundle(
    object: String,
    uploaded: crate::VersionedObject,
    intent: &BundleIntent,
) -> Result<BundleReceipt> {
    let bytes = uploaded.object.bytes;
    ensure!(
        uploaded.generation > 0 && uploaded.object.key == object,
        "archive object identity mismatch"
    );
    ensure!(
        bytes.len() as u64 == intent.size_bytes,
        "archive size does not match prepared capture"
    );
    ensure!(
        sha256_hex(&bytes) == intent.sha256,
        "archive digest does not match prepared capture"
    );
    let scratch = tempfile::tempdir()?;
    let restored = restore_bundle_bytes(&bytes, scratch.path())?;
    let refs = text(
        &restored,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )?;
    let head = text(&restored, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    ensure!(
        sha256_hex(&refs) == intent.refs_sha256,
        "restored refs do not match prepared capture"
    );
    ensure!(
        sha256_hex(&head) == intent.head_sha256,
        "restored default branch does not match prepared capture"
    );
    Ok(BundleReceipt {
        format: 1,
        object,
        generation: uploaded.generation,
        size_bytes: intent.size_bytes,
        sha256: intent.sha256.clone(),
        refs: String::from_utf8(refs)?.trim_end_matches('\n').to_owned(),
        head: String::from_utf8(head)?.trim_end_matches('\n').to_owned(),
    })
}

/// Read a known attempt without allowing a stale generation or oversized response.
pub async fn read_prepared_upload(
    reader: &crate::GcsStorage,
    key: &str,
    generation: Option<u64>,
) -> Result<Option<crate::VersionedObject>, crate::StorageError> {
    match reader
        .archive_read_bounded(key, generation, MAX_BUNDLE_BYTES)
        .await
    {
        Ok(object) => Ok(Some(object)),
        Err(crate::StorageError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Clone and compare all Git-advertised refs using the Firm's rotating identity.
#[cfg(feature = "forge-sync")]
pub async fn clone_backup_mirror(
    forge: &crate::ForgejoForge,
    code: &str,
    scratch: &Path,
) -> Result<std::path::PathBuf> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::time::Duration;
    use tokio::process::Command;

    let (url, token) = forge.git_access(code).await?;
    let header = format!(
        "Authorization: Basic {}",
        STANDARD.encode(format!("x-access-token:{token}"))
    );
    let git = || {
        let mut command = Command::new("git");
        command
            .current_dir(scratch)
            .kill_on_drop(true)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("NAVIGATOR_BACKUP_AUTH", &header)
            .arg("--config-env=http.extraHeader=NAVIGATOR_BACKUP_AUTH")
            .args(["-c", "http.followRedirects=false"]);
        command
    };
    let max_git_time = Duration::from_mins(5);
    let mirror = scratch.join("mirror.git");
    let clone = tokio::time::timeout(
        max_git_time,
        git()
            .args(["clone", "--mirror", "--", &url])
            .arg(&mirror)
            .output(),
    )
    .await??;
    ensure!(clone.status.success(), "Forgejo mirror clone failed");
    let observed = tokio::time::timeout(
        max_git_time,
        git().args(["ls-remote", "--symref", "--", &url]).output(),
    )
    .await??;
    ensure!(
        observed.status.success(),
        "Forgejo advertised refs unavailable"
    );
    let refs = text(
        &mirror,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )?;
    let head = text(&mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    check_advertised_refs(&observed.stdout, &refs, &head)?;
    Ok(mirror)
}

#[cfg(feature = "forge-sync")]
fn check_advertised_refs(advertised: &[u8], refs: &[u8], head: &[u8]) -> Result<()> {
    let mut observed = std::collections::BTreeSet::new();
    let mut remote_head = None;
    for line in std::str::from_utf8(advertised)?.lines() {
        let (value, name) = line
            .split_once('\t')
            .context("invalid advertised Git ref")?;
        if name == "HEAD" {
            if let Some(target) = value.strip_prefix("ref: ") {
                remote_head = Some(target);
            }
        } else if !name.ends_with("^{}") {
            ensure!(
                observed.insert(format!("{name} {value}")),
                "duplicate advertised Git ref"
            );
        }
    }
    ensure!(
        remote_head == Some(std::str::from_utf8(head)?.trim_end()),
        "Forgejo default branch changed during capture"
    );
    ensure!(
        observed
            .iter()
            .map(String::as_str)
            .eq(std::str::from_utf8(refs)?.lines()),
        "Forgejo advertised refs changed during capture"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StoredObject, VersionedObject};

    #[test]
    fn uploaded_git_is_recovered_from_durable_fingerprints() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("source");
        let mirror = scratch.path().join("mirror.git");
        git(
            scratch.path(),
            &[
                "init".as_ref(),
                "-b".as_ref(),
                "main".as_ref(),
                source.as_os_str(),
            ],
        )?;
        text(
            &source,
            &[
                "-c",
                "user.name=Synthetic Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "Fixture",
            ],
        )?;
        text(&source, &["tag", "v1"])?;
        text(&source, &["update-ref", "refs/pull/1/head", "HEAD"])?;
        git(
            scratch.path(),
            &[
                "clone".as_ref(),
                "--mirror".as_ref(),
                source.as_os_str(),
                mirror.as_os_str(),
            ],
        )?;

        let (intent, bytes) = prepared_bundle(&mirror, scratch.path())?;
        let key = "fixture.bundle".to_owned();
        let upload = VersionedObject {
            object: StoredObject {
                key: key.clone(),
                bytes,
                content_type: BUNDLE_CONTENT_TYPE.to_owned(),
                modified: None,
            },
            generation: 17,
        };
        let receipt = verify_uploaded_bundle(key.clone(), upload.clone(), &intent)?;
        assert_eq!(receipt.generation, 17);
        assert_eq!(receipt.head, "refs/heads/main");
        assert!(receipt.refs.contains("refs/pull/1/head "));
        assert!(receipt.refs.contains("refs/tags/v1 "));
        assert!(
            verify_uploaded_bundle("different.bundle".into(), upload.clone(), &intent).is_err()
        );
        for wrong in [
            BundleIntent {
                size_bytes: 0,
                ..intent.clone()
            },
            BundleIntent {
                sha256: sha256_hex(b"different bytes"),
                ..intent.clone()
            },
            BundleIntent {
                refs_sha256: sha256_hex(b"different refs"),
                ..intent.clone()
            },
            BundleIntent {
                head_sha256: sha256_hex(b"refs/heads/other"),
                ..intent
            },
        ] {
            assert!(verify_uploaded_bundle(key.clone(), upload.clone(), &wrong).is_err());
        }
        Ok(())
    }

    #[cfg(feature = "forge-sync")]
    #[test]
    fn advertised_pull_refs_are_required_and_peeled_tags_are_not_extra_refs() {
        let remote = b"ref: refs/heads/main\tHEAD\naaaa\tHEAD\naaaa\trefs/heads/main\nbbbb\trefs/pull/1/head\ncccc\trefs/tags/v1\naaaa\trefs/tags/v1^{}\n";
        let head = b"refs/heads/main\n";
        let complete = b"refs/heads/main aaaa\nrefs/pull/1/head bbbb\nrefs/tags/v1 cccc\n";
        assert!(check_advertised_refs(remote, complete, head).is_ok());
        let incomplete = b"refs/heads/main aaaa\nrefs/tags/v1 cccc\n";
        assert!(check_advertised_refs(remote, incomplete, head).is_err());
        assert!(check_advertised_refs(remote, complete, b"refs/heads/another\n").is_err());
    }
}
