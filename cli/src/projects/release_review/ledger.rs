use super::{DeploymentRun, ReviewRef};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Ledger {
    directory: PathBuf,
    _lock: File,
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
        })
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
    pub(super) mirrors: BTreeMap<String, Value>,
    pub(super) verified: bool,
}

#[derive(Default)]
pub(super) struct Progress {
    pub(super) receipt: Receipt,
    path: Option<PathBuf>,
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
