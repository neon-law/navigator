//! `hudson quickstart` — one command from a fresh machine to a running,
//! seeded local Navigator.
//!
//! It composes what already exists rather than adding a second topology:
//!
//! 1. **Preflight.** Every host tool the KIND tier needs is checked at once,
//!    and the Docker runtime must answer, so a newcomer reads one install
//!    line instead of failing once per missing tool.
//! 2. **Checkout.** Run inside a Navigator checkout, it uses that checkout.
//!    Run anywhere else (a Homebrew install), it clones the source into
//!    `~/.navigator/quickstart` and hands off to that checkout's own CLI, so
//!    the binary never drives manifests from a different release.
//! 3. **Client.** The pinned Dioxus CLI incrementally builds and stages this
//!    checkout's debug client before creating dependency resources.
//! 4. **Tier.** `dev worktree-env up` gives the checkout its own KIND cluster
//!    on its own slot ports, applies the schema, and stages the sample
//!    matters; `dev forgejo up` adds PostgreSQL and Forgejo on that slot.
//! 5. **Web.** `dev serve` builds and starts `web`, which seeds the Guieb & Shook
//!    PC firm and its sample matters on boot, and the browser opens once it
//!    is ready.
//!
//! The decisions (which tools are missing, the install line, where the
//! checkout lives, the closing summary) are pure and unit-tested here; the
//! orchestration they feed is the existing, separately tested commands.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use super::KindConfig;

/// The public source the Homebrew binary clones when it runs outside a
/// checkout. Overridable for a fork or a mirror.
const REPOSITORY_ENV: &str = "NAVIGATOR_QUICKSTART_REPOSITORY";
const DEFAULT_REPOSITORY: &str = "https://github.com/neon-law/navigator.git";
/// Where that clone lives. Overridable so CI and tests never touch `$HOME`.
const DIRECTORY_ENV: &str = "NAVIGATOR_QUICKSTART_DIR";

/// Where to reach the firm about adapting Navigator for another practice.
const CONTACT_URL: &str = "https://www.neonlaw.com/contact";

/// One host tool the quickstart needs, with the Homebrew formula that
/// provides it.
struct Tool {
    command: &'static str,
    formula: &'static str,
}

/// Every tool the KIND tier, Forgejo, and the `web` build shell out to.
const TOOLS: &[Tool] = &[
    Tool {
        command: "docker",
        formula: "--cask orbstack",
    },
    Tool {
        command: "kind",
        formula: "kind",
    },
    Tool {
        command: "kubectl",
        formula: "kubernetes-cli",
    },
    Tool {
        command: "git",
        formula: "git",
    },
    Tool {
        command: "ssh-keygen",
        formula: "openssh",
    },
    Tool {
        command: "openssl",
        formula: "openssl@3",
    },
    Tool {
        command: "cargo",
        formula: "rustup",
    },
    // `libz-ng-sys` runs it while building `web` (see docs/oss-install.md).
    Tool {
        command: "cmake",
        formula: "cmake",
    },
];

/// The commands in [`TOOLS`] that `present` does not find, in table order.
fn missing_tools(present: &dyn Fn(&str) -> bool) -> Vec<&'static Tool> {
    TOOLS.iter().filter(|tool| !present(tool.command)).collect()
}

/// The one message a newcomer needs to install everything missing.
fn install_hint(missing: &[&Tool]) -> String {
    let names: Vec<&str> = missing.iter().map(|tool| tool.command).collect();
    let mut formulas: Vec<&str> = missing
        .iter()
        .map(|tool| tool.formula)
        .filter(|formula| !formula.starts_with("--cask"))
        .collect();
    formulas.dedup();
    let mut lines = vec![format!("missing required tools: {}", names.join(", "))];
    if !formulas.is_empty() {
        lines.push(format!("  brew install {}", formulas.join(" ")));
    }
    if let Some(cask) = missing
        .iter()
        .find(|tool| tool.formula.starts_with("--cask"))
    {
        lines.push(format!(
            "  brew install {}   # a Docker runtime",
            cask.formula
        ));
    }
    if missing.iter().any(|tool| tool.command == "cargo") {
        lines.push("  rustup-init -y   # then open a new shell".to_string());
    }
    lines.push("Then run `hudson quickstart` again.".to_string());
    lines.join("\n")
}

