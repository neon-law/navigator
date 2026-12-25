use super::{DeploymentRun, ReviewRef, Upstream};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Ledger {
    directory: PathBuf,
    _lock: File,
    scratch: Option<tempfile::TempDir>,
    pub(super) approved_head: Option<String>,
    pub(super) upstream: Upstream,
}

impl Ledger {
    pub(super) fn open(home: &Path, tag: &str) -> Result<Self> {
        let directory = Self::directory(home, tag)?;
        private_dir(
            directory
                .parent()
                .context("release ledger needs a parent")?,
        )?;
        private_dir(&directory)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(directory.join("lock"))?;
        lock.try_lock()
            .map_err(|error| anyhow::anyhow!("lock the release ledger: {error}"))?;
        Ok(Self {
            directory,
            _lock: lock,
            scratch: None,
            approved_head: None,
            upstream: Upstream::default(),
        })
    }

    pub(super) fn directory(home: &Path, tag: &str) -> Result<PathBuf> {
        crate::release::parse(tag)?;
        Ok(home.join(".navigator-release-reviews").join(tag))
    }

    pub(super) fn report_directory(home: &Path, tag: &str) -> Result<PathBuf> {
        let directory = Self::directory(home, tag)?;
        let parent = directory
            .parent()
            .context("release ledger needs a parent")?;
        for path in [parent, directory.as_path()] {
            match path.symlink_metadata() {
                Ok(metadata) => ensure_private_directory(&metadata)?,
                Err(error) if error.kind() == ErrorKind::NotFound => break,
                Err(error) => return Err(error).context("open the private release ledger"),
            }
        }
        Ok(directory)
    }

    pub(super) fn read_receipt(directory: &Path, repository: &str) -> Result<Option<Receipt>> {
        read_record(&receipt_path(directory, repository), "progress")
    }

    pub(super) fn read_observation(directory: &Path, checkout: &Path) -> Result<Value> {
        Ok(
            read_record(&observation_path(directory, checkout)?, "observation")?
                .unwrap_or(Value::Null),
        )
    }

    pub(super) fn record_observation(&self, checkout: &Path, row: &Value) {
        if let Err(error) = self.save_observation(checkout, row) {
            eprintln!(
                "navigator release report: {}: {error:#}",
                checkout.display()
            );
        }
    }

    pub(super) fn save_observation(&self, checkout: &Path, row: &Value) -> Result<()> {
        let path = observation_path(&self.directory, checkout)?;
        let previous: Option<Value> = read_record(&path, "observation")?;
        let base = previous
            .as_ref()
            .and_then(|observation| observation["base_sha"].as_str())
            .or_else(|| row["base_sha"].as_str());
        // Only the fields the report renders. Diagnostic details such as
        // proposed pointer changes are already available in the live gate.
        let observation = serde_json::json!({
            "status":row["status"],
            "reason":row["reason"],
            "error":row["error"],
            "base_sha":base,
            "head":row["head"],
            "checks":row["checks"],
            "draft":row["draft"],
        });
        save_record(&path, &observation).context("save release observation")
    }

    pub(super) fn start_scratch(&mut self) -> Result<()> {
        self.scratch = Some(
            tempfile::Builder::new()
                .prefix("navigator-fleet-")
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()?,
        );
        Ok(())
    }

    pub(super) fn bind_scope(&self, rollout_id: &str, scope: &Value) -> Result<()> {
        let path = self.directory.join(format!("scope-{rollout_id}.json"));
        match fs::read(&path) {
            Ok(bytes) => {
                let prior: Value = serde_json::from_slice(&bytes)?;
                ensure!(
                    &prior == scope,
                    "approved Project scope differs for rollout {rollout_id}"
                );
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
                serde_json::to_writer(&mut file, scope)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(path)
                    .context("record the approved rollout scope")?;
            }
            Err(error) => return Err(error).context("read the approved rollout scope"),
        }
        Ok(())
    }

    pub(super) fn repository(&self, repository: &str) -> Result<Progress> {
        let path = receipt_path(&self.directory, repository);
        let receipt = read_record(&path, "progress")?.unwrap_or_default();
        Ok(Progress {
            receipt,
            path: Some(path),
            approved_head: self.approved_head.clone(),
            upstream: self.upstream,
            scratch: self
                .scratch
                .as_ref()
                .map(|directory| directory.path().to_owned()),
        })
    }
}

fn receipt_path(directory: &Path, repository: &str) -> PathBuf {
    let key = URL_SAFE_NO_PAD.encode(Sha256::digest(repository.as_bytes()));
    directory.join(format!("{key}.json"))
}

fn observation_path(directory: &Path, checkout: &Path) -> Result<PathBuf> {
    let canonical = checkout.canonicalize().context("open Project checkout")?;
    let key = URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_os_str().as_encoded_bytes()));
    Ok(directory.join(format!("observation-{key}.json")))
}

fn read_record<T: DeserializeOwned>(path: &Path, kind: &str) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("read saved release {kind}")),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("open saved release {kind}")),
    }
}

