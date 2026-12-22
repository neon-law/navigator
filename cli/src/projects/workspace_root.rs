//! Resolve the lawyer's local root for Project checkouts.

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};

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

pub fn selected(explicit: Option<&Path>) -> Result<PathBuf> {
    let home =
        std::env::home_dir().context("cannot locate the home directory for Project checkouts")?;
    let configured = configured().or_else(|| remembered(&record_path()));
    resolve(&home, explicit, configured.as_deref())
}

/// Select the root for `host`: an explicit or configured root, then on a Mac the
/// [Firm Shared Folder](../../../docs/glossary/firm-shared-folder.md) `host`
/// names, then [`selected`]. `remember` keeps the folder for commands that name
/// no host.
pub async fn for_host(
    explicit: Option<&Path>,
    host: Option<&str>,
    remember: bool,
) -> Result<PathBuf> {
    if explicit.is_some() || configured().is_some() || !cfg!(target_os = "macos") {
        return selected(explicit);
    }
    let Ok((base, token)) = crate::remote::resolve(host) else {
        // The command reports the missing sign-in itself.
        return selected(None);
    };
    let firms: Vec<FirmFolder> = super::workspace_skills::list_firm_libraries(&base, &token)
        .await
        .context("read the Firm's shared folder")?;
    let names: std::collections::BTreeSet<String> = firms
        .into_iter()
        .filter_map(|firm| firm.shared_folder)
        .collect();
    let mut names = names.into_iter();
    let Some(name) = names.next() else {
        return selected(None);
    };
    if let Some(other) = names.next() {
        bail!("your Firms name more than one shared folder ({name}, {other}); choose one with --dir or {WORKSPACE_ROOT_ENV}");
    }
    let home = std::env::home_dir().context("cannot locate the home directory")?;
    let root = locate(&home.join("Library/CloudStorage"), &name)?;
    if remember {
        std::fs::write(
            record_path(),
            root.to_str().context("shared folder path is not UTF-8")?,
        )
        .context("remember the Firm's shared folder")?;
    }
    Ok(root)
}

#[derive(serde::Deserialize)]
struct FirmFolder {
    #[serde(default)]
    shared_folder: Option<String>,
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

fn remembered(record: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(std::fs::read_to_string(record).ok()?.trim());
    path.is_absolute().then_some(path)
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
    fn only_an_absolute_folder_is_remembered() {
        let home = tempfile::tempdir().unwrap();
        let record = home.path().join("record");
        assert_eq!(remembered(&record), None);
        std::fs::write(&record, "relative").unwrap();
        assert_eq!(remembered(&record), None);
        std::fs::write(&record, home.path().to_str().unwrap()).unwrap();
        assert_eq!(remembered(&record).as_deref(), Some(home.path()));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_firm_folder_is_used_and_remembered_until_a_root_is_configured() {
        use crate::projects::test_login::{answer, signed_in};

        let server = wiremock::MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        std::env::remove_var(WORKSPACE_ROOT_ENV);
        let host = server.uri();
        let host = Some(host.as_str());
        let firms = |names: &[&str]| {
            serde_json::Value::from_iter(
                names
                    .iter()
                    .map(|name| serde_json::json!({"slug": "example", "shared_folder": name})),
            )
        };

        answer(&server, "GET", "/app/api/firm-libraries", 200, firms(&[])).await;
        let fallback = home.path().join("Navigator");
        assert_eq!(for_host(None, host, true).await.unwrap(), fallback);

        server.reset().await;
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            firms(&["Example Team"]),
        )
        .await;
        let error = for_host(None, host, true).await.unwrap_err();
        assert!(
            error.to_string().contains("no shared drive named"),
            "{error}"
        );
        let cloud = home.path().join("Library/CloudStorage");
        let drive = shared_drive(&cloud, "GoogleDrive-a@example.com", "Example Team");
        assert_eq!(for_host(None, host, false).await.unwrap(), drive);
        assert_eq!(
            selected(None).unwrap(),
            fallback,
            "a preview records nothing"
        );
        assert_eq!(for_host(None, host, true).await.unwrap(), drive);
        assert_eq!(selected(None).unwrap(), drive);
        assert_eq!(for_host(Some(&cloud), host, true).await.unwrap(), cloud);
        std::env::set_var(WORKSPACE_ROOT_ENV, "Work");
        let work = home.path().join("Work");
        assert_eq!(for_host(None, host, true).await.unwrap(), work);
        std::env::remove_var(WORKSPACE_ROOT_ENV);

        server.reset().await;
        let two = firms(&["Example Team", "Other Team"]);
        answer(&server, "GET", "/app/api/firm-libraries", 200, two).await;
        let error = for_host(None, host, true).await.unwrap_err();
        assert!(
            error.to_string().contains("more than one shared folder"),
            "{error}"
        );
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
