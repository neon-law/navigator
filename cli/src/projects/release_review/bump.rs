//! Prepare signed release topics and resume the protected review lane.

use super::{
    fetch, git, git_text, pin_at, review_checkout, skip_reason, verify_staging_review, Ledger,
    Mode, Progress, Upstream,
};
use crate::{
    credentials,
    projects::{
        forge_forgejo::ForgejoForge, manifest, release_preflight, repository, watch,
        workspace_skills,
    },
};
use anyhow::{ensure, Context, Result};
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
    /// Each forge host's Project codes.
    forgejo_sessions: BTreeMap<String, BTreeSet<String>>,
    /// Each forge host's organizations, whose membership the preflight reads.
    forgejo_orgs: BTreeMap<String, BTreeSet<String>>,
}

impl Fleet {
    #[cfg(test)]
    fn read(root: &Path, excluded: &[String], staging: Option<&Path>) -> Result<Self> {
        Self::read_with(root, excluded, staging, super::staging_host_url)
    }

    fn read_with(
        root: &Path,
        excluded: &[String],
        staging: Option<&Path>,
        is_staging_site: fn(&str) -> bool,
    ) -> Result<Self> {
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
        let mut forgejo_orgs = BTreeMap::<String, BTreeSet<String>>::new();
        let mut staging_projects = Vec::new();
        for (code, dir) in directories {
            if excluded.contains(&code) {
                continue;
            }
            let project = Coordinates::read_with(&dir, &code, is_staging_site)?;
            site_sessions
                .entry(project.host.clone())
                .or_default()
                .insert(code.clone());
            if let Some((host, org)) = checkout_forgejo_repository(&dir)? {
                forgejo_orgs.entry(host.clone()).or_default().insert(org);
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
        let canary = Coordinates::read_with(&staging, code, is_staging_site)?;
        ensure!(
            canary.staging,
            "the selected staging Project must target staging"
        );
        if !projects.values().any(|path| *path == staging) {
            site_sessions
                .entry(canary.host.clone())
                .or_default()
                .insert(code.to_owned());
            if let Some((host, org)) = checkout_forgejo_repository(&staging)? {
                forgejo_orgs.entry(host.clone()).or_default().insert(org);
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
            forgejo_orgs,
        })
    }

    /// Take each closed or archived Project out of the run before any review
    /// opens, returning its reason by code. A Project whose live status cannot
    /// be read stays in, for readiness to hold with its cause.
    async fn skip_closed(&mut self) -> BTreeMap<String, String> {
        let mut live = BTreeMap::new();
        let mut skipped = BTreeMap::new();
        for (code, dir) in &self.projects {
            if let Ok(Some(reason)) = skip_reason(dir, &mut live).await {
                skipped.insert(code.clone(), reason);
            }
        }
        self.projects.retain(|code, _| !skipped.contains_key(code));
        for codes in self
            .hosts
            .values_mut()
            .chain(self.site_sessions.values_mut())
            .chain(self.forgejo_sessions.values_mut())
        {
            codes.retain(|code| !skipped.contains_key(code));
        }
        self.site_sessions.retain(|_, codes| !codes.is_empty());
        self.forgejo_sessions.retain(|_, codes| !codes.is_empty());
        let hosts = &self.hosts;
        self.production_hosts
            .retain(|host| hosts.get(host).is_some_and(|codes| !codes.is_empty()));
        skipped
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
    manifest_host: String,
    brand: Option<views::brand::BrandKey>,
    staging: bool,
}

impl Coordinates {
    fn read(dir: &Path, code: &str) -> Result<Self> {
        Self::read_with(dir, code, super::staging_host_url)
    }

    fn read_with(dir: &Path, code: &str, is_staging_site: fn(&str) -> bool) -> Result<Self> {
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
        let manifest_host = credentials::origin(host);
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
        let staging = is_staging_site(&host);
        let brand = manifest
            .brand
            .as_deref()
            .map(|name| {
                views::brand::BrandKey::parse(name)
                    .with_context(|| format!("{code}: unregistered Project brand {name}"))
            })
            .transpose()?;
        Ok(Self {
            host,
            manifest_host,
            brand,
            staging,
        })
    }
}

/// The canary's hostname is not enough: its deployment must report
/// `staging: true` on `/version`, so a canary whose host serves production
/// data is refused before any rollout side effect.
async fn confirm_staging_deployment(host: &str) -> Result<()> {
    #[cfg(test)]
    ensure!(
        host.starts_with("http://127.0.0.1:"),
        "staging deployment requires a loopback fixture"
    );
    let version: Value = crate::remote::authenticated_client_builder(host)?
        .timeout(std::time::Duration::from_secs(30))
        .build()?
        .get(format!("{host}/version"))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("read the staging deployment's version at {host}"))?
        .json()
        .await
        .with_context(|| format!("read the staging deployment's version at {host}"))?;
    ensure!(
        version["staging"] == true,
        "the selected staging Project's deployment at {host} does not report staging; \
         select a canary on the staging deployment"
    );
    Ok(())
}

/// The forge host and organization of the checkout's `origin`.
fn checkout_forgejo_repository(dir: &Path) -> Result<Option<(String, String)>> {
    if !dir.join(".git").exists() {
        return Ok(None);
    }
    let origin = git_text(dir, &["remote", "get-url", "origin"])?;
    Ok(forgejo_host(&origin).and_then(|root| {
        let repository = ForgejoForge::remote_repository(&root, &origin).ok()?;
        let (org, _) = repository.split_once('/')?;
        Some((root, org.to_owned()))
    }))
}

pub(crate) fn forgejo_host(remote: &str) -> Option<String> {
    ForgejoForge::remote_root(remote).ok()
}

const FORGEJO_PUSH_RESERVE: i64 = 5 * 60;

/// Estimate the serial rollout at five minutes per checkout, including staging.
/// The separate per-Project recheck retains its existing time budget.
fn estimated_run_seconds(project_count: usize) -> i64 {
    const SECONDS_PER_PROJECT: i64 = 5 * 60;
    i64::try_from(project_count)
        .unwrap_or(i64::MAX)
        .saturating_mul(SECONDS_PER_PROJECT)
}

/// Read each forge host's standing credential and prove it before any work.
async fn forgejo_credentials<'a>(
    fleet: &'a Fleet,
    now: i64,
    estimated_run_seconds: i64,
    credential_at: &(dyn Fn(&str) -> Option<(String, i64)> + Sync),
) -> BTreeMap<&'a str, Value> {
    let mut rows = BTreeMap::new();
    for (host, codes) in &fleet.forgejo_sessions {
        let orgs = fleet.forgejo_orgs.get(host).cloned().unwrap_or_default();
        let credential = credential_at(host);
        let expires = credential
            .as_ref()
            .and_then(|(_, expires)| chrono::DateTime::from_timestamp(*expires, 0));
        let mut row = if credential.as_ref().is_some_and(|(_, expires)| {
            expires.saturating_sub(now) <= estimated_run_seconds.max(FORGEJO_PUSH_RESERVE)
        }) {
            json!({
                "projects": codes.len(),
                "token": super::forgejo_credentials::TOKEN_NAME,
                "status": "expires_during_run",
                "fix": format!(
                    "{host} credential expires within the fleet run budget; store the standing {} token",
                    super::forgejo_credentials::TOKEN_NAME
                )
            })
        } else {
            super::forgejo_credentials::check(
                host,
                &orgs,
                codes.len(),
                credential.map(|(token, _)| token),
            )
            .await
        };
        row["expires_at"] = json!(expires);
        row["estimated_run_seconds"] = json!(estimated_run_seconds);
        rows.insert(host.as_str(), row);
    }
    rows
}

pub(super) fn recheck_sessions(dir: &Path, primary: &str) -> Result<()> {
    let code = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing Project code")?;
    let project = Coordinates::read(dir, code)?;
    let credentials = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    let host = &project.host;
    ensure!(
        !login_needed(credentials.get(host), now),
        "Navigator session needs renewal before publishing: navigator site login --host {host}"
    );
    if let Some(host) = forgejo_host(primary) {
        let expiry = crate::forgejo_release::git_credential_expiry(&host)?;
        ensure!(
            expiry.saturating_sub(now) > FORGEJO_PUSH_RESERVE,
            "the Forgejo credential for {host} expires within five minutes; store the standing {} token",
            super::forgejo_credentials::TOKEN_NAME
        );
    }
    Ok(())
}

fn login_needed(entry: Option<&credentials::HostCredential>, now: i64) -> bool {
    login_needed_for(entry, now, 0)
}

fn login_needed_for(
    entry: Option<&credentials::HostCredential>,
    now: i64,
    estimated_run_seconds: i64,
) -> bool {
    let project_budget = (super::push::CHECK_TIMEOUT * 2).as_secs();
    let budget = estimated_run_seconds.max(i64::try_from(project_budget).unwrap_or(i64::MAX));
    entry.is_none_or(|entry| {
        entry.token.trim().is_empty() || entry.expires_at.saturating_sub(now) <= budget
    })
}

fn sessions<'a>(
    hosts: &'a BTreeMap<String, BTreeSet<String>>,
    credentials: &credentials::Credentials,
    now: i64,
    estimated_run_seconds: i64,
) -> BTreeMap<&'a str, Value> {
    hosts
        .iter()
        .map(|(host, codes)| {
            let entry = credentials
                .get(host)
                .filter(|entry| !entry.token.trim().is_empty());
            let expiry =
                entry.and_then(|entry| chrono::DateTime::from_timestamp(entry.expires_at, 0));
            let mut row = json!({
                "expires_at":expiry,"projects":codes.len(),
                "identity":entry.and_then(|session| session.person_email.as_deref()),
                "estimated_run_seconds":estimated_run_seconds
            });
            if login_needed_for(entry, now, estimated_run_seconds) {
                row["login"] = json!(format!("navigator site login --host {host}"));
                row["reason"] = json!(match expiry {
                    None => "session unavailable",
                    Some(_) if entry.is_some_and(|session| session.expires_at <= now) =>
                        "session expired",
                    Some(_) => "session does not cover the fleet run and per-Project check budget",
                });
            }
            (host.as_str(), row)
        })
        .collect()
}

