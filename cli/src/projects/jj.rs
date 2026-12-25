//! `navigator jj setup` — put Jujutsu (`jj`) over a Project
//! checkout without changing what the forge sees.
//!
//! The checkout stays a Git repository: `jj git init --colocate` adds a `.jj`
//! store beside `.git`, so Forgejo, `navigator project gate`, and protected
//! `main` read the same commits they always have. What jj adds is local: every
//! edit is snapshotted, `jj undo` reverses any operation, and a conflict is
//! recorded in the change instead of stopping the work.
//!
//! The command is idempotent. It installs `jj` through Homebrew when it is not
//! on `PATH` (macOS only, the CLI's one development host), colocates the store
//! once, and rewrites the same repo-level settings on every run. Those settings
//! are derived from the checkout's Git config, so jj commits carry the same
//! author and the same signature the forge's merge rules already require.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

use super::lifecycle::git;

/// The bookmark `jj git push --change` names, in the `push/` namespace the
/// `navigator project repository push` lane already branches into, so one
/// forge rule over `push/*` covers both.
pub const PUSH_BOOKMARK_TEMPLATE: &str = r#""push/" ++ change_id"#;

/// The Git settings jj needs to mirror. Read once from the checkout.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    pub name: Option<String>,
    pub email: Option<String>,
    pub sign_commits: bool,
    pub signing_format: Option<String>,
    pub signing_key: Option<String>,
}

impl GitIdentity {
    fn read(dir: &Path) -> Result<Self> {
        let get = |key: &str| -> Result<Option<String>> {
            let output = git(dir, &["config", "--get", key])?;
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Ok((output.status.success() && !value.is_empty()).then_some(value))
        };
        Ok(Self {
            name: get("user.name")?,
            email: get("user.email")?,
            sign_commits: get("commit.gpgsign")?.is_some_and(|v| v.eq_ignore_ascii_case("true")),
            signing_format: get("gpg.format")?,
            signing_key: get("user.signingkey")?,
        })
    }
}

/// The repo-level jj settings for a checkout whose Git config is `identity`.
///
/// An author is required: jj refuses to push a change with no name or email,
/// and the forge would attribute it to nobody. Signing follows `commit.gpgsign`
/// so a jj change is signed exactly when a Git commit would be.
pub fn jj_settings(identity: &GitIdentity) -> Result<Vec<(&'static str, String)>> {
    let (Some(name), Some(email)) = (&identity.name, &identity.email) else {
        bail!(
            "set git's user.name and user.email in this checkout first; jj commits need an author"
        );
    };
    let mut settings = vec![
        ("user.name", name.clone()),
        ("user.email", email.clone()),
        (
            "templates.git_push_bookmark",
            PUSH_BOOKMARK_TEMPLATE.to_string(),
        ),
    ];
    if identity.sign_commits {
        let backend = match identity.signing_format.as_deref() {
            Some("ssh") => "ssh",
            Some("x509") => "gpgsm",
            _ => "gpg",
        };
        settings.push(("signing.behavior", "own".to_string()));
        settings.push(("signing.backend", backend.to_string()));
        if let Some(key) = &identity.signing_key {
            settings.push(("signing.key", key.clone()));
        }
    }
    Ok(settings)
}

/// Refuse every host but macOS: the CLI targets macOS for development, and
/// Homebrew is how this command acquires `jj`.
pub fn require_macos(os: &str) -> Result<()> {
    if os == "macos" {
        Ok(())
    } else {
        bail!(
            "`navigator jj setup` installs jj through Homebrew and runs on macOS only (this host reports `{os}`)"
        )
    }
}

/// Install `jj` if needed, colocate it over the checkout at `dir`, and write
/// its repo-level settings.
pub fn run(dir: &Path) -> Result<()> {
    run_on(std::env::consts::OS, dir)
}

fn run_on(os: &str, dir: &Path) -> Result<()> {
    require_macos(os)?;
    setup(dir)
}

fn setup(dir: &Path) -> Result<()> {
    if !dir.join(".git").exists() {
        bail!(
            "{} is not a Git checkout; clone the Project repository first",
            dir.display()
        );
    }
    let settings = jj_settings(&GitIdentity::read(dir)?)?;

    if Command::new(program()).arg("--version").output().is_ok() {
        println!("jj: already installed");
    } else {
        crate::host::require_homebrew()?;
        crate::host::brew(&["install", "jj"])?;
        println!("jj: installed with Homebrew");
    }

    if dir.join(".jj").is_dir() {
        println!("colocate: already a jj repository");
    } else {
        // The initial working-copy change must have the configured author too.
        let config: Vec<_> = settings
            .iter()
            .map(|(key, value)| format!("{key}={}", toml_string(value)))
            .collect();
        let mut args = vec!["git", "init", "--colocate"];
        for setting in &config {
            args.extend(["--config", setting]);
        }
        output(dir, &args)?;
        println!("colocate: jj now tracks this Git checkout");
    }

    for (key, value) in &settings {
        output(dir, &["config", "set", "--repo", key, &toml_string(value)])?;
    }
    println!("config: author, signing, and push bookmarks follow this checkout's Git config");
    Ok(())
}

