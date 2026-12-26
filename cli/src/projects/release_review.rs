//! Publish prepared signed release topics from immediate Project checkouts.
pub(crate) mod bump;
mod forgejo_credentials;
pub(crate) use forgejo_credentials::TOKEN_NAME;
mod ledger;
pub(crate) mod report;

use super::{
    forge::{ArmOutcome, DeploymentRun, Forge, ReviewRef, ReviewRequest},
    forge_forgejo::ForgejoForge,
    lifecycle::{git, git_text},
    manifest, push, workspace, workspace_sessions, workspace_skills,
};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use futures::future::BoxFuture;
use ledger::{Ledger, Progress};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path, process::Command, time::Duration};

#[derive(Deserialize)]
pub(super) struct Source {
    archived: bool,
    default_branch: String,
    full_name: String,
    private: bool,
    permissions: Option<Permissions>,
}

#[derive(Deserialize)]
struct Permissions {
    push: bool,
}

impl Source {
    pub(super) fn verify(&self, expected: &str) -> Result<()> {
        ensure!(
            self.full_name.eq_ignore_ascii_case(expected),
            "forge repository identity differs"
        );
        Ok(())
    }

    pub(super) fn archive_state(&self, expected: &str) -> Result<bool> {
        self.verify(expected)?;
        ensure!(self.private, "Project source must be private");
        ensure!(
            self.default_branch == "main",
            "repository default branch differs from main"
        );
        Ok(self.archived)
    }

    pub(super) fn writable(&self) -> Result<()> {
        ensure!(self.private, "Project source must be private");
        ensure!(
            !self.archived && self.permissions.as_ref().is_some_and(|p| p.push),
            "private repository write access is unconfirmed"
        );
        Ok(())
    }

    fn matches_project(&self, code: &str) -> Result<()> {
        ensure!(
            self.full_name
                .rsplit_once('/')
                .is_some_and(|(_, name)| name.eq_ignore_ascii_case(code)),
            "forge repository name differs from the recorded Project code"
        );
        Ok(())
    }
}

#[async_trait]
pub(super) trait ReleaseForge: Forge {
    async fn source(&self) -> Result<Source>;
    async fn open_release_review(
        &self,
        request: ReviewRequest,
        draft: bool,
    ) -> Result<(ReviewRef, bool)>;
    async fn is_draft(&self, review: &ReviewRef) -> Result<bool>;
    async fn mark_ready(&self, review: &ReviewRef) -> Result<()>;

    async fn verify_protection(&self, base: &str) -> Result<()>;

    async fn main_revision(&self) -> Result<String>;
    async fn checks(&self, review: &ReviewRef, base: &str) -> Result<bool>;
    async fn deployment_run(
        &self,
        merge: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>>;

    async fn pending_hold(&self, review: &ReviewRef, tag: &str) -> Option<Value>;

    /// ENG-1492: standing-runner readiness, read from the queue the standing
    /// controller polls.
    async fn standing_runner_queue(&self) -> Result<Value>;
}

type ArchiveDigest =
    for<'a> fn(&'a crate::forgejo_release::Registry, &'a str) -> BoxFuture<'a, Result<String>>;

/// What a release asks beyond its checkouts, their hosts, and their forge.
#[derive(Clone, Copy)]
struct Upstream {
    /// Whether a deployment URL is the staging deployment's.
    is_staging: fn(&str) -> bool,
    /// Prove a forge's release archive against the published checksum.
    archive_digest: ArchiveDigest,
    /// Run the release gate over one commit of a checkout.
    preflight: fn(&Path, &str) -> Result<Value>,
    /// Inspect the current main tree with the installed release's offline gate.
    repository_preview: fn(&Path, &str) -> Result<Value>,
    check_wait: CheckWait,
    /// How long a merge's deployment is watched before it is pending.
    deployment_wait: Duration,
}

/// How long a review's required checks are watched.
#[derive(Clone, Copy)]
struct CheckWait {
    poll: Duration,
    /// How often a pending check is asked why it is held.
    hold: Duration,
    limit: Duration,
}

impl Default for Upstream {
    fn default() -> Self {
        Self {
            is_staging: staging_host_url,
            archive_digest: |registry, tag| Box::pin(registry.verify_archive(tag)),
            preflight: super::release_preflight::report,
            repository_preview: super::release_preflight::repository_preview,
            check_wait: CheckWait {
                poll: push::CHECK_POLL,
                hold: Duration::from_secs(60),
                limit: push::CHECK_TIMEOUT,
            },
            deployment_wait: push::CHECK_TIMEOUT,
        }
    }
}

/// The Project's recorded Forgejo repository, which carries the review.
struct Targets {
    primary: String,
}

#[derive(Clone, Copy)]
enum Mode {
    Prepared { land: bool },
    Bump { draft: bool },
}

impl Mode {
    fn land(self) -> bool {
        match self {
            Self::Prepared { land } => land,
            Self::Bump { draft } => !draft,
        }
    }

    fn prepares(self) -> bool {
        matches!(self, Self::Bump { .. })
    }
}

pub(crate) async fn run(
    root: &Path,
    tag: &str,
    land: bool,
    staging_project: &Path,
    dry_run: bool,
) -> Result<bool> {
    run_with(
        root,
        tag,
        land,
        staging_project,
        dry_run,
        Upstream::default(),
    )
    .await
}

#[allow(clippy::too_many_lines)] // Keep the ordered fleet checks together.
async fn run_with(
    root: &Path,
    tag: &str,
    land: bool,
    staging_project: &Path,
    dry_run: bool,
    upstream: Upstream,
) -> Result<bool> {
    crate::release::parse(tag)?;
    ensure!(root.is_dir(), "workspace is not a directory");
    let staging_project = staging_project
        .canonicalize()
        .context("open the staging Project")?;
    ensure!(
        staging_project != root.canonicalize()?,
        "select a separate staging Project"
    );
    let staging_manifest =
        manifest::read(&staging_project).context("the staging Project needs navigator.yaml")?;
    let staging_host = staging_manifest
        .host
        .as_deref()
        .context("the staging Project needs a host")?;
    ensure!(
        (upstream.is_staging)(&crate::credentials::base_url(staging_host)),
        "the staging Project must target a staging deployment"
    );
    workspace_sessions::check(root, Some(staging_host), dry_run).await?;
    if dry_run {
        return Ok(true);
    }
    let (checksum, canary) = staging(&staging_project, tag, upstream).await?;
    let home = std::env::home_dir().context("cannot locate the private release ledger")?;
    let mut ledger = Ledger::open(&home, tag)?;
    ledger.upstream = upstream;
    let mut rows = BTreeMap::new();
    let mut complete = true;
    let mut live = BTreeMap::new();
    for checkout in workspace_skills::project_directories(root)? {
        let checkout = checkout.canonicalize()?;
        if checkout == staging_project {
            continue;
        }
        let name = checkout
            .file_name()
            .context("missing Project directory name")?
            .to_string_lossy()
            .into_owned();
        if !complete {
            rows.insert(
                name,
                json!({"status":"held","reason":"a prior repository needs attention"}),
            );
            continue;
        }
        let reason = match skip_reason(&checkout, &mut live).await {
            Ok(reason) => reason,
            Err(err) => {
                complete = false;
                rows.insert(name, json!({"status":"held","reason":"live Project status unavailable","error":format!("{err:#}")}));
                continue;
            }
        };
        if let Some(reason) = reason {
            rows.insert(name, json!({"status":"skipped","reason":reason}));
            continue;
        }
        let outcome = match review_checkout(&checkout, tag, Mode::Prepared { land }, &ledger).await
        {
            Ok(row) => {
                complete &= row.get("error").is_none();
                row
            }
            Err(err) => {
                complete = false;
                json!({"status":"unresolved","error":format!("{err:#}")})
            }
        };
        rows.insert(name, outcome);
    }
    println!(
        "{}",
        json!({"release":tag,"staging":{"sha256":checksum,"review":canary},"projects":rows})
    );
    Ok(complete)
}

async fn staging(dir: &Path, tag: &str, upstream: Upstream) -> Result<(String, Value)> {
    let (_, inventory) = workspace::checkout_remotes(dir).await?;
    verify_staging_review(dir, tag, inventory, upstream).await
}

async fn verify_staging_review(
    dir: &Path,
    tag: &str,
    inventory: workspace::Remotes,
    upstream: Upstream,
) -> Result<(String, Value)> {
    let primary = inventory
        .origin
        .context("the staging Project has no recorded forge")?;
    let forge = ForgejoForge::from_remote(&primary)?;
    let registry = forge.release_registry()?;
    let digest = read_with_backoff(|| (upstream.archive_digest)(&registry, tag))
        .await
        .context("verify the exact staging release archive")?;
    // This preflight only inspects a completed staging review. The operator
    // exercises the normal protected lane before starting a fleet batch.
    let source = read_with_backoff(|| forge.source()).await?;
    ensure!(
        source.private && !source.archived,
        "the staging review needs an active private repository"
    );
    let base = &source.default_branch;
    let base_ref = format!("refs/heads/{base}");
    let branch = format!("release/{tag}");
    let topic = git_text(
        dir,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
    .or_else(|_| git_text(dir, &["rev-parse", "--verify", &bump::prepared_ref(tag)]));
    let (review, main) = if let Ok(head) = topic {
        verify_staging_signature(dir, &head, tag)?;
        let review = read_with_backoff(|| forge.find_merged_review(&branch, base, &head))
            .await?
            .context("a protected staging review must merge before opening the fleet")?;
        (review, None)
    } else {
        let main = remote_ref(dir, &primary, &base_ref)
            .await?
            .context("the staging repository has no advertised main commit")?;
        fetch(dir, &primary, &base_ref).await?;
        ensure!(
            pin_at(dir, &main)? == tag,
            "the staging Project must retain its signed release topic or carry the target release on main"
        );
        let review = read_with_backoff(|| forge.merged_review_for_commit(base, &main))
            .await
            .context("verify the review that merged staging main")?;
        let retained_ref = format!("refs/pull/{}/head", review.number);
        fetch(dir, &primary, &retained_ref).await?;
        ensure!(
            remote_ref(dir, &primary, &retained_ref).await?.as_deref()
                == Some(review.head_sha.as_str()),
            "staging review head differs from the retained ref"
        );
        verify_staging_signature(dir, &review.head_sha, tag)?;
        (review, Some(main))
    };
    ensure!(
        read_with_backoff(|| forge.checks(&review, &source.default_branch)).await?,
        "the staging review must pass its required checks before opening the fleet"
    );
    let merge = read_with_backoff(|| forge.merge_commit(&review))
        .await?
        .context("the staging review has no merge commit")?;
    if let Some(main) = main {
        ensure!(
            main == merge
                && remote_ref(dir, &primary, &base_ref).await?.as_deref() == Some(main.as_str()),
            "the staging merge differs from the verified main commit"
        );
    } else {
        fetch(dir, &primary, &base_ref).await?;
    }
    ensure!(
        pin_at(dir, &merge)? == tag,
        "the staging merge pins another release"
    );
    let deployment = read_with_backoff(|| forge.deployment(&merge))
        .await?
        .context("the staging merge has no deployment")?;
    ensure!(
        deployment.commit == merge && deployment.conclusion.as_deref() == Some("success"),
        "the exact-commit staging deployment must succeed before opening the fleet"
    );
    Ok((
        digest,
        json!({"review":review,"merge":merge,"deployment":deployment}),
    ))
}

fn verify_staging_signature(dir: &Path, head: &str, tag: &str) -> Result<()> {
    git_text(dir, &["verify-commit", head]).context("verify the staging release signature")?;
    ensure!(
        pin_at(dir, head)? == tag,
        "the staging topic pins another release"
    );
    Ok(())
}

/// Why a checkout takes no release: its live Project is closed or archived and
/// its manifest does not declare `no_live_row`, the case the gate refuses.
/// `live` caches each host's project list for the run.
async fn skip_reason(
    dir: &Path,
    live: &mut BTreeMap<String, Vec<super::surfaces::VisibleProject>>,
) -> Result<Option<String>> {
    let manifest = super::manifest::read(dir).context("missing Project manifest")?;
    if manifest.no_live_row.is_some() {
        return Ok(None);
    }
    let host = manifest.host.as_deref().context("missing Project host")?;
    let code = manifest
        .project
        .as_deref()
        .context("missing Project code")?;
    if !live.contains_key(host) {
        let (base, token) = crate::remote::resolve(Some(host))?;
        let projects =
            read_with_backoff(|| super::surfaces::list_visible_projects(&base, &token)).await?;
        live.insert(host.to_owned(), projects);
    }
    let status = live
        .get(host)
        .context("missing live Project inventory")?
        .iter()
        .find(|project| project.code == code)
        .context("Project is absent from the live inventory")?
        .status
        .as_deref()
        .context("the live Project has no status")?;
    Ok(matches!(status, "closed" | "archived").then(|| {
        format!(
            "the live Project is {status} and navigator.yaml does not declare no_live_row; \
             skipped. Archive the repository, or declare no_live_row: <reason> to take a release"
        )
    }))
}

#[allow(clippy::too_many_lines)] // Keep the ordered safety checks together.
async fn review_checkout(dir: &Path, tag: &str, mode: Mode, ledger: &Ledger) -> Result<Value> {
    ensure!(
        dir.join(".git").exists()
            && Path::new(&git_text(dir, &["rev-parse", "--show-toplevel"])?)
                == dir.canonicalize()?,
        "the Project must have its own checkout"
    );
    let project = workspace::checkout_project(dir, None).await?;
    let code = project.code;
    let needs_mirror_check = project.repository_remotes.needs_mirror_check();
    let primary = project
        .repository_remotes
        .origin
        .context("Project has no recorded primary")?;
    super::watch::verify_release_remotes(dir, &primary)?;
    verify_git_destinations(dir, &primary)?;
    let forge = ForgejoForge::from_remote(&primary)?;
    let source = read_with_backoff(|| forge.source()).await?;
    source.matches_project(&code)?;
    if source.archived {
        return Ok(json!({"status":"archived"}));
    }
    source.writable()?;
    if needs_mirror_check {
        let head = forge.main_revision().await?;
        verify_mirror_head(&mirror_evidence(dir, &code, project.firm_id).await?, &head)?;
    }
    let targets = Targets { primary };
    let mut progress = ledger.repository(&targets.primary)?;
    let mut row = review(dir, tag, &targets, &forge, &source, mode, &mut progress)
        .await
        .unwrap_or_else(|err| json!({"status":"unresolved","error":format!("{err:#}")}));
    if let Some(merge) = row["delivery"]["merge"]
        .as_str()
        .filter(|_| needs_mirror_check && row["delivery"]["deployment_pending"] == false)
    {
        match mirror_evidence(dir, &code, project.firm_id)
            .await
            .and_then(|evidence| {
                verify_mirror_head(&evidence, merge)?;
                Ok(evidence)
            }) {
            Ok(evidence) => row["mirror"] = evidence,
            Err(error) => row["error"] = json!(format!("{error:#}")),
        }
    }
    if mode.prepares() && row.get("delivery").is_some() {
        let local = crate::projects::watch::refresh_release_checkout(
            dir,
            &targets.primary,
            &source.default_branch,
        )
        .await;
        if let Err(err) = local {
            let local = format!("release delivered; local checkout needs attention: {err:#}");
            row["error"] = json!(if let Some(existing) = row["error"].as_str() {
                format!("{existing}\n{local}")
            } else {
                local
            });
        }
    }
    Ok(row)
}

async fn mirror_evidence(dir: &Path, code: &str, firm: Option<uuid::Uuid>) -> Result<Value> {
    let firm = firm.context("the Project mirror has no recorded Firm")?;
    let manifest = manifest::read(dir).context("missing Project manifest")?;
    let (base, token) = crate::remote::resolve(manifest.host.as_deref())?;
    let mut projects = report::firm_mirror_evidence(&base, &token, firm)
        .await
        .context("read the owning Firm's Project mirror evidence")?;
    let mirror = projects
        .remove(code)
        .context("Project mirror evidence is unavailable")?;
    Ok(json!({
        "status":mirror["status"],"forgejo_main":mirror["forgejo_main"],"github_main":mirror["github_main"]
    }))
}

fn verify_mirror_head(mirror: &Value, expected: &str) -> Result<()> {
    ensure!(
        mirror["status"] == "equal"
            && mirror["forgejo_main"].as_str() == Some(expected)
            && mirror["github_main"].as_str() == Some(expected),
        "the enrolled mirror has not verified the authoritative main revision"
    );
    Ok(())
}

/// Check the Project binding and audience before publishing manifest coordinates.
pub(super) async fn verify_manifest_review_destination(dir: &Path) -> Result<ForgejoForge> {
    let (code, remotes) = workspace::checkout_remotes(dir).await?;
    let primary = remotes.origin.context("Project has no recorded primary")?;
    super::watch::verify_release_remotes(dir, &primary)?;
    let forge = ForgejoForge::from_remote(&primary)?;
    let source = forge.source().await?;
    source.matches_project(&code)?;
    source.writable()?;
    Ok(forge)
}

fn verify_git_destinations(dir: &Path, url: &str) -> Result<()> {
    // A command-line remote is not a repository-defined remote, so
    // `git remote get-url` will not resolve it. Ask Git to resolve a URL
    // directly for fetch and read its push-only rewrite rules separately.
    let rewrites = Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_CONFIG")
        .args([
            "config",
            "--includes",
            "--null",
            "--get-regexp",
            r"^url\..*\.pushinsteadof$",
        ])
        .output()
        .context("read Git push URL rewrite rules")?;
    ensure!(
        rewrites.status.success()
            || (rewrites.status.code() == Some(1)
                && rewrites.stdout.is_empty()
                && rewrites.stderr.is_empty()),
        "could not read Git push URL rewrite rules"
    );
    let rules = std::str::from_utf8(&rewrites.stdout)
        .context("Git push URL rewrite rules are not UTF-8")?
        .split_terminator('\0')
        .map(|record| {
            let (key, prefix) = record
                .split_once('\n')
                .context("invalid Git push URL rewrite rule")?;
            let base = key
                .strip_prefix("url.")
                .and_then(|key| key.strip_suffix(".pushinsteadof"))
                .context("invalid Git push URL rewrite key")?;
            Ok((prefix, base))
        })
        .collect::<Result<Vec<_>>>()?;
    // Git uses the longest matching prefix. Refuse a rewrite when
    // equally specific rules disagree, regardless of config ordering.
    let mut matching = rules.iter().filter(|(prefix, _)| url.starts_with(prefix));
    let longest = matching.clone().map(|(prefix, _)| prefix.len()).max();
    let push_rewritten =
        matching.any(|(prefix, base)| Some(prefix.len()) == longest && prefix != base);
    ensure!(
        !push_rewritten && git_text(dir, &["ls-remote", "--get-url", "--", url])? == url,
        "release destination is rewritten by Git"
    );
    Ok(())
}

async fn read_with_backoff<T, F, Fut>(mut get: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    use crate::remote::{retry_gate_call, transient_status, transient_transport, AttemptOutcome};
    retry_gate_call(4, Duration::from_secs(1), |_| {
        let attempt = get();
        async move {
            match attempt.await {
                Ok(value) => AttemptOutcome::Done(value),
                Err(error)
                    if error.chain().any(|cause| {
                        cause.downcast_ref::<reqwest::Error>().is_some_and(|http| {
                            transient_transport(http)
                                || http.status().is_some_and(|status| {
                                    transient_status(status)
                                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                                })
                        })
                    }) =>
                {
                    AttemptOutcome::Transient(error)
                }
                Err(error) => AttemptOutcome::Terminal(error),
            }
        }
    })
    .await
}

fn staging_host_url(host: &str) -> bool {
    url::Url::parse(host)
        .ok()
        .and_then(|url| url.host_str().map(views::brand::is_staging_host))
        .unwrap_or(false)
}

async fn verify_forgejo_review_audience(
    dir: &Path,
    head: &str,
    is_staging: fn(&str) -> bool,
) -> Result<()> {
    let checkout = manifest::read(dir).context("missing checkout manifest")?;
    let Some(checkout_host) = checkout.host.as_deref() else {
        return Ok(());
    };
    let checkout_host = crate::credentials::base_url(checkout_host);
    let yaml = git_text(dir, &["show", &format!("{head}:navigator.yaml")])?;
    let proposed = manifest::parse(&yaml).map_err(anyhow::Error::msg)?;
    let proposed_host = proposed
        .host
        .as_deref()
        .context("missing signed Project host")?;
    let proposed_host = crate::credentials::base_url(proposed_host);
    if !is_staging(&proposed_host) && !is_staging(&checkout_host) {
        return Ok(());
    }
    ensure!(
        checkout_host == proposed_host && checkout.project == proposed.project,
        "the signed staging topic changes the verified Project or host; reconcile its source before review"
    );
    probe_forgejo_audience(&proposed_host).await
}

async fn probe_forgejo_audience(base: &str) -> Result<()> {
    let response = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(10))
        .build()?
        .post(format!("{base}/auth/ci/forgejo/audience"))
        .json(&json!({"audience": base}))
        .send()
        .await
        .with_context(|| format!("cannot verify the Forgejo Actions audience at {base}"))?;
    match response.status() {
        reqwest::StatusCode::NO_CONTENT => Ok(()),
        reqwest::StatusCode::CONFLICT => anyhow::bail!(
            "the Forgejo Actions audience does not match {base}; confirm the matching staging host and Project source before retrying"
        ),
        status => anyhow::bail!("the Forgejo Actions audience at {base} is unverified ({status})"),
    }
}

/// ENG-1416: a Project opened with an empty source has no tracked files on
/// any branch, so no release can be prepared or reviewed. The row is a
/// distinct attention status that names the one command which finishes the
/// Project's scaffold — the command that also lets `navigator project gate`
/// pass, so the next bump lands the Project. The bump never resumes a
/// scaffold on its own.
fn needs_scaffold_resume_row(dir: &Path) -> Value {
    let code = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("<project-code>");
    json!({
        "status": "needs scaffold resume",
        "reason": "no tracked files on any branch",
        "resume": format!("navigator project scaffold --resume {code}"),
    })
}

/// The Forgejo audience hold row.
fn audience_hold_row(error: &anyhow::Error) -> Value {
    json!({"status":"held","reason":"Forgejo Actions audience","error":format!("{error:#}")})
}

fn pin_at(dir: &Path, sha: &str) -> Result<String> {
    let yaml = git_text(dir, &["show", &format!("{sha}:navigator.yaml")])?;
    rules::project_manifest::pinned_version(&yaml)
        .map_err(anyhow::Error::msg)?
        .context("Project manifest must name a release")
}

async fn remote_ref(dir: &Path, url: &str, name: &str) -> Result<Option<String>> {
    let output = workspace::git(dir, &["ls-remote", "--refs", "--", url, name]).await?;
    if output.trim().is_empty() {
        return Ok(None);
    }
    let (sha, found) = output.trim().split_once('\t').context("malformed ref")?;
    ensure!(
        found == name && matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid advertised ref"
    );
    Ok(Some(sha.to_owned()))
}

async fn fetch(dir: &Path, url: &str, name: &str) -> Result<()> {
    workspace::git(
        dir,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--refmap=",
            "--",
            url,
            name,
        ],
    )
    .await?;
    Ok(())
}

