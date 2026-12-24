use super::{DeploymentRun, ReviewRef, Upstream};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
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
        let root = home.join(".navigator-release-reviews");
        private_dir(&root)?;
        let directory = root.join(tag);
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
        let key = URL_SAFE_NO_PAD.encode(Sha256::digest(repository.as_bytes()));
        let path = self.directory.join(format!("{key}.json"));
        let receipt = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("read saved release progress")?,
            Err(error) if error.kind() == ErrorKind::NotFound => Receipt::default(),
            Err(error) => return Err(error).context("open saved release progress"),
        };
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

fn private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("create the private release ledger"),
    }
    let metadata = path.symlink_metadata()?;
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
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent().context("release ledger needs a directory")?,
        )?;
        serde_json::to_writer(&mut file, &self.receipt)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path).context("save release progress")?;
        Ok(())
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