/// `jj config set` parses its value as TOML, so a template such as
/// [`PUSH_BOOKMARK_TEMPLATE`] must arrive as one quoted TOML string.
fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

/// Use the same full change ID even if the checkout config has another template.
pub(super) fn push_revision(dir: &Path, commit: &str, dry_run: bool) -> Result<()> {
    let git_config = std::env::var_os("GIT_CONFIG_PARAMETERS").unwrap_or_default();
    push_revision_with_config(dir, commit, dry_run, git_config)
}

fn push_revision_with_config(
    dir: &Path,
    commit: &str,
    dry_run: bool,
    mut git_config: OsString,
) -> Result<()> {
    let setting = format!(
        "templates.git_push_bookmark={}",
        toml_string(PUSH_BOOKMARK_TEMPLATE)
    );
    let mut args = vec![
        "--config",
        &setting,
        "--ignore-working-copy",
        "git",
        "push",
        "--remote",
        "origin",
        "--change",
        commit,
    ];
    if dry_run {
        args.push("--dry-run");
    }
    // Git's automatic tag following can publish additional refs even for
    // Jujutsu's explicit topic refspec. Append the same override as git -c.
    if !git_config.is_empty() {
        git_config.push(" ");
    }
    git_config.push("'push.followTags=false'");
    let mut command = Command::new(program());
    command.env("GIT_CONFIG_PARAMETERS", git_config);
    command_output(command, dir, &args)?;
    Ok(())
}

pub(super) fn program() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(path) = crate::test_paths::JJ.with(|slot| slot.borrow().clone()) {
        return path;
    }
    "jj".into()
}

pub(super) fn output(dir: &Path, args: &[&str]) -> Result<String> {
    command_output(Command::new(program()), dir, args)
}