async fn proposal(dir: &Path, targets: &Targets, topic: &str) -> Result<Option<String>> {
    let local = git(dir, &["show-ref", "--verify", "--quiet", topic])?;
    let mut head = match local.status.code() {
        Some(0) => Some(git_text(dir, &["rev-parse", "--verify", topic])?),
        Some(1) => None,
        _ => anyhow::bail!("could not inspect the local release topic"),
    };
    if let Some(remote) = remote_ref(dir, &targets.primary, topic).await? {
        if let Some(head) = &head {
            ensure!(
                head == &remote,
                "divergent release topic; remote refs were preserved"
            );
        } else {
            fetch(dir, &targets.primary, topic).await?;
            head = Some(remote);
        }
    }
    Ok(head)
}

async fn verify_bases(dir: &Path, targets: &Targets, base: &str, base_sha: &str) -> Result<()> {
    ensure!(
        remote_ref(dir, &targets.primary, base).await?.as_deref() == Some(base_sha),
        "the default branch moved during the release; retry"
    );
    Ok(())
}

async fn publish(
    dir: &Path,
    targets: &Targets,
    topic: &str,
    head: &str,
    base: &str,
    base_sha: &str,
) -> Result<()> {
    verify_bases(dir, targets, base, base_sha).await?;
    let url = &targets.primary;
    if let Some(existing) = remote_ref(dir, url, topic).await? {
        ensure!(
            existing == head,
            "divergent release topic; remote refs were preserved"
        );
    } else {
        workspace::git(
            dir,
            &[
                "-c",
                "http.followRedirects=false",
                "push",
                "--no-follow-tags",
                &format!("--force-with-lease={topic}:"),
                "--",
                url,
                &format!("{head}:{topic}"),
            ],
        )
        .await?;
    }
    ensure!(
        remote_ref(dir, url, topic).await?.as_deref() == Some(head),
        "published release topic differs from the signed proposal"
    );
    Ok(())
}

async fn checks(
    forge: &dyn ReleaseForge,
    review: &ReviewRef,
    base: &str,
    tag: &str,
    wait: CheckWait,
) -> Result<Option<Value>> {
    let mut hold_after = tokio::time::Instant::now() + wait.hold;
    let result = tokio::time::timeout(wait.limit, async {
        while !read_with_backoff(|| forge.checks(review, base)).await? {
            if tokio::time::Instant::now() >= hold_after {
                hold_after = tokio::time::Instant::now() + wait.hold;
                let hold = forge.pending_hold(review, tag).await;
                if hold.is_some() {
                    return Ok(hold);
                }
            }
            tokio::time::sleep(wait.poll).await;
        }
        Ok(None)
    })
    .await;
    if result.is_err() {
        let hold = forge.pending_hold(review, tag).await;
        if hold.is_some() {
            return Ok(hold);
        }
    }
    result.context("required checks remain unconfirmed")?
}

async fn landed(
    dir: &Path,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    review: &ReviewRef,
    base: &str,
    progress: &mut Progress,
) -> Result<Value> {
    let observed_merge = read_with_backoff(|| forge.merge_commit(review)).await?;
    let merge = if let Some(saved) = &progress.receipt.merge {
        ensure!(
            observed_merge.as_ref() == Some(saved),
            "authoritative merge differs from saved release progress"
        );
        saved.clone()
    } else if let Some(merge) = observed_merge {
        merge
    } else {
        match forge.arm_merge(review).await? {
            ArmOutcome::MergedNow { merge_commit } => merge_commit,
            _ => read_with_backoff(|| push::watch_check(forge, review, push::wait)).await?,
        }
    };
    ensure!(
        read_with_backoff(|| forge.merge_commit(review))
            .await?
            .as_deref()
            == Some(&merge),
        "authoritative merge is unconfirmed"
    );
    progress.receipt.merge = Some(merge.clone());
    progress.save()?;
    let (deployment, deployment_pending) = deployment_for(forge, &merge, progress).await?;
    if !deployment_pending {
        ensure!(
            deployment.commit == merge && deployment.conclusion.as_deref() == Some("success"),
            "deployment {} for {merge} did not succeed",
            deployment.url
        );
    }
    let main = format!("refs/heads/{base}");
    ensure!(
        remote_ref(dir, &targets.primary, &main).await?.as_deref() == Some(&merge),
        "main is not the verified merge {merge}"
    );
    progress.receipt.verified = !deployment_pending;
    progress.save()?;
    Ok(
        json!({"merge":merge,"deployment":deployment,"deployment_pending":deployment_pending,"main":merge}),
    )
}

/// The URL a re-poll should reuse: a run that is still pending keeps its
/// record, a success keeps its verified URL, and a failure is left behind
/// so an explicitly rerun deployment is found instead.
fn saved_deployment_url(progress: &Progress) -> Option<String> {
    progress.receipt.deployments.last().and_then(|run| {
        matches!(run.conclusion.as_deref(), None | Some("success")).then(|| run.url.clone())
    })
}

/// ENG-1497: a cd run still executing when the poll budget runs out is
/// pending, not failed — the release is merged either way. The final read
/// returns the in-progress run so the row can report pending delivery.
async fn deployment_for(
    forge: &dyn ReleaseForge,
    merge: &str,
    progress: &mut Progress,
) -> Result<(DeploymentRun, bool)> {
    let budget = progress.upstream.deployment_wait;
    let observed = tokio::time::timeout(budget, async {
        loop {
            let saved_url = saved_deployment_url(progress);
            if let Some(run) =
                read_with_backoff(|| forge.deployment_run(merge, saved_url.as_deref())).await?
            {
                ensure!(
                    run.commit == merge,
                    "deployment run belongs to another commit"
                );
                progress.deployment(&run)?;
                if run.conclusion.is_some() {
                    return Ok(run);
                }
            }
            tokio::time::sleep(push::CHECK_POLL).await;
        }
    })
    .await;
    if let Ok(run) = observed {
        Ok((run?, false))
    } else {
        let saved_url = saved_deployment_url(progress);
        let run = read_with_backoff(|| forge.deployment_run(merge, saved_url.as_deref()))
            .await?
            .filter(|run| run.commit == merge && run.conclusion.is_none())
            .context("exact-commit deployment remains unverified")?;
        Ok((run, true))
    }
}

#[allow(clippy::too_many_lines)] // The signed topic, protected review, and delivery checkpoints share one receipt.
/// Advance only the approved addition of missing pointers. Record intent first so
/// a failure between updating the topic and the review can resume.
async fn advance_review(
    dir: &Path,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    topic: &str,
    saved: &ReviewRef,
    head: &str,
    progress: &mut Progress,
) -> Result<()> {
    let preflight = progress.upstream.preflight;
    planned_advance(
        dir,
        targets,
        forge,
        topic,
        saved,
        head,
        progress,
        |dir, head| bump::preflight_report(dir, head, preflight),
    )
    .await
}

