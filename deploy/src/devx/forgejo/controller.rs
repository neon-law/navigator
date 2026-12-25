//! `hudson ops forgejo runner-controller`: start one disposable,
//! repository-scoped runner for every queued Forgejo Actions job, with no
//! operator (ENG-1236).
//!
//! Each tick the controller:
//!
//! 1. recovers leftovers — finished runner Jobs no live launch owns, and
//!    `forgejo-job-*` registrations with no Job for two ticks in a row;
//! 2. lists waiting jobs installation-wide through the admin API, mirrors the
//!    release each one pins into Forgejo's package registry, and
//! 3. launches runners for repositories whose pinned releases are ready,
//!    subtracting runners that have not picked a job up yet and enforcing
//!    the global cap.
//!
//! Every launch is the same code `runner-once` runs ([`runner::execute`]):
//! a per-Job service account without an API token, a read-only root
//! filesystem, no host or Docker socket, `/32` egress to the Forgejo and
//! Navigator hosts only, a deadline and a TTL. The operator token stays in
//! this process; a job pod only ever holds its own one-job credential.

use cli::forgejo_release::Credential;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::Ipv4Addr;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;

use super::kubeapi::pod_cluster;
use super::release::{release_version, Registry};
use super::runner::{
    self, is_runner_job_name, Cluster, RunnerApi, RunnerFleet, REGISTRATION_ANNOTATION,
    REPOSITORY_ANNOTATION,
};

/// The label generated workflows ask for (`runs-on: self-hosted`).
const RUNNER_LABEL: &str = "self-hosted";
/// A finished, unowned Job is left alone this long, so an operator's own
/// `runner-once` can clean up after itself first.
const ORPHAN_GRACE: Duration = Duration::from_mins(2);

/// How the controller is started.
pub(in crate::devx) struct Options {
    pub(in crate::devx) url: String,
    pub(in crate::devx) repository: Option<String>,
    /// Private repositories of one organization: a Firm's whole fleet, with no
    /// hand-kept allowlist (ENG-1449).
    pub(in crate::devx) owner: Option<String>,
    pub(in crate::devx) runner_namespace: String,
    /// `None` in-cluster: the pod's own service account.
    pub(in crate::devx) context: Option<String>,
    pub(in crate::devx) egress_host: Vec<String>,
    pub(in crate::devx) egress_ip: Vec<String>,
    pub(in crate::devx) dns_ip: String,
    pub(in crate::devx) interval: Duration,
    pub(in crate::devx) max_runners: usize,
    pub(in crate::devx) once: bool,
}

#[derive(Debug, Deserialize)]
struct WaitingJob {
    repo_id: u64,
    #[serde(default)]
    status: String,
}

