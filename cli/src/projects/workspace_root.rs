//! Resolve the lawyer's local root for Project checkouts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, ensure, Context, Result};
use uuid::Uuid;

use crate::credentials;

pub const WORKSPACE_ROOT_ENV: &str = "NAVIGATOR_WORKSPACE_ROOT";

const CLOUD_STORAGE: &str = "Library/CloudStorage";

/// The explicit root, or the configured root, when either is set.
fn named(
    home: &Path,
    explicit: Option<&Path>,
    configured: Option<&Path>,
) -> Result<Option<PathBuf>> {
    ensure!(
        home.is_absolute(),
        "home directory must be an absolute path"
    );
    if let Some(path) = explicit {
        return Ok(Some(std::env::current_dir()?.join(path)));
    }
    let Some(selected) = configured.filter(|path| !path.as_os_str().is_empty()) else {
        return Ok(None);
    };
    let root = home.join(selected);
    match std::fs::symlink_metadata(&root) {
        Ok(metadata) => ensure!(metadata.is_dir(), "{} is not a directory", root.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", root.display())),
    }
    Ok(Some(root))
}

/// Whether the person chose one root for every Project.
#[must_use]
pub fn is_named(explicit: Option<&Path>) -> bool {
    explicit.is_some() || configured().is_some()
}

/// The one root for a command that names no Project: an explicit or configured
/// root, the only remembered Firm folder, or the shared drive named after the
/// email that `navigator site whoami` reports for `host`.
pub fn selected(explicit: Option<&Path>, host: Option<&str>) -> Result<PathBuf> {
    let home = home()?;
    if let Some(root) = named(&home, explicit, configured().as_deref())? {
        return Ok(root);
    }
    match remembered(&record_path()).as_slice() {
        [only] => Ok(only.clone()),
        _ => locate(&home.join(CLOUD_STORAGE), &emails(host)?, None),
    }
}

/// `navigator project root`: print the selected root.
#[must_use]
pub fn print(host: Option<&str>) -> ExitCode {
    match selected(None, host) {
        Ok(root) => {
            println!("{}", root.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project root: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Every root that may hold a checkout, for commands that look one up. A Mac
/// without the person's own shared drive still searches the remembered folders.
pub fn searched(explicit: Option<&Path>) -> Result<Vec<PathBuf>> {
    if is_named(explicit) {
        return Ok(vec![selected(explicit, None)?]);
    }
    let mut roots = remembered(&record_path());
    roots.extend(selected(None, None));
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
        None => Ok(selected(None, None)?.join(code)),
    }
}

/// A folder, or the reason this Mac cannot find it.
type Folder = std::result::Result<PathBuf, String>;

/// The root for each Firm's Projects.
#[derive(Clone, Debug)]
pub struct Roots {
    default: Folder,
    firms: BTreeMap<Uuid, Folder>,
}

impl From<&Path> for Roots {
    fn from(root: &Path) -> Self {
        Self {
            default: Ok(root.to_path_buf()),
            firms: BTreeMap::new(),
        }
    }
}

impl Roots {
    pub fn for_firm(&self, firm: Option<Uuid>) -> Result<&Path> {
        let folder = firm.and_then(|firm| self.firms.get(&firm));
        match folder.unwrap_or(&self.default) {
            Ok(folder) => Ok(folder),
            Err(reason) => bail!("{reason}"),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_firm(mut self, firm: Uuid, folder: Folder) -> Self {
        self.firms.insert(firm, folder);
        self
    }

    fn folders(&self) -> BTreeSet<PathBuf> {
        self.firms.values().flatten().cloned().collect()
    }

    /// Each root this Mac has, once.
    #[must_use]
    pub fn all(&self) -> Vec<PathBuf> {
        let mut roots = self.folders();
        roots.extend(self.default.iter().cloned());
        roots.into_iter().collect()
    }
}

/// Select the roots for `host`: an explicit or configured root for every
/// Project, or each Firm's
/// [Firm Shared Folder](../../../docs/glossary/firm-shared-folder.md), with
/// the person's own shared drive for the Projects of a Firm that names none. Both
/// are read in the Google account of the person signed in to `host`, so a
/// signed-out person gets no roots. `remember` keeps the Firm folders for
/// commands that name no host.
pub async fn for_host(
    explicit: Option<&Path>,
    host: Option<&str>,
    remember: bool,
) -> Result<Roots> {
    if is_named(explicit) {
        return Ok(selected(explicit, host)?.as_path().into());
    }
    let (base, token) = crate::remote::resolve(host)?;
    let firms: Vec<FirmFolder> = super::workspace_skills::list_firm_libraries(&base, &token)
        .await
        .context("read each Firm's shared folder")?;
    let cloud = home()?.join(CLOUD_STORAGE);
    let emails = emails(Some(&base))?;
    let find =
        |name: Option<&str>| locate(&cloud, &emails, name).map_err(|error| format!("{error:#}"));
    let roots = Roots {
        default: find(None),
        firms: firms
            .into_iter()
            .filter_map(|firm| Some((firm.firm_id?, find(Some(&firm.shared_folder?)))))
            .collect(),
    };
    if remember {
        record(&record_path(), &roots.folders()).context("remember each Firm's shared folder")?;
    }
    Ok(roots)
}

/// The sign-in email `navigator site whoami` reports for `host`, or for every
/// stored login when no host is named.
fn emails(host: Option<&str>) -> Result<BTreeSet<String>> {
    let logins = credentials::load(&credentials::default_credentials_path())?;
    let host = host.map(credentials::base_url);
    Ok(logins
        .hosts
        .into_iter()
        .filter(|(base, _)| host.as_ref().is_none_or(|host| host == base))
        .filter_map(|(_, login)| login.person_email)
        .collect())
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
    credentials::default_credentials_path().with_file_name(".navigator-workspace")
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

/// Find the shared drive `name`, or the one named after the account's own email,
/// in Google Drive for desktop, in the account of one of `emails`. The own drive
/// has one writer, which the Jujutsu and Git metadata in each checkout needs.
/// Drive adds a dated suffix to the folder of an account it has disconnected,
/// so only a connected account matches.
fn locate(cloud_storage: &Path, emails: &BTreeSet<String>, name: Option<&str>) -> Result<PathBuf> {
    ensure!(
        name.is_none_or(model::workspace::is_valid_shared_folder),
        "the Firm's shared folder name is not a folder name"
    );
    ensure!(
        !emails.is_empty(),
        "sign in with `navigator site login --host <host>`, or select a folder with --dir or {WORKSPACE_ROOT_ENV}"
    );
    let found: Vec<PathBuf> = emails
        .iter()
        .filter(|email| model::workspace::is_valid_shared_folder(email))
        .map(|email| {
            cloud_storage
                .join(format!("GoogleDrive-{email}"))
                .join("Shared drives")
                .join(name.unwrap_or(email))
        })
        .filter(|path| path.is_dir())
        .collect();
    let accounts = emails.iter().map(String::as_str).collect::<Vec<_>>();
    let accounts = accounts.join(", ");
    let drive = name.map_or_else(
        || "named after the sign-in email".to_owned(),
        |name| format!("named {name:?}"),
    );
    match found.as_slice() {
        [only] => Ok(only.clone()),
        [] => bail!("Google Drive has no shared drive {drive} for {accounts} on this computer; open Google Drive and sign in with that account, or select a folder with --dir or {WORKSPACE_ROOT_ENV}"),
        _ => bail!("more than one signed-in account has a shared drive {drive} ({accounts}); select a folder with --dir or {WORKSPACE_ROOT_ENV}"),
    }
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
    fn a_shared_drive_is_found_in_the_signed_in_account() {
        let cloud = tempfile::tempdir().unwrap();
        let [a, b] = ["a@example.com", "b@example.com"].map(String::from);
        let locate = |emails: &[&String], name: &str| {
            let emails = emails.iter().map(ToString::to_string).collect();
            locate(cloud.path(), &emails, Some(name)).map_err(|error| error.to_string())
        };
        let stale = "GoogleDrive-a@example.com (11-23-26 18:26)";
        shared_drive(cloud.path(), stale, "Example Team");
        let expected = shared_drive(cloud.path(), "GoogleDrive-b@example.com", "Example Team");
        let error = locate(&[&a], "Example Team").unwrap_err();
        assert!(
            error.contains("\"Example Team\" for a@example.com"),
            "{error}"
        );
        assert_eq!(locate(&[&b], "Example Team").unwrap(), expected);
        assert_eq!(locate(&[&a, &b], "Example Team").unwrap(), expected);
        assert!(locate(&[&b], "../Example Team").is_err());
        assert!(locate(&[&"../b@example.com".into()], "Example Team").is_err());
        assert!(locate(&[], "Example Team")
            .unwrap_err()
            .contains("site login"));

        shared_drive(cloud.path(), "GoogleDrive-a@example.com", "Example Team");
        let error = locate(&[&a, &b], "Example Team").unwrap_err();
        assert!(error.contains("more than one"), "{error}");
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
        let cloud = home.path().join(CLOUD_STORAGE);
        let account = "GoogleDrive-lawyer@example.test";
        shared_drive(&cloud, "GoogleDrive-a@example.com", "lawyer@example.test");
        let drive = shared_drive(&cloud, account, "Example Team");

        let roots = for_host(None, host, false).await.unwrap();
        assert_eq!(roots.all(), std::slice::from_ref(&drive));
        let missing = roots.for_firm(None).unwrap_err().to_string();
        assert!(
            missing.contains("sign-in email for lawyer@example.test"),
            "{missing}"
        );
        assert!(selected(None, None).is_err());
        assert!(searched(None).unwrap().is_empty());
        assert_eq!(print(host), ExitCode::FAILURE);
        assert!(for_host(None, Some("signed-out.example.test"), true)
            .await
            .is_err());
        let fallback = shared_drive(&cloud, account, "lawyer@example.test");

        let roots = for_host(None, host, false).await.unwrap();
        assert_eq!(roots.for_firm(Some(first)).unwrap(), drive);
        assert_eq!(roots.for_firm(Some(unnamed)).unwrap(), fallback);
        assert_eq!(roots.for_firm(None).unwrap(), fallback);
        let missing = roots.for_firm(Some(second)).unwrap_err().to_string();
        assert!(missing.contains("\"Other Team\""), "{missing}");
        assert_eq!(roots.all().len(), 2);
        assert_eq!(
            selected(None, None).unwrap(),
            fallback,
            "a preview records nothing"
        );
        assert_eq!(print(host), ExitCode::SUCCESS);

        for_host(None, host, true).await.unwrap();
        assert_eq!(selected(None, None).unwrap(), drive);

        let other = shared_drive(&cloud, account, "Other Team");
        std::fs::create_dir_all(other.join("sample-matter")).unwrap();
        let roots = for_host(None, host, true).await.unwrap();
        assert_eq!(roots.for_firm(Some(second)).unwrap(), other);
        assert_eq!(roots.all().len(), 3);
        assert_eq!(selected(None, None).unwrap(), fallback);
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
    fn a_named_root_is_resolved_without_creating_it() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let absolute = home.join("custom");
        for (explicit, configured, expected) in [
            (None, None, None),
            (None, Some(Path::new("")), None),
            (None, Some(Path::new("Work")), Some(home.join("Work"))),
            (None, Some(&*absolute), Some(absolute.clone())),
            (
                Some(Path::new(".")),
                Some(&*absolute),
                Some(std::env::current_dir().unwrap().join(".")),
            ),
        ] {
            assert_eq!(named(home, explicit, configured).unwrap(), expected);
        }
        assert_eq!(std::fs::read_dir(home).unwrap().count(), 0);
    }

    #[test]
    fn a_configured_root_must_be_a_real_directory() {
        let home = tempfile::tempdir().unwrap();
        let link = home.path().join("linked");
        std::os::unix::fs::symlink(home.path(), &link).unwrap();
        let error = named(home.path(), None, Some(&link)).unwrap_err();
        assert!(error.to_string().contains("is not a directory"));

        std::fs::write(home.path().join("file"), b"a file").unwrap();
        let below = home.path().join("file/projects");
        let error = named(home.path(), None, Some(&below)).unwrap_err();
        assert_eq!(error.to_string(), format!("inspect {}", below.display()));
    }
}