fn command_output(mut command: Command, dir: &Path, args: &[&str]) -> Result<String> {
    let output = command
        .current_dir(dir)
        .args(args)
        .output()
        .with_context(|| format!("run jj {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "jj {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout).context("decode Jujutsu output")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn author() -> GitIdentity {
        GitIdentity {
            name: Some("Ada Lawyer".into()),
            email: Some("ada@example.com".into()),
            ..GitIdentity::default()
        }
    }

    #[test]
    fn settings_copy_the_git_author_and_name_push_bookmarks() {
        let settings = jj_settings(&author()).unwrap();
        assert_eq!(
            settings,
            vec![
                ("user.name", "Ada Lawyer".to_string()),
                ("user.email", "ada@example.com".to_string()),
                (
                    "templates.git_push_bookmark",
                    PUSH_BOOKMARK_TEMPLATE.to_string()
                ),
            ]
        );
    }

    #[test]
    fn a_checkout_with_no_author_is_refused() {
        let error = jj_settings(&GitIdentity::default()).unwrap_err();
        assert!(error.to_string().contains("user.email"), "{error}");
    }

    #[test]
    fn signing_follows_commit_gpgsign_and_the_git_signing_format() {
        let identity = GitIdentity {
            sign_commits: true,
            signing_format: Some("ssh".into()),
            signing_key: Some("~/.ssh/id_ed25519.pub".into()),
            ..author()
        };
        let settings = jj_settings(&identity).unwrap();
        assert!(settings.contains(&("signing.behavior", "own".to_string())));
        assert!(settings.contains(&("signing.backend", "ssh".to_string())));
        assert!(settings.contains(&("signing.key", "~/.ssh/id_ed25519.pub".to_string())));

        let unsigned = jj_settings(&author()).unwrap();
        assert!(unsigned.iter().all(|(key, _)| !key.starts_with("signing.")));
    }

    #[test]
    fn values_reach_jj_as_toml_strings() {
        let quoted = toml_string(PUSH_BOOKMARK_TEMPLATE);
        let parsed: toml::Value = toml::from_str(&format!("v = {quoted}")).unwrap();
        assert_eq!(parsed["v"].as_str(), Some(PUSH_BOOKMARK_TEMPLATE));
    }

    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join(".jj/calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn setup_colocates_once_and_rewrites_the_settings_from_git_config() {
        use crate::projects::test_login::{checkout, jj_stand_in};
        let _jj = jj_stand_in();
        let empty = tempfile::tempdir().unwrap();
        let error = setup(empty.path()).unwrap_err();
        assert!(error.to_string().contains("is not a Git checkout"));

        let fixture = checkout("project: sample-matter\n", None);
        let dir = fixture.path();
        for (key, value) in [
            ("user.name", "Ada Lawyer"),
            ("user.email", "ada@example.com"),
            ("commit.gpgsign", "true"),
            ("gpg.format", "x509"),
        ] {
            assert!(git(dir, &["config", key, value]).unwrap().status.success());
        }
        setup(dir).unwrap();
        assert!(dir.join(".jj").is_dir());
        let first = calls(dir);
        for expected in [
            "config set --repo user.name \"Ada Lawyer\" []",
            "config set --repo user.email \"ada@example.com\" []",
            "config set --repo signing.behavior \"own\" []",
            "config set --repo signing.backend \"gpgsm\" []",
        ] {
            assert!(first.iter().any(|call| call == expected), "{first:?}");
        }
        setup(dir).unwrap();
        assert_eq!(calls(dir).len(), first.len() * 2);
    }

    /// Without jj, setup installs it through the Homebrew first on `PATH`.
    #[test]
    fn a_missing_jj_is_installed_before_the_checkout_is_colocated() {
        use crate::media_transcribe::tests::fake_tool;
        use crate::projects::test_login::checkout;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_missing_jj_is_installed_before_the_checkout_is_colocated"
        )) {
            return;
        }
        let bin = tempfile::tempdir().unwrap();
        let installed = bin.path().join("jj");
        let _absent = crate::test_paths::Override::new(&crate::test_paths::JJ, installed.clone());
        let script = |install: &str| {
            let body = format!("case \"$1\" in install) {install} ;; *) echo /synthetic ;; esac");
            fake_tool(bin.path(), "brew", &body)
        };
        let path = std::env::var("PATH").unwrap();
        std::env::set_var("PATH", format!("{}:{path}", bin.path().display()));
        let fixture = checkout("project: sample-matter\n", None);
        let dir = fixture.path();
        for (key, value) in [
            ("user.name", "Ada Lawyer"),
            ("user.email", "ada@example.test"),
        ] {
            assert!(git(dir, &["config", key, value]).unwrap().status.success());
        }
        script("exit 1");
        assert!(setup(dir).is_err());
        assert!(!dir.join(".jj").exists());
        let stand_in = bin.path().join("stand-in");
        std::fs::write(&stand_in, crate::projects::test_login::JJ_STAND_IN).unwrap();
        let install = format!(
            "cp '{0}' '{1}' && chmod 755 '{1}'",
            stand_in.display(),
            installed.display()
        );
        script(&install);
        assert!(run_on("linux", dir).is_err());
        run_on("macos", dir).unwrap();
        assert!(dir.join(".jj").is_dir());
    }

    #[test]
    fn a_push_names_one_change_and_never_follows_tags() {
        let _jj = crate::projects::test_login::jj_stand_in();
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        std::fs::create_dir(dir.join(".jj")).unwrap();
        push_revision_with_config(dir, "commit-one", true, OsString::new()).unwrap();
        push_revision_with_config(dir, "commit-one", false, "'user.name=Ada'".into()).unwrap();
        assert_eq!(
            calls(dir),
            [
                "git push --remote origin --change commit-one --dry-run ['push.followTags=false']",
                "git push --remote origin --change commit-one ['user.name=Ada' 'push.followTags=false']",
            ]
        );
        let error = output(dir, &["status"]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "jj status failed: jj stand-in: unsupported: status"
        );
    }

    #[test]
    fn only_macos_installs() {
        assert!(require_macos("macos").is_ok());
        let error = require_macos("linux").unwrap_err();
        assert!(error.to_string().contains("macOS only"), "{error}");
    }

    #[test]
    fn an_unknown_signing_format_uses_gpg_and_a_missing_jj_is_named() {
        let identity = GitIdentity {
            sign_commits: true,
            signing_format: Some("openpgp".into()),
            ..author()
        };
        let settings = jj_settings(&identity).unwrap();
        assert!(settings.iter().any(|(_, value)| value == "gpg"));
        let dir = tempfile::tempdir().unwrap();
        let absent = Command::new(dir.path().join("absent"));
        let error = command_output(absent, dir.path(), &["log"]).unwrap_err();
        assert_eq!(error.to_string(), "run jj log");
    }
}