#[derive(Debug, Deserialize)]
struct AdminRunner {
    id: u64,
    #[serde(default)]
    repo_id: u64,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(in crate::devx) struct Run {
    #[serde(default)]
    pub(in crate::devx) commit_sha: String,
}

/// The installation-wide reads the controller makes with the operator token.
pub(in crate::devx) struct Forgejo {
    client: reqwest::Client,
    origin: String,
    token: Credential,
}

impl Forgejo {
    pub(in crate::devx) fn new(origin: &str, token: Credential) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            origin: origin.trim_end_matches('/').to_owned(),
            token,
        })
    }

    pub(in crate::devx) async fn get(&self, path: &str) -> Result<Option<Value>> {
        let response = self
            .client
            .get(format!("{}/api/v1{path}", self.origin))
            .bearer_auth(self.token.read()?)
            .send()
            .await
            .context("reach the Forgejo API")?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(
            response.status().is_success(),
            "Forgejo API read refused ({})",
            response.status()
        );
        Ok(Some(response.json().await?))
    }

    /// Repository id → count of jobs waiting for a `self-hosted` runner.
    async fn waiting(
        &self,
        scope: Option<&(u64, String)>,
        owner: Option<&str>,
    ) -> Result<BTreeMap<u64, usize>> {
        let runners = match owner {
            Some(owner) => format!("/orgs/{owner}/actions/runners"),
            None => runner_path(scope.map(|(_, repository)| repository.as_str())),
        };
        let listed = self
            .get(&format!("{runners}/jobs?labels={RUNNER_LABEL}"))
            .await?
            .context("Forgejo runner queue endpoint is unavailable")?;
        let jobs: Option<Vec<WaitingJob>> =
            serde_json::from_value(listed).context("read waiting Actions jobs")?;
        let mut waiting = BTreeMap::new();
        for job in jobs.into_iter().flatten().filter(|job| {
            (job.status.is_empty() || job.status == "waiting")
                && scope.is_none_or(|(id, _)| job.repo_id == *id)
        }) {
            *waiting.entry(job.repo_id).or_default() += 1;
        }
        Ok(waiting)
    }

    pub(super) async fn private_repository_id(&self, name: &str) -> Result<u64> {
        runner::repository_scope(name)?;
        let repository = self
            .get(&format!("/repos/{name}"))
            .await?
            .context("the selected Forgejo repository is unavailable")?;
        ensure!(
            repository["private"] == true && repository["full_name"].as_str() == Some(name),
            "the selected Forgejo repository must match its exact private owner/name"
        );
        repository["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .context("the selected Forgejo repository has no valid id")
    }

    /// Private `owner/name` of repository `id`.
    async fn repository(&self, id: u64) -> Result<Option<String>> {
        let repository = self
            .get(&format!("/repositories/{id}"))
            .await?
            .context("a waiting job's repository no longer exists")?;
        if repository["private"] != true {
            return Ok(None);
        }
        let name = repository["full_name"]
            .as_str()
            .context("repository has no full name")?
            .to_owned();
        runner::repository_scope(&name)?;
        Ok(Some(name))
    }

    /// The most recent runs of `repository`, optionally only in `status`.
    pub(in crate::devx) async fn runs(
        &self,
        repository: &str,
        status: Option<&str>,
    ) -> Result<Vec<Value>> {
        let filter = status
            .map(|status| format!("&status={status}"))
            .unwrap_or_default();
        let listed = self
            .get(&format!(
                "/repos/{repository}/actions/runs?limit=20{filter}"
            ))
            .await?
            .unwrap_or(Value::Null);
        Ok(listed["workflow_runs"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// The release `navigator.yaml` pins at `sha`, when it pins an exact one.
    async fn pinned_version(&self, repository: &str, sha: &str) -> Result<Option<String>> {
        ensure!(
            sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "run commit is not a SHA"
        );
        let response = self
            .client
            .get(format!(
                "{}/api/v1/repos/{repository}/raw/navigator.yaml?ref={sha}",
                self.origin
            ))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response.error_for_status()?;
        let manifest: serde_yaml::Value =
            serde_yaml::from_str(&response.text().await?).unwrap_or_default();
        Ok(manifest["version"]
            .as_str()
            .map(str::trim)
            .filter(|version| release_version(version).is_ok())
            .map(str::to_owned))
    }

    async fn runner_registrations(&self, repository: Option<&str>) -> Result<Vec<AdminRunner>> {
        let runners = runner_path(repository);
        let listed = self.get(&format!("{runners}?limit=50")).await?;
        let registrations: Option<Vec<AdminRunner>> =
            serde_json::from_value(listed.unwrap_or(Value::Null))?;
        Ok(registrations.unwrap_or_default())
    }

    async fn remove_registration(&self, repository: Option<&str>, id: u64) -> Result<()> {
        let runners = runner_path(repository);
        let response = self
            .client
            .delete(format!("{}/api/v1{runners}/{id}", self.origin))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        ensure!(
            matches!(
                response.status(),
                StatusCode::NO_CONTENT | StatusCode::NOT_FOUND
            ),
            "orphaned runner registration cleanup refused ({})",
            response.status()
        );
        Ok(())
    }
}

fn runner_path(repository: Option<&str>) -> String {
    match repository {
        Some(repository) => format!("/repos/{repository}/actions/runners"),
        None => "/admin/actions/runners".to_owned(),
    }
}

/// One live launch this process owns.
#[derive(Debug, Clone)]
struct Launch {
    repository: String,
    registration: Option<u64>,
}

/// Every launch this process owns, keyed by Job name.
#[derive(Default)]
struct InFlight(HashMap<String, Launch>);

/// How many runners to start for each repository this tick: its waiting jobs
/// minus this process's runners for it that have not picked a job up yet,
/// with the total held under `max_runners`. Repositories are served in name
/// order, one runner each per round, so one busy repository cannot starve
/// the rest.
fn plan(
    waiting: &BTreeMap<String, usize>,
    idle: &BTreeMap<String, usize>,
    in_flight: usize,
    max_runners: usize,
) -> Vec<String> {
    let mut wanted: BTreeMap<&String, usize> = waiting
        .iter()
        .map(|(repository, count)| {
            (
                repository,
                count.saturating_sub(idle.get(repository).copied().unwrap_or(0)),
            )
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    let mut capacity = max_runners.saturating_sub(in_flight);
    let mut launches = Vec::new();
    while capacity > 0 && !wanted.is_empty() {
        for (repository, count) in &mut wanted {
            if capacity == 0 {
                break;
            }
            if *count > 0 {
                launches.push((*repository).clone());
                *count -= 1;
                capacity -= 1;
            }
        }
        wanted.retain(|_, count| *count > 0);
    }
    launches
}

/// Whether a runner Job has finished, and when it finished.
fn finished_at(job: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    job["status"]["conditions"]
        .as_array()?
        .iter()
        .find(|condition| {
            matches!(condition["type"].as_str(), Some("Complete" | "Failed"))
                && condition["status"] == "True"
        })
        .and_then(|condition| condition["lastTransitionTime"].as_str())
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .map(|time| time.with_timezone(&chrono::Utc))
}

pub(in crate::devx) struct Controller {
    cluster: Arc<dyn RunnerFleet>,
    forgejo: Forgejo,
    registry: Registry,
    origin: String,
    token: Credential,
    egress_host: Vec<String>,
    egress_ip: Vec<String>,
    dns: Ipv4Addr,
    max_runners: usize,
    repository_scope: Option<(u64, String)>,
    owner: Option<String>,
    in_flight: Arc<Mutex<InFlight>>,
    deployed_release: Option<String>,
    mirrored: HashSet<String>,
    unowned_registrations: BTreeSet<u64>,
    observer: Observer,
    runtime: tokio::runtime::Runtime,
}

/// What the controller remembers between ticks to report each run once.
pub(in crate::devx) struct Observer {
    started: chrono::DateTime<chrono::Utc>,
    /// Every repository seen, so a repository whose queue empties reports 0.
    watched: BTreeSet<String>,
    /// Repositories that carry `.forgejo/workflows/cd.yml` on `main`.
    with_cd: HashMap<String, bool>,
    last_refresh: Option<Instant>,
    queued: HashSet<(String, u64)>,
    running: HashSet<(String, u64)>,
    finished: HashSet<(String, u64)>,
}

impl Observer {
    pub(in crate::devx) fn new() -> Self {
        Self {
            started: chrono::Utc::now(),
            watched: BTreeSet::new(),
            with_cd: HashMap::new(),
            last_refresh: None,
            queued: HashSet::new(),
            running: HashSet::new(),
            finished: HashSet::new(),
        }
    }
}

/// A Forgejo timestamp, or `None` for its zero time (`0001-01-01…`).
fn forgejo_time(value: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    let time = chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    (time.timestamp() > 0).then(|| time.with_timezone(&chrono::Utc))
}

fn seconds_between(
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    let seconds = (to? - from?).num_milliseconds() as f64 / 1000.0;
    (seconds >= 0.0).then_some(seconds)
}

/// The run's workflow file name: Forgejo's `workflow_id` (`cd.yml`).
fn workflow_of(run: &Value) -> &str {
    run["workflow_id"].as_str().unwrap_or("unknown")
}

const FINISHED: &[&str] = &["success", "failure", "cancelled", "skipped"];
/// A merge whose CD run has not started after this long is a missed CD.
const CD_GRACE: chrono::TimeDelta = chrono::TimeDelta::minutes(15);
/// Heads older than this are history, not a missed CD.
const CD_HORIZON: chrono::TimeDelta = chrono::TimeDelta::hours(24);

/// The pure part of observing one repository's recent runs: which runs are
/// newly queued, started or finished, and how long the oldest has waited.
#[derive(Debug, Default, PartialEq)]
struct RunChanges {
    oldest_waiting_seconds: f64,
    queued: Vec<u64>,
    started: Vec<u64>,
    finished: Vec<u64>,
}

fn run_changes(
    repository: &str,
    runs: &[Value],
    observer: &Observer,
    now: chrono::DateTime<chrono::Utc>,
) -> RunChanges {
    let mut changes = RunChanges::default();
    for run in runs {
        let Some(id) = run["id"].as_u64() else {
            continue;
        };
        let key = (repository.to_owned(), id);
        let status = run["status"].as_str().unwrap_or_default();
        if status == "waiting" {
            if let Some(waited) = seconds_between(forgejo_time(&run["created"]), Some(now)) {
                changes.oldest_waiting_seconds = changes.oldest_waiting_seconds.max(waited);
            }
            if !observer.queued.contains(&key) {
                changes.queued.push(id);
            }
        } else if status == "running" && !observer.running.contains(&key) {
            changes.started.push(id);
        } else if FINISHED.contains(&status)
            && !observer.finished.contains(&key)
            // A restart reports only what finished after it started.
            && forgejo_time(&run["stopped"]).is_some_and(|stopped| stopped >= observer.started)
        {
            changes.finished.push(id);
        }
    }
    changes
}

/// Whether `main`'s head has gone `CD_GRACE` without a CD run.
fn cd_missed(
    head_sha: &str,
    head_time: Option<chrono::DateTime<chrono::Utc>>,
    runs: &[Value],
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(head_time) = head_time else {
        return false;
    };
    let age = now - head_time;
    age > CD_GRACE
        && age < CD_HORIZON
        && !runs
            .iter()
            .any(|run| run["commit_sha"].as_str() == Some(head_sha) && workflow_of(run) == "cd.yml")
}

impl Controller {
    /// Whether `repository` is inside the selected scope.
    fn in_scope(&self, repository: &str) -> bool {
        let repository_ok = self
            .repository_scope
            .as_ref()
            .is_none_or(|(_, name)| repository == name);
        let owner_ok = self.owner.as_ref().is_none_or(|owner| {
            repository
                .split_once('/')
                .is_some_and(|(found, _)| found == owner)
        });
        repository_ok && owner_ok
    }

    fn in_flight(&self) -> std::sync::MutexGuard<'_, InFlight> {
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remove what an earlier process or an interrupted launch left behind.
    /// Returns how many leftovers were removed.
    fn recover(&mut self) -> Result<usize> {
        let owned: HashSet<String> = self.in_flight().0.keys().cloned().collect();
        let jobs = self.cluster.runner_jobs()?;
        let job_names: HashSet<String> = jobs
            .iter()
            .filter_map(|job| job["metadata"]["name"].as_str().map(str::to_owned))
            .collect();
        let mut removed = 0;
        for job in &jobs {
            let name = job["metadata"]["name"].as_str().unwrap_or_default();
            if owned.contains(name) || !is_runner_job_name(name) {
                continue;
            }
            let Some(done) = finished_at(job) else {
                continue;
            };
            if chrono::Utc::now()
                .signed_duration_since(done)
                .to_std()
                .unwrap_or_default()
                < ORPHAN_GRACE
            {
                continue;
            }
            let annotations = &job["metadata"]["annotations"];
            let registration = annotations[REGISTRATION_ANNOTATION]
                .as_str()
                .and_then(|id| id.parse::<u64>().ok());
            let repository = annotations[REPOSITORY_ANNOTATION].as_str();
            if (self.repository_scope.is_some() || self.owner.is_some())
                && !repository.is_some_and(|name| self.in_scope(name))
            {
                continue;
            }
            if let (Some(id), Some(repository)) = (registration, repository) {
                let api = RunnerApi::new(&self.origin, repository, self.token.clone())?;
                runner::cleanup(self.cluster.as_ref(), &api, &self.runtime, name, id)?;
            } else {
                self.cluster.delete_job(name)?;
            }
            tracing::warn!(target: "forgejo", event = "forgejo.runner.orphan_cleaned", job = name, "removed a finished runner Job no launch owned");
            removed += 1;
        }
        // A registration without a Job: the launch stopped between
        // registering and creating its Job. Seen twice, so a launch in
        // progress elsewhere is never raced.
        // Registrations are repository-scoped, so an organization scope
        // reads each of its repositories' own list.
        let lists: Vec<Option<String>> = if let Some((_, name)) = &self.repository_scope {
            vec![Some(name.clone())]
        } else if self.owner.is_some() {
            self.observer
                .watched
                .iter()
                .filter(|name| self.in_scope(name))
                .cloned()
                .map(Some)
                .collect()
        } else {
            vec![None]
        };
        let mut unowned = BTreeSet::new();
        for repository in &lists {
            let repository = repository.as_deref();
            // One unreadable repository must not stop recovery for the rest.
            let registrations = match self
                .runtime
                .block_on(self.forgejo.runner_registrations(repository))
            {
                Ok(registrations) => registrations,
                Err(error) => {
                    tracing::warn!(target: "forgejo", event = "forgejo.runner.recovery_failed", forgejo.repository = repository.unwrap_or("*"), error = %error, "runner recovery skipped a repository this tick");
                    continue;
                }
            };
            removed += self.recover_registrations(
                repository,
                registrations,
                &job_names,
                &owned,
                &mut unowned,
            )?;
        }
        self.unowned_registrations = unowned;
        Ok(removed)
    }

    /// Remove `forgejo-job-*` registrations seen without a Job on two ticks.
    fn recover_registrations(
        &self,
        repository: Option<&str>,
        registrations: Vec<AdminRunner>,
        job_names: &HashSet<String>,
        owned: &HashSet<String>,
        unowned: &mut BTreeSet<u64>,
    ) -> Result<usize> {
        let mut removed = 0;
        for registration in registrations {
            if is_runner_job_name(&registration.name)
                && self
                    .repository_scope
                    .as_ref()
                    .is_none_or(|(id, _)| registration.repo_id == *id)
                && !job_names.contains(&registration.name)
                && !owned.contains(&registration.name)
            {
                if self.unowned_registrations.contains(&registration.id) {
                    self.runtime.block_on(
                        self.forgejo
                            .remove_registration(repository, registration.id),
                    )?;
                    tracing::warn!(target: "forgejo", event = "forgejo.runner.orphan_cleaned", registration = registration.id, "removed a runner registration with no Job");
                    removed += 1;
                } else {
                    unowned.insert(registration.id);
                }
            }
        }
        Ok(removed)
    }

    /// Per repository, this process's runners that have not started a job.
    fn idle(&self) -> BTreeMap<String, usize> {
        let launches: Vec<Launch> = self.in_flight().0.values().cloned().collect();
        let mut idle = BTreeMap::new();
        for launch in launches {
            let busy = match launch.registration {
                // Still registering: it has not picked anything up.
                None => false,
                Some(id) => RunnerApi::new(&self.origin, &launch.repository, self.token.clone())
                    .ok()
                    .and_then(|api| self.runtime.block_on(api.busy(id)).ok().flatten())
                    .unwrap_or(true),
            };
            if !busy {
                *idle.entry(launch.repository).or_default() += 1;
            }
        }
        idle
    }

    /// Keep the deployed release ready even when the Project queue is empty.
    fn mirror_deployed_release(&mut self) {
        let Some(version) = self.deployed_release.as_ref() else {
            return;
        };
        if self.mirrored.contains(version) {
            return;
        }
        let version = version.clone();
        let verified = self
            .runtime
            .block_on(self.registry.ensure_verified(&version));
        self.note_mirrored(version, verified);
    }

    fn note_mirrored(&mut self, version: String, verified: Result<()>) {
        match verified {
            Ok(()) => {
                tracing::info!(target: "forgejo", event = "forgejo.release.ready", %version);
                self.mirrored.insert(version);
            }
            Err(error) => {
                tracing::warn!(target: "forgejo", event = "forgejo.release.mirror_failed", %version, error = %error);
            }
        }
    }

    /// Mirror the release each waiting run of `repository` pins and report
    /// whether the identified releases are ready for the runners.
    fn mirror_pinned(&mut self, repository: &str) -> bool {
        let runs = match self
            .runtime
            .block_on(self.forgejo.runs(repository, Some("waiting")))
        {
            Ok(runs) => runs,
            Err(error) => {
                tracing::warn!(target: "forgejo", event = "forgejo.release.pins_unavailable", forgejo.repository = repository, error = %error);
                return false;
            }
        };
        let mut ready = true;
        for run in runs {
            let Ok(run) = serde_json::from_value::<Run>(run) else {
                continue;
            };
            let version = match self
                .runtime
                .block_on(self.forgejo.pinned_version(repository, &run.commit_sha))
            {
                Ok(Some(version)) => version,
                Ok(None) => continue,
                Err(error) => {
                    ready = false;
                    tracing::warn!(target: "forgejo", event = "forgejo.release.pins_unavailable", forgejo.repository = repository, error = %error);
                    continue;
                }
            };
            if self.deployed_release.as_deref() == Some(&version)
                && !self.mirrored.contains(&version)
            {
                ready = false;
                continue;
            }
            if self.mirrored.contains(&version) {
                continue;
            }
            match self.runtime.block_on(self.registry.ensure(&version)) {
                Ok(_) => {
                    self.mirrored.insert(version);
                }
                Err(error) => {
                    ready = false;
                    tracing::warn!(target: "forgejo", event = "forgejo.release.mirror_failed", forgejo.repository = repository, version = %version, error = %error, "release mirror failed; runner launch deferred");
                }
            }
        }
        ready
    }

    /// The installation's repositories, refreshed every ten minutes, and
    /// whether each carries the CD workflow on `main`.
    fn refresh_repositories(&mut self) {
        if self
            .observer
            .last_refresh
            .is_some_and(|last| last.elapsed() < Duration::from_mins(10))
        {
            return;
        }
        self.observer.last_refresh = Some(Instant::now());
        let discovery_pages = if self.repository_scope.is_some() {
            0
        } else {
            5
        };
        // A complete listing replaces the watched set, so a repository renamed,
        // transferred or deleted since the last refresh stops being read under
        // a name Forgejo now redirects or refuses.
        let mut discovered = BTreeSet::new();
        let mut complete = false;
        for page in 1..=discovery_pages {
            let listing = match &self.owner {
                Some(owner) => format!("/orgs/{owner}/repos?limit=50&page={page}"),
                None => format!("/repos/search?limit=50&page={page}"),
            };
            let Ok(Some(found)) = self.runtime.block_on(self.forgejo.get(&listing)) else {
                break;
            };
            let names: Vec<String> = found
                .get("data")
                .unwrap_or(&found)
                .as_array()
                .into_iter()
                .flatten()
                .filter(|repository| repository["private"] == true)
                .filter_map(|repository| repository["full_name"].as_str().map(str::to_owned))
                .filter(|name| runner::repository_scope(name).is_ok() && self.in_scope(name))
                .collect();
            let done = names.len() < 50;
            discovered.extend(names);
            if done {
                complete = true;
                break;
            }
        }
        if complete {
            self.observer.watched = discovered;
            let watched = &self.observer.watched;
            self.observer
                .with_cd
                .retain(|repository, _| watched.contains(repository));
        } else {
            self.observer.watched.extend(discovered);
        }
        let watched: Vec<String> = self.observer.watched.iter().cloned().collect();
        for repository in watched {
            let has_cd = self
                .runtime
                .block_on(self.forgejo.get(&format!(
                    "/repos/{repository}/contents/.forgejo/workflows/cd.yml?ref=main"
                )))
                .is_ok_and(|found| found.is_some());
            self.observer.with_cd.insert(repository, has_cd);
        }
    }

    /// Report every watched repository's queue, finished runs and CD
    /// coverage. Errors on one repository never stop the others.
    fn observe(&mut self) {
        self.refresh_repositories();
        let now = chrono::Utc::now();
        let watched: Vec<String> = self.observer.watched.iter().cloned().collect();
        for repository in watched {
            let Ok(runs) = self.runtime.block_on(self.forgejo.runs(&repository, None)) else {
                continue;
            };
            let changes = run_changes(&repository, &runs, &self.observer, now);
            for run in &runs {
                let Some(id) = run["id"].as_u64() else {
                    continue;
                };
                let number = run["index_in_repo"].as_u64().unwrap_or_default();
                let event = run["event"].as_str().unwrap_or("unknown");
                let workflow = workflow_of(run);
                let key = (repository.clone(), id);
                if changes.queued.contains(&id) {
                    tracing::info!(target: "forgejo", event = "forgejo.job.queued", forgejo.run_number = number, forgejo.repository = %repository, forgejo.workflow = workflow, forgejo.event = event, "Forgejo run queued");
                    self.observer.queued.insert(key.clone());
                }
                if changes.started.contains(&id) {
                    let queue = seconds_between(
                        forgejo_time(&run["created"]),
                        forgejo_time(&run["started"]),
                    );
                    tracing::info!(target: "forgejo", event = "forgejo.job.started", forgejo.run_number = number, forgejo.repository = %repository, forgejo.workflow = workflow, forgejo.event = event, queue_seconds = queue.unwrap_or_default(), "Forgejo run started");
                    self.observer.running.insert(key.clone());
                }
                if changes.finished.contains(&id) {
                    let outcome = run["status"].as_str().unwrap_or("unknown");
                    let started = forgejo_time(&run["started"]);
                    let queue = seconds_between(forgejo_time(&run["created"]), started);
                    let duration = seconds_between(started, forgejo_time(&run["stopped"]));
                    telemetry::record_forgejo_run_finished(&telemetry::ForgejoRunFinished {
                        repository: &repository,
                        workflow,
                        event,
                        outcome,
                        queue_seconds: queue,
                        duration_seconds: duration,
                    });
                    let failed_on_main = outcome == "failure" && event != "pull_request";
                    if failed_on_main {
                        tracing::error!(target: "forgejo", event = "forgejo.job.finished", forgejo.run_number = number, forgejo.repository = %repository, forgejo.workflow = workflow, forgejo.event = event, outcome = outcome, duration_seconds = duration.unwrap_or_default(), "Forgejo run failed on main");
                    } else {
                        tracing::info!(target: "forgejo", event = "forgejo.job.finished", forgejo.run_number = number, forgejo.repository = %repository, forgejo.workflow = workflow, forgejo.event = event, outcome = outcome, duration_seconds = duration.unwrap_or_default(), "Forgejo run finished");
                    }
                    self.observer.finished.insert(key.clone());
                    self.observer.queued.remove(&key);
                    self.observer.running.remove(&key);
                }
            }
            let missed = self
                .observer
                .with_cd
                .get(&repository)
                .copied()
                .unwrap_or(false)
                && {
                    let branch = self
                        .runtime
                        .block_on(
                            self.forgejo
                                .get(&format!("/repos/{repository}/branches/main")),
                        )
                        .ok()
                        .flatten()
                        .unwrap_or(Value::Null);
                    branch["commit"]["id"].as_str().is_some_and(|sha| {
                        cd_missed(
                            sha,
                            forgejo_time(&branch["commit"]["timestamp"]),
                            &runs,
                            now,
                        )
                    })
                };
            telemetry::record_forgejo_repository(
                &repository,
                changes.oldest_waiting_seconds,
                missed,
            );
        }
    }

    /// One pass: recover, read the queue, mirror, launch.
    pub(in crate::devx) fn tick(&mut self) -> Result<TickReport> {
        self.mirror_deployed_release();
        if let Some((id, name)) = &self.repository_scope {
            ensure!(
                self.runtime
                    .block_on(self.forgejo.private_repository_id(name))?
                    == *id,
                "the selected Forgejo repository changed identity"
            );
        }
        // Recovery never blocks launching: a leftover costs a slot, a missed
        // launch costs a pull request.
        let orphans_cleaned = self.recover().unwrap_or_else(|error| {
            tracing::warn!(target: "forgejo", event = "forgejo.runner.recovery_failed", error = %error, "runner recovery failed this tick");
            0
        });
        let scope = self.repository_scope.as_ref();
        let by_id = self
            .runtime
            .block_on(self.forgejo.waiting(scope, self.owner.as_deref()))?;
        let mut waiting = BTreeMap::new();
        for (id, count) in by_id {
            let repository = if let Some((_, name)) = scope {
                name.clone()
            } else {
                let Some(name) = self.runtime.block_on(self.forgejo.repository(id))? else {
                    continue;
                };
                name
            };
            if self.in_scope(&repository) {
                waiting.insert(repository, count);
            }
        }
        let waiting_count = waiting.values().sum();
        waiting.retain(|repository, _| {
            self.observer.watched.insert(repository.clone());
            self.mirror_pinned(repository)
        });
        let ips = runner::egress_destinations(&self.egress_ip, &self.egress_host)?;
        let in_flight = self.in_flight().0.len();
        let launches = plan(&waiting, &self.idle(), in_flight, self.max_runners);
        for repository in &launches {
            self.launch(repository.clone(), ips.clone());
        }
        self.observe();
        Ok(TickReport {
            waiting: waiting_count,
            launched: launches.len(),
            orphans_cleaned,
        })
    }

    /// Start one runner for `repository` on its own thread. Errors are
    /// reported, never fatal to the controller.
    fn launch(&self, repository: String, ips: Vec<Ipv4Addr>) {
        let name = format!("forgejo-job-{}", uuid::Uuid::new_v4().simple());
        self.in_flight().0.insert(
            name.clone(),
            Launch {
                repository: repository.clone(),
                registration: None,
            },
        );
        let cluster = Arc::clone(&self.cluster);
        let in_flight = Arc::clone(&self.in_flight);
        let origin = self.origin.clone();
        let token = self.token.clone();
        let dns = self.dns;
        std::thread::spawn(move || {
            let outcome = launch_one(
                cluster.as_ref(),
                &in_flight,
                &name,
                &repository,
                &origin,
                token,
                &ips,
                dns,
            );
            if let Err(error) = &outcome {
                tracing::warn!(target: "forgejo", event = "forgejo.runner.launch_failed", job = %name, error = %error, "runner launch failed");
            }
            in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0
                .remove(&name);
        });
    }
}

/// What one tick saw and did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::devx) struct TickReport {
    pub(in crate::devx) waiting: usize,
    pub(in crate::devx) launched: usize,
    pub(in crate::devx) orphans_cleaned: usize,
}

#[allow(clippy::too_many_arguments)]
fn launch_one(
    cluster: &dyn Cluster,
    in_flight: &Mutex<InFlight>,
    name: &str,
    repository: &str,
    origin: &str,
    token: Credential,
    ips: &[Ipv4Addr],
    dns: Ipv4Addr,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let api = RunnerApi::new(origin, repository, token)?;
    runner::require_isolated(cluster, name)?;
    let registration = runtime.block_on(api.register(name))?;
    if let Some(launch) = in_flight
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .0
        .get_mut(name)
    {
        launch.registration = Some(registration.id);
    }
    let started = Instant::now();
    let result = runner::execute(cluster, name, repository, origin, ips, dns, &registration);
    let outcome = if result.is_ok() { "success" } else { "failure" };
    let duration_seconds = started.elapsed().as_secs();
    tracing::info!(
        target: "forgejo",
        event = "forgejo.runner.finished",
        forgejo.repository = repository,
        job = name,
        outcome,
        duration_seconds,
        "one-job runner finished"
    );
    let cleanup = runner::cleanup(cluster, &api, &runtime, name, registration.id);
    cleanup.and(result)
}

fn validate_scope(repository: Option<&str>, owner: Option<&str>) -> Result<()> {
    match (repository, owner) {
        (Some(repository), None) => runner::repository_scope(repository),
        (None, Some(owner)) => runner::repository_scope(&format!("{owner}/x")),
        _ => anyhow::bail!(
            "select one private repository with --repository or one organization with --owner"
        ),
    }
}

/// `hudson ops forgejo runner-controller`.
pub(in crate::devx) fn run(options: &Options) -> Result<()> {
    run_with(options, Credential::workload(), &pod_cluster)
}

fn run_with(
    options: &Options,
    token: Credential,
    in_cluster: &dyn Fn(&str) -> Result<Arc<dyn RunnerFleet>>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let telemetry = {
        let _entered = runtime.enter();
        telemetry::init("navigator-forgejo-runner-controller")
    };
    ensure!(
        options.max_runners > 0 && options.max_runners <= 32,
        "--max-runners must be between 1 and 32"
    );
    ensure!(
        !options.egress_host.is_empty() || !options.egress_ip.is_empty(),
        "name the Forgejo and Navigator hosts with --egress-host"
    );
    validate_scope(options.repository.as_deref(), options.owner.as_deref())?;
    drop(token.read()?);
    let cluster: Arc<dyn RunnerFleet> = if let Some(context) = &options.context {
        runner::validate_namespace(context, &options.runner_namespace)?;
        Arc::new(super::cluster::Kube::selected(
            context,
            &options.runner_namespace,
        ))
    } else {
        runner::validate_namespace("in-cluster", &options.runner_namespace)?;
        in_cluster(&options.runner_namespace)?
    };
    // Validates the origin the same way `runner-once` does.
    RunnerApi::new(&options.url, "validate/origin", token.clone())?;
    let forgejo = Forgejo::new(&options.url, token.clone())?;
    let repository_scope = options
        .repository
        .as_ref()
        .map(|name| {
            runtime
                .block_on(forgejo.private_repository_id(name))
                .map(|id| (id, name.clone()))
        })
        .transpose()?;
    let mut observer = Observer::new();
    if let Some((_, name)) = &repository_scope {
        observer.watched.insert(name.clone());
    }
    let publisher = Credential::Projected("/var/run/forgejo-publisher/token".into());
    let mut controller = Controller {
        cluster,
        forgejo,
        registry: Registry::with_publisher(&options.url, publisher)?,
        origin: options.url.clone(),
        token,
        egress_host: options.egress_host.clone(),
        egress_ip: options.egress_ip.clone(),
        dns: runner::dns_address(&options.dns_ip)?,
        max_runners: options.max_runners,
        repository_scope,
        owner: options.owner.clone(),
        in_flight: Arc::default(),
        deployed_release: std::env::var("NAVIGATOR_RELEASE_TAG").ok(),
        mirrored: HashSet::new(),
        unowned_registrations: BTreeSet::new(),
        observer,
        runtime,
    };
    telemetry::register_forgejo_controller();
    let result = serve(
        &mut controller,
        options.once,
        options.interval,
        &mut |wait| {
            std::thread::sleep(wait);
            ControlFlow::Continue(())
        },
    );
    telemetry.shutdown();
    result
}

/// Tick until `pause` stops it; with `once`, one whole pass including its launches.
fn serve(
    controller: &mut Controller,
    once: bool,
    interval: Duration,
    pause: &mut dyn FnMut(Duration) -> ControlFlow<()>,
) -> Result<()> {
    loop {
        let result = controller.tick();
        telemetry::record_forgejo_tick(
            if result.is_ok() { "ok" } else { "error" },
            result
                .as_ref()
                .map_or(0, |report| report.orphans_cleaned as u64),
        );
        match result {
            Ok(report) => tracing::info!(
                target: "forgejo",
                event = "forgejo.controller.tick",
                outcome = "ok",
                waiting = report.waiting,
                launched = report.launched,
                orphans_cleaned = report.orphans_cleaned,
                "runner controller tick"
            ),
            Err(error) => {
                tracing::error!(target: "forgejo", event = "forgejo.controller.tick", outcome = "error", error = %error, "runner controller tick failed");
                if once {
                    return Err(error);
                }
            }
        }
        if once {
            // Wait for this tick's launches so `--once` is a whole pass.
            while !controller.in_flight().0.is_empty() {
                let _ = pause(Duration::from_secs(2));
            }
            return Ok(());
        }
        if pause(interval).is_break() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use serde_json::json;

    fn counts(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
        pairs
            .iter()
            .map(|(name, count)| ((*name).to_owned(), *count))
            .collect()
    }

    #[test]
    fn a_rendered_controller_publishes_the_deployed_release_at_startup() {
        let manifest = include_str!(
            "../../../../examples/deploy/k8s/gke/forgejo/runner-controller/runner-controller.yaml"
        );
        assert!(manifest.contains("name: NAVIGATOR_RELEASE_TAG\n              value: YY.M.D"));
    }

    #[test]
    fn controller_requires_one_explicit_scope_and_accepts_the_standing_manifest_owner() {
        assert!(validate_scope(None, Some("sample-firm")).is_ok());
        assert!(validate_scope(Some("sample-firm/sample-project"), None).is_ok());
        assert!(validate_scope(None, None).is_err());
        assert!(validate_scope(Some("sample-firm/sample-project"), Some("sample-firm")).is_err());
        assert!(validate_scope(None, Some("another/organization")).is_err());
    }

    #[test]
    fn a_waiting_job_gets_exactly_one_runner_even_across_ticks() {
        // First tick: one waiting job, nothing in flight.
        assert_eq!(
            plan(&counts(&[("o/a", 1)]), &counts(&[]), 0, 4),
            vec!["o/a"]
        );
        // Next tick before the runner picks it up: the idle runner covers it.
        assert!(plan(&counts(&[("o/a", 1)]), &counts(&[("o/a", 1)]), 1, 4).is_empty());
    }

    #[test]
    fn the_global_cap_is_shared_fairly_across_repositories() {
        let launches = plan(
            &counts(&[("o/a", 5), ("o/b", 1), ("o/c", 2)]),
            &counts(&[]),
            1,
            4,
        );
        assert_eq!(launches, vec!["o/a", "o/b", "o/c"]);
        // The last free slot goes to the first repository in name order.
        let last_slot = plan(&counts(&[("o/a", 1), ("o/b", 1)]), &counts(&[]), 3, 4);
        assert_eq!(last_slot, vec!["o/a"]);
        assert!(plan(&counts(&[("o/a", 5)]), &counts(&[]), 4, 4).is_empty());
    }

    #[test]
    fn only_finished_jobs_have_a_finish_time() {
        let done = json!({"status": {"conditions": [
            {"type": "Complete", "status": "True", "lastTransitionTime": "2026-11-05T10:00:00Z"}
        ]}});
        assert!(finished_at(&done).is_some());
        let failed = json!({"status": {"conditions": [
            {"type": "Failed", "status": "True", "lastTransitionTime": "2026-11-05T10:00:00Z"}
        ]}});
        assert!(finished_at(&failed).is_some());
        assert!(finished_at(&json!({"status": {"active": 1}})).is_none());
        let suspended = json!({"status": {"conditions": [
            {"type": "Suspended", "status": "True", "lastTransitionTime": "2026-11-05T10:00:00Z"}
        ]}});
        assert!(finished_at(&suspended).is_none());
    }

    fn at(time: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(time)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    #[test]
    fn each_run_is_reported_queued_started_and_finished_once() {
        let mut observer = Observer::new();
        observer.started = at("2026-11-05T09:00:00Z");
        let now = at("2026-11-05T10:10:00Z");
        let runs = vec![
            json!({"id": 1, "status": "waiting", "created": "2026-11-05T10:00:00Z"}),
            json!({"id": 2, "status": "running", "created": "2026-11-05T09:58:00Z", "started": "2026-11-05T09:59:00Z"}),
            json!({"id": 3, "status": "failure", "stopped": "2026-11-05T10:05:00Z"}),
            // Finished before this process started: never replayed.
            json!({"id": 4, "status": "success", "stopped": "2026-11-05T08:00:00Z"}),
            // A run Forgejo lists without an id is never reported.
            json!({"status": "waiting", "created": "2026-11-05T09:00:00Z"}),
        ];
        let changes = run_changes("o/a", &runs, &observer, now);
        assert!((changes.oldest_waiting_seconds - 600.0).abs() < f64::EPSILON);
        assert_eq!(
            (changes.queued, changes.started, changes.finished),
            (vec![1], vec![2], vec![3])
        );
        observer.queued.insert(("o/a".into(), 1));
        observer.running.insert(("o/a".into(), 2));
        observer.finished.insert(("o/a".into(), 3));
        let again = run_changes("o/a", &runs, &observer, now);
        assert!(again.queued.is_empty() && again.started.is_empty() && again.finished.is_empty());
    }

    #[test]
    fn a_merge_without_a_cd_run_is_missed_only_after_the_grace_period() {
        let head = "a".repeat(40);
        let merged = Some(at("2026-11-05T10:00:00Z"));
        let cd = vec![json!({"commit_sha": head, "workflow_id": "cd.yml"})];
        let gate_only = vec![json!({"commit_sha": head, "workflow_id": "gate.yml"})];
        assert!(!cd_missed(
            &head,
            merged,
            &gate_only,
            at("2026-11-05T10:10:00Z")
        ));
        assert!(cd_missed(
            &head,
            merged,
            &gate_only,
            at("2026-11-05T10:20:00Z")
        ));
        assert!(!cd_missed(&head, merged, &cd, at("2026-11-05T10:20:00Z")));
        // A head with no commit time is never called a missed CD.
        assert!(!cd_missed(
            &head,
            None,
            &gate_only,
            at("2026-11-05T10:20:00Z")
        ));
        assert!(!cd_missed(
            &head,
            merged,
            &gate_only,
            at("2026-11-07T10:20:00Z")
        ));
    }

    /// Every Forgejo check rule reads its owning workload's metric.
    #[test]
    fn the_forgejo_check_rules_read_metrics_and_link_concrete_runs() {
        let rules: serde_yaml::Value = serde_yaml::from_str(include_str!(
            "../../../../examples/deploy/k8s/observability/dash0-forgejo-check-rules.yaml"
        ))
        .unwrap();
        let groups = rules["spec"]["groups"].as_sequence().unwrap();
        assert!(groups
            .iter()
            .all(|group| group["rules"].as_sequence().unwrap().len() == 1));
        let rule = |alert: &str| {
            groups
                .iter()
                .flat_map(|group| group["rules"].as_sequence().unwrap())
                .find(|rule| rule["alert"].as_str() == Some(alert))
                .expect(alert)
        };
        let expr = |alert: &str| rule(alert)["expr"].as_str().unwrap();
        for (alert, metric) in [
            (
                "ForgejoJobWaitingNoRunner",
                telemetry::forgejo_queue::WAITING_SECONDS,
            ),
            (
                "ForgejoRunnerControllerMissed",
                telemetry::FORGEJO_CONTROLLER_TICK,
            ),
            ("ForgejoCdFailed", telemetry::forgejo_queue::RECENT_FAILURE),
            ("ForgejoCdMissed", telemetry::FORGEJO_CD_MISSED),
            (
                "ForgejoRunnerOrphan",
                telemetry::FORGEJO_RUNNER_ORPHAN_CLEANED,
            ),
        ] {
            assert!(
                expr(alert).contains(&format!("otel_metric_name=\"{metric}\"")),
                "{alert}"
            );
        }
        assert!(expr("ForgejoMetricsAbsent").contains(r#"service_name="forgejo""#));
        assert!(expr("ForgejoCdFailed").contains(r#"forgejo_workflow="cd.yml""#));
        for alert in ["ForgejoJobWaitingNoRunner", "ForgejoCdFailed"] {
            assert!(
                expr(alert).contains("max by (forgejo_repository, forgejo_run_number)"),
                "{alert}"
            );
            assert!(rule(alert)["annotations"]["description"].as_str().unwrap().contains(
                "YOUR_FORGEJO_ROOT_URL/{{ $labels.forgejo_repository }}/actions/runs/{{ $labels.forgejo_run_number }}"
            ), "{alert}");
        }
        assert!(expr("ForgejoCdMissed").contains("max by (forgejo_repository)"));
        let text = serde_yaml::to_string(&rules).unwrap();
        for content in ["title", "commit message", "head_branch"] {
            assert!(!text.contains(content), "{content}");
        }
    }

    /// Killing the controller mid-job leaves a finished Job and a live
    /// registration; the next process's first tick removes both.
    #[test]
    fn a_restarted_controller_removes_what_its_predecessor_left() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let orphan = "forgejo-job-0123456789abcdef0123456789abcdef";
        let stale = "forgejo-job-fedcba9876543210fedcba9876543210";
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("DELETE"))
                .and(path("/api/v1/repos/o/a/actions/runners/6"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                    {"id": 9, "name": stale},
                    {"id": 10, "name": "someone-elses-runner"}
                ])))
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/api/v1/admin/actions/runners/9"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let cluster = Arc::new(LaunchCluster {
            jobs: vec![json!({
                "metadata": {"name": orphan, "annotations": {
                    REGISTRATION_ANNOTATION: "6", REPOSITORY_ANNOTATION: "o/a"
                }},
                "status": {"conditions": [{"type": "Complete", "status": "True",
                    "lastTransitionTime": "2026-11-05T10:00:00Z"}]}
            })],
            ..LaunchCluster::default()
        });
        let mut controller = Controller {
            cluster: cluster.clone(),
            forgejo: Forgejo::new(&server.uri(), "operator".into()).unwrap(),
            registry: Registry::new(&server.uri(), "operator".into()).unwrap(),
            origin: server.uri(),
            token: "operator".into(),
            egress_host: Vec::new(),
            egress_ip: Vec::new(),
            dns: Ipv4Addr::new(169, 254, 20, 10),
            max_runners: 4,
            repository_scope: None,
            owner: None,
            in_flight: Arc::default(),
            deployed_release: None,
            mirrored: HashSet::new(),
            unowned_registrations: BTreeSet::new(),
            observer: Observer::new(),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        };
        // First tick: the Job goes; the registration is only noted.
        assert_eq!(controller.recover().unwrap(), 1);
        assert_eq!(*cluster.deleted.lock().unwrap(), vec![orphan.to_owned()]);
        // Second tick: the registration has had no Job for two ticks.
        assert_eq!(controller.recover().unwrap(), 1);
        drop(server_runtime);
    }

    /// Recovery removes only finished runner Jobs past the grace period, and
    /// a registration cleanup Forgejo refuses fails that recovery, not the tick.
    #[test]
    fn recovery_leaves_live_recent_and_foreign_jobs_and_survives_a_refused_cleanup() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let finished = |name: &str, time: &str, annotations: Value| {
            json!({
                "metadata": {"name": name, "annotations": annotations},
                "status": {"conditions": [
                    {"type": "Complete", "status": "True", "lastTransitionTime": time}
                ]}
            })
        };
        let old = "2026-11-05T10:00:00Z";
        let unidentified = "forgejo-job-0123456789abcdef0123456789abcdef";
        let stale = "forgejo-job-fedcba9876543210fedcba9876543210";
        let jobs = vec![
            finished("navigator-migrate", old, json!({})),
            json!({"metadata": {"name": "forgejo-job-11111111111111111111111111111111"}}),
            finished(
                "forgejo-job-22222222222222222222222222222222",
                &chrono::Utc::now().to_rfc3339(),
                json!({}),
            ),
            finished(unidentified, old, json!({})),
        ];
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!([{"id": 9, "name": stale}])),
                )
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/api/v1/admin/actions/runners/9"))
                .respond_with(ResponseTemplate::new(500))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners/jobs"))
                .respond_with(ResponseTemplate::new(200).set_body_json(Value::Null))
                .mount(&server)
                .await;
            server
        });
        let cluster = Arc::new(LaunchCluster {
            jobs: jobs.clone(),
            ..LaunchCluster::default()
        });
        let mut controller = idle_controller(&server.uri());
        controller.cluster = cluster.clone();
        assert_eq!(controller.recover().unwrap(), 1);
        assert_eq!(
            *cluster.deleted.lock().unwrap(),
            vec![unidentified.to_owned()]
        );
        let refused = controller.recover().unwrap_err().to_string();
        assert!(refused.contains("cleanup refused (500"), "{refused}");
        assert_eq!(controller.tick().unwrap(), TickReport::default());

        // An organization scope leaves a Job it cannot place in that organization.
        let scoped_cluster = Arc::new(LaunchCluster {
            jobs: vec![
                finished(unidentified, old, json!({})),
                finished(
                    stale,
                    old,
                    json!({REGISTRATION_ANNOTATION: "6", REPOSITORY_ANNOTATION: "other/a"}),
                ),
            ],
            ..LaunchCluster::default()
        });
        let mut scoped = idle_controller(&server.uri());
        scoped.cluster = scoped_cluster.clone();
        scoped.owner = Some("o".into());
        assert_eq!(scoped.recover().unwrap(), 0);
        assert!(scoped_cluster.deleted.lock().unwrap().is_empty());
        drop((controller, scoped));
        drop(server_runtime);
    }

    /// An isolated cluster that loses the first status read of a running Job.
    #[derive(Default)]
    struct LaunchCluster {
        /// What an earlier controller left behind.
        jobs: Vec<Value>,
        created: Mutex<Vec<String>>,
        deleted: Mutex<Vec<String>>,
        job_reads: AtomicUsize,
    }

    impl Cluster for LaunchCluster {
        fn namespace(&self) -> &'static str {
            "runners"
        }
        fn create(&self, object: &Value) -> Result<()> {
            self.created
                .lock()
                .unwrap()
                .push(object["kind"].as_str().unwrap_or_default().to_owned());
            Ok(())
        }
        fn job(&self, _: &str) -> Result<Option<Value>> {
            let read = self.job_reads.fetch_add(1, Ordering::Relaxed);
            ensure!(read != 1, "synthetic Kubernetes API timeout");
            Ok(Some(
                json!({"metadata": {"uid": "job-uid"}, "status": {"succeeded": 1}}),
            ))
        }
        fn unsuspend(&self, _: &str) -> Result<()> {
            Ok(())
        }
        fn delete_job(&self, name: &str) -> Result<()> {
            self.deleted.lock().unwrap().push(name.to_owned());
            Ok(())
        }
        fn runner_namespace(&self) -> Result<Value> {
            Ok(json!({"metadata": {"labels": {
                "navigator.neonlaw.org/runner-network-policy": "enforced",
                "pod-security.kubernetes.io/enforce": "restricted"
            }}}))
        }
        fn network_policies(&self) -> Result<Value> {
            Ok(json!({"items": []}))
        }
    }

    impl RunnerFleet for LaunchCluster {
        fn runner_jobs(&self) -> Result<Vec<Value>> {
            let deleted = self.deleted.lock().unwrap();
            Ok(self
                .jobs
                .iter()
                .filter(|job| {
                    !deleted
                        .iter()
                        .any(|name| job["metadata"]["name"] == name.as_str())
                })
                .cloned()
                .collect())
        }
    }

    /// One queued job in `o/a`: the tick mirrors the release its commit pins,
    /// starts exactly one isolated runner, removes it, and reports the
    /// repository's runs.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn a_tick_waits_for_the_release_then_runs_once_despite_a_poll_failure() {
        use wiremock::matchers::{method, path, path_regex, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let now = chrono::Utc::now();
        let ago = |minutes: i64| (now - chrono::TimeDelta::minutes(minutes)).to_rfc3339();
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            let get = |route: &str, body: Value| {
                Mock::given(method("GET"))
                    .and(path(route.to_owned()))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
            };
            get(
                "/api/v1/admin/actions/runners/jobs",
                json!([{"repo_id": 3, "status": "waiting"}, {"repo_id": 3, "status": "running"}]),
            )
            .mount(&server)
            .await;
            get("/api/v1/repositories/3", json!({"full_name": "o/a", "private": true}))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/o/a/actions/runs"))
                .and(query_param("status", "waiting"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "workflow_runs": [{"id": 11, "commit_sha": "abc123", "status": "waiting"}]
                })))
                .with_priority(1)
                .mount(&server)
                .await;
            get(
                "/api/v1/repos/o/a/actions/runs",
                json!({"workflow_runs": [
                    {"id": 11, "index_in_repo": 4, "status": "waiting", "event": "pull_request",
                     "workflow_id": "gate.yml", "created": ago(10)},
                    {"id": 12, "index_in_repo": 3, "status": "running", "event": "push",
                     "workflow_id": "cd.yml", "created": ago(12), "started": ago(11)},
                    {"id": 13, "index_in_repo": 2, "status": "failure", "event": "push",
                     "workflow_id": "gate.yml", "commit_sha": "abc123", "created": ago(30),
                     "started": ago(29), "stopped": ago(20)},
                    {"id": 14, "index_in_repo": 1, "status": "success", "event": "pull_request",
                     "workflow_id": "gate.yml", "created": ago(40), "started": ago(39),
                     "stopped": ago(35)},
                ]}),
            )
            .mount(&server)
            .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/o/a/raw/navigator.yaml"))
                .and(query_param("ref", "abc123"))
                .respond_with(ResponseTemplate::new(200).set_body_string("version: 26.11.5\n"))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex(
                    "^/api/packages/navigator/generic/navigator/26.11.5/",
                ))
                .respond_with(ResponseTemplate::new(503))
                .with_priority(1)
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex(
                    "^/api/packages/navigator/generic/navigator/26.11.5/",
                ))
                .respond_with(ResponseTemplate::new(200))
                .expect(2)
                .mount(&server)
                .await;
            get("/api/v1/admin/actions/runners", json!([]))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/api/v1/repos/o/a/actions/runners"))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                    "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                    "token": "synthetic-runner-token"
                })))
                .expect(1)
                .mount(&server)
                .await;
            get(
                "/api/v1/repos/o/a/actions/runners/7",
                json!({"id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                       "owner_id": 0, "repo_id": 3, "ephemeral": true, "status": "idle"}),
            )
            .mount(&server)
            .await;
            Mock::given(method("DELETE"))
                .and(path("/api/v1/repos/o/a/actions/runners/7"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            get(
                "/api/v1/repos/search",
                json!({"data": [{"full_name": "o/a", "private": true}, {"full_name": "not-a-scope", "private": true}]}),
            )
            .mount(&server)
            .await;
            get(
                "/api/v1/repos/o/a/contents/.forgejo/workflows/cd.yml",
                json!({"name": "cd.yml"}),
            )
            .mount(&server)
            .await;
            get(
                "/api/v1/repos/o/a/branches/main",
                json!({"commit": {"id": "deadbeef", "timestamp": ago(60)}}),
            )
            .mount(&server)
            .await;
            server
        });
        let cluster = Arc::new(LaunchCluster::default());
        let mut observer = Observer::new();
        observer.started = now - chrono::TimeDelta::hours(1);
        let mut controller = Controller {
            cluster: cluster.clone(),
            forgejo: Forgejo::new(&server.uri(), "operator".into()).unwrap(),
            registry: Registry::new(&server.uri(), "operator".into()).unwrap(),
            origin: server.uri(),
            token: "operator".into(),
            egress_host: Vec::new(),
            egress_ip: vec!["8.8.8.8".into()],
            dns: Ipv4Addr::new(169, 254, 20, 10),
            max_runners: 4,
            repository_scope: None,
            owner: None,
            in_flight: Arc::default(),
            deployed_release: None,
            mirrored: HashSet::new(),
            unowned_registrations: BTreeSet::new(),
            observer,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        };

        let blocked = controller.tick().unwrap();
        assert_eq!(blocked.waiting, 1);
        assert_eq!(blocked.launched, 0);
        assert!(cluster.created.lock().unwrap().is_empty());
        assert!(!controller.mirrored.contains("26.11.5"));

        let report = controller.tick().unwrap();
        assert_eq!(
            report,
            TickReport {
                waiting: 1,
                launched: 1,
                orphans_cleaned: 0
            }
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while !controller.in_flight().0.is_empty() {
            assert!(Instant::now() < deadline, "the launch never finished");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            *cluster.created.lock().unwrap(),
            ["Job", "ServiceAccount", "Secret", "NetworkPolicy"]
        );
        assert_eq!(cluster.job_reads.load(Ordering::Relaxed), 3);
        let deleted = cluster.deleted.lock().unwrap().clone();
        assert_eq!(deleted.len(), 1);
        assert!(is_runner_job_name(&deleted[0]));
        assert!(controller.mirrored.contains("26.11.5"));
        let key = |id: u64| ("o/a".to_owned(), id);
        assert!(controller.observer.queued.contains(&key(11)));
        assert!(controller.observer.running.contains(&key(12)));
        assert!(controller.observer.finished.contains(&key(13)));
        assert!(controller.observer.finished.contains(&key(14)));
        assert_eq!(controller.observer.with_cd.get("o/a"), Some(&true));
        assert!(!controller.observer.watched.contains("not-a-scope"));

        // A second tick with an idle runner of ours already registered for
        // `o/a` starts nothing more; the release is cached.
        controller.in_flight().0.insert(
            "forgejo-job-0123456789abcdef0123456789abcdef".into(),
            Launch {
                repository: "o/a".into(),
                registration: Some(7),
            },
        );
        let report = controller.tick().unwrap();
        assert_eq!(report.launched, 0);
        assert_eq!(report.waiting, 1);
        drop(controller);
        drop(server_runtime);
    }

    #[test]
    fn a_tick_fails_when_the_waiting_queue_cannot_be_read() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners/jobs"))
                .respond_with(ResponseTemplate::new(403))
                .mount(&server)
                .await;
            server
        });
        let mut controller = Controller {
            cluster: Arc::new(LaunchCluster::default()),
            forgejo: Forgejo::new(&server.uri(), "operator".into()).unwrap(),
            registry: Registry::new(&server.uri(), "operator".into()).unwrap(),
            origin: server.uri(),
            token: "operator".into(),
            egress_host: Vec::new(),
            egress_ip: vec!["8.8.8.8".into()],
            dns: Ipv4Addr::new(169, 254, 20, 10),
            max_runners: 4,
            repository_scope: None,
            owner: None,
            in_flight: Arc::default(),
            deployed_release: None,
            mirrored: HashSet::new(),
            unowned_registrations: BTreeSet::new(),
            observer: Observer::new(),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        };
        // Recovery's own failure (the registrations read) is logged, not
        // fatal; the unreadable queue is.
        let error = controller.tick().unwrap_err();
        assert!(error.to_string().contains("403"), "{error}");
        drop(controller);
        drop(server_runtime);
    }

    #[test]
    fn launches_wait_until_every_pinned_release_is_mirrored() {
        use wiremock::matchers::{method, path, path_regex, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/o/a/actions/runs"))
                .respond_with(ResponseTemplate::new(500))
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/o/a/actions/runs"))
                .and(query_param("status", "waiting"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": [
                        {"id": 1, "commit_sha": "aaa1"},
                        {"id": 2, "commit_sha": "bbb2"},
                        {"id": 3, "commit_sha": "ccc3"},
                        {"id": 4, "commit_sha": "ddd4"},
                        {"id": 5, "commit_sha": "eee5"},
                        {"id": 6, "commit_sha": 7}
                    ]})),
                )
                .with_priority(2)
                .mount(&server)
                .await;
            for (sha, status, body) in [
                ("aaa1", 200, "version: 26.11.5\n"),
                ("bbb2", 404, ""),
                ("ccc3", 500, ""),
                ("ddd4", 200, "version: 26.11.6\n"),
                ("eee5", 200, "version: 26.11.7\n"),
            ] {
                Mock::given(method("GET"))
                    .and(path("/api/v1/repos/o/a/raw/navigator.yaml"))
                    .and(query_param("ref", sha))
                    .respond_with(ResponseTemplate::new(status).set_body_string(body))
                    .mount(&server)
                    .await;
            }
            Mock::given(method("GET"))
                .and(path_regex(
                    "^/api/packages/navigator/generic/navigator/26.11.7/",
                ))
                .respond_with(ResponseTemplate::new(200))
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/api/packages/"))
                .respond_with(ResponseTemplate::new(503))
                .with_priority(2)
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.deployed_release = Some("26.11.5".into());

        controller.mirror_deployed_release();
        assert!(
            controller.mirrored.is_empty(),
            "an unreachable registry mirrors nothing"
        );
        assert!(
            !controller.mirror_pinned("o/a"),
            "unreadable pins are not ready"
        );
        assert!(!controller.mirror_pinned("o/a"));
        assert_eq!(
            controller.mirrored.iter().collect::<Vec<_>>(),
            ["26.11.7"],
            "only the release the registry serves is ready"
        );
        controller.mirrored.insert("26.11.5".into());
        controller.mirror_deployed_release();
        assert!(
            !controller.mirror_pinned("o/a"),
            "26.11.6 still fails to mirror"
        );
        drop(controller);
        drop(server_runtime);
    }

    /// `run` installs the process-wide telemetry subscriber, so one
    /// invocation per test: two selected scopes are refused before any read.
    #[test]
    fn the_controller_refuses_an_ambiguous_scope_before_any_read() {
        let options = Options {
            url: "https://forge.example.test/".into(),
            repository: Some("o/a".into()),
            owner: Some("o".into()),
            runner_namespace: "runners".into(),
            context: Some("example-context".into()),
            egress_host: vec!["forge.example.test".into()],
            egress_ip: Vec::new(),
            dns_ip: "169.254.20.10".into(),
            interval: Duration::from_secs(1),
            max_runners: 4,
            once: true,
        };
        let error = run(&options).unwrap_err().to_string();
        assert!(error.contains("select one private repository"), "{error}");
    }

    #[test]
    fn the_controller_stops_without_its_projected_workload_identity() {
        let options = Options {
            url: "https://forge.example.test/".into(),
            repository: Some("o/a".into()),
            owner: None,
            runner_namespace: "runners".into(),
            context: Some("example-context".into()),
            egress_host: vec!["forge.example.test".into()],
            egress_ip: Vec::new(),
            dns_ip: "169.254.20.10".into(),
            interval: Duration::from_secs(1),
            max_runners: 4,
            once: true,
        };
        let error = run(&options).unwrap_err().to_string();
        assert_eq!(error, "read projected Forgejo identity");
    }

    fn idle_controller(origin: &str) -> Controller {
        Controller {
            cluster: Arc::new(LaunchCluster::default()),
            forgejo: Forgejo::new(origin, "operator".into()).unwrap(),
            registry: Registry::new(origin, "operator".into()).unwrap(),
            origin: origin.to_owned(),
            token: "operator".into(),
            egress_host: Vec::new(),
            egress_ip: vec!["8.8.8.8".into()],
            dns: Ipv4Addr::new(169, 254, 20, 10),
            max_runners: 4,
            repository_scope: None,
            owner: None,
            in_flight: Arc::default(),
            deployed_release: None,
            mirrored: HashSet::new(),
            unowned_registrations: BTreeSet::new(),
            observer: Observer::new(),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    #[test]
    fn scoped_controller_ignores_other_repositories_and_unidentified_orphans() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            for (url, body) in [
                ("/api/v1/repos/o/canary", json!({"id": 7, "private": true, "full_name": "o/canary"})),
                ("/api/v1/repos/o/canary/actions/runners/jobs", json!([{"repo_id": 8, "status": "waiting"}])),
                ("/api/v1/repos/o/canary/actions/runners", json!([
                    {"id": 11, "name": "forgejo-job-0123456789abcdef0123456789abcdef", "repo_id": 8},
                    {"id": 12, "name": "forgejo-job-abcdef0123456789abcdef0123456789"},
                    {"id": 13, "name": "forgejo-job-fedcba9876543210fedcba9876543210", "repo_id": 7}
                ])),
                ("/api/v1/repos/o/canary/actions/runs", json!({"workflow_runs": []})),
            ] {
                Mock::given(method("GET"))
                    .and(path(url))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            for url in [
                "/api/v1/repositories/8",
                "/api/v1/repos/search",
                "/api/v1/admin/actions/runners/jobs",
                "/api/v1/admin/actions/runners",
                "/api/v1/admin/actions/runners/13",
                "/api/v1/repos/o/canary/actions/runners/11",
                "/api/v1/repos/o/canary/actions/runners/12",
            ] {
                Mock::given(path(url))
                    .respond_with(ResponseTemplate::new(403))
                    .expect(0)
                    .mount(&server)
                    .await;
            }
            Mock::given(method("DELETE"))
                .and(path("/api/v1/repos/o/canary/actions/runners/13"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.repository_scope = Some((7, "o/canary".into()));
        controller.observer.watched.insert("o/canary".into());
        assert_eq!(controller.tick().unwrap(), TickReport::default());
        assert_eq!(controller.unowned_registrations, BTreeSet::from([13]));
        assert_eq!(
            controller.tick().unwrap(),
            TickReport {
                orphans_cleaned: 1,
                ..TickReport::default()
            }
        );
        assert!(controller.unowned_registrations.is_empty());
    }

    /// A repository renamed or transferred after the controller first saw it
    /// answers its old name with a redirect. Recovery still cleans the rest
    /// of the fleet, and the next complete listing drops the old name.
    #[test]
    fn a_moved_repository_never_stops_recovery_and_leaves_the_watched_set() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            for (url, body) in [
                ("/api/v1/orgs/fleet/actions/runners/jobs", json!([])),
                ("/api/v1/orgs/fleet/repos", json!([
                    {"full_name": "fleet/sample-estate", "private": true}
                ])),
                ("/api/v1/repos/fleet/sample-estate/actions/runners", json!([
                    {"id": 21, "name": "forgejo-job-0123456789abcdef0123456789abcdef", "repo_id": 7}
                ])),
            ] {
                Mock::given(method("GET"))
                    .and(path(url))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            Mock::given(path("/api/v1/repos/fleet/renamed/actions/runners"))
                .respond_with(ResponseTemplate::new(301).insert_header(
                    "location",
                    "/api/v1/repos/fleet/sample-renamed/actions/runners",
                ))
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/api/v1/repos/fleet/sample-estate/actions/runners/21"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.owner = Some("fleet".into());
        controller.max_runners = 0;
        controller.observer.watched =
            BTreeSet::from(["fleet/renamed".into(), "fleet/sample-estate".into()]);
        controller.observer.last_refresh = Some(Instant::now());

        assert_eq!(controller.tick().unwrap().orphans_cleaned, 0);
        assert_eq!(controller.unowned_registrations, BTreeSet::from([21]));
        assert_eq!(controller.tick().unwrap().orphans_cleaned, 1);

        controller.observer.last_refresh = None;
        controller.tick().unwrap();
        assert_eq!(
            controller.observer.watched,
            BTreeSet::from(["fleet/sample-estate".into()])
        );
    }

    /// `--owner` covers every repository of one organization — a Firm's
    /// whole fleet — with no hand-kept allowlist, and nothing outside it
    /// (ENG-1449).
    #[test]
    fn owner_scope_serves_every_repository_of_its_organization_only() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            for (url, body) in [
                ("/api/v1/orgs/fleet/actions/runners/jobs", json!([
                    {"repo_id": 7, "status": "waiting"},
                    {"repo_id": 8, "status": "waiting"},
                    {"repo_id": 9, "status": "waiting"},
                    {"repo_id": 10, "status": "waiting"}
                ])),
                ("/api/v1/repositories/7", json!({"full_name": "fleet/sample-estate", "private": true})),
                ("/api/v1/repositories/8", json!({"full_name": "fleet/github-only", "private": true})),
                ("/api/v1/repositories/9", json!({"full_name": "elsewhere/other", "private": true})),
                ("/api/v1/repositories/10", json!({"full_name": "fleet/public", "private": false})),
                ("/api/v1/orgs/fleet/repos", json!([
                    {"full_name": "fleet/sample-estate", "private": true},
                    {"full_name": "fleet/github-only", "private": true},
                    {"full_name": "fleet/public", "private": false}
                ])),
                ("/api/v1/repos/fleet/sample-estate/actions/runners", json!([
                    {"id": 21, "name": "forgejo-job-0123456789abcdef0123456789abcdef", "repo_id": 7}
                ])),
            ] {
                Mock::given(method("GET"))
                    .and(path(url))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            for url in [
                "/api/v1/repos/search",
                "/api/v1/admin/actions/runners/jobs",
                "/api/v1/admin/actions/runners",
                "/api/v1/repos/elsewhere/other/actions/runners",
                "/api/v1/repos/elsewhere/other/actions/runs",
                "/api/v1/repos/fleet/public/actions/runs",
            ] {
                Mock::given(path(url))
                    .respond_with(ResponseTemplate::new(403))
                    .expect(0)
                    .mount(&server)
                    .await;
            }
            Mock::given(method("DELETE"))
                .and(path("/api/v1/repos/fleet/sample-estate/actions/runners/21"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.owner = Some("fleet".into());
        controller.max_runners = 0;
        let first = controller.tick().unwrap();
        assert_eq!(first.waiting, 2, "both fleet repositories, gate.yml or not");
        assert_eq!(
            controller.observer.watched,
            BTreeSet::from(["fleet/github-only".into(), "fleet/sample-estate".into()])
        );
        // A registration with no Job is removed the second tick it is seen.
        assert_eq!(controller.tick().unwrap().orphans_cleaned, 0);
        assert_eq!(controller.unowned_registrations, BTreeSet::from([21]));
        assert_eq!(controller.tick().unwrap().orphans_cleaned, 1);
    }

    /// `--once` is one whole pass: an empty queue succeeds, an unreadable
    /// one fails the command.
    #[test]
    fn once_serves_a_single_pass_and_reports_its_failure() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let (empty, refused) = server_runtime.block_on(async {
            let empty = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners/jobs"))
                .respond_with(ResponseTemplate::new(200).set_body_json(Value::Null))
                .expect(1)
                .mount(&empty)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/admin/actions/runners"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&empty)
                .await;
            let refused = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(503))
                .mount(&refused)
                .await;
            (empty, refused)
        });
        let mut controller = idle_controller(&empty.uri());
        let mut pause = |_| ControlFlow::Break(());
        serve(&mut controller, true, Duration::ZERO, &mut pause).unwrap();
        drop(controller);
        let mut controller = idle_controller(&refused.uri());
        assert!(serve(&mut controller, true, Duration::ZERO, &mut pause).is_err());
        // A standing controller keeps going past the same refusal until it is stopped.
        serve(&mut controller, false, Duration::ZERO, &mut pause).unwrap();
        drop(controller);
        drop(server_runtime);
    }

    /// Discovery reads past a full page, and one repository whose runs cannot be read does not hide the others.
    #[test]
    fn discovery_follows_a_full_page_and_an_unreadable_repository_is_skipped() {
        use wiremock::matchers::{path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            let page = |names: Vec<String>| {
                let rows: Vec<Value> = names
                    .iter()
                    .map(|name| json!({"full_name": name, "private": true}))
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({ "data": rows }))
            };
            let full = (0..50).map(|index| format!("o/r{index}")).collect();
            for (number, names) in [("1", full), ("2", vec!["o/last".to_string()])] {
                Mock::given(path("/api/v1/repos/search"))
                    .and(query_param("page", number))
                    .respond_with(page(names))
                    .mount(&server)
                    .await;
            }
            Mock::given(path("/api/v1/repos/o/last/actions/runs"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": [
                        {"status": "waiting"},
                        {"id": 9, "status": "waiting", "index_in_repo": 1, "event": "push"}
                    ]})),
                )
                .mount(&server)
                .await;
            Mock::given(wiremock::matchers::any())
                .respond_with(ResponseTemplate::new(500))
                .with_priority(9)
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.observe();
        assert_eq!(controller.observer.watched.len(), 51);
        assert!(controller.observer.watched.contains("o/last"));
        assert_eq!(
            controller.observer.queued.iter().collect::<Vec<_>>(),
            [&("o/last".to_string(), 9)]
        );

        // A repository the next complete listing leaves out is forgotten.
        controller.observer.last_refresh = None;
        controller.observer.with_cd.insert("o/gone".into(), true);
        controller.observe();
        assert!(!controller.observer.with_cd.contains_key("o/gone"));
        assert_eq!(controller.observer.with_cd.len(), 51);

        // Only a verified release counts as mirrored.
        controller.note_mirrored("26.11.5".into(), Err(anyhow::anyhow!("checksum differs")));
        assert!(controller.mirrored.is_empty());
        controller.note_mirrored("26.11.5".into(), Ok(()));
        assert!(controller.mirrored.contains("26.11.5"));
        drop(controller);
        drop(server_runtime);
    }

    fn options(url: &str) -> Options {
        Options {
            url: url.to_owned(),
            repository: Some("o/a".into()),
            owner: None,
            runner_namespace: "runners".into(),
            context: None,
            egress_host: Vec::new(),
            egress_ip: vec!["8.8.8.8".into()],
            dns_ip: "169.254.20.10".into(),
            interval: Duration::from_secs(1),
            max_runners: 4,
            once: true,
        }
    }

    /// `o/a` with one job waiting on a commit that pins no release.
    async fn one_waiting_job(server: &wiremock::MockServer) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        for (route, body) in [
            (
                "/api/v1/repos/o/a",
                json!({"id": 3, "full_name": "o/a", "private": true}),
            ),
            (
                "/api/v1/repos/o/a/actions/runners/jobs",
                json!([{"repo_id": 3, "status": "waiting"}, {"repo_id": 4, "status": "waiting"}]),
            ),
            ("/api/v1/repos/o/a/actions/runners", json!([])),
            (
                "/api/v1/repos/o/a/actions/runs",
                json!({"workflow_runs": []}),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(server)
                .await;
        }
    }

    /// The whole command in-cluster: the named repository is resolved to its
    /// id, one runner is tried for its one job, and a refused registration
    /// creates nothing and does not fail the pass.
    #[test]
    fn one_in_cluster_pass_serves_only_the_selected_repository() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            one_waiting_job(&server).await;
            Mock::given(method("POST"))
                .and(path("/api/v1/repos/o/a/actions/runners"))
                .respond_with(ResponseTemplate::new(403))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let cluster = Arc::new(LaunchCluster::default());
        let namespaces = Mutex::new(Vec::new());
        run_with(&options(&server.uri()), "operator".into(), &|namespace| {
            namespaces.lock().unwrap().push(namespace.to_owned());
            Ok(cluster.clone())
        })
        .unwrap();
        assert_eq!(*namespaces.lock().unwrap(), ["runners"]);
        assert!(cluster.created.lock().unwrap().is_empty());
        server_runtime.block_on(server.verify());
        drop(server_runtime);
    }

    /// An operator's own context never asks for a pod identity, and a DNS
    /// address that is not one stops the command before its first tick.
    #[test]
    fn a_named_context_never_reads_the_pod_identity() {
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = wiremock::MockServer::start().await;
            one_waiting_job(&server).await;
            server
        });
        let mut named = options(&server.uri());
        named.context = Some("example-context".into());
        named.dns_ip = "not-an-address".into();
        let _restore = crate::test_env::RestoreEnv::of(["KUBERNETES_SERVICE_HOST"]);
        std::env::remove_var("KUBERNETES_SERVICE_HOST");
        let unmounted = pod_cluster("runners").err().unwrap().to_string();
        assert!(unmounted.contains("run in-cluster"), "{unmounted}");
        let refused = run_with(&named, "operator".into(), &pod_cluster)
            .unwrap_err()
            .to_string();
        assert!(!refused.contains("run in-cluster"), "{refused}");
        let requests = server_runtime.block_on(server.received_requests()).unwrap();
        assert_eq!(requests.len(), 1, "only the repository identity is read");
        drop(server_runtime);
    }

    /// A standing controller outlives a failed tick, waits its interval
    /// between ticks, and mirrors its own release exactly once.
    #[test]
    fn a_standing_controller_survives_a_failed_tick_and_a_refused_mirror() {
        use wiremock::matchers::{method, path, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(path("/api/v1/admin/actions/runners/jobs"))
                .respond_with(ResponseTemplate::new(503))
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(path("/api/v1/admin/actions/runners/jobs"))
                .respond_with(ResponseTemplate::new(200).set_body_json(Value::Null))
                .expect(2)
                .mount(&server)
                .await;
            Mock::given(path("/api/v1/admin/actions/runners"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/api/packages/navigator/generic/"))
                .respond_with(ResponseTemplate::new(503))
                .mount(&server)
                .await;
            server
        });
        let mut controller = idle_controller(&server.uri());
        controller.deployed_release = Some("26.11.5".into());
        let mut waits = Vec::new();
        serve(
            &mut controller,
            false,
            Duration::from_secs(9),
            &mut |wait| {
                waits.push(wait);
                if waits.len() == 3 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        )
        .unwrap();
        assert_eq!(waits, [Duration::from_secs(9); 3]);
        assert!(!controller.mirrored.contains("26.11.5"), "mirror refused");
        // A launch still registering is an idle runner for its repository.
        controller.in_flight().0.insert(
            "forgejo-job-x".into(),
            Launch {
                repository: "o/a".into(),
                registration: None,
            },
        );
        assert_eq!(controller.idle(), counts(&[("o/a", 1)]));
        drop(controller);
        server_runtime.block_on(server.verify());
        drop(server_runtime);
    }

    /// Outside a pod the command has no identity to act with.
    #[test]
    fn the_standing_command_needs_its_pod_identity() {
        assert!(run(&options("http://127.0.0.1:9")).is_err());
    }
}
