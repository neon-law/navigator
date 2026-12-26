//! Synchronize Project checkouts and stream pull activity for the desktop watcher.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, Receiver, Sender};

use crate::credentials;
use crate::document_sync::{
    ensure_document_path_is_safe, ensure_pull_target_is_safe, pull_target,
    raw_document_is_git_ignored, read_manifest, read_pointer,
};
use crate::remote::{self, DocumentClient};

const INTERVAL: Duration = Duration::from_secs(30);
/// How often a watch refreshes the workspace's skills when nobody asks.
const SKILLS_INTERVAL: Duration = Duration::from_mins(15);
const NAVIGATOR_SOURCE: &str = "https://github.com/neon-law/navigator.git";

#[derive(Debug, thiserror::Error)]
#[error("no Project checkout or saved Navigator session names a site; pass --host <host>")]
struct SiteRequired;

#[derive(Deserialize)]
pub(super) struct Project {
    #[serde(default)]
    id: uuid::Uuid,
    pub(super) code: String,
    pub(super) status: String,
    repository_url: Option<String>,
    /// The release the Project's repository pins, as its site last read it.
    #[serde(default)]
    navigator_version: Option<String>,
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

/// The sites one pass covers.
struct Sites {
    hosts: Vec<String>,
    /// The site each checkout's manifest names. Two sites can list one Project;
    /// its manifest settles which syncs it.
    owners: BTreeMap<String, String>,
}

impl Sites {
    /// The one site named, or the sites from the manifests and saved sessions.
    fn read(dir: &Path, host: Option<&str>) -> Result<Self> {
        if let Some(host) = host {
            return Ok(Self {
                hosts: vec![host.to_owned()],
                owners: BTreeMap::new(),
            });
        }
        let owners: BTreeMap<_, _> = super::workspace_skills::checkouts(dir)
            .into_iter()
            .filter_map(|checkout| Some((checkout.code, checkout.host?)))
            .collect();
        let sessions = credentials::served_by_path()
            .as_deref()
            .map(credentials::load)
            .transpose()?
            .unwrap_or_default();
        let hosts: BTreeSet<_> = owners
            .values()
            .cloned()
            .chain(
                sessions
                    .hosts
                    .into_keys()
                    .map(|host| credentials::base_url(&host)),
            )
            .collect();
        Ok(Self {
            hosts: hosts.into_iter().collect(),
            owners,
        })
    }

    fn syncs(&self, host: &str, code: &str) -> bool {
        self.owners.get(code).is_none_or(|owner| owner == host)
    }

