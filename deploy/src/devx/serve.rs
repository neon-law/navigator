//! Build/restart the local Axum application and refresh browsers after source changes.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{bail, Context, Result};
use tokio::process::{Child, Command};

type Snapshot = BTreeMap<PathBuf, (SystemTime, u64)>;

fn snapshot(root: &Path) -> Result<(Snapshot, Snapshot)> {
    let mut source = BTreeMap::new();
    let mut assets = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || !matches!(
                    entry.file_name().to_str(),
                    Some("target" | ".git" | ".devx" | ".worktrees" | "node_modules")
                )
        })
    {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path().strip_prefix(root)?.to_path_buf();
        let extension = path.extension().and_then(|value| value.to_str());
        let destination = if path.starts_with("server/public") {
            &mut assets
        } else if matches!(
            extension,
            Some("rs" | "toml" | "lock" | "yaml" | "yml" | "md" | "surql")
        ) {
            &mut source
        } else {
            continue;
        };
        let metadata = entry.metadata()?;
        destination.insert(path, (metadata.modified()?, metadata.len()));
    }
    Ok((source, assets))
}

async fn build(root: &Path) -> Result<bool> {
    Ok(Command::new("cargo")
        .current_dir(root)
        .args(["build", "-q", "-p", "neon"])
        .kill_on_drop(true)
        .status()
        .await
        .context("building neon")?
        .success())
}

async fn start(root: &Path, url: &str) -> Result<Child> {
    let target = std::env::var_os("CARGO_TARGET_DIR").unwrap_or(root.join("target").into());
    let target = PathBuf::from(target);
    let binary = target
        .join("debug")
        .join(format!("neon{}", std::env::consts::EXE_SUFFIX));
    // First launch may include host executable verification before main starts.
    launch(&binary, root, url, 600).await
}