#[cfg(test)]
async fn run(
    root: &Path,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: Option<&str>,
) -> ExitCode {
    run_approved(
        root,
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
    root: &Path,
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
        root,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        &rollout_id,
        approved_head,
        Upstream::default(),
    )
    .await
    {
        Ok(done) => crate::commands::passed(done),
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
    root: &Path,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: &str,
) -> Result<bool> {
    bump_approved(
        root,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        rollout_id,
        None,
        Upstream::default(),
    )
    .await
}

/// Record why each Project outside this rollout was left out.
fn record_skipped(
    ledger: &Ledger,
    root: &Path,
    skipped: &BTreeMap<String, String>,
    excluded: &[String],
) {
    let skipped = skipped.iter().map(|(code, why)| (code, why.as_str()));
    let excluded = excluded.iter().map(|code| (code, "excluded from rollout"));
    for (code, reason) in skipped.chain(excluded) {
        let row = json!({"status":"skipped","reason":reason});
        ledger.record_observation(&root.join(code), &row);
    }
}

#[allow(clippy::too_many_arguments)]
async fn bump_approved(
    root: &Path,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: &str,
    approved_head: Option<&str>,
    upstream: Upstream,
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
    let rollout = Box::pin(rollout(
        root,
        tag,
        draft,
        dry_run,
        excluded,
        staging_project,
        rollout_id,
        approved_head,
        upstream,
    ));
    let mut hosts = crate::projects::repoint::checkout_hosts(root);
    if let Some(host) = staging_project
        .and_then(|selected| {
            manifest::read(&root.join(selected)).or_else(|| manifest::read(selected))
        })
        .and_then(|manifest| manifest.host)
    {
        hosts.push(host);
    }
    if dry_run {
        crate::serving_host::read_only(hosts, rollout).await
    } else {
        crate::serving_host::learn(hosts).await;
        rollout.await
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // The sequence orders rollout side effects.
async fn rollout(
    root: &Path,
    tag: &str,
    draft: bool,
    dry_run: bool,
    excluded: &[String],
    staging_project: Option<&Path>,
    rollout_id: &str,
    approved_head: Option<&str>,
    upstream: Upstream,
) -> Result<bool> {
    let mut fleet = Fleet::read_with(root, excluded, staging_project, upstream.is_staging)?;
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
        let estimate = estimated_run_seconds(fleet.projects.len() + 1);
        crate::projects::workspace_sessions::renew(
            fleet.site_sessions.keys().map(String::as_str).collect(),
            &|session, now| login_needed_for(session, now, estimate),
        )
        .await?;
    }
    let skipped = fleet.skip_closed().await;
    let credentials = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    let estimate = estimated_run_seconds(fleet.projects.len() + 1);
    let sessions = sessions(&fleet.site_sessions, &credentials, now, estimate);
    let sites_ready = sessions.values().all(|row| row.get("login").is_none());
    let forgejo = forgejo_credentials(&fleet, now, estimate, &|host| {
        if dry_run || !sites_ready {
            crate::forgejo_release::cached_git_credential(host).ok()
        } else {
            crate::forgejo_release::git_credential(host, &[]).ok()
        }
    })
    .await;
    let ready = sites_ready && forgejo.values().all(|row| row.get("fix").is_none());
    if dry_run {
        let mut plan = readiness(&fleet, tag, rollout_id, &sessions, &forgejo, upstream).await;
        finish_preview(&mut plan, &skipped, excluded);
        println!("{plan}");
        return Ok(plan["ready"] == true);
    }
    if !ready {
        println!(
            "{}",
            json!({"release":tag,"rollout_id":rollout_id,
            "sessions":sessions,"forgejo_credentials":forgejo,"ready":false,
            "projects":fleet.projects.keys().collect::<Vec<_>>(),"excluded":excluded,
            "skipped":skipped})
        );
        return Ok(false);
    }
    ensure!(
        tag == crate::cli_version(),
        "run the bump with Navigator {tag} to generate its Project files"
    );
    let code = fleet
        .staging
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing staging Project name")?;
    confirm_staging_deployment(&Coordinates::read(&fleet.staging, code)?.host).await?;
    let home = std::env::home_dir().context("cannot locate the private release ledger")?;
    let mut ledger = Ledger::open(&home, tag)?;
    ledger.bind_scope(
        rollout_id,
        &json!({"hosts":fleet.hosts,
        "projects":fleet.projects.keys().collect::<Vec<_>>(),
        "staging":fleet.staging.file_name().and_then(|name| name.to_str())}),
    )?;
    ledger.start_scratch()?;
    record_skipped(&ledger, &fleet.root, &skipped, excluded);
    ledger.approved_head = approved_head.map(str::to_owned);
    ledger.upstream = upstream;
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
    for (code, observation) in &attention {
        if let Some(dir) = fleet.projects.get(code) {
            ledger.record_observation(dir, observation);
        } else if fleet.staging.file_name().and_then(|name| name.to_str()) == Some(code.as_str()) {
            ledger.record_observation(&fleet.staging, observation);
        }
    }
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
        let registries =
            check_registries_with_mode(&fleet, tag, BTreeMap::new(), RegistryMode::PublishMissing)
                .await;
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
        let reason = stage["reason"]
            .as_str()
            .or_else(|| stage["package"].as_str())
            .unwrap_or("staging delivery is unverified");
        ledger.record_observation(&fleet.staging, &json!({"status":"held","reason":reason}));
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

    let (verified, drafts) = deliver(&fleet, tag, draft, &ledger, &mut attention).await;
    let receipts = if !draft && attention.is_empty() && drafts.is_empty() {
        post_rollout_receipts(&pre_rollout, tag, rollout_id, &mut attention).await?
    } else {
        BTreeMap::new()
    };
    let complete = !draft && attention.is_empty() && drafts.is_empty();
    println!(
        "{}",
        json!({
            "release":tag,"rollout_id":rollout_id,"verified":verified,"drafts":drafts,
            "archive_receipts":receipts,"complete":complete,"attention":attention,
            "skipped":skipped,
        })
    );
    Ok(attention.is_empty())
}

fn finish_preview(plan: &mut Value, skipped: &BTreeMap<String, String>, excluded: &[String]) {
    let excluded = excluded.iter().collect::<BTreeSet<_>>();
    plan.as_object_mut()
        .expect("preview is a JSON object")
        .remove("id");
    plan["skipped"] = json!(skipped);
    plan["excluded"] = json!(excluded);
    plan["id"] = json!(model::documents::sha256_hex(plan.to_string().as_bytes()));
}

/// Release every participating Project in order, pausing after the first that needs attention.
async fn deliver<'a>(
    fleet: &'a Fleet,
    tag: &str,
    draft: bool,
    ledger: &Ledger,
    attention: &mut BTreeMap<String, Value>,
) -> (usize, BTreeMap<&'a String, Value>) {
    let mut live = BTreeMap::new();
    let mut paused = false;
    let mut verified = 0;
    let mut drafts = BTreeMap::new();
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
        ledger.record_observation(dir, &row);
        match classify(&row) {
            RowOutcome::Verified => verified += 1,
            RowOutcome::Draft => {
                drafts.insert(code, row);
            }
            RowOutcome::Attention { pauses } => {
                paused |= pauses;
                attention.insert(code.clone(), row);
            }
        }
    }
    (verified, drafts)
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

#[derive(Clone, Copy)]
enum RegistryMode {
    ReadOnly,
    PublishMissing,
}

async fn registry_readiness(
    forge: &str,
    tag: &str,
    sites: &BTreeSet<String>,
    mode: RegistryMode,
) -> Value {
    use project_scaffold::forgejo_release::Registry;

    let registry = Registry::<String>::new(forge, String::new());
    let mut failures = Vec::new();
    match registry {
        Ok(registry) => match registry.is_available(tag).await {
            Ok(true) => return json!({"status":"available"}),
            Ok(false) => {
                failures.push("the registry is missing the target archive or checksum".to_owned());
                for site in sites
                    .iter()
                    .filter(|_| matches!(mode, RegistryMode::PublishMissing))
                {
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
    forges: RegistrySites,
) -> BTreeMap<String, Value> {
    check_registries_with_mode(fleet, tag, forges, RegistryMode::ReadOnly).await
}

async fn check_registries_with_mode(
    fleet: &Fleet,
    tag: &str,
    mut forges: RegistrySites,
    mode: RegistryMode,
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
        let row = registry_readiness(&forge, tag, &sites, mode).await;
        rows.insert(forge, row);
    }
    rows
}

fn forgejo_session_holds(
    code: &str,
    projects_by_host: &BTreeMap<String, BTreeSet<String>>,
    sessions: &BTreeMap<&str, Value>,
) -> Vec<String> {
    projects_by_host
        .iter()
        .filter(|(_, projects)| projects.contains(code))
        .filter_map(|(host, _)| {
            sessions.get(host.as_str())?["fix"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

/// Each production host's pre-rollout Archive Receipt for this rollout.
async fn pre_rollout_archives<'a>(
    fleet: &'a Fleet,
    tag: &str,
    rollout_id: &str,
    sessions: &BTreeMap<&str, Value>,
) -> BTreeMap<&'a String, Value> {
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
    archives
}

fn every_status<K>(rows: &BTreeMap<K, Value>, status: &str) -> bool {
    rows.values().all(|row| row["status"] == status)
}

async fn readiness(
    fleet: &Fleet,
    tag: &str,
    rollout_id: &str,
    sessions: &BTreeMap<&str, Value>,
    forgejo_sessions: &BTreeMap<&str, Value>,
    upstream: Upstream,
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
        if let Some(head) = row["primary_head"].as_str() {
            match (upstream.repository_preview)(dir, head) {
                Ok(gate) => {
                    if gate["status"] != "passed" {
                        holds.push("offline repository preview requires review".into());
                    }
                    row["repository_preview"] = gate;
                }
                Err(error) => holds.push(format!("offline repository preview: {error:#}")),
            }
        }
        if !holds.is_empty() {
            row["status"] = json!("held");
        }
        row["holds"] = json!(holds);
        projects.insert(name, row);
    }
    let registries = check_registries(fleet, tag, registries).await;
    let staging = fleet
        .staging
        .file_name()
        .expect("Fleet has named checkouts")
        .to_string_lossy();
    let row = projects
        .get_mut(&staging)
        .expect("invariant: the loop above files staging's row");
    verify_preview_canary(row, &registries, tag, upstream).await;
    let archives = pre_rollout_archives(fleet, tag, rollout_id, sessions).await;
    let mut workspace_holds = Vec::new();
    let mut workspace_pending = Vec::new();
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
            Ok(report) => (workspace_holds, workspace_pending) = (report.missing, report.pending),
            Err(error) => workspace_holds.push(format!("{error:#}")),
        }
    }
    let release_matches = crate::cli_version() == tag;
    let ready = [
        workspace_holds.is_empty(),
        release_matches,
        sessions.values().all(|row| row.get("login").is_none()),
        forgejo_sessions
            .values()
            .all(|row| row.get("fix").is_none()),
        every_status(&projects, "ready"),
        every_status(&registries, "available"),
        every_status(&archives, "verified"),
    ];
    let mut plan = json!({"release":tag,"installed_release":crate::cli_version(),
        "rollout_id":rollout_id,"canary":staging,"projects":projects,"archive_receipts":archives,"registries":registries,
        "workspace_holds":workspace_holds,"workspace_pending":workspace_pending,
        "ready":ready == [true; 7]});
    plan["session_holds"] = json!(sessions
        .iter()
        .filter_map(|(host, report)| report["login"].as_str().map(|reason| (*host, reason)))
        .chain(
            forgejo_sessions
                .iter()
                .filter_map(|(host, report)| report["fix"].as_str().map(|fix| (*host, fix))),
        )
        .collect::<BTreeMap<_, _>>());
    plan["sessions"] = json!(sessions);
    plan["forgejo_credentials"] = json!(forgejo_sessions);
    plan
}

async fn verify_preview_canary(
    row: &mut Value,
    registries: &BTreeMap<String, Value>,
    tag: &str,
    upstream: Upstream,
) {
    if let Some(host) = row["host"].as_str().map(str::to_owned) {
        if let Err(error) = confirm_staging_deployment(&host).await {
            row["status"] = json!("held");
            if let Some(holds) = row["holds"].as_array_mut() {
                holds.push(json!(format!("{error:#}")));
            }
        }
    }
    if let Some(forge) = row["primary"]
        .as_str()
        .and_then(forgejo_host)
        .filter(|forge| {
            registries
                .get(forge)
                .is_some_and(|result| result["status"] == "available")
        })
    {
        let registry = crate::forgejo_release::Registry::new(&forge, String::new());
        let verification = async { (upstream.archive_digest)(&registry?, tag).await }.await;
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
    row["manifest_host"] = json!(coordinates.manifest_host);
    if let Some(login) = sessions
        .get(coordinates.host.as_str())
        .and_then(|session| session["login"].as_str())
    {
        session_holds.push(login.to_owned());
    }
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
    let needs_mirror_check = inventory.needs_mirror_check();
    let origin = inventory
        .origin
        .context("Project has no recorded source repository")?;
    if let Some(forge) = forgejo_host(&origin) {
        registries
            .entry(forge)
            .or_default()
            .insert(coordinates.host.clone());
    }
    let mut holds = Vec::new();
    if let Err(error) = watch::verify_release_remotes(dir, &origin) {
        holds.push(format!("{error:#}"));
    }
    row["primary"] = json!(origin);
    let primary = cached_forgejo(&origin)?;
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
    row["mirror"] = if needs_mirror_check {
        json!({"status":"unavailable"})
    } else {
        json!({"status":"not configured"})
    };
    if let Ok(sha) = &revision {
        if needs_mirror_check {
            match super::mirror_evidence(dir, code, project.firm_id).await {
                Ok(evidence) => {
                    if let Err(error) = super::verify_mirror_head(&evidence, sha) {
                        holds.push(format!("Project mirror: {error:#}"));
                    }
                    row["mirror"] = evidence;
                }
                Err(error) => holds.push(format!("Project mirror: {error:#}")),
            }
        }
    }
    if let Err(error) = primary.verify_protection("main").await {
        holds.push(format!("main protection: {error:#}"));
    }
    if let Ok(sha) = &revision {
        // ENG-1492: prove the gate workflow main defines still posts the
        // check the protection requires — a renamed or removed gate holds
        // every review on a check run that never posts.
        match gate_workflow_row(dir, sha) {
            Ok(workflow) => row["gate_workflow"] = workflow,
            Err(error) => holds.push(format!("gate workflow: {error:#}")),
        }
        // ENG-1492: standing-runner readiness — the same queue the standing
        // controller polls must be readable with this credential, or no
        // runner can ever pick the gate job up.
        row["runner_queue"] = match primary.standing_runner_queue().await {
            Ok(queue) => queue,
            Err(error) => {
                holds.push(format!("standing runner: {error:#}"));
                json!({"status": "unavailable"})
            }
        };
    }
    if staging {
        if let Err(error) = primary.verify_workspace().await {
            holds.push(format!("staging Actions settings: {error:#}"));
        }
    }
    if let Ok(sha) = &revision {
        match snapshot_documents(dir, sha, &coordinates, code).await {
            Ok(mut report) => {
                if !report.errors.is_empty() || !report.fixes.is_empty() {
                    holds.push("live document pointers require review".into());
                }
                report.errors.sort();
                report.fixes.sort();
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
        selected.host == expected.host && selected.brand == expected.brand,
        "the committed Project host or brand differs from the selected checkout"
    );
    super::super::workspace::checkout_project(temp.path(), None)
        .await
        .context("verify the committed Project coordinates against the live record")?;
    super::super::document_check::publish_preflight(temp.path()).await
}

/// ENG-1492: the gate workflow on the authoritative main, proven in the
/// preview instead of after every review waits for a check run that never
/// posts. The Project carries the byte-exact generated gate, whose presence
/// on main is the readiness fact (`sync-skills` restores it).
fn gate_workflow_row(dir: &Path, revision: &str) -> Result<Value> {
    let gate = format!("{revision}:{}", repository::FORGEJO_GATE_WORKFLOW);
    git_text(dir, &["cat-file", "-e", &gate]).with_context(|| {
        "the Forgejo gate workflow is absent from authoritative main; run `navigator project repository sync-skills`".to_string()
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
    /// Counted toward the verified total.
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

async fn verify_staging_delivery(
    fleet: &Fleet,
    tag: &str,
    draft: bool,
    ledger: &Ledger,
) -> Result<Option<Value>> {
    let (_, inventory) = super::workspace::checkout_remotes(&fleet.staging).await?;
    if draft {
        verify_staging_review(&fleet.staging, tag, inventory, ledger.upstream).await?;
        ledger.record_observation(&fleet.staging, &json!({"status":"already_current"}));
        return Ok(None);
    }
    let primary = inventory
        .origin
        .as_deref()
        .context("the staging Project has no recorded forge")?;
    let forge = super::ForgejoForge::from_remote(primary)?;
    let registry = forge.release_registry()?;
    if let Err(err) =
        super::read_with_backoff(|| (ledger.upstream.archive_digest)(&registry, tag)).await
    {
        return Ok(Some(json!({
            "issue":"ENG-1449","package":format!("{err:#}"),
            "publisher":"check the standing release publisher",
            "runner":"unverified until the staging review queues",
        })));
    }
    let stage = review_checkout(&fleet.staging, tag, Mode::Bump { draft: false }, ledger).await?;
    ledger.record_observation(&fleet.staging, &stage);
    if stage.get("error").is_some() {
        return Ok(Some(stage));
    }
    if stage.get("delivery").is_none() {
        verify_staging_review(&fleet.staging, tag, inventory, ledger.upstream).await?;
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
    let host = &project.host;
    if login_needed(credentials.get(host), now) {
        return Ok(json!({
            "status": "held",
            "logins": [format!("navigator site login --host {host}")],
            "error": "Navigator sessions need renewal"
        }));
    }
    if let Some(reason) = skip_reason(dir, live).await? {
        return Ok(json!({"status":"held","reason":reason}));
    }
    review_checkout(dir, tag, Mode::Bump { draft }, ledger).await
}

/// A private Git ref retains the signed object across a process interruption.
pub(super) fn prepared_ref(tag: &str) -> String {
    format!("refs/navigator/releases/{tag}")
}

pub(super) async fn prepare(
    dir: &Path,
    base: &str,
    tag: &str,
    progress: &Progress,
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

    let temp = progress
        .scratch
        .as_ref()
        .map_or_else(tempfile::tempdir, tempfile::tempdir_in)?;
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
    if let Ok(origin) = git_text(dir, &["remote", "get-url", "origin"]) {
        git_text(root, &["remote", "set-url", "origin", &origin])?;
    }
    release_preflight::require_regular_snapshot(root)?;
    let head = prepare_commit(dir, root, tag).await?;
    verify_prepared(root, &head, progress.upstream.preflight).await?;
    fetch(dir, root_text, "HEAD").await?;
    git_text(dir, &["update-ref", &reference, &head, ""])?;
    Ok(head)
}

async fn prepare_commit(dir: &Path, root: &Path, tag: &str) -> Result<String> {
    update_tree(root, tag)?;
    super::super::set::refresh_from_live(root).await?;
    let documents = super::super::document_check::run(root, false, false).await?;
    ensure!(
        documents.errors.is_empty(),
        "live document check: {:?}",
        documents.errors
    );
    ensure!(
        super::super::gate::live_status(root, false).await == ExitCode::SUCCESS,
        "live Project check needs attention"
    );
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
    git_text(root, &["rev-parse", "HEAD"])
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

type Preflight = fn(&Path, &str) -> Result<Value>;

pub(super) fn preflight_report(
    dir: &Path,
    head: &str,
    preflight: Preflight,
) -> impl std::future::Future<Output = Result<Value>> + Send + 'static {
    let dir = dir.to_owned();
    let head = head.to_owned();
    async move { tokio::task::spawn_blocking(move || preflight(&dir, &head)).await? }
}

pub(super) async fn verify_prepared(dir: &Path, head: &str, preflight: Preflight) -> Result<()> {
    let report = preflight_report(dir, head, preflight).await?;
    ensure!(
        report["passed"] == true,
        "release gate needs attention: {report}"
    );
    Ok(())
}

fn update_tree(root: &Path, tag: &str) -> Result<()> {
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
    let link = regex::Regex::new(r"\[([^\[\]\n]+)\]\(([^()\s]+)\)")?;
    for path in paths {
        let file = root.join(path);
        let extension = file.extension();
        if !licences.is_empty() && extension.is_some_and(|ext| ext.eq_ignore_ascii_case("md")) {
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
    repository::repair_skills(root)?;
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::projects::test_forge;

    fn checkout(root: &Path, name: &str, host: &str) -> Result<PathBuf> {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        fs::write(
            dir.join(manifest::FILE),
            format!("version: 26.11.25 # release pin\nproject:\n  name: {name}\n  host: {host}\n"),
        )
        .unwrap();
        Ok(dir)
    }

    #[test]
    fn release_selection_excludes_the_checkout_and_its_host_from_preflight() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        checkout(&root, "canary", "www.neonlaw.com")?;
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
    fn release_preflight_uses_the_firm_session_for_projects_with_another_brand() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        checkout(&root, "canary", "www.neonlaw.com")?;
        let shared_host = "https://www.guiebshook.com";
        for (name, brand) in [("estate", "vesta"), ("divorce", "daybridge")] {
            let path = checkout(&root, name, shared_host)?;
            let manifest = path.join(manifest::FILE);
            fs::write(
                &manifest,
                format!("{}  brand: {brand}\n", fs::read_to_string(&manifest)?),
            )
            .unwrap();
            git_text(&path, &["init", "-q"])?;
            git_text(
                &path,
                &[
                    "remote",
                    "add",
                    "origin",
                    &format!("git@forge.example.test:firm/{name}.git"),
                ],
            )
            .unwrap();
        }
        let fleet = Fleet::read(&root, &[], None)?;
        let now = 10_000;
        let mut credentials = credentials::Credentials::default();
        for host in [shared_host, "https://www.neonlaw.com"] {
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
        let rows = sessions(
            &fleet.site_sessions,
            &credentials,
            now,
            estimated_run_seconds(3),
        );
        assert_eq!(rows.len(), 2);
        assert!(rows.values().all(|row| row.get("login").is_none()));
        assert_eq!(
            fleet.site_sessions[shared_host],
            BTreeSet::from(["divorce".to_owned(), "estate".to_owned()])
        );
        assert_eq!(fleet.forgejo_sessions.len(), 1);
        assert_eq!(
            fleet.forgejo_sessions["https://forge.example.test"].len(),
            2
        );
        assert_eq!(
            fleet.forgejo_orgs["https://forge.example.test"],
            BTreeSet::from(["firm".to_owned()])
        );
        Ok(())
    }

    #[test]
    fn a_held_forge_credential_holds_only_its_project_rows() {
        let shared = "https://forge.example.test";
        let elsewhere = "https://other-forge.example.test";
        let hosts = BTreeMap::from([
            (
                shared.into(),
                BTreeSet::from(["alpha".into(), "beta".into()]),
            ),
            (elsewhere.into(), BTreeSet::from(["gamma".into()])),
        ]);
        let held = BTreeMap::from([
            (
                shared,
                json!({"status": "missing", "fix": "store the token"}),
            ),
            (elsewhere, json!({"status": "ready"})),
        ]);
        for code in ["alpha", "beta"] {
            assert_eq!(
                forgejo_session_holds(code, &hosts, &held),
                ["store the token"]
            );
        }
        assert!(forgejo_session_holds("gamma", &hosts, &held).is_empty());
    }

    #[test]
    fn release_preflight_reports_each_host_and_names_only_required_logins() {
        let hosts = BTreeMap::from([
            ("https://expired.example.test".into(), BTreeSet::new()),
            ("https://fresh.example.test".into(), BTreeSet::new()),
            ("https://short.example.test".into(), BTreeSet::new()),
        ]);
        let mut credentials = credentials::Credentials::default();
        for (host, expires_at) in [
            ("https://expired.example.test", 9_999),
            ("https://fresh.example.test", 20_000),
            ("https://short.example.test", 18_000),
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
        let rows = sessions(&hosts, &credentials, 10_000, estimated_run_seconds(27));
        assert_eq!(
            rows["https://expired.example.test"]["login"],
            "navigator site login --host https://expired.example.test"
        );
        assert!(rows["https://fresh.example.test"].get("login").is_none());
        assert_eq!(
            rows["https://short.example.test"]["login"],
            "navigator site login --host https://short.example.test"
        );
        assert_eq!(
            rows["https://short.example.test"]["estimated_run_seconds"],
            8_100
        );
        assert!(rows.values().all(|row| row["expires_at"].is_string()));
    }

    #[test]
    fn preparing_a_tree_writes_forgejo_workflows_and_removes_the_github_callers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = checkout(temp.path(), "canary", "www.neonlaw.com")?;
        git_text(&dir, &["init", "-q"])?;
        fs::create_dir_all(dir.join(".github/workflows"))?;
        let workflows = "jobs:\n  publish:\n    uses: neon-law/navigator/.github/workflows/project-publish.yml@26.11.25\n";
        fs::write(dir.join(".github/workflows/cd.yml"), workflows)?;
        fs::write(dir.join("LICENSE"), "fixture\n")?;
        fs::write(
            dir.join("README.md"),
            "[Licence](LICENSE) and [record](notes.md).\n",
        )
        .unwrap();
        fs::write(dir.join("notes.md"), "Synthetic record.\n")?;
        git_text(&dir, &["add", "-A"])?;
        update_tree(&dir, "26.12.3")?;
        assert!(fs::read_to_string(dir.join(manifest::FILE))?
            .starts_with("version: 26.12.3 # release pin\n"));
        assert!(!dir.join(".github").exists());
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
        checkout(root, "canary", "www.neonlaw.com")?;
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
        let error = Fleet::read(&root, &[], Some(Path::new("absent")))
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "open the staging Project");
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
        let row = registry_readiness(
            &forge.uri(),
            "26.12.11",
            &BTreeSet::new(),
            RegistryMode::PublishMissing,
        )
        .await;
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
        let hosts = ["https://www.neonlaw.com", "https://firm.example.test"];
        let _login = sessions_for(&hosts, 7_200).await;
        let fleet = Fleet::read(&root, &[], None)?;
        let site_rows = sessions(
            &fleet.site_sessions,
            &credentials::load(&credentials::default_credentials_path())?,
            chrono::Utc::now().timestamp(),
            estimated_run_seconds(2),
        );
        assert_eq!(
            site_rows.keys().copied().collect::<Vec<_>>(),
            [hosts[1], hosts[0]]
        );
        assert_eq!(fleet.projects.keys().collect::<Vec<_>>(), ["matter"]);
        // Outside a dry run, a Navigator other than the tag refuses to generate files.
        let error = bump(
            &root,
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
            run(&root, "not-a-tag", false, true, &[], None, None).await,
            ExitCode::FAILURE
        );
        Ok(())
    }

    /// ENG-1418: the run reads live status first and names each closed or
    /// archived Project as skipped with its reason; open Projects, and a
    /// Project whose status cannot be read, stay in the run.
    #[tokio::test]
    async fn a_bump_skips_closed_projects_by_name_before_any_review() -> Result<()> {
        let (server, _login) = crate::projects::test_login::site(json!([
            {"id": uuid::Uuid::new_v4(), "code": "canary", "status": "open"},
            {"id": uuid::Uuid::new_v4(), "code": "open-matter", "status": "open"},
            {"id": uuid::Uuid::new_v4(), "code": "quiet-matter", "status": "open"},
            {"id": uuid::Uuid::new_v4(), "code": "closed-matter", "status": "closed"},
            {"id": uuid::Uuid::new_v4(), "code": "archived-matter", "status": "archived"},
        ]))
        .await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        checkout(&root, "canary", "www.neonlaw.com")?;
        for code in [
            "open-matter",
            "quiet-matter",
            "closed-matter",
            "archived-matter",
        ] {
            checkout(&root, code, &server.uri())?;
        }
        checkout(&root, "unlisted-matter", &server.uri())?;
        let mut fleet = Fleet::read(&root, &[], None)?;
        let skipped = fleet.skip_closed().await;
        assert_eq!(
            skipped.keys().collect::<Vec<_>>(),
            ["archived-matter", "closed-matter"]
        );
        assert!(skipped["closed-matter"].contains("closed"));
        assert!(skipped["archived-matter"].contains("archived"));
        assert!(skipped.values().all(|reason| reason.contains("skipped")));
        assert_eq!(
            fleet.projects.keys().collect::<Vec<_>>(),
            ["open-matter", "quiet-matter", "unlisted-matter"]
        );
        let host = credentials::base_url(&server.uri());
        assert_eq!(fleet.hosts[&host].len(), 3);
        assert!(fleet.site_sessions[&host]
            .iter()
            .all(|code| !skipped.contains_key(code)));
        assert!(fleet.production_hosts.contains(&host));
        Ok(())
    }

    #[tokio::test]
    async fn an_expiring_session_holds_the_run_and_its_projects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let _login = sessions_for(&["https://www.neonlaw.com"], 7_200).await;
        assert!(
            !bump(
                &root,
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
            run(&root, "26.12.3", false, true, &[], None, None).await,
            ExitCode::FAILURE
        );
        let error = recheck_sessions(&root.join("matter"), "").unwrap_err();
        assert!(error.to_string().contains("needs renewal"), "{error:#}");
        recheck_sessions(&root.join("canary"), "")?;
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
        )
        .unwrap();
        assert!(refusal("matter")
            .unwrap()
            .contains("project.host is missing"));
        Ok(())
    }

    /// The canary's deployment decides staging: one that reports
    /// `staging: true` is accepted, and one that reports production, reports
    /// nothing, or cannot be read is refused.
    #[tokio::test]
    async fn the_canary_deployment_must_report_staging() -> Result<()> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        for (body, accepted) in [
            (json!({"release":"26.12.21","staging":true}), true),
            (json!({"release":"26.12.21","staging":false}), false),
            (json!({"release":"26.12.21","staging":null}), false),
            (json!({"release":"26.12.21"}), false),
        ] {
            let site = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/version"))
                .respond_with(ResponseTemplate::new(200).set_body_json(&body))
                .mount(&site)
                .await;
            let outcome = confirm_staging_deployment(&site.uri()).await;
            assert_eq!(outcome.is_ok(), accepted, "{body}");
            if let Err(error) = outcome {
                assert!(
                    error.to_string().contains("does not report staging"),
                    "{error:#}"
                );
            }
        }
        // A site with no version door, then one whose answer is not JSON.
        let site = MockServer::start().await;
        for _ in 0..2 {
            let error = confirm_staging_deployment(&site.uri()).await.unwrap_err();
            assert!(
                error.to_string().contains("staging deployment's version"),
                "{error:#}"
            );
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string("maintenance"))
                .mount(&site)
                .await;
        }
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
        let canary = checkout(outside.path(), "canary", "www.neonlaw.com")?;
        git_text(&canary, &["init", "-q"])?;
        git_text(
            &canary,
            &[
                "remote",
                "add",
                "origin",
                "ssh://git@forge.example.test/firm/canary.git",
            ],
        )
        .unwrap();
        let fleet = Fleet::read(&root, &[], Some(&canary))?;
        assert_eq!(fleet.projects.keys().collect::<Vec<_>>(), ["matter"]);
        assert!(fleet.site_sessions["https://www.neonlaw.com"].contains("canary"));
        assert!(fleet.forgejo_sessions["https://forge.example.test"].contains("canary"));
        checkout(&root, "second-canary", "www.neonlaw.com")?;
        checkout(&root, "canary", "www.neonlaw.com")?;
        assert!(Fleet::read(&root, &[], None).is_err());
        Ok(())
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
                RowOutcome::Verified | RowOutcome::Draft => {}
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
    fn signing_checkout(root: &Path, host: &str) -> Result<PathBuf> {
        let dir = checkout(root, "canary", host)?;
        fs::write(
            dir.join(manifest::FILE),
            format!(concat!(
                "version: 26.11.25\nproject:\n  host: {}\n  name: canary\n",
                "  lawyer_dri: previous@example.com\n  client_dri: client@example.com\n",
                "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
            ), host),
        )
.unwrap();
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

    async fn release_site_with_missing_pointer(
        host: &str,
    ) -> Result<(
        wiremock::MockServer,
        crate::projects::test_login::Login,
        uuid::Uuid,
    )> {
        use crate::projects::test_login::answer;

        let id = uuid::Uuid::from_u128(7);
        let firm = uuid::Uuid::from_u128(8);
        let asset = uuid::Uuid::from_u128(9);
        let digest = "a".repeat(64);
        let (site, login) = crate::projects::test_login::site(json!([
            {"id": id, "code": "canary", "status": "open", "firm_id": firm, "brand": "neon"}
        ]))
        .await;
        answer(
            &site,
            "GET",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            json!({"code": "canary", "lawyer_dri": ["current@example.com"],
                   "client_dri": ["client@example.com"]}),
        )
        .await;
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/documents/integrity"),
            200,
            json!({"assets": [{"asset_id": asset, "slug": "memo.pdf",
                             "exists": true, "recorded_size": 18, "size_bytes": 18, "matter_folder": "Filed Records"}]}),
        )
        .await;
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/documents/revisions"),
            200,
            json!({"kind": "memo", "revisions": [{"version": 1, "asset_id": asset,
                    "created_at": "2026-09-05T12:00:00Z", "sha256": digest, "size_bytes": 18,
                    "filename": "memo.pdf", "visibility": "internal", "operative": true}]}),
        )
        .await;
        let path = credentials::default_credentials_path();
        let mut sessions = credentials::load(&path)?;
        sessions.served_by.insert(
            credentials::origin(host),
            credentials::ServedBy {
                base: site.uri(),
                checked_at: chrono::Utc::now().timestamp(),
            },
        );
        credentials::save(&path, &sessions)?;
        Ok((site, login, asset))
    }

    #[tokio::test]
    async fn preparation_signs_a_pinned_snapshot_and_keeps_only_a_gated_one() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let host = "firm.example.test";
        let (site, _login, asset) = release_site_with_missing_pointer(host).await?;
        let dir = signing_checkout(&root, host)?;
        let base = git_text(&dir, &["rev-parse", "HEAD"])?;
        let snapshot = tempfile::tempdir()?;
        release_preflight::checkout(&dir, &base, snapshot.path())?;
        let prepared = prepare_commit(&dir, snapshot.path(), "26.12.3").await?;
        let tracked_manifest = git_text(
            snapshot.path(),
            &["show", &format!("{prepared}:navigator.yaml")],
        )
        .unwrap();
        assert_eq!(
            manifest::parse(&tracked_manifest)
                .unwrap()
                .lawyer_dri
                .as_deref(),
            Some("current@example.com")
        );
        let tracked_pointer = git_text(
            snapshot.path(),
            &["show", &format!("{prepared}:blobs/memo.pdf.yaml")],
        )
        .unwrap();
        let pointer = model::document_pointers::DocumentPointer::from_yaml(&tracked_pointer)?;
        assert_eq!(pointer.current_version.asset_id, asset);
        assert_eq!(
            pointer
                .folder
                .as_ref()
                .map(model::document_pointers::Folder::as_str),
            Some("Filed Records")
        );
        assert!(site
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
        // A proposal that cannot be committed, a signing setting that cannot be
        // copied, and a checkout that cannot be cloned each stop preparation.
        let snapshot = tempfile::tempdir()?;
        release_preflight::checkout(&dir, &base, snapshot.path())?;
        for command in [&["commit", "-S"][..], &["config", "user.name"], &["clone"]] {
            let _broken = crate::projects::test_git::break_command(command);
            let failed = if command == ["clone"] {
                prepare(&dir, &base, "26.12.3", &Progress::default()).await
            } else {
                prepare_commit(&dir, snapshot.path(), "26.12.3").await
            };
            assert!(failed.is_err(), "{command:?}");
        }
        // The release gate runs the Navigator binary, which a test harness is
        // not, so the signed proposal is never recorded as prepared.
        let error = prepare(&dir, &base, "26.12.3", &Progress::default())
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("release gate"), "{error:#}");
        let saved = git(
            &dir,
            &["show-ref", "--verify", "--quiet", &prepared_ref("26.12.3")],
        )
        .unwrap();
        assert_eq!(saved.status.code(), Some(1));

        // A proposal that passes its gate is kept under the private ref.
        let mut progress = Progress {
            scratch: Some(root.clone()),
            ..Progress::default()
        };
        progress.upstream.preflight = |_, _| Ok(json!({"passed": true}));
        let head = prepare(&dir, &base, "26.12.3", &progress).await?;
        assert_eq!(
            git_text(&dir, &["rev-parse", &prepared_ref("26.12.3")])?,
            head
        );
        assert_eq!(pin_at(&dir, &head)?, "26.12.3");

        // A proposal saved before an interruption is reused when it pins the tag.
        git_text(&dir, &["update-ref", &prepared_ref("26.11.25"), &base])?;
        assert_eq!(
            prepare(&dir, &base, "26.11.25", &Progress::default()).await?,
            base
        );
        git_text(&dir, &["update-ref", &prepared_ref("26.12.4"), &base])?;
        let error = prepare(&dir, &base, "26.12.4", &Progress::default())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("pins another release"),
            "{error:#}"
        );
        Ok(())
    }

    /// A one-commit git checkout whose main carries no workflow.
    fn workflow_checkout() -> Result<(tempfile::TempDir, String)> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        git_text(dir, &["init", "-q", "-b", "main"])?;
        git_text(dir, &["config", "user.email", "test@example.com"])?;
        git_text(dir, &["config", "user.name", "Test"])?;
        fs::write(dir.join("README.md"), "fixture\n")?;
        git_text(dir, &["add", "-A"])?;
        git_text(dir, &["commit", "-qm", "workflow"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        Ok((temp, sha))
    }

    /// ENG-1492: a Forgejo primary's preview holds on a missing generated
    /// gate workflow with its sync-skills remedy, and passes once main
    /// carries it.
    #[tokio::test]
    async fn the_preview_holds_on_a_missing_forgejo_gate_and_passes_when_present() -> Result<()> {
        let (temp, sha) = workflow_checkout()?;
        let error = gate_workflow_row(temp.path(), &sha)
            .unwrap_err()
            .to_string();
        assert!(error.contains("sync-skills"), "{error}");
        let dir = temp.path();
        fs::create_dir_all(dir.join(".forgejo/workflows"))?;
        fs::write(
            dir.join(repository::FORGEJO_GATE_WORKFLOW),
            "on: [push]\njobs:\n  gate:\n    steps:\n      - run: 'true'\n",
        )
        .unwrap();
        git_text(dir, &["add", "-A"])?;
        git_text(dir, &["commit", "-qm", "forgejo gate"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        let row = gate_workflow_row(dir, &sha)?;
        assert_eq!(row["path"], repository::FORGEJO_GATE_WORKFLOW);
        Ok(())
    }

    /// A fleet with no checkouts on disk, for the helpers that read only its maps.
    fn bare_fleet(root: &Path) -> Fleet {
        Fleet {
            root: root.to_owned(),
            staging: root.join("canary"),
            projects: BTreeMap::new(),
            hosts: BTreeMap::new(),
            production_hosts: BTreeSet::new(),
            site_sessions: BTreeMap::new(),
            forgejo_sessions: BTreeMap::new(),
            forgejo_orgs: BTreeMap::new(),
        }
    }

    const ROLLOUT: &str = "navigator-fleet-26.12.3";

    /// A verified production Archive Receipt for `phase` naming `generation`.
    fn verified_receipt(phase: &str, generation: u128) -> Value {
        json!({
            "environment": "production", "release": "26.12.3", "rollout_id": ROLLOUT,
            "phase": phase, "attempt": 1, "state": "verified",
            "requested_at": "2026-12-09T00:00:00Z",
            "verified": {
                "generation_id": uuid::Uuid::from_u128(generation),
                "inventory_sha256": format!("{generation:064x}"),
                "navigator_cutoff_at": "2026-12-09T00:01:00Z",
                "forgejo_cutoff_at": "2026-12-09T00:01:09Z",
                "verified_at": "2026-12-09T00:03:00Z",
                "objects": 2, "tables": 1, "rows": 3,
                "verification_scope": "sealed_local",
            },
        })
    }

    fn pending_receipt(phase: &str) -> Value {
        json!({
            "environment": "production", "release": "26.12.3", "rollout_id": ROLLOUT,
            "phase": phase, "attempt": 1, "state": "pending",
            "requested_at": "2026-12-09T00:00:00Z",
        })
    }

    async fn answer_receipt(server: &wiremock::MockServer, phase: &str, receipt: Value) {
        use wiremock::matchers::{body_partial_json, method, path};
        wiremock::Mock::given(method("POST"))
            .and(path("/app/api/archive-receipts"))
            .and(body_partial_json(json!({"phase": phase})))
            .respond_with(wiremock::ResponseTemplate::new(202).set_body_json(receipt))
            .mount(server)
            .await;
    }

    #[test]
    fn a_row_outcome_follows_its_status_and_error() {
        assert_eq!(classify(&json!({"status":"draft"})), RowOutcome::Draft);
        assert_eq!(
            classify(&json!({"status":"already_current"})),
            RowOutcome::Verified
        );
        assert_eq!(
            classify(&json!({"status":"review","error":"checks"})),
            RowOutcome::Attention { pauses: true }
        );
        assert_eq!(
            classify(&json!({"status":"archived"})),
            RowOutcome::Attention { pauses: false }
        );
    }

    #[tokio::test]
    async fn delivery_pauses_every_later_repository_after_one_needs_attention() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        checkout(&root, "canary", "www.neonlaw.com")?;
        for code in ["alpha", "beta", "gamma"] {
            checkout(&root, code, "firm.example.test")?;
        }
        let _login = sessions_for(&["https://www.neonlaw.com"], 7_200).await;
        let fleet = Fleet::read(&root, &[], None)?;
        let ledger = Ledger::open(temp.path(), "26.12.3")?;
        let earlier = json!({"status":"held","reason":"checkout sync"});
        let mut attention = BTreeMap::from([("gamma".to_owned(), earlier.clone())]);
        let (verified, drafts) = deliver(&fleet, "26.12.3", false, &ledger, &mut attention).await;
        assert_eq!(verified, 0);
        assert!(drafts.is_empty());
        assert_eq!(
            attention["alpha"]["logins"][0],
            "navigator site login --host https://firm.example.test"
        );
        assert_eq!(
            attention["beta"]["reason"],
            "delivery paused after an earlier repository needs attention"
        );
        assert_eq!(attention["gamma"], earlier, "an earlier hold is kept as is");
        Ok(())
    }

    #[tokio::test]
    async fn production_rollout_needs_a_verified_pre_receipt_and_a_new_post_generation(
    ) -> Result<()> {
        let ready = wiremock::MockServer::start().await;
        let waiting = wiremock::MockServer::start().await;
        let _login = sessions_for(&[ready.uri().as_str(), waiting.uri().as_str()], 7_200).await;
        answer_receipt(&ready, "pre", verified_receipt("pre", 1)).await;
        answer_receipt(&ready, "post", verified_receipt("post", 2)).await;
        answer_receipt(&waiting, "pre", pending_receipt("pre")).await;
        let hosts = BTreeSet::from([ready.uri(), waiting.uri()]);
        let mut attention = BTreeMap::new();
        let pre = pre_rollout_receipts(&hosts, "26.12.3", ROLLOUT, &mut attention).await?;
        assert_eq!(pre.keys().collect::<Vec<_>>(), [&ready.uri()]);
        let held = &attention[&format!("archive:{}", waiting.uri())];
        assert_eq!(held["step"], "pre_rollout");
        assert_eq!(held["reason"], "the archive receipt is pending");

        let mut attention = BTreeMap::new();
        let receipts = post_rollout_receipts(&pre, "26.12.3", ROLLOUT, &mut attention).await?;
        assert!(attention.is_empty());
        assert_eq!(
            receipts[&ready.uri()],
            json!({"pre": uuid::Uuid::from_u128(1), "post": uuid::Uuid::from_u128(2)})
        );

        // A post-rollout capture naming the pre-rollout generation completes nothing.
        ready.reset().await;
        answer_receipt(&ready, "post", verified_receipt("post", 1)).await;
        let receipts = post_rollout_receipts(&pre, "26.12.3", ROLLOUT, &mut attention).await?;
        assert!(receipts.is_empty());
        let held = &attention[&format!("archive:{}", ready.uri())];
        assert_eq!(held["step"], "post_rollout");
        assert!(held["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("new capture")));
        Ok(())
    }

    #[tokio::test]
    async fn the_preview_reads_each_production_archive_without_requesting_one() -> Result<()> {
        use wiremock::matchers::{method, path};
        let verified = wiremock::MockServer::start().await;
        let absent = wiremock::MockServer::start().await;
        let broken = wiremock::MockServer::start().await;
        let signed_in = [verified.uri(), absent.uri(), broken.uri()];
        let _login = sessions_for(&signed_in.each_ref().map(String::as_str), 7_200).await;
        let route = format!("/app/api/archive-receipts/{ROLLOUT}/pre");
        wiremock::Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(verified_receipt("pre", 7)),
            )
            .mount(&verified)
            .await;
        wiremock::Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&absent)
            .await;
        wiremock::Mock::given(method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&broken)
            .await;
        let temp = tempfile::tempdir()?;
        let mut fleet = bare_fleet(temp.path());
        let renewal = "https://renew.example.test".to_owned();
        fleet.production_hosts = signed_in.iter().cloned().collect();
        fleet.production_hosts.insert(renewal.clone());
        let sessions = BTreeMap::from([(
            renewal.as_str(),
            json!({"login": "navigator site login --host https://renew.example.test"}),
        )]);
        let archives = pre_rollout_archives(&fleet, "26.12.3", ROLLOUT, &sessions).await;
        assert_eq!(
            archives[&verified.uri()],
            json!({"status":"verified","generation":uuid::Uuid::from_u128(7)})
        );
        assert_eq!(
            archives[&absent.uri()],
            json!({"status":"held","reason":"no archive receipt was found"})
        );
        assert_eq!(archives[&broken.uri()]["status"], "held");
        assert_eq!(
            archives[&renewal],
            json!({"status":"held","reason":"Navigator session needs renewal"})
        );
        for server in [&verified, &absent] {
            assert!(server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| request.method == reqwest::Method::GET));
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_fleet_preview_reports_missing_archives_without_publishing() -> Result<()> {
        use wiremock::matchers::{method, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let forge = MockServer::start().await;
        let site = MockServer::start().await;
        let site_uri = site.uri();
        let _login = sessions_for(&[&site_uri], 7_200).await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&forge)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"uploaded": true})))
            .expect(0)
            .mount(&site)
            .await;

        let temp = tempfile::tempdir()?;
        let mut fleet = bare_fleet(temp.path());
        checkout(temp.path(), "canary", &site_uri)?;
        fleet
            .forgejo_sessions
            .insert(forge.uri(), BTreeSet::from(["canary".to_owned()]));
        let sessions = BTreeMap::from([(site_uri.as_str(), json!({"login":"renew session"}))]);
        let preview = readiness(
            &fleet,
            "26.12.11",
            ROLLOUT,
            &sessions,
            &BTreeMap::new(),
            Upstream::default(),
        )
        .await;
        let row = &preview["registries"][forge.uri()];
        assert_eq!(row["status"], "held");
        assert_eq!(
            row["reasons"],
            json!(["the registry is missing the target archive or checksum"])
        );
        assert!(row["command"]
            .as_str()
            .is_some_and(|command| command.ends_with(&format!("--host {site_uri}"))));
        site.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_registry_release_is_published_through_a_site_and_rechecked() -> Result<()> {
        use wiremock::matchers::{method, path, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let forge = MockServer::start().await;
        let site = MockServer::start().await;
        let endpoint = forge.uri();
        let sites = BTreeSet::from([site.uri()]);
        let check =
            || registry_readiness(&endpoint, "26.12.11", &sites, RegistryMode::PublishMissing);
        let _login = sessions_for(&[site.uri().as_str()], 7_200).await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&forge)
            .await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&forge)
            .await;
        Mock::given(method("POST"))
            .and(path(project_scaffold::forgejo_release::MIRROR_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"uploaded": true})))
            .expect(1)
            .mount(&site)
            .await;
        let row = check().await;
        assert_eq!(row, json!({"status":"available","publisher":site.uri()}));
        site.verify().await;

        // The publisher answers, but the registry still lacks the archive.
        site.reset().await;
        Mock::given(method("POST"))
            .and(path(project_scaffold::forgejo_release::MIRROR_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"uploaded": false})))
            .mount(&site)
            .await;
        forge.reset().await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&forge)
            .await;
        let row = check().await;
        assert_eq!(row["status"], "held");
        assert_eq!(
            row["reasons"][1],
            format!(
                "{}: the archive or checksum remains unavailable",
                site.uri()
            )
        );
        assert!(row["command"]
            .as_str()
            .is_some_and(|command| command.ends_with(&format!("--host {}", site.uri()))));

        // A publisher that refuses is named with its reason.
        site.reset().await;
        Mock::given(method("POST"))
            .and(path(project_scaffold::forgejo_release::MIRROR_PATH))
            .respond_with(ResponseTemplate::new(403).set_body_string("not an owner"))
            .mount(&site)
            .await;
        let row = check().await;
        assert!(row["reasons"][1]
            .as_str()
            .is_some_and(|reason| reason.starts_with(&format!("{}: ", site.uri()))));

        // The publisher answers, but the registry cannot be read again.
        site.reset().await;
        Mock::given(method("POST"))
            .and(path(project_scaffold::forgejo_release::MIRROR_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"uploaded": true})))
            .mount(&site)
            .await;
        for (status, reads) in [(404, 1), (500, 100)] {
            Mock::given(method("GET"))
                .and(path_regex("^/api/packages/"))
                .respond_with(ResponseTemplate::new(status))
                .up_to_n_times(reads)
                .with_priority(1)
                .mount(&forge)
                .await;
        }
        let row = check().await;
        assert!(row["reasons"][1]
            .as_str()
            .is_some_and(|reason| reason.contains("verify the published archive and checksum")));

        Ok(())
    }

    #[tokio::test]
    async fn an_unreadable_registry_or_unusable_origin_is_held_with_its_cause() {
        use wiremock::matchers::{method, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let forge = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&forge)
            .await;
        let row = registry_readiness(
            &forge.uri(),
            "26.12.11",
            &BTreeSet::new(),
            RegistryMode::PublishMissing,
        )
        .await;
        assert!(row["reasons"][0]
            .as_str()
            .is_some_and(|reason| reason.starts_with("read the release registry")));
        let row = registry_readiness(
            "http://forge.example.test",
            "26.12.11",
            &BTreeSet::new(),
            RegistryMode::PublishMissing,
        )
        .await;
        assert!(row["reasons"][0]
            .as_str()
            .is_some_and(|reason| reason.starts_with("configure the release registry")));
    }

    #[tokio::test]
    async fn each_forge_registry_is_checked_for_the_projects_that_publish_through_it() -> Result<()>
    {
        use wiremock::matchers::{method, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let forge = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&forge)
            .await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        checkout(&root, "canary", "www.neonlaw.com")?;
        let unreadable = root.join("unreadable");
        fs::create_dir(&unreadable)?;
        let mut fleet = bare_fleet(&root);
        fleet.projects = BTreeMap::from([
            ("unreadable".to_owned(), unreadable),
            ("nameless".to_owned(), PathBuf::from("/")),
        ]);
        fleet.forgejo_sessions = BTreeMap::from([(
            forge.uri(),
            BTreeSet::from(["canary".to_owned(), "unreadable".to_owned()]),
        )]);
        let rows = check_registries(&fleet, "26.12.11", BTreeMap::new()).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&forge.uri()]["status"], "available");
        Ok(())
    }

    #[tokio::test]
    async fn an_unverifiable_staging_archive_holds_only_an_available_registry_row() {
        let forge = "https://forge.example.test";
        let held_row =
            || json!({"status":"ready","holds":[],"primary":format!("{forge}/firm/canary.git")});
        let available = BTreeMap::from([(forge.to_owned(), json!({"status":"available"}))]);
        let mut row = held_row();
        let upstream = Upstream::default();
        verify_preview_canary(&mut row, &available, "not-a-release", upstream).await;
        assert_eq!(row["status"], "held");
        assert!(row["holds"][0]
            .as_str()
            .is_some_and(|hold| hold.starts_with("staging release archive:")));

        let mut row = held_row();
        let verified = super::super::tests::loopback();
        verify_preview_canary(&mut row, &available, "26.12.3", verified).await;
        assert_eq!(row["release_archive_sha256"], "a".repeat(64));
        assert_eq!(row["status"], "ready");

        let mut row = held_row();
        let missing = BTreeMap::from([(forge.to_owned(), json!({"status":"held"}))]);
        verify_preview_canary(&mut row, &missing, "not-a-release", upstream).await;
        assert_eq!(
            row,
            held_row(),
            "a held registry is reported once, by itself"
        );
    }

    #[tokio::test]
    async fn forge_preflight_names_missing_and_short_credentials_for_its_projects() {
        let temp = tempfile::tempdir().unwrap();
        let mut fleet = bare_fleet(temp.path());
        let forge = "https://forge.example.test".to_owned();
        fleet.forgejo_sessions = BTreeMap::from([(
            forge.clone(),
            BTreeSet::from(["alpha".to_owned(), "beta".to_owned()]),
        )]);
        fleet.forgejo_orgs = BTreeMap::from([(forge.clone(), BTreeSet::from(["firm".into()]))]);
        let rows = forgejo_credentials(&fleet, 10_000, 600, &|_| None).await;
        let row = &rows[forge.as_str()];
        assert_eq!(row["projects"], 2);
        assert!(row["fix"].is_string(), "{row}");
        assert_eq!(
            forgejo_session_holds("alpha", &fleet.forgejo_sessions, &rows),
            [row["fix"].as_str().unwrap()]
        );
        let short =
            forgejo_credentials(&fleet, 10_000, 600, &|_| Some(("synthetic".into(), 10_500))).await;
        let row = &short[forge.as_str()];
        assert_eq!(row["status"], "expires_during_run");
        assert_eq!(row["estimated_run_seconds"], 600);
        assert!(row["expires_at"].is_string());
        let fix = row["fix"].as_str().unwrap();
        assert!(fix.contains("credential expires within the fleet run budget"));
        assert!(fix.contains(super::super::forgejo_credentials::TOKEN_NAME));
        for code in ["alpha", "beta"] {
            assert_eq!(
                forgejo_session_holds(code, &fleet.forgejo_sessions, &short),
                [fix]
            );
        }
    }

    #[test]
    fn preparation_copies_only_the_signing_configuration_the_checkout_sets() -> Result<()> {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        for dir in [from.path(), to.path()] {
            git_text(dir, &["init", "-q"])?;
        }
        git_text(from.path(), &["config", "user.name", "Synthetic Signer"])?;
        git_text(from.path(), &["config", "gpg.format", "ssh"])?;
        copy_signing_configuration(from.path(), to.path())?;
        for (name, value) in [("user.name", "Synthetic Signer"), ("gpg.format", "ssh")] {
            assert_eq!(
                git_text(to.path(), &["config", "--local", "--get", name])?,
                value
            );
        }
        assert!(
            !git(to.path(), &["config", "--local", "--get", "gpg.program"])?
                .status
                .success()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_bump_refuses_an_unusable_approval_or_rollout_before_reading_the_fleet() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let attempt = |head: Option<&'static str>, rollout: &'static str| {
            let root = root.clone();
            async move {
                bump_approved(
                    &root,
                    "26.12.3",
                    false,
                    true,
                    &[],
                    None,
                    rollout,
                    head,
                    Upstream::default(),
                )
                .await
                .unwrap_err()
                .to_string()
            }
        };
        assert!(attempt(Some("abc123"), ROLLOUT)
            .await
            .contains("full signed commit SHA"));
        assert!(attempt(None, "X").await.contains("rollout IDs"));
        let unknown = "0123456789abcdef0123456789abcdef01234567";
        assert!(attempt(Some(unknown), ROLLOUT)
            .await
            .contains("exactly one checkout"));
        Ok(())
    }

    #[tokio::test]
    async fn a_bump_with_an_expired_session_reports_the_plan_and_changes_nothing() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let _login = sessions_for(&["https://www.neonlaw.com"], 7_200).await;
        assert!(!bump(&root, "26.12.3", false, false, &[], None, ROLLOUT).await?);
        assert_eq!(
            run(&root, "26.12.3", false, false, &[], None, None).await,
            ExitCode::FAILURE
        );
        Ok(())
    }

    /// Answer `site` as a live Project `matter` with no Forgejo team and the
    /// given status and recorded origin.
    async fn live_matter(site: &wiremock::MockServer, id: uuid::Uuid, status: &str, origin: Value) {
        use crate::projects::test_login::answer;
        site.reset().await;
        answer(
            site,
            "GET",
            "/app/api/projects",
            200,
            json!([{"id": id, "code": "matter"}]),
        )
        .await;
        answer(
            site,
            "GET",
            &format!("/app/api/project-forgejo-team/{id}"),
            404,
            json!({}),
        )
        .await;
        answer(
            site,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({
                "code": "matter", "status": status, "firm_id": null, "brand": "neon",
                "repository_remotes": {"origin": origin, "forgejo_status": "not_configured"},
            }),
        )
        .await;
    }

    async fn project_holds(
        dir: &Path,
        row: &mut Value,
        registries: &mut RegistrySites,
    ) -> Result<Vec<String>> {
        project_readiness(dir, false, &BTreeMap::new(), Vec::new(), row, registries).await
    }

    #[tokio::test]
    async fn project_readiness_holds_a_missing_team_member_and_a_closed_project() -> Result<()> {
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(json!([{"id": id, "code": "matter"}])).await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/project-forgejo-team/{id}"),
            200,
            json!({"team": "matter-team", "missing_member": true}),
        )
        .await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = checkout(&root, "matter", &site.uri())?;
        let mut row = json!({});
        let mut registries = RegistrySites::new();
        let holds = project_holds(&dir, &mut row, &mut registries).await?;
        assert_eq!(holds.len(), 1);
        assert!(holds[0].contains("matter-team"), "{holds:?}");

        live_matter(&site, id, "closed", Value::Null).await;
        assert_eq!(
            project_holds(&dir, &mut row, &mut registries).await?,
            ["live Project is closed"]
        );

        // An open Project's recorded forge joins the registry check, and the
        // preview reads only a cached forge credential, which this one lacks.
        let forge = "http://127.0.0.1:9";
        live_matter(&site, id, "open", json!(format!("{forge}/firm/matter.git"))).await;
        let error = project_holds(&dir, &mut row, &mut registries)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Forgejo credential"),
            "{error:#}"
        );
        assert_eq!(row["host"], credentials::base_url(&site.uri()));
        assert_eq!(row["primary"], format!("{forge}/firm/matter.git"));
        assert_eq!(
            registries[forge],
            BTreeSet::from([credentials::base_url(&site.uri())])
        );
        Ok(())
    }

    #[tokio::test]
    async fn synchronization_reads_each_participating_host_and_names_an_unreadable_one(
    ) -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut fleet = bare_fleet(temp.path());
        assert!(synchronize(&fleet).await?.is_empty());
        fleet.hosts = BTreeMap::from([("https://idle.example.test".to_owned(), BTreeSet::new())]);
        assert!(synchronize(&fleet).await?.is_empty());

        let (site, _login) = crate::projects::test_login::site(json!([])).await;
        fleet.hosts = BTreeMap::from([(site.uri(), BTreeSet::from(["alpha".to_owned()]))]);
        assert!(synchronize(&fleet).await?.is_empty());
        // A listed Project whose checkout cannot sync is held by name.
        site.reset().await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            "/app/api/projects",
            200,
            json!([{"id": uuid::Uuid::new_v4(), "code": "alpha", "status": "open"}]),
        )
        .await;
        let held = synchronize(&fleet).await?;
        assert_eq!(held["alpha"]["reason"], "checkout sync", "{held:?}");
        fleet.hosts = BTreeMap::from([(
            "https://signed-out.example.test".to_owned(),
            BTreeSet::from(["alpha".to_owned()]),
        )]);
        let error = synchronize(&fleet).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("synchronize participating Projects on https://signed-out.example.test"),
            "{error:#}"
        );
        Ok(())
    }

    /// A staging Project with no recorded forge holds the run in either mode,
    /// and a live Project that closed takes no release.
    #[tokio::test]
    async fn the_staging_delivery_needs_a_recorded_forge_and_a_closed_project_is_held() -> Result<()>
    {
        let staging = uuid::Uuid::new_v4();
        let closed = uuid::Uuid::new_v4();
        let open = uuid::Uuid::new_v4();
        let (site, _login) = crate::projects::test_login::site(json!([
            {"id": staging, "code": "canary", "status": "open"},
            {"id": closed, "code": "closed-matter", "status": "closed"},
            {"id": open, "code": "open-matter", "status": "open"},
        ]))
        .await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/projects/{staging}"),
            200,
            json!({
                "code": "canary", "status": "open", "firm_id": null, "brand": "neon",
                "repository_remotes": {"origin": null, "forgejo_status": "not_configured"},
            }),
        )
        .await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let mut fleet = bare_fleet(&root);
        fleet.staging = checkout(&root, "canary", &site.uri())?;
        let ledger = Ledger::open(temp.path(), "26.12.3")?;
        for draft in [true, false] {
            let error = verify_staging_delivery(&fleet, "26.12.3", draft, &ledger)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("no recorded forge"), "{error:#}");
        }

        let mut live = BTreeMap::new();
        let dir = checkout(&root, "closed-matter", &site.uri())?;
        let row = release_project(&dir, "26.12.3", false, &ledger, &mut live).await?;
        assert_eq!(row["status"], "held");
        assert!(row["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("closed")));
        let dir = checkout(&root, "open-matter", &site.uri())?;
        let error = release_project(&dir, "26.12.3", false, &ledger, &mut live)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("its own checkout"), "{error:#}");

        // Delivery holds a Project whose release fails with its cause.
        fleet.projects = BTreeMap::from([("open-matter".to_owned(), dir)]);
        let mut attention = BTreeMap::new();
        let (verified, drafts) = deliver(&fleet, "26.12.3", false, &ledger, &mut attention).await;
        assert_eq!((verified, drafts.len()), (0, 0));
        assert_eq!(attention["open-matter"]["status"], "held");
        assert!(attention["open-matter"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("its own checkout")));
        Ok(())
    }

    /// A preview of the installed release reads no host for a fleet without
    /// one, and holds on a staging checkout whose manifest cannot be read.
    #[tokio::test]
    async fn a_preview_of_the_installed_release_holds_an_unreadable_staging_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let mut fleet = bare_fleet(temp.path());
        let tag = crate::cli_version();
        let none = BTreeMap::new();
        let mut plan = readiness(&fleet, tag, ROLLOUT, &none, &none, Upstream::default()).await;
        finish_preview(&mut plan, &BTreeMap::new(), &[]);
        assert_eq!(plan["ready"], false);
        assert_eq!(plan["installed_release"], plan["release"]);
        assert_eq!(plan["projects"]["canary"]["status"], "held");
        assert!(plan["projects"]["canary"]["holds"][0]
            .as_str()
            .is_some_and(|hold| hold.contains("read navigator.yaml")));
        assert_eq!(plan["workspace_holds"], json!([]));
        assert!(plan["id"].as_str().is_some_and(|id| id.len() == 64));

        // A workspace whose skill moves cannot be read is held for its cause.
        fs::create_dir_all(temp.path().join(".agents/skills")).unwrap();
        fs::write(
            temp.path().join(".agents/skills/.navigator-moves.json"),
            "{",
        )
        .unwrap();
        let selected = BTreeSet::from(["sample".to_owned()]);
        fleet.hosts = BTreeMap::from([("http://127.0.0.1:9".to_owned(), selected)]);
        let plan = readiness(&fleet, tag, ROLLOUT, &none, &none, Upstream::default()).await;
        assert_ne!(plan["workspace_holds"], json!([]));
    }

    #[tokio::test]
    async fn a_preview_names_a_production_deployment_and_identifies_its_exact_scope() -> Result<()>
    {
        use wiremock::MockServer;
        let site = MockServer::start().await;
        let site_uri = site.uri();
        let _login = sessions_for(&[&site_uri], 7_200).await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            "/version",
            200,
            json!({"staging":false}),
        )
        .await;
        let temp = tempfile::tempdir()?;
        checkout(temp.path(), "canary", &site_uri)?;
        let fleet = bare_fleet(temp.path());
        let sessions = BTreeMap::from([(site_uri.as_str(), json!({"login":"renew session"}))]);
        let forgejo = BTreeMap::new();
        let tag = crate::cli_version();
        let mut plan = readiness(
            &fleet,
            tag,
            ROLLOUT,
            &sessions,
            &forgejo,
            Upstream::default(),
        )
        .await;
        assert!(plan["projects"]["canary"]["holds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hold| {
                hold.as_str()
                    .is_some_and(|text| text.contains("does not report staging"))
            }));
        assert_eq!(plan["canary"], "canary");
        assert_eq!(plan["ready"], false);
        let skipped = BTreeMap::from([("retired".to_owned(), "closed".to_owned())]);
        finish_preview(&mut plan, &skipped, &["excluded".to_owned()]);
        let first = plan["id"].clone();
        finish_preview(&mut plan, &skipped, &["excluded".to_owned()]);
        assert_eq!(plan["id"], first);
        finish_preview(&mut plan, &skipped, &["different".to_owned()]);
        assert_ne!(plan["id"], first);
        assert!(site
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|req| req.method == reqwest::Method::GET));
        Ok(())
    }

    /// Before publishing, a forge credential that lapses within the push
    /// reserve is refused, and a standing one with no expiry passes.
    #[tokio::test]
    async fn a_publish_recheck_refuses_a_forge_credential_about_to_expire() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_publish_recheck_refuses_a_forge_credential_about_to_expire"
        )) {
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fleet(&root)?;
        let login = sessions_for(&["https://www.neonlaw.com"], 7_200).await;
        let config = root.join("gitconfig");
        let helper = |expiry: &str| {
            format!(
                "[credential]\n\thelper = \"!f() {{ echo username=synthetic; echo password=fixture-only{expiry}; }}; f\"\n"
            )
        };
        std::fs::write(
            &config,
            helper(&format!(
                "; echo password_expiry_utc={}",
                chrono::Utc::now().timestamp() + 60
            )),
        )
        .unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        let primary = "http://127.0.0.1:9/firm/canary.git";
        let error = recheck_sessions(&root.join("canary"), primary).unwrap_err();
        assert!(
            error.to_string().contains("expires within five minutes"),
            "{error:#}"
        );
        std::fs::write(&config, helper(""))?;
        recheck_sessions(&root.join("canary"), primary)?;
        drop(login);

        // A staging forge whose registry cannot verify the release archive
        // holds the run before any review opens.
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(json!([{"id": id, "code": "matter"}])).await;
        live_matter(
            &site,
            id,
            "open",
            json!("http://127.0.0.1:9/firm/matter.git"),
        )
        .await;
        let staged = tempfile::tempdir()?;
        let mut staging_fleet = bare_fleet(staged.path());
        staging_fleet.staging = checkout(staged.path(), "matter", &site.uri())?;
        let ledger = Ledger::open(staged.path(), "26.12.3")?;
        let held = verify_staging_delivery(&staging_fleet, "not-a-release", false, &ledger)
            .await?
            .expect("a held staging delivery");
        assert_eq!(held["issue"], "ENG-1449");
        assert_eq!(held["publisher"], "check the standing release publisher");
        Ok(())
    }

    /// A pinned Project on a loopback forge, bound to a live site holding one
    /// document whose Pointer main already carries.
    pub(crate) struct Pinned {
        pub(crate) forge: test_forge::TestForge,
        pub(crate) root: PathBuf,
        slug: std::sync::Arc<std::sync::Mutex<String>>,
        pub(crate) site: wiremock::MockServer,
        _login: crate::projects::test_login::Login,
    }

    /// Replace the Projects `site` lists for the signed-in lawyer.
    pub(crate) async fn visible(site: &wiremock::MockServer, projects: &Value) {
        use wiremock::matchers::{method, path};
        wiremock::Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(projects))
            .with_priority(1)
            .mount(site)
            .await;
    }

    pub(crate) async fn pinned(tag: &str) -> Pinned {
        let id = uuid::Uuid::from_u128(1);
        let (site, login) = crate::projects::test_login::site(json!([
            {"id": id, "code": "matter", "status": "open"}
        ]))
        .await;
        let forge = test_forge::TestForge::start("firm/matter").await;
        test_forge::bind(&site, id, "matter", &forge.remote()).await;
        let asset = uuid::Uuid::from_u128(2);
        let slug = test_forge::document(&site, id, asset, "memo.pdf", b"synthetic").await;
        let manifest = |version: &str| {
            format!(
                "version: {version}\nproject:\n  host: {}\n  name: matter\n",
                site.uri()
            )
        };
        let audience = "/auth/ci/forgejo/audience";
        crate::projects::test_login::answer(&site, "POST", audience, 204, json!(null)).await;
        let root = forge.checkout(
            "matter",
            &[
                ("navigator.yaml", &manifest("26.11.25")),
                (
                    repository::FORGEJO_GATE_WORKFLOW,
                    "on: [push]\njobs:\n  gate:\n    steps:\n      - run: 'true'\n",
                ),
            ],
        );
        let pointers = crate::projects::document_check::run(&root, false, false)
            .await
            .unwrap();
        assert!(pointers.errors.is_empty());
        let topic = format!("release/{tag}");
        for args in [
            vec!["add", "-A"],
            vec!["commit", "--quiet", "-m", "File"],
            vec!["push", "--quiet", "origin", "main"],
            vec!["checkout", "--quiet", "-b", &topic],
        ] {
            git_text(&root, &args).unwrap();
        }
        fs::write(root.join(manifest::FILE), manifest(tag)).unwrap();
        for args in [
            vec!["commit", "--quiet", "-am", "Release"],
            vec!["push", "--quiet", "origin", &topic],
            vec!["checkout", "--quiet", "main"],
        ] {
            git_text(&root, &args).unwrap();
        }
        Pinned {
            forge,
            root,
            slug,
            site,
            _login: login,
        }
    }

    #[tokio::test]
    async fn preview_retains_the_gate_and_mirror_results_for_a_live_main() -> Result<()> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::preview_retains_the_gate_and_mirror_results_for_a_live_main"
        )) {
            return Ok(());
        }
        let tag = crate::cli_version();
        let project = staged_fleet(tag).await;
        project.forge.cache_credential();
        let route = super::super::tests::enroll_mirror(&project).await;
        // The landed main must be readable in the local checkout.
        git_text(&project.root, &["fetch", "--quiet", "origin", "main"])?;
        let main = project.forge.main();
        let workspace = tempfile::tempdir()?;
        let mut fleet = bare_fleet(workspace.path());
        fleet.staging.clone_from(&project.root);
        let no_sessions = BTreeMap::new();
        let mut upstream = super::super::tests::loopback();
        upstream.repository_preview = |_, rev| {
            Ok(json!({"status":"failed", "revision":rev, "diagnostics":["invalid Draft"]}))
        };
        {
            let _read = Mock::given(method("GET"))
                .and(path(&route))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(super::super::tests::matching_mirror(&"a".repeat(40))),
                )
                .mount_as_scoped(&project.site)
                .await;
            let plan = readiness(&fleet, tag, ROLLOUT, &no_sessions, &no_sessions, upstream).await;
            let review = &plan["projects"]["matter"];
            assert_eq!(review["repository_preview"]["revision"], main);
            assert_eq!(review["mirror"]["github_main"], "a".repeat(40));
            assert!(
                review["holds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|hold| hold.as_str().unwrap().contains("enrolled mirror")),
                "{review}"
            );
            assert!(
                review["holds"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("offline repository preview requires review")),
                "{review}"
            );
        }

        upstream.repository_preview = |_, _| anyhow::bail!("offline worker unavailable");
        let _read = Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(403))
            .mount_as_scoped(&project.site)
            .await;
        let plan = readiness(&fleet, tag, ROLLOUT, &no_sessions, &no_sessions, upstream).await;
        let review = &plan["projects"]["matter"];
        assert_eq!(review["mirror"]["status"], "unavailable");
        assert!(
            review["holds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hold| hold.as_str().unwrap().starts_with("Project mirror:")),
            "{review}"
        );
        assert!(
            review["holds"].as_array().unwrap().contains(&json!(
                "offline repository preview: offline worker unavailable"
            )),
            "{review}"
        );

        // An explicitly chosen checkout may be relative to the invocation directory.
        std::env::set_current_dir(project.root.parent().unwrap())?;
        let selected = Path::new("matter");
        assert!(
            !bump_approved(
                workspace.path(),
                tag,
                false,
                true,
                &[],
                Some(selected),
                ROLLOUT,
                None,
                upstream
            )
            .await?
        );
        assert!(!workspace.path().join("matter").exists());
        Ok(())
    }

    /// The preview proves the forge, its protection, the committed gate, the
    /// runner queue, and the committed Pointers, and names each that fails.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_preview_reads_every_forge_control_and_names_each_that_fails() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_preview_reads_every_forge_control_and_names_each_that_fails"
        )) {
            return Ok(());
        }
        let project = pinned("26.12.3").await;
        project.forge.cache_credential();
        let sessions = BTreeMap::new();
        let mut registries = RegistrySites::new();
        let mut row = json!({});
        let holds = project_readiness(
            &project.root,
            true,
            &sessions,
            Vec::new(),
            &mut row,
            &mut registries,
        )
        .await?;
        assert_eq!(holds, Vec::<String>::new());
        let main = project.forge.main();
        assert_eq!(row["primary_head"], main);
        assert_eq!(row["runner_queue"]["status"], "ready");
        assert_eq!(
            row["gate_workflow"]["path"],
            repository::FORGEJO_GATE_WORKFLOW
        );
        assert_eq!(
            row["documents"],
            json!({"revision": main, "errors": [], "changes": []})
        );
        assert!(registries.contains_key(&project.forge.server.uri()));

        // A retired live chain leaves its committed Pointer behind.
        project.slug.lock().unwrap().clear();
        let elsewhere = "https://other.example.test/firm/matter.git";
        git_text(
            &project.root,
            &["config", "remote.origin.pushurl", elsewhere],
        )
        .unwrap();
        project
            .forge
            .answer(
                "",
                200,
                json!({
                    "full_name": "firm/matter", "private": true, "archived": true,
                    "default_branch": "trunk", "permissions": {"push": false}
                }),
            )
            .await;
        project
            .forge
            .answer("/branch_protections/main", 200, json!({}))
            .await;
        let jobs = "/api/v1/orgs/firm/actions/runners/jobs";
        crate::projects::test_login::answer(&project.forge.server, "GET", jobs, 503, json!({}))
            .await;
        let holds = project_readiness(
            &project.root,
            true,
            &sessions,
            Vec::new(),
            &mut row,
            &mut registries,
        )
        .await?;
        for expected in [
            "unexpected push destination",
            "default branch is trunk",
            "repository is archived",
            "write access is unconfirmed",
            "main protection:",
            "standing runner:",
            "staging Actions settings:",
            "live document pointers require review",
        ] {
            assert!(holds.iter().any(|hold| hold.contains(expected)));
        }
        assert_eq!(row["runner_queue"]["status"], "unavailable");

        // Several live documents without a committed Pointer are reported in
        // order, and main without its gate or a readable tree holds.
        let documents = format!(
            "/app/api/projects/{}/documents/integrity",
            uuid::Uuid::from_u128(1)
        );
        let assets: Vec<_> = (3..6)
            .map(|id| {
                json!({"asset_id": uuid::Uuid::from_u128(id), "exists": false,
                    "recorded_size": 1, "size_bytes": 1})
            })
            .collect();
        for name in ["b", "a"] {
            fs::write(
                project.root.join(format!("blobs/{name}.pdf.yaml")),
                "kind: [\n",
            )
            .unwrap();
        }
        let gate = repository::FORGEJO_GATE_WORKFLOW;
        fs::remove_file(project.root.join(gate))?;
        for args in [
            &["add", "-A"][..],
            &["commit", "--quiet", "-m", "Break"],
            &["push", "--quiet", &project.forge.remote(), "HEAD:main"],
        ] {
            git_text(&project.root, args)?;
        }
        for (priority, status, expected) in [
            (2, 200, "live document pointers require review"),
            (1, 500, "live document pointer check: "),
        ] {
            use wiremock::matchers::{method, path};
            wiremock::Mock::given(method("GET"))
                .and(path(&documents))
                .respond_with(
                    wiremock::ResponseTemplate::new(status)
                        .set_body_json(json!({"assets": assets})),
                )
                .with_priority(priority)
                .mount(&project.site)
                .await;
            let mut row = json!({});
            let holds = project_readiness(
                &project.root,
                true,
                &sessions,
                Vec::new(),
                &mut row,
                &mut registries,
            )
            .await?;
            assert!(holds.iter().any(|hold| hold.starts_with("gate workflow: ")));
            assert!(
                holds.iter().any(|hold| hold.starts_with(expected)),
                "{holds:?}"
            );
            if let Some(errors) = row["documents"]["errors"].as_array() {
                let places: Vec<_> = errors
                    .iter()
                    .map(|row| row["location"].to_string())
                    .collect();
                assert!(places.len() > 1 && places.is_sorted(), "{places:?}");
            }
        }

        // Main cannot be read, so nothing at a revision is checked.
        project.forge.answer("/branches/main", 503, json!({})).await;
        let mut row = json!({});
        let holds = project_readiness(
            &project.root,
            false,
            &sessions,
            Vec::new(),
            &mut row,
            &mut registries,
        )
        .await?;
        assert!(holds.iter().any(|hold| hold.starts_with("primary main:")));
        assert!(row["documents"].is_null());
        assert!(row["gate_workflow"].is_null());
        Ok(())
    }

    /// The preview checks the committed tree, so it holds on a commit it
    /// cannot read and on a committed host the checkout does not name.
    #[tokio::test]
    async fn a_snapshot_must_be_available_and_name_the_selected_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = signing_checkout(&root, "firm.example.test")?;
        let coordinates = Coordinates::read(&dir, "canary")?;
        let missing = "0".repeat(40);
        let error = snapshot_documents(&dir, &missing, &coordinates, "canary")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unavailable locally"));
        let head = git_text(&dir, &["rev-parse", "HEAD"])?;
        let moved = Coordinates {
            host: "https://other.example.test".into(),
            ..coordinates
        };
        let error = snapshot_documents(&dir, &head, &moved, "canary")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("host or brand differs"));
        Ok(())
    }

    /// A rerun over a review that already merged verifies its deployment,
    /// counts the Project, and fast-forwards its checkout; a checkout with
    /// local work keeps it and is named.
    #[tokio::test]
    async fn a_rerun_verifies_a_merged_release_and_refreshes_the_checkout() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_rerun_verifies_a_merged_release_and_refreshes_the_checkout"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = pinned(tag).await;
        let merge = project
            .forge
            .land(&format!("release/{tag}"), "Update Navigator");
        let mut fleet = bare_fleet(project.root.parent().unwrap());
        fleet.projects = BTreeMap::from([("matter".to_owned(), project.root.clone())]);
        let home = tempfile::tempdir()?;
        let ledger = Ledger::open(home.path(), tag)?;
        fs::write(project.root.join("notes.md"), "local work\n")?;
        let mut attention = BTreeMap::new();
        let (verified, _) = deliver(&fleet, tag, false, &ledger, &mut attention).await;
        assert_eq!(verified, 0);
        assert!(attention["matter"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("local changes were preserved")));
        assert_eq!(attention["matter"]["delivery"]["merge"], merge);

        fs::remove_file(project.root.join("notes.md"))?;
        let mut attention = BTreeMap::new();
        let (verified, drafts) = deliver(&fleet, tag, false, &ledger, &mut attention).await;
        assert_eq!((verified, drafts.len(), attention.len()), (1, 0, 0));
        assert_eq!(git_text(&project.root, &["rev-parse", "HEAD"])?, merge);
        assert_eq!(pin_at(&project.root, "HEAD")?, tag);
        assert_eq!(project.forge.titles(), ["Update Navigator"]);
        assert!(!project.site.received_requests().await.unwrap().is_empty());

        // A draft run reports the Project apart from the attention rows.
        let tag = "26.12.4";
        let ledger = Ledger::open(home.path(), tag)?;
        let (verified, drafts) = deliver(&fleet, tag, true, &ledger, &mut attention).await;
        assert_eq!((verified, drafts.len()), (0, 0));
        assert_eq!(attention["matter"]["status"], "unresolved");
        Ok(())
    }

    /// A draft run opens each review as a draft and lists it apart from the
    /// rows that need attention.
    #[tokio::test]
    async fn a_draft_run_lists_each_review_it_opened() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_draft_run_lists_each_review_it_opened"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = pinned(tag).await;
        let mut fleet = bare_fleet(project.root.parent().unwrap());
        fleet.projects = BTreeMap::from([("matter".to_owned(), project.root.clone())]);
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = super::super::tests::loopback();
        let mut attention = BTreeMap::new();
        let (verified, drafts) = deliver(&fleet, tag, true, &ledger, &mut attention).await;
        assert_eq!((verified, attention.len()), (0, 0), "{attention:?}");
        assert_eq!(drafts[&"matter".to_owned()]["status"], "draft");
        assert_eq!(project.forge.titles().len(), 1);
        Ok(())
    }

    /// Staging that already carries the release opens no second review: the
    /// one that landed it is verified in its place.
    #[tokio::test]
    async fn a_staging_project_already_on_the_release_is_verified_by_its_review() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_staging_project_already_on_the_release_is_verified_by_its_review"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let topic = format!("release/{tag}");
        let direct = "update-navigator";
        let project = pinned(tag).await;
        git_text(&project.forge.bare, &["branch", direct, &topic])?;
        let merge = project.forge.land(direct, "Release");
        let head = git_text(&project.forge.bare, &["rev-parse", direct])?;
        let retained = ["update-ref", "refs/pull/1/head", &head];
        git_text(&project.forge.bare, &retained)?;
        project
            .forge
            .answer(
                &format!("/commits/{merge}/pull"),
                200,
                json!({
                    "number":1, "title":"Release", "head":{"sha":head,"ref":direct,
                        "repo":{"full_name":"firm/matter"}},
                    "base":{"sha":merge,"ref":"main","repo":{"full_name":"firm/matter"}},
                    "html_url":format!("{}/firm/matter/pulls/1", project.forge.server.uri()),
                    "draft":false,"merged":true,"merge_commit_sha":merge,"mergeable":false
                }),
            )
            .await;
        git_text(&project.root, &["branch", "-D", &topic])?;
        git_text(&project.forge.bare, &["branch", "-D", &topic])?;
        let mut fleet = bare_fleet(project.root.parent().unwrap());
        fleet.staging.clone_from(&project.root);
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = super::super::tests::loopback();
        assert_eq!(
            verify_staging_delivery(&fleet, tag, false, &ledger).await?,
            None
        );
        assert_eq!(project.forge.titles(), ["Release"]);
        Ok(())
    }

    /// A fleet over the staging Project `matter` alone, whose release already
    /// merged, with every credential a bump reads.
    async fn staged_fleet(tag: &str) -> Pinned {
        use crate::projects::test_login::answer;
        let project = pinned(tag).await;
        project.forge.land(&format!("release/{tag}"), "Release");
        answer(
            &project.site,
            "GET",
            "/version",
            200,
            json!({"staging": true}),
        )
        .await;
        let library = json!([{"firm_id": uuid::Uuid::from_u128(8), "slug": "sample",
            "repository_url": null, "rules_repository_url": null}]);
        answer(
            &project.site,
            "GET",
            "/app/api/firm-libraries",
            200,
            library,
        )
        .await;
        let forge = &project.forge.server;
        answer(
            forge,
            "GET",
            "/api/v1/user",
            200,
            json!({"login": "synthetic"}),
        )
        .await;
        let member = "/api/v1/orgs/firm/members/synthetic";
        answer(forge, "GET", member, 204, json!(null)).await;
        project
    }

    async fn publish_archive(forge: &wiremock::MockServer) {
        use wiremock::matchers::{method, path_regex};
        wiremock::Mock::given(method("GET"))
            .and(path_regex("^/api/packages/"))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .mount(forge)
            .await;
    }

    async fn bump_staged(
        project: &Pinned,
        root: &Path,
        draft: bool,
        rollout: &str,
        upstream: Upstream,
    ) -> Result<bool> {
        let tag = crate::cli_version();
        let staging = Some(project.root.as_path());
        bump_approved(
            root,
            tag,
            draft,
            false,
            &[],
            staging,
            rollout,
            None,
            upstream,
        )
        .await
    }

    /// The saved report says why a Project is absent. A checkout that is gone
    /// is named and stops nothing.
    #[test]
    fn a_project_outside_the_rollout_keeps_its_reason() -> Result<()> {
        let (home, root) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ledger = Ledger::open(home.path(), "26.12.3")?;
        for code in ["closed-matter", "excluded-matter"] {
            fs::create_dir(root.path().join(code))?;
        }
        let skipped = BTreeMap::from([("closed-matter".to_owned(), "closed".to_owned())]);
        let excluded = ["absent-matter", "excluded-matter"].map(str::to_owned);
        record_skipped(&ledger, root.path(), &skipped, &excluded);
        let directory = Ledger::directory(home.path(), "26.12.3")?;
        for (code, reason) in [
            ("closed-matter", "closed"),
            ("excluded-matter", "excluded from rollout"),
        ] {
            let saved = Ledger::read_observation(&directory, &root.path().join(code))?;
            assert_eq!(saved["status"], "skipped");
            assert_eq!(saved["reason"], reason);
        }
        Ok(())
    }

    /// The rollout order: Project teams, the release registry, the staging
    /// archive, then staging's delivery. Each that fails stops the bump before
    /// production is asked for anything.
    #[tokio::test]
    async fn a_bump_stops_at_the_first_unproven_rollout_step() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_bump_stops_at_the_first_unproven_rollout_step"
        )) {
            return Ok(());
        }
        let tag = crate::cli_version();
        let project = staged_fleet(tag).await;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let upstream = super::super::tests::loopback();
        let team = format!("/app/api/project-forgejo-team/{}", uuid::Uuid::from_u128(1));
        let refused = |requests: Vec<wiremock::Request>| {
            requests
                .iter()
                .all(|request| !request.url.path().contains("archive-receipts"))
        };
        {
            use wiremock::matchers::{method, path};
            let absent = json!({"team": "matter", "missing_member": true});
            let _team = wiremock::Mock::given(method("POST"))
                .and(path(team))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(absent))
                .mount_as_scoped(&project.site)
                .await;
            assert!(!bump_staged(&project, &root, false, "rollout-team", upstream).await?);
        }
        assert!(!bump_staged(&project, &root, false, "rollout-registry", upstream).await?);
        publish_archive(&project.forge.server).await;
        let unverified = Upstream {
            archive_digest: |_, _| Box::pin(async { anyhow::bail!("digest differs") }),
            ..upstream
        };
        assert!(!bump_staged(&project, &root, false, "rollout-archive", unverified).await?);
        project.forge.state.lock().unwrap().deployment = "failure";
        assert!(!bump_staged(&project, &root, false, "rollout-deploy", upstream).await?);
        assert!(refused(project.site.received_requests().await.unwrap()));

        // A failed deployment that is rerun lets the same release finish.
        project.forge.state.lock().unwrap().deployment = "success";
        assert!(bump_staged(&project, &root, false, "rollout-done", upstream).await?);
        assert!(bump_staged(&project, &root, true, "rollout-draft", upstream).await?);
        assert_eq!(project.forge.titles(), ["Release"]);

        // Staging kept inside the workspace is synchronized with the fleet,
        // and local work there stops the bump.
        let inside = project.root.parent().unwrap();
        let manifest = project.root.join(manifest::FILE);
        let committed = fs::read_to_string(&manifest)?;
        fs::write(&manifest, format!("{committed}  firm: sample\n"))?;
        assert!(!bump_staged(&project, inside, false, "rollout-sync", upstream).await?);
        assert!(fs::read_to_string(&manifest)?.ends_with("firm: sample\n"));
        fs::write(&manifest, committed)?;

        // A preview over the same fleet waits for its Forgejo credential.
        let staging = Some(project.root.as_path());
        let ready = bump_approved(
            &root,
            tag,
            false,
            true,
            &[],
            staging,
            "rollout-preview",
            None,
            upstream,
        );
        assert!(!ready.await?);
        Ok(())
    }

    /// Production waits for its verified pre-rollout receipt, and a Project
    /// whose checkout cannot synchronize keeps the rollout incomplete.
    #[tokio::test]
    async fn a_production_project_waits_for_its_receipt_and_its_checkout() -> Result<()> {
        // At a terminal, current sessions are kept and nothing is asked.
        if crate::test_paths::run_on_terminal(
            concat!(
                module_path!(),
                "::a_production_project_waits_for_its_receipt_and_its_checkout"
            ),
            "",
        ) {
            return Ok(());
        }
        let tag = crate::cli_version();
        let project = staged_fleet(tag).await;
        publish_archive(&project.forge.server).await;
        // The other loopback name is this fleet's production deployment.
        let production = project.site.uri().replace("127.0.0.1", "localhost");
        let store = credentials::default_credentials_path();
        let mut sessions = credentials::load(&store)?;
        let session = sessions.get(&project.site.uri()).unwrap().clone();
        sessions.set(&production, session);
        credentials::save(&store, &sessions)?;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let sample = checkout(&root, "sample", &production)?;
        let bound = fs::read_to_string(sample.join(manifest::FILE))? + "  firm: sample\n";
        fs::write(sample.join(manifest::FILE), bound)?;
        let ignored = ".claude/skills/\n.claude/rules/\n";
        fs::write(sample.join(".gitignore"), ignored)?;
        visible(
            &project.site,
            &json!([
                {"id": uuid::Uuid::from_u128(1), "code": "matter", "status": "open"},
                {"id": uuid::Uuid::from_u128(4), "code": "sample", "status": "open"},
            ]),
        )
        .await;
        let upstream = super::super::tests::loopback();
        let receipt = |state: Value| {
            let mut receipt = state;
            receipt["release"] = json!(tag);
            receipt
        };
        let requests = || async {
            let requests = project.site.received_requests().await.unwrap();
            requests
                .iter()
                .filter(|request| request.url.path() == "/app/api/archive-receipts")
                .map(|request| request.body_json::<Value>().unwrap()["phase"].clone())
                .collect::<Vec<_>>()
        };
        for (rollout, state) in [
            (ROLLOUT, pending_receipt("pre")),
            (ROLLOUT, verified_receipt("pre", 1)),
        ] {
            use wiremock::matchers::{method, path};
            let _receipt = wiremock::Mock::given(method("POST"))
                .and(path("/app/api/archive-receipts"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(receipt(state)))
                .mount_as_scoped(&project.site)
                .await;
            assert!(!bump_staged(&project, &root, false, rollout, upstream).await?);
        }
        // No post-rollout capture is requested while a Project needs attention.
        assert_eq!(requests().await, ["pre", "pre"]);

        // A rollout id keeps the fleet it was approved for.
        checkout(&root, "later", &production)?;
        let error = bump_staged(&project, &root, false, ROLLOUT, upstream)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("approved Project scope differs"),
            "{error:#}"
        );
        Ok(())
    }

    /// A workspace whose Firm library cannot be read is named before delivery.
    #[tokio::test]
    async fn synchronization_names_the_workspace_skills_it_cannot_resolve() -> Result<()> {
        let (site, _login) = crate::projects::test_login::site(json!([])).await;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let mut fleet = bare_fleet(&root);
        checkout(&root, "sample", &site.uri())?;
        fleet.hosts = BTreeMap::from([(site.uri(), BTreeSet::from(["sample".to_owned()]))]);
        let error = synchronize(&fleet).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("workspace skills need attention"));
        Ok(())
    }
}
