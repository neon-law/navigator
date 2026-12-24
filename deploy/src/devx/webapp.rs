//! `hudson dev build-webapp` — build the Dioxus client bundle (issue #641).
//!
//! Drives `dx` (the Dioxus CLI, itself a Rust binary — consistent with the
//! Rust-only invariant, exactly as this CLI already orchestrates `kubectl`,
//! `helm`, `docker`, and `kind`) to compile the `webapp` crate to
//! `wasm32-unknown-unknown` and copies the resulting bundle — `index.html`, the
//! wasm module, and the wasm-bindgen glue — into `server/public/dioxus`, where
//! `web` serves it same-origin and SSR-hydrates the `/dioxus-demo` page.
//!
//! The bundle is a build artifact: `images/Containerfile.web` runs this at image
//! build time and `server/public/dioxus` is gitignored, never committed.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use super::orchestrate::{require_tools, run, workspace_root};

pub(super) const DIOXUS_CLI_VERSION: &str = "0.7.10";

fn pinned_cli_version(version: &str) -> bool {
    let mut words = version.split_whitespace();
    words.next() == Some("dioxus") && words.next() == Some(DIOXUS_CLI_VERSION)
}

fn require_pinned_cli() -> Result<()> {
    let version = Command::new("dx")
        .arg("--version")
        .output()
        .context("read installed Dioxus CLI version")?;
    anyhow::ensure!(
        version.status.success()
            && std::str::from_utf8(&version.stdout).is_ok_and(pinned_cli_version),
        "Dioxus CLI {DIOXUS_CLI_VERSION} is required; install it with \
         `cargo install dioxus-cli --version {DIOXUS_CLI_VERSION} --locked`"
    );
    Ok(())
}

/// Build the `webapp` wasm client bundle and stage it under
/// `server/public/dioxus`. `release` selects an optimized build (the deploy and CI
/// default); debug builds are faster for local iteration.
pub fn build(release: bool) -> Result<()> {
    require_tools(&["dx"]).with_context(|| {
        format!(
            "Dioxus CLI {DIOXUS_CLI_VERSION} is required; install it with \
         `cargo install dioxus-cli --version {DIOXUS_CLI_VERSION} --locked`"
        )
    })?;
    require_pinned_cli()?;
    let root = workspace_root()?;

    let profile = if release { "release" } else { "debug" };
    eprintln!(
        "==> dx build --package webapp --platform web{}",
        if release {
            " --release --debug-symbols false"
        } else {
            ""
        }
    );
    let mut cmd = build_command(&root, release);
    run(&mut cmd)?;

    let bundle = root
        .join("target/dx/webapp")
        .join(profile)
        .join("web/public");
    let dest = root.join("server/public/dioxus");
    stage_bundle(&bundle, &dest)?;
    eprintln!("==> staged Dioxus client bundle -> {}", dest.display());
    Ok(())
}

/// Replace whatever is staged at `dest` with the bundle `dx` left at `bundle`.
pub(super) fn stage_bundle(bundle: &Path, dest: &Path) -> Result<()> {
    if !bundle.join("index.html").is_file() {
        anyhow::bail!(
            "dx did not produce a bundle at {} (no index.html)",
            bundle.display()
        );
    }
    if dest.exists() {
        fs::remove_dir_all(dest)
            .with_context(|| format!("clearing stale bundle at {}", dest.display()))?;
    }
    copy_dir_all(bundle, dest)
}

fn build_command(root: &Path, release: bool) -> Command {
    let mut cmd = Command::new("dx");
    cmd.current_dir(root)
        .arg("build")
        .arg("--package")
        .arg("webapp")
        .arg("--platform")
        .arg("web")
        .arg("--force-sequential")
        .arg("true");
    if release {
        // `dx`'s own `--debug-symbols` defaults to TRUE, including under
        // `--release`, and it is the flag that decides whether wasm-opt is
        // invoked with `--debuginfo` or `--strip-debug`. Left at its default the
        // release bundle keeps the ~340 KB of DWARF that dx's ad-hoc
        // `wasm-release` profile preserves (that profile sets `strip=false`), and
        // binaryen then aborts re-emitting it — `UNREACHABLE executed at
        // DWARFEmitter.cpp:201`, SIGABRT. dioxus-cli treats a failed wasm-opt as
        // non-fatal and copies the UNOPTIMIZED module through, so the abort never
        // fails a build; it just silently ships 941 KB where 534 KB would do.
        //
        // Turning it off is what makes wasm-opt strip rather than rewrite, so the
        // `-Oz` pass we are already paying for actually lands. Release only: a
        // debug build wants the symbols, and its bundle is never served to the
        // public. The `name` section is unaffected — dx's separate `--keep-names`
        // already defaults to false and wasm-bindgen already runs with
        // `--remove-name-section`.
        cmd.arg("--release").arg("--debug-symbols").arg("false");
    }
    cmd
}

