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
    verified_reader(crate::GcsStorage::archive_from_credentials(config, Path::new(&path)).await?)
        .await
}

async fn verified_reader(reader: crate::GcsStorage) -> Result<crate::GcsStorage> {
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
    let bucket = bundle_bucket()?;
    // Never the pod's own Workload Identity: that principal is not the
    // create-only uploader the bucket grants.
    let path = std::env::var_os("NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS")
        .context("configure the dedicated Git archive uploader credential")?;
    let writer = crate::GcsStorage::archive_from_credentials(bucket, Path::new(&path)).await?;
    verified_clients(writer, archive_storage().await?).await
}

async fn verified_clients(
    writer: crate::GcsStorage,
    reader: crate::GcsStorage,
) -> Result<(crate::GcsStorage, crate::GcsStorage)> {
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

/// Every ref a repository holds and the object it names.
fn refs(repository: &Path) -> Result<Vec<u8>> {
    let format = "--format=%(refname) %(objectname)";
    text(repository, &["for-each-ref", format])
}

/// Clone a bundle into the workspace and check every object it restored.
fn clone_bundle(bundle: &Path, workspace: &Path) -> Result<std::path::PathBuf> {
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

fn verify_bundle(repository: &Path, bundle: &Path) -> Result<()> {
    git(
        repository,
        &["bundle".as_ref(), "verify".as_ref(), bundle.as_os_str()],
    )
    .map(drop)
}

fn restore_bundle_bytes(bytes: &[u8], workspace: &Path) -> Result<std::path::PathBuf> {
    let bundle = workspace.join("readback.bundle");
    std::fs::write(&bundle, bytes).context("write private bundle read-back")?;
    let verifier = workspace.join("verifier.git");
    git(
        workspace,
        &["init".as_ref(), "--bare".as_ref(), verifier.as_os_str()],
    )?;
    verify_bundle(&verifier, &bundle)?;
    clone_bundle(&bundle, workspace)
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
    let refs = refs(&mirror)?;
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
    verify_bundle(&mirror, &bundle)?;
    let restored = clone_bundle(&bundle, work.path())?;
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
    prepare_within(mirror, scratch, MAX_BUNDLE_BYTES as u64)
}

fn prepare_within(mirror: &Path, scratch: &Path, limit: u64) -> Result<(BundleIntent, Vec<u8>)> {
    let refs = refs(mirror)?;
    let head = text(mirror, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    let output = scratch.join("prepared.bundle");
    create(mirror, &output)?;
    let size_bytes = std::fs::metadata(&output)?.len();
    if size_bytes > limit {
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
    let refs = refs(&restored)?;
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
    let refs = refs(&mirror)?;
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
    fn uploaded_git_is_recovered_from_durable_fingerprints() {
        let scratch = tempfile::tempdir().unwrap();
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
        )
        .unwrap();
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
        )
        .unwrap();
        text(&source, &["tag", "v1"]).unwrap();
        text(&source, &["update-ref", "refs/pull/1/head", "HEAD"]).unwrap();
        git(
            scratch.path(),
            &[
                "clone".as_ref(),
                "--mirror".as_ref(),
                source.as_os_str(),
                mirror.as_os_str(),
            ],
        )
        .unwrap();

        // An archive past the limit, or one Git cannot pack, is never prepared.
        let small = tempfile::tempdir().unwrap();
        let refused = prepare_within(&mirror, small.path(), 1).unwrap_err();
        assert!(refused.is::<BundleTooLarge>(), "{refused}");
        text(&mirror, &["config", "pack.depth", "synthetic"]).unwrap();
        assert!(create(&mirror, &small.path().join("unpacked.bundle")).is_err());
        text(&mirror, &["config", "--unset", "pack.depth"]).unwrap();

        let (intent, bytes) = prepared_bundle(&mirror, scratch.path()).unwrap();
        for occupied in ["verifier.git", "restored.git"] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join(occupied), b"not a repository").unwrap();
            assert!(
                restore_bundle_bytes(&bytes, workspace.path()).is_err(),
                "{occupied}"
            );
        }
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
        let receipt = verify_uploaded_bundle(key.clone(), upload.clone(), &intent).unwrap();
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

    /// A loopback bucket named for its caller's role, holding `permissions`.
    async fn bucket(
        server: &wiremock::MockServer,
        name: &str,
        permissions: &[&str],
        locked: bool,
    ) -> crate::GcsStorage {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method("GET"))
            .and(path(format!("/storage/v1/b/{name}/iam/testPermissions")))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"kind": "storage#testIamPermissionsResponse", "permissions": permissions}),
            ))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/storage/v1/b/{name}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": name,
                "name": name,
                "projectNumber": "1",
                "metageneration": "1",
                "location": "US",
                "locationType": "multi-region",
                "storageClass": "STANDARD",
                "etag": "CAE=",
                "requesterPays": false,
                "retentionPolicy": {"retentionPeriod": "1", "isLocked": locked}
            })))
            .mount(server)
            .await;
        crate::GcsStorage::new_from_config(crate::GcsStorageConfig {
            bucket: name.into(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn archive_clients_need_least_privilege_and_a_locked_bucket() {
        const CREATE: &[&str] = &["storage.objects.create"];
        const READ: &[&str] = &["storage.objects.get", "storage.objects.list"];
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, ResponseTemplate};
        let server = wiremock::MockServer::start().await;
        let uploader = bucket(&server, "uploader", CREATE, true).await;
        let verifier = bucket(&server, "verifier", READ, true).await;
        let unlocked = bucket(&server, "unlocked", READ, false).await;
        assert!(verified_reader(verifier.clone()).await.is_ok());
        assert!(verified_reader(uploader.clone()).await.is_err());
        let accepted = verified_clients(uploader.clone(), verifier.clone()).await;
        assert!(accepted.is_ok());
        assert!(verified_clients(verifier.clone(), verifier.clone())
            .await
            .is_err());
        let refusal = verified_clients(uploader, unlocked).await.err().unwrap();
        assert!(refusal.to_string().contains("locked retention"));
        assert!(read_prepared_upload(&verifier, "assets/test", None)
            .await
            .unwrap()
            .is_none());
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/verifier/o/held"))
            .and(query_param_is_missing("alt"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "held", "name": "held", "bucket": "verifier", "selfLink": "", "mediaLink": "",
                "generation": "17", "metageneration": "1", "size": "4"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/verifier/o/held"))
            .and(query_param("generation", "17"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"data".to_vec()))
            .mount(&server)
            .await;
        let held = read_prepared_upload(&verifier, "held", None).await;
        assert_eq!(held.unwrap().unwrap().object.bytes, b"data");
        // An unreadable upload is an error. It never reads as absent.
        let denied = crate::GcsStorage::new_from_config(crate::GcsStorageConfig {
            bucket: "denied".into(),
            endpoint: Some(crate::test_http::DEAD_ORIGIN.into()),
        });
        let denied = denied.await.unwrap();
        assert!(read_prepared_upload(&denied, "assets/test", None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn archive_storage_refuses_ambient_configuration() {
        const BUCKET: &str = "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET";
        const VERIFIER: &str = "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS";
        const UPLOADER: &str = "NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS";
        let refusal = |result: Result<()>| result.err().unwrap().to_string();
        std::env::remove_var(BUCKET);
        assert!(refusal(archive_storage().await.map(drop)).contains("private Git archive bucket"));
        std::env::set_var(BUCKET, "example-archive");
        std::env::set_var("NAVIGATOR_STORAGE_ENDPOINT", "http://127.0.0.1:1");
        assert!(refusal(archive_storage().await.map(drop)).contains("real storage endpoint"));
        std::env::remove_var("NAVIGATOR_STORAGE_ENDPOINT");
        std::env::remove_var(VERIFIER);
        std::env::remove_var(UPLOADER);
        assert!(refusal(archive_storage().await.map(drop)).contains("archive verifier credential"));
        assert!(refusal(archive_clients().await.map(drop)).contains("archive uploader credential"));
        // A named credential file that is absent never falls back to the ambient identity.
        for name in [VERIFIER, UPLOADER] {
            std::env::set_var(name, "/nonexistent/credentials.json");
        }
        assert!(archive_storage().await.is_err());
        assert!(archive_clients().await.is_err());
        for name in [BUCKET, VERIFIER, UPLOADER] {
            std::env::remove_var(name);
        }
    }

    /// Both dedicated credentials are proven against the bucket before a client is returned. The identity endpoint
    /// here grants one token per credential and then refuses, so no storage request is sent.
    #[tokio::test]
    async fn an_archive_client_is_returned_only_after_its_permissions_are_read() {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        let _refused = crate::test_http::refuse_https();
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "synthetic", "token_type": "Bearer", "expires_in": 0
            })))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let credential = tempfile::NamedTempFile::new().unwrap();
        let identity = serde_json::json!({
            "type": "authorized_user", "client_id": "synthetic-client", "client_secret": "synthetic",
            "refresh_token": "synthetic-refresh", "token_uri": server.uri()
        });
        std::fs::write(credential.path(), identity.to_string()).unwrap();
        let names = [
            "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET",
            "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS",
            "NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS",
            "NAVIGATOR_STORAGE_ENDPOINT",
        ];
        let saved = names.map(|name| (name, std::env::var(name).ok()));
        std::env::set_var(names[0], "example-archive");
        std::env::set_var(names[1], credential.path());
        std::env::set_var(names[2], credential.path());
        std::env::remove_var(names[3]);
        let clients = archive_clients().await.map(drop);
        for (name, value) in saved {
            crate::test_http::restore_env(name, value);
        }
        assert!(clients.is_err());
    }

    #[test]
    fn a_corrupt_bundle_or_a_plain_repository_is_not_a_backup() {
        let scratch = tempfile::tempdir().unwrap();
        assert!(verify_bundle_bytes(b"not a bundle", scratch.path(), b"", b"").is_err());
        let absent = scratch.path().join("absent");
        assert!(prepared_bundle(&absent, scratch.path()).is_err());
        assert!(!scratch.path().join("prepared.bundle").exists());
    }
}
