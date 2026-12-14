//! Synchronize active Project checkouts and watch their document revisions.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::document_sync::{
    ensure_document_path_is_safe, ensure_pull_target_is_safe, pull_target,
    raw_document_is_git_ignored, read_manifest, read_pointer,
};
use crate::remote::{self, DocumentClient};

const INTERVAL: Duration = Duration::from_secs(30);
const NAVIGATOR_SOURCE: &str = "https://github.com/neon-law/navigator.git";

#[derive(Deserialize)]
struct Project {
    #[serde(default)]
    id: uuid::Uuid,
    code: String,
    status: String,
    repository_url: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckoutState {
    Present,
    Missing,
    NeedsAttention,
    Retained,
}

#[derive(Serialize)]
struct CheckoutPreview {
    code: String,
    checkout: CheckoutState,
    source_repository_configured: bool,
}

/// Report the checkout state of the signed-in person's active Projects.
async fn run_preview(host: &str, dir: &Path, verbose: bool) -> ExitCode {
    match preview(host, dir, verbose).await {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn preview(host: &str, dir: &Path, verbose: bool) -> Result<String> {
    if dir.is_dir() {
        let workspace = Box::pin(super::workspace_skills::sync(dir, host, true)).await?;
        print_workspace(&workspace, true, verbose);
    }
    let (base, token) = remote::resolve(Some(host))?;
    let projects = visible_projects(&base, &token).await?;
    serde_json::to_string(&checkout_preview(dir, &base, projects)?)
        .context("serialize checkout preview")
}

fn checkout_preview(
    dir: &Path,
    host: &str,
    projects: Vec<Project>,
) -> Result<Vec<CheckoutPreview>> {
    match std::fs::symlink_metadata(dir) {
        Ok(metadata) => ensure!(metadata.is_dir(), "checkout root is not a directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect checkout root"),
    }
    let mut report = Vec::new();
    for project in projects {
        let root = dir.join(&project.code);
        let valid_code = model::workspace::is_valid_slug(&project.code);
        let checkout = match project.status.as_str() {
            "open" | "pitch" if !valid_code => CheckoutState::NeedsAttention,
            "open" | "pitch" => match std::fs::symlink_metadata(&root) {
                Ok(metadata)
                    if metadata.is_dir()
                        && std::fs::symlink_metadata(root.join(".jj"))
                            .is_ok_and(|entry| entry.is_dir())
                        && manifest_matches(&root, host, &project.code) =>
                {
                    CheckoutState::Present
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    CheckoutState::Missing
                }
                _ => CheckoutState::NeedsAttention,
            },
            "closed" if valid_code && retained_checkout(&root, host, &project.code) => {
                CheckoutState::Retained
            }
            _ => continue,
        };
        report.push(CheckoutPreview {
            code: project.code,
            checkout,
            source_repository_configured: project
                .repository_url
                .as_deref()
                .is_some_and(|url| !url.is_empty()),
        });
    }
    report.sort_by(|a, b| a.code.cmp(&b.code));
    Ok(report)
}

fn manifest_matches(root: &Path, host: &str, code: &str) -> bool {
    std::fs::symlink_metadata(root.join("navigator.yaml")).is_ok_and(|entry| entry.is_file())
        && read_manifest(root).is_ok_and(|(name, declared_host)| {
            name == code
                && declared_host.is_none_or(|value| crate::credentials::base_url(&value) == host)
        })
}

fn retained_checkout(root: &Path, host: &str, code: &str) -> bool {
    std::fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir())
        && manifest_matches(root, host, code)
}

pub(crate) async fn run_source_sync(dir: Option<&Path>, dry_run: bool) -> ExitCode {
    let result = async {
        let dir = super::workspace_root::selected(dir)?;
        if dry_run {
            println!(
                "Navigator source checkout: {}",
                dir.join("Navigator").display()
            );
            return Ok(());
        }
        sync_navigator_source(&dir, NAVIGATOR_SOURCE).await
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator sync: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn sync_navigator_source(dir: &Path, source: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    ensure!(
        std::fs::symlink_metadata(dir)?.is_dir(),
        "workspace is not a directory"
    );
    let dir = dir.canonicalize()?;
    let root = dir.join("Navigator");
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let staging = stage_checkout(&dir, source).await?;
            let checkout = staging.path().join("checkout");
            verified_navigator_source(&checkout, source).await?;
            std::fs::rename(checkout, root).context("publish Navigator source checkout")?;
            println!("Cloned Navigator source");
            return Ok(());
        }
        Ok(metadata) => ensure!(
            metadata.is_dir(),
            "Navigator source path is not a directory"
        ),
        Err(error) => return Err(error).context("inspect Navigator source path"),
    }
    let origin = verified_navigator_source(&root, source).await?;
    refresh_release_checkout(&root, &origin, "main").await
}

async fn verified_navigator_source(root: &Path, source: &str) -> Result<String> {
    ensure!(
        std::fs::symlink_metadata(root.join("navigator.yaml"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "Navigator source path is occupied by a Project"
    );
    let metadata =
        std::fs::symlink_metadata(root.join(".git")).context("inspect source Git metadata")?;
    ensure!(!metadata.is_symlink(), "source Git metadata is a symlink");
    ensure!(
        !std::fs::symlink_metadata(root.join(".jj")).is_ok_and(|entry| entry.is_symlink()),
        "source Jujutsu metadata is a symlink"
    );
    let top = command(root, "git", &["rev-parse", "--show-toplevel"]).await?;
    ensure!(
        Path::new(top.trim()) == root,
        "Navigator source path is not a checkout root"
    );
    let origin = command(root, "git", &["remote", "get-url", "origin"]).await?;
    let origin = origin.trim();
    let canonical_alias = "https://github.com/neon-law/Navigator.git";
    ensure!(
        same_repository(origin, source)
            || (source == NAVIGATOR_SOURCE && same_repository(origin, canonical_alias)),
        "checkout origin differs from the Navigator source repository"
    );
    Ok(origin.to_owned())
}

/// Synchronize participating active Projects once, keeping document hydration separate.
pub async fn run_sync(host: &str, dir: Option<&Path>, dry_run: bool, verbose: bool) -> ExitCode {
    let dir = match super::workspace_root::selected(dir) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = super::workspace_sessions::check(&dir, Some(host), dry_run).await {
        eprintln!("navigator sync: {error:#}");
        return if dry_run {
            ExitCode::from(2)
        } else {
            ExitCode::FAILURE
        };
    }
    if dry_run {
        return run_preview(host, &dir, verbose).await;
    }
    match sync_once(host, None, &dir, verbose, None).await {
        Ok(issues) if issues.is_empty() => ExitCode::SUCCESS,
        Ok(issues) => {
            for (project, error) in issues {
                eprintln!("navigator sync: Project {project}: {error}");
            }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("navigator sync: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Finish opening a matter with its local checkout; retries use `navigator sync`.
pub async fn sync_project(host: Option<&str>, code: &str, root: Option<&Path>) -> Result<()> {
    let (base, _) = remote::resolve(host)?;
    let dir = super::workspace_root::selected(root)?;
    sync_once(&base, Some(code), &dir, false, None)
        .await
        .and_then(|issues| {
            if let Some(issue) = issues.get(code) {
                bail!("{issue}");
            }
            Ok(())
        })
        .context(
            "Project is open, but checkout setup is incomplete; retry navigator sync --host <host>",
        )
}

pub(super) async fn sync_release_checkouts(
    host: &str,
    root: &Path,
    selected: &std::collections::BTreeSet<String>,
) -> Result<std::collections::BTreeMap<String, String>> {
    sync_once(host, None, root, false, Some(selected)).await
}

async fn sync_once(
    host: &str,
    code: Option<&str>,
    root: &Path,
    verbose: bool,
    selected: Option<&std::collections::BTreeSet<String>>,
) -> Result<std::collections::BTreeMap<String, String>> {
    std::fs::create_dir_all(root)?;
    ensure!(
        !std::fs::symlink_metadata(root)?.is_symlink(),
        "checkout root is a symlink"
    );
    let dir = root.canonicalize()?;
    let (base, token) = remote::resolve(Some(host))?;
    let projects = visible_projects(&base, &token).await?;
    let mut issues = std::collections::BTreeMap::new();
    let mut matched = false;
    for project in projects {
        if selected.is_some_and(|codes| !codes.contains(&project.code)) {
            continue;
        }
        if !matches!(project.status.as_str(), "open" | "pitch") {
            if selected.is_none()
                && project.status == "closed"
                && model::workspace::is_valid_slug(&project.code)
                && retained_checkout(&dir.join(&project.code), &base, &project.code)
            {
                eprintln!("Closed Project checkout retained: {}", project.code);
            }
            continue;
        }
        if code.is_some_and(|code| code != project.code) {
            continue;
        }
        matched = true;
        if let Err(error) = sync_checkout(&dir, &project, &base, &token, selected.is_some()).await {
            issues.insert(project.code, format!("{error:#}"));
        }
    }
    ensure!(
        code.is_none() || matched,
        "opened Project is absent from the active participation inventory"
    );
    if selected.is_none() {
        let workspace = Box::pin(super::workspace_skills::sync(&dir, host, false)).await?;
        print_workspace(&workspace, false, verbose);
    }
    Ok(issues)
}

fn print_workspace(workspace: &super::workspace_skills::Report, dry_run: bool, verbose: bool) {
    if verbose {
        workspace.print(dry_run);
        return;
    }
    workspace.print_moves(dry_run);
    if !workspace.changes.is_empty() || !workspace.missing.is_empty() {
        let action = if dry_run { "planned" } else { "applied" };
        eprintln!(
            "Workspace changes {action}: {}; needs attention: {}",
            workspace.changes.len(),
            workspace.missing.len()
        );
    }
    for missing in &workspace.missing {
        eprintln!("Workspace needs attention: {missing}");
    }
}

/// Keep polling until Ctrl-C. An unavailable Project does not stop the others.
pub async fn run(dir: Option<&Path>, host: Option<&str>, checkouts_only: bool) -> ExitCode {
    let dir = match super::workspace_root::selected(dir) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };
    match watch(&dir, host, checkouts_only).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn watch(dir: &Path, host: Option<&str>, checkouts_only: bool) -> Result<()> {
    remote::resolve(host)?;
    command(Path::new("."), "jj", &["--version"]).await?;
    std::fs::create_dir_all(dir).context("create Project watch directory")?;
    ensure!(
        !std::fs::symlink_metadata(dir)?.is_symlink(),
        "checkout root is a symlink"
    );
    let dir = dir
        .canonicalize()
        .context("resolve Project watch directory")?;
    let mut copies = HashMap::new();
    println!(
        "Watching {} every 30 seconds. Press Ctrl-C to stop.",
        dir.display()
    );
    let mut interval = tokio::time::interval(INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    tokio::select! {
        signal = tokio::signal::ctrl_c() => signal.context("listen for Ctrl-C"),
        () = async {
            loop {
                interval.tick().await;
                if let Err(error) = poll(&dir, host, &mut copies, checkouts_only).await {
                    eprintln!("navigator: {error:#}");
                }
            }
        } => Ok(()),
    }
}

async fn poll(
    dir: &Path,
    host: Option<&str>,
    copies: &mut HashMap<PathBuf, String>,
    checkouts_only: bool,
) -> Result<()> {
    let (base, token) = remote::resolve(host)?;
    let projects = visible_projects(&base, &token).await?;
    for project in projects
        .into_iter()
        .filter(|project| matches!(project.status.as_str(), "open" | "pitch"))
    {
        let result = if checkouts_only {
            sync_checkout(dir, &project, &base, &token, false).await
        } else {
            update(dir, &project, &base, &token, copies).await
        };
        if let Err(error) = result {
            eprintln!("navigator: Project {}: {error:#}", project.code);
        }
    }
    Ok(())
}

async fn visible_projects(base: &str, token: &str) -> Result<Vec<Project>> {
    let client = remote::authenticated_client_builder(base)?
        .timeout(INTERVAL)
        .build()?;
    let body = remote::fetch_project_list(&client, base, token).await?;
    serde_json::from_str(&body).context("read visible Projects")
}

async fn update(
    dir: &Path,
    project: &Project,
    base: &str,
    token: &str,
    copies: &mut HashMap<PathBuf, String>,
) -> Result<()> {
    sync_checkout(dir, project, base, token, false).await?;
    let root = dir.join(&project.code);
    let code = &project.code;
    let client = DocumentClient::with_credential(base.to_owned(), token.to_owned(), code).await?;
    let blobs = root.join("blobs");
    ensure!(
        !std::fs::symlink_metadata(&blobs).is_ok_and(|metadata| metadata.is_symlink()),
        "refusing a symlinked blobs directory"
    );
    for pointer in crate::document_read::discover_pointers(&root)? {
        if let Err(error) = hydrate(&root, &pointer, &client, copies).await {
            eprintln!(
                "navigator: Project {code}, {}: {error:#}",
                pointer.display()
            );
        }
    }
    Ok(())
}

async fn sync_checkout(
    dir: &Path,
    project: &Project,
    base: &str,
    token: &str,
    release: bool,
) -> Result<()> {
    ensure!(
        model::workspace::is_valid_slug(&project.code),
        "invalid Project code"
    );
    let url = project
        .repository_url
        .as_deref()
        .context("no repository URL is visible")?;
    ensure!(
        url.starts_with("https://") || url.starts_with("ssh://") || url.starts_with("git@"),
        "unsupported repository transport"
    );
    let response = remote::authenticated_client_builder(base)?
        .timeout(INTERVAL)
        .build()?
        .get(format!("{base}/app/api/projects/{}", project.id))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    let status: serde_json::Value = response.json().await?;
    ensure!(
        status["repository_remotes"]["origin"].as_str() == Some(url),
        "repository inventory changed; retry sync"
    );
    let remotes = if super::lifecycle::github_origin(dir, url).await.is_some() {
        checkout_mirror(&status["repository_remotes"], url)?
    } else {
        FetchRemotes::Origin
    };
    if release {
        let root = dir.join(&project.code);
        if root.join(".git").exists() {
            let mirror = match remotes {
                FetchRemotes::Verified(mirror) => Some(mirror),
                _ => None,
            };
            verify_release_remotes(&root, url, mirror, false)?;
        }
    }
    update_checkout(dir, project, url, remotes, base).await?;
    if !release {
        let checkout = dir.join(&project.code);
        if let Err(error) =
            crate::mail::provider_settings::sync_project_route(&checkout, base, token, project.id)
                .await
        {
            eprintln!("navigator: Project {} mail route: {error:#}", project.code);
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum FetchRemotes<'a> {
    Origin,
    MirrorUnavailable,
    Verified(&'a str),
}

fn checkout_mirror<'a>(remotes: &'a serde_json::Value, origin: &str) -> Result<FetchRemotes<'a>> {
    match remotes["forgejo_status"].as_str() {
        Some("verified") => Ok(FetchRemotes::Verified(
            remotes["forgejo"]
                .as_str()
                .filter(|url| !url.is_empty() && *url != origin)
                .context("verified Forgejo mirror has no distinct URL; retry sync")?,
        )),
        Some(status @ ("not_authorized" | "missing" | "unavailable" | "not_configured")) => {
            eprintln!("Forgejo mirror is {status}. Fetching from origin only.");
            if let Some(detail) = super::mirror_repair::issue_detail(&remotes["forgejo_issue"]) {
                eprintln!("{detail}");
            }
            Ok(FetchRemotes::MirrorUnavailable)
        }
        _ => bail!("unrecognized Forgejo mirror status; check the Navigator host and CLI versions"),
    }
}

async fn update_checkout(
    dir: &Path,
    project: &Project,
    url: &str,
    remotes: FetchRemotes<'_>,
    base: &str,
) -> Result<()> {
    let root = dir.join(&project.code);
    ensure_checkout_exists(dir, project, url, base).await?;
    ensure!(
        root.canonicalize()? == root,
        "refusing a Project directory outside its assigned path"
    );
    ensure_document_path_is_safe(&root, &root.join("navigator.yaml"), false, true)?;
    let (code, manifest_host) = read_manifest(&root)?;
    ensure!(
        manifest_host.is_none_or(|host| crate::credentials::base_url(&host) == base),
        "local manifest names a different Navigator host"
    );
    ensure!(
        code == project.code,
        "local manifest names a different Project"
    );
    ensure!(
        !std::fs::symlink_metadata(root.join(".git"))?.is_symlink(),
        "Git metadata is a symlink"
    );
    let git_root = command(&root, "git", &["rev-parse", "--show-toplevel"]).await?;
    ensure!(
        Path::new(git_root.trim()).canonicalize()? == root,
        "Project folder is not a Git checkout"
    );
    let origin = ensure_origin(&root, url).await?;
    ensure!(
        same_repository(origin.trim(), url),
        "local origin differs from the Project repository"
    );
    prepare_jj(&root).await?;
    let previous_main = checkout_commit(&root, "present(main@origin)").await?;
    // Fetch only the remotes the live Project inventory verified. An existing
    // checkout may retain an earlier mirror or a contributor's personal fork.
    let mut fetch = vec![
        "--ignore-working-copy",
        "--config",
        "git.abandon-unreachable-commits=false",
        "git",
        "fetch",
        "--remote",
        "origin",
    ];
    match remotes {
        FetchRemotes::Verified(mirror) => {
            configure_mirror(&root, url, mirror).await?;
            fetch.extend(["--remote", "forgejo"]);
        }
        FetchRemotes::Origin => {
            check_push_destinations(&root, &[url])?;
        }
        FetchRemotes::MirrorUnavailable => {
            let mirror =
                git_output(&root, &["config", "--local", "--get", "remote.forgejo.url"]).await?;
            ensure!(
                mirror.status.success() || mirror.status.code() == Some(1),
                "could not inspect the existing Forgejo remote"
            );
            let local = String::from_utf8(mirror.stdout)?;
            let urls = check_push_destinations(&root, &[url, local.trim()])?;
            if urls.lines().any(|push| push != url) {
                eprintln!(
                    "The checkout still has a secondary push destination. Verify it before pushing."
                );
            }
        }
    }
    command(&root, "jj", &fetch).await?;
    advance_clean_checkout(&root, &project.code, &previous_main).await
}

/// Refresh only the verified source and preserve local user revisions.
pub(super) async fn refresh_release_checkout(
    root: &Path,
    source: &str,
    branch: &str,
) -> Result<()> {
    ensure!(
        same_repository(
            command(root, "git", &["remote", "get-url", "origin"])
                .await?
                .trim(),
            source,
        ),
        "checkout origin differs from the verified release source"
    );
    if root.join(".jj").is_dir() && branch == "main" {
        let previous = checkout_commit(root, "present(main@origin)").await?;
        command(
            root,
            "jj",
            &[
                "--ignore-working-copy",
                "git",
                "fetch",
                "--remote",
                "origin",
            ],
        )
        .await?;
        return advance_clean_checkout(root, branch, &previous).await;
    }
    ensure!(
        git_working_copy_clean(root).await?,
        "local changes were preserved"
    );
    ensure!(
        command(root, "git", &["branch", "--show-current"])
            .await?
            .trim()
            == branch,
        "the local default branch is not checked out"
    );
    let reference = format!("refs/heads/{branch}");
    command(
        root,
        "git",
        &["fetch", "--no-tags", "--", source, &reference],
    )
    .await?;
    command(root, "git", &["merge", "--ff-only", "FETCH_HEAD"]).await?;
    Ok(())
}

pub(super) async fn checkout_commit(root: &Path, revision: &str) -> Result<String> {
    let output = command(
        root,
        "jj",
        &[
            "--ignore-working-copy",
            "log",
            "--no-graph",
            "-r",
            revision,
            "-T",
            r#"commit_id ++ "
""#,
        ],
    )
    .await?;
    Ok(output.trim().to_owned())
}

async fn advance_clean_checkout(root: &Path, code: &str, previous_main: &str) -> Result<()> {
    let main = checkout_commit(root, "present(main@origin)").await?;
    let parent = checkout_commit(root, "parents(@)").await?;
    if main == parent {
        return Ok(());
    }
    if main.is_empty() {
        eprintln!("Skipped {code}: origin has no main bookmark");
        return Ok(());
    }
    let clean = git_working_copy_clean(root).await?;
    if clean
        && !previous_main.is_empty()
        && parent == previous_main
        && git_output(root, &["merge-base", "--is-ancestor", previous_main, &main])
            .await?
            .status
            .success()
    {
        let source = format!(
            r#"@ & empty() & ~conflicts() & children({previous_main}) & heads(@::) & ~bookmarks() & ~tags() & description(exact:"")"#
        );
        if !checkout_commit(root, &source).await?.is_empty() {
            // Re-evaluate the selection after jj snapshots the working copy,
            // so an edit between the Git status check and rebase is retained.
            command(root, "jj", &["rebase", "-r", &source, "--onto", &main]).await?;
            if checkout_commit(root, "parents(@)").await? == main {
                eprintln!("Updated {code}");
                return Ok(());
            }
        }
    }
    let behind = checkout_commit(root, "main@origin ~ ::parents(@)").await?;
    eprintln!(
        "Skipped {code}: kept local checkout, behind by {}",
        behind.lines().count()
    );
    Ok(())
}

async fn git_working_copy_clean(root: &Path) -> Result<bool> {
    Ok(command(
        root,
        "git",
        &["--no-optional-locks", "status", "--porcelain"],
    )
    .await?
    .trim()
    .is_empty())
}

async fn prepare_jj(root: &Path) -> Result<()> {
    let needs_jj = match std::fs::symlink_metadata(root.join(".jj")) {
        Ok(metadata) => {
            ensure!(metadata.is_dir(), "jj metadata is not a directory");
            false
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => return Err(error).context("inspect jj metadata"),
    };
    if needs_jj {
        ensure!(
            git_working_copy_clean(root).await?,
            "checkout has local work; skipped"
        );
        command(root, "jj", &["git", "init", "--colocate"]).await?;
    }

    Ok(())
}

async fn ensure_checkout_exists(
    dir: &Path,
    project: &Project,
    url: &str,
    base: &str,
) -> Result<()> {
    let root = dir.join(&project.code);
    if matches!(std::fs::symlink_metadata(&root), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        let staging = stage_checkout(dir, url).await?;
        let checkout = staging.path().join("checkout");
        let (code, manifest_host) = read_manifest(&checkout)?;
        ensure!(
            manifest_host.is_none_or(|host| crate::credentials::base_url(&host) == base),
            "cloned manifest names a different Navigator host"
        );
        ensure!(
            code == project.code,
            "cloned manifest names a different Project"
        );
        std::fs::rename(checkout, &root).context("publish Project checkout")?;
        eprintln!("Cloned {}", project.code);
    }
    Ok(())
}

async fn stage_checkout(dir: &Path, url: &str) -> Result<tempfile::TempDir> {
    let staging = tempfile::tempdir_in(dir)?;
    command(
        staging.path(),
        "jj",
        &[
            "git",
            "clone",
            "--colocate",
            "--branch",
            "main",
            "--",
            url,
            "checkout",
        ],
    )
    .await?;
    Ok(staging)
}

async fn configure_mirror(root: &Path, url: &str, mirror: &str) -> Result<()> {
    let existing = command(root, "git", &["remote"]).await?;
    if existing.lines().any(|name| name == "forgejo") {
        ensure!(
            same_repository(
                command(
                    root,
                    "git",
                    &["config", "--local", "--get", "remote.forgejo.url"]
                )
                .await?
                .trim(),
                mirror,
            ),
            "configured Forgejo remote differs from the Project; skipped"
        );
    } else {
        command(root, "git", &["remote", "add", "forgejo", mirror]).await?;
    }
    let urls = check_push_destinations(root, &[url, mirror])?;
    for destination in [url, mirror] {
        if !urls
            .lines()
            .any(|configured| same_repository(configured, destination))
        {
            command(
                root,
                "git",
                &[
                    "config",
                    "--local",
                    "--add",
                    "remote.origin.pushurl",
                    destination,
                ],
            )
            .await?;
        }
    }
    Ok(())
}

/// Compare known forge coordinates without changing Git's actual destination.
pub(super) fn same_repository(left: &str, right: &str) -> bool {
    left == right
        || repository_identity(left)
            .is_some_and(|identity| repository_identity(right).as_ref() == Some(&identity))
}

fn repository_identity(remote: &str) -> Option<(String, Option<u16>, String)> {
    let ssh;
    let remote = if remote.starts_with("git@") && !remote.contains("://") {
        let (host, path) = remote.split_once(':')?;
        ssh = format!("ssh://{host}/{path}");
        &ssh
    } else {
        remote
    };
    if remote.contains('%')
        || remote
            .split('/')
            .any(|segment| matches!(segment, "." | ".."))
    {
        return None;
    }
    let url = url::Url::parse(remote).ok()?;
    let mut host = url.host_str()?.to_ascii_lowercase();
    let mut port = match url.scheme() {
        "https" => url.port(),
        "ssh" => url.port().filter(|port| *port != 22),
        _ => return None,
    };
    if url.scheme() == "ssh" && host == "ssh.github.com" && port == Some(443) {
        host = "github.com".into();
        port = None;
    }
    if url.query().is_some() || url.fragment().is_some() || url.password().is_some() {
        return None;
    }
    let path = url.path().strip_prefix('/')?.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    model::forgejo_governance::repository_target(path).ok()?;
    if port.is_some() {
        host = format!("{}://{host}", url.scheme());
    }
    Some((host, port, path.to_string()))
}

fn configured_remote_urls(root: &Path, key: &str) -> Result<String> {
    let output = super::lifecycle::git(root, &["config", "--local", "--get-all", key])?;
    ensure!(
        output.status.success() || (output.status.code() == Some(1) && output.stderr.is_empty()),
        "could not read checkout repository URLs"
    );
    Ok(String::from_utf8(output.stdout)?)
}

/// Verify both the configured and effective destinations without running a Git
/// network operation. Git rewrites must stay out of the release path.
pub(super) fn verify_release_remotes(
    dir: &Path,
    primary: &str,
    mirror: Option<&str>,
    allow_mirror_fetch: bool,
) -> Result<()> {
    use super::lifecycle::git_text;

    let fetch = configured_remote_urls(dir, "remote.origin.url")?;
    ensure!(
        !fetch.is_empty()
            && fetch.lines().all(|url| {
                same_repository(url, primary)
                    || (allow_mirror_fetch && mirror.is_some_and(|mirror| same_repository(url, mirror)))
            }),
        "local origin differs from the recorded Project repository; set origin to its URL before retrying"
    );
    let push = configured_remote_urls(dir, "remote.origin.pushurl")?;
    let push = if push.is_empty() { &fetch } else { &push };
    ensure!(
        push.lines().all(|url| same_repository(url, primary)
            || mirror.is_some_and(|mirror| same_repository(url, mirror))),
        "origin has an unexpected push destination; review the Project's current forge authority before retrying"
    );
    ensure!(
        git_text(dir, &["remote", "get-url", "--all", "origin"])? == fetch.trim_end()
            && git_text(dir, &["remote", "get-url", "--push", "--all", "origin"])?
                == push.trim_end(),
        "release checkout destination is rewritten by Git"
    );
    if let Some(mirror) = mirror {
        let configured = configured_remote_urls(dir, "remote.forgejo.url")?;
        if !configured.is_empty() {
            ensure!(
                configured.lines().all(|url| same_repository(url, mirror))
                    && git_text(dir, &["remote", "get-url", "--all", "forgejo"])?
                        == configured.trim_end(),
                "configured Forgejo remote differs from the verified Project mirror"
            );
        }
    }
    Ok(())
}

fn check_push_destinations(root: &Path, allowed: &[&str]) -> Result<String> {
    let configured = super::lifecycle::git(
        root,
        &["config", "--local", "--get-all", "remote.origin.pushurl"],
    )?;
    ensure!(
        configured.status.success() || configured.status.code() == Some(1),
        "could not inspect origin push URLs"
    );
    let urls = String::from_utf8(configured.stdout)?;
    ensure!(
        urls.lines().all(|url| allowed.iter().any(|expected| same_repository(url, expected))),
        "origin has an unexpected push destination; review the Project's current forge authority before retrying"
    );
    Ok(urls)
}

async fn ensure_origin(root: &Path, url: &str) -> Result<String> {
    let output = git_output(root, &["config", "--local", "--get", "remote.origin.url"]).await?;
    if output.status.success() {
        return Ok(String::from_utf8(output.stdout)?);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let missing = output.status.code() == Some(1)
        && !stderr.to_ascii_lowercase().contains("fatal")
        && !stderr.to_ascii_lowercase().contains("error");
    if !missing {
        bail!(
            "git config --local --get remote.origin.url failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }
    command(root, "git", &["remote", "add", "origin", url]).await?;
    command(
        root,
        "git",
        &["config", "--local", "remote.origin.pushurl", url],
    )
    .await?;
    Ok(url.to_string())
}

async fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    tokio::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("run git {}", args.join(" ")))
}

pub(super) async fn command(dir: &Path, program: &str, args: &[&str]) -> Result<String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("run {program}"))?;
    if !output.status.success() {
        bail!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn digest(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(model::documents::sha256_hex(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn hydrate(
    root: &Path,
    relative: &Path,
    client: &DocumentClient,
    copies: &mut HashMap<PathBuf, String>,
) -> Result<()> {
    let pointer_path = root.join(relative);
    ensure_document_path_is_safe(root, &pointer_path, true, true)?;
    let Some(pointer) = read_pointer(&pointer_path)? else {
        return Ok(());
    };
    let target = pull_target(root, relative)?;
    ensure_pull_target_is_safe(root, &target)?;
    raw_document_is_git_ignored(root, &target)?;
    let current = digest(&target)?;
    let expected = &pointer.current_version.sha256;
    if current.as_ref() == Some(expected) {
        copies.insert(target, expected.clone());
        return Ok(());
    }
    ensure!(
        current.is_none() || current.as_ref() == copies.get(&target),
        "local document differs from the last verified copy; left in place"
    );
    let bytes = if let Some(authority) = pointer.authority_id {
        client.download_authority_archive(authority).await?
    } else {
        client
            .download_revision(pointer.current_version.asset_id)
            .await?
    };
    ensure!(
        model::documents::sha256_hex(&bytes) == *expected
            && i64::try_from(bytes.len())? == pointer.current_version.size_bytes,
        "download does not match the document pointer"
    );
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("document has no parent directory"))?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(&bytes)?;
    ensure_pull_target_is_safe(root, &target)?;
    raw_document_is_git_ignored(root, &target)?;
    ensure_document_path_is_safe(root, &pointer_path, false, true)?;
    ensure!(
        read_pointer(&pointer_path)?.as_ref() == Some(&pointer),
        "pointer changed during download"
    );
    ensure!(
        digest(&target)? == current,
        "local document changed during download"
    );
    if current.is_none() {
        staged.persist_noclobber(&target)?;
    } else {
        staged.persist(&target)?;
    }
    println!("Downloaded {}", relative.display());
    copies.insert(target, expected.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn only_a_verified_mirror_is_used_for_sync() -> Result<()> {
        let origin = "https://github.com/example/matter";
        let mirror = "https://forge.example.test/example/matter";
        for status in ["not_authorized", "missing", "not_configured", "unavailable"] {
            let remotes = serde_json::json!({"forgejo_status": status, "forgejo": mirror});
            assert_eq!(
                checkout_mirror(&remotes, origin)?,
                FetchRemotes::MirrorUnavailable
            );
        }
        let mut remotes = serde_json::json!({"forgejo_status": "verified", "forgejo": mirror});
        assert_eq!(
            checkout_mirror(&remotes, origin)?,
            FetchRemotes::Verified(mirror)
        );
        remotes["forgejo"] = serde_json::Value::Null;
        assert!(checkout_mirror(&remotes, origin).is_err());
        Ok(())
    }

    /// Serializes the tests that put a stand-in `jj` first on the process-wide
    /// `PATH` against the ones that need the real Jujutsu.
    static PATH_JJ: std::sync::LazyLock<tokio::sync::Mutex<()>> =
        std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// The shared Jujutsu stand-in, extended with the rebase and bookmark
    /// reads a sync performs, so these tests run where Jujutsu is absent.
    fn jj_stand_in() -> (tempfile::TempDir, tempfile::TempDir) {
        use std::os::unix::fs::PermissionsExt as _;
        let shared = crate::projects::test_login::jj_stand_in();
        let next = shared.path().join("jj");
        let bin = tempfile::tempdir().unwrap();
        let jj = bin.path().join("jj");
        std::fs::write(
            &jj,
            format!(
                r#"#!/bin/sh
set -eu
while [ "${{1:-}}" = --ignore-working-copy ] || [ "${{1:-}}" = --config ]; do
  [ "$1" = --config ] && shift
  shift
done
case "$*" in
  "rebase "*) exec git merge --quiet --ff-only origin/main ;;
  "log "*"-r main@origin ~ ::parents(@) "*) exec git rev-list HEAD..origin/main ;;
  "log "*"-r main@origin "*) exec git rev-parse origin/main ;;
  "log "*"-r @ & empty() "*) exec git rev-parse HEAD ;;
esac
exec '{}' "$@"
"#,
                next.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&jj, std::fs::Permissions::from_mode(0o755)).unwrap();
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path =
            std::iter::once(bin.path().to_path_buf()).chain(std::env::split_paths(&inherited));
        std::env::set_var("PATH", std::env::join_paths(path).unwrap());
        (shared, bin)
    }

    #[tokio::test]
    async fn sync_fetches_from_origin_when_mirror_access_changes() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, mirror) = seed_checkout_forges(&dir, "site.example.test").await?;
        let origin = origin.to_str().unwrap();
        let checkout = dir.join("matter");
        let sync =
            |remotes| update_checkout(&dir, &project, origin, remotes, "https://site.example.test");
        sync(FetchRemotes::MirrorUnavailable).await?;
        assert_eq!(
            command(&checkout, "git", &["remote"]).await?.trim(),
            "origin"
        );

        sync(FetchRemotes::Verified(mirror.to_str().unwrap())).await?;
        let push_urls = ["remote", "get-url", "--push", "--all", "origin"];
        let before = command(&checkout, "git", &push_urls).await?;
        std::fs::rename(&mirror, dir.join("offline.git"))?;
        sync(FetchRemotes::MirrorUnavailable).await?;
        assert_eq!(command(&checkout, "git", &push_urls).await?, before);
        Ok(())
    }

    #[tokio::test]
    async fn sync_clones_colocated_jj_configures_both_forges_and_preserves_dirty_work() -> Result<()>
    {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, mirror) = seed_checkout_forges(&dir, "site.example.test").await?;
        let sync = || {
            super::update_checkout(
                &dir,
                &project,
                origin.to_str().unwrap(),
                FetchRemotes::Verified(mirror.to_str().unwrap()),
                "https://site.example.test",
            )
        };
        sync().await?;
        let checkout = dir.join("matter");
        assert!(checkout.join(".jj").is_dir());
        assert!(checkout.join(".git").is_dir());
        assert_eq!(std::fs::read(checkout.join(SKILL_PATH))?, SKILL_BYTES);
        let urls = command(
            &checkout,
            "git",
            &["remote", "get-url", "--push", "--all", "origin"],
        )
        .await?;
        assert_eq!(
            urls.lines().collect::<Vec<_>>(),
            vec![origin.to_str().unwrap(), mirror.to_str().unwrap()]
        );
        command(
            &checkout,
            "git",
            &[
                "config",
                "--replace-all",
                "remote.origin.pushurl",
                mirror.to_str().unwrap(),
            ],
        )
        .await?;
        sync().await?;
        let repaired = command(
            &checkout,
            "git",
            &["remote", "get-url", "--push", "--all", "origin"],
        )
        .await?;
        assert!(repaired.lines().any(|url| url == origin.to_str().unwrap()));
        assert!(repaired.lines().any(|url| url == mirror.to_str().unwrap()));
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        sync().await?;
        assert_eq!(
            std::fs::read_to_string(checkout.join("server.txt"))?,
            "first"
        );
        let before = working_revision(&checkout).await?;
        let previous_main = checkout_commit(&checkout, "main@origin").await?;
        std::fs::write(checkout.join("local.txt"), "unfinished work")?;
        std::fs::write(dir.join("seed/server.txt"), "second")?;
        publish_checkout_change(&dir, &origin).await?;
        sync().await?;
        assert_ne!(
            checkout_commit(&checkout, "main@origin").await?,
            previous_main
        );
        assert_eq!(
            checkout_commit(&checkout, "main@origin ~ ::parents(@)")
                .await?
                .lines()
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("server.txt"))?,
            "first"
        );
        assert_eq!(working_revision(&checkout).await?, before);
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "unfinished work"
        );
        std::fs::rename(checkout.join(".jj"), checkout.join(".jj.saved"))?;
        let outside = dir.join("must-not-be-created");
        std::os::unix::fs::symlink(&outside, checkout.join(".jj"))?;
        assert!(sync()
            .await
            .unwrap_err()
            .to_string()
            .contains("jj metadata"));
        assert!(!outside.exists());
        Ok(())
    }

    #[tokio::test]
    async fn sync_colocates_an_existing_git_checkout() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, mirror) = seed_checkout_forges(&dir, "site.example.test").await?;
        let existing_root = dir.join("existing");
        std::fs::create_dir(&existing_root)?;
        command(
            &existing_root,
            "git",
            &["clone", origin.to_str().unwrap(), "matter"],
        )
        .await?;
        super::update_checkout(
            &existing_root,
            &project,
            origin.to_str().unwrap(),
            FetchRemotes::Verified(mirror.to_str().unwrap()),
            "https://site.example.test",
        )
        .await?;
        assert!(existing_root.join("matter/.jj").is_dir());
        Ok(())
    }

    async fn publish_checkout_change(dir: &Path, origin: &Path) -> Result<()> {
        let seed = dir.join("seed");
        command(&seed, "git", &["add", "server.txt"]).await?;
        command(&seed, "git", &["commit", "-m", "server update"]).await?;
        command(&seed, "git", &["push", origin.to_str().unwrap(), "main"]).await?;
        Ok(())
    }

    async fn working_revision(checkout: &Path) -> Result<String> {
        command(
            checkout,
            "jj",
            &[
                "--ignore-working-copy",
                "log",
                "--no-graph",
                "-r",
                "@",
                "-T",
                "commit_id",
            ],
        )
        .await
    }

    const SKILL_PATH: &str = ".agents/skills/fixture/SKILL.md";
    const SKILL_BYTES: &[u8] = b"# Fixture skill\n";

    async fn seed_checkout_forges(dir: &Path, host: &str) -> Result<(Project, PathBuf, PathBuf)> {
        let origin = dir.join("origin.git");
        let mirror = dir.join("mirror.git");
        let seed = dir.join("seed");
        std::fs::create_dir(&seed)?;
        for bare in [&origin, &mirror] {
            command(
                dir,
                "git",
                &[
                    "init",
                    "--bare",
                    "--initial-branch=main",
                    bare.to_str().unwrap(),
                ],
            )
            .await?;
        }
        command(&seed, "git", &["init", "--initial-branch=main"]).await?;
        command(&seed, "git", &["config", "user.name", "Fixture"]).await?;
        command(
            &seed,
            "git",
            &["config", "user.email", "fixture@example.test"],
        )
        .await?;
        command(&seed, "git", &["config", "commit.gpgsign", "false"]).await?;
        std::fs::write(
            seed.join("navigator.yaml"),
            format!("project:\n  name: matter\n  host: {host}\n"),
        )?;
        std::fs::create_dir_all(seed.join(".agents/skills/fixture"))?;
        std::fs::write(seed.join(SKILL_PATH), SKILL_BYTES)?;
        command(&seed, "git", &["add", "navigator.yaml", SKILL_PATH]).await?;
        command(&seed, "git", &["commit", "-m", "fixture"]).await?;
        for bare in [&origin, &mirror] {
            command(&seed, "git", &["push", bare.to_str().unwrap(), "main"]).await?;
        }
        let project = Project {
            id: uuid::Uuid::nil(),
            code: "matter".into(),
            status: "pitch".into(),
            repository_url: Some(origin.to_str().unwrap().into()),
        };
        Ok((project, origin, mirror))
    }

    #[tokio::test]
    async fn source_sync_clones_refreshes_and_preserves_local_work() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let fixture = temp.path().canonicalize()?;
        let (_, origin, mirror) = seed_checkout_forges(&fixture, "site.example.test").await?;
        let seed = fixture.join("seed");
        let source = origin.to_str().unwrap();
        command(&seed, "git", &["rm", "navigator.yaml"]).await?;
        command(&seed, "git", &["commit", "-m", "Source repository"]).await?;
        command(&seed, "git", &["push", source, "main"]).await?;

        let workspace = fixture.join("workspace");
        let checkout = workspace.join("Navigator");
        sync_navigator_source(&workspace, source).await?;
        assert!(checkout.join(".jj").is_dir());
        assert!(!checkout.join("navigator.yaml").exists());

        std::fs::write(checkout.join("local.txt"), "local work")?;
        std::fs::write(seed.join("upstream.txt"), "upstream change")?;
        command(&seed, "git", &["add", "upstream.txt"]).await?;
        command(&seed, "git", &["commit", "-m", "Upstream change"]).await?;
        command(&seed, "git", &["push", source, "main"]).await?;
        sync_navigator_source(&workspace, source).await?;
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "local work"
        );
        assert_eq!(
            checkout_commit(&checkout, "present(main@origin)").await?,
            command(&seed, "git", &["rev-parse", "main"]).await?.trim()
        );
        let error = sync_navigator_source(&workspace, mirror.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("origin differs"));
        Ok(())
    }

    #[tokio::test]
    async fn a_checkout_without_origin_receives_the_live_repository_url() -> Result<()> {
        let root = tempfile::tempdir()?;
        command(
            root.path(),
            "git",
            &["init", "--quiet", "--initial-branch=main"],
        )
        .await?;
        let url = "https://github.com/example/matter";
        let origin = super::ensure_origin(root.path(), url).await?;
        assert_eq!(origin, url);
        let pushurl = command(
            root.path(),
            "git",
            &["config", "--local", "--get", "remote.origin.pushurl"],
        )
        .await?;
        assert_eq!(pushurl.trim(), url);
        Ok(())
    }

    #[tokio::test]
    async fn git_config_failure_includes_the_git_error() -> Result<()> {
        let root = tempfile::tempdir()?;
        command(root.path(), "git", &["init", "--quiet"]).await?;
        std::fs::write(root.path().join(".git/config"), "[\n")?;
        let error = command(
            root.path(),
            "git",
            &["config", "--local", "--get", "remote.origin.url"],
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("git config --local --get remote.origin.url failed"),
            "{message}"
        );
        assert!(
            message.contains("bad config") || message.contains("fatal"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn preview_reports_active_and_retained_checkouts_without_changing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let host = "https://site.example.test";
        for (code, declared_host) in [
            ("existing", host),
            ("closed", host),
            ("other-host", "https://other.example.test"),
        ] {
            std::fs::create_dir_all(root.join(code).join(".jj"))?;
            std::fs::write(
                root.join(code).join("navigator.yaml"),
                format!("project: {code}\nhost: {declared_host}\n"),
            )?;
        }
        std::fs::write(root.join("occupied"), b"local work")?;
        let projects = serde_json::from_value(serde_json::json!([
            {"code": "missing", "status": "pitch", "repository_url": "https://forge.example.test/missing"},
            {"code": "existing", "status": "open", "repository_url": "https://forge.example.test/existing"},
            {"code": "occupied", "status": "open", "repository_url": "https://forge.example.test/occupied"},
            {"code": "unprovisioned", "status": "open"},
            {"code": "closed", "status": "closed", "repository_url": "https://forge.example.test/closed"},
            {"code": "closed-missing", "status": "closed"},
            {"code": "other-host", "status": "open"}
        ]))?;
        let report = checkout_preview(root, host, projects)?;
        assert_eq!(
            report
                .iter()
                .map(|item| (
                    item.code.as_str(),
                    &item.checkout,
                    item.source_repository_configured
                ))
                .collect::<Vec<_>>(),
            vec![
                ("closed", &CheckoutState::Retained, true),
                ("existing", &CheckoutState::Present, true),
                ("missing", &CheckoutState::Missing, true),
                ("occupied", &CheckoutState::NeedsAttention, true),
                ("other-host", &CheckoutState::NeedsAttention, false),
                ("unprovisioned", &CheckoutState::Missing, false),
            ]
        );
        assert!(!root.join("missing").exists());
        assert_eq!(std::fs::read(root.join("occupied"))?, b"local work");
        Ok(())
    }

    use crate::projects::test_login::{answer, checkout, site};
    use serde_json::json;

    const GITHUB: &str = "https://github.com/sample-firm/sample-matter";
    const MIRROR: &str = "https://forge.example.test/sample-firm/sample-matter";
    const SITE: &str = "https://site.example.test";
    const MANIFEST: &str = "project:\n  name: sample-matter\n  host: site.example.test\n";

    fn listed(code: &str, url: Option<&str>) -> Project {
        Project {
            id: Uuid::new_v4(),
            code: code.into(),
            status: "open".into(),
            repository_url: url.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn a_checkout_is_refused_before_any_clone_when_its_inventory_is_unsafe() {
        let server = MockServer::start().await;
        let base = server.uri();
        let dir = tempfile::tempdir().unwrap();
        let sync = |project: Project| {
            let base = base.clone();
            let dir = dir.path().to_path_buf();
            async move {
                sync_checkout(&dir, &project, &base, "t", false)
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };
        assert_eq!(
            sync(listed("Not A Code", Some(GITHUB))).await,
            "invalid Project code"
        );
        assert_eq!(
            sync(listed("sample-matter", None)).await,
            "no repository URL is visible"
        );
        assert_eq!(
            sync(listed("sample-matter", Some("/srv/git/matter"))).await,
            "unsupported repository transport"
        );
        for (remotes, expected) in [
            (
                json!({"origin": MIRROR}),
                "repository inventory changed; retry sync",
            ),
            (
                json!({"origin": GITHUB, "forgejo": GITHUB, "forgejo_status": "verified"}),
                "verified Forgejo mirror has no distinct URL; retry sync",
            ),
        ] {
            let project = listed("sample-matter", Some(GITHUB));
            let door = format!("/app/api/projects/{}", project.id);
            let status = json!({"repository_remotes": remotes});
            answer(&server, "GET", &door, 200, status).await;
            assert_eq!(sync(project).await, expected);
        }
        assert!(!dir.path().join("sample-matter").exists());
    }

    #[tokio::test]
    async fn an_existing_checkout_must_be_this_projects_clean_git_checkout() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let project = listed("sample-matter", Some(GITHUB));
        let place = |manifest: &str, origin: &str| -> Result<PathBuf> {
            let root = dir.join("sample-matter");
            if root.exists() {
                std::fs::remove_dir_all(&root)?;
            }
            let fixture = checkout(manifest, Some(origin));
            std::fs::rename(fixture.path(), &root)?;
            Ok(root)
        };
        let update = || async {
            update_checkout(&dir, &project, GITHUB, FetchRemotes::Origin, SITE)
                .await
                .unwrap_err()
                .to_string()
        };
        place(&MANIFEST.replace("site.", "other."), GITHUB)?;
        assert_eq!(
            update().await,
            "local manifest names a different Navigator host"
        );
        place(&MANIFEST.replace("sample-matter", "another-matter"), GITHUB)?;
        assert_eq!(update().await, "local manifest names a different Project");
        place(MANIFEST, MIRROR)?;
        assert_eq!(
            update().await,
            "local origin differs from the Project repository"
        );
        let root = place(MANIFEST, GITHUB)?;
        assert_eq!(update().await, "checkout has local work; skipped");
        std::fs::write(root.join(".jj"), "not a store")?;
        assert_eq!(update().await, "jj metadata is not a directory");
        Ok(())
    }

    #[test]
    fn release_origin_accepts_recorded_repository_aliases_and_refuses_rewrites() -> Result<()> {
        let primary = "https://github.com/example/sample-matter";
        let ssh = "ssh://git@ssh.github.com:443/example/sample-matter.git";
        let mirror = "https://forge.example.test/example/sample-matter";
        let mirror_alias = "https://reader@FORGE.EXAMPLE.TEST/example/sample-matter.git/";
        let fixture = checkout(MANIFEST, Some(ssh));
        let root = fixture.path();
        let git = |args: &[&str]| super::super::lifecycle::git_text(root, args);

        git(&["config", "--local", "--add", "remote.origin.pushurl", ssh])?;
        git(&[
            "config",
            "--local",
            "--add",
            "remote.origin.pushurl",
            mirror_alias,
        ])?;
        git(&["remote", "add", "forgejo", mirror_alias])?;
        verify_release_remotes(root, primary, Some(mirror), false)?;
        assert!(verify_release_remotes(root, primary, None, false).is_err());
        assert!(same_repository(
            "git@github.com:example/sample-matter.git",
            primary
        ));
        assert!(!same_repository(
            "ssh://git@github.com:2222/example/sample-matter",
            primary
        ));

        let rule = "url.https://other.example.test/.insteadOf";
        git(&["config", "--local", rule, "ssh://git@ssh.github.com:443/"])?;
        let error = verify_release_remotes(root, primary, Some(mirror), false).unwrap_err();
        assert!(error.to_string().contains("rewritten by Git"));

        git(&["config", "--local", "--unset", rule])?;
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/sample-matter",
        ])?;
        let error = verify_release_remotes(root, primary, Some(mirror), false).unwrap_err();
        assert!(error.to_string().contains("local origin differs"));
        Ok(())
    }

    #[tokio::test]
    async fn a_mirror_is_added_to_origin_pushes_only_when_no_other_destination_is_set() -> Result<()>
    {
        let fixture = checkout(MANIFEST, Some(GITHUB));
        let root = fixture.path();
        let push_urls = || check_push_destinations(root, &[GITHUB, MIRROR]);
        assert_eq!(push_urls()?, "");
        for _ in 0..2 {
            configure_mirror(root, GITHUB, MIRROR).await?;
            assert_eq!(
                push_urls()?.lines().collect::<Vec<_>>(),
                vec![GITHUB, MIRROR]
            );
        }
        let error = check_push_destinations(root, &[GITHUB]).unwrap_err();
        assert!(error
            .to_string()
            .contains("origin has an unexpected push destination"));
        let other = "https://forge.example.test/other/sample-matter";
        let error = configure_mirror(root, GITHUB, other).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("configured Forgejo remote differs from the Project"));
        Ok(())
    }

    #[tokio::test]
    async fn sync_processes_every_active_project_and_reports_the_ones_needing_attention() {
        let inventory = json!([
            {"id": Uuid::new_v4(), "code": "closed-matter", "status": "closed"},
            {"id": Uuid::new_v4(), "code": "sample-matter", "status": "open"},
        ]);
        let (server, _login) = site(inventory).await;
        let host = server.uri();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkouts");

        assert_eq!(
            run_sync(&host, Some(&root), true, false).await,
            ExitCode::SUCCESS
        );
        assert!(!root.exists(), "a dry run writes nothing");
        std::fs::create_dir_all(root.join("closed-matter")).unwrap();
        let issues = sync_once(&host, None, &root, false, None).await.unwrap();
        assert!(issues.contains_key("sample-matter"));
        assert!(root.join("AGENTS.md").is_file());
        assert!(root.join("closed-matter").is_dir());
        assert_eq!(
            run_sync(&host, Some(&root), false, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run_sync(&host, Some(&root), true, false).await,
            ExitCode::SUCCESS
        );

        let error = sync_project(Some(&host), "closed-matter", Some(&root))
            .await
            .unwrap_err();
        assert!(format!("{error:#}")
            .contains("opened Project is absent from the active participation inventory"));

        poll(&root, Some(&host), &mut HashMap::new(), false)
            .await
            .unwrap();

        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let error = sync_once(&host, None, &link, false, None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "checkout root is a symlink");

        let signed_out = Some("signed-out.example.test");
        assert_eq!(run(Some(&root), signed_out, false).await, ExitCode::from(2));
        assert_eq!(
            run_sync("signed-out.example.test", Some(&root), true, false).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn sync_clones_an_active_project_then_leaves_its_local_work_alone() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let url = "https://forge.example.test/sample-firm/matter";
        let id = Uuid::new_v4();
        let inventory =
            json!([{"id": id, "code": "matter", "status": "open", "repository_url": url}]);
        let (server, _login) = site(inventory).await;
        let host = server.uri();
        let door = format!("/app/api/projects/{id}");
        let status = json!({"repository_remotes": {"origin": url}});
        answer(&server, "GET", &door, 200, status).await;
        let temp = tempfile::tempdir()?;
        let forges = temp.path().join("forges");
        std::fs::create_dir(&forges)?;
        let (_, origin, _) = seed_checkout_forges(&forges, &host).await?;
        // Git reads the hosted source URL from the local bare repository.
        std::env::set_var("GIT_CONFIG_COUNT", "1");
        let rewrite = format!("url.{}.insteadOf", origin.display());
        std::env::set_var("GIT_CONFIG_KEY_0", rewrite);
        std::env::set_var("GIT_CONFIG_VALUE_0", url);

        let root = temp.path().join("checkouts");
        assert_eq!(
            run_sync(&host, Some(&root), false, false).await,
            ExitCode::SUCCESS
        );
        let checkout = root.join("matter");
        assert!(checkout.join(".jj").is_dir());
        assert_eq!(std::fs::read(checkout.join(SKILL_PATH))?, SKILL_BYTES);
        let configured = command(&checkout, "git", &["config", "--get", "remote.origin.url"]);
        assert_eq!(configured.await?.trim(), url);

        sync_project(Some(&host), "matter", Some(&root)).await?;
        poll(
            &root.canonicalize()?,
            Some(&host),
            &mut HashMap::new(),
            false,
        )
        .await?;

        std::fs::write(checkout.join("local.txt"), "unfinished work")?;
        assert_eq!(
            run_sync(&host, Some(&root), false, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "unfinished work"
        );

        // The watch reports that checkout on each pass and keeps running.
        let watching =
            tokio::time::timeout(Duration::from_millis(500), watch(&root, Some(&host), false));
        assert!(watching.await.is_err(), "the watch runs until interrupted");
        Ok(())
    }

    #[test]
    fn a_checkout_root_that_is_a_file_cannot_be_previewed() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("occupied");
        std::fs::write(&file, b"local work").unwrap();
        let error = checkout_preview(&file, "https://site.example.test", Vec::new())
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "checkout root is not a directory");
    }

    #[tokio::test]
    async fn hydrates_nested_blobs_and_preserves_a_local_edit() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::nil(), "code": "sample-matter"}
            ])))
            .mount(&server)
            .await;
        let root = tempfile::tempdir()?;
        let root = root.path();
        command(root, "git", &["init"]).await?;
        std::fs::write(root.join(".gitignore"), "/documents/\n")?;
        let relative = Path::new("blobs/exhibits/sample.pdf.yaml");
        std::fs::create_dir_all(root.join("blobs/exhibits"))?;
        let target = root.join("documents/exhibits/sample.pdf");
        let client =
            DocumentClient::with_credential(server.uri(), "synthetic".into(), "sample-matter")
                .await?;
        let mut copies = HashMap::new();
        let mut previous = String::new();
        for (version, bytes) in [(1, "first"), (2, "second"), (3, "third")] {
            let asset = Uuid::new_v4();
            let sha = store::documents::sha256_hex(bytes.as_bytes());
            std::fs::write(
                root.join(relative),
                format!(
                    "{previous}kind: unclassified\nvisibility: client\ncurrent_version:\n  version: {version}\n  \
                     asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha}\n  size_bytes: {}\n",
                    bytes.len()
                ),
            )?;
            previous = format!("previous_version: {asset}\n");
            Mock::given(method("GET"))
                .and(path(format!(
                    "/app/projects/sample-matter/documents/{asset}/download"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_string(bytes))
                .expect(u64::from(version != 3))
                .mount(&server)
                .await;

            if version == 3 {
                std::fs::write(&target, "local edit")?;
                let error = hydrate(root, relative, &client, &mut copies)
                    .await
                    .unwrap_err();
                assert!(error.to_string().contains("left in place"));
                assert_eq!(std::fs::read_to_string(&target)?, "local edit");
            } else {
                hydrate(root, relative, &client, &mut copies).await?;
                assert_eq!(std::fs::read_to_string(&target)?, bytes);
            }
        }
        Ok(())
    }

    #[test]
    fn preview_flags_an_invalid_code_a_blank_url_and_a_missing_root() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let missing = temp.path().join("absent");
        let projects = vec![Project {
            id: Uuid::now_v7(),
            code: "Not A Code".into(),
            status: "open".into(),
            repository_url: Some(String::new()),
        }];
        let report = checkout_preview(&missing, "https://site.example.test", projects)?;
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].checkout, CheckoutState::NeedsAttention);
        assert!(!report[0].source_repository_configured);
        let blocked = temp.path().join("blocked");
        std::fs::create_dir(&blocked)?;
        let hidden = blocked.join("root");
        std::fs::create_dir(&hidden)?;
        std::fs::set_permissions(&blocked, std::os::unix::fs::PermissionsExt::from_mode(0o0))?;
        let hidden_from_this_user = std::fs::read_dir(&blocked).is_err();
        if hidden_from_this_user {
            let error = checkout_preview(&hidden, "https://site.example.test", Vec::new())
                .err()
                .expect("expected error");
            assert!(
                format!("{error:#}").contains("inspect checkout root"),
                "{error:#}"
            );
        }
        std::fs::set_permissions(
            &blocked,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )?;
        Ok(())
    }

    #[test]
    fn an_unrecognized_or_indistinct_mirror_is_refused() -> Result<()> {
        let origin = "https://github.com/example/matter";
        let pending = serde_json::json!({"forgejo_status": "pending"});
        let error = checkout_mirror(&pending, origin).unwrap_err();
        assert!(error
            .to_string()
            .contains("unrecognized Forgejo mirror status"));
        for forgejo in ["", origin] {
            let remotes = serde_json::json!({"forgejo_status": "verified", "forgejo": forgejo});
            let error = checkout_mirror(&remotes, origin).unwrap_err();
            assert!(error.to_string().contains("no distinct URL"));
        }
        let detailed = serde_json::json!({
            "forgejo_status": "unavailable",
            "forgejo_issue": {"message": "mirror offline", "remedy": "repair it"}
        });
        assert_eq!(
            checkout_mirror(&detailed, origin)?,
            FetchRemotes::MirrorUnavailable
        );
        Ok(())
    }

    #[test]
    fn digest_is_absent_for_a_missing_file_and_errors_for_a_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        assert_eq!(digest(&temp.path().join("missing"))?, None);
        let error = digest(temp.path()).unwrap_err();
        assert!(
            error.to_string().to_ascii_lowercase().contains("directory"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn workspace_summary_prints_verbose_detail_and_a_quiet_count() {
        let mut report = super::super::workspace_skills::Report::default();
        print_workspace(&report, false, false);
        report.changes.push("linked the firm library".into());
        report.missing.push("firm library".into());
        print_workspace(&report, true, false);
        print_workspace(&report, false, true);
    }

    #[tokio::test]
    async fn hydrate_skips_a_missing_pointer_and_refuses_a_mismatched_download() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": Uuid::now_v7(), "code": "sample-matter"}
            ])))
            .mount(&server)
            .await;
        let root = tempfile::tempdir()?;
        let root = root.path();
        command(root, "git", &["init"]).await?;
        std::fs::write(root.join(".gitignore"), "/documents/\n")?;
        let client =
            DocumentClient::with_credential(server.uri(), "synthetic".into(), "sample-matter")
                .await?;
        let mut copies = HashMap::new();
        std::fs::create_dir_all(root.join("blobs"))?;
        hydrate(
            root,
            Path::new("blobs/missing.pdf.yaml"),
            &client,
            &mut copies,
        )
        .await?;
        assert!(copies.is_empty());
        let relative = Path::new("blobs/exhibits/sample.pdf.yaml");
        std::fs::create_dir_all(root.join("blobs/exhibits"))?;
        let asset = Uuid::now_v7();
        let authority = Uuid::now_v7();
        std::fs::write(
            root.join(relative),
            format!(
                "kind: \"\"\nvisibility: internal\nauthority_id: {authority}\ncurrent_version:\n  version: 1\n  \
                 asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 4\n",
                "ab".repeat(32)
            ),
        )?;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/authorities/{authority}/archive")))
            .respond_with(ResponseTemplate::new(200).set_body_string("nope"))
            .mount(&server)
            .await;
        let error = hydrate(root, relative, &client, &mut copies)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not match the document pointer"));
        Ok(())
    }

    #[tokio::test]
    async fn ensure_origin_includes_a_fatal_git_config_error() -> Result<()> {
        let root = tempfile::tempdir()?;
        command(root.path(), "git", &["init", "--quiet"]).await?;
        std::fs::write(root.path().join(".git/config"), "[\n")?;
        let error = ensure_origin(root.path(), "https://github.com/example/matter")
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("git config --local --get remote.origin.url failed"));
        Ok(())
    }

    #[test]
    fn push_destinations_name_a_checkout_that_is_not_a_git_repository() {
        let root = tempfile::tempdir().expect("temp");
        let error = check_push_destinations(root.path(), &["https://github.com/example/matter"])
            .unwrap_err();
        assert!(format!("{error:#}").contains("could not inspect origin push URLs"));
    }

    #[tokio::test]
    async fn a_symlinked_git_directory_and_unreadable_jj_metadata_are_refused() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let project = listed("sample-matter", Some(GITHUB));
        let root = dir.join("sample-matter");
        let fixture = checkout(MANIFEST, Some(GITHUB));
        std::fs::rename(fixture.path(), &root)?;
        let saved = dir.join("git-saved");
        std::fs::rename(root.join(".git"), &saved)?;
        std::os::unix::fs::symlink(&saved, root.join(".git"))?;
        let error = update_checkout(&dir, &project, GITHUB, FetchRemotes::Origin, SITE)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Git metadata is a symlink");
        let blocked = dir.join("blocked");
        std::fs::create_dir(&blocked)?;
        std::fs::set_permissions(&blocked, std::os::unix::fs::PermissionsExt::from_mode(0o0))?;
        if std::fs::read_dir(&blocked).is_err() {
            let error = prepare_jj(&blocked).await.unwrap_err();
            assert!(
                format!("{error:#}").contains("inspect jj metadata"),
                "{error:#}"
            );
        }
        std::fs::set_permissions(
            &blocked,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )?;
        let missing = command(&dir, "navigator-missing-binary", &["--version"])
            .await
            .unwrap_err();
        assert!(format!("{missing:#}").contains("run navigator-missing-binary"));
        Ok(())
    }

    #[tokio::test]
    async fn visible_projects_rejects_a_malformed_body_and_an_expired_session() -> Result<()> {
        let empty = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&empty)
            .await;
        assert!(visible_projects(&empty.uri(), "synthetic")
            .await?
            .is_empty());
        let malformed = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{"))
            .mount(&malformed)
            .await;
        let error = visible_projects(&malformed.uri(), "synthetic")
            .await
            .err()
            .expect("expected error");
        assert!(
            format!("{error:#}").contains("read visible Projects"),
            "{error:#}"
        );
        let expired = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&expired)
            .await;
        let error = visible_projects(&expired.uri(), "synthetic")
            .await
            .err()
            .expect("expected error");
        assert!(error.to_string().contains("has expired"), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn poll_checkouts_only_keeps_going_when_a_project_cannot_sync() {
        let inventory = json!([
            {"id": Uuid::now_v7(), "code": "Not A Code", "status": "open"},
            {"id": Uuid::now_v7(), "code": "sample-matter", "status": "pitch"}
        ]);
        let (server, _login) = site(inventory).await;
        let root = tempfile::tempdir().expect("temp");
        poll(root.path(), Some(&server.uri()), &mut HashMap::new(), true)
            .await
            .expect("poll continues");
    }

    #[tokio::test]
    async fn a_cloned_manifest_for_another_host_or_project_is_not_published() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let host_case = temp.path().join("host");
        let code_case = temp.path().join("code");
        std::fs::create_dir(&host_case)?;
        std::fs::create_dir(&code_case)?;
        let (project, origin, _) = seed_checkout_forges(&host_case, "other.example.test").await?;
        let publish = temp.path().join("publish-host");
        std::fs::create_dir(&publish)?;
        let error = ensure_checkout_exists(
            &publish,
            &project,
            origin.to_str().expect("origin"),
            "https://site.example.test",
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("cloned manifest names a different Navigator host"));
        assert!(!publish.join("matter").exists());
        let (project, origin, _) = seed_checkout_forges(&code_case, "site.example.test").await?;
        let mut other = project;
        other.code = "other-matter".into();
        let publish = temp.path().join("publish-code");
        std::fs::create_dir(&publish)?;
        let error = ensure_checkout_exists(
            &publish,
            &other,
            origin.to_str().expect("origin"),
            "https://site.example.test",
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("cloned manifest names a different Project"));
        Ok(())
    }

    #[tokio::test]
    async fn a_stand_in_jj_clone_fetches_both_forges_and_keeps_local_work() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, mirror) = seed_checkout_forges(&dir, "site.example.test").await?;
        let origin_url = origin.to_str().unwrap();
        let sync = |remotes| {
            update_checkout(
                &dir,
                &project,
                origin_url,
                remotes,
                "https://site.example.test",
            )
        };
        sync(FetchRemotes::Verified(mirror.to_str().unwrap())).await?;
        let checkout = dir.join("matter");
        assert!(checkout.join(".jj").is_dir());
        let pushes = ["remote", "get-url", "--push", "--all", "origin"];
        assert_eq!(
            command(&checkout, "git", &pushes)
                .await?
                .lines()
                .collect::<Vec<_>>(),
            [origin_url, mirror.to_str().unwrap()]
        );
        let first = checkout_commit(&checkout, "present(main@origin)").await?;
        std::fs::write(checkout.join("local.txt"), "unfinished work")?;
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        sync(FetchRemotes::MirrorUnavailable).await?;
        assert_ne!(
            checkout_commit(&checkout, "present(main@origin)").await?,
            first
        );
        assert!(!checkout.join("server.txt").exists());
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "unfinished work"
        );
        // A checkout with a mirror push URL is not an origin-only checkout.
        let error = sync(FetchRemotes::Origin).await.unwrap_err();
        assert!(
            error.to_string().contains("unexpected push destination"),
            "{error:#}"
        );
        // A recorded Forgejo remote that differs from the live mirror is left alone.
        command(
            &checkout,
            "git",
            &["remote", "set-url", "forgejo", origin_url],
        )
        .await?;
        let error = sync(FetchRemotes::Verified(mirror.to_str().unwrap()))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("configured Forgejo remote differs"),
            "{error:#}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_stand_in_jj_colocates_a_clean_git_checkout_and_fetches_origin_only() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, _) = seed_checkout_forges(&dir, "site.example.test").await?;
        let origin_url = origin.to_str().unwrap();
        command(&dir, "git", &["clone", "--quiet", origin_url, "matter"]).await?;
        let checkout = dir.join("matter");
        std::fs::write(checkout.join("untracked.txt"), "local")?;
        let sync = || {
            update_checkout(
                &dir,
                &project,
                origin_url,
                FetchRemotes::Origin,
                "https://site.example.test",
            )
        };
        let error = sync().await.unwrap_err();
        assert!(error.to_string().contains("local work"), "{error:#}");
        assert!(!checkout.join(".jj").exists());
        std::fs::remove_file(checkout.join("untracked.txt"))?;
        sync().await?;
        assert!(checkout.join(".jj").is_dir());
        assert_eq!(
            checkout_commit(&checkout, "present(main@origin)").await?,
            checkout_commit(&checkout, "parents(@)").await?
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_release_checkout_refreshes_only_from_its_verified_source() -> Result<()> {
        let _path = PATH_JJ.lock().await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (_, origin, mirror) = seed_checkout_forges(&dir, "site.example.test").await?;
        let source = origin.to_str().unwrap();
        command(&dir, "git", &["clone", "--quiet", source, "matter"]).await?;
        let checkout = dir.join("matter");
        let error = refresh_release_checkout(&checkout, mirror.to_str().unwrap(), "main")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("differs"), "{error:#}");
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        refresh_release_checkout(&checkout, source, "main").await?;
        assert_eq!(
            std::fs::read_to_string(checkout.join("server.txt"))?,
            "first"
        );
        let error = refresh_release_checkout(&checkout, source, "release")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("default branch"), "{error:#}");
        std::fs::write(checkout.join("server.txt"), "edited")?;
        let error = refresh_release_checkout(&checkout, source, "main")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("preserved"), "{error:#}");
        command(&checkout, "git", &["checkout", "--", "server.txt"]).await?;
        std::fs::create_dir(checkout.join(".jj"))?;
        std::fs::write(checkout.join(".jj/.gitignore"), "/*\n")?;
        std::fs::write(checkout.join("notes.txt"), "local")?;
        std::fs::write(dir.join("seed/server.txt"), "second")?;
        publish_checkout_change(&dir, &origin).await?;
        refresh_release_checkout(&checkout, source, "main").await?;
        // The jj path fetches and keeps the checkout where it was.
        assert_eq!(
            std::fs::read_to_string(checkout.join("server.txt"))?,
            "first"
        );
        assert_eq!(
            command(&checkout, "git", &["rev-parse", "origin/main"]).await?,
            command(&dir.join("seed"), "git", &["rev-parse", "HEAD"]).await?
        );
        Ok(())
    }
}