/// ENG-1490: an approved pointer advance, in the shape the synthetic
/// filing-during-CI test drives. Everything checkable from the checkout and
/// the forges lives here — signature, sole parent, the exact internal
/// `blobs/` pointer delta, the release gate report, fast-forward-only
/// publication, and the checkpoint move — with the preflight injected,
/// because the production preflight shells out to this executable, which
/// the Rust test harness cannot do.
#[allow(clippy::too_many_lines)] // Keep the ordered safety checks together.
#[allow(clippy::too_many_arguments)] // The ordered advance checks each need their own input.
async fn planned_advance<F, Fut>(
    dir: &Path,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    topic: &str,
    saved: &ReviewRef,
    head: &str,
    progress: &mut Progress,
    preflight: F,
) -> Result<()>
where
    F: Fn(&Path, &str) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    ensure!(
        progress.receipt.merge.is_none(),
        "the saved review already merged"
    );
    let old = &saved.head_sha;
    if progress.receipt.approved_advance.is_none() {
        ensure!(
            forge.merge_commit(saved).await?.is_none(),
            "the saved review already merged"
        );
        git_text(dir, &["verify-commit", head])
            .context("verify the approved pointer commit signature")?;
        ensure!(
            git_text(dir, &["rev-list", "--parents", "-n1", head])? == format!("{head} {old}"),
            "the approved pointer commit must have the saved review head as its sole parent"
        );
        let before = preflight(dir, old).await?;
        let missing = before["live_documents"]["repairs"]
            .as_array()
            .context("the saved review's live pointer delta is unavailable")?;
        let expected: std::collections::BTreeMap<_, _> = missing
            .iter()
            .map(|change| {
                ensure!(
                    change["action"] == super::document_check::WRITE_POINTER,
                    "the saved review needs an existing pointer changed"
                );
                let path = change["path"]
                    .as_str()
                    .filter(|path| path.starts_with("blobs/"))
                    .context("the repair is outside the pointer directory")?;
                let digest = change["pointer_sha256"]
                    .as_str()
                    .context("the saved review did not report the expected Pointer digest")?;
                Ok((path, digest))
            })
            .collect::<Result<_>>()?;
        ensure!(
            before["live_documents"]["errors"]
                .as_array()
                .is_some_and(Vec::is_empty)
                && before["local_repairs"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                && !missing.is_empty(),
            "the saved review has changes beyond missing live pointers"
        );
        let diff = git_text(dir, &["diff", "--no-renames", "--name-status", old, head])?;
        let actual: std::collections::BTreeSet<_> = diff
            .lines()
            .map(|row| {
                row.strip_prefix("A\t")
                    .context("the approved commit changes a tracked file")
            })
            .collect::<Result<_>>()?;
        ensure!(
            actual.iter().copied().eq(expected.keys().copied()),
            "approved pointer paths differ from the exact live delta"
        );
        for path in &actual {
            let blob =
                super::lifecycle::git(dir, &["cat-file", "blob", &format!("{head}:{path}")])?;
            ensure!(
                blob.status.success(),
                "could not read approved Pointer {path}"
            );
            let pointer = model::document_pointers::DocumentPointer::from_yaml(
                std::str::from_utf8(&blob.stdout)?,
            )?;
            ensure!(
                pointer.visibility == "internal",
                "the repair includes a client-visible pointer"
            );
            ensure!(
                expected
                    .get(path)
                    .is_some_and(|digest| *digest == model::documents::sha256_hex(&blob.stdout)),
                "approved Pointer at {path} no longer matches the exact live repair"
            );
        }
        let report = preflight(dir, head).await?;
        ensure!(
            report["passed"] == true,
            "release gate needs attention: {report}"
        );
        progress.receipt.approved_advance = Some(head.to_owned());
        progress.save()?;
    } else {
        let report = preflight(dir, head).await?;
        ensure!(
            report["passed"] == true,
            "release gate needs attention: {report}"
        );
    }
    let existing = remote_ref(dir, &targets.primary, topic).await?;
    if existing.as_deref() != Some(head) {
        ensure!(
            existing.as_ref() == Some(old),
            "release topic changed on the forge"
        );
        workspace::git(
            dir,
            &[
                "-c",
                "http.followRedirects=false",
                "push",
                "--no-follow-tags",
                "--",
                &targets.primary,
                &format!("{head}:{topic}"),
            ],
        )
        .await?;
    }
    let updated = ReviewRef {
        head_sha: head.to_owned(),
        ..saved.clone()
    };
    forge
        .is_draft(&updated)
        .await
        .context("verify the same review on the approved commit")?;
    progress.receipt.prior_reviews.push(saved.clone());
    progress.receipt.review = Some(updated);
    progress.receipt.head = Some(head.to_owned());
    progress.receipt.approved_advance = None;
    progress.save()
}

pub(super) fn manifest_review_diff(diff: &str) -> String {
    if diff.is_empty() {
        String::new()
    } else {
        format!("## navigator.yaml\n\n````diff\n{diff}\n````")
    }
}