fn on_path(command: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {command}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn preflight() -> Result<()> {
    eprintln!("==> checking host tools");
    let missing = missing_tools(&on_path);
    if !missing.is_empty() {
        bail!(install_hint(&missing));
    }
    let docker_answers = Command::new("docker")
        .arg("info")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !docker_answers {
        bail!(
            "the Docker runtime is not running; start OrbStack or Docker Desktop, \
             then run `hudson quickstart` again"
        );
    }
    Ok(())
}

/// Where the Homebrew binary keeps its checkout.
fn clone_directory(get: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf> {
    if let Some(dir) = get(DIRECTORY_ENV).filter(|value| !value.trim().is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = get("HOME")
        .filter(|value| !value.trim().is_empty())
        .context(
            "HOME is unset; set NAVIGATOR_QUICKSTART_DIR to choose where to clone Navigator",
        )?;
    Ok(Path::new(&home).join(".navigator").join("quickstart"))
}

fn repository(get: &dyn Fn(&str) -> Option<String>) -> String {
    get(REPOSITORY_ENV)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_REPOSITORY.to_string())
}

/// Clone (once) and re-run the quickstart from that checkout's own CLI.
fn hand_off() -> Result<()> {
    let get = |key: &str| std::env::var(key).ok();
    let dir = clone_directory(&get)?;
    if dir.join("Cargo.toml").is_file() {
        eprintln!("==> reusing the Navigator checkout at {}", dir.display());
    } else {
        let repo = repository(&get);
        eprintln!("==> cloning {repo} into {}", dir.display());
        let parent = dir.parent().unwrap_or(&dir);
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        super::run(
            Command::new("git")
                .args(["clone", "--depth", "1", &repo])
                .arg(&dir),
        )?;
    }
    eprintln!("==> building the checkout's CLI; the first build takes several minutes");
    super::run(Command::new("cargo").current_dir(&dir).args([
        "run",
        "--quiet",
        "-p",
        "cli",
        "--",
        "quickstart",
    ]))
}

/// The closing summary: every URL the tier serves, how to sign in, and what
/// to do next.
fn summary(cfg: &KindConfig, root: &Path) -> String {
    let web = format!("http://localhost:{}", cfg.web_port);
    format!(
        "\
Navigator is running on this machine.

  Neon Law website      {web}
  DeleteYourData        http://localhost:{dyd}
  Forgejo               http://localhost:{forgejo}/
  PostgreSQL            127.0.0.1:{postgres} (TLS; synthetic logins in the navigator-forgejo-kind Secret)
  Rauthy (sign-in)      {rauthy}

Sign in at {web}/auth/login as owner@, lawyer@, clerk@, or client@neonlaw.com
with the password `password`. The seeded firm is Guieb & Shook P.C. with sample matters:
Cruller v. Prine, Widget Works, the Estate of Bigfoot, and Tansy v. Tansy.

Make it yours: copy .env.example to .env and add your own Meta, TikTok, or other
provider keys, then re-run `hudson quickstart`. Use your own brand, not ours.
Want Navigator skinned for your firm? Contact us any time at {CONTACT_URL};
we help you write token-efficient prompts.

Ctrl-C stops the website. `hudson dev worktree-env down --path {root}`
removes the cluster.",
        dyd = cfg.delete_your_data_web_port,
        forgejo = cfg.forgejo_port,
        postgres = cfg.postgres_port,
        rauthy = super::rauthy_origin(cfg.rauthy_port),
        root = super::shell_single_quote(&root.display().to_string()),
    )
}

/// CI runs the same command but has no desktop to open.
fn opens_browser(get: &dyn Fn(&str) -> Option<String>) -> bool {
    get("CI").is_none_or(|value| value.is_empty() || value == "false")
}

pub(super) fn run(base_cfg: &KindConfig) -> Result<()> {
    preflight()?;
    let Ok(root) = super::workspace_root() else {
        return hand_off();
    };
    CHECKOUT.bring_up(&root, base_cfg)
}

/// The steps a checkout runs, in order. Each one starts only after the one before it succeeded.
struct Stages<'a> {
    client: &'a dyn Fn(bool) -> Result<()>,
    tier: &'a dyn Fn(&Path, &KindConfig) -> Result<()>,
    forge: &'a dyn Fn(&KindConfig) -> Result<()>,
    website: &'a dyn Fn(bool) -> Result<()>,
}

const CHECKOUT: Stages = Stages {
    client: &super::webapp::build,
    tier: &super::worktree_env::up_kind,
    forge: &super::forgejo::up,
    website: &super::serve::run_opening,
};

impl Stages<'_> {
    /// Build the client, start the tier, then the forge and the website on the ports it assigned.
    fn bring_up(&self, root: &Path, base_cfg: &KindConfig) -> Result<()> {
        // Rebuild incrementally before any tier resources or watcher start. Existing
        // asset files are not evidence that this checkout's client is current.
        (self.client)(false)?;
        (self.tier)(root, base_cfg)?;
        // `forgejo up` and `serve` read the slot this checkout was just given.
        dotenvy::from_path_override(root.join(".devx/env")).context("load .devx/env")?;
        let cfg = KindConfig::from_env();
        (self.forge)(&cfg)?;
        eprintln!("\n{}\n", summary(&cfg, root));
        let get = |key: &str| std::env::var(key).ok();
        (self.website)(opens_browser(&get))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key: &str| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn a_ready_host_is_missing_nothing() {
        assert!(missing_tools(&|_| true).is_empty());
    }

    #[test]
    fn every_missing_tool_is_reported_in_one_install_line() {
        let missing = missing_tools(&|command| !matches!(command, "kind" | "openssl" | "cargo"));
        let hint = install_hint(&missing);
        assert!(hint.starts_with("missing required tools: kind, openssl, cargo"));
        assert!(hint.contains("  brew install kind openssl@3 rustup\n"));
        assert!(hint.contains("rustup-init -y"));
        assert!(hint.ends_with("Then run `hudson quickstart` again."));
        assert!(!hint.contains("orbstack"));
    }

    #[test]
    fn a_missing_docker_suggests_a_runtime_cask_not_a_formula() {
        let missing = missing_tools(&|command| command != "docker");
        let hint = install_hint(&missing);
        assert!(hint.contains("  brew install --cask orbstack   # a Docker runtime"));
        assert!(!hint.contains("brew install --cask orbstack\n  brew install"));
        assert!(!hint.contains("brew install docker"));
    }

    #[test]
    fn the_tool_table_covers_what_the_composed_commands_require() {
        let commands: Vec<&str> = TOOLS.iter().map(|tool| tool.command).collect();
        // The engine-absent KIND tier uses kind, kubectl, and docker;
        // `dev forgejo up` (kubectl, openssl), sample staging (git), and
        // `dev serve` (cargo, cmake).
        for required in [
            "docker",
            "kind",
            "kubectl",
            "git",
            "ssh-keygen",
            "openssl",
            "cargo",
            "cmake",
        ] {
            assert!(commands.contains(&required), "{required} is not checked");
        }
    }

    #[test]
    fn the_clone_lives_under_home_unless_overridden() {
        assert_eq!(
            clone_directory(&env(&[("HOME", "/Users/someone")])).unwrap(),
            Path::new("/Users/someone/.navigator/quickstart")
        );
        assert_eq!(
            clone_directory(&env(&[
                ("HOME", "/Users/someone"),
                (DIRECTORY_ENV, "/tmp/nav")
            ]))
            .unwrap(),
            Path::new("/tmp/nav")
        );
        assert!(clone_directory(&env(&[])).is_err());
    }

    #[test]
    fn the_public_repository_is_the_default_source() {
        assert_eq!(repository(&env(&[])), DEFAULT_REPOSITORY);
        assert_eq!(
            repository(&env(&[(REPOSITORY_ENV, "https://example.test/fork.git")])),
            "https://example.test/fork.git"
        );
    }

    #[test]
    fn the_summary_names_every_slot_port_and_the_next_steps() {
        let mut cfg = KindConfig::from_env();
        cfg.web_port = 20_637;
        cfg.delete_your_data_web_port = 20_337;
        cfg.forgejo_port = 21_437;
        cfg.postgres_port = 21_537;
        cfg.rauthy_port = 20_437;
        let text = summary(&cfg, Path::new("/Users/someone/.navigator/quickstart"));
        for expected in [
            "http://localhost:20637\n",
            "http://localhost:20337\n",
            "http://localhost:21437/\n",
            "127.0.0.1:21537 (TLS",
            "http://localhost:20437",
            "http://localhost:20637/auth/login",
            "Guieb & Shook P.C.",
            ".env.example",
            "Meta, TikTok",
            CONTACT_URL,
            "token-efficient prompts",
            "hudson dev worktree-env down --path '/Users/someone/.navigator/quickstart'",
        ] {
            assert!(text.contains(expected), "summary is missing {expected:?}");
        }
    }

    #[test]
    fn ci_runs_without_opening_a_browser() {
        assert!(opens_browser(&env(&[])));
        assert!(opens_browser(&env(&[("CI", "false")])));
        assert!(opens_browser(&env(&[("CI", "")])));
        assert!(!opens_browser(&env(&[("CI", "true")])));
        assert!(!opens_browser(&env(&[("CI", "0")])));
        assert!(!opens_browser(&env(&[("CI", "FALSE")])));
    }

    #[test]
    fn repeated_formulas_are_installed_once() {
        let kind = Tool {
            command: "kind",
            formula: "kind",
        };
        let hint = install_hint(&[&kind, &kind]);
        assert!(hint.starts_with("missing required tools: kind, kind\n"));
        assert!(hint.contains("  brew install kind\n"));
        assert_eq!(hint.matches("brew install").count(), 1);
        let cmake = Tool {
            command: "cmake",
            formula: "cmake",
        };
        let hint = install_hint(&[&cmake]);
        assert!(hint.contains("  brew install cmake\n"));
        assert!(!hint.contains("rustup-init"));
        assert!(!hint.contains("orbstack"));
        assert_eq!(
            install_hint(&[]),
            "missing required tools: \nThen run `hudson quickstart` again."
        );
    }

    #[test]
    fn blank_overrides_fall_back_and_the_summary_quotes_the_checkout_path() {
        assert!(clone_directory(&env(&[("HOME", "  \t")])).is_err());
        assert_eq!(
            clone_directory(&env(&[("HOME", "/Users/someone"), (DIRECTORY_ENV, " \n")])).unwrap(),
            Path::new("/Users/someone/.navigator/quickstart")
        );
        assert_eq!(
            repository(&env(&[(REPOSITORY_ENV, "  ")])),
            DEFAULT_REPOSITORY
        );
        let mut cfg = KindConfig::from_env();
        cfg.web_port = 20_637;
        cfg.delete_your_data_web_port = 20_337;
        cfg.forgejo_port = 21_437;
        cfg.postgres_port = 21_537;
        cfg.rauthy_port = 20_437;
        let text = summary(&cfg, Path::new("/Users/o'brien/my nav"));
        assert!(text.contains("hudson dev worktree-env down --path '/Users/o'\\''brien/my nav'"));
    }

    #[test]
    fn preflight_names_every_absent_tool_and_does_not_ask_for_docker() {
        assert!(on_path("sh"));
        assert!(!on_path("navigator-quickstart-missing-tool"));
        let _restore = crate::test_env::RestoreEnv::of(["PATH"]);
        let bin = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin.path().join("sh")).unwrap();
        std::env::set_var("PATH", bin.path());
        let missing = missing_tools(&on_path);
        assert_eq!(missing.len(), TOOLS.len());
        let text = preflight().unwrap_err().to_string();
        assert!(text.starts_with("missing required tools:"), "{text}");
        for tool in &missing {
            assert!(
                text.contains(tool.command),
                "{} missing from {text}",
                tool.command
            );
        }
        assert!(text.contains("Then run `hudson quickstart` again."));
        assert!(!text.contains("Docker runtime is not running"));
    }

    #[test]
    fn hand_off_clones_once_then_reuses_the_checkout_and_reports_each_failure() {
        let _restore = crate::test_env::RestoreEnv::of([DIRECTORY_ENV, REPOSITORY_ENV]);
        let dir = tempfile::tempdir().unwrap();

        let destination = dir.path().join("fresh").join("checkout");
        std::env::set_var(DIRECTORY_ENV, &destination);
        std::env::set_var(REPOSITORY_ENV, dir.path().join("absent-source"));
        assert!(
            hand_off().is_err(),
            "an unreachable source cannot be cloned"
        );
        assert!(
            destination.parent().unwrap().is_dir(),
            "the parent is made first"
        );
        assert!(!destination.join("Cargo.toml").exists());

        let checkout = dir.path().join("existing");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join("Cargo.toml"), "not a manifest").unwrap();
        std::env::set_var(DIRECTORY_ENV, &checkout);
        assert!(
            hand_off().is_err(),
            "a broken checkout cannot build its CLI"
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("Cargo.toml")).unwrap(),
            "not a manifest"
        );
    }

    #[test]
    fn hand_off_stops_when_the_checkout_parent_cannot_be_created() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-directory");
        std::fs::write(&blocker, b"x").unwrap();
        let destination = blocker.join("checkout");
        let _restore = crate::test_env::RestoreEnv::of([DIRECTORY_ENV]);
        std::env::set_var(DIRECTORY_ENV, &destination);
        let error = hand_off().unwrap_err();
        assert!(error.to_string().contains("create"), "{error}");
        assert_eq!(std::fs::read(&blocker).unwrap(), b"x");
        assert!(!destination.exists());
    }

    /// A folder holding a stand-in for every tool. Each one answers until a
    /// file named `down` appears beside it.
    fn fake_tools() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = tempfile::tempdir().unwrap();
        for tool in TOOLS {
            let path = bin.path().join(tool.command);
            std::fs::write(&path, "#!/bin/sh\n[ ! -f \"$(dirname \"$0\")/down\" ]\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        bin
    }

    /// Inside a checkout the client build comes first, so a missing Dioxus CLI
    /// stops the command before it creates a cluster.
    #[test]
    fn a_checkout_whose_client_cannot_build_starts_no_tier() {
        let _restore = crate::test_env::RestoreEnv::of(["PATH"]);
        let bin = fake_tools();
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let error = run(&KindConfig::from_env()).unwrap_err();
        assert!(format!("{error:#}").contains("Dioxus CLI"), "{error:#}");
    }

    /// Outside a checkout the command hands off to a clone of its own.
    #[test]
    fn outside_a_checkout_the_command_clones_one_and_runs_there() {
        let _restore = crate::test_env::RestoreEnv::of(["PATH", DIRECTORY_ENV]);
        let bin = fake_tools();
        let elsewhere = tempfile::tempdir().unwrap();
        let clone = elsewhere.path().join("made/clone");
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        std::env::set_var(DIRECTORY_ENV, &clone);
        let home = std::env::current_dir().unwrap();
        std::env::set_current_dir(elsewhere.path()).unwrap();
        let outcome = run(&KindConfig::from_env());
        std::env::set_current_dir(home).unwrap();
        // The stand-in `git` clones nothing, so there is no folder to build in.
        assert!(outcome.is_err());
        assert!(clone.parent().unwrap().is_dir());
        assert!(!clone.exists());
    }

    #[test]
    fn preflight_needs_every_tool_and_a_docker_runtime_that_answers() {
        let bin = fake_tools();
        let down = bin.path().join("down");
        let previous = crate::test_env::RestoreEnv::of(["PATH"]);
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let ready = preflight();
        std::fs::write(&down, "").unwrap();
        let stopped = preflight();
        std::fs::remove_file(bin.path().join("kind")).unwrap();
        let absent = preflight();
        drop(previous);
        ready.expect("every tool present and Docker answering");
        let stopped = stopped.unwrap_err().to_string();
        assert!(
            stopped.starts_with("the Docker runtime is not running"),
            "{stopped}"
        );
        let absent = absent.unwrap_err().to_string();
        assert!(
            absent.starts_with("missing required tools: kind\n"),
            "{absent}"
        );
        assert!(absent.contains("  brew install kind\n"), "{absent}");
    }

    /// The forge starts on the ports the tier just wrote, not the ones this
    /// process began with, and a stage that fails stops the ones after it.
    #[test]
    fn each_stage_waits_for_the_one_before_and_reads_the_slot_it_was_given() {
        let root = tempfile::tempdir().unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let note = |stage: String| seen.borrow_mut().push(stage);
        let env = "NAVIGATOR_KIND_WEB_PORT=20637\nCI=true\n";
        let tier = |root: &Path, _: &KindConfig| {
            std::fs::create_dir_all(root.join(".devx"))?;
            Ok(std::fs::write(root.join(".devx/env"), env)?)
        };
        let forge = |cfg: &KindConfig| {
            note(format!("forge {}", cfg.web_port));
            Ok(())
        };
        let flag = |name: &'static str| {
            let note = &note;
            move |flag: bool| {
                note(format!("{name} {flag}"));
                Ok(())
            }
        };
        let (client, website) = (flag("client"), flag("website"));
        let stages = Stages {
            client: &client,
            tier: &tier,
            forge: &forge,
            website: &website,
        };
        let cfg = KindConfig::from_env();
        let refused = |stages: Stages| {
            let error = stages.bring_up(root.path(), &cfg).unwrap_err().to_string();
            (error, seen.take())
        };
        let client = String::from("client false");
        assert_eq!(
            refused(Stages {
                tier: &|_, _| anyhow::bail!("no cluster"),
                ..stages
            }),
            ("no cluster".into(), vec![client.clone()])
        );
        assert_eq!(
            refused(Stages {
                tier: &|_, _| Ok(()),
                ..stages
            }),
            ("load .devx/env".into(), vec![client.clone()])
        );
        assert_eq!(
            refused(Stages {
                forge: &|_| anyhow::bail!("no forge"),
                ..stages
            }),
            ("no forge".into(), vec![client.clone()])
        );
        stages.bring_up(root.path(), &cfg).unwrap();
        assert_eq!(
            seen.take(),
            [client, "forge 20637".into(), "website false".into()]
        );
    }
}
