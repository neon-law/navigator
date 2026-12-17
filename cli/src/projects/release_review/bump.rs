//! Prepare signed release topics and resume the protected review lane.

use super::{
    fetch, git, git_text, pin_at, review_checkout, skip_reason, verify_staging_review, Ledger,
    Mode, Targets,
};
use crate::{
    credentials,
    projects::{
        forge_forgejo::ForgejoForge, manifest, release_preflight, repository, watch,
        workspace_root, workspace_skills,
    },
};
use anyhow::{bail, ensure, Context, Result};
use model::forge::ForgeBackend;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
};

struct Fleet {
    root: PathBuf,
    staging: PathBuf,
    projects: BTreeMap<String, PathBuf>,
    hosts: BTreeMap<String, BTreeSet<String>>,
    /// Navigator deployments that serve real Projects; their rollout is gated on Archive Receipts.
    production_hosts: BTreeSet<String>,
    site_sessions: BTreeMap<String, BTreeSet<String>>,
    forgejo_sessions: BTreeMap<String, BTreeSet<String>>,
}

impl Fleet {
    fn read(root: &Path, excluded: &[String], staging: Option<&Path>) -> Result<Self> {
        ensure!(
            root.symlink_metadata()?.is_dir(),
            "release workspace must be a directory"
        );
        let root = root.canonicalize().context("open the release workspace")?;
        let directories: BTreeMap<_, _> = workspace_skills::project_directories(&root)?
            .into_iter()
            .map(|dir| {
                let code = dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("Project checkout name must be UTF-8")?
                    .to_owned();
                Ok((code, dir))
            })
            .collect::<Result<_>>()?;
        for code in excluded {
            ensure!(
                directories.contains_key(code),
                "excluded checkout {code} is not in the workspace"
            );
        }
        let mut projects = BTreeMap::new();
        let mut hosts = BTreeMap::<String, BTreeSet<String>>::new();
        let mut production_hosts = BTreeSet::new();
        let mut site_sessions = BTreeMap::<String, BTreeSet<String>>::new();
        let mut forgejo_sessions = BTreeMap::<String, BTreeSet<String>>::new();
        let mut staging_projects = Vec::new();
        for (code, dir) in directories {
            if excluded.contains(&code) {
                continue;
            }
            let project = Coordinates::read(&dir, &code)?;
            for host in project.site_hosts() {
                site_sessions
                    .entry(host.to_owned())
                    .or_default()
                    .insert(code.clone());
            }
            for host in checkout_forgejo_hosts(&dir)? {
                forgejo_sessions
                    .entry(host)
                    .or_default()
                    .insert(code.clone());
            }
            let is_staging = project.staging;
            if !is_staging {
                production_hosts.insert(project.host.clone());
            }
            hosts.entry(project.host).or_default().insert(code.clone());
            if is_staging {
                staging_projects.push(dir.clone());
            }
            projects.insert(code, dir);
        }
        let staging = staging_checkout(&root, staging, &staging_projects)?;
        let code = staging
            .file_name()
            .and_then(|name| name.to_str())
            .context("staging checkout name must be UTF-8")?;
        ensure!(
            staging.parent() != Some(&root) || !excluded.iter().any(|name| name == code),
            "the selected staging Project is excluded"
        );
        let canary = Coordinates::read(&staging, code)?;
        ensure!(
            canary.staging,
            "the selected staging Project must target staging"
        );
        if !projects.values().any(|path| *path == staging) {
            for host in canary.site_hosts() {
                site_sessions
                    .entry(host.to_owned())
                    .or_default()
                    .insert(code.to_owned());
            }
            for host in checkout_forgejo_hosts(&staging)? {
                forgejo_sessions
                    .entry(host)
                    .or_default()
                    .insert(code.to_owned());
            }
        }
        hosts.entry(canary.host).or_default();
        projects.retain(|_, path| *path != staging);
        Ok(Self {
            root,
            staging,
            projects,
            hosts,
            production_hosts,
            site_sessions,
            forgejo_sessions,
        })
    }
}

fn staging_checkout(
    root: &Path,
    selected: Option<&Path>,
    discovered: &[PathBuf],
) -> Result<PathBuf> {
    if let Some(dir) = selected {
        return root
            .join(dir)
            .canonicalize()
            .or_else(|_| dir.canonicalize())
            .context("open the staging Project");
    }
    match discovered {
        [one] => Ok(one.clone()),
        _ => anyhow::bail!("select one synthetic staging checkout with --staging-project"),
    }
}

struct Coordinates {
    host: String,
    brand_host: Option<String>,
    staging: bool,
}

impl Coordinates {
    fn read(dir: &Path, code: &str) -> Result<Self> {
        let manifest =
            manifest::read(dir).with_context(|| format!("{code}: read navigator.yaml"))?;
        ensure!(
            manifest.project.as_deref() == Some(code),
            "{code}: checkout name differs from project.name"
        );
        let host = manifest
            .host
            .as_deref()
            .with_context(|| format!("{code}: project.host is missing"))?;
        let host = credentials::base_url(host);
        let url = url::Url::parse(&host)?;
        ensure!(
            url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(url.scheme(), "https" | "http")
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none(),
            "{code}: invalid Project host"
        );
        let staging = url.host_str().is_some_and(views::brand::is_staging_host);
        let brand_host = manifest
            .brand
            .as_deref()
            .map(|name| {
                let brand = views::brand::BrandKey::parse(name)
                    .with_context(|| format!("{code}: unregistered Project brand {name}"))?;
                Ok::<_, anyhow::Error>(credentials::base_url(if staging {
                    brand.staging_host()
                } else {
                    brand.canonical_host()
                }))
            })
            .transpose()?;
        Ok(Self {
            host,
            brand_host,
            staging,
        })
    }

    fn site_hosts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.host.as_str()).chain(self.brand_host.as_deref())
    }
}

fn checkout_forgejo_hosts(dir: &Path) -> Result<BTreeSet<String>> {
    let mut hosts = BTreeSet::new();
    if dir.join(".git").exists() {
        let remotes = git_text(dir, &["remote"])?;
        for remote in remotes
            .lines()
            .filter(|remote| matches!(*remote, "origin" | "forgejo"))
        {
            for urls in [
                git_text(dir, &["remote", "get-url", "--all", remote])?,
                git_text(dir, &["remote", "get-url", "--push", "--all", remote])?,
            ] {
                hosts.extend(urls.lines().filter_map(forgejo_host));
            }
        }
    }
    Ok(hosts)
}

pub(crate) fn forgejo_host(remote: &str) -> Option<String> {
    let root = ForgejoForge::remote_root(remote).ok()?;
    let url = url::Url::parse(&root).ok()?;
    let host = url.host_str()?;
    (!matches!(host, "github.com" | "ssh.github.com")).then_some(root)
}

const FORGEJO_PUSH_RESERVE: i64 = 5 * 60;

fn forgejo_sessions(
    hosts: &BTreeMap<String, BTreeSet<String>>,
    expiry_at: impl Fn(&str) -> Option<i64>,
    now: i64,
) -> BTreeMap<&str, Value> {
    hosts.iter().map(|(host, codes)| {
        let expiry = expiry_at(host);
        let mut row = json!({"expires_at":expiry.and_then(|expiry| chrono::DateTime::from_timestamp(expiry, 0)),"projects":codes.len()});
        // The helper issues at most one hour at a time and can refresh on reuse.
        if expiry.is_none_or(|expiry| expiry.saturating_sub(now) <= FORGEJO_PUSH_RESERVE) {
            row["login"] = json!(format!("Sign in using the Git OAuth helper for {host}"));
        }
        (host.as_str(), row)
    }).collect()
}

pub(super) fn recheck_sessions(dir: &Path, destinations: &[String]) -> Result<()> {
    let code = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing Project code")?;
    let project = Coordinates::read(dir, code)?;
    let credentials = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    for host in project.site_hosts() {
        ensure!(
            !login_needed(credentials.get(host), now),
            "Navigator session needs renewal before publishing: navigator site login --host {host}"
        );
    }
    for host in destinations
        .iter()
        .filter_map(|remote| forgejo_host(remote))
        .collect::<BTreeSet<_>>()
    {
        let expiry = crate::forgejo_release::git_credential_expiry(&host)?;
        ensure!(
            expiry.saturating_sub(now) > FORGEJO_PUSH_RESERVE,
            "Forgejo credential expires within five minutes; sign in using git credential-oauth on {host}"
        );
    }
    Ok(())
}