#[allow(clippy::too_many_lines)] // Keep the ordered safety checks together.
async fn review(
    dir: &Path,
    tag: &str,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    source: &Source,
    mode: Mode,
    progress: &mut Progress,
) -> Result<Value> {
    let land = mode.land();
    let base = format!("refs/heads/{}", source.default_branch);
    let Some(base_sha) = remote_ref(dir, &targets.primary, &base).await? else {
        let heads = workspace::git(dir, &["ls-remote", "--heads", "--", &targets.primary]).await?;
        ensure!(
            heads.trim().is_empty(),
            "the default branch is missing while the repository has branches"
        );
        return Ok(needs_scaffold_resume_row(dir));
    };
    if land {
        read_with_backoff(|| forge.verify_protection(&source.default_branch))
            .await
            .context("verify protection before publishing or resuming a ready review")?;
    }
    let branch = format!("release/{tag}");
    let topic = format!("refs/heads/{branch}");
    ensure!(topic != base, "release topic is the default branch");
    fetch(dir, &targets.primary, &base).await?;
    if let Some(saved) = progress.receipt.review.clone() {
        let approved = progress
            .receipt
            .approved_advance
            .clone()
            .or_else(|| progress.approved_head.clone());
        if let Some(head) = approved.filter(|head| head != &saved.head_sha) {
            let local = git(dir, &["cat-file", "-e", &format!("{head}^{{commit}}")])?;
            if progress.receipt.approved_advance.is_some() || local.status.success() {
                advance_review(dir, targets, forge, &topic, &saved, &head, progress).await?;
            }
        }
    }
    let head = if progress.receipt.review.is_some() {
        progress.receipt.head.clone()
    } else {
        let observed = proposal(dir, targets, &topic).await?;
        ensure!(
            observed
                .as_ref()
                .zip(progress.receipt.head.as_ref())
                .is_none_or(|(a, b)| a == b),
            "release topic differs from the saved signed head"
        );
        observed.or_else(|| progress.receipt.head.clone())
    };
    let prepare = head.is_none() && mode.prepares();
    let head = if prepare {
        verify_bases(dir, targets, &base, &base_sha).await?;
        let forgejo_gate = format!("{base_sha}:{}", super::repository::FORGEJO_GATE_WORKFLOW);
        if pin_at(dir, &base_sha)? == tag
            && git(dir, &["cat-file", "-e", &forgejo_gate])?
                .status
                .success()
        {
            let deployment = read_with_backoff(|| forge.deployment(&base_sha)).await?;
            ensure!(
                deployment
                    .is_some_and(|run| run.commit == base_sha
                        && run.conclusion.as_deref() == Some("success")),
                "the already-pinned source needs a verified deployment for {base_sha}"
            );
            return Ok(json!({"status":"already_current","base_sha":base_sha}));
        }
        Some(bump::prepare(dir, &base_sha, tag, progress).await?)
    } else {
        head
    };
    let Some(head) = head else {
        verify_bases(dir, targets, &base, &base_sha).await?;
        ensure!(
            !land && pin_at(dir, &base_sha)? == tag,
            "prepare the signed change on {branch}"
        );
        return Ok(
            json!({"status":"base_pinned","base":source.default_branch,"base_sha":base_sha}),
        );
    };
    if let Some(saved) = &progress.receipt.review {
        if git_text(dir, &["cat-file", "-t", &head]).is_err() {
            fetch(
                dir,
                &targets.primary,
                &format!("refs/pull/{}/head", saved.number),
            )
            .await
            .context("read back the saved signed review head")?;
        }
    }
    ensure!(
        pin_at(dir, &head)? == tag,
        "topic manifest does not pin the selected release"
    );
    git_text(dir, &["verify-commit", &head]).context("verify the signed release topic")?;
    progress.receipt.head = Some(head.clone());
    progress.save()?;
    let merged = if land && progress.receipt.review.is_none() {
        read_with_backoff(|| forge.find_merged_review(&branch, &source.default_branch, &head))
            .await?
    } else {
        None
    };
    // ENG-1497: a review the forge reports as already squash-merged is the
    // authority on delivery — re-polling its topic head's checks can only
    // produce a stale hold, so the flow proceeds straight to the landing.
    let already_merged = merged.is_some();
    let (review, draft) = if let Some(saved) = progress.receipt.review.clone() {
        let draft = read_with_backoff(|| forge.is_draft(&saved)).await?;
        (saved, draft)
    } else if let Some(merged) = merged {
        (merged, false)
    } else {
        git_text(dir, &["merge-base", &base_sha, &head])
            .context("topic and base must share history")?;
        let outgoing = git_text(dir, &["rev-list", &format!("{base_sha}..{head}")])?;
        ensure!(!outgoing.is_empty(), "topic has no commits to review");
        for commit in outgoing.lines() {
            git_text(dir, &["verify-commit", commit])
                .context("verify the outgoing release signature")?;
        }
        if mode.prepares() && !prepare {
            bump::verify_prepared(dir, &head, progress.upstream.preflight).await?;
        }
        if mode.prepares() {
            bump::recheck_sessions(dir, &targets.primary)?;
        }
        if let Err(error) =
            verify_forgejo_review_audience(dir, &head, progress.upstream.is_staging).await
        {
            return Ok(audience_hold_row(&error));
        }
        let diff = git_text(
            dir,
            &[
                "diff",
                "--no-ext-diff",
                &base_sha,
                &head,
                "--",
                manifest::FILE,
            ],
        )?;
        let body = manifest_review_diff(&diff);
        publish(dir, targets, &topic, &head, &base, &base_sha).await?;
        let request = ReviewRequest {
            head_branch: branch.clone(),
            base_branch: source.default_branch.clone(),
            title: format!("Update Navigator to {tag}"),
            body,
        };
        // Recheck after topic publication, immediately before opening a ready review.
        if land && mode.prepares() {
            forge.verify_protection(&source.default_branch).await?;
        }
        // Reuse an existing draft even when resuming in landing mode.
        forge
            .open_release_review(request, !land || !mode.prepares())
            .await?
    };
    ensure!(
        review.head_sha == head,
        "review head differs from the signed topic"
    );
    progress.receipt.review = Some(review.clone());
    progress.save()?;
    let mut row = json!({"status":"review","url":review.url,"base":source.default_branch,"base_sha":base_sha,"branch":branch,"head":head,"draft":draft});
    if matches!(mode, Mode::Bump { draft: true }) {
        if draft {
            row["status"] = json!("draft");
        } else {
            row["error"] = json!("the existing review is already ready");
        }
        return Ok(row);
    }
    let draft = if land && draft && mode.prepares() {
        read_with_backoff(|| forge.verify_protection(&source.default_branch))
            .await
            .context("recheck protection before marking the saved review ready")?;
        forge.mark_ready(&review).await?;
        row["draft"] = json!(false);
        false
    } else {
        draft
    };
    let check = if already_merged {
        Ok(None)
    } else {
        checks(
            forge,
            &review,
            &source.default_branch,
            tag,
            progress.upstream.check_wait,
        )
        .await
    };
    match check {
        Err(err) => {
            row["error"] = json!(format!("required checks for {head}: {err:#}"));
            if mode.prepares() {
                if let Ok(report) =
                    bump::preflight_report(dir, &head, progress.upstream.preflight).await
                {
                    row["pointer_delta"] = report["live_documents"].clone();
                }
            }
            return Ok(row);
        }
        Ok(Some(hold)) => {
            row["status"] = json!("held");
            row["error"] = hold["reason"].clone();
            row["hold"] = hold;
            return Ok(row);
        }
        Ok(None) => (),
    }
    row["checks"] = json!("passed");
    if land {
        if draft {
            row["error"] = json!("mark the draft ready through the authoritative review");
        } else {
            forge.verify_protection(&source.default_branch).await?;
            let was_verified = progress.receipt.verified;
            match landed(
                dir,
                targets,
                forge,
                &review,
                &source.default_branch,
                progress,
            )
            .await
            {
                Ok(delivery) => {
                    row["delivery"] = delivery;
                    if was_verified {
                        row["status"] = json!("already_current");
                    }
                    // ENG-1497: the merge is delivered but its cd run is
                    // still executing — pending, not failed.
                    if row["delivery"]["deployment_pending"] == json!(true) {
                        row["status"] = json!("pending");
                    }
                }
                Err(err) => row["error"] = json!(format!("{err:#}")),
            }
        }
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn a_mirror_that_matches_another_head_does_not_verify_delivery() -> Result<()> {
        let site = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&site.uri()).await;
        let workspace = tempfile::tempdir()?;
        std::fs::write(
            workspace.path().join("navigator.yaml"),
            format!(
                "version: 26.12.24\nproject:\n  name: sample\n  host: {}\n",
                site.uri()
            ),
        )
        .unwrap();
        let firm = uuid::Uuid::from_u128(1);
        let sha = "a".repeat(40);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "projects":[{"code":"sample","result":{
                    "status":"equal","forgejo_main":sha,"github_main":sha
                }}]
            })))
            .expect(1)
            .mount(&site)
            .await;
        let evidence = mirror_evidence(workspace.path(), "sample", Some(firm)).await?;
        assert!(verify_mirror_head(&evidence, &"b".repeat(40)).is_err());
        verify_mirror_head(&evidence, &sha)?;
        assert_eq!(evidence["forgejo_main"], sha);
        Ok(())
    }

    pub(super) async fn enroll_mirror(project: &bump::tests::Pinned) -> String {
        let firm = uuid::Uuid::from_u128(8);
        let id = uuid::Uuid::from_u128(1);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "code":"matter","status":"open","firm_id":firm,"brand":"neon",
                "repository_remotes":{"origin":project.forge.remote(),"github_unavailable":true}
            })))
            .with_priority(1)
            .mount(&project.site)
            .await;
        format!("/app/api/firms/{firm}/forgejo-parity")
    }

    pub(super) fn matching_mirror(head: &str) -> Value {
        json!({"projects":[{"code":"matter","result":{
            "status":"equal","forgejo_main":head,"github_main":head
        }}]})
    }

    #[tokio::test]
    async fn mirror_failure_and_local_changes_both_remain_visible_after_merge() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::mirror_failure_and_local_changes_both_remain_visible_after_merge"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        let mirror = enroll_mirror(&project).await;
        let revision = Arc::new(Mutex::new(project.forge.main()));
        let observed = revision.clone();
        Mock::given(method("GET"))
            .and(path(mirror))
            .respond_with(move |_: &wiremock::Request| {
                ResponseTemplate::new(200).set_body_json(matching_mirror(&observed.lock().unwrap()))
            })
            .mount(&project.site)
            .await;
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = loopback();
        let mode = Mode::Bump { draft: false };
        let draft = project.root.join("uncommitted.md");
        std::fs::write(&draft, "Synthetic draft\n")?;

        let row = review_checkout(&project.root, tag, mode, &ledger).await?;
        let merge = project.forge.main();
        assert_eq!(row["delivery"]["merge"], merge, "{row}");
        let error = row["error"].as_str().context("missing delivery error")?;
        assert!(error.contains("enrolled mirror has not verified"), "{row}");
        assert!(error.contains("local changes were preserved"), "{row}");
        assert_eq!(std::fs::read_to_string(&draft)?, "Synthetic draft\n");

        *revision.lock().unwrap() = merge.clone();
        std::fs::remove_file(draft)?;
        let resumed = review_checkout(&project.root, tag, mode, &ledger).await?;
        assert_eq!(resumed["mirror"]["github_main"], merge, "{resumed}");
        assert!(resumed["error"].is_null(), "{resumed}");
        assert_eq!(project.forge.titles().len(), 1);
        Ok(())
    }

    #[test]
    fn release_destination_checks_direct_urls_and_rejects_rewrites() -> Result<()> {
        let dir = tempfile::tempdir()?;
        git_text(dir.path(), &["init", "--quiet"])?;
        let url = "https://release-destination.example.invalid/owner/project";
        verify_git_destinations(dir.path(), url)?;

        let prefix = "https://release-destination.example.invalid/";
        let fetch_rule = "url.https://other.example.invalid/.insteadOf";
        git_text(dir.path(), &["config", "--local", fetch_rule, prefix])?;
        assert!(verify_git_destinations(dir.path(), url).is_err());
        git_text(dir.path(), &["config", "--local", "--unset", fetch_rule])?;

        let push_rule = "url.https://other.example.invalid/.pushInsteadOf";
        git_text(dir.path(), &["config", "--local", push_rule, prefix])?;
        assert!(verify_git_destinations(dir.path(), url).is_err());

        let longer_prefix = "https://release-destination.example.invalid/owner/";
        let preserving_rule = format!("url.{longer_prefix}.pushInsteadOf");
        git_text(
            dir.path(),
            &["config", "--local", &preserving_rule, longer_prefix],
        )
        .unwrap();
        verify_git_destinations(dir.path(), url)?;

        git_text(
            dir.path(),
            &["config", "--local", "--add", push_rule, longer_prefix],
        )
        .unwrap();
        assert!(verify_git_destinations(dir.path(), url).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_forgejo_audience_mismatch_holds_the_review() -> Result<()> {
        use wiremock::matchers::body_json;
        let server = MockServer::start().await;
        let base = server.uri();
        for (response, expected) in [(409, false), (204, true)] {
            Mock::given(method("POST"))
                .and(path("/auth/ci/forgejo/audience"))
                .and(body_json(json!({"audience":base})))
                .respond_with(ResponseTemplate::new(response))
                .expect(1)
                .mount(&server)
                .await;
            let result = probe_forgejo_audience(&base).await;
            if expected {
                result?;
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("does not match") && error.contains(&base));
            }
            server.verify().await;
            server.reset().await;
        }
        Ok(())
    }

    /// A signed topic that drops the host its checkout names is held for the
    /// Forgejo audience, and its topic is never published.
    #[tokio::test]
    async fn a_topic_that_drops_the_checkout_host_is_held_unpublished() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("checkout");
        let origin = temp.path().join("origin.git");
        signed_topic(temp.path(), &dir, &origin)?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '1.0.0'\nproject: sample\nhost: www.neonlaw.com\n",
        )
        .unwrap();
        let origin = origin.to_str().unwrap();
        let targets = Targets {
            primary: origin.into(),
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source("example/sample", false, true, true),
            Mode::Prepared { land: false },
            &mut Progress::default(),
        )
        .await?;
        assert_eq!(row["status"], "held");
        assert_eq!(row["reason"], "Forgejo Actions audience");
        assert!(row["error"]
            .as_str()
            .is_some_and(|error| error.contains("missing signed Project host")));
        assert!(remote_ref(&dir, origin, "refs/heads/release/2.0.0")
            .await?
            .is_none());
        assert!(server.received_requests().await.unwrap().is_empty());
        Ok(())
    }

    /// ENG-1416 (A1): a fleet repository with an empty source reports a
    /// distinct attention row carrying the exact resume command.
    #[tokio::test]
    async fn an_empty_repository_names_its_scaffold_resume_command() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("sample");
        let reference = root.path().join("reference.git");
        git_text(
            root.path(),
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                reference.to_str().unwrap(),
            ],
        )
        .unwrap();
        git_text(
            root.path(),
            &["init", "--quiet", "-b", "main", dir.to_str().unwrap()],
        )
        .unwrap();
        let targets = Targets {
            primary: reference.display().to_string(),
        };
        let source = Source {
            archived: false,
            default_branch: "main".to_string(),
            full_name: "firm/sample".to_string(),
            private: true,
            permissions: None,
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let mut progress = Progress::default();
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source,
            Mode::Bump { draft: true },
            &mut progress,
        )
        .await?;
        assert_eq!(row["status"], "needs scaffold resume");
        assert_eq!(row["reason"], "no tracked files on any branch");
        assert_eq!(row["resume"], "navigator project scaffold --resume sample");
        Ok(())
    }

    fn signed_topic(root: &Path, dir: &Path, origin: &Path) -> Result<String> {
        let key = root.join("key");
        let key_path = key.to_str().unwrap();
        ensure!(std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f", key_path])
            .status()?
            .success());
        let signers = root.join("signers");
        std::fs::write(
            &signers,
            format!(
                "test@example.com {}",
                std::fs::read_to_string(key.with_extension("pub"))?
            ),
        )
        .unwrap();
        git_text(
            root,
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
        )
        .unwrap();
        git_text(root, &["init", "-b", "main", dir.to_str().unwrap()])?;
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("user.signingkey", key_path),
            ("gpg.ssh.allowedSignersFile", signers.to_str().unwrap()),
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "true"),
        ] {
            git_text(dir, &["config", name, value])?;
        }
        git_text(dir, &["remote", "add", "origin", origin.to_str().unwrap()])?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '1.0.0'\nproject: sample\n",
        )
        .unwrap();
        git_text(dir, &["add", "navigator.yaml"])?;
        git_text(dir, &["commit", "-m", "Base"])?;
        git_text(dir, &["push", "origin", "main"])?;
        git_text(dir, &["switch", "-c", "release/2.0.0"])?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '2.0.0'\nproject: sample\n",
        )
        .unwrap();
        git_text(dir, &["commit", "-am", "Release"])?;
        let head = git_text(dir, &["rev-parse", "HEAD"])?;
        git_text(dir, &["switch", "main"])?;
        std::fs::write(dir.join("unrelated"), "keep staged")?;
        git_text(dir, &["add", "unrelated"])?;
        Ok(head)
    }

    /// ENG-1497 fixture: what a squash merge leaves behind — the release
    /// topic pushed to the origin and a fresh commit on `main` carrying the
    /// topic's tree. Returns the merge commit.
    fn squash_merged_main(dir: &Path, origin: &str) -> Result<String> {
        git_text(
            dir,
            &[
                "push",
                "--quiet",
                origin,
                "release/2.0.0:refs/heads/release/2.0.0",
            ],
        )
        .unwrap();
        let tree = git_text(dir, &["rev-parse", "release/2.0.0^{tree}"])?;
        let main = git_text(dir, &["rev-parse", "origin/main"])?;
        let merge = git_text(
            dir,
            &[
                "commit-tree",
                &tree,
                "-p",
                &main,
                "-m",
                "Update Navigator to 2.0.0",
            ],
        )
        .unwrap();
        git_text(
            dir,
            &[
                "push",
                "--quiet",
                origin,
                &format!("{merge}:refs/heads/main"),
            ],
        )
        .unwrap();
        Ok(merge)
    }

    async fn get_json(server: &MockServer, route: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn mock_review(server: &MockServer, prefix: &str, head: &str, fail_once: bool) {
        let repo = format!("{prefix}/repos/example/sample");
        let pulls = format!("{repo}/pulls");
        get_json(
            server,
            &repo,
            json!({
                "archived":false, "default_branch":"main", "full_name":"example/sample",
                "private":true, "permissions":{"push":true},
                "allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":false,
                "allow_rebase_explicit":false,"allow_fast_forward_only_merge":false
            }),
        )
        .await;
        let opened = Arc::new(Mutex::new(Vec::<Value>::new()));
        let existing = opened.clone();
        Mock::given(method("GET"))
            .and(path(&pulls))
            .respond_with(move |_: &wiremock::Request| {
                ResponseTemplate::new(200).set_body_json(&*existing.lock().unwrap())
            })
            .mount(server)
            .await;
        if fail_once {
            Mock::given(method("POST"))
                .and(path(&pulls))
                .respond_with(ResponseTemplate::new(503))
                .up_to_n_times(1)
                .expect(1)
                .mount(server)
                .await;
        }
        let pull = json!({
            "number":1,"html_url":"https://forge.example.test/pull/1",
            "head":{"sha":head,"ref":"release/2.0.0","repo":{"full_name":"example/sample"}},
            "base":{"sha":"base","ref":"main"},"draft":true,"merged":false,"mergeable":false
        });
        get_json(server, &format!("{pulls}/1"), pull.clone()).await;
        get_json(server, &format!("{repo}/branch_protections/main"),json!({
            "enable_status_check":true,"status_check_contexts":[model::forgejo_governance::REQUIRED_CHECK_CONTEXT],
            "require_signed_commits":true,"apply_to_admins":true,"enable_push":false,"enable_push_whitelist":false
        })).await;
        get_json(server,&format!("{repo}/commits/{head}/status"),json!({
            "sha":head,"statuses":[{"id":1,"context":model::forgejo_governance::REQUIRED_CHECK_CONTEXT,"status":"success"}]
        })).await;
        Mock::given(method("POST"))
            .and(path(&pulls))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = request.body_json().unwrap();
                let mut response = pull.clone();
                response["head"]["ref"] = body["head"].clone();
                response["base"]["ref"] = body["base"].clone();
                response["draft"] = json!(body["title"].as_str().unwrap().starts_with("WIP: "));
                opened.lock().unwrap().push(response.clone());
                ResponseTemplate::new(201).set_body_json(response)
            })
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn missing_required_check_leaves_the_review_and_topic_unpublished() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        let dir = repo.join("checkout");
        let origin = repo.join("origin.git");
        signed_topic(repo, &dir, &origin)?;
        let origin = origin.to_str().unwrap();
        let targets = Targets {
            primary: origin.into(),
        };
        let server = MockServer::start().await;
        get_json(
            &server,
            "/api/v1/repos/example/sample/branch_protections/main",
            json!({"enable_status_check":false,"require_signed_commits":true,"apply_to_admins":true,
                "enable_push":false,"enable_push_whitelist":false}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/repos/example/sample/pulls"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let source = serde_json::from_value(json!({
            "archived":false,"default_branch":"main","full_name":"example/sample",
            "private":true,"permissions":{"push":true}
        }))
        .unwrap();
        let error = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source,
            Mode::Bump { draft: false },
            &mut Progress::default(),
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("does not require gate"));
        assert!(remote_ref(&dir, origin, "refs/heads/release/2.0.0")
            .await?
            .is_none());
        server.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_saved_draft_stays_draft_if_the_required_check_disappears_on_resume() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("checkout");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let primary = origin.to_str().unwrap();
        let targets = Targets {
            primary: primary.into(),
        };
        let server = MockServer::start().await;
        let rules = "/api/v1/repos/example/sample/branch_protections/main";
        let retained = json!({"enable_status_check":false,"require_signed_commits":true,
            "apply_to_admins":true,"enable_push":false,"enable_push_whitelist":false});
        let mut initial = retained.clone();
        initial["enable_status_check"] = json!(true);
        initial["status_check_contexts"] =
            json!([model::forgejo_governance::REQUIRED_CHECK_CONTEXT]);
        Mock::given(method("GET"))
            .and(path(rules))
            .respond_with(ResponseTemplate::new(200).set_body_json(initial))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(rules))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        get_json(&server, rules, retained).await;
        get_json(
            &server,
            "/api/v1/repos/example/sample",
            json!({"allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":false,
                "allow_rebase_explicit":false,"allow_fast_forward_only_merge":false}),
        )
        .await;
        get_json(
            &server,
            "/api/v1/repos/example/sample/pulls/1",
            json!({
                "number":1,"html_url":"https://forge.example.test/pull/1","draft":true,
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":"main"},
                "merged":false,"mergeable":false,"title":"WIP: Navigator 2.0.0"
            }),
        )
        .await;

        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let mut progress = Progress::default();
        progress.receipt.head = Some(head.clone());
        progress.receipt.review = Some(ReviewRef {
            number: 1,
            url: "https://forge.example.test/pull/1".into(),
            head_sha: head,
        });
        let error = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source("example/sample", false, true, true),
            Mode::Bump { draft: false },
            &mut progress,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("does not require gate"),
            "{error:#}"
        );
        assert_eq!(progress.receipt.review.unwrap().number, 1);
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == reqwest::Method::GET));
        server.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_requires_affirmative_identity_privacy_and_write_access() -> Result<()> {
        for (name, private, push) in [
            ("other/sample", true, Some(true)),
            ("example/sample", false, Some(true)),
            ("example/sample", true, None),
            ("example/sample", true, Some(false)),
        ] {
            let server = MockServer::start().await;
            let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
            get_json(
                &server,
                "/api/v1/repos/example/sample",
                json!({
                    "archived":false,"default_branch":"main","full_name":name,"private":private,
                    "permissions":push.map(|allowed| json!({"push":allowed}))
                }),
            )
            .await;
            assert!(forge
                .source()
                .await
                .and_then(|source| source.writable())
                .is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_landing_requires_deployment_and_both_main_revisions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let merge = git_text(&dir, &["rev-parse", "main"])?;
        let review = ReviewRef {
            number: 1,
            head_sha: head.clone(),
            url: "https://example.test/pull/1".into(),
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let repo = "/api/v1/repos/example/sample";
        get_json(&server, &format!("{repo}/pulls/1"),json!({
            "number":1,"html_url":review.url,"head":{"sha":head,"ref":"release/2.0.0"},
            "base":{"sha":merge,"ref":"main"},"draft":false,"merged":true,"merge_commit_sha":merge,"mergeable":false
        })).await;
        let run = |status| {
            json!({"workflow_runs":[{"id":1,"index_in_repo":1,
            "commit_sha":merge,"workflow_id":"cd.yml","event":"push","html_url":"https://example.test/runs/1","status":status}]})
        };
        Mock::given(method("GET"))
            .and(path(format!("{repo}/actions/runs")))
            .respond_with(ResponseTemplate::new(200).set_body_json(run("failure")))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        get_json(&server, &format!("{repo}/actions/runs"), run("success")).await;
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let mut progress = Progress::default();
        assert!(
            landed(&dir, &targets, &forge, &review, "main", &mut progress)
                .await
                .unwrap_err()
                .to_string()
                .contains("did not succeed")
        );
        assert_eq!(
            progress.receipt.deployments[0].conclusion.as_deref(),
            Some("failure")
        );
        let delivery = landed(&dir, &targets, &forge, &review, "main", &mut progress).await?;
        assert_eq!(delivery["main"], merge);
        assert_eq!(delivery["deployment"]["commit"], merge);
        Ok(())
    }

    /// ENG-1497: a cd run still executing when the poll budget runs out is
    /// pending, not failed — the receipt stays unverified, and a later
    /// resume verifies the concluded run.
    #[tokio::test]
    async fn an_in_progress_deployment_run_is_pending_not_failed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let merge = squash_merged_main(&dir, origin.to_str().unwrap())?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let review = ReviewRef {
            number: 1,
            head_sha: head.clone(),
            url: "https://example.test/pull/1".into(),
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let repo = "/api/v1/repos/example/sample";
        let pull = json!({
            "number":1,"html_url":review.url,"head":{"sha":head,"ref":"release/2.0.0"},
            "base":{"sha":"base","ref":"main"},"draft":false,"merged":true,
            "merge_commit_sha":merge,"mergeable":false
        });
        let run = |status: &str| {
            json!({"workflow_runs":[{"id":1,"index_in_repo":1,
            "commit_sha":merge,"workflow_id":"cd.yml","event":"push","html_url":"https://example.test/runs/1","status":status}]})
        };
        get_json(&server, &format!("{repo}/pulls/1"), pull).await;
        get_json(&server, &format!("{repo}/actions/runs"), run("running")).await;
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let mut progress = Progress::default();
        progress.upstream.deployment_wait = Duration::from_millis(300);
        let delivery = landed(&dir, &targets, &forge, &review, "main", &mut progress).await?;
        assert_eq!(delivery["main"], merge);
        assert_eq!(delivery["deployment_pending"], json!(true));
        assert!(!progress.receipt.verified);
        assert_eq!(
            progress.receipt.deployments.last().unwrap().conclusion,
            None
        );
        // The cd run concludes; the same receipt resumes to a verified
        // delivery.
        server.reset().await;
        get_json(
            &server,
            &format!("{repo}/pulls/1"),
            json!({
                "number":1,"html_url":review.url,"head":{"sha":head,"ref":"release/2.0.0"},
                "base":{"sha":"base","ref":"main"},"draft":false,"merged":true,
                "merge_commit_sha":merge,"mergeable":false
            }),
        )
        .await;
        get_json(&server, &format!("{repo}/actions/runs"), run("success")).await;
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let delivery = landed(&dir, &targets, &forge, &review, "main", &mut progress).await?;
        assert_eq!(delivery["deployment_pending"], json!(false));
        assert!(progress.receipt.verified);
        assert_eq!(
            progress
                .receipt
                .deployments
                .last()
                .unwrap()
                .conclusion
                .as_deref(),
            Some("success")
        );
        Ok(())
    }

    /// ENG-1418: a closed Project is skipped by name with its reason, and an
    /// open one and one that declares `no_live_row` proceed. Unavailable
    /// live status holds the next review.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_closed_project_is_skipped_with_its_reason() {
        use crate::projects::test_login::site;
        let (server, _login) = site(json!([
            {"id": uuid::Uuid::new_v4(), "code": "closed-matter", "status": "closed"},
            {"id": uuid::Uuid::new_v4(), "code": "archived-matter", "status": "archived"},
            {"id": uuid::Uuid::new_v4(), "code": "open-matter", "status": "open"},
            {"id": uuid::Uuid::new_v4(), "code": "declared-matter", "status": "closed"},
        ]))
        .await;
        let host = server.uri();
        let workspace = tempfile::tempdir().unwrap();
        let checkout = |code: &str, extra: &str| {
            let dir = workspace.path().join(code);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("navigator.yaml"),
                format!("project:\n  host: {host}\n  name: {code}\n{extra}"),
            )
            .unwrap();
            dir
        };
        let closed = checkout("closed-matter", "");
        let archived = checkout("archived-matter", "");
        let open = checkout("open-matter", "");
        let declared = checkout("declared-matter", "no_live_row: the matter closed\n");
        let unknown = checkout("unlisted-matter", "");
        let mut live = BTreeMap::new();
        for dir in [&closed, &archived] {
            let reason = skip_reason(dir, &mut live).await.unwrap().unwrap();
            assert!(reason.contains("no_live_row"), "{reason}");
            assert!(reason.contains("skipped"), "{reason}");
        }
        assert!(skip_reason(&closed, &mut live)
            .await
            .unwrap()
            .unwrap()
            .contains("closed"));
        assert!(skip_reason(&archived, &mut live)
            .await
            .unwrap()
            .unwrap()
            .contains("archived"));
        for dir in [&open, &declared] {
            assert_eq!(skip_reason(dir, &mut live).await.unwrap(), None);
        }
        assert!(skip_reason(&unknown, &mut live).await.is_err());
        assert_eq!(live.len(), 1, "the host's list is read once per run");

        let signed_out = tempfile::tempdir().unwrap();
        let elsewhere = signed_out.path().join("closed-matter");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(
            elsewhere.join("navigator.yaml"),
            "project:\n  host: other.example.test\n  name: closed-matter\n",
        )
        .unwrap();
        assert!(skip_reason(&elsewhere, &mut BTreeMap::new()).await.is_err());
    }

    #[tokio::test]
    async fn stale_or_inaccessible_checks_cannot_confirm_a_release() -> Result<()> {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let review = ReviewRef {
            number: 1,
            head_sha: "head".into(),
            url: "https://example.test/pull/1".into(),
        };
        let repo = "/api/v1/repos/example/sample";
        Mock::given(method("GET")).and(path(format!("{repo}/pulls/1"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "number":1,"html_url":review.url,"head":{"sha":"head","ref":"topic"},"base":{"sha":"main","ref":"main"},"draft":true,"merged":false,"mergeable":false
        }))).mount(&server).await;
        Mock::given(method("GET")).and(path(format!("{repo}/commits/head/status"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sha":"stale","statuses":[{"context":model::forgejo_governance::REQUIRED_CHECK_CONTEXT,"status":"success"}]
        }))).up_to_n_times(1).expect(1).mount(&server).await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/commits/head/status")))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        assert!(checks(
            &forge,
            &review,
            "main",
            "26.12.2",
            Upstream::default().check_wait
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("another commit"));
        assert!(checks(
            &forge,
            &review,
            "main",
            "26.12.2",
            Upstream::default().check_wait
        )
        .await
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_signed_topic_resumes_after_an_interruption() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let before = git_text(&dir, &["diff", "--cached"])?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        mock_review(&server, "/api/v1", &head, true).await;
        let source = forge.source().await?;
        source.writable()?;
        let mut progress = Progress::default();
        let mut attempts = Vec::new();
        for _ in 0..3 {
            attempts.push(
                review(
                    &dir,
                    "2.0.0",
                    &targets,
                    &forge,
                    &source,
                    Mode::Prepared { land: false },
                    &mut progress,
                )
                .await,
            );
        }
        // The first attempt fails after the topic push; the resumes agree.
        let [failed, first, second] = <[_; 3]>::try_from(attempts).unwrap();
        assert!(failed.is_err());
        let (first, second) = (first?, second?);
        assert_eq!(first, second);
        assert_eq!(second["draft"], true);
        assert_eq!(second["head"], head);
        assert_eq!(second["checks"], "passed");
        assert_eq!(git_text(&dir, &["diff", "--cached"])?, before);
        assert_eq!(git_text(&dir, &["branch", "--show-current"])?, "main");
        assert_eq!(
            git_text(&origin, &["rev-parse", "refs/heads/release/2.0.0"])?,
            head
        );
        Ok(())
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // The interruptions and later readbacks use the same fixture.
    async fn interrupted_fleet_resumes_each_protected_review_and_exact_deployment() -> Result<()> {
        let fleet = tempfile::tempdir()?;
        let scope = json!({"projects": ["sample-one", "sample-two", "sample-three"]});
        for name in ["sample-one", "sample-two", "sample-three"] {
            let repo = fleet.path().join(name);
            std::fs::create_dir(&repo)?;
            let dir = repo.join("checkout");
            let origin = repo.join("origin.git");
            let signed_head = signed_topic(&repo, &dir, &origin)?;
            let primary = origin.to_str().unwrap().to_owned();
            let targets = Targets {
                primary: primary.clone(),
            };
            let server = MockServer::start().await;
            mock_review(&server, "/api/v1", &signed_head, false).await;
            let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
            let source = forge.source().await?;
            let tag = "2.0.0";
            let purged = {
                let mut ledger = Ledger::open(fleet.path(), tag)?;
                ledger.bind_scope("synthetic-rollout", &scope)?;
                ledger.start_scratch()?;
                let mut progress = ledger.repository(&primary)?;
                let row = review(
                    &dir,
                    tag,
                    &targets,
                    &forge,
                    &source,
                    Mode::Prepared { land: false },
                    &mut progress,
                )
                .await?;
                assert_eq!(row["checks"], "passed");
                assert_eq!(row["draft"], true);
                let scratch = progress.scratch.context("release scratch path")?;
                std::fs::write(scratch.join("discarded"), "synthetic artifact")?;
                std::fs::remove_dir_all(&scratch)?;
                scratch
            };
            assert!(!purged.exists());
            // The protected review becomes ready and merges during the interruption.
            git_text(&dir, &["switch", "-c", "synthetic-merge"])?;
            git_text(&dir, &["reset", "--", "unrelated"])?;
            git_text(&dir, &["merge", "--squash", "release/2.0.0"])?;
            git_text(&dir, &["commit", "-m", "Merge signed release review"])?;
            let merge = git_text(&dir, &["rev-parse", "HEAD"])?;
            assert_ne!(merge, signed_head);
            git_text(&dir, &["push", &primary, "HEAD:main"])?;
            let api = "/api/v1/repos/example/sample";
            Mock::given(method("GET"))
                .and(path(format!("{api}/pulls/1")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "number":1,"html_url":"https://forge.example.test/pull/1",
                    "head":{"sha":signed_head,"ref":"release/2.0.0"},
                    "base":{"sha":merge,"ref":"main"},
                    "draft":false,"merged":true,"merge_commit_sha":merge,"mergeable":true
                })))
                .with_priority(1)
                .mount(&server)
                .await;
            get_json(
                &server,
                &format!("{api}/actions/tasks"),
                json!({"workflow_runs":[]}),
            )
            .await;
            let run = |status| {
                json!({"workflow_runs":[{
                    "id":7,"index_in_repo":7,"commit_sha":merge,"workflow_id":"cd.yml","event":"push",
                    "html_url":"https://forge.example.test/runs/7","status":status
                }]})
            };
            get_json(&server, &format!("{api}/actions/runs"), run("running")).await;
            {
                let mut ledger = Ledger::open(fleet.path(), tag)?;
                ledger.bind_scope("synthetic-rollout", &scope)?;
                ledger.start_scratch()?;
                let mut progress = ledger.repository(&primary)?;
                assert_eq!(progress.receipt.review.as_ref().unwrap().number, 1);
                assert_ne!(progress.scratch.as_deref(), Some(purged.as_path()));
                let watch = review(
                    &dir,
                    tag,
                    &targets,
                    &forge,
                    &source,
                    Mode::Prepared { land: true },
                    &mut progress,
                );
                let observed = async {
                    while ledger.repository(&primary)?.receipt.deployments.is_empty() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Ok::<_, anyhow::Error>(())
                };
                tokio::select! {
                    result = watch => panic!("deployment should still be running: {result:?}"),
                    result = tokio::time::timeout(Duration::from_secs(5), observed) => result??,
                }
            }
            Mock::given(method("GET"))
                .and(path(format!("{api}/actions/runs")))
                .respond_with(ResponseTemplate::new(502))
                .with_priority(1)
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
            let mut runs = run("success");
            let mut unrelated = runs["workflow_runs"][0].clone();
            unrelated["id"] = json!(8);
            unrelated["index_in_repo"] = json!(8);
            unrelated["status"] = json!("failure");
            unrelated["html_url"] = json!("https://forge.example.test/runs/8");
            runs["workflow_runs"]
                .as_array_mut()
                .unwrap()
                .push(unrelated);
            Mock::given(method("GET"))
                .and(path(format!("{api}/actions/runs")))
                .respond_with(ResponseTemplate::new(200).set_body_json(runs))
                .with_priority(2)
                .mount(&server)
                .await;
            let mut ledger = Ledger::open(fleet.path(), tag)?;
            ledger.bind_scope("synthetic-rollout", &scope)?;
            ledger.start_scratch()?;
            let mut progress = ledger.repository(&primary)?;
            let final_scratch = progress.scratch.clone().context("release scratch path")?;
            assert_eq!(progress.receipt.merge.as_deref(), Some(merge.as_str()));
            assert_eq!(progress.receipt.deployments[0].conclusion, None);
            assert_eq!(progress.receipt.head.as_deref(), Some(signed_head.as_str()));
            let row = review(
                &dir,
                tag,
                &targets,
                &forge,
                &source,
                Mode::Prepared { land: true },
                &mut progress,
            )
            .await?;
            assert_eq!(
                row["delivery"]["deployment"]["url"],
                "https://forge.example.test/runs/7"
            );
            assert_eq!(row["delivery"]["deployment"]["commit"], merge);
            assert_eq!(progress.receipt.deployments.len(), 1);
            let mut saved = ledger.repository(&primary)?;
            let repeated = review(
                &dir,
                tag,
                &targets,
                &forge,
                &source,
                Mode::Prepared { land: true },
                &mut saved,
            )
            .await?;
            assert_eq!(repeated["status"], "already_current");
            server.verify().await;
            drop(ledger);
            assert!(!final_scratch.exists());
            assert!(!dir.join(".fleet-2.0.0.local").exists());
            let persisted = Ledger::open(fleet.path(), tag)?;
            persisted.bind_scope("synthetic-rollout", &scope)?;
            assert!(persisted.repository(&primary)?.receipt.verified);
        }
        Ok(())
    }

    fn source(full_name: &str, archived: bool, private: bool, push: bool) -> Source {
        Source {
            archived,
            default_branch: "main".into(),
            full_name: full_name.into(),
            private,
            permissions: Some(Permissions { push }),
        }
    }

    #[test]
    fn source_identity_must_match_the_repository_and_the_project_code() {
        let archived = source("Example/Sample", true, true, true);
        archived
            .verify("example/sample")
            .expect("case-insensitive identity");
        let error = archived.verify("example/other").unwrap_err();
        assert!(error
            .to_string()
            .contains("forge repository identity differs"));
        archived.matches_project("sample").expect("project code");
        let error = archived.matches_project("other").unwrap_err();
        assert!(error
            .to_string()
            .contains("differs from the recorded Project code"));
        let error = source("sample", false, true, true)
            .matches_project("sample")
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("differs from the recorded Project code"));
        let error = archived.writable().unwrap_err();
        assert!(error.to_string().contains("write access is unconfirmed"));
        let error = source("example/sample", false, false, true)
            .writable()
            .unwrap_err();
        assert!(error.to_string().contains("must be private"));
    }

    fn git_identity(dir: &Path) -> Result<()> {
        let email = format!("{}@{}", "fixture", "example.test");
        git_text(dir, &["config", "user.email", &email])?;
        git_text(dir, &["config", "user.name", "Fixture"])?;
        git_text(dir, &["config", "commit.gpgsign", "false"])?;
        Ok(())
    }

    #[test]
    fn pin_at_requires_the_commit_manifest_to_name_a_release() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        git_text(dir, &["init", "-b", "main"])?;
        git_identity(dir)?;
        std::fs::write(dir.join("navigator.yaml"), "project: sample\n")?;
        git_text(dir, &["add", "navigator.yaml"])?;
        git_text(dir, &["commit", "-m", "unpinned"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        let error = pin_at(dir, &sha).unwrap_err();
        assert!(error.to_string().contains("must name a release"));
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '1.0.0'\nproject: sample\n",
        )
        .unwrap();
        git_text(dir, &["commit", "-am", "pinned"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        assert_eq!(pin_at(dir, &sha)?, "1.0.0");
        Ok(())
    }

    #[tokio::test]
    async fn proposal_refuses_a_divergent_topic_and_fetches_a_missing_local_one() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let unread = Targets {
            primary: String::new(),
        };
        let error = proposal(temp.path(), &unread, "refs/heads/release/2.0.0")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("could not inspect"), "{error:#}");
        let dir = temp.path().join("checkout");
        let origin = temp.path().join("origin.git");
        git_text(
            temp.path(),
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
        )
        .unwrap();
        git_text(temp.path(), &["init", "-b", "main", dir.to_str().unwrap()])?;
        git_identity(&dir)?;
        std::fs::write(dir.join("note"), "base\n")?;
        git_text(&dir, &["add", "note"])?;
        git_text(&dir, &["commit", "-m", "base"])?;
        git_text(&dir, &["remote", "add", "origin", origin.to_str().unwrap()])?;
        git_text(&dir, &["push", "origin", "main"])?;
        git_text(&dir, &["switch", "-c", "release/1.0.0"])?;
        std::fs::write(dir.join("note"), "topic\n")?;
        git_text(&dir, &["commit", "-am", "topic"])?;
        let head = git_text(&dir, &["rev-parse", "HEAD"])?;
        git_text(&dir, &["push", "origin", "release/1.0.0"])?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let topic = "refs/heads/release/1.0.0";
        assert_eq!(
            proposal(&dir, &targets, topic).await?.as_deref(),
            Some(head.as_str())
        );
        git_text(&dir, &["commit", "--allow-empty", "-m", "diverge"])?;
        git_text(&dir, &["push", "--force", "origin", "HEAD:release/1.0.0"])?;
        git_text(&dir, &["reset", "--hard", &head])?;
        let error = proposal(&dir, &targets, topic).await.unwrap_err();
        assert!(error.to_string().contains("divergent release topic"));
        git_text(&dir, &["switch", "main"])?;
        git_text(&dir, &["update-ref", "-d", topic])?;
        git_text(
            &dir,
            &["push", "--force", "origin", &format!("{head}:{topic}")],
        )
        .unwrap();
        assert_eq!(
            proposal(&dir, &targets, topic).await?.as_deref(),
            Some(head.as_str())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_fleet_run_refuses_an_unusable_staging_project_before_any_review() -> Result<()> {
        let _login = crate::projects::test_login::signed_in("https://www.neonlaw.com").await;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let outside = tempfile::tempdir()?;
        let staging = outside.path().join("canary");
        std::fs::create_dir(&staging)?;
        let refusal = |result: Result<bool>| result.unwrap_err().to_string();
        assert!(refusal(run(&root, "bad", false, &staging, true).await).contains("release version"));
        assert!(refusal(run(&root, "2.0.0", false, &root, true).await)
            .contains("separate staging Project"));
        assert!(refusal(run(&root, "2.0.0", false, &staging, true).await)
            .contains("needs navigator.yaml"));
        std::fs::write(
            staging.join("navigator.yaml"),
            "project:\n  host: https://firm.example.test\n  name: canary\n",
        )
        .unwrap();
        assert!(refusal(run(&root, "2.0.0", false, &staging, true).await)
            .contains("staging deployment"));
        std::fs::write(
            staging.join("navigator.yaml"),
            "project:\n  host: www.neonlaw.com\n  name: canary\n",
        )
        .unwrap();
        assert!(run(&root, "2.0.0", false, &staging, true).await?);
        let review = crate::commands::ReleaseCmd::Review {
            tag: "2.0.0".into(),
            land: false,
            staging_project: staging.clone(),
            dry_run: true,
        };
        let workspace =
            crate::test_paths::Override::new(&crate::test_paths::WORKSPACE, root.clone());
        assert_eq!(
            crate::commands::run_release(review).await,
            std::process::ExitCode::SUCCESS
        );
        drop(workspace);
        let file = root.join("file");
        std::fs::write(&file, "")?;
        assert!(
            refusal(run(&file, "2.0.0", false, &staging, true).await).contains("not a directory")
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_a_staging_topic_probes_the_forgejo_audience() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        git_identity_free_repo(dir)?;
        let commit = |manifest: &str| -> Result<String> {
            std::fs::write(dir.join("navigator.yaml"), manifest)?;
            git_text(dir, &["add", "navigator.yaml"])?;
            git_text(dir, &["commit", "-qm", "manifest"])?;
            git_text(dir, &["rev-parse", "HEAD"])
        };
        let production = commit("project:\n  host: https://firm.example.test\n  name: sample\n")?;
        verify_forgejo_review_audience(dir, &production, staging_host_url).await?;
        let other = commit("project:\n  host: https://www.neonlaw.com\n  name: other\n")?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "project:\n  host: https://www.neonlaw.com\n  name: sample\n",
        )
        .unwrap();
        let error = verify_forgejo_review_audience(dir, &other, staging_host_url)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("changes the verified Project"),
            "{error:#}"
        );
        std::fs::write(dir.join("navigator.yaml"), "project: sample\n")?;
        verify_forgejo_review_audience(dir, &other, staging_host_url).await?;
        let server = MockServer::start().await;
        let staging = commit(&format!(
            "project:\n  host: {}\n  name: sample\n",
            server.uri()
        ))?;
        for (answer, confirmed) in [(409, false), (204, true)] {
            let _audience = Mock::given(method("POST"))
                .and(path("/auth/ci/forgejo/audience"))
                .respond_with(ResponseTemplate::new(answer))
                .expect(1)
                .mount_as_scoped(&server)
                .await;
            let verified =
                verify_forgejo_review_audience(dir, &staging, loopback().is_staging).await;
            assert_eq!(verified.is_ok(), confirmed);
        }
        assert!(staging_host_url("https://www.neonlaw.com"));
        assert!(!staging_host_url("https://staging.example.test"));
        assert!(!staging_host_url("not a url"));
        Ok(())
    }

    fn git_identity_free_repo(dir: &Path) -> Result<()> {
        git_text(dir, &["init", "-q", "-b", "main"])?;
        for (name, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git_text(dir, &["config", name, value])?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_review_needs_an_origin_that_is_one_of_the_recorded_repositories() -> Result<()> {
        let forgejo = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(json!([{ "id": id, "code": "matter" }])).await;
        let primary = format!("{}/firm/matter.git", forgejo.uri());
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({
                "code": "matter", "status": "open", "firm_id": null, "brand": "neon",
                "repository_remotes": { "origin": primary,
                    "forgejo_status": "not_configured" },
            }),
        )
        .await;
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?.join("matter");
        std::fs::create_dir(&dir)?;
        git_identity_free_repo(&dir)?;
        std::fs::write(
            dir.join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: matter\n", site.uri()),
        )
        .unwrap();
        let ledger = Ledger::open(temp.path(), "2.0.0")?;
        let review = |mode| review_checkout(&dir, "2.0.0", mode, &ledger);
        let error = review(Mode::Prepared { land: false }).await.unwrap_err();
        assert!(error.to_string().contains("origin"), "{error:#}");
        git_text(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "https://other.example.test/x.git",
            ],
        )
        .unwrap();
        let error = review(Mode::Prepared { land: false }).await.unwrap_err();
        assert!(
            error.to_string().contains("differs from the recorded"),
            "{error:#}"
        );
        Ok(())
    }

    /// An internal `blobs/` pointer, the shape a filed document carries.
    const INTERNAL_POINTER: &str = "kind: agreement\nvisibility: internal\
         \ncurrent_version:\n  version: 1\
         \n  asset_id: 0198c0de-0000-7000-8000-000000000001\
         \n  created_at: \"2026-12-10T12:00:00Z\"\
         \n  sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\
         \n  size_bytes: 1024\n";

    /// The synthetic preflight: the gate passes and the filing that landed
    /// during CI moved exactly `paths`.
    fn synthetic_preflight(
        paths: &[&str],
    ) -> impl Fn(&Path, &str) -> std::future::Ready<Result<Value>> {
        let paths: Vec<String> = paths.iter().copied().map(String::from).collect();
        move |_: &Path, _: &str| {
            let report = json!({
                "passed": true,
                "local_repairs": [],
                "live_documents": {"errors": [], "repairs": paths.iter().map(|path| json!({
                    "action": crate::projects::document_check::WRITE_POINTER,
                    "path": path,
                    "pointer_sha256": model::documents::sha256_hex(INTERNAL_POINTER.as_bytes())
                })).collect::<Vec<_>>()}
            });
            std::future::ready(Ok(report))
        }
    }

    /// ENG-1490: a filing that lands during CI — a live-pointer delta — is
    /// approved onto the same signed review by adding exactly the internal
    /// `blobs/` pointers, fast-forwarding the forge without a force-push, and preserving the prior review on the moved checkpoint;
    /// a checkpointed advance resumes without re-deriving the delta, and a
    /// tracked-file change or a client-visible pointer is refused.
    #[allow(clippy::too_many_lines)] // The regression walks the whole ordered advance sequence.
    #[tokio::test]
    async fn an_approved_pointer_advance_moves_the_same_review_without_force() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let topic = "refs/heads/release/2.0.0";
        git_text(&dir, &["push", origin.to_str().unwrap(), topic])?;
        let saved = ReviewRef {
            number: 1,
            head_sha: head.clone(),
            url: String::new(),
        };

        // The filing during CI: the approved commit adds exactly the internal
        // pointer the preflight reports as the live delta.
        git_text(&dir, &["switch", "release/2.0.0"])?;
        git_text(&dir, &["restore", "--staged", "unrelated"])?;
        std::fs::create_dir(dir.join("blobs"))?;
        std::fs::write(dir.join("blobs/receipt-9.yaml"), INTERNAL_POINTER)?;
        git_text(&dir, &["add", "blobs/receipt-9.yaml"])?;
        git_text(&dir, &["commit", "-qm", "Approved pointer advance"])?;
        let advanced = git_text(&dir, &["rev-parse", "HEAD"])?;

        let server = MockServer::start().await;
        // `merge_commit` reads the pull with the saved head; `is_draft` then
        // re-reads it with the advanced head — once for the advance and once
        // for the resumed checkpoint. The refusal cases stop at preflight.
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample/pulls/1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "number": 1, "html_url": "https://forge.example.test/pull/1",
                "head": {"sha": head, "ref": topic, "repo": {"full_name": "example/sample"}},
                "base": {"sha": "base", "ref": "main"},
                "draft": false, "merged": false, "mergeable": false
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample/pulls/1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "number": 1, "html_url": "https://forge.example.test/pull/1",
                "head": {"sha": advanced, "ref": topic, "repo": {"full_name": "example/sample"}},
                "base": {"sha": "base", "ref": "main"},
                "draft": false, "merged": false, "mergeable": false
            })))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        // The refusal cases re-read the saved head before their preflight
        // refusal, after both advanced-head reads are spent.
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample/pulls/1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "number": 1, "html_url": "https://forge.example.test/pull/1",
                "head": {"sha": head, "ref": topic, "repo": {"full_name": "example/sample"}},
                "base": {"sha": "base", "ref": "main"},
                "draft": false, "merged": false, "mergeable": false
            })))
            .up_to_n_times(5)
            .mount(&server)
            .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;

        let mut progress = Progress::default();
        planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &advanced,
            &mut progress,
            synthetic_preflight(&["blobs/receipt-9.yaml"]),
        )
        .await?;

        // The forge fast-forwarded, never forced.
        let remote_topic = || -> Result<String> {
            let line = git_text(
                &dir,
                &["ls-remote", "--refs", "--", origin.to_str().unwrap(), topic],
            )
            .unwrap();
            Ok(line.split('\t').next().unwrap_or_default().to_owned())
        };
        assert_eq!(remote_topic()?, advanced);
        // The checkpoint moved onto the advanced head, preserving the prior
        // review, with no merge recorded and no pending intent left over.
        assert_eq!(progress.receipt.review.as_ref().unwrap().head_sha, advanced);
        assert_eq!(
            progress.receipt.prior_reviews.last().unwrap().head_sha,
            head
        );
        assert_eq!(progress.receipt.approved_advance, None);
        assert_eq!(progress.receipt.merge, None);

        // Resuming the checkpointed advance re-verifies the gate and
        // republishes the same head without re-deriving the live delta.
        let mut resumed = Progress::default();
        resumed.receipt.approved_advance = Some(advanced.clone());
        resumed.receipt.review = Some(saved.clone());
        resumed.receipt.head = Some(head.clone());
        planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &advanced,
            &mut resumed,
            synthetic_preflight(&[]),
        )
        .await?;
        assert_eq!(resumed.receipt.review.as_ref().unwrap().head_sha, advanced);
        assert_eq!(resumed.receipt.approved_advance, None);

        // A tracked-file change is not a pointer advance: the refusal rides
        // on the saved head, where the diff check sees the tracked row.
        git_text(&dir, &["switch", "-q", "--detach", &head])?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '2.0.1'\nproject: sample\n",
        )
        .unwrap();
        git_text(&dir, &["commit", "-aqm", "Tracked change"])?;
        let tracked = git_text(&dir, &["rev-parse", "HEAD"])?;
        let mut refused = Progress::default();
        let error = planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &tracked,
            &mut refused,
            synthetic_preflight(&["blobs/receipt-9.yaml"]),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("changes a tracked file"),
            "{error:#}"
        );

        // A client-visible pointer is refused, exact delta or not: the same
        // internal pointer rebuilt with client visibility, on the saved head.
        git_text(&dir, &["switch", "-q", "--detach", &head])?;
        std::fs::create_dir_all(dir.join("blobs"))?;
        std::fs::write(
            dir.join("blobs/receipt-9.yaml"),
            INTERNAL_POINTER.replace("internal", "client"),
        )
        .unwrap();
        git_text(&dir, &["add", "blobs/receipt-9.yaml"])?;
        git_text(&dir, &["commit", "-qm", "Client-visible pointer"])?;
        let visible = git_text(&dir, &["rev-parse", "HEAD"])?;
        assert!(planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &visible,
            &mut refused,
            synthetic_preflight(&["blobs/receipt-9.yaml"]),
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("client-visible"));
        git_text(&dir, &["switch", "-q", "--detach", &head])?;
        std::fs::create_dir_all(dir.join("blobs"))?;
        std::fs::write(
            dir.join("blobs/receipt-9.yaml"),
            INTERNAL_POINTER.replace("size_bytes: 1024", "size_bytes: 1025"),
        )
        .unwrap();
        git_text(&dir, &["add", "blobs/receipt-9.yaml"])?;
        git_text(&dir, &["commit", "-qm", "Changed Pointer metadata"])?;
        let changed = git_text(&dir, &["rev-parse", "HEAD"])?;
        let error = planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &changed,
            &mut refused,
            synthetic_preflight(&["blobs/receipt-9.yaml"]),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no longer matches the exact live repair"),
            "{error:#}"
        );

        // A pointer that cannot be read is refused, and so is any advance
        // whose live delta is unavailable.
        std::fs::write(dir.join("blobs/receipt-9.yaml"), "kind: [\n")?;
        git_text(&dir, &["commit", "-aqm", "Broken pointer", "--amend"])?;
        let broken = git_text(&dir, &["rev-parse", "HEAD"])?;
        let error = planned_advance(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &broken,
            &mut refused,
            synthetic_preflight(&["blobs/receipt-9.yaml"]),
        )
        .await
        .unwrap_err();
        assert!(!error.to_string().contains("exact live"), "{error:#}");
        refused.upstream = Upstream {
            preflight: |_, _| anyhow::bail!("live documents are unavailable"),
            ..loopback()
        };
        let error = advance_review(&dir, &targets, &forge, topic, &saved, &broken, &mut refused)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unavailable"), "{error:#}");
        git_text(&dir, &["switch", "-q", "release/2.0.0"])?;
        assert_eq!(remote_topic()?, advanced, "refused advances never pushed");
        Ok(())
    }

    #[tokio::test]
    async fn a_transient_forge_answer_is_retried_and_a_terminal_one_is_not() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/refused"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        let get = |route: &str| {
            let url = format!("{}{route}", server.uri());
            async move {
                let response = reqwest::get(url).await?.error_for_status()?;
                Ok::<_, anyhow::Error>(response.status().as_u16())
            }
        };
        assert_eq!(read_with_backoff(|| get("/flaky")).await?, 200);
        assert!(read_with_backoff(|| get("/refused")).await.is_err());
        server.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unexpected_audience_answer_leaves_the_audience_unverified() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/audience"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let error = probe_forgejo_audience(&server.uri()).await.unwrap_err();
        assert!(
            error.to_string().contains("is unverified (500"),
            "{error:#}"
        );
        let absent = "http://127.0.0.1:9";
        let error = probe_forgejo_audience(absent).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot verify the Forgejo Actions audience at {absent}")
        );
        Ok(())
    }

    /// An unsigned checkout of a bare origin whose `main` carries `manifest`.
    fn pinned_origin(root: &Path, manifest: &str) -> Result<(std::path::PathBuf, String)> {
        let dir = root.join("sample");
        let origin = root.join("origin.git");
        git_text(
            root,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        )
        .unwrap();
        git_text(root, &["init", "-q", "-b", "main", dir.to_str().unwrap()])?;
        git_identity(&dir)?;
        std::fs::write(dir.join("navigator.yaml"), manifest)?;
        git_text(&dir, &["add", "navigator.yaml"])?;
        git_text(&dir, &["commit", "-qm", "base"])?;
        git_text(&dir, &["push", "-q", origin.to_str().unwrap(), "main"])?;
        Ok((dir, origin.to_str().unwrap().to_owned()))
    }

    #[tokio::test]
    async fn a_review_without_a_topic_reports_a_pinned_base_or_names_the_missing_change(
    ) -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (dir, primary) = pinned_origin(temp.path(), "version: '2.0.0'\nproject: sample\n")?;
        let targets = Targets { primary };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let source = source("example/sample", false, true, true);
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source,
            Mode::Prepared { land: false },
            &mut Progress::default(),
        )
        .await?;
        assert_eq!(row["status"], "base_pinned");
        assert_eq!(row["base"], "main");
        let error = review(
            &dir,
            "3.0.0",
            &targets,
            &forge,
            &source,
            Mode::Prepared { land: false },
            &mut Progress::default(),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("prepare the signed change on release/3.0.0"),
            "{error:#}"
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_default_branch_beside_other_branches_is_not_an_empty_repository(
    ) -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (dir, primary) = pinned_origin(temp.path(), "version: '2.0.0'\nproject: sample\n")?;
        git_text(&dir, &["push", "-q", &primary, "main:refs/heads/other"])?;
        git_text(
            Path::new(&primary),
            &["update-ref", "-d", "refs/heads/main"],
        )
        .unwrap();
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let error = review(
            &dir,
            "2.0.0",
            &Targets { primary },
            &forge,
            &source("example/sample", false, true, true),
            Mode::Bump { draft: true },
            &mut Progress::default(),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("repository has branches"),
            "{error:#}"
        );
        Ok(())
    }

    /// A base already pinned to the tag with the Forgejo gate is current only
    /// once its exact commit deployed.
    #[tokio::test]
    async fn an_already_pinned_base_is_current_only_after_its_deployment() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (dir, primary) = pinned_origin(temp.path(), "version: '2.0.0'\nproject: sample\n")?;
        let gate = dir.join(super::super::repository::FORGEJO_GATE_WORKFLOW);
        std::fs::create_dir_all(gate.parent().unwrap())?;
        std::fs::write(&gate, "on: [push]\n")?;
        git_text(&dir, &["add", "-A"])?;
        git_text(&dir, &["commit", "-qm", "gate"])?;
        git_text(&dir, &["push", "-q", &primary, "main"])?;
        let base = git_text(&dir, &["rev-parse", "HEAD"])?;
        let targets = Targets { primary };
        let server = MockServer::start().await;
        let repo = "/api/v1/repos/example/sample";
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let runs = |status: &str| {
            json!({"workflow_runs":[{"id":1,"index_in_repo":1,"commit_sha":base,
                "workflow_id":"cd.yml","event":"push",
                "html_url":"https://forge.example.test/runs/1","status":status}]})
        };
        Mock::given(method("GET"))
            .and(path(format!("{repo}/actions/runs")))
            .respond_with(ResponseTemplate::new(200).set_body_json(runs("failure")))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        get_json(&server, &format!("{repo}/actions/runs"), runs("success")).await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let source = source("example/sample", false, true, true);
        let attempt = || async {
            review(
                &dir,
                "2.0.0",
                &targets,
                &forge,
                &source,
                Mode::Bump { draft: true },
                &mut Progress::default(),
            )
            .await
        };
        let error = attempt().await.unwrap_err();
        assert!(
            error.to_string().contains("needs a verified deployment"),
            "{error:#}"
        );
        let row = attempt().await?;
        assert_eq!(row, json!({"status":"already_current","base_sha":base}));
        Ok(())
    }

    #[tokio::test]
    async fn publication_reuses_the_same_remote_topic_and_refuses_a_moved_base() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (dir, primary) = pinned_origin(temp.path(), "version: '1.0.0'\nproject: sample\n")?;
        let base_sha = git_text(&dir, &["rev-parse", "HEAD"])?;
        git_text(&dir, &["commit", "-q", "--allow-empty", "-m", "topic"])?;
        let head = git_text(&dir, &["rev-parse", "HEAD"])?;
        let targets = Targets {
            primary: primary.clone(),
        };
        let (topic, base) = ("refs/heads/release/2.0.0", "refs/heads/main");
        publish(&dir, &targets, topic, &head, base, &base_sha).await?;
        assert_eq!(
            remote_ref(&dir, &primary, topic).await?.as_deref(),
            Some(head.as_str())
        );
        // Republishing the same signed head leaves the remote topic alone.
        publish(&dir, &targets, topic, &head, base, &base_sha).await?;
        let error = publish(&dir, &targets, topic, &base_sha, base, &base_sha)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("divergent release topic"));
        let error = publish(&dir, &targets, topic, &head, base, &head)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("default branch moved"));
        Ok(())
    }

    #[tokio::test]
    async fn a_landing_refuses_a_changed_merge_and_an_unconfirmed_deployment() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let merge = squash_merged_main(&dir, origin.to_str().unwrap())?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let review = ReviewRef {
            number: 1,
            head_sha: head.clone(),
            url: "https://example.test/pull/1".into(),
        };
        let server = MockServer::start().await;
        let repo = "/api/v1/repos/example/sample";
        get_json(
            &server,
            &format!("{repo}/pulls/1"),
            json!({
                "number":1,"html_url":review.url,"head":{"sha":head,"ref":"release/2.0.0"},
                "base":{"sha":"base","ref":"main"},"draft":false,"merged":true,
                "merge_commit_sha":merge,"mergeable":false
            }),
        )
        .await;
        get_json(
            &server,
            &format!("{repo}/actions/runs"),
            json!({"workflow_runs":[]}),
        )
        .await;
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let mut progress = Progress::default();
        progress.receipt.merge = Some("0".repeat(40));
        let error = landed(&dir, &targets, &forge, &review, "main", &mut progress)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differs from saved release progress"),
            "{error:#}"
        );
        let mut progress = Progress::default();
        progress.upstream.deployment_wait = Duration::from_millis(200);
        let error = landed(&dir, &targets, &forge, &review, "main", &mut progress)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("remains unverified"),
            "{error:#}"
        );
        assert_eq!(progress.receipt.merge.as_deref(), Some(merge.as_str()));
        assert!(!progress.receipt.verified);
        Ok(())
    }

    /// A resumed signed review reports its draft state in a draft bump,
    /// names a check that cannot run, and never lands a draft.
    #[tokio::test]
    async fn a_resumed_review_reports_its_draft_state_and_never_lands_a_draft() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let saved = ReviewRef {
            number: 1,
            url: "https://forge.example.test/pull/1".into(),
            head_sha: head.clone(),
        };
        let server = MockServer::start().await;
        let repo = "/api/v1/repos/example/sample";
        let pull = |draft: bool, base: &str| {
            json!({
                "number":1,"html_url":saved.url,"draft":draft,"title":"WIP: Update Navigator to 2.0.0",
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":base},
                "merged":false,"mergeable":false
            })
        };
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let source = source("example/sample", false, true, true);
        let resume = |mode| {
            let mut progress = Progress::default();
            progress.receipt.head = Some(head.clone());
            progress.receipt.review = Some(saved.clone());
            // An approval for a commit this checkout lacks moves nothing.
            progress.approved_head = Some("0".repeat(40));
            let (dir, targets, forge, source) = (&dir, &targets, &forge, &source);
            async move { review(dir, "2.0.0", targets, forge, source, mode, &mut progress).await }
        };

        get_json(&server, &format!("{repo}/pulls/1"), pull(true, "main")).await;
        let row = resume(Mode::Bump { draft: true }).await?;
        assert_eq!(row["status"], "draft");
        assert_eq!(row["head"], head);

        server.reset().await;
        get_json(&server, &format!("{repo}/pulls/1"), pull(false, "main")).await;
        let row = resume(Mode::Bump { draft: true }).await?;
        assert_eq!(row["error"], "the existing review is already ready");

        server.reset().await;
        get_json(&server, &format!("{repo}/pulls/1"), pull(true, "other")).await;
        let row = resume(Mode::Prepared { land: false }).await?;
        assert!(
            row["error"].as_str().is_some_and(|error| error
                .starts_with(&format!("required checks for {head}"))
                && error.contains("review base changed")),
            "{row}"
        );

        server.reset().await;
        get_json(&server, &format!("{repo}/pulls/1"), pull(true, "main")).await;
        get_json(
            &server,
            repo,
            json!({"allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":false,
                "allow_rebase_explicit":false,"allow_fast_forward_only_merge":false}),
        )
        .await;
        get_json(
            &server,
            &format!("{repo}/branch_protections/main"),
            json!({
                "enable_status_check":true,
                "status_check_contexts":[model::forgejo_governance::REQUIRED_CHECK_CONTEXT],
                "require_signed_commits":true,"apply_to_admins":true,"enable_push":false,
                "enable_push_whitelist":false
            }),
        )
        .await;
        get_json(&server, &format!("{repo}/commits/{head}/status"), json!({
            "sha":head,
            "statuses":[{"id":1,"context":model::forgejo_governance::REQUIRED_CHECK_CONTEXT,"status":"success"}]
        }))
        .await;
        let row = resume(Mode::Prepared { land: true }).await?;
        assert_eq!(row["checks"], "passed");
        assert_eq!(
            row["error"],
            "mark the draft ready through the authoritative review"
        );
        assert!(row.get("delivery").is_none());
        Ok(())
    }

    /// A saved review whose signed head is no longer local is read back from
    /// the forge's review ref before it is verified.
    #[tokio::test]
    async fn a_saved_review_head_is_read_back_from_the_forge() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let primary = origin.to_str().unwrap();
        git_text(
            &dir,
            &["push", "-q", primary, &format!("{head}:refs/pull/1/head")],
        )
        .unwrap();
        git_text(&dir, &["branch", "-D", "release/2.0.0"])?;
        git_text(&dir, &["reflog", "expire", "--expire=now", "--all"])?;
        git_text(&dir, &["gc", "--quiet", "--prune=now"])?;
        assert!(git_text(&dir, &["cat-file", "-t", &head]).is_err());
        let saved = ReviewRef {
            number: 1,
            url: "https://forge.example.test/pull/1".into(),
            head_sha: head.clone(),
        };
        let server = MockServer::start().await;
        get_json(
            &server,
            "/api/v1/repos/example/sample/pulls/1",
            json!({
                "number":1,"html_url":saved.url,"draft":true,
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":"main"},
                "merged":false,"mergeable":false
            }),
        )
        .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let mut progress = Progress::default();
        progress.receipt.head = Some(head.clone());
        progress.receipt.review = Some(saved);
        let row = review(
            &dir,
            "2.0.0",
            &Targets {
                primary: primary.into(),
            },
            &forge,
            &source("example/sample", false, true, true),
            Mode::Bump { draft: true },
            &mut progress,
        )
        .await?;
        assert_eq!(row["status"], "draft");
        assert_eq!(git_text(&dir, &["cat-file", "-t", &head])?, "commit");
        Ok(())
    }

    #[test]
    fn an_archive_state_needs_the_private_main_repository_it_names() {
        assert!(!source("example/sample", false, true, true)
            .archive_state("example/sample")
            .unwrap());
        assert!(source("example/sample", true, true, true)
            .archive_state("example/sample")
            .unwrap());
        for (candidate, reason) in [
            (
                source("example/other", false, true, true),
                "identity differs",
            ),
            (
                source("example/sample", false, false, true),
                "must be private",
            ),
            (
                Source {
                    default_branch: "trunk".into(),
                    ..source("example/sample", false, true, true)
                },
                "differs from main",
            ),
        ] {
            let error = candidate.archive_state("example/sample").unwrap_err();
            assert!(error.to_string().contains(reason), "{error:#}");
        }
    }

    /// An approved advance never moves a review the forge already merged.
    #[tokio::test]
    async fn an_approved_head_never_advances_a_merged_review() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let approved = git_text(&dir, &["rev-parse", "main"])?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let saved = ReviewRef {
            number: 1,
            url: "https://forge.example.test/pull/1".into(),
            head_sha: head.clone(),
        };
        let server = MockServer::start().await;
        get_json(
            &server,
            "/api/v1/repos/example/sample/pulls/1",
            json!({
                "number":1,"html_url":saved.url,"draft":false,
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":"main"},
                "merged":true,"merge_commit_sha":approved,"mergeable":false
            }),
        )
        .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let topic = "refs/heads/release/2.0.0";

        let mut merged = Progress::default();
        merged.receipt.merge = Some(approved.clone());
        let error = advance_review(
            &dir,
            &targets,
            &forge,
            topic,
            &saved,
            &approved,
            &mut merged,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("already merged"), "{error:#}");
        assert!(server.received_requests().await.unwrap().is_empty());

        let mut progress = Progress::default();
        progress.receipt.head = Some(head.clone());
        progress.receipt.review = Some(saved.clone());
        progress.approved_head = Some(approved);
        let error = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source("example/sample", false, true, true),
            Mode::Bump { draft: true },
            &mut progress,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("already merged"), "{error:#}");
        assert_eq!(progress.receipt.review.unwrap().head_sha, head);
        Ok(())
    }

    async fn protected_main(server: &MockServer, repo: &str) {
        get_json(
            server,
            repo,
            json!({"allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":false,
                "allow_rebase_explicit":false,"allow_fast_forward_only_merge":false}),
        )
        .await;
        get_json(
            server,
            &format!("{repo}/branch_protections/main"),
            json!({
                "enable_status_check":true,
                "status_check_contexts":[model::forgejo_governance::REQUIRED_CHECK_CONTEXT],
                "require_signed_commits":true,"apply_to_admins":true,"enable_push":false,
                "enable_push_whitelist":false
            }),
        )
        .await;
    }

    /// A landing bump marks its saved draft ready under protection, and a
    /// check result for another commit leaves the row in attention.
    #[tokio::test]
    async fn a_landing_bump_marks_the_saved_draft_ready_before_its_checks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let saved = ReviewRef {
            number: 1,
            url: "https://forge.example.test/pull/1".into(),
            head_sha: head.clone(),
        };
        let server = MockServer::start().await;
        let repo = "/api/v1/repos/example/sample";
        protected_main(&server, repo).await;
        let pull = |draft: bool| {
            json!({
                "number":1,"html_url":saved.url,"draft":draft,"title":"WIP: Update Navigator to 2.0.0",
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":"main"},
                "merged":false,"mergeable":false
            })
        };
        get_json(&server, &format!("{repo}/pulls/1"), pull(true)).await;
        Mock::given(method("PATCH"))
            .and(path(format!("{repo}/pulls/1")))
            .and(wiremock::matchers::body_json(
                json!({"title":"Update Navigator to 2.0.0"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(pull(false)))
            .expect(1)
            .mount(&server)
            .await;
        get_json(
            &server,
            &format!("{repo}/commits/{head}/status"),
            json!({"sha":"stale","statuses":[]}),
        )
        .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let mut progress = Progress::default();
        progress.receipt.head = Some(head.clone());
        progress.receipt.review = Some(saved.clone());
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source("example/sample", false, true, true),
            Mode::Bump { draft: false },
            &mut progress,
        )
        .await?;
        assert_eq!(row["draft"], false);
        assert!(
            row["error"]
                .as_str()
                .is_some_and(|error| error.contains("another commit")),
            "{row}"
        );
        assert!(row.get("delivery").is_none());
        server.verify().await;
        Ok(())
    }

    /// A fresh landing run finds no merged review, publishes the signed
    /// topic, opens a draft, and leaves marking it ready to the review.
    #[tokio::test]
    async fn a_fresh_landing_opens_a_draft_and_leaves_it_for_review() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let head = signed_topic(temp.path(), &dir, &origin)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
        };
        let server = MockServer::start().await;
        mock_review(&server, "/api/v1", &head, false).await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let source = forge.source().await?;
        let mut progress = Progress::default();
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source,
            Mode::Prepared { land: true },
            &mut progress,
        )
        .await?;
        assert_eq!(row["draft"], true);
        assert_eq!(row["checks"], "passed");
        assert_eq!(
            row["error"],
            "mark the draft ready through the authoritative review"
        );
        assert_eq!(
            git_text(&origin, &["rev-parse", "refs/heads/release/2.0.0"])?,
            head
        );
        assert_eq!(progress.receipt.review.unwrap().head_sha, head);
        server.verify().await;
        Ok(())
    }

    /// With the recorded origin configured and a Git credential for its forge,
    /// a review reads the forge's repository: an archived source takes no
    /// release, a read-only one is refused, and a writable one reports the
    /// review's own outcome as a row.
    #[tokio::test]
    async fn a_review_reads_the_recorded_forge_repository_before_any_change() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_review_reads_the_recorded_forge_repository_before_any_change"
        )) {
            return Ok(());
        }
        let home = tempfile::tempdir()?;
        let config = home.path().join("gitconfig");
        std::fs::write(
            &config,
            "[credential]\n\thelper = \"!f() { echo username=synthetic; echo password=fixture-only; }; f\"\n",
        ).unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        let forgejo = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(json!([{ "id": id, "code": "matter" }])).await;
        let primary = format!("{}/firm/matter.git", forgejo.uri());
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({
                "code": "matter", "status": "open", "firm_id": null, "brand": "neon",
                "repository_remotes": { "origin": primary,
                    "forgejo_status": "not_configured" },
            }),
        )
        .await;
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?.join("matter");
        std::fs::create_dir(&dir)?;
        git_identity_free_repo(&dir)?;
        std::fs::write(
            dir.join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: matter\n", site.uri()),
        )
        .unwrap();
        git_text(&dir, &["remote", "add", "origin", &primary])?;
        let ledger = Ledger::open(temp.path(), "2.0.0")?;
        let repository = |archived: bool, push: bool| {
            json!({"full_name": "firm/matter", "archived": archived, "private": true,
                   "default_branch": "main", "permissions": {"push": push}})
        };
        for (archived, push) in [(true, true), (false, false), (false, true)] {
            forgejo.reset().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/firm/matter"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repository(archived, push)))
                .mount(&forgejo)
                .await;
            let outcome =
                review_checkout(&dir, "2.0.0", Mode::Prepared { land: false }, &ledger).await;
            match (archived, push) {
                (true, _) => assert_eq!(outcome?, json!({"status": "archived"})),
                (false, false) => assert!(
                    outcome.unwrap_err().to_string().contains("write access"),
                    "a read-only source is refused"
                ),
                _ => {
                    let row = outcome?;
                    assert!(row.get("status").is_some(), "{row}");
                }
            }
        }
        Ok(())
    }

    /// A loopback deployment stands in for staging, the release archive is
    /// verified, and the release gate passes.
    pub(super) fn loopback() -> Upstream {
        Upstream {
            is_staging: |host| host.starts_with("http://127.0.0.1"),
            archive_digest: |_, _| Box::pin(async { Ok("a".repeat(64)) }),
            preflight: |_, _| Ok(json!({"passed": true})),
            repository_preview: super::super::release_preflight::repository_preview,
            check_wait: CheckWait {
                poll: Duration::from_millis(5),
                hold: Duration::ZERO,
                limit: Duration::from_millis(400),
            },
            deployment_wait: Duration::from_secs(20),
        }
    }

    /// The fleet opens only over a staging review that merged, passed its
    /// check, and deployed; each missing proof is refused by name.
    #[tokio::test]
    async fn the_staging_review_must_be_merged_checked_and_deployed() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_staging_review_must_be_merged_checked_and_deployed"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        let dir = &project.root;
        let refusal = |result: Result<(String, Value)>| format!("{:#}", result.unwrap_err());
        let unverified = Upstream {
            archive_digest: |_, _| Box::pin(async { anyhow::bail!("digest differs") }),
            ..loopback()
        };
        assert!(refusal(staging(dir, tag, unverified).await).contains("staging release archive"));
        assert!(refusal(staging(dir, tag, loopback()).await).contains("must merge before"));
        assert!(refusal(staging(dir, "26.12.9", loopback()).await).contains("retain its signed"));
        git_text(dir, &["branch", "release/26.12.8", "release/26.12.3"])?;
        assert!(refusal(staging(dir, "26.12.8", loopback()).await).contains("pins another release"));

        let merge = project.forge.land(&format!("release/{tag}"), "Release");
        project.forge.state.lock().unwrap().check = "pending";
        assert!(refusal(staging(dir, tag, loopback()).await).contains("required checks"));
        project.forge.state.lock().unwrap().check = "success";
        project.forge.state.lock().unwrap().deployment = "failure";
        assert!(refusal(staging(dir, tag, loopback()).await).contains("must succeed"));
        project.forge.state.lock().unwrap().deployment = "success";
        let (digest, review) = staging(dir, tag, loopback()).await?;
        assert_eq!(digest.len(), 64);
        assert_eq!(review["merge"], merge);

        // The topic branch may be gone; the prepared proposal proves the head.
        let head = git_text(dir, &["rev-parse", &format!("release/{tag}")])?;
        git_text(dir, &["branch", "-D", &format!("release/{tag}")])?;
        git_text(dir, &["update-ref", &bump::prepared_ref(tag), &head])?;
        assert_eq!(staging(dir, tag, loopback()).await?.1["merge"], merge);

        let archived = json!({"full_name": "firm/matter", "private": true, "archived": true,
            "default_branch": "main", "permissions": {"push": true}});
        project.forge.answer("", 200, archived).await;
        assert!(refusal(staging(dir, tag, loopback()).await).contains("active private"));
        Ok(())
    }

    /// A prepared batch skips closed Projects, reports an archived source,
    /// and holds every later repository after the first that needs attention.
    #[tokio::test]
    async fn a_prepared_batch_stops_after_the_first_repository_that_needs_attention() -> Result<()>
    {
        use crate::projects::test_login::answer;

        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_prepared_batch_stops_after_the_first_repository_that_needs_attention"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        project.forge.land(&format!("release/{tag}"), "Release");
        let root = project.root.parent().unwrap();
        let archived = uuid::Uuid::from_u128(11);
        bump::tests::visible(
            &project.site,
            &json!([
                {"id": uuid::Uuid::from_u128(1), "code": "matter", "status": "open"},
                {"id": archived, "code": "a-archived", "status": "open"},
                {"id": uuid::Uuid::from_u128(12), "code": "b-closed", "status": "closed"},
                {"id": uuid::Uuid::from_u128(13), "code": "n-loose", "status": "open"},
                {"id": uuid::Uuid::from_u128(14), "code": "z-later", "status": "open"},
            ]),
        )
        .await;
        let checkout = |code: &str| -> Result<std::path::PathBuf> {
            let dir = root.join(code);
            std::fs::create_dir(&dir)?;
            let host = project.site.uri();
            let text = format!("version: {tag}\nproject:\n  host: {host}\n  name: {code}\n");
            std::fs::write(dir.join(manifest::FILE), text)?;
            Ok(dir)
        };
        let origin = format!("{}/firm/a-archived.git", project.forge.server.uri());
        let dir = checkout("a-archived")?;
        git_text(&dir, &["init", "--quiet", "-b", "main"])?;
        git_text(&dir, &["remote", "add", "origin", &origin])?;
        crate::projects::test_forge::bind(&project.site, archived, "a-archived", &origin).await;
        answer(
            &project.forge.server,
            "GET",
            "/api/v1/repos/firm/a-archived",
            200,
            json!({"full_name": "firm/a-archived", "private": true, "archived": true,
                "default_branch": "main", "permissions": {"push": true}}),
        )
        .await;
        checkout("b-closed")?;
        let batch = || run_with(root, tag, true, &project.root, false, loopback());
        assert!(batch().await?);

        // A checkout without its own repository stops the batch there.
        let loose = checkout("n-loose")?;
        checkout("z-later")?;
        assert!(!batch().await?);
        std::fs::remove_dir_all(loose)?;
        // So does a Project the site does not list.
        checkout("c-unlisted")?;
        assert!(!batch().await?);
        assert_eq!(project.forge.titles(), ["Release"]);
        Ok(())
    }

    /// A pending check names the missing runner that holds it, and a check
    /// that never settles is unconfirmed when the wait ends.
    #[tokio::test]
    async fn a_pending_check_reports_its_hold_or_stays_unconfirmed() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_pending_check_reports_its_hold_or_stays_unconfirmed"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        let dir = &project.root;
        project.forge.state.lock().unwrap().check = "pending";
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = loopback();
        ledger.upstream.check_wait.limit = Duration::from_millis(60);
        let row = review_checkout(dir, tag, Mode::Bump { draft: false }, &ledger).await?;
        assert!(row["error"]
            .as_str()
            .unwrap()
            .contains("remain unconfirmed"));
        assert!(row.get("delivery").is_none());

        let head = git_text(dir, &["rev-parse", &format!("release/{tag}")])?;
        let waiting = json!({"workflow_runs": [{"id": 9, "commit_sha": head, "status": "waiting",
            "event": "pull_request", "workflow_id": "gate.yml"}]});
        project.forge.answer("/actions/runs", 200, waiting).await;
        project
            .forge
            .answer("/actions/runners", 200, json!([]))
            .await;
        for hold in [Duration::ZERO, Duration::from_secs(60)] {
            ledger.upstream.check_wait.hold = hold;
            let row = review_checkout(dir, tag, Mode::Bump { draft: false }, &ledger).await?;
            assert_eq!(row["status"], "held");
            assert_eq!(row["hold"]["reason"], "no runner registered");
            assert_eq!(row["hold"]["package"], "missing");
        }
        assert_eq!(project.forge.titles().len(), 1);
        Ok(())
    }

    /// A signed topic with no review yet passes its gate, opens a ready
    /// review, merges, and follows the merge's deployment to completion.
    #[tokio::test]
    async fn an_unmerged_topic_is_reviewed_merged_and_delivered() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_unmerged_topic_is_reviewed_merged_and_delivered"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = Upstream {
            preflight: |_, _| Ok(json!({"passed": false})),
            ..loopback()
        };
        let mode = Mode::Bump { draft: false };
        let row = review_checkout(&project.root, tag, mode, &ledger).await?;
        assert!(row["error"].as_str().unwrap().contains("release gate"));
        assert!(project.forge.titles().is_empty());
        ledger.upstream = loopback();
        let row = review_checkout(&project.root, tag, mode, &ledger).await?;
        assert_eq!(row["delivery"]["merge"], project.forge.main());
        assert_eq!(row["draft"], false);
        assert_eq!(
            project.forge.titles(),
            [format!("Update Navigator to {tag}")]
        );
        Ok(())
    }

    /// A forge that queues the merge is watched until it lands. A deployment
    /// still running when the wait ends leaves the delivery pending.
    #[tokio::test]
    async fn a_queued_merge_is_watched_and_a_running_deployment_is_pending() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_queued_merge_is_watched_and_a_running_deployment_is_pending"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        {
            let mut state = project.forge.state.lock().unwrap();
            state.deployment = "running";
            state.queued_reads = 2;
        }
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = loopback();
        ledger.upstream.deployment_wait = Duration::from_millis(50);
        let mode = Mode::Bump { draft: false };
        let row = review_checkout(&project.root, tag, mode, &ledger).await?;
        assert_eq!(row["status"], "pending", "{row}");
        assert_eq!(row["delivery"]["merge"], project.forge.main());
        assert_eq!(row["delivery"]["deployment_pending"], true);
        Ok(())
    }

    /// A topic that verifies is still not published when its change to the
    /// manifest cannot be shown to a reviewer.
    #[tokio::test]
    async fn a_topic_whose_change_cannot_be_shown_opens_no_review() -> Result<()> {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_topic_whose_change_cannot_be_shown_opens_no_review"
        )) {
            return Ok(());
        }
        let tag = "26.12.3";
        let project = bump::tests::pinned(tag).await;
        let attributes = project.root.join(".git/info/attributes");
        std::fs::write(attributes, "navigator.yaml diff=broken\n")?;
        git_text(&project.root, &["config", "diff.broken.textconv", "false"])?;
        let home = tempfile::tempdir()?;
        let mut ledger = Ledger::open(home.path(), tag)?;
        ledger.upstream = loopback();
        let mode = Mode::Prepared { land: false };
        let row = review_checkout(&project.root, tag, mode, &ledger).await?;
        assert!(row["error"].as_str().unwrap().contains("git diff"), "{row}");
        assert!(project.forge.titles().is_empty());
        Ok(())
    }

    #[test]
    fn a_review_body_names_only_a_changed_manifest() {
        assert_eq!(manifest_review_diff(""), "");
        assert!(manifest_review_diff("+version").contains("## navigator.yaml"));
    }
}
