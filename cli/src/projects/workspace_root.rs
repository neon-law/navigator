//! Resolve the lawyer's local root for Project checkouts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use uuid::Uuid;

pub const WORKSPACE_ROOT_ENV: &str = "NAVIGATOR_WORKSPACE_ROOT";

/// Select an explicit root or the configured root, defaulting to `~/Navigator`.
pub fn resolve(home: &Path, explicit: Option<&Path>, configured: Option<&Path>) -> Result<PathBuf> {
    ensure!(
        home.is_absolute(),
        "home directory must be an absolute path"
    );
    if let Some(path) = explicit {
        return Ok(if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        });
    }

    let selected = configured
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("Navigator"));
    let root = if selected.is_absolute() {
        selected.to_path_buf()
    } else {
        home.join(selected)
    };
    match std::fs::symlink_metadata(&root) {
        Ok(metadata) => ensure!(metadata.is_dir(), "{} is not a directory", root.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", root.display())),
    }
    Ok(root)
}

/// The one root for a command that names no Project: an explicit or configured
/// root, the only remembered Firm folder, or `~/Navigator`.
pub fn selected(explicit: Option<&Path>) -> Result<PathBuf> {
    let configured = configured().or_else(|| match remembered(&record_path()).as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    });
    resolve(&home()?, explicit, configured.as_deref())
}