/// Recursively copy `src` into `dst`, creating `dst` and any parents.
fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("creating {}", dst.display()))?;
    for entry in fs::read_dir(src).with_context(|| format!("reading {}", src.display()))? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .with_context(|| format!("copying {} -> {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_dioxus_cli_can_produce_the_local_client() {
        assert!(pinned_cli_version("dioxus 0.7.10 (build-id)"));
        assert!(pinned_cli_version("dioxus 0.7.10"));
        for incompatible in [
            "dioxus 0.7.9 (old)",
            "dioxus 0.7.100",
            "dioxus 0.7.10-dev",
            "other 0.7.10",
            "",
        ] {
            assert!(!pinned_cli_version(incompatible));
        }
    }

    #[test]
    fn staging_replaces_the_previous_bundle_and_refuses_a_build_without_an_index() {
        let dir = tempfile::tempdir().unwrap();
        let (bundle, dest) = (dir.path().join("out"), dir.path().join("public/dioxus"));
        fs::create_dir_all(bundle.join("assets/wasm")).unwrap();
        fs::write(bundle.join("assets/wasm/app.wasm"), "module").unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("stale.js"), "previous build").unwrap();

        let refused = stage_bundle(&bundle, &dest).unwrap_err().to_string();
        assert!(refused.contains("no index.html"), "{refused}");
        assert!(dest.join("stale.js").is_file(), "a refusal stages nothing");

        fs::write(bundle.join("index.html"), "<html>").unwrap();
        let fresh = dir.path().join("fresh");
        stage_bundle(&bundle, &fresh).unwrap();
        assert!(fresh.join("index.html").is_file(), "nothing was staged yet");
        stage_bundle(&bundle, &dest).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("index.html")).unwrap(),
            "<html>"
        );
        assert_eq!(
            fs::read_to_string(dest.join("assets/wasm/app.wasm")).unwrap(),
            "module"
        );
        assert!(!dest.join("stale.js").exists());
    }

    #[test]
    fn debug_and_release_clients_serialize_compilers_and_keep_their_symbol_policy() {
        for release in [false, true] {
            let command = build_command(Path::new("/synthetic-checkout"), release);
            assert_eq!(
                command.get_current_dir(),
                Some(Path::new("/synthetic-checkout"))
            );
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            assert!(args
                .windows(2)
                .any(|pair| pair == ["--force-sequential", "true"]));
            assert_eq!(args.contains(&"--release"), release);
            assert_eq!(
                args.windows(2)
                    .any(|pair| pair == ["--debug-symbols", "false"]),
                release
            );
        }
    }

    /// `build` checks the CLI on `PATH`, then its pinned version, then runs it.
    /// A fake `dx` whose build fails stops before any bundle is staged.
    #[test]
    fn a_missing_unpinned_or_failing_dioxus_cli_stops_the_build_before_staging() {
        use std::os::unix::fs::PermissionsExt as _;
        let previous = crate::test_env::RestoreEnv::of(["PATH"]);
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", dir.path().display()));
        let absent = build(false).unwrap_err();
        assert!(format!("{absent:#}").contains("Dioxus CLI 0.7.10 is required"));

        let dx = dir.path().join("dx");
        let fake = |version: &str| {
            fs::write(
                &dx,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; exit 0; fi\n\
                     echo 'synthetic build failure' >&2\nexit 1\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&dx, fs::Permissions::from_mode(0o755)).unwrap();
        };
        fake("dioxus 0.7.9");
        let unpinned = build(true).unwrap_err().to_string();
        assert!(unpinned.contains("cargo install dioxus-cli"), "{unpinned}");

        fake("dioxus 0.7.10 (synthetic)");
        assert!(build(false).is_err());
        drop(previous);
    }

    /// `build` runs in the checkout it starts from. A stand-in `dx` writes the bundle the real one would.
    #[test]
    fn a_release_build_replaces_the_staged_bundle() {
        use std::os::unix::fs::PermissionsExt as _;
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().canonicalize().unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        fs::create_dir(root.join("k8s")).unwrap();
        let staged = root.join("server/public/dioxus");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("stale.js"), b"old").unwrap();
        let bin = tempfile::tempdir().unwrap();
        let dx = bin.path().join("dx");
        fs::write(
            &dx,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'dioxus {DIOXUS_CLI_VERSION} (synthetic)'; exit 0; fi\n\
                 out='{}/target/dx/webapp/release/web/public'\nmkdir -p \"$out/assets\"\n\
                 echo '<html></html>' > \"$out/index.html\"\necho new > \"$out/assets/app.js\"\n",
                root.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&dx, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        std::env::set_current_dir(&root).unwrap();
        build(true).unwrap();
        assert_eq!(fs::read(staged.join("assets/app.js")).unwrap(), b"new\n");
        assert!(staged.join("index.html").is_file());
        assert!(!staged.join("stale.js").exists());
    }

    /// A destination that is a plain file cannot be cleared as a stale bundle.
    #[test]
    fn staging_over_a_plain_file_is_refused_and_leaves_it_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let (bundle, dest) = (dir.path().join("out"), dir.path().join("dioxus"));
        fs::create_dir_all(&bundle).unwrap();
        fs::write(bundle.join("index.html"), "<html>").unwrap();
        fs::write(&dest, "not a directory").unwrap();
        let refused = stage_bundle(&bundle, &dest).unwrap_err().to_string();
        assert!(refused.contains("clearing stale bundle at"));
        assert_eq!(fs::read_to_string(&dest).unwrap(), "not a directory");
    }

    /// Every step of the copy names the path it could not copy.
    #[test]
    fn a_copy_that_cannot_finish_names_the_step() {
        let dir = tempfile::tempdir().unwrap();
        let (src, file) = (dir.path().join("src"), dir.path().join("file"));
        fs::write(&file, "plain").unwrap();
        let absent = copy_dir_all(&src, &dir.path().join("a")).unwrap_err();
        assert!(absent.to_string().starts_with("reading "));
        fs::create_dir_all(&src).unwrap();
        let blocked = copy_dir_all(&src, &file.join("below")).unwrap_err();
        assert!(blocked.to_string().starts_with("creating "));
        std::os::unix::fs::symlink(dir.path().join("gone"), src.join("dangling")).unwrap();
        let dangling = copy_dir_all(&src, &dir.path().join("b")).unwrap_err();
        assert!(dangling.to_string().starts_with("copying "));
    }
}