/// Spawn `binary` from `root` and wait until it answers `url`'s readiness probe, sent once a second up to
/// `probes` times.
async fn launch(binary: &Path, root: &Path, url: &str, probes: u32) -> Result<Child> {
    let mut child = Command::new(binary)
        .current_dir(root)
        .env("NAVIGATOR_DEV_RELOAD", "1")
        .kill_on_drop(true)
        .spawn()
        .context("starting neon")?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    for _ in 0..probes {
        if let Some(status) = child.try_wait()? {
            bail!("neon exited during startup: {status}");
        }
        if client
            .get(format!("{url}/app/readyz"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            revision(root)?;
            return Ok(child);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    bail!("neon did not become ready at {url}")
}

fn revision(root: &Path) -> Result<()> {
    let value = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    std::fs::write(root.join(".devx/revision"), value.to_string())?;
    Ok(())
}

/// Best effort: a host without a desktop opener still has the printed URL.
fn open_url(url: &str) {
    let opener = ["xdg-open", "open"][usize::from(cfg!(target_os = "macos"))];
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

async fn watch(root: &Path, url: &str, open_browser: bool) -> Result<()> {
    if !build(root).await? {
        bail!("initial neon build failed");
    }
    let mut current = snapshot(root)?;
    let mut server = start(root, url).await?;
    eprintln!(
        "Preview: {url} — watching Rust, catalogs, and static assets. Ctrl-C stops the server."
    );
    if open_browser {
        open_url(url);
    }
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Some(status) = server.try_wait()? {
            bail!("neon exited: {status}");
        }
        let changed = snapshot(root)?;
        if changed == current {
            continue;
        }
        // Wait for a quiet interval so an editor's multi-file save builds once.
        tokio::time::sleep(Duration::from_millis(350)).await;
        let changed = snapshot(root)?;
        if changed.0 == current.0 {
            revision(root)?;
        } else if build(root).await? {
            server
                .kill()
                .await
                .context("stopping the previous preview")?;
            server = start(root, url).await?;
        } else {
            eprintln!("Build failed; the previous preview remains available. Save a fix to retry.");
        }
        // A save during compilation remains visible on the next iteration.
        current = changed;
    }
}

pub(super) fn run() -> Result<()> {
    run_opening(false)
}

/// [`run`], opening the default browser at the site once it first answers.
pub(super) fn run_opening(open_browser: bool) -> Result<()> {
    serve_checkout(&super::orchestrate::workspace_root()?, open_browser)
}

fn serve_checkout(root: &Path, open_browser: bool) -> Result<()> {
    if !root.join(".devx/env").is_file() {
        bail!("Start this worktree with hudson dev worktree-env up first.");
    }
    dotenvy::from_path(root.join(".devx/env")).context("loading the worktree environment")?;
    if std::env::var("NAVIGATOR_ENVIRONMENT").as_deref() != Ok("dev") {
        bail!("dev serve requires NAVIGATOR_ENVIRONMENT=dev");
    }
    let url = preview_url(
        std::env::var("NAV_BASE_URL").ok(),
        std::env::var("PORT").ok(),
    )?;
    tokio::runtime::Runtime::new()?.block_on(async {
        tokio::select! {
            result = watch(root, &url, open_browser) => result,
            () = portal::hosting::shutdown_signal() => Ok(()),
        }
    })
}

/// The loopback origin the preview answers on: `NAV_BASE_URL`, else `PORT` on localhost.
fn preview_url(base: Option<String>, port: Option<String>) -> Result<String> {
    let url = base.unwrap_or_else(|| {
        format!(
            "http://localhost:{}",
            port.unwrap_or_else(|| "3001".to_string())
        )
    });
    let parsed = reqwest::Url::parse(&url)?;
    if !matches!(parsed.host_str(), Some("localhost" | "127.0.0.1")) {
        bail!("dev serve requires a loopback NAV_BASE_URL");
    }
    Ok(url.trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("fake-neon");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn a_server_that_exits_during_startup_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(dir.path(), "exit 3");
        let error = launch(&binary, dir.path(), "http://127.0.0.1:9", 600)
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("neon exited during startup"),
            "{error:#}"
        );
        let error = launch(
            &dir.path().join("absent"),
            dir.path(),
            "http://127.0.0.1:9",
            600,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "starting neon");
    }

    #[tokio::test]
    async fn a_server_that_never_answers_is_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(dir.path(), "exec sleep 30");
        let unready = wiremock::MockServer::start().await;
        let error = launch(&binary, dir.path(), &unready.uri(), 1)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("neon did not become ready at {}", unready.uri())
        );
    }

    #[tokio::test]
    async fn a_ready_server_is_kept_and_stamps_a_revision() {
        use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
        let ready = MockServer::start().await;
        Mock::given(matchers::path("/app/readyz"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&ready)
            .await;
        Mock::given(matchers::path("/app/readyz"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&ready)
            .await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".devx")).unwrap();
        let binary = script(dir.path(), "exec sleep 30");
        let mut child = launch(&binary, dir.path(), &ready.uri(), 600)
            .await
            .unwrap();
        assert!(
            child.try_wait().unwrap().is_none(),
            "the server keeps running"
        );
        child.kill().await.unwrap();
        assert!(dir.path().join(".devx/revision").is_file());
    }

    #[tokio::test]
    async fn a_failed_first_build_stops_the_preview_before_it_starts() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!build(dir.path()).await.unwrap(), "no workspace to build");
        let error = watch(dir.path(), "http://127.0.0.1:9", false)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "initial neon build failed");
        assert!(!dir.path().join(".devx").exists(), "nothing started");
    }

    #[test]
    fn the_preview_only_answers_on_a_loopback_origin() {
        assert_eq!(preview_url(None, None).unwrap(), "http://localhost:3001");
        assert_eq!(
            preview_url(None, Some("3107".to_owned())).unwrap(),
            "http://localhost:3107"
        );
        assert_eq!(
            preview_url(
                Some("http://127.0.0.1:3004/".to_owned()),
                Some("9".to_owned())
            )
            .unwrap(),
            "http://127.0.0.1:3004"
        );
        assert_eq!(
            preview_url(Some("https://www.example.com".to_owned()), None)
                .unwrap_err()
                .to_string(),
            "dev serve requires a loopback NAV_BASE_URL"
        );
        assert!(preview_url(Some("localhost".to_owned()), None).is_err());
    }

    #[test]
    fn each_revision_stamp_is_newer_so_open_browsers_reload() {
        let dir = tempfile::tempdir().unwrap();
        assert!(revision(dir.path()).is_err(), "no worktree environment");
        std::fs::create_dir(dir.path().join(".devx")).unwrap();
        let stamp = || -> u128 {
            revision(dir.path()).unwrap();
            std::fs::read_to_string(dir.path().join(".devx/revision"))
                .unwrap()
                .parse()
                .unwrap()
        };
        let first = stamp();
        std::thread::sleep(Duration::from_millis(2));
        assert!(stamp() > first);
    }

    #[test]
    fn snapshots_separate_assets_and_detect_deletes_without_watching_build_outputs() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["neon/src", "server/public/css", "target/debug", ".devx"] {
            std::fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        for path in [
            "neon/src/main.rs",
            "server/public/css/home.css",
            "target/debug/output.rs",
            ".devx/revision",
        ] {
            std::fs::write(dir.path().join(path), "fixture").unwrap();
        }
        let (source, assets) = snapshot(dir.path()).unwrap();
        assert_eq!(source.len(), 1);
        assert_eq!(assets.len(), 1);
        std::fs::remove_file(dir.path().join("neon/src/main.rs")).unwrap();
        assert!(snapshot(dir.path()).unwrap().0.is_empty());
    }

    #[test]
    fn snapshots_count_catalogs_and_public_assets_and_skip_tooling_trees() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "navigator.yaml",
            "config.yml",
            "README.md",
            "store/schema.surql",
            "notes/ignore.txt",
            "server/public/app.js",
            "server/public/logo",
            "server/public/home.rs",
            "target/debug/lib.rs",
            ".git/config",
            ".worktrees/a/lib.rs",
            "node_modules/pkg/index.js",
            ".devx/env",
        ] {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "x").unwrap();
        }
        let (source, assets) = snapshot(dir.path()).unwrap();
        let names = |map: &Snapshot| -> Vec<String> {
            map.keys()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names(&source),
            [
                "Cargo.lock",
                "Cargo.toml",
                "README.md",
                "config.yml",
                "navigator.yaml",
                "store/schema.surql",
            ]
        );
        assert_eq!(
            names(&assets),
            [
                "server/public/app.js",
                "server/public/home.rs",
                "server/public/logo",
            ]
        );
    }

    #[test]
    fn a_longer_source_file_changes_the_snapshot_and_a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("neon")).unwrap();
        let file = dir.path().join("neon/lib.rs");
        std::fs::write(&file, "a").unwrap();
        let first = snapshot(dir.path()).unwrap().0;
        std::fs::write(&file, "abcd").unwrap();
        let second = snapshot(dir.path()).unwrap().0;
        assert_eq!(first.get(Path::new("neon/lib.rs")).unwrap().1, 1);
        assert_eq!(second.get(Path::new("neon/lib.rs")).unwrap().1, 4);
        let missing = dir.path().join("absent");
        let error = snapshot(&missing).unwrap_err();
        assert!(format!("{error:#}").contains("absent"), "{error:#}");
    }

    #[test]
    fn the_preview_trims_one_trailing_slash_and_rejects_a_non_loopback_host() {
        assert_eq!(
            preview_url(Some("http://localhost:3001/".to_owned()), None).unwrap(),
            "http://localhost:3001"
        );
        assert_eq!(
            preview_url(Some("http://127.0.0.1:9/app/".to_owned()), None).unwrap(),
            "http://127.0.0.1:9/app"
        );
        for base in ["http://[::1]:3001/", "http://0.0.0.0:3001", "not a url", ""] {
            assert!(preview_url(Some(base.to_owned()), None).is_err(), "{base}");
        }
    }

    #[test]
    fn a_revision_stamp_needs_a_directory_and_serve_stops_without_a_worktree_env() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".devx"), "not a directory").unwrap();
        assert!(revision(dir.path()).is_err());

        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        std::fs::create_dir(dir.path().join("k8s")).unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let message = run().unwrap_err().to_string();
        assert!(message.contains("hudson dev worktree-env up"), "{message}");
        let message = run_opening(true).unwrap_err().to_string();
        assert!(message.contains("hudson dev worktree-env up"), "{message}");
    }

    async fn eventually(what: &str, done: &dyn Fn() -> bool) {
        let waiting = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let finished = tokio::time::timeout(Duration::from_secs(30), waiting).await;
        assert!(finished.is_ok(), "timed out waiting until {what}");
    }

    fn lines(path: &Path) -> usize {
        std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
    }

    /// The whole watch loop against stand-ins on `PATH`: `cargo` records each
    /// build and fails while `broken` exists, the built `neon` records its pid
    /// and idles, and a loopback server answers the readiness probe.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_watcher_reloads_assets_restarts_on_source_and_keeps_serving_a_broken_build() {
        use std::os::unix::fs::PermissionsExt as _;
        use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
        let ready = MockServer::start().await;
        Mock::given(matchers::path("/app/readyz"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&ready)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("checkout");
        let bin = dir.path().join("bin");
        let target = dir.path().join("built");
        for path in [
            root.join(".devx"),
            root.join("neon/src"),
            root.join("server/public"),
            bin.clone(),
            target.join("debug"),
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let d = dir.path().display().to_string();
        for (path, body) in [
            (
                bin.join("cargo"),
                format!("echo build >> '{d}/builds'\n[ ! -f '{d}/broken' ]\n"),
            ),
            (bin.join("open"), format!("echo \"$1\" >> '{d}/opened'\n")),
            (
                bin.join("xdg-open"),
                format!("echo \"$1\" >> '{d}/opened'\n"),
            ),
            (
                target.join("debug").join("neon"),
                format!("echo $$ >> '{d}/pids'\nexec sleep 60\n"),
            ),
        ] {
            std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let source = root.join("neon/src/main.rs");
        let asset = root.join("server/public/site.css");
        std::fs::write(&source, "a").unwrap();
        std::fs::write(&asset, "a").unwrap();
        let previous = crate::test_env::RestoreEnv::of(["PATH", "CARGO_TARGET_DIR"]);
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.display()));
        std::env::set_var("CARGO_TARGET_DIR", &target);

        let builds = dir.path().join("builds");
        let pids = dir.path().join("pids");
        let opened = dir.path().join("opened");
        let stamp = root.join(".devx/revision");
        let revision_now = || std::fs::read_to_string(&stamp).unwrap_or_default();
        let url = ready.uri();
        let watching = tokio::spawn({
            let (root, url) = (root.clone(), url.clone());
            async move { watch(&root, &url, true).await }
        });
        eventually("the browser opens on the ready preview", &|| {
            lines(&opened) == 1 && !revision_now().is_empty()
        })
        .await;
        assert_eq!(std::fs::read_to_string(&opened).unwrap().trim(), url);

        let first = revision_now();
        std::fs::write(&asset, "a longer stylesheet").unwrap();
        eventually("an asset change stamps a new revision", &|| {
            let now = revision_now();
            !now.is_empty() && now != first
        })
        .await;
        assert_eq!(
            (lines(&builds), lines(&pids)),
            (1, 1),
            "no rebuild for an asset"
        );

        let second = revision_now();
        std::fs::write(&source, "a longer source file").unwrap();
        eventually("a source change rebuilds and restarts", &|| {
            let now = revision_now();
            lines(&builds) == 2 && lines(&pids) == 2 && !now.is_empty() && now != second
        })
        .await;

        std::fs::write(dir.path().join("broken"), "").unwrap();
        std::fs::write(&source, "a source file that no longer builds").unwrap();
        eventually("the broken build is attempted", &|| lines(&builds) == 3).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(lines(&pids), 2, "the previous preview keeps serving");
        assert!(!watching.is_finished());

        let serving = std::fs::read_to_string(&pids).unwrap();
        let serving = serving.lines().last().unwrap().to_owned();
        assert!(std::process::Command::new("sh")
            .args(["-c", &format!("kill {serving}")])
            .status()
            .unwrap()
            .success());
        let error = watching.await.unwrap().unwrap_err();
        drop(previous);
        assert!(error.to_string().starts_with("neon exited:"), "{error}");
    }

    /// The preview runs only from a checkout whose own environment says it is
    /// a development tier on a loopback address.
    #[test]
    fn a_checkout_serves_only_its_own_loopback_development_environment() {
        let dir = tempfile::tempdir().unwrap();
        let serve = |environment: &str| {
            for key in ["NAVIGATOR_ENVIRONMENT", "NAV_BASE_URL", "PORT"] {
                std::env::remove_var(key);
            }
            std::fs::create_dir_all(dir.path().join(".devx")).unwrap();
            std::fs::write(dir.path().join(".devx/env"), environment).unwrap();
            serve_checkout(dir.path(), false).unwrap_err().to_string()
        };
        let absent = serve_checkout(&dir.path().join("absent"), false).unwrap_err();
        assert!(absent.to_string().contains("worktree-env up first"));
        assert_eq!(
            serve("NAVIGATOR_ENVIRONMENT=staging\n"),
            "dev serve requires NAVIGATOR_ENVIRONMENT=dev"
        );
        assert_eq!(
            serve("NAVIGATOR_ENVIRONMENT=dev\nNAV_BASE_URL=https://www.example.test\n"),
            "dev serve requires a loopback NAV_BASE_URL"
        );
        assert_eq!(
            serve("NAVIGATOR_ENVIRONMENT=dev\nPORT=9\n"),
            "initial neon build failed",
            "an admitted checkout is built, and this one holds no workspace"
        );
    }
}