/// Every root that may hold a checkout, for commands that look one up.
pub fn searched(explicit: Option<&Path>) -> Result<Vec<PathBuf>> {
    let root = selected(explicit)?;
    if explicit.is_some() || configured().is_some() {
        return Ok(vec![root]);
    }
    let mut roots = remembered(&record_path());
    roots.push(home()?.join("Navigator"));
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// Where the checkout for `code` is, or where the selected root would hold it.
pub fn checkout(code: &str) -> Result<PathBuf> {
    let found = searched(None)?
        .into_iter()
        .map(|root| root.join(code))
        .find(|path| path.is_dir());
    match found {
        Some(path) => Ok(path),
        None => Ok(selected(None)?.join(code)),
    }
}

/// The root for each Firm's Projects.
#[derive(Clone, Debug, Default)]
pub struct Roots {
    default: PathBuf,
    /// A Firm that names a folder this Mac cannot find holds the reason.
    firms: BTreeMap<Uuid, std::result::Result<PathBuf, String>>,
}

impl From<&Path> for Roots {
    fn from(root: &Path) -> Self {
        Self {
            default: root.to_path_buf(),
            firms: BTreeMap::new(),
        }
    }
}

impl Roots {
    pub fn for_firm(&self, firm: Option<Uuid>) -> Result<&Path> {
        match firm.and_then(|firm| self.firms.get(&firm)) {
            Some(Ok(folder)) => Ok(folder),
            Some(Err(reason)) => bail!("{reason}"),
            None => Ok(&self.default),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_firm(mut self, firm: Uuid, folder: std::result::Result<PathBuf, String>) -> Self {
        self.firms.insert(firm, folder);
        self
    }

    fn folders(&self) -> BTreeSet<PathBuf> {
        self.firms.values().flatten().cloned().collect()
    }

    /// Each root once. The default counts beside Firm folders when it exists.
    #[must_use]
    pub fn all(&self) -> Vec<PathBuf> {
        let mut roots = self.folders();
        if self.firms.is_empty() || self.default.is_dir() {
            roots.insert(self.default.clone());
        }
        roots.into_iter().collect()
    }
}

/// Select the roots for `host`: an explicit or configured root for every
/// Project, or on a Mac each Firm's
/// [Firm Shared Folder](../../../docs/glossary/firm-shared-folder.md), with
/// `~/Navigator` for the Projects of a Firm that names none. `remember` keeps
/// the folders for commands that name no host.
pub async fn for_host(
    explicit: Option<&Path>,
    host: Option<&str>,
    remember: bool,
) -> Result<Roots> {
    if explicit.is_some() || configured().is_some() || !cfg!(target_os = "macos") {
        return Ok(selected(explicit)?.as_path().into());
    }
    let home = home()?;
    let mut roots = Roots::from(resolve(&home, None, None)?.as_path());
    let Ok((base, token)) = crate::remote::resolve(host) else {
        // The command reports the missing sign-in itself.
        return Ok(roots);
    };
    let firms: Vec<FirmFolder> = super::workspace_skills::list_firm_libraries(&base, &token)
        .await
        .context("read each Firm's shared folder")?;
    let cloud = home.join("Library/CloudStorage");
    roots.firms = firms
        .into_iter()
        .filter_map(|firm| Some((firm.firm_id?, firm.shared_folder?)))
        .map(|(firm, name)| {
            let folder = locate(&cloud, &name).map_err(|error| format!("{error:#}"));
            (firm, folder)
        })
        .collect();
    if remember {
        record(&record_path(), &roots.folders()).context("remember each Firm's shared folder")?;
    }
    Ok(roots)
}

#[derive(serde::Deserialize)]
struct FirmFolder {
    firm_id: Option<Uuid>,
    #[serde(default)]
    shared_folder: Option<String>,
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().context("cannot locate the home directory for Project checkouts")
}

fn configured() -> Option<PathBuf> {
    std::env::var_os(WORKSPACE_ROOT_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Beside the stored sessions, so both follow the same overrides.
fn record_path() -> PathBuf {
    crate::credentials::default_credentials_path().with_file_name(".navigator-workspace")
}

/// One folder per line. No folders leaves no record.
fn record(path: &Path, folders: &BTreeSet<PathBuf>) -> Result<()> {
    if folders.is_empty() {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }
    let lines: Option<Vec<&str>> = folders.iter().map(|folder| folder.to_str()).collect();
    let lines = lines.context("a shared folder path is not UTF-8")?;
    Ok(std::fs::write(path, lines.join("\n"))?)
}

fn remembered(record: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
}

/// Find the shared drive `name` in Google Drive for desktop. Drive adds a dated
/// suffix to the folder of an account it has disconnected; those are skipped.
fn locate(cloud_storage: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        model::workspace::is_valid_shared_folder(name),
        "the Firm's shared folder name is not a folder name"
    );
    let mut accounts: Vec<PathBuf> = std::fs::read_dir(cloud_storage)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let account = entry.file_name();
            let account = account.to_string_lossy();
            account.starts_with("GoogleDrive-") && !account.contains(" (")
        })
        .map(|entry| entry.path().join("Shared drives").join(name))
        .filter(|path| path.is_dir())
        .collect();
    accounts.sort();
    accounts.into_iter().next().with_context(|| {
        format!("Google Drive has no shared drive named {name:?} on this Mac; open Google Drive and sign in with an account that can see it")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared_drive(cloud: &Path, account: &str, name: &str) -> PathBuf {
        let path = cloud.join(account).join("Shared drives").join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_shared_drive_is_found_in_a_connected_account() {
        let cloud = tempfile::tempdir().unwrap();
        let stale = "GoogleDrive-a@example.com (11-23-26 18:26)";
        shared_drive(cloud.path(), stale, "Example Team");
        shared_drive(cloud.path(), "OneDrive-Example", "Example Team");
        let error = locate(cloud.path(), "Example Team").unwrap_err();
        assert!(error.to_string().contains("\"Example Team\""), "{error}");

        let expected = shared_drive(cloud.path(), "GoogleDrive-b@example.com", "Example Team");
        assert_eq!(locate(cloud.path(), "Example Team").unwrap(), expected);
        assert!(locate(cloud.path(), "../Example Team").is_err());
        assert!(locate(&cloud.path().join("absent"), "Example Team").is_err());
    }

    #[test]
    fn absolute_folders_are_remembered_until_none_are_named() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("record");
        assert!(remembered(&path).is_empty());
        std::fs::write(&path, "relative").unwrap();
        assert!(remembered(&path).is_empty());
        let folders = BTreeSet::from([home.path().join("a"), home.path().join("b")]);
        record(&path, &folders).unwrap();
        assert_eq!(remembered(&path), Vec::from_iter(folders));
        for _ in 0..2 {
            record(&path, &BTreeSet::new()).unwrap();
            assert!(!path.exists());
        }
        assert!(record(home.path(), &BTreeSet::new()).is_err());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn each_firm_uses_its_own_folder_until_a_root_is_configured() {
        use crate::projects::test_login::{answer, signed_in};

        let server = wiremock::MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        std::env::remove_var(WORKSPACE_ROOT_ENV);
        let host = server.uri();
        let host = Some(host.as_str());
        let [first, second, unnamed] = [1, 2, 3].map(Uuid::from_u128);
        let firms = serde_json::json!([
            {"firm_id": first, "slug": "first", "shared_folder": "Example Team"},
            {"firm_id": second, "slug": "second", "shared_folder": "Other Team"},
            {"firm_id": unnamed, "slug": "unnamed", "shared_folder": null},
        ]);
        let route = "/app/api/firm-libraries";
        answer(&server, "GET", route, 200, firms).await;
        let fallback = home.path().join("Navigator");
        let cloud = home.path().join("Library/CloudStorage");
        let drive = shared_drive(&cloud, "GoogleDrive-a@example.com", "Example Team");

        let roots = for_host(None, host, false).await.unwrap();
        assert_eq!(roots.for_firm(Some(first)).unwrap(), drive);
        assert_eq!(roots.for_firm(Some(unnamed)).unwrap(), fallback);
        assert_eq!(roots.for_firm(None).unwrap(), fallback);
        let missing = roots.for_firm(Some(second)).unwrap_err().to_string();
        assert!(missing.contains("\"Other Team\""), "{missing}");
        assert_eq!(roots.all(), std::slice::from_ref(&drive));
        assert_eq!(
            selected(None).unwrap(),
            fallback,
            "a preview records nothing"
        );

        for_host(None, host, true).await.unwrap();
        assert_eq!(selected(None).unwrap(), drive);

        let other = shared_drive(&cloud, "GoogleDrive-a@example.com", "Other Team");
        std::fs::create_dir_all(other.join("sample-matter")).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();
        let roots = for_host(None, host, true).await.unwrap();
        assert_eq!(roots.for_firm(Some(second)).unwrap(), other);
        assert_eq!(roots.all().len(), 3);
        assert_eq!(selected(None).unwrap(), fallback);
        assert_eq!(searched(None).unwrap().len(), 3);
        assert_eq!(
            checkout("sample-matter").unwrap(),
            other.join("sample-matter")
        );
        assert_eq!(checkout("absent").unwrap(), fallback.join("absent"));

        server.reset().await;
        answer(&server, "GET", route, 200, serde_json::json!([])).await;
        let roots = for_host(None, host, true).await.unwrap();
        assert_eq!(roots.all(), [fallback]);
        assert_eq!(
            searched(None).unwrap().len(),
            1,
            "a cleared folder is forgotten"
        );

        let elsewhere = home.path().join("elsewhere");
        let roots = for_host(Some(&elsewhere), host, true).await.unwrap();
        assert_eq!(roots.for_firm(Some(first)).unwrap(), elsewhere);
        std::env::set_var(WORKSPACE_ROOT_ENV, &elsewhere);
        assert_eq!(
            for_host(None, host, true).await.unwrap().all(),
            std::slice::from_ref(&elsewhere)
        );
        assert_eq!(searched(None).unwrap(), [elsewhere]);
    }

    #[test]
    fn new_home_uses_navigator_without_creating_it() {
        let home = tempfile::tempdir().unwrap();
        let root = resolve(home.path(), None, None).unwrap();
        assert_eq!(root, home.path().join("Navigator"));
        assert!(!root.exists());
    }

    #[test]
    fn configured_relative_root_is_resolved_from_home() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve(home.path(), None, Some(Path::new("Work"))).unwrap(),
            home.path().join("Work")
        );
    }

    #[test]
    fn configured_absolute_root_is_used_directly() {
        let home = tempfile::tempdir().unwrap();
        let configured = home.path().join("custom");
        assert_eq!(
            resolve(home.path(), None, Some(&configured)).unwrap(),
            configured
        );
    }

    #[test]
    fn explicit_relative_root_overrides_configuration() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve(home.path(), Some(Path::new(".")), Some(Path::new("custom"))).unwrap(),
            std::env::current_dir().unwrap().join(".")
        );
    }

    #[test]
    fn configured_root_rejects_a_link_to_another_directory() {
        let home = tempfile::tempdir().unwrap();
        let link = home.path().join("linked");
        std::os::unix::fs::symlink(home.path(), &link).unwrap();
        let error = resolve(home.path(), None, Some(&link)).unwrap_err();
        assert!(error.to_string().contains("is not a directory"));
    }

    #[test]
    fn default_does_not_depend_on_existing_directories() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("Work")).unwrap();
        std::fs::create_dir(home.path().join("Projects")).unwrap();
        assert_eq!(
            resolve(home.path(), None, None).unwrap(),
            home.path().join("Navigator")
        );
    }

    #[test]
    fn a_root_below_a_file_is_refused_by_name() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("file"), b"a file").unwrap();
        let below = home.path().join("file/projects");
        let error = resolve(home.path(), None, Some(&below))
            .unwrap_err()
            .to_string();
        assert_eq!(error, format!("inspect {}", below.display()));
    }
}