    /// The site whose Firm rules win a disagreement: use the checkouts' sites
    /// first, preferring production and then the site most checkouts name.
    fn primary(&self) -> Option<&str> {
        let checkouts = |host| self.owners.values().filter(|&owner| owner == host).count();
        self.hosts
            .iter()
            .max_by_key(|host| {
                let production = !super::workspace_skills::is_staging_site(host);
                let count = checkouts(*host);
                (count > 0, production, count)
            })
            .map(String::as_str)
    }
}

/// Report the checkout state of the signed-in person's active Projects.
async fn run_preview(sites: &Sites, dir: &Path, verbose: bool) -> ExitCode {
    match preview(sites, dir, verbose).await {
        Ok((report, unread)) => {
            println!("{report}");
            if unread {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

/// Every readable site's checkouts, and whether a site could not be read.
async fn preview(sites: &Sites, dir: &Path, verbose: bool) -> Result<(String, bool)> {
    if let Some(primary) = sites.primary().filter(|_| dir.is_dir()) {
        let workspace = Box::pin(super::workspace_skills::sync(dir, primary, true)).await?;
        print_workspace(&workspace, true, verbose);
    }
    let mut report = Vec::new();
    let mut unread = 0;
    for host in &sites.hosts {
        let read = async {
            let (base, token) = remote::resolve(Some(host))?;
            let mut projects = visible_projects(&base, &token).await?;
            projects.retain(|project| sites.syncs(host, &project.code));
            checkout_preview(dir, &base, projects)
        };
        match read.await {
            Ok(checkouts) => report.extend(checkouts),
            Err(error) if sites.hosts.len() == 1 => return Err(error),
            Err(error) => {
                eprintln!("navigator: {host}: {error:#}");
                unread += 1;
            }
        }
    }
    report.sort_by(|a, b| a.code.cmp(&b.code));
    let report = serde_json::to_string(&report).context("serialize checkout preview")?;
    Ok((report, unread > 0))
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

pub(super) fn manifest_matches(root: &Path, host: &str, code: &str) -> bool {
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

pub(crate) async fn run_source_sync(dir: &Path, dry_run: bool) -> ExitCode {
    let result = async {
        if dry_run {
            println!(
                "Navigator source checkout: {}",
                dir.join("Navigator").display()
            );
            return Ok(());
        }
        sync_navigator_source(dir, NAVIGATOR_SOURCE).await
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

/// Synchronize participating active Projects and their local document copies once.
/// Without `host`, cover the sites in workspace manifests and saved sessions.
pub async fn run_sync(host: Option<&str>, dir: &Path, dry_run: bool, verbose: bool) -> ExitCode {
    match sync(host, dir, dry_run, verbose).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("navigator sync: {error:#}");
            if dry_run || error.is::<SiteRequired>() {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

async fn sync(host: Option<&str>, dir: &Path, dry_run: bool, verbose: bool) -> Result<ExitCode> {
    let sites = Sites::read(dir, host)?;
    ensure!(!sites.hosts.is_empty(), SiteRequired);
    super::workspace_sessions::check(dir, sites.hosts.iter().map(String::as_str), dry_run).await?;
    crate::serving_host::learn(super::repoint::checkout_hosts(dir)).await;
    let mut unread = BTreeSet::new();
    for site in Sites::read(dir, host)?.hosts {
        if let Err(error) = super::repoint::run(dir, &site, dry_run).await {
            eprintln!("navigator sync: {site}: {error:#}");
            unread.insert(site);
        }
    }
    // A repoint can change the site a manifest names. An offline site is left
    // out, and the others still sync.
    let mut sites = Sites::read(dir, host)?;
    sites.hosts.retain(|site| !unread.contains(site));
    let mut failed = !unread.is_empty();
    if sites.hosts.is_empty() {
        return Ok(ExitCode::FAILURE);
    }
    if dry_run {
        let previewed = run_preview(&sites, dir, verbose).await;
        return Ok(if failed { ExitCode::FAILURE } else { previewed });
    }
    let mut copies = HashMap::new();
    for site in &sites.hosts {
        match sync_projects(site, None, dir, None, &sites, Some(&mut copies)).await {
            Ok(issues) => {
                for (project, error) in issues {
                    eprintln!("navigator sync: Project {project}: {error}");
                    failed = true;
                }
            }
            Err(error) => {
                eprintln!("navigator sync: {site}: {error:#}");
                failed = true;
            }
        }
    }
    if let Err(error) = sync_workspace(&sites, dir, verbose).await {
        eprintln!("navigator sync: {error:#}");
        failed = true;
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Finish opening a matter with its local checkout; retries use `navigator sync`.
pub async fn sync_project(host: Option<&str>, code: &str, dir: &Path) -> Result<()> {
    let (base, _) = remote::resolve(host)?;
    sync_once(&base, Some(code), dir, false, None)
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
    selected: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>> {
    sync_once(host, None, root, false, Some(selected)).await
}

async fn sync_once(
    host: &str,
    code: Option<&str>,
    dir: &Path,
    verbose: bool,
    selected: Option<&BTreeSet<String>>,
) -> Result<BTreeMap<String, String>> {
    let sites = Sites::read(dir, Some(host))?;
    let issues = sync_projects(host, code, dir, selected, &sites, None).await?;
    if selected.is_none() {
        sync_workspace(&sites, dir, verbose).await?;
    }
    Ok(issues)
}

/// Write the generic layer and every Firm's skills once for the whole workspace.
async fn sync_workspace(sites: &Sites, dir: &Path, verbose: bool) -> Result<()> {
    let primary = sites.primary().context("no site to read skills from")?;
    let workspace = Box::pin(super::workspace_skills::sync(&ready(dir)?, primary, false)).await?;
    print_workspace(&workspace, false, verbose);
    Ok(())
}

async fn sync_projects(
    host: &str,
    code: Option<&str>,
    dir: &Path,
    selected: Option<&BTreeSet<String>>,
    sites: &Sites,
    mut copies: Option<&mut HashMap<PathBuf, String>>,
) -> Result<BTreeMap<String, String>> {
    let dir = &ready(dir)?;
    let (base, token) = remote::resolve(Some(host))?;
    let projects = visible_projects(&base, &token).await?;
    let mut issues = BTreeMap::new();
    let mut matched = false;
    for project in projects {
        if selected.is_some_and(|codes| !codes.contains(&project.code))
            || !sites.syncs(host, &project.code)
        {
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
        let outcome = async {
            sync_checkout(dir, &project, &base, &token, selected.is_some()).await?;
            if let Some(copies) = copies.as_deref_mut() {
                let failed = update_documents(dir, &project, &base, &token, copies, false).await?;
                ensure!(failed == 0, "{failed} documents did not download");
            }
            Ok::<_, anyhow::Error>(())
        };
        if let Err(error) = outcome.await {
            issues.insert(project.code, format!("{error:#}"));
        }
    }
    ensure!(
        code.is_none() || matched,
        "opened Project is absent from the active participation inventory"
    );
    Ok(issues)
}

/// Create a checkout root when it is missing and return its real path.
fn ready(root: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(root).context("create checkout root")?;
    ensure!(
        !std::fs::symlink_metadata(root)?.is_symlink(),
        "checkout root is a symlink"
    );
    root.canonicalize().context("resolve checkout root")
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

/// One line of `project watch --json`.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum WatchEvent<'a> {
    /// Watching began on these folders.
    Started { directories: &'a [PathBuf] },
    /// A pull pass is running.
    Checking,
    /// A checkout or document was written locally.
    Pulled { code: &'a str, change: Pull<'a> },
    /// One Project's state after a pass.
    Project {
        code: &'a str,
        state: ProjectState,
        /// The Navigator release the Project's repository pins, when its site knows one.
        #[serde(skip_serializing_if = "Option::is_none")]
        navigator_version: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Every Project in the pass was tried.
    Pass { projects: usize },
    /// The workspace's skills and Firm rules were refreshed.
    Skills {
        changes: usize,
        missing: Vec<String>,
    },
    /// No Project checkout or saved Navigator session names a site.
    SiteRequired,
    /// A site's Projects cannot sync until the person signs in there.
    SignInRequired {
        #[serde(skip_serializing_if = "Option::is_none")]
        host: Option<&'a str>,
        message: String,
    },
    /// The pass, or the watch itself, could not run.
    Failed { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProjectState {
    /// The checkout is on the source main.
    Synced,
    /// Local work was kept, so the checkout did not move to the source main.
    LocalWork,
    NeedsAttention,
}

/// Where a pass left one checkout.
#[derive(Debug, PartialEq, Eq)]
enum Checkout {
    Current,
    Cloned,
    Advanced { revision: String },
    LocalWork { behind: usize },
    NoMain,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Pull<'a> {
    Cloned,
    Updated { revision: &'a str },
    Downloaded { path: &'a str },
}

fn emit(json: bool, event: &WatchEvent) {
    if json {
        println!(
            "{}",
            serde_json::to_string(event).expect("events serialize")
        );
    }
}

fn failure_event<'a>(host: Option<&'a str>, error: &anyhow::Error) -> WatchEvent<'a> {
    let message = format!("{error:#}");
    if error.is::<SiteRequired>() {
        WatchEvent::SiteRequired
    } else if remote::needs_sign_in(error) {
        WatchEvent::SignInRequired { host, message }
    } else {
        WatchEvent::Failed { message }
    }
}

fn project_event<'a>(
    code: &'a str,
    navigator_version: Option<&'a str>,
    outcome: &Result<(Checkout, usize)>,
) -> WatchEvent<'a> {
    let (state, message) = match outcome {
        Err(error) => (ProjectState::NeedsAttention, Some(format!("{error:#}"))),
        Ok((_, failed)) if *failed > 0 => (
            ProjectState::NeedsAttention,
            Some(format!("{failed} documents did not download")),
        ),
        Ok((Checkout::NoMain, _)) => (
            ProjectState::NeedsAttention,
            Some("origin has no main bookmark".into()),
        ),
        Ok((Checkout::LocalWork { behind }, _)) => (
            ProjectState::LocalWork,
            Some(format!("kept local work, behind by {behind}")),
        ),
        Ok((Checkout::Current | Checkout::Cloned | Checkout::Advanced { .. }, _)) => {
            (ProjectState::Synced, None)
        }
    };
    WatchEvent::Project {
        code,
        state,
        navigator_version,
        message,
    }
}

impl Checkout {
    fn pull(&self) -> Option<Pull<'_>> {
        match self {
            Self::Cloned => Some(Pull::Cloned),
            Self::Advanced { revision } => Some(Pull::Updated { revision }),
            Self::Current | Self::LocalWork { .. } | Self::NoMain => None,
        }
    }
}

/// Keep polling until Ctrl-C. An unavailable Project or site does not stop the
/// others. Without `host`, each pass covers the sites from workspace manifests
/// and saved sessions. The watch also keeps the workspace's skills current.
/// `json` writes one [`WatchEvent`] per line to stdout for a program to read.
pub async fn run(
    dir: &Path,
    host: Option<&str>,
    checkouts_only: bool,
    json: bool,
    sync_on_stdin: bool,
) -> ExitCode {
    let (send, requests) = mpsc::channel(1);
    if sync_on_stdin {
        // A blocking stdin read must not hold the async runtime open on Ctrl-C.
        std::thread::spawn(move || read_requests(std::io::stdin().lock(), &send));
    }
    let interrupt = Box::pin(tokio::signal::ctrl_c());
    run_until(dir, host, checkouts_only, json, interrupt, requests).await
}

fn read_requests(input: impl BufRead, send: &Sender<()>) {
    for _ in input
        .lines()
        .map_while(Result::ok)
        .filter(|line| line == "sync")
    {
        match send.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(())) => {}
            Err(mpsc::error::TrySendError::Closed(())) => return,
        }
    }
}

/// Resolves when the watch should end: Ctrl-C in the command.
type Interrupt = futures::future::BoxFuture<'static, std::io::Result<()>>;

async fn run_until(
    dir: &Path,
    host: Option<&str>,
    checkouts_only: bool,
    json: bool,
    interrupt: Interrupt,
    requests: Receiver<()>,
) -> ExitCode {
    match watch(dir, host, checkouts_only, json, interrupt, requests).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            emit(json, &failure_event(host, &error));
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn watch(
    dir: &Path,
    host: Option<&str>,
    checkouts_only: bool,
    json: bool,
    interrupt: Interrupt,
    mut requests: Receiver<()>,
) -> Result<()> {
    if let Some(host) = host {
        remote::resolve(Some(host))?;
    } else {
        ensure!(!Sites::read(dir, None)?.hosts.is_empty(), SiteRequired);
    }
    command(Path::new("."), "jj", &["--version"]).await?;
    let dir = ready(dir)?;
    let mut copies = HashMap::new();
    if json {
        emit(
            json,
            &WatchEvent::Started {
                directories: std::slice::from_ref(&dir),
            },
        );
    } else {
        println!("Watching {}", dir.display());
        println!("Checking every 30 seconds. Press Ctrl-C to stop.");
    }
    let mut interval = tokio::time::interval(INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Polling never ends, so only the interrupt answers.
    let polling: futures::future::BoxFuture<'_, std::io::Result<()>> = Box::pin(async {
        let mut skills_synced = None::<tokio::time::Instant>;
        loop {
            let requested = tokio::select! {
                biased;
                Some(()) = requests.recv() => {
                    interval.reset();
                    true
                }
                _ = interval.tick() => false,
            };
            if let Err(error) = poll(&dir, host, &mut copies, checkouts_only, json).await {
                emit(json, &failure_event(host, &error));
                eprintln!("navigator: {error:#}");
            }
            let due = skills_synced.is_none_or(|at| at.elapsed() >= SKILLS_INTERVAL);
            if requested || due {
                refresh_skills(&dir, host, json).await;
                skills_synced = Some(tokio::time::Instant::now());
            }
        }
    });
    let (signal, ..) = futures::future::select_all([interrupt, polling]).await;
    signal.context("listen for Ctrl-C")
}

/// Refresh the workspace's skills and Firm rules from `host`, or its primary site.
async fn refresh_skills(dir: &Path, host: Option<&str>, json: bool) {
    let refreshed = async {
        let sites = Sites::read(dir, host)?;
        let Some(primary) = sites.primary() else {
            return Ok(None);
        };
        Box::pin(super::workspace_skills::sync(dir, primary, false))
            .await
            .map(Some)
    };
    let (changes, missing) = match refreshed.await {
        Ok(Some(report)) => (report.changes.len(), report.missing),
        Ok(None) => return,
        Err(error) => (0, vec![format!("{error:#}")]),
    };
    for item in &missing {
        eprintln!("navigator: skills: {item}");
    }
    emit(json, &WatchEvent::Skills { changes, missing });
}

async fn poll(
    dir: &Path,
    host: Option<&str>,
    copies: &mut HashMap<PathBuf, String>,
    checkouts_only: bool,
    json: bool,
) -> Result<()> {
    emit(json, &WatchEvent::Checking);
    let sites = Sites::read(dir, host)?;
    ensure!(!sites.hosts.is_empty(), SiteRequired);
    let mut tried = BTreeSet::new();
    if let Some(host) = host {
        poll_site(dir, host, &sites, copies, checkouts_only, json, &mut tried).await?;
    }
    let mut failures = Vec::new();
    for site in sites.hosts.iter().filter(|_| host.is_none()) {
        let site = site.as_str();
        let pass = poll_site(dir, site, &sites, copies, checkouts_only, json, &mut tried);
        if let Err(error) = pass.await {
            eprintln!("navigator: {site}: {error:#}");
            // Its checkouts stay on screen, marked as behind.
            let outcome = Err(error);
            for code in sites.owners.iter().filter(|(_, owner)| *owner == site) {
                emit(json, &project_event(code.0, None, &outcome));
                tried.insert(code.0.clone());
            }
            failures.extend(outcome.err().map(|error| (site, error)));
        }
    }
    let projects = tried.len();
    emit(json, &WatchEvent::Pass { projects });
    // An offline site shows on its own Projects; a sign-in needs the person.
    let every_site_failed = failures.len() == sites.hosts.len();
    for (site, error) in &failures {
        if every_site_failed || remote::needs_sign_in(error) {
            emit(json, &failure_event(Some(site), error));
        }
    }
    Ok(())
}

/// Sync one site's Projects, adding each code to `tried`.
async fn poll_site(
    dir: &Path,
    host: &str,
    sites: &Sites,
    copies: &mut HashMap<PathBuf, String>,
    checkouts_only: bool,
    json: bool,
    tried: &mut BTreeSet<String>,
) -> Result<()> {
    let (base, token) = remote::resolve(Some(host))?;
    let mut projects = visible_projects(&base, &token).await?;
    projects.retain(|project| {
        matches!(project.status.as_str(), "open" | "pitch") && sites.syncs(host, &project.code)
    });
    for project in &projects {
        let outcome = async {
            let dir = &ready(dir)?;
            let checkout = sync_checkout(dir, project, &base, &token, false).await?;
            if let Some(change) = checkout.pull() {
                emit(
                    json,
                    &WatchEvent::Pulled {
                        code: &project.code,
                        change,
                    },
                );
            }
            let failed = if checkouts_only {
                0
            } else {
                update_documents(dir, project, &base, &token, copies, json).await?
            };
            Ok((checkout, failed))
        }
        .await;
        let version = project.navigator_version.as_deref();
        emit(json, &project_event(&project.code, version, &outcome));
        tried.insert(project.code.clone());
        if let Err(error) = outcome {
            eprintln!("navigator: Project {}: {error:#}", project.code);
        }
    }
    Ok(())
}

pub(super) async fn visible_projects(base: &str, token: &str) -> Result<Vec<Project>> {
    let client = remote::authenticated_client_builder(base)?
        .timeout(INTERVAL)
        .build()?;
    let body = remote::fetch_project_list(&client, base, token).await?;
    serde_json::from_str(&body).context("read visible Projects")
}

/// Download revisions from the local pointers and count the failures.
async fn update_documents(
    dir: &Path,
    project: &Project,
    base: &str,
    token: &str,
    copies: &mut HashMap<PathBuf, String>,
    json: bool,
) -> Result<usize> {
    let root = dir.join(&project.code);
    let code = &project.code;
    let client = DocumentClient::with_credential(base.to_owned(), token.to_owned(), code).await?;
    let blobs = root.join("blobs");
    ensure!(
        !std::fs::symlink_metadata(&blobs).is_ok_and(|metadata| metadata.is_symlink()),
        "refusing a symlinked blobs directory"
    );
    let mut failed = 0;
    for pointer in crate::document_read::discover_pointers(&root)? {
        match hydrate(&root, &pointer, &client, copies).await {
            Ok(Some(target)) => {
                let path = target.strip_prefix(&root)?.to_string_lossy();
                emit(
                    json,
                    &WatchEvent::Pulled {
                        code,
                        change: Pull::Downloaded { path: &path },
                    },
                );
                if !json {
                    println!("Downloaded {}", pointer.display());
                }
            }
            Ok(None) => {}
            Err(error) => {
                failed += 1;
                eprintln!(
                    "navigator: Project {code}, {}: {error:#}",
                    pointer.display()
                );
            }
        }
    }
    Ok(failed)
}

async fn sync_checkout(
    dir: &Path,
    project: &Project,
    base: &str,
    token: &str,
    release: bool,
) -> Result<Checkout> {
    let url = verified_project_origin(project, base, token).await?;
    if release {
        let root = dir.join(&project.code);
        if root.join(".git").exists() {
            verify_release_remotes(&root, url)?;
        }
    }
    let outcome = update_checkout(dir, project, url, base).await?;
    if !release {
        let checkout = dir.join(&project.code);
        if let Err(error) =
            crate::mail::provider_settings::sync_project_route(&checkout, base, token, project.id)
                .await
        {
            eprintln!("navigator: Project {} mail route: {error:#}", project.code);
        }
    }
    Ok(outcome)
}

pub(super) async fn verified_project_origin<'a>(
    project: &'a Project,
    base: &str,
    token: &str,
) -> Result<&'a str> {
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
    Ok(url)
}

async fn update_checkout(dir: &Path, project: &Project, url: &str, base: &str) -> Result<Checkout> {
    let root = dir.join(&project.code);
    let cloned = ensure_checkout_exists(dir, project, url, base).await?;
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
    // Fetch only the Project's recorded repository. An existing checkout
    // may retain a contributor's personal fork.
    let fetch = [
        "--ignore-working-copy",
        "--config",
        "git.abandon-unreachable-commits=false",
        "git",
        "fetch",
        "--remote",
        "origin",
    ];
    check_push_destinations(&root, url)?;
    command(&root, "jj", &fetch).await?;
    let checkout = advance_clean_checkout(&root, &project.code).await?;
    if cloned && checkout == Checkout::Current {
        return Ok(Checkout::Cloned);
    }
    Ok(checkout)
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
        advance_clean_checkout(root, branch).await?;
        return Ok(());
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

/// Move an empty working copy whose parent is an earlier commit of main to its
/// tip, however many passes ago it fell behind.
async fn advance_clean_checkout(root: &Path, code: &str) -> Result<Checkout> {
    let main = checkout_commit(root, "present(main@origin)").await?;
    let parent = checkout_commit(root, "parents(@)").await?;
    if main == parent {
        return Ok(Checkout::Current);
    }
    if main.is_empty() {
        eprintln!("Skipped {code}: origin has no main bookmark");
        return Ok(Checkout::NoMain);
    }
    let clean = git_working_copy_clean(root).await?;
    if clean
        && git_output(root, &["merge-base", "--is-ancestor", &parent, &main])
            .await?
            .status
            .success()
    {
        let source = format!(
            r#"@ & empty() & ~conflicts() & children({parent}) & heads(@::) & ~bookmarks() & ~tags() & description(exact:"")"#
        );
        if !checkout_commit(root, &source).await?.is_empty() {
            // Re-evaluate the selection after jj snapshots the working copy,
            // so an edit between the Git status check and rebase is retained.
            command(root, "jj", &["rebase", "-r", &source, "--onto", &main]).await?;
            if checkout_commit(root, "parents(@)").await? == main {
                eprintln!("Updated {code}");
                return Ok(Checkout::Advanced { revision: main });
            }
        }
    }
    let behind = checkout_commit(root, "main@origin ~ ::parents(@)").await?;
    let behind = behind.lines().count();
    eprintln!("Skipped {code}: kept local checkout, behind by {behind}");
    Ok(Checkout::LocalWork { behind })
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
) -> Result<bool> {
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
        return Ok(true);
    }
    Ok(false)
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
    let port = match url.scheme() {
        "https" => url.port(),
        "ssh" => url.port().filter(|port| *port != 22),
        _ => return None,
    };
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
pub(super) fn verify_release_remotes(dir: &Path, primary: &str) -> Result<()> {
    use super::lifecycle::git_text;

    let fetch = configured_remote_urls(dir, "remote.origin.url")?;
    ensure!(
        !fetch.is_empty() && fetch.lines().all(|url| same_repository(url, primary)),
        "local origin differs from the recorded Project repository; set origin to its URL before retrying"
    );
    let push = configured_remote_urls(dir, "remote.origin.pushurl")?;
    let push = if push.is_empty() { &fetch } else { &push };
    ensure!(
        push.lines().all(|url| same_repository(url, primary)),
        "origin has an unexpected push destination; review the Project's current forge authority before retrying"
    );
    ensure!(
        git_text(dir, &["remote", "get-url", "--all", "origin"])? == fetch.trim_end()
            && git_text(dir, &["remote", "get-url", "--push", "--all", "origin"])?
                == push.trim_end(),
        "release checkout destination is rewritten by Git"
    );
    Ok(())
}

fn check_push_destinations(root: &Path, url: &str) -> Result<()> {
    let configured = super::lifecycle::git(
        root,
        &["config", "--local", "--get-all", "remote.origin.pushurl"],
    )?;
    ensure!(
        configured.status.success() || configured.status.code() == Some(1),
        "could not inspect origin push URLs"
    );
    ensure!(
        String::from_utf8(configured.stdout)?
            .lines()
            .all(|configured| same_repository(configured, url)),
        "origin has an unexpected push destination; review the Project's current forge authority before retrying"
    );
    Ok(())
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
    let executable = if program == "jj" {
        super::jj::program()
    } else {
        program.into()
    };
    let output = tokio::process::Command::new(executable)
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
    match std::fs::File::open(path) {
        Ok(file) => crate::downloads::sha256_reader(file).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn hydrate(
    root: &Path,
    relative: &Path,
    client: &DocumentClient,
    copies: &mut HashMap<PathBuf, String>,
) -> Result<Option<PathBuf>> {
    let pointer_path = root.join(relative);
    ensure_document_path_is_safe(root, &pointer_path, true, true)?;
    let Some(pointer) = read_pointer(&pointer_path)? else {
        return Ok(None);
    };
    let target = pull_target(root, relative)?;
    ensure_pull_target_is_safe(root, &target)?;
    raw_document_is_git_ignored(root, &target)?;
    let current = digest(&target)?;
    let expected = &pointer.current_version.sha256;
    if current.as_ref() == Some(expected) {
        copies.insert(target, expected.clone());
        return Ok(None);
    }
    ensure!(
        current.is_none() || current.as_ref() == copies.get(&target),
        "local document differs from the last verified copy; left in place"
    );
    let parent = target
        .parent()
        .expect("invariant: a pull target is a file below the checkout");
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".navigator-pull-")
        .suffix(".local")
        .tempfile_in(parent)?;
    raw_document_is_git_ignored(root, staged.path())?;
    let size = u64::try_from(pointer.current_version.size_bytes)?;
    if let Some(authority) = pointer.authority_id {
        staged.write_all(&client.download_authority_archive(authority).await?)?;
    } else {
        let mut response = client
            .download_revision_response(pointer.current_version.asset_id)
            .await?;
        let mut remaining = size;
        while let Some(chunk) = response.chunk().await.context("read revision bytes")? {
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .context("download does not match the document pointer")?;
            staged.write_all(&chunk)?;
        }
    }
    let staged_file = staged.as_file_mut();
    staged_file.rewind()?;
    ensure!(
        staged_file.metadata()?.len() == size
            && crate::downloads::sha256_reader(staged_file)? == *expected,
        "download does not match the document pointer"
    );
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
    copies.insert(target.clone(), expected.clone());
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use uuid::Uuid;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The shared Jujutsu stand-in, extended with the rebase and bookmark
    /// reads a sync performs, so these tests run where Jujutsu is absent.
    fn jj_stand_in() -> (
        crate::test_paths::Override,
        crate::projects::test_login::JjStandIn,
        tempfile::TempDir,
    ) {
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
        let path = crate::test_paths::Override::new(&crate::test_paths::JJ, jj);
        (path, shared, bin)
    }

    #[tokio::test]
    async fn sync_clones_colocated_jj_refuses_a_foreign_push_url_and_preserves_dirty_work(
    ) -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, other) = seed_checkout_forges(&dir, "site.example.test").await?;
        let sync = || {
            super::update_checkout(
                &dir,
                &project,
                origin.to_str().unwrap(),
                "https://site.example.test",
            )
        };
        assert_eq!(sync().await?.pull(), Some(Pull::Cloned));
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
        assert_eq!(urls.trim(), origin.to_str().unwrap());
        let push_url = |url: &Path| {
            let (checkout, url) = (checkout.clone(), url.to_str().unwrap().to_owned());
            async move {
                let args = ["config", "--replace-all", "remote.origin.pushurl", &url];
                command(&checkout, "git", &args).await
            }
        };
        push_url(&other).await?;
        assert!(sync()
            .await
            .unwrap_err()
            .to_string()
            .contains("unexpected push destination"));
        push_url(&origin).await?;
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        let updated = sync().await?;
        let main = checkout_commit(&checkout, "main@origin").await?;
        assert_eq!(updated.pull(), Some(Pull::Updated { revision: &main }));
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
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, _) = seed_checkout_forges(&dir, "site.example.test").await?;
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
        let other = dir.join("other.git");
        let seed = dir.join("seed");
        std::fs::create_dir(&seed)?;
        for bare in [&origin, &other] {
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
        )
        .unwrap();
        std::fs::create_dir_all(seed.join(".agents/skills/fixture"))?;
        std::fs::write(seed.join(SKILL_PATH), SKILL_BYTES)?;
        command(&seed, "git", &["add", "navigator.yaml", SKILL_PATH]).await?;
        command(&seed, "git", &["commit", "-m", "fixture"]).await?;
        for bare in [&origin, &other] {
            command(&seed, "git", &["push", bare.to_str().unwrap(), "main"]).await?;
        }
        let project = Project {
            id: uuid::Uuid::nil(),
            code: "matter".into(),
            status: "pitch".into(),
            repository_url: Some(origin.to_str().unwrap().into()),
            navigator_version: None,
        };
        Ok((project, origin, other))
    }

    #[tokio::test]
    async fn source_sync_clones_refreshes_and_preserves_local_work() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let fixture = temp.path().canonicalize()?;
        let (_, origin, other) = seed_checkout_forges(&fixture, "site.example.test").await?;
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
        let error = sync_navigator_source(&workspace, other.to_str().unwrap())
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
            )
            .unwrap();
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
        ])).unwrap();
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
            navigator_version: None,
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
        for (remotes, expected) in [(
            json!({"origin": MIRROR}),
            "repository inventory changed; retry sync",
        )] {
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
            update_checkout(&dir, &project, GITHUB, SITE)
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

    /// Only an https or ssh remote with a plain path names a repository: an
    /// escaped or relative path, another transport, a query, a fragment, and
    /// an embedded password each identify nothing.
    #[test]
    fn a_remote_with_an_ambiguous_path_or_transport_identifies_no_repository() {
        let plain = "https://forge.example.test/example/sample-matter";
        assert!(repository_identity(plain).is_some());
        for remote in [
            "https://forge.example.test/example/sample%2Dmatter",
            "https://forge.example.test/example/../sample-matter",
            "git://forge.example.test/example/sample-matter",
            "https://forge.example.test/example/sample-matter?ref=main",
            "https://forge.example.test/example/sample-matter#readme",
            "https://reader:word@forge.example.test/example/sample-matter",
        ] {
            assert_eq!(repository_identity(remote), None, "{remote}");
            assert!(!same_repository(remote, plain), "{remote}");
        }
    }

    #[test]
    fn release_origin_accepts_recorded_repository_aliases_and_refuses_rewrites() -> Result<()> {
        let primary = "https://forge.example.test/example/sample-matter";
        let ssh = "git@forge.example.test:example/sample-matter.git";
        let alias = "https://reader@FORGE.EXAMPLE.TEST/example/sample-matter.git/";
        let fixture = checkout(MANIFEST, Some(ssh));
        let root = fixture.path();
        let git = |args: &[&str]| super::super::lifecycle::git_text(root, args);

        git(&["config", "--local", "--add", "remote.origin.pushurl", ssh])?;
        git(&["config", "--local", "--add", "remote.origin.pushurl", alias])?;
        verify_release_remotes(root, primary)?;
        assert!(!same_repository(
            "ssh://git@forge.example.test:2222/example/sample-matter",
            primary
        ));

        let rule = "url.https://other.example.test/.insteadOf";
        git(&["config", "--local", rule, "git@forge.example.test:"])?;
        let error = verify_release_remotes(root, primary).unwrap_err();
        assert!(error.to_string().contains("rewritten by Git"));
        git(&["config", "--local", "--unset", rule])?;

        let other = "https://forge.example.test/other/sample-matter";
        git(&["config", "--local", "--add", "remote.origin.pushurl", other])?;
        let error = verify_release_remotes(root, primary).unwrap_err();
        assert!(error.to_string().contains("unexpected push destination"));

        git(&["remote", "set-url", "origin", other])?;
        let error = verify_release_remotes(root, primary).unwrap_err();
        assert!(error.to_string().contains("local origin differs"));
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
            run_sync(Some(&host), &root, true, false).await,
            ExitCode::SUCCESS
        );
        assert!(!root.exists(), "a dry run writes nothing");
        std::fs::create_dir_all(root.join("closed-matter")).unwrap();
        let issues = sync_once(&host, None, &root, false, None).await.unwrap();
        assert!(issues.contains_key("sample-matter"));
        assert!(root.join("AGENTS.md").is_file());
        assert!(root.join("closed-matter").is_dir());
        assert_eq!(
            run_sync(Some(&host), &root, false, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run_sync(Some(&host), &root, true, false).await,
            ExitCode::SUCCESS
        );

        let error = sync_project(Some(&host), "closed-matter", &root)
            .await
            .unwrap_err();
        assert!(format!("{error:#}")
            .contains("opened Project is absent from the active participation inventory"));

        poll(&root, Some(&host), &mut HashMap::new(), false, true)
            .await
            .unwrap();

        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let error = sync_once(&host, None, &link, false, None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "checkout root is a symlink");

        let signed_out = Some("signed-out.example.test");
        assert_eq!(
            run(&root, signed_out, false, true, false).await,
            ExitCode::from(2)
        );
        assert_eq!(
            run_sync(Some("signed-out.example.test"), &root, true, false).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn sync_clones_an_active_project_then_leaves_its_local_work_alone() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::sync_clones_an_active_project_then_leaves_its_local_work_alone"
        )) {
            return Ok(());
        }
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
        poll(&root, Some(&host), &mut HashMap::new(), false, true).await?;
        let checkout = root.join("matter");
        assert!(checkout.join(".jj").is_dir());
        assert_eq!(std::fs::read(checkout.join(SKILL_PATH))?, SKILL_BYTES);
        let configured = command(&checkout, "git", &["config", "--get", "remote.origin.url"]);
        assert_eq!(configured.await?.trim(), url);

        sync_project(Some(&host), "matter", &root).await?;
        poll(
            &root.canonicalize()?,
            Some(&host),
            &mut HashMap::new(),
            false,
            false,
        )
        .await?;

        std::fs::write(checkout.join("local.txt"), "unfinished work")?;
        assert_eq!(
            run_sync(Some(&host), &root, false, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "unfinished work"
        );

        // The watch reports that checkout on each pass and keeps running.
        let watching = tokio::time::timeout(
            Duration::from_millis(500),
            watch(
                &root,
                Some(&host),
                false,
                true,
                Box::pin(std::future::pending()),
                mpsc::channel(1).1,
            ),
        );
        assert!(watching.await.is_err(), "the watch runs until interrupted");

        // A document that cannot be downloaded is counted, not fatal.
        let dir = root.canonicalize()?;
        std::fs::write(checkout.join(".gitignore"), "/documents/\n")?;
        std::fs::create_dir_all(checkout.join("blobs"))?;
        let video = vec![b'x'; 384 * 1024];
        let sha256 = model::documents::sha256_hex(&video);
        let size = video.len();
        let pointer = format!(
            "kind: unclassified\nvisibility: client\ncurrent_version:\n  version: 1\n  \
             asset_id: {id}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha256}\n  size_bytes: {size}\n",
        );
        std::fs::write(checkout.join("blobs/sample.mp4.yaml"), pointer)?;
        let (base, token) = remote::resolve(Some(&host))?;
        let project = visible_projects(&base, &token).await?.remove(0);
        let mut copies = HashMap::new();
        let failed = update_documents(&dir, &project, &base, &token, &mut copies, false).await?;
        assert_eq!(failed, 1);
        assert!(copies.is_empty());
        poll(&dir, Some(&host), &mut copies, true, true).await?;
        let target = checkout.join("documents/sample.mp4");
        assert!(!target.exists());
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/matter/documents/{id}/download"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_raw(video.clone(), "video/mp4"))
            .expect(2)
            .mount(&server)
            .await;
        poll(&dir, Some(&host), &mut copies, false, true).await?;
        poll(&dir, Some(&host), &mut copies, false, true).await?;
        assert_one_shot_sync_downloads_and_preserves_edits(&dir, &host, &target, &video).await?;

        // A release sync refuses the same checkout while Git rewrites its
        // destination, and leaves out a Project the release did not select.
        for (selected, refused) in [("matter", 1), ("another-matter", 0)] {
            let selected = std::collections::BTreeSet::from([selected.to_owned()]);
            let issues = sync_release_checkouts(&host, &dir, &selected).await?;
            assert_eq!(issues.len(), refused);
            assert!(issues.values().all(|issue| issue.contains("rewritten")));
        }
        Ok(())
    }

    async fn assert_one_shot_sync_downloads_and_preserves_edits(
        dir: &Path,
        host: &str,
        target: &Path,
        video: &[u8],
    ) -> Result<()> {
        std::fs::remove_file(target)?;
        assert_eq!(
            run_sync(Some(host), dir, true, false).await,
            ExitCode::SUCCESS
        );
        assert!(!target.exists());
        assert_eq!(
            run_sync(Some(host), dir, false, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(std::fs::read(target)?, video);
        std::fs::write(target, "local edit")?;
        assert_eq!(
            run_sync(Some(host), dir, false, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(std::fs::read_to_string(target)?, "local edit");
        Ok(())
    }

    /// A rebase jj declines leaves the checkout where it was, counted as behind.
    #[tokio::test]
    async fn a_checkout_jj_does_not_move_is_kept_and_counted() -> Result<()> {
        let jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, _) = seed_checkout_forges(&dir, "site.example.test").await?;
        let url = origin.to_str().unwrap();
        let base = "https://site.example.test";
        super::update_checkout(&dir, &project, url, base).await?;
        let checkout = dir.join("matter");
        let previous = checkout_commit(&checkout, "main@origin").await?;
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        command(&checkout, "jj", &["git", "fetch", "--remote", "origin"]).await?;
        let declining = jj.2.path().join("jj");
        let script = std::fs::read_to_string(&declining)?;
        let selected = r#""log "*"-r @ & empty() "*) "#;
        // jj either declines the rebase or selects no revision to move.
        for (answer, silent) in [
            (
                "exec git merge --quiet --ff-only origin/main".to_owned(),
                "exit 0".to_owned(),
            ),
            (
                format!("{selected}exec git rev-parse HEAD"),
                format!("{selected}exit 0"),
            ),
        ] {
            assert!(script.contains(&answer));
            std::fs::write(&declining, script.replace(&answer, &silent))?;
            let outcome = super::advance_clean_checkout(&checkout, "matter").await?;
            assert!(matches!(outcome, Checkout::LocalWork { behind: 1.. }));
            assert_eq!(checkout_commit(&checkout, "parents(@)").await?, previous);
        }
        Ok(())
    }

    /// A release sync updates the checkout whose origin is the recorded one.
    #[tokio::test]
    async fn a_release_sync_updates_a_checkout_on_its_recorded_origin() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_release_sync_updates_a_checkout_on_its_recorded_origin"
        )) {
            return Ok(());
        }
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let server = MockServer::start().await;
        let (mut project, origin, _) = seed_checkout_forges(&dir, &server.uri()).await?;
        // SSH reaches the local bare repository, so no Git rewrite is needed.
        let ssh = format!("exec git upload-pack '{}'", origin.display());
        crate::media_transcribe::tests::fake_tool(&dir, "ssh-stand-in", &ssh);
        std::env::set_var("GIT_SSH_COMMAND", dir.join("ssh-stand-in"));
        std::env::set_var("GIT_SSH_VARIANT", "simple");
        let url = "ssh://git@forge.example.test/sample-firm/matter";
        project.repository_url = Some(url.into());
        let door = format!("/app/api/projects/{}", project.id);
        let status = json!({"repository_remotes": {"origin": url}});
        answer(&server, "GET", &door, 200, status).await;
        for expected in [Checkout::Cloned, Checkout::Current] {
            let synced = sync_checkout(&dir, &project, &server.uri(), "test-token", true).await?;
            assert_eq!(synced, expected);
        }
        assert!(dir.join("matter/.jj").is_dir());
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
            )
.unwrap();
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
                assert_eq!(
                    hydrate(root, relative, &client, &mut copies).await?,
                    Some(target.clone())
                );
                assert_eq!(hydrate(root, relative, &client, &mut copies).await?, None);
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
            navigator_version: None,
        }];
        let report = checkout_preview(&missing, "https://site.example.test", projects).unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].checkout, CheckoutState::NeedsAttention);
        assert!(!report[0].source_repository_configured);
        let blocked = temp.path().join("blocked");
        std::fs::create_dir(&blocked)?;
        let hidden = blocked.join("root");
        std::fs::create_dir(&hidden)?;
        let _blocked = crate::files::Locked::with_mode(&blocked, 0o000);
        let error = checkout_preview(&hidden, "https://site.example.test", Vec::new())
            .err()
            .expect("expected error");
        assert!(
            format!("{error:#}").contains("inspect checkout root"),
            "{error:#}"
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
        let file = temp.path().join("file");
        std::fs::write(&file, "synthetic")?;
        let error = digest(&file.join("child")).unwrap_err();
        let kind = error.downcast_ref::<std::io::Error>().unwrap().kind();
        assert_eq!(kind, std::io::ErrorKind::NotADirectory);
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
        let pointer = format!(
            "visibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 4\n",
            "ab".repeat(32)
        );
        let archive_pointer = format!("kind: \"\"\nauthority_id: {authority}\n{pointer}");
        std::fs::write(root.join(relative), archive_pointer)?;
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
        let revision_pointer = format!("kind: unclassified\n{pointer}");
        std::fs::write(root.join(relative), revision_pointer)?;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/sample-matter/documents/{asset}/download"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string("too long"))
            .mount(&server)
            .await;
        let error = hydrate(root, relative, &client, &mut copies)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not match the document pointer"),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read_dir(root.join("documents/exhibits"))?.count(),
            0
        );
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
        let error =
            check_push_destinations(root.path(), "https://github.com/example/matter").unwrap_err();
        assert!(format!("{error:#}").contains("could not inspect origin push URLs"));
        let _broken = crate::projects::test_git::break_command(&["config", "--local", "--get-all"]);
        assert!(
            check_push_destinations(root.path(), "https://forge.example.test/example/matter")
                .is_err()
        );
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
        let error = update_checkout(&dir, &project, GITHUB, SITE)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Git metadata is a symlink");
        let blocked = dir.join("blocked");
        std::fs::create_dir(&blocked)?;
        let _blocked = crate::files::Locked::with_mode(&blocked, 0o000);
        let error = prepare_jj(&blocked).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("inspect jj metadata"),
            "{error:#}"
        );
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

    #[test]
    fn json_events_name_each_state_a_reader_acts_on() {
        let line = |event: &WatchEvent| serde_json::to_value(event).unwrap();
        let project = |outcome| line(&project_event("sample", Some("26.12.1"), &outcome));
        for (outcome, state, message) in [
            (Ok((Checkout::Current, 0)), "synced", json!(null)),
            (
                Ok((Checkout::LocalWork { behind: 2 }, 0)),
                "local_work",
                json!("kept local work, behind by 2"),
            ),
            (
                Ok((Checkout::NoMain, 0)),
                "needs_attention",
                json!("origin has no main bookmark"),
            ),
            (
                Ok((Checkout::Current, 3)),
                "needs_attention",
                json!("3 documents did not download"),
            ),
            (Err(anyhow!("offline")), "needs_attention", json!("offline")),
        ] {
            let event = project(outcome);
            assert_eq!(event["event"], "project");
            assert_eq!(event["code"], "sample");
            assert_eq!(event["navigator_version"], "26.12.1");
            assert_eq!(event["state"], state);
            assert_eq!(event["message"], message);
        }
        let directories = &[PathBuf::from("/synthetic")];
        assert_eq!(
            line(&WatchEvent::Started { directories }),
            json!({"event": "started", "directories": directories})
        );
        assert_eq!(line(&WatchEvent::Checking), json!({"event": "checking"}));
        let pulled = line(&WatchEvent::Pulled {
            code: "sample",
            change: Pull::Updated { revision: "abcdef" },
        });
        assert_eq!(
            pulled,
            json!({"event": "pulled", "code": "sample", "change": {"kind": "updated", "revision": "abcdef"}})
        );
        assert_eq!(
            line(&WatchEvent::Pass { projects: 1 }),
            json!({"event": "pass", "projects": 1})
        );
        assert_eq!(line(&failure_event(None, &anyhow!("x")))["event"], "failed");
        assert_eq!(
            line(&failure_event(None, &SiteRequired.into())),
            json!({"event": "site_required"})
        );
        let signed_out = remote::resolve(Some("signed-out.example.test")).unwrap_err();
        assert_eq!(
            line(&failure_event(Some("two.example.test"), &signed_out))["event"],
            "sign_in_required"
        );
    }

    #[tokio::test]
    async fn poll_checkouts_only_keeps_going_when_a_project_cannot_sync() {
        let inventory = json!([
            {"id": Uuid::now_v7(), "code": "Not A Code", "status": "open"},
            {"id": Uuid::now_v7(), "code": "sample-matter", "status": "pitch"}
        ]);
        let (server, _login) = site(inventory).await;
        let root = tempfile::tempdir().expect("temp");
        poll(
            root.path(),
            Some(&server.uri()),
            &mut HashMap::new(),
            true,
            true,
        )
        .await
        .expect("poll continues");
    }

    #[tokio::test]
    async fn a_cloned_manifest_for_another_host_or_project_is_not_published() -> Result<()> {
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
    async fn a_stand_in_jj_clone_fetches_origin_and_keeps_local_work() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, _) = seed_checkout_forges(&dir, "site.example.test").await?;
        let origin_url = origin.to_str().unwrap();
        let sync = || update_checkout(&dir, &project, origin_url, "https://site.example.test");
        assert_eq!(sync().await?, Checkout::Cloned);
        let checkout = dir.join("matter");
        assert!(checkout.join(".jj").is_dir());
        let first = checkout_commit(&checkout, "present(main@origin)").await?;
        std::fs::write(checkout.join("local.txt"), "unfinished work")?;
        std::fs::write(dir.join("seed/server.txt"), "first")?;
        publish_checkout_change(&dir, &origin).await?;
        assert!(matches!(sync().await?, Checkout::LocalWork { behind: 1 }));
        assert_ne!(
            checkout_commit(&checkout, "present(main@origin)").await?,
            first
        );
        assert!(!checkout.join("server.txt").exists());
        assert_eq!(
            std::fs::read_to_string(checkout.join("local.txt"))?,
            "unfinished work"
        );
        // Once the work is gone the next pass catches up, though main was
        // already fetched while the work held the checkout.
        std::fs::remove_file(checkout.join("local.txt"))?;
        assert!(matches!(sync().await?, Checkout::Advanced { .. }));
        assert!(checkout.join("server.txt").exists());
        assert_eq!(sync().await?, Checkout::Current);
        Ok(())
    }

    #[tokio::test]
    async fn a_stand_in_jj_colocates_a_clean_git_checkout_and_fetches_origin_only() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let (project, origin, _) = seed_checkout_forges(&dir, "site.example.test").await?;
        let origin_url = origin.to_str().unwrap();
        command(&dir, "git", &["clone", "--quiet", origin_url, "matter"]).await?;
        let checkout = dir.join("matter");
        std::fs::write(checkout.join("untracked.txt"), "local")?;
        let sync = || update_checkout(&dir, &project, origin_url, "https://site.example.test");
        let error = sync().await.unwrap_err();
        assert!(error.to_string().contains("local work"), "{error:#}");
        assert!(!checkout.join(".jj").exists());
        std::fs::remove_file(checkout.join("untracked.txt"))?;
        assert_eq!(sync().await?, Checkout::Current);
        assert!(checkout.join(".jj").is_dir());
        assert_eq!(
            checkout_commit(&checkout, "present(main@origin)").await?,
            checkout_commit(&checkout, "parents(@)").await?
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_release_checkout_refreshes_only_from_its_verified_source() -> Result<()> {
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

    #[tokio::test]
    async fn the_source_sync_previews_its_path_and_refuses_a_file_workspace() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(run_source_sync(temp.path(), true).await, ExitCode::SUCCESS);
        let file = temp.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert_eq!(run_source_sync(&file, false).await, ExitCode::FAILURE);
        let occupied = temp.path().join("occupied");
        std::fs::create_dir_all(&occupied).unwrap();
        std::fs::write(occupied.join("Navigator"), "").unwrap();
        let error = sync_navigator_source(&occupied, NAVIGATOR_SOURCE)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not a directory"), "{error:#}");
        // A workspace whose entries cannot be inspected is not an empty one.
        let sealed = temp.path().join("sealed");
        std::fs::create_dir(&sealed).unwrap();
        let mode = |bits| {
            let bits = std::os::unix::fs::PermissionsExt::from_mode(bits);
            std::fs::set_permissions(&sealed, bits).unwrap();
        };
        mode(0o000);
        let refused = sync_navigator_source(&sealed, NAVIGATOR_SOURCE).await;
        mode(0o755);
        assert_eq!(
            refused.unwrap_err().to_string(),
            "inspect Navigator source path"
        );
    }

    #[tokio::test]
    async fn a_checkout_only_poll_and_an_unusable_sync_root_report_each_failure() {
        let inventory = json!([{"id": Uuid::new_v4(), "code": "sample-matter", "status": "open"}]);
        let (server, _login) = site(inventory).await;
        let host = server.uri();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkouts");
        std::fs::create_dir_all(&root).unwrap();
        poll(&root, Some(&host), &mut HashMap::new(), true, false)
            .await
            .unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert_eq!(
            run_sync(Some(&host), &link, false, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run_sync(Some("signed-out.example.test"), &root, false, false).await,
            ExitCode::FAILURE
        );
    }

    /// A closed Project's checkout stays on disk untouched.
    #[tokio::test]
    async fn a_closed_checkout_is_retained() {
        let inventory =
            json!([{"id": Uuid::new_v4(), "code": "closed-matter", "status": "closed"}]);
        let (server, _login) = site(inventory).await;
        let host = server.uri();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkouts");
        let manifest = root.join("closed-matter/navigator.yaml");
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        let contents = format!("project:\n  name: closed-matter\n  host: {host}\n");
        std::fs::write(&manifest, contents).unwrap();
        let issues = sync_once(&host, None, &root, false, None).await.unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert!(manifest.is_file());
    }

    #[tokio::test]
    async fn an_unreadable_inventory_fails_the_sync_and_its_preview() {
        let server = wiremock::MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            run_sync(Some(&server.uri()), temp.path(), true, false).await,
            ExitCode::from(2)
        );
        assert_eq!(
            run_sync(Some(&server.uri()), temp.path(), false, false).await,
            ExitCode::FAILURE
        );
    }

    /// A verified copy is remembered without a download, and Git in a missing folder is named.
    #[tokio::test]
    async fn bytes_matching_their_pointer_are_adopted_without_a_download() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let error = git_output(&dir.join("absent"), &["status"])
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "run git status");

        let server = MockServer::start().await;
        let project = Uuid::new_v4();
        let inventory = json!([{"id": project, "code": "sample-matter"}]);
        answer(&server, "GET", "/app/api/projects", 200, inventory).await;
        let client =
            DocumentClient::with_credential(server.uri(), "synthetic".into(), "sample-matter")
                .await?;
        command(&dir, "git", &["init", "--quiet"]).await?;
        std::fs::write(dir.join(".gitignore"), "/documents/\n")?;
        std::fs::create_dir_all(dir.join("documents"))?;
        std::fs::create_dir_all(dir.join("blobs"))?;
        std::fs::write(dir.join("documents/note.pdf"), "same bytes")?;
        let digest = model::documents::sha256_hex(b"same bytes");
        std::fs::write(
            dir.join("blobs/note.pdf.yaml"),
            format!(
                "kind: unclassified\nvisibility: client\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {digest}\n  size_bytes: 10\n",
                Uuid::new_v4()
            ),
        )
.unwrap();
        let mut copies = HashMap::new();
        hydrate(&dir, Path::new("blobs/note.pdf.yaml"), &client, &mut copies).await?;
        assert_eq!(copies.values().collect::<Vec<_>>(), [&digest]);
        Ok(())
    }

    #[tokio::test]
    async fn a_checkout_path_below_a_file_is_refused() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let file = dir.join("file");
        std::fs::write(&file, "")?;
        let error =
            sync_navigator_source(&file.join("below"), "https://forge.example.test/a/b.git").await;
        assert!(error.is_err());
        let error = watch(
            &file.join("below"),
            Some("http://127.0.0.1:1"),
            true,
            false,
            Box::pin(std::future::pending()),
            mpsc::channel(1).1,
        )
        .await;
        assert!(error.is_err());
        Ok(())
    }

    /// A pass that cannot read the inventory is reported and the watch goes
    /// on until its interrupt, which ends it successfully.
    #[tokio::test]
    async fn a_failed_pass_does_not_end_the_watch_but_an_interrupt_does() {
        let _jj = jj_stand_in();
        let server = std::sync::Arc::new(MockServer::start().await);
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkouts");
        for (json, passes) in [(false, 1), (true, 2)] {
            let site = server.clone();
            let interrupt = Box::pin(async move {
                while site.received_requests().await.unwrap().len() < passes {
                    tokio::task::yield_now().await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(())
            });
            let host = server.uri();
            let ended = run_until(
                &root,
                Some(&host),
                true,
                json,
                interrupt,
                mpsc::channel(1).1,
            )
            .await;
            assert_eq!(ended, ExitCode::SUCCESS);
        }
        assert!(root.is_dir());
        let failed = Box::pin(async { Err(std::io::Error::other("no signal handler")) });
        let host = server.uri();
        let ended = run_until(&root, Some(&host), true, true, failed, mpsc::channel(1).1).await;
        assert_eq!(ended, ExitCode::from(2));
    }

    /// The Firm files refresh on the first pass and on request, not on every pass.
    #[tokio::test]
    async fn a_routine_pass_between_refreshes_leaves_the_firm_files_alone() {
        let _jj = jj_stand_in();
        let (server, _login) = site(json!([])).await;
        let host = server.uri();
        let root = tempfile::tempdir().unwrap();
        checkout_naming(root.path(), "one", &host);
        let (send, requests) = mpsc::channel(1);
        let interrupt = Box::pin(async move {
            let count = async |route: &str| {
                let requests = server.received_requests().await.unwrap();
                requests.iter().filter(|r| r.url.path() == route).count()
            };
            let reached = async |route: &str, wanted: usize| {
                while count(route).await < wanted {
                    tokio::task::yield_now().await;
                }
            };
            let (pass, refresh) = ("/app/api/projects", "/app/api/firm-libraries");
            reached(refresh, 1).await;
            tokio::time::pause();
            tokio::time::advance(INTERVAL).await;
            tokio::time::resume();
            reached(pass, 2).await;
            send.send(()).await.unwrap();
            reached(refresh, 2).await;
            assert_eq!(count(pass).await, 3, "the routine pass did not refresh");
            Ok(())
        });
        let watching = watch(root.path(), Some(&host), true, true, interrupt, requests);
        // The clock moves one interval during the watch.
        let limit = INTERVAL + Duration::from_secs(20);
        tokio::time::timeout(limit, watching)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_manual_request_runs_another_pass_without_waiting_for_the_interval() -> Result<()> {
        let _jj = jj_stand_in();
        let (server, _login) = site(json!([])).await;
        let root = tempfile::tempdir()?;
        let host = server.uri();
        let (send, requests) = mpsc::channel(1);
        let interrupt = Box::pin(async move {
            while server.received_requests().await.unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
            read_requests(&b"unknown\nsync\nsync\n"[..], &send);
            while server.received_requests().await.unwrap().len() < 2 {
                tokio::task::yield_now().await;
            }
            Ok(())
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            watch(root.path(), Some(&host), true, true, interrupt, requests),
        )
        .await??;
        // A watch pinned to one site refreshes the Firm files too.
        assert!(root.path().join(".agents/skills").is_dir());
        Ok(())
    }

    fn checkout_naming(root: &Path, code: &str, host: &str) {
        let dir = root.join(code);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = format!("version: 26.12.25\nproject:\n  host: {host}\n  name: {code}\n");
        std::fs::write(dir.join("navigator.yaml"), manifest).unwrap();
    }

    #[test]
    fn manifests_choose_the_sites_and_production_settles_the_rules() {
        let root = tempfile::tempdir().unwrap();
        assert!(Sites::read(root.path(), None).unwrap().primary().is_none());
        checkout_naming(root.path(), "one", "www.neonlaw.com");
        checkout_naming(root.path(), "two", "zz.example.test");
        checkout_naming(root.path(), "three", "https://zz.example.test");
        let sites = Sites::read(root.path(), None).unwrap();
        assert_eq!(
            sites.hosts,
            ["https://www.neonlaw.com", "https://zz.example.test"]
        );
        assert_eq!(sites.primary(), Some("https://zz.example.test"));
        assert!(sites.syncs("https://zz.example.test", "two"));
        assert!(!sites.syncs("https://www.neonlaw.com", "two"));
        assert!(sites.syncs("https://www.neonlaw.com", "not-cloned-yet"));
        let named = Sites::read(root.path(), Some("other.example.test")).unwrap();
        assert_eq!(named.hosts, ["other.example.test"]);
        assert!(named.syncs("other.example.test", "two"));
        // A stray site neither wins by name nor by the last one read.
        checkout_naming(root.path(), "four", "aa.example.test");
        checkout_naming(root.path(), "five", "zzz.example.test");
        let sites = Sites::read(root.path(), None).unwrap();
        assert_eq!(sites.primary(), Some("https://zz.example.test"));
    }

    /// Skills that cannot be linked fail the sync and are reported by the watch.
    #[tokio::test]
    async fn a_blocked_skills_folder_fails_the_sync() {
        let _jj = jj_stand_in();
        let offline = "http://127.0.0.1:9";
        let _login = crate::projects::test_login::signed_in(offline).await;
        let root = tempfile::tempdir().unwrap();
        checkout_naming(root.path(), "one", offline);
        std::fs::write(root.path().join(".agents"), "not a folder").unwrap();
        let sites = Sites::read(root.path(), None).unwrap();
        assert!(sync_workspace(&sites, root.path(), false).await.is_err());
        assert_eq!(
            run_sync(None, root.path(), false, false).await,
            ExitCode::FAILURE
        );
        refresh_skills(root.path(), None, true).await;
        assert_eq!(
            std::fs::read_to_string(root.path().join(".agents")).unwrap(),
            "not a folder"
        );
    }

    /// Two sites list one Project and a third is signed out: the manifest's
    /// site syncs it, the other leaves it alone, and both are still read.
    #[tokio::test]
    async fn a_pass_without_a_host_covers_every_site_the_manifests_name() -> Result<()> {
        let _jj = jj_stand_in();
        let id = Uuid::new_v4();
        let url = "https://forge.example.test/sample-firm/shared";
        let shared = json!([{"id": id, "code": "shared", "status": "open", "repository_url": url}]);
        let (first, _login) = site(shared.clone()).await;
        let second = MockServer::start().await;
        answer(&second, "GET", "/app/api/projects", 200, shared).await;
        crate::projects::test_login::also_signed_in(&second.uri());
        let root = tempfile::tempdir()?;
        checkout_naming(root.path(), "shared", &first.uri());
        checkout_naming(root.path(), "other", &second.uri());
        checkout_naming(root.path(), "away", "signed-out.example.test");

        poll(root.path(), None, &mut HashMap::new(), true, true).await?;
        let door = format!("/app/api/projects/{id}");
        let reads = async |server: &MockServer, route: &str| {
            let requests = server.received_requests().await.unwrap();
            requests.iter().filter(|r| r.url.path() == route).count()
        };
        for server in [&first, &second] {
            assert_eq!(reads(server, "/app/api/projects").await, 1);
        }
        assert!(reads(&first, &door).await > 0);
        assert_eq!(reads(&second, &door).await, 0);

        // The watch starts without a host and refreshes the workspace's skills.
        let written = root.path().join("AGENTS.md");
        let (send, requests) = mpsc::channel(1);
        let interrupt = Box::pin(async move {
            while !written.is_file() {
                tokio::task::yield_now().await;
            }
            // The third request is only accepted once a second pass has ended.
            for _ in 0..3 {
                send.send(()).await.unwrap();
            }
            Ok(())
        });
        let watching = watch(root.path(), None, true, true, interrupt, requests);
        tokio::time::timeout(Duration::from_secs(20), watching).await??;
        assert!(root.path().join(".agents/skills").is_dir());

        // A signed-out site stops a one-time sync before it writes anything.
        assert_eq!(
            run_sync(None, root.path(), true, false).await,
            ExitCode::from(2)
        );
        std::fs::remove_dir_all(root.path().join("away"))?;
        assert_eq!(
            run_sync(None, root.path(), true, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_sync(None, root.path(), false, false).await,
            ExitCode::FAILURE
        );

        // An offline saved site fails the sync after the others are read.
        let offline = "http://127.0.0.1:9";
        crate::projects::test_login::also_signed_in(offline);
        let before = reads(&first, &door).await;
        for (dry_run, code) in [(true, ExitCode::from(2)), (false, ExitCode::FAILURE)] {
            assert_eq!(run_sync(None, root.path(), dry_run, false).await, code);
        }
        assert!(reads(&first, &door).await > before);
        poll(root.path(), None, &mut HashMap::new(), true, true).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_preview_lists_checkouts_by_code() -> Result<()> {
        let inventory = json!([
            {"id": Uuid::new_v4(), "code": "second-matter", "status": "open"},
            {"id": Uuid::new_v4(), "code": "first-matter", "status": "open"},
        ]);
        let (server, _login) = site(inventory).await;
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("absent");
        let sites = Sites::read(&dir, Some(&server.uri()))?;
        let (report, unread) = preview(&sites, &dir, false).await?;
        assert!(!unread);
        assert!(report.find("first-matter").unwrap() < report.find("second-matter").unwrap());
        Ok(())
    }

    #[tokio::test]
    async fn a_sync_without_a_host_or_a_manifest_asks_for_the_host() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            run_sync(None, root.path(), false, false).await,
            ExitCode::from(2)
        );
        refresh_skills(root.path(), None, true).await;
        assert!(!root.path().join("AGENTS.md").exists());
    }

    #[tokio::test]
    async fn sync_keeps_a_manifest_when_its_serving_site_cannot_confirm_the_project() -> Result<()>
    {
        let (site, _login) = site(json!([])).await;
        let brand = MockServer::start().await;
        crate::projects::test_login::serve(&brand.uri(), &site.uri());
        let root = tempfile::tempdir()?;
        checkout_naming(root.path(), "unconfirmed", &brand.uri());
        let manifest = root.path().join("unconfirmed/navigator.yaml");
        let before = std::fs::read(&manifest)?;

        assert_eq!(
            run_sync(None, root.path(), false, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(std::fs::read(&manifest)?, before);
        assert!(!root.path().join("AGENTS.md").exists());
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_workspace_syncs_every_stored_site() -> Result<()> {
        let (first, _login) = site(json!([])).await;
        let second = MockServer::start().await;
        crate::projects::test_login::also_signed_in(&second.uri());
        answer(&second, "GET", "/app/api/projects", 200, json!([])).await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("new-workspace");

        assert_eq!(run_sync(None, &root, true, false).await, ExitCode::SUCCESS);
        assert!(!root.exists());
        poll(&root, None, &mut HashMap::new(), true, true).await?;

        let reads = async |server: &MockServer| {
            server
                .received_requests()
                .await
                .unwrap()
                .into_iter()
                .filter(|request| request.url.path() == "/app/api/projects")
                .count()
        };
        for server in [&first, &second] {
            assert_eq!(reads(server).await, 2);
        }
        assert_eq!(
            run_sync(Some(&first.uri()), &root, true, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(reads(&first).await, 3);
        assert_eq!(reads(&second).await, 2);

        // A manifest site still joins discovery even before a session exists for it.
        let third = MockServer::start().await;
        checkout_naming(&root, "signed-out", &third.uri());
        assert_eq!(run_sync(None, &root, true, false).await, ExitCode::from(2));
        assert_eq!(reads(&third).await, 0);

        let path = credentials::default_credentials_path();
        let mut sessions = credentials::load(&path)?;
        sessions.hosts.get_mut(&second.uri()).unwrap().expires_at = 0;
        credentials::save(&path, &sessions)?;
        poll(&root, None, &mut HashMap::new(), true, true).await?;
        assert_eq!(reads(&first).await, 4, "watch still syncs the usable site");
        assert_eq!(reads(&second).await, 2, "watch asks for a fresh session");
        Ok(())
    }

    #[test]
    fn the_watch_coalesces_requests_and_stops_reading_after_it_closes() {
        let (send, mut requests) = mpsc::channel(1);
        let mut ignored = &b"unknown\n"[..];
        read_requests(&mut ignored, &send);
        assert_eq!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty));

        let mut queued = &b"sync\nsync\n"[..];
        read_requests(&mut queued, &send);
        assert_eq!(requests.try_recv(), Ok(()));
        assert_eq!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty));

        drop(requests);
        let mut input = &b"sync\nsync\n"[..];
        read_requests(&mut input, &send);
        assert_eq!(input, b"sync\n");
    }

    /// An origin whose main is gone leaves the checkout where it was.
    #[tokio::test]
    async fn a_checkout_whose_origin_has_no_main_is_left_alone() -> Result<()> {
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        seed_checkout_forges(&dir, "site.example.test").await?;
        let seed = dir.join("seed");
        let state = advance_clean_checkout(&seed, "matter").await?;
        assert_eq!(state, Checkout::NoMain);
        Ok(())
    }
}