fn save_record(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent().context("release ledger needs a directory")?,
    )?;
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("create the private release ledger"),
    }
    ensure_private_directory(&path.symlink_metadata()?)
}

fn ensure_private_directory(metadata: &fs::Metadata) -> Result<()> {
    // The low six permission bits cover the group and other users.
    ensure!(
        metadata.is_dir() && metadata.permissions().mode().trailing_zeros() >= 6,
        "the release ledger directory must be private"
    );
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Receipt {
    pub(super) head: Option<String>,
    pub(super) review: Option<ReviewRef>,
    pub(super) merge: Option<String>,
    pub(super) deployments: Vec<DeploymentRun>,
    pub(super) verified: bool,
    #[serde(default)]
    pub(super) prior_reviews: Vec<ReviewRef>,
    #[serde(default)]
    pub(super) approved_advance: Option<String>,
}

#[derive(Default)]
pub(super) struct Progress {
    pub(super) receipt: Receipt,
    pub(super) path: Option<PathBuf>,
    pub(super) scratch: Option<PathBuf>,
    pub(super) approved_head: Option<String>,
    pub(super) upstream: Upstream,
}

impl Progress {
    pub(super) fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        save_record(path, &self.receipt).context("save release progress")
    }

    pub(super) fn deployment(&mut self, run: &DeploymentRun) -> Result<()> {
        if self.receipt.deployments.last() == Some(run) {
            return Ok(());
        }
        // Refresh a pending run in place. Preserve every terminal verdict,
        // including a failure followed by an explicitly rerun deployment.
        if let Some(pending) = self
            .receipt
            .deployments
            .last_mut()
            .filter(|last| last.url == run.url && last.conclusion.is_none())
        {
            *pending = run.clone();
            return self.save();
        }
        self.receipt.deployments.push(run.clone());
        self.save()
    }
}

#[cfg(test)]
#[test]
fn scratch_is_private_and_reclaimed_while_scope_survives_resume() -> Result<()> {
    let home = tempfile::tempdir()?;
    let scope = serde_json::json!({"projects":["sample-one","sample-two"]});
    let scratch = {
        let mut ledger = Ledger::open(home.path(), "2.0.0")?;
        ledger.bind_scope("synthetic-rollout", &scope)?;
        ledger.start_scratch()?;
        let progress = ledger.repository("synthetic/sample-one")?;
        let root = progress.scratch.unwrap();
        assert_eq!(root.metadata()?.permissions().mode() & 0o777, 0o700);
        fs::write(root.join("disposable"), "synthetic files")?;
        root
    };
    assert!(!scratch.exists());
    let ledger = Ledger::open(home.path(), "2.0.0")?;
    ledger.bind_scope("synthetic-rollout", &scope)?;
    assert!(ledger
        .bind_scope(
            "synthetic-rollout",
            &serde_json::json!({"projects":["different"]})
        )
        .is_err());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ledger file that exists but cannot be read stops the release: it is
    /// never taken for a rollout with no saved progress.
    #[test]
    fn a_release_already_in_progress_keeps_its_ledger() {
        let home = tempfile::tempdir().unwrap();
        let held = Ledger::open(home.path(), "2.0.0").unwrap();
        let error = Ledger::open(home.path(), "2.0.0").err().unwrap();
        assert!(error.to_string().contains("lock the release ledger"));
        drop(held);
        Ledger::open(home.path(), "2.0.0").unwrap();
    }

    #[test]
    fn a_ledger_that_others_can_open_or_that_cannot_be_read_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let shared = home.path().join(".navigator-release-reviews");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        let error = Ledger::open(home.path(), "26.1.1").err().unwrap();
        assert!(error.to_string().contains("must be private"), "{error}");

        let file = home.path().join("file");
        fs::write(&file, "").unwrap();
        let error = Ledger::report_directory(&file, "26.1.1").unwrap_err();
        assert_eq!(error.to_string(), "open the private release ledger");
    }

    #[test]
    fn an_unreadable_ledger_is_never_taken_for_a_fresh_one() {
        let home = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(home.path(), "26.1.1").unwrap();
        let progress = ledger.repository("sample/matter").unwrap();
        progress.save().unwrap();
        let path = progress.path.clone().unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let error = ledger.repository("sample/matter").err().unwrap();
        assert!(format!("{error:#}").starts_with("open saved release progress"));
        fs::create_dir(ledger.directory.join("scope-r1.json")).unwrap();
        let error = ledger.bind_scope("r1", &Value::Null).unwrap_err();
        assert!(format!("{error:#}").starts_with("read the approved rollout scope"));
        let detached = Progress {
            path: Some(home.path().join("gone/progress.json")),
            ..Progress::default()
        };
        assert!(detached.save().is_err());
        let error = private_dir(&home.path().join("absent/ledger")).unwrap_err();
        assert!(format!("{error:#}").starts_with("create the private release ledger"));
    }
}
