//! Publish prepared signed release topics from immediate Project checkouts.
pub(crate) mod bump;
mod ledger;

use super::{
    forge::{ArmOutcome, DeploymentRun, Forge, ReviewRef, ReviewRequest},
    forge_forgejo::ForgejoForge,
    forge_github::GitHubForge,
    lifecycle::{git, git_text, github_origin, github_token},
    manifest, mirror, push, workspace, workspace_root, workspace_sessions, workspace_skills,
};
use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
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

    fn writable(&self) -> Result<()> {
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

    /// ENG-1492: the status-check contexts the base branch's protection
    /// requires, so the preview can compare them with the gate workflow
    /// main actually defines.
    async fn required_check_contexts(&self, base: &str) -> Result<Vec<String>>;
    async fn main_revision(&self) -> Result<String>;
    async fn checks(&self, review: &ReviewRef, base: &str) -> Result<bool>;
    async fn deployment_run(
        &self,
        merge: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>>;

    async fn pending_hold(&self, _review: &ReviewRef, _tag: &str) -> Option<Value> {
        None
    }

    /// ENG-1492: standing-runner readiness, read from the queue the standing
    /// controller polls. The default is for forges that host no standing
    /// runner — GitHub Actions has none to verify.
    async fn standing_runner_queue(&self) -> Result<Value> {
        bail!("this forge reports no standing runner queue")
    }
}

/// The primary owns reviews until the Project's recorded authority changes.
struct Targets {
    primary: String,
    reference: String,
    destinations: Vec<String>,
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
    dir: Option<&Path>,
    tag: &str,
    forgejo_first: bool,
    land: bool,
    staging_project: &Path,
    dry_run: bool,
) -> Result<bool> {
    crate::release::parse(tag)?;
    let root = workspace_root::selected(dir)?;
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
        staging_host.starts_with("staging."),
        "the staging Project must target a staging deployment"
    );
    workspace_sessions::check(&root, Some(staging_host), dry_run).await?;
    if dry_run {
        return Ok(true);
    }
    let (checksum, canary) = staging(&staging_project, tag).await?;
    let home = std::env::home_dir().context("cannot locate the private release ledger")?;
    let ledger = Ledger::open(&home, tag)?;
    let mut rows = BTreeMap::new();
    let mut complete = true;
    let mut live = BTreeMap::new();
    for checkout in workspace_skills::project_directories(&root)? {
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
        let outcome = match review_checkout(
            &checkout,
            tag,
            forgejo_first,
            Mode::Prepared { land },
            &ledger,
        )
        .await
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

async fn staging(dir: &Path, tag: &str) -> Result<(String, Value)> {
    let (_, inventory) = workspace::checkout_remotes(dir).await?;
    verify_staging_review(dir, tag, inventory).await
}

async fn verify_staging_review(
    dir: &Path,
    tag: &str,
    inventory: workspace::Remotes,
) -> Result<(String, Value)> {
    let primary = inventory
        .origin
        .context("the staging Project has no recorded forge")?;
    ensure!(
        github_origin(dir, &primary).await.is_none(),
        "the staging review must run on the recorded Forgejo primary"
    );
    let forge = ForgejoForge::from_remote(&primary)?;
    let registry = forge.release_registry()?;
    let digest = read_with_backoff(|| registry.verify_archive(tag))
        .await
        .context("verify the exact staging release archive")?;
    // This preflight only inspects a completed staging review. The operator
    // exercises the normal protected lane before starting a fleet batch.
    let source = read_with_backoff(|| forge.source()).await?;
    ensure!(
        source.private && !source.archived,
        "the staging review needs an active private repository"
    );
    let branch = format!("release/{tag}");
    let head = git_text(
        dir,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
    .or_else(|_| git_text(dir, &["rev-parse", "--verify", &bump::prepared_ref(tag)]))
    .context("the staging Project must retain its signed release topic")?;
    git_text(dir, &["verify-commit", &head]).context("verify the staging release signature")?;
    ensure!(
        pin_at(dir, &head)? == tag,
        "the staging topic pins another release"
    );
    let review =
        read_with_backoff(|| forge.find_merged_review(&branch, &source.default_branch, &head))
            .await?
            .context("a protected staging review must merge before opening the fleet")?;
    ensure!(
        read_with_backoff(|| forge.checks(&review, &source.default_branch)).await?,
        "the staging review must pass its required checks before opening the fleet"
    );
    let merge = read_with_backoff(|| forge.merge_commit(&review))
        .await?
        .context("the staging review has no merge commit")?;
    fetch(
        dir,
        &primary,
        &format!("refs/heads/{}", source.default_branch),
    )
    .await?;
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

async fn backend(dir: &Path, remote: &str) -> Result<Box<dyn ReleaseForge>> {
    if let Some((owner, name)) = github_origin(dir, remote).await {
        model::forgejo_governance::repository_target(&format!("{owner}/{name}"))?;
        Ok(Box::new(GitHubForge::new(
            "https://api.github.com",
            &owner,
            &name,
            &github_token()?,
        )?))
    } else {
        Ok(Box::new(ForgejoForge::from_remote(remote)?))
    }
}

#[allow(clippy::too_many_lines)] // Keep the ordered safety checks together.
async fn review_checkout(
    dir: &Path,
    tag: &str,
    forgejo_first: bool,
    mode: Mode,
    ledger: &Ledger,
) -> Result<Value> {
    ensure!(
        dir.join(".git").exists()
            && Path::new(&git_text(dir, &["rev-parse", "--show-toplevel"])?)
                == dir.canonicalize()?,
        "the Project must have its own checkout"
    );
    let origin = git_text(dir, &["remote", "get-url", "origin"])?;
    let (code, inventory) = workspace::checkout_remotes(dir).await?;
    let primary = inventory
        .origin
        .context("Project has no recorded primary")?;
    let github = github_origin(dir, &primary).await.is_some();
    let bump_mirror = mode.prepares() && github && inventory.forgejo_status != "not_configured";
    let dual = forgejo_first
        || bump_mirror
        || !github
        || inventory
            .forgejo
            .as_deref()
            .is_some_and(|mirror| super::watch::same_repository(mirror, &origin));
    let reference = if dual && github {
        if inventory.forgejo_status != "verified" {
            let detail = super::mirror_repair::issue_detail(&inventory.forgejo_issue)
                .unwrap_or(inventory.forgejo_status);
            anyhow::bail!("cutover gap: Forgejo reference is unverified. {detail}");
        }
        inventory
            .forgejo
            .context("cutover gap: missing Forgejo reference URL")?
    } else {
        primary.clone()
    };
    let mirror = (reference != primary).then_some(reference.as_str());
    super::watch::verify_release_remotes(dir, &primary, mirror, true)?;
    let mut destinations = vec![reference.clone()];
    if reference != primary {
        destinations.push(primary.clone());
    }
    verify_git_destinations(dir, &destinations)?;
    let forge = backend(dir, &primary).await?;
    let source = read_with_backoff(|| forge.source()).await?;
    source.matches_project(&code)?;
    if source.archived {
        return Ok(json!({"status":"archived"}));
    }
    source.writable()?;
    for url in destinations.iter().filter(|url| **url != primary) {
        let backend = backend(dir, url).await?;
        let secondary = read_with_backoff(|| backend.source()).await?;
        secondary.matches_project(&code)?;
        secondary.writable()?;
        ensure!(
            secondary.default_branch == source.default_branch,
            "mirror default branch differs"
        );
    }
    let targets = Targets {
        primary,
        reference,
        destinations,
    };
    let mut progress = ledger.repository(&targets.primary)?;
    let mut row = review(
        dir,
        tag,
        &targets,
        forge.as_ref(),
        &source,
        mode,
        &mut progress,
    )
    .await
    .unwrap_or_else(|err| json!({"status":"unresolved","error":format!("{err:#}")}));
    if mode.prepares()
        && row
            .pointer("/delivery/warnings")
            .and_then(Value::as_array)
            .is_some_and(|warnings| !warnings.is_empty())
    {
        row["error"] = json!("exact deployment verified; mirror parity remains unverified");
    }
    row["cutover_gap"] = json!(targets.primary != targets.reference);
    row["review_forge"] = json!(if github { "github" } else { "forgejo" });
    row["reference_forge"] = json!(if dual { "forgejo" } else { "github" });
    if mode.prepares() && row.get("delivery").is_some() {
        let local = crate::projects::watch::refresh_release_checkout(
            dir,
            &targets.primary,
            &source.default_branch,
        )
        .await;
        if let Err(err) = local {
            row["error"] = json!(format!(
                "release delivered; local checkout needs attention: {err:#}"
            ));
        }
    }
    Ok(row)
}

fn verify_git_destinations(dir: &Path, destinations: &[String]) -> Result<()> {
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
    for url in destinations {
        // Git uses the longest matching prefix. Refuse a rewrite when
        // equally specific rules disagree, regardless of config ordering.
        let mut matching = rules.iter().filter(|(prefix, _)| url.starts_with(prefix));
        let longest = matching.clone().map(|(prefix, _)| prefix.len()).max();
        let push_rewritten =
            matching.any(|(prefix, base)| Some(prefix.len()) == longest && prefix != base);
        ensure!(
            !push_rewritten && git_text(dir, &["ls-remote", "--get-url", "--", url])? == *url,
            "release destination is rewritten by Git"
        );
    }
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

fn staging_host(host: &str) -> bool {
    url::Url::parse(host)
        .ok()
        .and_then(|url| url.host_str().map(views::brand::is_staging_host))
        .unwrap_or(false)
}

async fn verify_forgejo_review_audience(dir: &Path, head: &str) -> Result<()> {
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
    if !staging_host(&proposed_host) && !staging_host(&checkout_host) {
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

/// The Forgejo audience hold row. A verified canonical staging host adds the
/// rename proposal the operator applies by hand; an unverified one leaves the
/// row a plain per-repository hold (ENG-1464).
fn audience_hold_row(error: &anyhow::Error, proposed_host: Option<String>) -> Value {
    let mut row =
        json!({"status":"held","reason":"Forgejo Actions audience","error":format!("{error:#}")});
    if let Some(proposed_host) = proposed_host {
        row["proposed_host"] = json!(proposed_host);
    }
    row
}

/// ENG-1464: a staging Project whose manifest host is a brand staging alias
/// only passes the audience probe when the deployment was configured with the
/// alias. Propose the rename to the brand's registered staging host — the
/// registry the bump preflight already resolves — but only after that host
/// verifies: its audience probe must confirm it is the configured Forgejo
/// Actions deployment the Project's source repository publishes through (the
/// Project and source-repository identity of the signed topic is already
/// enforced before the probe runs). An unverified canonical host proposes
/// nothing, and the manifest rename stays with the operator.
async fn canonical_staging_proposal(dir: &Path) -> Result<Option<String>> {
    let manifest = manifest::read(dir).context("missing checkout manifest")?;
    canonical_staging_proposal_with(&manifest, |host| async move {
        probe_forgejo_audience(&host).await
    })
    .await
}

async fn canonical_staging_proposal_with<F, Fut>(
    manifest: &manifest::Manifest,
    probe: F,
) -> Result<Option<String>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let (Some(host), Some(brand)) = (manifest.host.as_deref(), manifest.brand.as_deref()) else {
        return Ok(None);
    };
    let host = crate::credentials::base_url(host);
    if !staging_host(&host) {
        return Ok(None);
    }
    let brand = views::brand::BrandKey::parse(brand)
        .with_context(|| format!("unregistered Project brand {brand}"))?;
    let canonical = crate::credentials::base_url(brand.staging_host());
    if canonical == host {
        return Ok(None);
    }
    if probe(canonical.clone()).await.is_err() {
        return Ok(None);
    }
    Ok(Some(canonical))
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
    for url in &targets.destinations {
        if let Some(remote) = remote_ref(dir, url, topic).await? {
            if let Some(head) = &head {
                ensure!(
                    head == &remote,
                    "divergent release topic; remote refs were preserved"
                );
            } else {
                fetch(dir, url, topic).await?;
                head = Some(remote);
            }
        }
    }
    Ok(head)
}

async fn verify_bases(dir: &Path, targets: &Targets, base: &str, base_sha: &str) -> Result<()> {
    for url in &targets.destinations {
        ensure!(
            remote_ref(dir, url, base).await?.as_deref() == Some(base_sha),
            "reference and mirror base revisions differ"
        );
    }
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
    for url in &targets.destinations {
        let existing = remote_ref(dir, url, topic).await?;
        if let Some(existing) = existing {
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
    }
    for url in &targets.destinations {
        ensure!(
            remote_ref(dir, url, topic).await?.as_deref() == Some(head),
            "published release topic differs from the signed proposal"
        );
    }
    Ok(())
}

async fn checks(
    forge: &dyn ReleaseForge,
    review: &ReviewRef,
    base: &str,
    tag: &str,
) -> Result<Option<Value>> {
    let hold_interval = Duration::from_secs(60);
    let mut hold_after = tokio::time::Instant::now() + hold_interval;
    let result = tokio::time::timeout(push::CHECK_TIMEOUT, async {
        while !read_with_backoff(|| forge.checks(review, base)).await? {
            if tokio::time::Instant::now() >= hold_after {
                hold_after = tokio::time::Instant::now() + hold_interval;
                let hold = forge.pending_hold(review, tag).await;
                if hold.is_some() {
                    return Ok(hold);
                }
            }
            tokio::time::sleep(push::CHECK_POLL).await;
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
    landed_for(
        dir,
        targets,
        forge,
        review,
        base,
        progress,
        push::CHECK_TIMEOUT,
    )
    .await
}

/// The landing, with the cd wait budget as a seam so a test can exercise a
/// pending deployment without waiting the full check timeout.
async fn landed_for(
    dir: &Path,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    review: &ReviewRef,
    base: &str,
    progress: &mut Progress,
    deployment_budget: Duration,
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
            _ => read_with_backoff(|| push::watch_check(forge, review, tokio::time::sleep)).await?,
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
    let (deployment, deployment_pending) =
        deployment_for(forge, &merge, progress, deployment_budget).await?;
    if !deployment_pending {
        ensure!(
            deployment.commit == merge && deployment.conclusion.as_deref() == Some("success"),
            "deployment {} for {merge} did not succeed",
            deployment.url
        );
    }
    let main = format!("refs/heads/{base}");
    // The merge landed on the primary. Each other destination follows it by a
    // fast-forward that is read back; one that is ahead or diverged is
    // preserved, and the run reports both SHAs rather than overwriting it. A
    // mirror that cannot be reached, that refuses the push, or that has no
    // main only warns: the release is already delivered, and a mirror outage
    // must not fail the landing.
    let mut warnings: Vec<Value> = Vec::new();
    for url in targets
        .destinations
        .iter()
        .filter(|url| **url != targets.primary)
    {
        let existing = match remote_ref(dir, url, &main).await {
            Ok(existing) => existing,
            Err(error) => {
                let warning = format!("unreachable: {error:#}");
                warn_mirror(progress, &mut warnings, url, &warning)?;
                continue;
            }
        };
        let already_verified = progress.receipt.mirrors.get(url).is_some_and(|result| {
            result["after"].as_str() == Some(merge.as_str())
                && existing.as_deref() == Some(merge.as_str())
        });
        if already_verified {
            continue;
        }
        let parity = match mirror::fast_forward_at(dir, &targets.primary, url, &main, Some(&merge))
        {
            Ok(parity) => parity,
            Err(error) => {
                let warning = format!("rejected: {error:#}");
                warn_mirror(progress, &mut warnings, url, &warning)?;
                continue;
            }
        };
        progress
            .receipt
            .mirrors
            .insert(url.clone(), serde_json::to_value(&parity)?);
        progress.save()?;
        if let Some(why) = parity.explanation() {
            if parity.relation.is_none() {
                let warning = format!("no main: {why}");
                warn_mirror(progress, &mut warnings, url, &warning)?;
                continue;
            }
            anyhow::bail!("main parity unconfirmed for {merge}: {why}");
        }
    }
    for url in &targets.destinations {
        if warnings
            .iter()
            .any(|warning| warning["mirror"].as_str() == Some(url.as_str()))
        {
            continue;
        }
        ensure!(
            remote_ref(dir, url, &main).await?.as_deref() == Some(&merge),
            "main parity unconfirmed for {merge}"
        );
    }
    progress.receipt.verified = !deployment_pending;
    progress.save()?;
    Ok(
        json!({"merge":merge,"deployment":deployment,"deployment_pending":deployment_pending,"main":merge,"mirror":progress.receipt.mirrors,"warnings":warnings}),
    )
}

/// Record a non-fatal mirror outcome in the receipt and the run's warnings.
fn warn_mirror(
    progress: &mut Progress,
    warnings: &mut Vec<Value>,
    url: &str,
    warning: &str,
) -> Result<()> {
    progress.receipt.mirrors.insert(
        url.to_owned(),
        json!({"action": "warning", "warning": warning}),
    );
    warnings.push(json!({"mirror": url, "warning": warning}));
    progress.save()?;
    Ok(())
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
    budget: Duration,
) -> Result<(DeploymentRun, bool)> {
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
/// a failure between updating the mirrors and the authoritative review can resume.
async fn advance_review(
    dir: &Path,
    targets: &Targets,
    forge: &dyn ReleaseForge,
    topic: &str,
    saved: &ReviewRef,
    head: &str,
    progress: &mut Progress,
) -> Result<()> {
    planned_advance(
        dir,
        targets,
        forge,
        topic,
        saved,
        head,
        progress,
        |dir, head| {
            let dir = dir.to_owned();
            let head = head.to_owned();
            async move { bump::preflight_report(&dir, &head).await }
        },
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
    for url in &targets.destinations {
        let existing = remote_ref(dir, url, topic).await?;
        if existing.as_deref() == Some(head) {
            continue;
        }
        ensure!(
            existing.as_ref() == Some(old),
            "release topic changed on a recorded forge"
        );
        workspace::git(
            dir,
            &[
                "-c",
                "http.followRedirects=false",
                "push",
                "--no-follow-tags",
                "--",
                url,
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
    let Some(base_sha) = remote_ref(dir, &targets.reference, &base).await? else {
        for url in &targets.destinations {
            let heads = workspace::git(dir, &["ls-remote", "--heads", "--", url]).await?;
            ensure!(
                heads.trim().is_empty(),
                "reference default branch is missing while a destination has branches"
            );
        }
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
    fetch(dir, &targets.reference, &base).await?;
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
        let github = github_origin(dir, &targets.primary).await.is_some();
        let forgejo_gate = format!("{base_sha}:{}", super::repository::FORGEJO_GATE_WORKFLOW);
        if pin_at(dir, &base_sha)? == tag
            && (github
                || git(dir, &["cat-file", "-e", &forgejo_gate])?
                    .status
                    .success())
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
        Some(bump::prepare(dir, targets, &base_sha, tag, progress.scratch.as_deref()).await?)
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
    // produce a stale hold, so the flow proceeds straight to the landing's
    // mirror fast-forward.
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
            bump::verify_prepared(dir, &head).await?;
        }
        if mode.prepares() {
            bump::recheck_sessions(dir, &targets.destinations)?;
        }
        if github_origin(dir, &targets.primary).await.is_none() {
            if let Err(error) = verify_forgejo_review_audience(dir, &head).await {
                let proposed_host = canonical_staging_proposal(dir).await?;
                return Ok(audience_hold_row(&error, proposed_host));
            }
        }
        publish(dir, targets, &topic, &head, &base, &base_sha).await?;
        let request = ReviewRequest {
            head_branch: branch.clone(),
            base_branch: source.default_branch.clone(),
            title: format!("Update Navigator to {tag}"),
            body: String::new(),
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
        checks(forge, &review, &source.default_branch, tag).await
    };
    match check {
        Err(err) => {
            row["error"] = json!(format!("required checks for {head}: {err:#}"));
            if mode.prepares() {
                if let Ok(report) = bump::preflight_report(dir, &head).await {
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

    #[test]
    fn release_destination_checks_direct_urls_and_rejects_rewrites() -> Result<()> {
        let dir = tempfile::tempdir()?;
        git_text(dir.path(), &["init", "--quiet"])?;
        let url = "https://release-destination.example.invalid/owner/project";
        let destinations = [url.to_owned()];
        verify_git_destinations(dir.path(), &destinations)?;

        let prefix = "https://release-destination.example.invalid/";
        let fetch_rule = "url.https://other.example.invalid/.insteadOf";
        git_text(dir.path(), &["config", "--local", fetch_rule, prefix])?;
        assert!(verify_git_destinations(dir.path(), &destinations).is_err());
        git_text(dir.path(), &["config", "--local", "--unset", fetch_rule])?;

        let push_rule = "url.https://other.example.invalid/.pushInsteadOf";
        git_text(dir.path(), &["config", "--local", push_rule, prefix])?;
        assert!(verify_git_destinations(dir.path(), &destinations).is_err());

        let longer_prefix = "https://release-destination.example.invalid/owner/";
        let preserving_rule = format!("url.{longer_prefix}.pushInsteadOf");
        git_text(
            dir.path(),
            &["config", "--local", &preserving_rule, longer_prefix],
        )?;
        verify_git_destinations(dir.path(), &destinations)?;

        git_text(
            dir.path(),
            &["config", "--local", "--add", push_rule, longer_prefix],
        )?;
        assert!(verify_git_destinations(dir.path(), &destinations).is_err());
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

    /// ENG-1416 (A1): a fleet repository with an empty source reports a
    /// distinct attention row carrying the exact resume command.
    #[tokio::test]
    async fn an_empty_repository_names_its_scaffold_resume_command() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("sample");
        let reference = root.path().join("reference.git");
        let mirror = root.path().join("mirror.git");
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
        )?;
        git_text(
            root.path(),
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                mirror.to_str().unwrap(),
            ],
        )?;
        git_text(
            root.path(),
            &["init", "--quiet", "-b", "main", dir.to_str().unwrap()],
        )?;
        let targets = Targets {
            primary: reference.display().to_string(),
            reference: reference.display().to_string(),
            destinations: vec![mirror.display().to_string()],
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

    /// ENG-1464 (B1): with a single configured audience, a verified canonical
    /// staging host yields the rename proposal, and a failed verification
    /// leaves the row a plain per-repository hold.
    #[tokio::test]
    async fn a_verified_canonical_staging_host_is_proposed_and_an_unverified_one_is_not(
    ) -> Result<()> {
        use wiremock::matchers::{body_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        const CANONICAL: &str = "https://staging.vestaestateplanning.com";
        let server = MockServer::start().await;
        for (response, verified) in [(204, true), (409, false)] {
            Mock::given(method("POST"))
                .and(path("/auth/ci/forgejo/audience"))
                .and(body_json(json!({"audience": server.uri()})))
                .respond_with(ResponseTemplate::new(response))
                .mount(&server)
                .await;
            let manifest = manifest::parse(
                "version: \"1\"\nproject:\n  name: sample\n  host: https://staging-acme.vestaestateplanning.com\n  brand: vesta\n",
            )
            .map_err(anyhow::Error::msg)?;
            let probe = |host: String| {
                assert_eq!(host, CANONICAL, "only the registry canonical is verified");
                let base = server.uri();
                async move { probe_forgejo_audience(&base).await }
            };
            let proposal = canonical_staging_proposal_with(&manifest, probe).await?;
            let error = anyhow::anyhow!(
                "the Forgejo Actions audience does not match https://staging-acme.vestaestateplanning.com"
            );
            let row = audience_hold_row(&error, proposal);
            if verified {
                assert_eq!(row["status"], "held");
                assert_eq!(row["proposed_host"], CANONICAL);
            } else {
                assert!(row.get("proposed_host").is_none());
            }
            server.reset().await;
        }
        Ok(())
    }

    fn signed_topic(root: &Path, dir: &Path, origin: &Path, mirror: &Path) -> Result<String> {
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
        )?;
        git_text(
            root,
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
        )?;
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
        )?;
        git_text(dir, &["add", "navigator.yaml"])?;
        git_text(dir, &["commit", "-m", "Base"])?;
        git_text(dir, &["push", "origin", "main"])?;
        git_text(dir, &["switch", "-c", "release/2.0.0"])?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "version: '2.0.0'\nproject: sample\n",
        )?;
        git_text(dir, &["commit", "-am", "Release"])?;
        git_text(root, &["init", "--bare", mirror.to_str().unwrap()])?;
        for url in [origin, mirror] {
            git_text(
                dir,
                &[
                    "config",
                    "--add",
                    "remote.origin.pushurl",
                    url.to_str().unwrap(),
                ],
            )?;
        }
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
        )?;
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
        )?;
        git_text(
            dir,
            &[
                "push",
                "--quiet",
                origin,
                &format!("{merge}:refs/heads/main"),
            ],
        )?;
        Ok(merge)
    }

    async fn get_json(server: &MockServer, route: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn mock_review(
        server: &MockServer,
        prefix: &str,
        github: bool,
        head: &str,
        fail_once: bool,
    ) {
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
        if github {
            get_json(server,&format!("{repo}/rules/branches/main"),json!([{
                "type":"required_status_checks","parameters":{"required_status_checks":[{"context":"ci / ci"}]}
            }, {"type":"required_signatures"}, {
                "type":"pull_request","parameters":{"allowed_merge_methods":["squash"]}
            }])).await;
            get_json(
                server,
                &format!("{repo}/commits/{head}/check-runs"),
                json!({"check_runs":[{
                    "id":1,"name":"ci / ci","head_sha":head,"status":"completed","conclusion":"success"
                }]}),
            )
            .await;
        } else {
            get_json(server, &format!("{repo}/branch_protections/main"),json!({
                "enable_status_check":true,"status_check_contexts":[model::forgejo_governance::REQUIRED_CHECK_CONTEXT],
                "require_signed_commits":true,"apply_to_admins":true,"enable_push":false,"enable_push_whitelist":false
            })).await;
            get_json(server,&format!("{repo}/commits/{head}/status"),json!({
                "sha":head,"statuses":[{"id":1,"context":model::forgejo_governance::REQUIRED_CHECK_CONTEXT,"status":"success"}]
            })).await;
        }
        Mock::given(method("POST"))
            .and(path(&pulls))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = request.body_json().unwrap();
                let mut response = pull.clone();
                response["head"]["ref"] = body["head"].clone();
                response["base"]["ref"] = body["base"].clone();
                response["draft"] = json!(if github {
                    body["draft"] == true
                } else {
                    body["title"].as_str().unwrap().starts_with("WIP: ")
                });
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
        let mirror = repo.join("mirror.git");
        signed_topic(repo, &dir, &origin, &mirror)?;
        let origin = origin.to_str().unwrap();
        let targets = Targets {
            primary: origin.into(),
            reference: origin.into(),
            destinations: vec![origin.into()],
        };
        let server = MockServer::start().await;
        get_json(
            &server,
            "/repos/example/sample/rules/branches/main",
            json!([{"type":"required_signatures"},{"type":"pull_request",
                "parameters":{"allowed_merge_methods":["squash"]}}]),
        )
        .await;
        Mock::given(method("POST"))
            .and(path("/repos/example/sample/pulls"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "example", "sample", "test")?;
        let source = serde_json::from_value(json!({
            "archived":false,"default_branch":"main","full_name":"example/sample",
            "private":true,"permissions":{"push":true}
        }))?;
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
        assert!(format!("{error:#}").contains("does not require ci"));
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
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let primary = origin.to_str().unwrap();
        let targets = Targets {
            primary: primary.into(),
            reference: primary.into(),
            destinations: vec![primary.into()],
        };
        let server = MockServer::start().await;
        let rules = "/repos/example/sample/rules/branches/main";
        let retained = json!([
            {"type":"required_signatures"},
            {"type":"pull_request","parameters":{"allowed_merge_methods":["squash"]}}
        ]);
        let mut initial = retained.clone();
        initial.as_array_mut().unwrap().push(json!({
            "type":"required_status_checks","parameters":{"required_status_checks":[{"context":"ci / ci"}]}
        }));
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
            "/repos/example/sample/pulls/1",
            json!({
                "number":1,"html_url":"https://forge.example.test/pull/1","draft":true,
                "head":{"sha":head,"ref":"release/2.0.0"},"base":{"sha":"base","ref":"main"}
            }),
        )
        .await;

        let forge = GitHubForge::new(&server.uri(), "example", "sample", "test")?;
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
        assert!(format!("{error:#}").contains("does not require ci"));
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
    async fn a_mirror_requires_affirmative_identity_privacy_and_write_access() -> Result<()> {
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
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: mirror.to_str().unwrap().into(),
            destinations: vec![
                origin.to_str().unwrap().into(),
                mirror.to_str().unwrap().into(),
            ],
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
        // A mirror with no main warns; the delivered release still verifies.
        let delivery = landed(&dir, &targets, &forge, &review, "main", &mut progress).await?;
        assert_eq!(delivery["main"], merge);
        assert_eq!(delivery["warnings"][0]["mirror"], mirror.to_str().unwrap());
        assert!(
            delivery["warnings"][0]["warning"]
                .as_str()
                .is_some_and(|warning| warning.contains("no main")),
            "{delivery}"
        );
        assert_eq!(
            progress.receipt.deployments[0].conclusion.as_deref(),
            Some("failure")
        );
        git_text(&dir, &["push", mirror.to_str().unwrap(), "main"])?;
        let delivery = landed(&dir, &targets, &forge, &review, "main", &mut progress).await?;
        assert_eq!(delivery["main"], merge);
        assert_eq!(delivery["deployment"]["commit"], merge);
        assert!(delivery["warnings"].as_array().is_some_and(Vec::is_empty));
        Ok(())
    }

    /// ENG-1497: an already squash-merged review is the authority on
    /// delivery — the flow proceeds straight to the mirror fast-forward
    /// instead of re-polling the topic's checks and exiting held.
    #[tokio::test]
    // The merged-review narrative reads best linearly: signed topic, merge
    // off-band, one resume, mirror fast-forward — no step repeats.
    #[allow(clippy::too_many_lines)]
    async fn an_already_merged_review_lands_the_mirrors_instead_of_exiting_held() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let merge = squash_merged_main(&dir, origin.to_str().unwrap())?;
        let base = git_text(&dir, &["rev-parse", "origin/main"])?;
        // The mirror tracks main at the base so the landing fast-forwards
        // it to the merge; a mirror with no branch at all is a warning.
        git_text(
            &dir,
            &[
                "push",
                "--quiet",
                mirror.to_str().unwrap(),
                &format!("{base}:refs/heads/main"),
            ],
        )?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: origin.to_str().unwrap().into(),
            destinations: vec![
                origin.to_str().unwrap().into(),
                mirror.to_str().unwrap().into(),
            ],
        };
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into())?;
        let repo = "/api/v1/repos/example/sample";
        let pull = json!({
            "number":1,"html_url":"https://forge.example.test/pull/1",
            "head":{"sha":head,"ref":"release/2.0.0","repo":{"full_name":"example/sample"}},
            "base":{"sha":"base","ref":"main"},"draft":false,"merged":true,
            "merge_commit_sha":merge,"mergeable":false
        });
        get_json(
            &server,
            repo,
            json!({
                "archived":false,"default_branch":"main","full_name":"example/sample",
                "private":true,"permissions":{"push":true},
                "allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":false,
                "allow_rebase_explicit":false,"allow_fast_forward_only_merge":false
            }),
        )
        .await;
        get_json(&server, &format!("{repo}/pulls"), json!([pull.clone()])).await;
        get_json(&server, &format!("{repo}/pulls/1"), pull).await;
        get_json(
            &server,
            &format!("{repo}/branch_protections/main"),
            json!({
                "enable_status_check":true,"status_check_contexts":[model::forgejo_governance::REQUIRED_CHECK_CONTEXT],
                "require_signed_commits":true,"apply_to_admins":true,"enable_push":false,"enable_push_whitelist":false
            }),
        )
        .await;
        // A merged review's checks are never re-polled: the topic head's
        // required check reads stale. expect(0) fails verification if the
        // flow asks for it anyway.
        Mock::given(method("GET"))
            .and(path(format!("{repo}/commits/{head}/status")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "sha":head,
                "statuses":[{"id":1,"context":model::forgejo_governance::REQUIRED_CHECK_CONTEXT,"status":"failure"}]
            })))
            .expect(0)
            .mount(&server)
            .await;
        get_json(
            &server,
            &format!("{repo}/actions/runs"),
            json!({"workflow_runs":[{"id":1,"index_in_repo":1,
            "commit_sha":merge,"workflow_id":"cd.yml","event":"push","html_url":"https://example.test/runs/1","status":"success"}]}),
        )
        .await;
        get_json(
            &server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        let source = serde_json::from_value(json!({
            "archived":false,"default_branch":"main","full_name":"example/sample",
            "private":true,"permissions":{"push":true}
        }))?;
        let mut progress = Progress::default();
        let row = review(
            &dir,
            "2.0.0",
            &targets,
            &forge,
            &source,
            Mode::Bump { draft: false },
            &mut progress,
        )
        .await?;
        assert_ne!(row["status"], json!("held"), "{row}");
        assert!(row.get("error").is_none(), "{row}");
        assert_eq!(row["delivery"]["main"], merge);
        assert_eq!(row["delivery"]["deployment"]["commit"], merge);
        assert_eq!(
            remote_ref(&dir, mirror.to_str().unwrap(), "refs/heads/main").await?,
            Some(merge.clone())
        );
        server.verify().await;
        Ok(())
    }

    /// ENG-1497: a cd run still executing when the poll budget runs out is
    /// pending, not failed — the merged release's mirrors still follow, the
    /// receipt stays unverified, and a later resume verifies the concluded
    /// run without re-fast-forwarding anything.
    #[tokio::test]
    async fn an_in_progress_deployment_run_is_pending_not_failed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let merge = squash_merged_main(&dir, origin.to_str().unwrap())?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: origin.to_str().unwrap().into(),
            destinations: vec![
                origin.to_str().unwrap().into(),
                mirror.to_str().unwrap().into(),
            ],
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
        let delivery = landed_for(
            &dir,
            &targets,
            &forge,
            &review,
            "main",
            &mut progress,
            Duration::from_millis(300),
        )
        .await?;
        assert_eq!(delivery["main"], merge);
        assert_eq!(delivery["deployment_pending"], json!(true));
        assert!(!progress.receipt.verified);
        assert_eq!(
            progress.receipt.deployments.last().unwrap().conclusion,
            None
        );
        // The cd run concludes; the same receipt resumes to a verified
        // delivery, and the already fast-forwarded mirror is not moved again.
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

    /// ENG-1418: a mirror that cannot be reached or that refuses the
    /// fast-forward leaves the delivered release verified with a visible
    /// warning; it never fails the landing.
    #[tokio::test]
    async fn an_unreachable_or_refusing_mirror_warns_and_does_not_fail_the_landing() -> Result<()> {
        for refusing in [false, true] {
            let temp = tempfile::tempdir()?;
            let dir = temp.path().join("sample");
            let origin = temp.path().join("origin.git");
            let mirror_repo = temp.path().join("mirror.git");
            let head = signed_topic(temp.path(), &dir, &origin, &mirror_repo)?;
            let (origin_url, mirror_url) =
                (origin.to_str().unwrap(), mirror_repo.to_str().unwrap());
            git_text(&dir, &["push", mirror_url, "main"])?;
            let base = git_text(&dir, &["rev-parse", "main"])?;
            if refusing {
                // Branch protection in miniature: the mirror refuses pushes.
                std::fs::write(
                    mirror_repo.join("hooks/pre-receive"),
                    "#!/bin/sh\necho 'protected' >&2\nexit 1\n",
                )?;
                std::fs::set_permissions(
                    mirror_repo.join("hooks/pre-receive"),
                    std::os::unix::fs::PermissionsExt::from_mode(0o755),
                )?;
            }
            let mirror_before = git_text(&mirror_repo, &["rev-parse", "refs/heads/main"])?;
            // The review merges on the primary: origin's main moves to the release.
            git_text(&dir, &["push", origin_url, "release/2.0.0:main"])?;
            let mirror = if refusing {
                mirror_url.to_owned()
            } else {
                // An unreachable mirror: a path that holds no repository.
                temp.path().join("absent.git").to_str().unwrap().to_owned()
            };
            let targets = Targets {
                primary: origin_url.into(),
                reference: origin_url.into(),
                destinations: vec![origin_url.into(), mirror.clone()],
            };
            let review = ReviewRef {
                number: 1,
                head_sha: head.clone(),
                url: "https://example.test/pull/1".into(),
            };
            let server = MockServer::start().await;
            let forge = merged_forge(&server, &head, &head).await;
            let delivery = landed(
                &dir,
                &targets,
                &forge,
                &review,
                "main",
                &mut Progress::default(),
            )
            .await?;
            assert_eq!(delivery["main"], head);
            assert_eq!(delivery["mirror"][&mirror]["action"], "warning");
            let warning = delivery["warnings"][0]["warning"].as_str().unwrap();
            if refusing {
                assert!(warning.contains("rejected"), "{warning}");
                assert_eq!(
                    git_text(&mirror_repo, &["rev-parse", "refs/heads/main"])?,
                    mirror_before,
                    "a refusing mirror is never overwritten"
                );
            } else {
                assert!(warning.contains("unreachable"), "{warning}");
            }
            assert_ne!(base, head);
        }
        Ok(())
    }

    /// A forge whose review is merged at `merge` with a successful `cd` run.
    async fn merged_forge(server: &MockServer, head: &str, merge: &str) -> ForgejoForge {
        let forge = ForgejoForge::new(&server.uri(), "example/sample", "test".into()).unwrap();
        let repo = "/api/v1/repos/example/sample";
        get_json(server, &format!("{repo}/pulls/1"),json!({
            "number":1,"html_url":"https://example.test/pull/1","head":{"sha":head,"ref":"release/2.0.0"},
            "base":{"sha":merge,"ref":"main"},"draft":false,"merged":true,"merge_commit_sha":merge,"mergeable":false
        })).await;
        get_json(
            server,
            &format!("{repo}/actions/runs"),
            json!({"workflow_runs":[{"id":1,"index_in_repo":1,"commit_sha":merge,
            "workflow_id":"cd.yml","event":"push","html_url":"https://example.test/runs/1","status":"success"}]}),
        )
        .await;
        get_json(
            server,
            &format!("{repo}/actions/tasks"),
            json!({"workflow_runs":[]}),
        )
        .await;
        forge
    }

    /// ENG-1418: after the authoritative merge, a mirror that is behind is
    /// fast-forwarded in the same run and read back; one that is diverged is
    /// preserved and the run names both SHAs.
    #[tokio::test]
    async fn a_landing_fast_forwards_a_behind_mirror_and_preserves_a_diverged_one() -> Result<()> {
        for diverged in [false, true] {
            let temp = tempfile::tempdir()?;
            let dir = temp.path().join("sample");
            let origin = temp.path().join("origin.git");
            let mirror_repo = temp.path().join("mirror.git");
            let head = signed_topic(temp.path(), &dir, &origin, &mirror_repo)?;
            let (origin_url, mirror_url) =
                (origin.to_str().unwrap(), mirror_repo.to_str().unwrap());
            git_text(&dir, &["push", mirror_url, "main"])?;
            let base = git_text(&dir, &["rev-parse", "main"])?;
            if diverged {
                git_text(&dir, &["switch", "--quiet", "-c", "mirror-only", "main"])?;
                std::fs::write(dir.join("mirror-only"), "x")?;
                git_text(&dir, &["add", "mirror-only"])?;
                git_text(&dir, &["commit", "-m", "Mirror only"])?;
                git_text(&dir, &["push", mirror_url, "mirror-only:main"])?;
                git_text(&dir, &["switch", "--quiet", "main"])?;
            }
            let mirror_before = git_text(&mirror_repo, &["rev-parse", "refs/heads/main"])?;
            // The review merges on the primary: origin's main moves to the release.
            git_text(&dir, &["push", origin_url, "release/2.0.0:main"])?;
            let targets = Targets {
                primary: origin_url.into(),
                reference: origin_url.into(),
                destinations: vec![origin_url.into(), mirror_url.into()],
            };
            let review = ReviewRef {
                number: 1,
                head_sha: head.clone(),
                url: "https://example.test/pull/1".into(),
            };
            let server = MockServer::start().await;
            let forge = merged_forge(&server, &head, &head).await;
            let outcome = landed(
                &dir,
                &targets,
                &forge,
                &review,
                "main",
                &mut Progress::default(),
            )
            .await;
            if diverged {
                let error = outcome.unwrap_err().to_string();
                assert!(error.contains("diverged"), "{error}");
                assert!(
                    error.contains(&mirror_before) && error.contains(&head),
                    "{error}"
                );
                assert_eq!(
                    git_text(&mirror_repo, &["rev-parse", "refs/heads/main"])?,
                    mirror_before,
                    "a diverged mirror is never overwritten"
                );
            } else {
                let delivery = outcome?;
                assert_eq!(delivery["main"], head);
                assert_eq!(delivery["mirror"][mirror_url]["action"], "fast-forwarded");
                assert_eq!(delivery["mirror"][mirror_url]["relation"], "behind");
                assert_eq!(delivery["mirror"][mirror_url]["after"], head);
                assert_eq!(
                    git_text(&mirror_repo, &["rev-parse", "refs/heads/main"])?,
                    head
                );
                assert_ne!(base, head);
            }
        }
        Ok(())
    }

    /// ENG-1418: a closed Project is skipped by name with its reason, and an
    /// open one and one that declares `no_live_row` proceed. Unavailable
    /// live status holds the next review.
    #[tokio::test]
    // The merged-review narrative reads best linearly: signed topic, merge
    // off-band, one resume, mirror fast-forward — no step repeats.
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
            assert_eq!(
                skip_reason(dir, &mut live).await.unwrap(),
                None,
                "{}",
                dir.display()
            );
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
    async fn a_divergent_mirror_preserves_all_topic_refs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let topic = "refs/heads/release/2.0.0";
        git_text(
            &dir,
            &["push", mirror.to_str().unwrap(), &format!("main:{topic}")],
        )?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: mirror.to_str().unwrap().into(),
            destinations: vec![
                origin.to_str().unwrap().into(),
                mirror.to_str().unwrap().into(),
            ],
        };
        assert!(proposal(&dir, &targets, topic)
            .await
            .unwrap_err()
            .to_string()
            .contains("divergent"));
        assert_eq!(remote_ref(&dir, &targets.primary, topic).await?, None);
        assert_eq!(
            remote_ref(&dir, &targets.reference, topic).await?,
            Some(git_text(&dir, &["rev-parse", "main"])?)
        );
        Ok(())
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
        assert!(checks(&forge, &review, "main", "26.12.2")
            .await
            .unwrap_err()
            .to_string()
            .contains("another commit"));
        assert!(checks(&forge, &review, "main", "26.12.2").await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn both_forges_resume_a_signed_topic_after_an_interruption() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let before = git_text(&dir, &["diff", "--cached"])?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: mirror.to_str().unwrap().into(),
            destinations: vec![
                mirror.to_str().unwrap().into(),
                origin.to_str().unwrap().into(),
            ],
        };
        git_text(&dir, &["push", mirror.to_str().unwrap(), "main"])?;

        for github in [true, false] {
            let server = MockServer::start().await;
            let (forge, prefix): (Box<dyn ReleaseForge>, _) = if github {
                (
                    Box::new(GitHubForge::new(
                        &server.uri(),
                        "example",
                        "sample",
                        "test",
                    )?),
                    "",
                )
            } else {
                (
                    Box::new(ForgejoForge::new(
                        &server.uri(),
                        "example/sample",
                        "test".into(),
                    )?),
                    "/api/v1",
                )
            };
            mock_review(&server, prefix, github, &head, true).await;
            let source = forge.source().await?;
            source.writable()?;
            // Recover after just the first of the topic pushes reached its destination.
            git_text(&dir, &["push", mirror.to_str().unwrap(), "release/2.0.0"])?;
            let mut progress = Progress::default();
            assert!(review(
                &dir,
                "2.0.0",
                &targets,
                forge.as_ref(),
                &source,
                Mode::Prepared { land: false },
                &mut progress
            )
            .await
            .is_err());
            let first = review(
                &dir,
                "2.0.0",
                &targets,
                forge.as_ref(),
                &source,
                Mode::Prepared { land: false },
                &mut progress,
            )
            .await?;
            let second = review(
                &dir,
                "2.0.0",
                &targets,
                forge.as_ref(),
                &source,
                Mode::Prepared { land: false },
                &mut progress,
            )
            .await?;
            assert_eq!(first, second);
            assert_eq!(second["draft"], true);
            assert_eq!(second["head"], head);
            assert_eq!(git_text(&dir, &["diff", "--cached"])?, before);
            assert_eq!(git_text(&dir, &["branch", "--show-current"])?, "main");
            assert_eq!(
                git_text(&mirror, &["rev-parse", "refs/heads/release/2.0.0"])?,
                head
            );
            assert_eq!(second["checks"], "passed");
            git_text(
                &dir,
                &[
                    "push",
                    "--delete",
                    origin.to_str().unwrap(),
                    "release/2.0.0",
                ],
            )?;
        }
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
            let mirror = repo.join("mirror.git");
            let signed_head = signed_topic(&repo, &dir, &origin, &mirror)?;
            let primary = origin.to_str().unwrap().to_owned();
            let secondary = mirror.to_str().unwrap().to_owned();
            let targets = Targets {
                primary: primary.clone(),
                reference: secondary.clone(),
                destinations: vec![primary.clone(), secondary.clone()],
            };
            git_text(&dir, &["push", &secondary, "main"])?;
            let server = MockServer::start().await;
            mock_review(&server, "/api/v1", false, &signed_head, false).await;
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
            assert_eq!(row["delivery"]["mirror"][&secondary]["after"], merge);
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
            assert_eq!(
                repeated["delivery"]["mirror"][&secondary]["action"],
                "fast-forwarded"
            );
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
        )?;
        git_text(dir, &["commit", "-am", "pinned"])?;
        let sha = git_text(dir, &["rev-parse", "HEAD"])?;
        assert_eq!(pin_at(dir, &sha)?, "1.0.0");
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_reference_is_empty_until_another_destination_has_branches() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let empty = temp.path().join("empty.git");
        let full = temp.path().join("full.git");
        let checkout = temp.path().join("checkout");
        git_text(
            temp.path(),
            &["init", "--bare", "-b", "main", empty.to_str().unwrap()],
        )?;
        git_text(
            temp.path(),
            &["init", "-b", "main", checkout.to_str().unwrap()],
        )?;
        git_identity(&checkout)?;
        std::fs::write(checkout.join("note"), "one\n")?;
        git_text(&checkout, &["add", "note"])?;
        git_text(&checkout, &["commit", "-m", "one"])?;
        git_text(temp.path(), &["init", "--bare", full.to_str().unwrap()])?;
        git_text(
            &checkout,
            &["remote", "add", "full", full.to_str().unwrap()],
        )?;
        git_text(&checkout, &["push", "full", "main"])?;
        let forge = ForgejoForge::new(
            "https://forge.example.test/",
            "example/sample",
            "test".into(),
        )?;
        let row = review(
            &checkout,
            "1.0.0",
            &Targets {
                primary: empty.to_str().unwrap().into(),
                reference: empty.to_str().unwrap().into(),
                destinations: vec![empty.to_str().unwrap().into()],
            },
            &forge,
            &source("example/sample", false, true, true),
            Mode::Prepared { land: false },
            &mut Progress::default(),
        )
        .await?;
        assert_eq!(row["status"], "needs scaffold resume");
        assert!(row["resume"]
            .as_str()
            .unwrap()
            .starts_with("navigator project scaffold --resume "));
        let error = review(
            &checkout,
            "1.0.0",
            &Targets {
                primary: empty.to_str().unwrap().into(),
                reference: empty.to_str().unwrap().into(),
                destinations: vec![
                    empty.to_str().unwrap().into(),
                    full.to_str().unwrap().into(),
                ],
            },
            &forge,
            &source("example/sample", false, true, true),
            Mode::Prepared { land: false },
            &mut Progress::default(),
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("reference default branch is missing"));
        assert!(
            remote_ref(&checkout, empty.to_str().unwrap(), "refs/heads/main")
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn proposal_refuses_a_divergent_topic_and_fetches_a_missing_local_one() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("checkout");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        git_text(
            temp.path(),
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
        )?;
        git_text(temp.path(), &["init", "--bare", mirror.to_str().unwrap()])?;
        git_text(temp.path(), &["init", "-b", "main", dir.to_str().unwrap()])?;
        git_identity(&dir)?;
        std::fs::write(dir.join("note"), "base\n")?;
        git_text(&dir, &["add", "note"])?;
        git_text(&dir, &["commit", "-m", "base"])?;
        git_text(&dir, &["remote", "add", "origin", origin.to_str().unwrap()])?;
        git_text(&dir, &["push", "origin", "main"])?;
        git_text(&dir, &["push", mirror.to_str().unwrap(), "main"])?;
        git_text(&dir, &["switch", "-c", "release/1.0.0"])?;
        std::fs::write(dir.join("note"), "topic\n")?;
        git_text(&dir, &["commit", "-am", "topic"])?;
        let head = git_text(&dir, &["rev-parse", "HEAD"])?;
        git_text(&dir, &["push", "origin", "release/1.0.0"])?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: origin.to_str().unwrap().into(),
            destinations: vec![
                origin.to_str().unwrap().into(),
                mirror.to_str().unwrap().into(),
            ],
        };
        let topic = "refs/heads/release/1.0.0";
        assert_eq!(
            proposal(&dir, &targets, topic).await?.as_deref(),
            Some(head.as_str())
        );
        git_text(&dir, &["commit", "--allow-empty", "-m", "diverge"])?;
        git_text(
            &dir,
            &["push", mirror.to_str().unwrap(), "HEAD:release/1.0.0"],
        )?;
        git_text(&dir, &["reset", "--hard", &head])?;
        let error = proposal(&dir, &targets, topic).await.unwrap_err();
        assert!(error.to_string().contains("divergent release topic"));
        git_text(&dir, &["switch", "main"])?;
        git_text(&dir, &["update-ref", "-d", topic])?;
        git_text(&dir, &["push", mirror.to_str().unwrap(), ":release/1.0.0"])?;
        assert_eq!(
            proposal(&dir, &targets, topic).await?.as_deref(),
            Some(head.as_str())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_fleet_run_refuses_an_unusable_staging_project_before_any_review() -> Result<()> {
        let _login = crate::projects::test_login::signed_in("https://staging.example.test").await;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let outside = tempfile::tempdir()?;
        let staging = outside.path().join("canary");
        std::fs::create_dir(&staging)?;
        let refusal = |result: Result<bool>| result.unwrap_err().to_string();
        assert!(
            refusal(run(Some(&root), "bad", false, false, &staging, true).await)
                .contains("release version")
        );
        assert!(
            refusal(run(Some(&root), "2.0.0", false, false, &root, true).await)
                .contains("separate staging Project")
        );
        assert!(
            refusal(run(Some(&root), "2.0.0", false, false, &staging, true).await)
                .contains("needs navigator.yaml")
        );
        std::fs::write(
            staging.join("navigator.yaml"),
            "project:\n  host: https://firm.example.test\n  name: canary\n",
        )?;
        assert!(
            refusal(run(Some(&root), "2.0.0", false, false, &staging, true).await)
                .contains("staging deployment")
        );
        std::fs::write(
            staging.join("navigator.yaml"),
            "project:\n  host: staging.example.test\n  name: canary\n",
        )?;
        assert!(run(Some(&root), "2.0.0", false, false, &staging, true).await?);
        let file = root.join("file");
        std::fs::write(&file, "")?;
        assert!(
            refusal(run(Some(&file), "2.0.0", false, false, &staging, true).await)
                .contains("not a directory")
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
        verify_forgejo_review_audience(dir, &production).await?;
        let other = commit("project:\n  host: https://staging.example.test\n  name: other\n")?;
        std::fs::write(
            dir.join("navigator.yaml"),
            "project:\n  host: https://staging.example.test\n  name: sample\n",
        )?;
        let error = verify_forgejo_review_audience(dir, &other)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("changes the verified Project"),
            "{error:#}"
        );
        std::fs::write(dir.join("navigator.yaml"), "project: sample\n")?;
        verify_forgejo_review_audience(dir, &other).await?;
        assert!(staging_host("https://staging.example.test"));
        assert!(!staging_host("not a url"));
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
                "repository_remotes": { "origin": primary, "github": null, "forgejo": null,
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
        )?;
        let ledger = Ledger::open(temp.path(), "2.0.0")?;
        let review = |mode| review_checkout(&dir, "2.0.0", false, mode, &ledger);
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
        )?;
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
    /// `blobs/` pointers, fast-forwarding every recorded forge without a
    /// force-push, and preserving the prior review on the moved checkpoint;
    /// a checkpointed advance resumes without re-deriving the delta, and a
    /// tracked-file change or a client-visible pointer is refused.
    #[allow(clippy::too_many_lines)] // The regression walks the whole ordered advance sequence.
    #[tokio::test]
    async fn an_approved_pointer_advance_moves_the_same_review_without_force() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("sample");
        let origin = temp.path().join("origin.git");
        let mirror = temp.path().join("mirror.git");
        let head = signed_topic(temp.path(), &dir, &origin, &mirror)?;
        let targets = Targets {
            primary: origin.to_str().unwrap().into(),
            reference: mirror.to_str().unwrap().into(),
            destinations: vec![
                mirror.to_str().unwrap().into(),
                origin.to_str().unwrap().into(),
            ],
        };
        let topic = "refs/heads/release/2.0.0";
        git_text(&dir, &["push", origin.to_str().unwrap(), topic])?;
        git_text(&dir, &["push", mirror.to_str().unwrap(), topic])?;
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
            .and(path("/repos/example/sample/pulls/1"))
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
            .and(path("/repos/example/sample/pulls/1"))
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
            .and(path("/repos/example/sample/pulls/1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "number": 1, "html_url": "https://forge.example.test/pull/1",
                "head": {"sha": head, "ref": topic, "repo": {"full_name": "example/sample"}},
                "base": {"sha": "base", "ref": "main"},
                "draft": false, "merged": false, "mergeable": false
            })))
            .up_to_n_times(3)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "example", "sample", "test")?;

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

        // Every recorded forge fast-forwarded, never forced.
        for url in [origin.to_str().unwrap(), mirror.to_str().unwrap()] {
            assert_eq!(
                git_text(&dir, &["ls-remote", "--refs", "--", url, topic])?
                    .split('\t')
                    .next()
                    .unwrap(),
                advanced
            );
        }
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
        )?;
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
        )?;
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
        )?;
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
        git_text(&dir, &["switch", "-q", "release/2.0.0"])?;
        for url in [origin.to_str().unwrap(), mirror.to_str().unwrap()] {
            assert_eq!(
                git_text(&dir, &["ls-remote", "--refs", "--", url, topic])?
                    .split('\t')
                    .next()
                    .unwrap(),
                advanced,
                "refused advances never pushed"
            );
        }
        Ok(())
    }
}