fn login_needed(entry: Option<&credentials::HostCredential>, now: i64) -> bool {
    let budget = super::push::CHECK_TIMEOUT * 2;
    let budget = i64::try_from(budget.as_secs()).unwrap_or(i64::MAX);
    entry.is_none_or(|entry| {
        entry.token.trim().is_empty() || entry.expires_at.saturating_sub(now) <= budget
    })
}

fn sessions<'a>(
    hosts: &'a BTreeMap<String, BTreeSet<String>>,
    credentials: &credentials::Credentials,
    now: i64,
) -> BTreeMap<&'a str, Value> {
    hosts
        .iter()
        .map(|(host, codes)| {
            // One staging review or one Project's required checks and deployment
            // can wait this long. Later repositories recheck before starting.
            let entry = credentials.get(host);
            let expiry =
                entry.and_then(|entry| chrono::DateTime::from_timestamp(entry.expires_at, 0));
            let mut row = json!({"expires_at":expiry,"projects":codes.len()});
            if login_needed(entry, now) {
                row["login"] = json!(format!("navigator site login --host {host}"));
            }
            (host.as_str(), row)
        })
        .collect()
}

#[cfg(test)]
async fn run(
    dir: Option<&Path>,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: Option<&str>,
) -> ExitCode {
    run_approved(
        dir,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        rollout_id,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_approved(
    dir: Option<&Path>,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: Option<&str>,
    approved_head: Option<&str>,
) -> ExitCode {
    let rollout_id = rollout_id.map_or_else(
        || crate::archive_receipts::default_rollout_id(tag),
        str::to_owned,
    );
    match bump_approved(
        dir,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        &rollout_id,
        approved_head,
    )
    .await
    {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            println!(
                "{}",
                json!({"release":tag,"attention":{"release":format!("{error:#}")}})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
async fn bump(
    dir: Option<&Path>,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: &str,
) -> Result<bool> {
    bump_approved(
        dir,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        rollout_id,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // The sequence orders rollout side effects.
async fn bump_approved(
    dir: Option<&Path>,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: &str,
    approved_head: Option<&str>,
) -> Result<bool> {
    if let Some(head) = approved_head {
        ensure!(
            matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "approve the full signed commit SHA"
        );
    }
    crate::release::parse(tag)?;
    ensure!(
        model::archive_receipts::valid_rollout_id(rollout_id),
        "rollout IDs are 3 to 96 lowercase letters, digits, '.', '_' or '-'"
    );
    let fleet = Fleet::read(&workspace_root::selected(dir)?, excluded, staging_project)?;
    if let Some(head) = approved_head {
        let object = format!("{head}^{{commit}}");
        let matching = std::iter::once(&fleet.staging)
            .chain(fleet.projects.values())
            .filter(|dir| {
                git(dir, &["cat-file", "-e", &object]).is_ok_and(|out| out.status.success())
            })
            .count();
        ensure!(
            matching == 1,
            "the approved commit must identify exactly one checkout in this rollout"
        );
    }
    if !dry_run && std::io::stdin().is_terminal() {
        crate::projects::workspace_sessions::renew(
            fleet.site_sessions.keys().map(String::as_str),
            login_needed,
        )
        .await?;
    }
    let credentials = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    let sessions = sessions(&fleet.site_sessions, &credentials, now);
    let sites_ready = sessions.values().all(|row| row.get("login").is_none());
    let forgejo = forgejo_sessions(
        &fleet.forgejo_sessions,
        |host| {
            if dry_run || !sites_ready {
                crate::forgejo_release::cached_git_credential(host)
                    .ok()
                    .map(|(_, expires)| expires)
            } else {
                crate::forgejo_release::git_credential_expiry(host).ok()
            }
        },
        now,
    );
    let ready = sites_ready && forgejo.values().all(|row| row.get("login").is_none());
    if dry_run {
        let plan = readiness(&fleet, tag, rollout_id, &sessions, &forgejo).await;
        println!("{plan}");
        return Ok(plan["ready"] == true);
    }
    if !ready {
        println!(
            "{}",
            json!({"release":tag,"rollout_id":rollout_id,
            "sessions":sessions,"forgejo_sessions":forgejo,"ready":false,
            "projects":fleet.projects.keys().collect::<Vec<_>>(),"excluded":excluded})
        );
        return Ok(false);
    }
    ensure!(
        tag == crate::cli_version(),
        "run the bump with Navigator {tag} to generate its Project files"
    );
    let home = std::env::home_dir().context("cannot locate the private release ledger")?;
    let mut ledger = Ledger::open(&home, tag)?;
    ledger.bind_scope(
        rollout_id,
        &json!({"hosts":fleet.hosts,
        "projects":fleet.projects.keys().collect::<Vec<_>>(),
        "staging":fleet.staging.file_name().and_then(|name| name.to_str())}),
    )?;
    ledger.start_scratch()?;
    ledger.approved_head = approved_head.map(str::to_owned);
    if !draft {
        let mut attention = BTreeMap::new();
        for dir in std::iter::once(&fleet.staging).chain(fleet.projects.values()) {
            let code = dir
                .file_name()
                .and_then(|name| name.to_str())
                .context("missing Project name")?;
            if let Err(error) = project_team_preflight(dir, code, true).await {
                attention.insert(
                    code.to_owned(),
                    json!({"issue":"ENG-1498","error":format!("{error:#}")}),
                );
            }
        }
        if !attention.is_empty() {
            println!(
                "{}",
                json!({"release":tag,"rollout_id":rollout_id,"attention":attention})
            );
            return Ok(false);
        }
    }
    let mut attention = synchronize(&fleet).await?;
    let staging_code = fleet
        .staging
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing staging Project name")?;
    if attention.contains_key(staging_code) {
        println!("{}", json!({"release":tag,"attention":attention}));
        return Ok(false);
    }

    if !draft {
        let registries = check_registries(&fleet, tag, BTreeMap::new()).await;
        if registries.values().any(|row| row["status"] == "held") {
            println!(
                "{}",
                json!({"release":tag,"rollout_id":rollout_id,"registries":registries,
            "attention":attention,"ready":false})
            );
            return Ok(false);
        }
    }

    if let Some(stage) = verify_staging_delivery(&fleet, tag, draft, &ledger).await? {
        attention.insert("staging".into(), stage);
        println!("{}", json!({"release":tag,"attention":attention}));
        return Ok(false);
    }

    // Draft runs open drafts only and change nothing in production.
    let pre_rollout = if draft {
        BTreeMap::new()
    } else {
        pre_rollout_receipts(&fleet.production_hosts, tag, rollout_id, &mut attention).await?
    };
    if pre_rollout.len() < fleet.production_hosts.len() && !draft {
        println!(
            "{}",
            json!({"release":tag,"rollout_id":rollout_id,"attention":attention})
        );
        return Ok(false);
    }

    let (verified, drafts, warnings) = deliver(&fleet, tag, draft, &ledger, &mut attention).await;
    let receipts = if !draft && attention.is_empty() && drafts.is_empty() {
        post_rollout_receipts(&pre_rollout, tag, rollout_id, &mut attention).await?
    } else {
        BTreeMap::new()
    };
    let complete = !draft && attention.is_empty() && drafts.is_empty();
    println!(
        "{}",
        json!({
            "release":tag,"rollout_id":rollout_id,"verified":verified,"drafts":drafts,"warnings":warnings,
            "archive_receipts":receipts,"complete":complete,"attention":attention,
        })
    );
    Ok(attention.is_empty())
}

/// Release every participating Project in order, pausing after the first that needs attention.
async fn deliver<'a>(
    fleet: &'a Fleet,
    tag: &str,
    draft: bool,
    ledger: &Ledger,
    attention: &mut BTreeMap<String, Value>,
) -> (usize, BTreeMap<&'a String, Value>, BTreeMap<String, Value>) {
    let mut live = BTreeMap::new();
    let mut paused = false;
    let mut verified = 0;
    let mut drafts = BTreeMap::new();
    let mut warnings = BTreeMap::new();
    for (code, dir) in &fleet.projects {
        if attention.contains_key(code) {
            continue;
        }
        let row = if paused {
            json!({"status":"held","reason":"delivery paused after an earlier repository needs attention"})
        } else {
            match release_project(dir, tag, draft, ledger, &mut live).await {
                Ok(row) => row,
                Err(err) => json!({"status":"held","error":format!("{err:#}")}),
            }
        };
        match classify(&row) {
            RowOutcome::Verified => {
                verified += 1;
                collect_mirror_warnings(code, &row, &mut warnings);
            }
            RowOutcome::Draft => {
                drafts.insert(code, row);
            }
            RowOutcome::Attention { pauses } => {
                paused |= pauses;
                attention.insert(code.clone(), row);
            }
        }
    }
    (verified, drafts, warnings)
}

/// A production rollout starts only on a verified pre-rollout receipt for this exact rollout, on every production
/// deployment. A host whose receipt is not verified is held in `attention`.
async fn pre_rollout_receipts(
    hosts: &BTreeSet<String>,
    tag: &str,
    rollout_id: &str,
    attention: &mut BTreeMap<String, Value>,
) -> Result<BTreeMap<String, model::archive_receipts::VerifiedFacts>> {
    let mut verified = BTreeMap::new();
    for host in hosts {
        match crate::archive_receipts::production_gate(
            host,
            tag,
            rollout_id,
            model::archive_receipts::Phase::Pre,
        )
        .await?
        {
            Ok(facts) => {
                verified.insert(host.clone(), facts);
            }
            Err(blocked) => {
                attention.insert(
                    format!("archive:{host}"),
                    crate::archive_receipts::blocked_row("pre_rollout", rollout_id, &blocked),
                );
            }
        }
    }
    Ok(verified)
}

/// The rollout completes only on a verified post-rollout receipt for a generation the pre-rollout receipt did not
/// already name, requested after every Project was delivered.
async fn post_rollout_receipts(
    pre_rollout: &BTreeMap<String, model::archive_receipts::VerifiedFacts>,
    tag: &str,
    rollout_id: &str,
    attention: &mut BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>> {
    use model::archive_receipts::{completes, Expected, Phase};
    let mut receipts = BTreeMap::new();
    for (host, pre) in pre_rollout {
        let expected = Expected {
            environment: "production",
            release: tag,
            rollout_id,
            phase: Phase::Post,
        };
        let post = crate::archive_receipts::request(host, tag, rollout_id, Phase::Post).await?;
        match completes(pre, Some(&post), expected) {
            Ok(()) => {
                receipts.insert(
                    host.clone(),
                    json!({"pre":pre.generation_id,"post":post.verified.map(|facts| facts.generation_id)}),
                );
            }
            Err(blocked) => {
                attention.insert(
                    format!("archive:{host}"),
                    crate::archive_receipts::blocked_row("post_rollout", rollout_id, &blocked),
                );
            }
        }
    }
    Ok(receipts)
}

type RegistrySites = BTreeMap<String, BTreeSet<String>>;

async fn registry_readiness(forge: &str, tag: &str, sites: &BTreeSet<String>) -> Value {
    use project_scaffold::forgejo_release::Registry;

    let registry = Registry::<String>::new(forge, String::new());
    let mut failures = Vec::new();
    match registry {
        Ok(registry) => match registry.is_available(tag).await {
            Ok(true) => return json!({"status":"available"}),
            Ok(false) => {
                failures.push("the registry is missing the target archive or checksum".to_owned());
                for site in sites {
                    match crate::forgejo_release::publish(site, forge, tag).await {
                        Ok(_) => match registry.is_available(tag).await {
                            Ok(true) => return json!({"status":"available","publisher":site}),
                            Ok(false) => failures.push(format!(
                                "{site}: the archive or checksum remains unavailable"
                            )),
                            Err(error) => failures.push(format!(
                                "{site}: verify the published archive and checksum: {error:#}"
                            )),
                        },
                        Err(error) => failures.push(format!("{site}: {error:#}")),
                    }
                }
            }
            Err(error) => failures.push(format!("read the release registry: {error:#}")),
        },
        Err(error) => failures.push(format!("configure the release registry: {error:#}")),
    }
    let host = sites
        .first()
        .map_or_else(String::new, |site| format!(" --host {site}"));
    json!({
        "status":"held","issue":"ENG-1500","release":tag,"reasons":failures,
        "command":format!("navigator forgejo release mirror --url {forge} --version {tag}{host}")
    })
}

async fn check_registries(
    fleet: &Fleet,
    tag: &str,
    mut forges: RegistrySites,
) -> BTreeMap<String, Value> {
    for dir in std::iter::once(&fleet.staging).chain(fleet.projects.values()) {
        let Some(code) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(project) = Coordinates::read(dir, code) else {
            continue;
        };
        for (forge, codes) in &fleet.forgejo_sessions {
            if codes.contains(code) {
                forges
                    .entry(forge.clone())
                    .or_default()
                    .insert(project.host.clone());
            }
        }
    }
    let mut rows = BTreeMap::new();
    for (forge, sites) in forges {
        let row = registry_readiness(&forge, tag, &sites).await;
        rows.insert(forge, row);
    }
    rows
}

/// Verify fleet readiness and publish missing releases without opening reviews.
fn forgejo_session_holds(
    code: &str,
    projects_by_host: &BTreeMap<String, BTreeSet<String>>,
    sessions: &BTreeMap<&str, Value>,
) -> Vec<String> {
    projects_by_host
        .iter()
        .filter(|(_, projects)| projects.contains(code))
        .filter_map(|(host, _)| {
            sessions.get(host.as_str())?["login"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

async fn readiness(
    fleet: &Fleet,
    tag: &str,
    rollout_id: &str,
    sessions: &BTreeMap<&str, Value>,
    forgejo_sessions: &BTreeMap<&str, Value>,
) -> Value {
    let mut projects = BTreeMap::new();
    let mut registries = BTreeMap::new();
    for dir in std::iter::once(&fleet.staging).chain(fleet.projects.values()) {
        let name = dir
            .file_name()
            .expect("Fleet has named checkouts")
            .to_string_lossy();
        let mut row = json!({"status":"ready", "holds":[]});
        let mut holds = Vec::new();
        let forgejo_holds = forgejo_session_holds(&name, &fleet.forgejo_sessions, forgejo_sessions);
        match project_readiness(
            dir,
            dir == &fleet.staging,
            sessions,
            forgejo_holds,
            &mut row,
            &mut registries,
        )
        .await
        {
            Ok(reasons) => holds = reasons,
            Err(error) => holds.push(format!("{error:#}")),
        }
        if !holds.is_empty() {
            row["status"] = json!("held");
        }
        row["holds"] = json!(holds);
        projects.insert(name, row);
    }
    let registries = check_registries(fleet, tag, registries).await;
    if let Some(row) = fleet
        .staging
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| projects.get_mut(name))
    {
        verify_preview_archive(row, &registries, tag).await;
    }
    let mut archives = BTreeMap::new();
    for host in &fleet.production_hosts {
        use model::archive_receipts::{verified, Expected, Phase};
        let expected = Expected {
            environment: "production",
            release: tag,
            rollout_id,
            phase: Phase::Pre,
        };
        let result = if sessions
            .get(host.as_str())
            .is_some_and(|site| site.get("login").is_some())
        {
            json!({"status":"held","reason":"Navigator session needs renewal"})
        } else {
            match crate::archive_receipts::read(host, rollout_id, Phase::Pre).await {
                Ok(receipt) => match verified(receipt.as_ref(), expected) {
                    Ok(facts) => json!({"status":"verified","generation":facts.generation_id}),
                    Err(blocked) => json!({"status":"held","reason":blocked.to_string()}),
                },
                Err(error) => json!({"status":"held","reason":format!("{error:#}")}),
            }
        };
        archives.insert(host, result);
    }
    let mut workspace_holds = Vec::new();
    if let Some(host) = fleet.hosts.keys().next() {
        let selected = fleet.hosts.values().flatten().cloned().collect();
        match Box::pin(workspace_skills::sync_selected(
            &fleet.root,
            host,
            true,
            Some(&selected),
        ))
        .await
        {
            Ok(report) => workspace_holds = report.missing,
            Err(error) => workspace_holds.push(format!("{error:#}")),
        }
    }
    let release_matches = crate::cli_version() == tag;
    let mut plan = json!({"release":tag,"installed_release":crate::cli_version(),
        "rollout_id":rollout_id,"projects":projects,"archive_receipts":archives,"registries":registries,
        "workspace_holds":workspace_holds,
        "ready":workspace_holds.is_empty() && release_matches && sessions.values().all(|row| row.get("login").is_none())
            && forgejo_sessions.values().all(|row| row.get("login").is_none())
            && projects.values().all(|row| row["status"] == "ready")
            && registries.values().all(|row| row["status"] == "available")
            && archives.values().all(|row| row["status"] == "verified")});
    plan["session_holds"] = json!(sessions
        .iter()
        .chain(forgejo_sessions.iter())
        .filter_map(|(host, report)| report["login"].as_str().map(|reason| (*host, reason)))
        .collect::<BTreeMap<_, _>>());
    plan["id"] = json!(model::documents::sha256_hex(plan.to_string().as_bytes()));
    plan["sessions"] = json!(sessions);
    plan["forgejo_sessions"] = json!(forgejo_sessions);
    plan
}

async fn verify_preview_archive(row: &mut Value, registries: &BTreeMap<String, Value>, tag: &str) {
    if let Some(forge) = row["primary"]
        .as_str()
        .and_then(forgejo_host)
        .filter(|forge| {
            registries
                .get(forge)
                .is_some_and(|result| result["status"] == "available")
        })
    {
        let registry =
            project_scaffold::forgejo_release::Registry::<String>::new(&forge, String::new());
        let verification = async { registry?.verify_archive(tag).await }.await;
        match verification {
            Ok(digest) => row["release_archive_sha256"] = json!(digest),
            Err(error) => {
                row["status"] = json!("held");
                if let Some(holds) = row["holds"].as_array_mut() {
                    holds.push(json!(format!("staging release archive: {error:#}")));
                }
            }
        }
    }
}

async fn project_team_preflight(dir: &Path, code: &str, apply: bool) -> Result<()> {
    use crate::projects::surfaces::{project_team, resolve_project_id};

    let coordinates = Coordinates::read(dir, code)?;
    let (base, token) = crate::remote::resolve(Some(&coordinates.host))?;
    let id = resolve_project_id(&base, &token, code).await?;
    if let Some(team) = project_team(&base, &token, id, apply).await? {
        ensure!(
            !team.missing_member,
            "Project repository is absent from Forgejo team {}; run navigator project setup (ENG-1498)",
            team.team
        );
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // Collect independent readiness findings in a fixed order.
async fn project_readiness(
    dir: &Path,
    staging: bool,
    sessions: &BTreeMap<&str, Value>,
    mut session_holds: Vec<String>,
    row: &mut Value,
    registries: &mut RegistrySites,
) -> Result<Vec<String>> {
    use super::ReleaseForge as _;

    let code = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing Project code")?;
    let coordinates = Coordinates::read(dir, code)?;
    row["host"] = json!(coordinates.host);
    session_holds.extend(
        coordinates
            .site_hosts()
            .filter_map(|host| sessions.get(host)?["login"].as_str())
            .map(str::to_owned),
    );
    if !session_holds.is_empty() {
        return Ok(session_holds);
    }
    if let Err(error) = project_team_preflight(dir, code, false).await {
        return Ok(vec![format!("Forgejo Project team (ENG-1498): {error:#}")]);
    }
    let project = super::workspace::checkout_project(dir, None).await?;
    if matches!(project.status.as_str(), "closed" | "archived") {
        return Ok(vec![format!("live Project is {}", project.status)]);
    }
    let inventory = project.repository_remotes;
    let origin = inventory
        .origin
        .context("Project has no recorded source repository")?;
    for forge in std::iter::once(origin.as_str())
        .chain(inventory.forgejo.as_deref())
        .filter_map(forgejo_host)
    {
        registries
            .entry(forge)
            .or_default()
            .insert(coordinates.host.clone());
    }
    let mut holds = Vec::new();
    let verified_mirror = inventory
        .forgejo
        .as_deref()
        .filter(|_| inventory.forgejo_status == "verified");
    if let Err(error) = watch::verify_release_remotes(dir, &origin, verified_mirror, false) {
        holds.push(format!("{error:#}"));
    }
    let github = super::super::lifecycle::github_owner_name(&origin).is_ok();
    row["primary"] = json!(origin);
    let primary = if github {
        super::backend(dir, &origin).await?
    } else {
        Box::new(cached_forgejo(&origin)?) as Box<dyn super::ReleaseForge>
    };
    let source = primary.source().await?;
    source.matches_project(code)?;
    if source.default_branch != "main" {
        holds.push(format!(
            "authoritative default branch is {}",
            source.default_branch
        ));
    }
    if source.archived {
        holds.push("authoritative repository is archived".into());
    }
    if let Err(error) = source.writable() {
        holds.push(format!("{error:#}"));
    }
    let revision = primary.main_revision().await;
    match &revision {
        Ok(sha) => row["primary_head"] = json!(sha),
        Err(error) => holds.push(format!("primary main: {error:#}")),
    }
    if let Err(error) = primary.verify_protection("main").await {
        holds.push(format!("main protection: {error:#}"));
    }
    if let Ok(sha) = &revision {
        // ENG-1492: prove the gate workflow main defines still posts the
        // check the protection requires — a renamed or removed gate holds
        // every review on a check run that never posts.
        match primary.required_check_contexts("main").await {
            Ok(required) => match gate_workflow_row(dir, sha, github, &required) {
                Ok(workflow) => row["gate_workflow"] = workflow,
                Err(error) => holds.push(format!("gate workflow: {error:#}")),
            },
            Err(error) => holds.push(format!("required checks: {error:#}")),
        }
        // ENG-1492: standing-runner readiness — the same queue the standing
        // controller polls must be readable with this credential, or no
        // runner can ever pick the gate job up.
        if !github {
            row["runner_queue"] = match primary.standing_runner_queue().await {
                Ok(queue) => queue,
                Err(error) => {
                    holds.push(format!("standing runner: {error:#}"));
                    json!({"status": "unavailable"})
                }
            };
        }
    }
    if github {
        if let Some(mirror) = inventory
            .forgejo
            .filter(|_| inventory.forgejo_status == "verified")
        {
            row["mirror"] = json!(mirror);
            match async {
                let forge = cached_forgejo(&mirror)?;
                let source = forge.source().await?;
                source.matches_project(code)?;
                source.writable()?;
                forge.main_revision().await
            }
            .await
            {
                Ok(sha) => {
                    if revision.as_ref().is_ok_and(|head| *head != sha) {
                        holds.push("Forgejo mirror main differs from authoritative main".into());
                    }
                    row["mirror_head"] = json!(sha);
                }
                Err(error) => holds.push(format!("Forgejo mirror: {error:#}")),
            }
        } else {
            let detail = super::super::mirror_repair::issue_detail(&inventory.forgejo_issue)
                .unwrap_or(inventory.forgejo_status);
            holds.push(format!("Forgejo mirror is unverified: {detail}"));
        }
    }
    if staging {
        if github {
            holds.push("staging delivery requires a recorded Forgejo primary".into());
        } else {
            let forge = cached_forgejo(&origin)?;
            if let Err(error) = forge.verify_workspace().await {
                holds.push(format!("staging Actions settings: {error:#}"));
            }
        }
    }
    if let Ok(sha) = &revision {
        match snapshot_documents(dir, sha, &coordinates, code).await {
            Ok(mut report) => {
                if !report.errors.is_empty() || !report.fixes.is_empty() {
                    holds.push("live document pointers require review".into());
                }
                report
                    .errors
                    .sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
                report
                    .fixes
                    .sort_by(|a, b| (&a.path, &a.action).cmp(&(&b.path, &b.action)));
                row["documents"] =
                    json!({"revision":sha,"errors":report.errors,"changes":report.fixes});
            }
            Err(error) => holds.push(format!("live document pointer check: {error:#}")),
        }
    }
    Ok(holds)
}

async fn snapshot_documents(
    dir: &Path,
    sha: &str,
    expected: &Coordinates,
    code: &str,
) -> Result<super::super::document_check::Outcome> {
    use std::os::unix::fs::PermissionsExt as _;
    // The preview never fetches into the user's checkout. An unavailable
    // commit is a hold and has to be synchronized outside preview.
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    release_preflight::checkout(dir, sha, temp.path()).context(
        "authoritative main is unavailable locally; synchronize the checkout and recheck",
    )?;
    release_preflight::check_snapshot_links(temp.path())?;
    let selected = Coordinates::read(temp.path(), code)?;
    ensure!(
        selected.host == expected.host && selected.brand_host == expected.brand_host,
        "the committed Project host or brand differs from the selected checkout"
    );
    super::super::workspace::checkout_project(temp.path(), None)
        .await
        .context("verify the committed Project coordinates against the live record")?;
    super::super::document_check::publish_preflight(temp.path()).await
}

/// ENG-1492: the gate workflow on the authoritative main, proven in the
/// preview instead of after every review waits for a check run that never
/// posts. GitHub primaries compare the context the workflow actually posts
/// with the contexts the branch protection requires; a Forgejo primary
/// carries the byte-exact generated gate, whose presence on main is the
/// readiness fact (`sync-skills` restores it).
#[allow(clippy::too_many_arguments)] // The row needs the checkout, revision, forge kind, and required contexts.
fn gate_workflow_row(
    dir: &Path,
    revision: &str,
    github: bool,
    required: &[String],
) -> Result<Value> {
    if github {
        for path in crate::github_setup::CI_WORKFLOW_PATHS {
            let Ok(workflow) = git_text(dir, &["show", &format!("{revision}:{path}")]) else {
                continue;
            };
            let Some(context) = crate::github_setup::required_check_context_in(
                &workflow,
                repository::DEFAULT_WORKFLOW_HOME,
            )?
            else {
                continue;
            };
            ensure!(
                required.is_empty() || required.contains(&context),
                "main's {path} posts check context {context:?}, which main's protection does not require"
            );
            return Ok(json!({"path": path, "context": context}));
        }
        bail!(
            "no workflow on main defines the required {} job; every review would wait for a check run that never posts",
            crate::host::REQUIRED_CHECK
        )
    }
    let gate = format!("{revision}:{}", repository::FORGEJO_GATE_WORKFLOW);
    git_text(dir, &["cat-file", "-e", &gate]).with_context(|| {
        "the Forgejo gate workflow is absent from authoritative main; run `navigator project repository sync-skills` with NAVIGATOR_FORGE_BACKEND=forgejo".to_string()
    })?;
    Ok(json!({"path": repository::FORGEJO_GATE_WORKFLOW}))
}

fn cached_forgejo(remote: &str) -> Result<ForgejoForge> {
    ForgejoForge::from_remote_with(remote, |host| {
        let (token, expires) = crate::forgejo_release::cached_git_credential(host)?;
        ensure!(
            expires.saturating_sub(chrono::Utc::now().timestamp()) > FORGEJO_PUSH_RESERVE,
            "cached Forgejo credential expires within five minutes for {host}"
        );
        Ok(token)
    })
}

/// What `deliver` does with one Project's release row.
#[derive(Debug, PartialEq, Eq)]
enum RowOutcome {
    /// Counted toward the verified total; mirror warnings are collected.
    Verified,
    /// A draft review URL, kept out of the attention map.
    Draft,
    /// Reported under `attention`; `pauses` holds later repositories.
    Attention { pauses: bool },
}

/// ENG-1416: an empty repository reports `needs scaffold resume`, a distinct
/// attention status that names its fix and never pauses the fleet; a generic
/// held repository (any row carrying an error) still pauses delivery.
fn classify(row: &Value) -> RowOutcome {
    match row["status"].as_str() {
        Some("already_current" | "review") if row.get("error").is_none() => RowOutcome::Verified,
        Some("draft") => RowOutcome::Draft,
        Some("needs scaffold resume") => RowOutcome::Attention { pauses: false },
        _ => RowOutcome::Attention {
            pauses: row.get("error").is_some(),
        },
    }
}

/// A delivered release can still leave a mirror behind; the warning is the
/// run's record that the mirror needs a hand.
fn collect_mirror_warnings(code: &str, row: &Value, warnings: &mut BTreeMap<String, Value>) {
    if let Some(delivery_warnings) = row
        .pointer("/delivery/warnings")
        .and_then(Value::as_array)
        .filter(|delivery_warnings| !delivery_warnings.is_empty())
    {
        warnings.insert(code.to_owned(), json!(delivery_warnings));
    }
}

async fn verify_staging_delivery(
    fleet: &Fleet,
    tag: &str,
    draft: bool,
    ledger: &Ledger,
) -> Result<Option<Value>> {
    let (_, inventory) = super::workspace::checkout_remotes(&fleet.staging).await?;
    if draft {
        verify_staging_review(&fleet.staging, tag, inventory).await?;
        return Ok(None);
    }
    let primary = inventory
        .origin
        .as_deref()
        .context("the staging Project has no recorded forge")?;
    ensure!(
        super::github_origin(&fleet.staging, primary)
            .await
            .is_none(),
        "the staging review must run on the recorded Forgejo primary"
    );
    let forge = super::ForgejoForge::from_remote(primary)?;
    let registry = forge.release_registry()?;
    if let Err(err) = super::read_with_backoff(|| registry.verify_archive(tag)).await {
        return Ok(Some(json!({
            "issue":"ENG-1449","package":format!("{err:#}"),
            "publisher":"check the standing release publisher",
            "runner":"unverified until the staging review queues",
        })));
    }
    let stage = review_checkout(
        &fleet.staging,
        tag,
        false,
        Mode::Bump { draft: false },
        ledger,
    )
    .await?;
    if stage.get("error").is_some() {
        return Ok(Some(stage));
    }
    if stage.get("delivery").is_none() {
        verify_staging_review(&fleet.staging, tag, inventory).await?;
    }
    Ok(None)
}

async fn synchronize(fleet: &Fleet) -> Result<BTreeMap<String, Value>> {
    let mut attention = BTreeMap::new();
    let mut eligible = BTreeSet::new();
    for (host, selected) in &fleet.hosts {
        if selected.is_empty() {
            continue;
        }
        let issues = watch::sync_release_checkouts(host, &fleet.root, selected)
            .await
            .with_context(|| format!("synchronize participating Projects on {host}"))?;
        for (code, error) in issues {
            attention.insert(
                code,
                json!({"status":"held","reason":"checkout sync","error":error}),
            );
        }
        eligible.extend(selected.iter().cloned());
    }
    if let Some(host) = fleet.hosts.keys().next() {
        let report = Box::pin(workspace_skills::sync_selected(
            &fleet.root,
            host,
            false,
            Some(&eligible),
        ))
        .await?;
        ensure!(
            report.missing.is_empty(),
            "workspace skills need attention: {}",
            report.missing.join("; ")
        );
    }
    Ok(attention)
}

async fn release_project(
    dir: &Path,
    tag: &str,
    draft: bool,
    ledger: &Ledger,
    live: &mut BTreeMap<String, Vec<crate::projects::surfaces::VisibleProject>>,
) -> Result<Value> {
    let code = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing Project code")?;
    let project = Coordinates::read(dir, code)?;
    let credentials = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    let logins = project
        .site_hosts()
        .filter(|host| login_needed(credentials.get(host), now))
        .map(|host| format!("navigator site login --host {host}"))
        .collect::<BTreeSet<_>>();
    if !logins.is_empty() {
        return Ok(
            json!({"status":"held","logins":logins,"error":"Navigator sessions need renewal"}),
        );
    }
    if let Some(reason) = skip_reason(dir, live).await? {
        return Ok(json!({"status":"held","reason":reason}));
    }
    review_checkout(dir, tag, false, Mode::Bump { draft }, ledger).await
}

/// A private Git ref retains the signed object across a process interruption.
pub(super) fn prepared_ref(tag: &str) -> String {
    format!("refs/navigator/releases/{tag}")
}

pub(super) async fn prepare(
    dir: &Path,
    targets: &Targets,
    base: &str,
    tag: &str,
    scratch: Option<&Path>,
) -> Result<String> {
    let reference = prepared_ref(tag);
    let saved = git(dir, &["show-ref", "--verify", "--quiet", &reference])?;
    if saved.status.success() {
        let head = git_text(dir, &["rev-parse", &reference])?;
        ensure!(
            pin_at(dir, &head)? == tag,
            "saved proposal pins another release"
        );
        return Ok(head);
    }
    ensure!(
        saved.status.code() == Some(1),
        "could not read the saved proposal"
    );

    let temp = scratch.map_or_else(tempfile::tempdir, tempfile::tempdir_in)?;
    let root = temp.path();
    let root_text = root.to_str().context("invalid scratch path")?;
    git_text(
        dir,
        &[
            "clone",
            "--quiet",
            "--no-checkout",
            "--local",
            "--",
            ".",
            root_text,
        ],
    )?;
    git_text(root, &["checkout", "--quiet", "--detach", base])?;
    release_preflight::check_snapshot_links(root)?;
    // A symlink pointing into the snapshot could still redirect an edit to
    // an unrelated tracked path. Release preparation does not follow links.
    ensure!(
        !walkdir::WalkDir::new(root)
            .into_iter()
            .filter_entry(|entry| entry.file_name() != ".git")
            .any(|entry| entry.is_ok_and(|entry| entry.file_type().is_symlink())),
        "release preparation requires regular repository files"
    );
    let forge = if super::github_origin(dir, &targets.primary).await.is_some() {
        ForgeBackend::GitHub
    } else {
        ForgeBackend::Forgejo
    };
    update_tree(root, tag, forge)?;
    copy_signing_configuration(dir, root)?;
    git_text(root, &["add", "-A"])?;
    git_text(
        root,
        &[
            "commit",
            "-S",
            "-m",
            &format!("chore: update Navigator to {tag}"),
        ],
    )?;
    let head = git_text(root, &["rev-parse", "HEAD"])?;
    verify_prepared(root, &head).await?;
    fetch(dir, root_text, "HEAD").await?;
    git_text(dir, &["update-ref", &reference, &head, ""])?;
    Ok(head)
}

fn copy_signing_configuration(from: &Path, to: &Path) -> Result<()> {
    for name in [
        "user.name",
        "user.email",
        "user.signingkey",
        "gpg.format",
        "gpg.program",
        "gpg.ssh.program",
        "gpg.ssh.allowedSignersFile",
        "gpg.ssh.defaultKeyCommand",
    ] {
        let value = git(from, &["config", "--get", name])?;
        if value.status.success() {
            git_text(
                to,
                &[
                    "config",
                    name,
                    std::str::from_utf8(&value.stdout)?.trim_end(),
                ],
            )?;
        } else {
            ensure!(
                value.status.code() == Some(1),
                "could not read signing configuration {name}"
            );
        }
    }
    Ok(())
}

pub(super) async fn preflight_report(dir: &Path, head: &str) -> Result<Value> {
    let dir = dir.to_owned();
    let head = head.to_owned();
    tokio::task::spawn_blocking(move || release_preflight::report(&dir, &head)).await?
}

pub(super) async fn verify_prepared(dir: &Path, head: &str) -> Result<()> {
    let report = preflight_report(dir, head).await?;
    ensure!(
        report["passed"] == true,
        "release gate needs attention: {report}"
    );
    Ok(())
}

fn update_tree(root: &Path, tag: &str, forge: ForgeBackend) -> Result<()> {
    let canonical = root.canonicalize()?;
    let root = canonical.as_path();
    let manifest_path = root.join(manifest::FILE);
    let manifest = fs::read_to_string(&manifest_path)?;
    let rewritten =
        rules::project_manifest::with_pinned_version(&manifest, tag).map_err(anyhow::Error::msg)?;
    fs::write(manifest_path, rewritten)?;
    let paths = git(root, &["ls-files", "-z"])?;
    ensure!(paths.status.success(), "could not list the release tree");
    let paths: Vec<_> = std::str::from_utf8(&paths.stdout)?
        .split_terminator('\0')
        .collect();
    let licences: BTreeSet<_> = paths
        .iter()
        .copied()
        .filter(|name| repository::root_licence_file(name))
        .collect();
    let workflow_home = repository::DEFAULT_WORKFLOW_HOME;
    let workflow = regex::Regex::new(&format!(
        r"(?m)^([ 	]*uses:[ 	]+(?:{}|{}))[^\s#]+",
        regex::escape(&repository::gate_workflow_prefix(workflow_home)),
        regex::escape(&repository::publish_workflow_prefix(workflow_home)),
    ))?;
    let link = regex::Regex::new(r"\[([^\[\]\n]+)\]\(([^()\s]+)\)")?;
    for path in paths {
        let file = root.join(path);
        let extension = file.extension();
        if path.starts_with(".github/workflows/")
            && extension.is_some_and(|ext| {
                ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
            })
        {
            let content = fs::read_to_string(&file)?;
            let updated = workflow.replace_all(&content, |cap: &regex::Captures<'_>| {
                format!("{}{tag}", &cap[1])
            });
            if updated != content {
                fs::write(file, updated.as_bytes())?;
            }
        } else if !licences.is_empty()
            && extension.is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            let content = fs::read_to_string(&file)?;
            let updated = link.replace_all(&content, |cap: &regex::Captures<'_>| {
                let target = cap[2].split(['#', '?']).next().unwrap_or_default();
                let parent = file.parent().unwrap_or(root);
                if parent.join(target).canonicalize().is_ok_and(|path| {
                    path.parent() == Some(root)
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| licences.contains(name))
                }) {
                    cap[1].to_owned()
                } else {
                    cap[0].to_owned()
                }
            });
            if updated != content {
                fs::write(file, updated.as_bytes())?;
            }
        }
    }
    for licence in licences {
        fs::remove_file(root.join(licence))?;
    }
    repository::repair_skills_for(root, forge)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(root: &Path, name: &str, host: &str) -> Result<PathBuf> {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        fs::write(
            dir.join(manifest::FILE),
            format!("version: 26.11.25 # release pin\nproject:\n  name: {name}\n  host: {host}\n"),
        )?;
        Ok(dir)
    }

    #[test]
    fn release_selection_excludes_the_checkout_and_its_host_from_preflight() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        checkout(&root, "canary", "staging.example.test")?;
        checkout(&root, "active-project", "firm.example.test")?;
        let excluded = checkout(&root, "held-project", "another.example.test")?;
        let fleet = Fleet::read(&root, &["held-project".into()], None)?;
        assert_eq!(
            fleet.projects.keys().collect::<Vec<_>>(),
            ["active-project"]
        );
        assert_eq!(fleet.hosts.len(), 2);
        assert!(!fleet.hosts.contains_key("https://another.example.test"));
        assert_eq!(fleet.staging, root.join("canary"));
        assert!(Fleet::read(&root, &["held-project".into()], Some(&excluded)).is_err());
        assert!(Fleet::read(&root, &["mistyped".into()], None).is_err());
        Ok(())
    }

    #[test]
    fn release_preflight_includes_registered_brand_hosts_and_forgejo_destinations() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        checkout(&root, "canary", "staging.example.test")?;
        let shared_host = "https://www.neonlaw.com";
        for (name, brand) in [("estate", "vesta"), ("divorce", "daybridge")] {
            let path = checkout(&root, name, shared_host)?;
            let manifest = path.join(manifest::FILE);
            fs::write(
                &manifest,
                format!("{}  brand: {brand}\n", fs::read_to_string(&manifest)?),
            )?;
            git_text(&path, &["init", "-q"])?;
            git_text(
                &path,
                &[
                    "remote",
                    "add",
                    "origin",
                    &format!("git@github.com:firm/{name}.git"),
                ],
            )?;
            git_text(
                &path,
                &[
                    "remote",
                    "set-url",
                    "--push",
                    "origin",
                    &format!("git@forge.example.test:firm/{name}.git"),
                ],
            )?;
        }
        let fleet = Fleet::read(&root, &[], None)?;
        let now = 10_000;
        let mut credentials = credentials::Credentials::default();
        for host in [shared_host, "https://staging.example.test"] {
            credentials.set(
                host,
                credentials::HostCredential {
                    token: "synthetic".into(),
                    person_email: None,
                    role: None,
                    expires_at: now + 7_200,
                },
            );
        }
        let rows = sessions(&fleet.site_sessions, &credentials, now);
        assert_eq!(rows.len(), 4);
        for host in [
            "https://www.vestaestateplanning.com",
            "https://www.daybridgedivorce.com",
        ] {
            assert_eq!(
                rows[host]["login"],
                format!("navigator site login --host {host}")
            );
            assert!(!fleet.hosts.contains_key(host));
        }
        assert!(rows[shared_host].get("login").is_none());
        let rows = forgejo_sessions(&fleet.forgejo_sessions, |_| Some(now + 60), now);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows["https://forge.example.test"]["projects"], 2);
        assert!(rows["https://forge.example.test"].get("login").is_some());
        let rows = forgejo_sessions(&fleet.forgejo_sessions, |_| Some(now + 3_600), now);
        assert!(rows["https://forge.example.test"].get("login").is_none());
        Ok(())
    }

    #[test]
    fn an_expired_forge_session_holds_only_its_project_rows() {
        let shared = "https://forge.example.test";
        let elsewhere = "https://other-forge.example.test";
        let hosts = BTreeMap::from([
            (
                shared.into(),
                BTreeSet::from(["alpha".into(), "beta".into()]),
            ),
            (elsewhere.into(), BTreeSet::from(["gamma".into()])),
        ]);
        let now = 10_000;
        let one_expired = forgejo_sessions(
            &hosts,
            |host| (host == elsewhere).then_some(now + 3_600),
            now,
        );
        let renewed = forgejo_sessions(&hosts, |_| Some(now + 3_600), now);
        for code in ["alpha", "beta"] {
            assert_eq!(
                forgejo_session_holds(code, &hosts, &one_expired),
                [format!("Sign in using the Git OAuth helper for {shared}")]
            );
            assert!(forgejo_session_holds(code, &hosts, &renewed).is_empty());
        }
        assert!(forgejo_session_holds("gamma", &hosts, &one_expired).is_empty());
        assert!(forgejo_session_holds("gamma", &hosts, &renewed).is_empty());
    }

    #[test]
    fn release_preflight_keeps_github_ssh_transport_out_of_forgejo_logins() {
        assert!(forgejo_host("git@ssh.github.com:firm/matter.git").is_none());
        assert!(forgejo_host("ssh://git@ssh.github.com:443/firm/matter.git").is_none());
        assert_eq!(
            forgejo_host("ssh://git@forge.example.test/firm/matter.git").as_deref(),
            Some("https://forge.example.test")
        );
    }

    #[test]
    fn release_preflight_reports_each_host_and_names_only_required_logins() {
        let hosts = BTreeMap::from([
            ("https://expired.example.test".into(), BTreeSet::new()),
            ("https://fresh.example.test".into(), BTreeSet::new()),
        ]);
        let mut credentials = credentials::Credentials::default();
        for (host, expires_at) in [
            ("https://expired.example.test", 9_999),
            ("https://fresh.example.test", 18_000),
        ] {
            credentials.set(
                host,
                credentials::HostCredential {
                    token: "synthetic".into(),
                    person_email: None,
                    role: None,
                    expires_at,
                },
            );
        }
        let rows = sessions(&hosts, &credentials, 10_000);
        assert_eq!(
            rows["https://expired.example.test"]["login"],
            "navigator site login --host https://expired.example.test"
        );
        assert!(rows["https://fresh.example.test"].get("login").is_none());
        assert!(rows.values().all(|row| row["expires_at"].is_string()));
    }

    #[test]
    fn preparing_a_github_only_staging_tree_adds_forgejo_workflows_and_moves_the_pins() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let dir = checkout(temp.path(), "canary", "staging.example.test")?;
        git_text(&dir, &["init", "-q"])?;
        fs::create_dir_all(dir.join(".github/workflows"))?;
        let workflows = repository::cd_workflow_for(repository::DEFAULT_WORKFLOW_HOME, "26.11.25");
        fs::write(dir.join(".github/workflows/cd.yml"), workflows)?;
        fs::write(dir.join("LICENSE"), "fixture\n")?;
        fs::write(
            dir.join("README.md"),
            "[Licence](LICENSE) and [record](notes.md).\n",
        )?;
        fs::write(dir.join("notes.md"), "Synthetic record.\n")?;
        git_text(&dir, &["add", "-A"])?;
        update_tree(&dir, "26.12.3", ForgeBackend::Forgejo)?;
        assert!(fs::read_to_string(dir.join(manifest::FILE))?
            .starts_with("version: 26.12.3 # release pin\n"));
        assert_eq!(
            fs::read_to_string(dir.join(".github/workflows/cd.yml"))?,
            repository::cd_workflow_for(repository::DEFAULT_WORKFLOW_HOME, "26.12.3"),
        );
        assert!(dir.join(repository::FORGEJO_GATE_WORKFLOW).exists());
        assert!(dir.join(repository::FORGEJO_CD_WORKFLOW).exists());
        assert_eq!(
            fs::read_to_string(dir.join("README.md"))?,
            "Licence and [record](notes.md).\n"
        );
        assert!(!dir.join("LICENSE").exists());
        Ok(())
    }

    /// Hold the shared credentials lock and store sessions for `hosts`, each
    /// expiring `expires_in` seconds from now.
    async fn sessions_for(hosts: &[&str], expires_in: i64) -> crate::projects::test_login::Login {
        let login = crate::projects::test_login::signed_in("https://unused.example.test").await;
        let mut stored = credentials::Credentials::default();
        for host in hosts {
            stored.set(
                *host,
                credentials::HostCredential {
                    token: "synthetic".into(),
                    person_email: None,
                    role: None,
                    expires_at: chrono::Utc::now().timestamp() + expires_in,
                },
            );
        }
        credentials::save(&credentials::default_credentials_path(), &stored).unwrap();
        login
    }

    fn fleet(root: &Path) -> Result<()> {
        checkout(root, "canary", "staging.example.test")?;
        checkout(root, "matter", "firm.example.test")?;
        Ok(())
    }

    #[test]
    fn a_named_staging_checkout_resolves_inside_the_selected_workspace() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fleet(&root)?;
        let fleet = Fleet::read(&root, &[], Some(Path::new("canary")))?;
        assert_eq!(fleet.staging, root.join("canary"));
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_registry_names_the_operator_command_when_publication_is_unavailable(
    ) -> Result<()> {
        use wiremock::matchers::{method, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let forge = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&forge)
            .await;
        let row = registry_readiness(&forge.uri(), "26.12.11", &BTreeSet::new()).await;
        assert_eq!(row["status"], "held");
        assert_eq!(row["issue"], "ENG-1500");
        assert_eq!(
            row["command"],
            format!(
                "navigator forgejo release mirror --url {} --version 26.12.11",
                forge.uri()
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_dry_run_reports_each_session_and_the_selected_projects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let hosts = ["https://staging.example.test", "https://firm.example.test"];
        let _login = sessions_for(&hosts, 7_200).await;
        let fleet = Fleet::read(&root, &[], None)?;
        let site_rows = sessions(
            &fleet.site_sessions,
            &credentials::load(&credentials::default_credentials_path())?,
            chrono::Utc::now().timestamp(),
        );
        assert_eq!(
            site_rows.keys().copied().collect::<Vec<_>>(),
            [hosts[1], hosts[0]]
        );
        assert_eq!(fleet.projects.keys().collect::<Vec<_>>(), ["matter"]);
        // Outside a dry run, a Navigator other than the tag refuses to generate files.
        let error = bump(
            Some(&root),
            "1.0.0",
            false,
            false,
            &[],
            None,
            "navigator-fleet-1.0.0",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Navigator 1.0.0"), "{error:#}");
        assert_eq!(
            run(Some(&root), "not-a-tag", false, true, &[], None, None).await,
            ExitCode::FAILURE
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_expiring_session_holds_the_run_and_its_projects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let _login = sessions_for(&["https://staging.example.test"], 7_200).await;
        assert!(
            !bump(
                Some(&root),
                "26.12.3",
                false,
                true,
                &[],
                None,
                "navigator-fleet-26.12.3"
            )
            .await?
        );
        assert_eq!(
            run(Some(&root), "26.12.3", false, true, &[], None, None).await,
            ExitCode::FAILURE
        );
        let error = recheck_sessions(&root.join("matter"), &[]).unwrap_err();
        assert!(error.to_string().contains("needs renewal"), "{error:#}");
        recheck_sessions(
            &root.join("canary"),
            &["https://github.com/firm/canary.git".into()],
        )?;
        let ledger = Ledger::open(temp.path(), "26.12.3")?;
        let row = release_project(
            &root.join("matter"),
            "26.12.3",
            false,
            &ledger,
            &mut BTreeMap::new(),
        )
        .await?;
        assert_eq!(row["status"], "held");
        assert_eq!(
            row["logins"][0],
            "navigator site login --host https://firm.example.test"
        );
        Ok(())
    }

    #[test]
    fn project_coordinates_refuse_a_mismatched_or_unsafe_manifest() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dir = checkout(root, "matter", "firm.example.test")?;
        let refusal = |code: &str| Coordinates::read(&dir, code).err().map(|e| e.to_string());
        assert!(refusal("other")
            .unwrap()
            .contains("differs from project.name"));
        for (manifest, reason) in [
            (
                "version: 26.11.25\nproject:\n  name: matter\n  host: https://firm.example.test/path\n",
                "invalid Project host",
            ),
            (
                "version: 26.11.25\nproject:\n  name: matter\n  host: firm.example.test\n  brand: nobody\n",
                "unregistered Project brand",
            ),
        ] {
            fs::write(dir.join(manifest::FILE), manifest)?;
            let error = refusal("matter").unwrap();
            assert!(error.contains(reason), "{error}");
        }
        fs::write(
            dir.join(manifest::FILE),
            "version: 26.11.25\nproject: matter\n",
        )?;
        assert!(refusal("matter")
            .unwrap()
            .contains("project.host is missing"));
        Ok(())
    }

    #[test]
    fn the_fleet_needs_exactly_one_staging_checkout() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let file = root.join("file");
        fs::write(&file, "")?;
        assert!(Fleet::read(&file, &[], None).is_err());
        checkout(&root, "matter", "firm.example.test")?;
        let error = Fleet::read(&root, &[], None).err().unwrap().to_string();
        assert!(error.contains("--staging-project"), "{error}");
        let error = Fleet::read(&root, &[], Some(&root.join("matter")))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("must target staging"), "{error}");
        let outside = tempfile::tempdir()?;
        let canary = checkout(outside.path(), "canary", "staging.example.test")?;
        git_text(&canary, &["init", "-q"])?;
        git_text(
            &canary,
            &[
                "remote",
                "add",
                "origin",
                "ssh://git@forge.example.test/firm/canary.git",
            ],
        )?;
        let fleet = Fleet::read(&root, &[], Some(&canary))?;
        assert_eq!(fleet.projects.keys().collect::<Vec<_>>(), ["matter"]);
        assert!(fleet.site_sessions["https://staging.example.test"].contains("canary"));
        assert!(fleet.forgejo_sessions["https://forge.example.test"].contains("canary"));
        checkout(&root, "second-canary", "staging.example.test")?;
        checkout(&root, "canary", "staging.example.test")?;
        assert!(Fleet::read(&root, &[], None).is_err());
        Ok(())
    }

    #[test]
    fn only_a_nonempty_delivery_warning_list_is_recorded() {
        let mut warnings = BTreeMap::new();
        collect_mirror_warnings("a", &json!({"delivery": {"warnings": []}}), &mut warnings);
        collect_mirror_warnings("b", &json!({"status": "review"}), &mut warnings);
        collect_mirror_warnings(
            "c",
            &json!({"delivery": {"warnings": ["mirror behind"]}}),
            &mut warnings,
        );
        assert_eq!(warnings.keys().collect::<Vec<_>>(), ["c"]);
    }

    /// ENG-1416 (A1): across the fleet, the empty repository lands in
    /// attention with its exact resume command and never pauses delivery;
    /// later Projects proceed, and only a generic held repository pauses.
    #[test]
    fn the_fleet_names_needs_scaffold_resume_and_other_projects_proceed() {
        let empty = json!({
            "status":"needs scaffold resume",
            "reason":"no tracked files on any branch",
            "resume":"navigator project scaffold --resume sample",
        });
        let healthy =
            json!({"status":"review","url":"https://forge.example.test/pull/1","head":"abc"});
        let broken = json!({"status":"held","error":"forge unavailable"});
        let rows = [("sample", empty), ("healthy", healthy), ("broken", broken)];
        let mut attention = BTreeMap::new();
        let mut paused = false;
        for (code, row) in rows {
            match classify(&row) {
                RowOutcome::Verified => {}
                RowOutcome::Draft => unreachable!("no drafts in this fleet"),
                RowOutcome::Attention { pauses } => {
                    paused |= pauses;
                    attention.insert(code, row);
                }
            }
            if code == "broken" {
                assert!(paused, "a generic held repository pauses the fleet");
            } else {
                assert!(!paused, "an empty repository never pauses later Projects");
            }
        }
        assert_eq!(
            attention["sample"]["resume"],
            "navigator project scaffold --resume sample"
        );
        assert_eq!(attention["sample"]["status"], "needs scaffold resume");
        assert_eq!(attention["broken"]["status"], "held");
    }

    /// A signing Project checkout of `canary` at its base commit.
    fn signing_checkout(root: &Path) -> Result<PathBuf> {
        let dir = checkout(root, "canary", "staging.example.test")?;
        fs::write(dir.join("README.md"), "# Canary\n")?;
        let key = root.join("key");
        ensure!(std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f", key.to_str().unwrap()])
            .status()?
            .success());
        git_text(&dir, &["init", "-q", "-b", "main"])?;
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("user.signingkey", key.to_str().unwrap()),
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git_text(&dir, &["config", name, value])?;
        }
        git_text(&dir, &["add", "-A"])?;
        git_text(&dir, &["commit", "-qm", "base"])?;
        Ok(dir)
    }

    #[tokio::test]
    async fn preparation_signs_a_pinned_snapshot_and_keeps_only_a_gated_one() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = signing_checkout(&root)?;
        let base = git_text(&dir, &["rev-parse", "HEAD"])?;
        let targets = Targets {
            primary: "https://forge.example.test/firm/canary".into(),
            reference: "https://forge.example.test/firm/canary".into(),
            destinations: vec![],
        };
        // The release gate runs the Navigator binary, which a test harness is
        // not, so the signed proposal is never recorded as prepared.
        let error = prepare(&dir, &targets, &base, "26.12.3", None)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("release gate"), "{error:#}");
        let saved = git(
            &dir,
            &["show-ref", "--verify", "--quiet", &prepared_ref("26.12.3")],
        )?;
        assert_eq!(saved.status.code(), Some(1));

        // A proposal saved before an interruption is reused when it pins the tag.
        git_text(&dir, &["update-ref", &prepared_ref("26.11.25"), &base])?;
        assert_eq!(
            prepare(&dir, &targets, &base, "26.11.25", None).await?,
            base
        );
        git_text(&dir, &["update-ref", &prepared_ref("26.12.4"), &base])?;
        let error = prepare(&dir, &targets, &base, "26.12.4", None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("pins another release"),
            "{error:#}"
        );
        Ok(())
    }

    /// A one-commit git checkout whose main carries exactly `workflow`.
    fn workflow_checkout(workflow: Option<&str>) -> Result<(tempfile::TempDir, String)> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        git_text(dir, &["init", "-q", "-b", "main"])?;
        git_text(dir, &["config", "user.email", "test@example.com"])?;
        git_text(dir, &["config", "user.name", "Test"])?;
        if let Some(workflow) = workflow {
            let path = dir.join(".github/workflows/ci.yml");
            fs::create_dir_all(path.parent().expect("workflow parent"))?;
            fs::write(path, workflow)?;
        }
        fs::write(dir.join("README.md"), "fixture\n")?;
        git_text(dir, &["add", "-A"])?;
        git_text(dir, &["commit", "-qm", "workflow"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        Ok((temp, sha))
    }

    /// ENG-1492: the preview proves main still defines the gate check the
    /// protection requires — a direct job posts `ci`, a thin caller of the
    /// shared gate posts `ci / ci`, and a workflow posting anything the
    /// protection does not require is a hold, not a silent wait.
    #[tokio::test]
    async fn the_preview_proves_the_gate_workflow_on_main_posts_the_required_check() -> Result<()> {
        let direct = "jobs:\n  ci:\n    steps:\n      - run: 'true'\n";
        let caller = format!(
            "jobs:\n  ci:\n    uses: {}/.github/workflows/project-gate.yml@26.12.3\n",
            repository::DEFAULT_WORKFLOW_HOME
        );
        let contexts = |names: &[&str]| {
            names
                .iter()
                .copied()
                .map(String::from)
                .collect::<Vec<String>>()
        };
        let (temp, sha) = workflow_checkout(Some(direct))?;
        let row = gate_workflow_row(temp.path(), &sha, true, &contexts(&["ci"]))?;
        assert_eq!(row["path"], ".github/workflows/ci.yml");
        assert_eq!(row["context"], "ci");

        let (temp, sha) = workflow_checkout(Some(&caller))?;
        let row = gate_workflow_row(temp.path(), &sha, true, &contexts(&["ci / ci"]))?;
        assert_eq!(row["context"], "ci / ci");
        let error = gate_workflow_row(temp.path(), &sha, true, &contexts(&["ci"]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not require"), "{error}");

        let (temp, sha) = workflow_checkout(None)?;
        let error = gate_workflow_row(temp.path(), &sha, true, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("no workflow on main defines"), "{error}");
        Ok(())
    }

    /// ENG-1492: a Forgejo primary's preview holds on a missing generated
    /// gate workflow with its sync-skills remedy, and passes once main
    /// carries it.
    #[tokio::test]
    async fn the_preview_holds_on_a_missing_forgejo_gate_and_passes_when_present() -> Result<()> {
        let (temp, sha) = workflow_checkout(None)?;
        let error = gate_workflow_row(temp.path(), &sha, false, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("sync-skills"), "{error}");
        let dir = temp.path();
        fs::create_dir_all(dir.join(".forgejo/workflows"))?;
        fs::write(
            dir.join(repository::FORGEJO_GATE_WORKFLOW),
            "on: [push]\njobs:\n  gate:\n    steps:\n      - run: 'true'\n",
        )?;
        git_text(dir, &["add", "-A"])?;
        git_text(dir, &["commit", "-qm", "forgejo gate"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        let row = gate_workflow_row(dir, &sha, false, &[])?;
        assert_eq!(row["path"], repository::FORGEJO_GATE_WORKFLOW);
        Ok(())
    }
}
