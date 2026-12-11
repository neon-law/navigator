//! The GitHub backend for the landing lane's forge seam.
//!
//! Everything GitHub-specific about the lane lives behind this file: the
//! check reported as `<caller job> / <called job>` is carried through as the
//! forge names it, and auto-merge is both armed and read back, because
//! GitHub only queues a merge that is still waiting on something — arming a
//! request that merges now fails with "clean status", and the direct,
//! sha-pinned merge that covers that case is the same escape
//! `devx::github_auto_merge` uses for the operator verb.

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use super::forge::{
    ArmOutcome, CheckVerdict, DeploymentJob, DeploymentRun, Forge, ReviewRef, ReviewRequest,
};
use super::lifecycle::{git_text, github_token};

const API_VERSION: &str = "2022-11-28";

/// Conclusions that end a check run badly. Everything else with a conclusion
/// (`success`, `skipped`, `neutral`, `stale`) lets the request go on merging.
const FAILURE_CONCLUSIONS: &[&str] = &[
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "startup_failure",
];

pub struct GitHubForge {
    http: reqwest::Client,
    api_base: String,
    owner: String,
    name: String,
}

impl GitHubForge {
    /// A client against an explicit API base.
    pub fn new(api_base: &str, owner: &str, name: &str, token: &str) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            ACCEPT,
            "application/vnd.github+json"
                .parse()
                .expect("invariant: a literal header value parses"),
        );
        headers.insert(
            reqwest::header::HeaderName::from_static("x-github-api-version"),
            API_VERSION
                .parse()
                .expect("invariant: a literal version parses"),
        );
        headers.insert(
            AUTHORIZATION,
            format!("Bearer {token}")
                .parse()
                .context("encode GitHub authorization header")?,
        );
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .context("build GitHub HTTP client")?;
        Ok(Self {
            http,
            api_base: api_base.trim_end_matches('/').to_string(),
            owner: owner.to_string(),
            name: name.to_string(),
        })
    }

    /// A client for a Project checkout: the owner and repository come from
    /// the checkout's `origin` remote, the token from the environment or
    /// `gh auth token` — the same resolution every other GitHub-speaking
    /// verb uses.
    pub async fn from_checkout(dir: &std::path::Path) -> Result<Self> {
        let remote = git_text(dir, &["remote", "get-url", "origin"])
            .context("read the checkout's origin remote; run from a Project repository")?;
        let (owner, name) = super::lifecycle::github_origin(dir, &remote)
            .await
            .context("origin must resolve to a GitHub repository")?;
        let token = github_token()?;
        Self::new("https://api.github.com", &owner, &name, &token)
    }

    pub(super) async fn archive_state(&self) -> Result<super::archive::ForgeState> {
        let source = super::release_review::ReleaseForge::source(self).await?;
        let archived = source.archive_state(&format!("{}/{}", self.owner, self.name))?;
        let branch: super::archive::MainBranch =
            self.get_json(&self.repo_path("branches/main")).await?;
        branch.state(archived)
    }

    pub(super) async fn set_archived(&self) -> Result<()> {
        let (status, _) = self
            .write_json(
                reqwest::Method::PATCH,
                &self.repo_path(""),
                &json!({"archived":true}),
            )
            .await?;
        anyhow::ensure!(
            (200..300).contains(&status),
            "GitHub repository archive failed: HTTP {status}"
        );
        Ok(())
    }

    pub(super) async fn review_page(&self, page: usize) -> Result<Vec<super::reviews::Review>> {
        self.get_json(&self.repo_path(&format!("pulls?state=open&per_page=50&page={page}")))
            .await
    }

    /// Read an authoritative merged review before reconciling its mirror.
    pub async fn merged_review(&self, number: u64) -> Result<(String, String, String)> {
        #[derive(Deserialize)]
        struct MergedReview {
            merged: bool,
            merge_commit_sha: Option<String>,
            head: MergedHead,
            base: PullBase,
        }
        #[derive(Deserialize)]
        struct MergedHead {
            sha: String,
            #[serde(rename = "ref")]
            branch: String,
            repo: Option<Repository>,
        }
        #[derive(Deserialize)]
        struct Repository {
            full_name: String,
        }
        let pull: MergedReview = self
            .get_json(&self.repo_path(&format!("pulls/{number}")))
            .await?;
        anyhow::ensure!(
            pull.merged && pull.base.git_ref == "main",
            "review is not merged into main"
        );
        anyhow::ensure!(
            pull.head.repo.is_some_and(|repo| repo
                .full_name
                .eq_ignore_ascii_case(&format!("{}/{}", self.owner, self.name))),
            "review head belongs to another repository"
        );
        anyhow::ensure!(pull.head.branch != "main", "refusing to delete main");
        Ok((
            pull.head.branch,
            pull.head.sha,
            pull.merge_commit_sha
                .context("merged review has no merge commit")?,
        ))
    }

    fn repo_path(&self, suffix: &str) -> String {
        let suffix = suffix.trim_start_matches('/');
        if suffix.is_empty() {
            format!("/repos/{}/{}", self.owner, self.name)
        } else {
            format!("/repos/{}/{}/{}", self.owner, self.name, suffix)
        }
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let url = format!("{}{}", self.api_base, path);
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {path}"))?;
        let refusal = response.error_for_status_ref().err();
        let body = response
            .text()
            .await
            .with_context(|| format!("read the response body of GET {path}"))?;
        if let Some(error) = refusal {
            let status = error
                .status()
                .context("GitHub HTTP error omitted its status")?;
            return Err(error.without_url())
                .with_context(|| format!("GET {path} returned {status}: {}", snippet(&body)));
        }
        serde_json::from_str(&body).with_context(|| format!("parse the response of GET {path}"))
    }

    /// Write a JSON body and answer with the status and body text, for the
    /// callers that must branch on GitHub's own error wording.
    async fn write_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<(u16, String)> {
        let url = format!("{}{}", self.api_base, path);
        let response = self
            .http
            .request(method.clone(), &url)
            .json(body)
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .with_context(|| format!("read the response body of {method} {path}"))?;
        Ok((status, text))
    }
    /// Find a merged review that identifies this exact source branch and commit.
    /// GitHub's list endpoint filters by owner and branch, and the response
    /// identifies the full source repository and the merge timestamp.
    pub(super) async fn merged_review_for_head(
        &self,
        branch: &str,
        base: &str,
        sha: &str,
    ) -> Result<Option<u64>> {
        #[derive(Deserialize)]
        struct ReviewedRepository {
            full_name: String,
        }

        #[derive(Deserialize)]
        struct ReviewedHead {
            sha: String,
            #[serde(rename = "ref")]
            git_ref: String,
            repo: Option<ReviewedRepository>,
        }

        #[derive(Deserialize)]
        struct ClosedReview {
            number: u64,
            merged_at: Option<String>,
            head: ReviewedHead,
            base: PullBase,
        }

        let head = format!("{}:{branch}", self.owner);
        let repository = format!("{}/{}", self.owner, self.name);
        let mut page = 1_u32;
        loop {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("state", "closed")
                .append_pair("base", base)
                .append_pair("head", &head)
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string())
                .finish();
            let pulls: Vec<ClosedReview> = self
                .get_json(&self.repo_path(&format!("pulls?{query}")))
                .await?;
            if let Some(pull) = pulls.iter().find(|pull| {
                pull.merged_at.is_some()
                    && pull.base.git_ref == base
                    && pull.head.sha == sha
                    && pull.head.git_ref == branch
                    && pull
                        .head
                        .repo
                        .as_ref()
                        .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&repository))
            }) {
                return Ok(Some(pull.number));
            }
            if pulls.len() < 100 {
                return Ok(None);
            }
            page = page
                .checked_add(1)
                .context("GitHub pull request page overflow")?;
        }
    }

    async fn workflow_run(
        &self,
        merge_commit: &str,
        workflow: &str,
        event: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>> {
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            id: u64,
            html_url: String,
            head_sha: String,
            event: String,
            status: String,
            conclusion: Option<String>,
        }
        #[derive(Deserialize)]
        struct Jobs {
            jobs: Vec<Job>,
        }
        #[derive(Deserialize)]
        struct Job {
            name: String,
            conclusion: Option<String>,
        }
        let runs: Runs = self
            .get_json(&self.repo_path(&format!(
                "actions/workflows/{workflow}/runs?head_sha={merge_commit}&event={event}&per_page=100"
            )))
            .await?;
        let Some(run) = runs
            .workflow_runs
            .into_iter()
            .filter(|run| {
                run.head_sha == merge_commit
                    && run.event == event
                    && saved_url.is_none_or(|url| run.html_url == url)
            })
            .max_by_key(|run| run.id)
        else {
            return Ok(None);
        };
        let mut jobs = Vec::new();
        let mut page = 1;
        loop {
            let batch: Jobs = self
                .get_json(&self.repo_path(&format!(
                    "actions/runs/{}/jobs?filter=latest&per_page=100&page={page}",
                    run.id
                )))
                .await?;
            let count = batch.jobs.len();
            jobs.extend(batch.jobs.into_iter().map(|job| DeploymentJob {
                name: job.name,
                conclusion: job.conclusion,
            }));
            if count < 100 {
                break;
            }
            page += 1;
        }
        Ok(Some(DeploymentRun {
            url: run.html_url,
            commit: run.head_sha,
            conclusion: if run.status == "completed" {
                run.conclusion
            } else {
                None
            },
            jobs,
        }))
    }
    async fn branch_rules(&self, base: &str) -> Result<Vec<serde_json::Value>> {
        self.get_json(&self.repo_path(&format!("rules/branches/{base}")))
            .await
    }

    fn required_contexts(rules: &[serde_json::Value]) -> impl Iterator<Item = &serde_json::Value> {
        rules
            .iter()
            .filter(|rule| rule["type"] == "required_status_checks")
            .filter_map(|rule| rule["parameters"]["required_status_checks"].as_array())
            .flatten()
    }

    async fn required_checks(&self, review: &ReviewRef, base: &str) -> Result<bool> {
        let rules = self.branch_rules(base).await?;
        let contexts: Vec<_> = Self::required_contexts(&rules).collect();
        anyhow::ensure!(!contexts.is_empty(), "base branch has no required check");
        let mut passed = true;
        for check in contexts {
            let context = check["context"]
                .as_str()
                .context("required check needs a name")?;
            let query: String = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("check_name", context)
                .append_pair("filter", "latest")
                .finish();
            let runs: CheckRuns = self
                .get_json(
                    &self.repo_path(&format!("commits/{}/check-runs?{query}", review.head_sha)),
                )
                .await?;
            let latest = runs
                .check_runs
                .iter()
                .filter(|run| {
                    run.name == context
                        && run.head_sha.as_deref() == Some(&review.head_sha)
                        && check["integration_id"]
                            .as_i64()
                            .filter(|id| *id > 0)
                            .is_none_or(|id| run.app.as_ref().is_some_and(|app| app.id == id))
                })
                .max_by_key(|run| run.id);
            match latest {
                Some(run) if run.status == "completed" => {
                    anyhow::ensure!(
                        run.conclusion.as_deref() == Some("success"),
                        "required check {context} did not pass"
                    );
                }
                _ => passed = false,
            }
        }
        Ok(passed)
    }

    async fn merge_ready(&self, review: &ReviewRef, base: &str) -> Result<ArmOutcome> {
        anyhow::ensure!(
            self.required_checks(review, base).await?,
            "required checks have not passed on the reviewed head"
        );
        let (status, body) = self
            .write_json(
                reqwest::Method::PUT,
                &self.repo_path(&format!("pulls/{}/merge", review.number)),
                &json!({"sha": review.head_sha, "merge_method": "squash"}),
            )
            .await?;
        anyhow::ensure!(
            (200..300).contains(&status),
            "pinned squash merge failed: {status}: {}",
            snippet(&body)
        );
        let merged: MergeResult = serde_json::from_str(&body)?;
        anyhow::ensure!(
            merged.merged,
            "GitHub did not confirm the pinned squash merge"
        );
        merged
            .sha
            .map(|merge_commit| ArmOutcome::MergedNow { merge_commit })
            .context("GitHub merge omitted the merge commit")
    }
}

/// The first line of a GitHub error body, for error messages an agent reads.
fn snippet(body: &str) -> String {
    let line = body.lines().next().unwrap_or_default();
    line.chars().take(300).collect()
}

#[derive(Deserialize)]
struct Graphql {
    #[serde(default)]
    errors: Vec<GraphqlError>,
}
#[derive(Deserialize)]
struct GraphqlError {
    message: String,
}

/// One pull request as this backend reads it.
#[derive(Debug, Deserialize)]
struct Pull {
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    node_id: String,
    #[serde(default)]
    auto_merge: Option<serde_json::Value>,
    number: u64,
    head: PullHead,
    base: PullBase,
    html_url: String,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    merge_commit_sha: Option<String>,
    #[serde(default)]
    mergeable_state: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PullHead {
    #[serde(rename = "ref")]
    branch: Option<String>,
    repo: Option<HeadRepo>,
    sha: String,
}

#[derive(Debug, Deserialize)]
struct HeadRepo {
    full_name: String,
}

#[derive(Debug, Deserialize)]
struct PullBase {
    #[serde(rename = "ref")]
    git_ref: String,
}

#[derive(Debug, Deserialize)]
struct User {
    login: String,
}

#[derive(Debug, Deserialize)]
struct CheckApp {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct CheckRun {
    id: Option<u64>,
    app: Option<CheckApp>,
    head_sha: Option<String>,
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CheckRuns {
    #[serde(default)]
    check_runs: Vec<CheckRun>,
}

#[derive(Debug, Deserialize)]
struct MergeResult {
    merged: bool,
    #[serde(default)]
    sha: Option<String>,
}

/// The required check's verdict from GitHub's own words. A check run without
/// a conclusion is still running, whatever its status field claims.
fn verdict(mergeable_state: &str, runs: &[CheckRun]) -> CheckVerdict {
    if runs.is_empty() {
        return CheckVerdict::Pending;
    }
    for run in runs {
        if run
            .conclusion
            .as_deref()
            .is_some_and(|c| FAILURE_CONCLUSIONS.contains(&c))
        {
            return CheckVerdict::Failed(run.name.clone());
        }
        if run.conclusion.is_none() {
            return CheckVerdict::Pending;
        }
    }
    match mergeable_state {
        "behind" => CheckVerdict::BranchBehind,
        "blocked" => CheckVerdict::HeldReview,
        "dirty" => CheckVerdict::Conflict,
        "clean" | "unstable" | "has_hooks" => CheckVerdict::Green,
        _ => CheckVerdict::Pending,
    }
}

impl GitHubForge {
    async fn open(
        &self,
        request: ReviewRequest,
        draft: bool,
        release: bool,
    ) -> Result<(ReviewRef, bool)> {
        let existing: Vec<Pull> = self
            .get_json(&self.repo_path(&format!(
                "pulls?head={}:{}&state=open",
                self.owner, request.head_branch
            )))
            .await?;
        if let Some(pull) = existing
            .iter()
            .find(|pull| pull.base.git_ref == request.base_branch)
        {
            anyhow::ensure!(
                release || !pull.draft,
                "the existing review request is a draft; mark it ready before continuing"
            );
            if release {
                self.verify_release_source(pull, &request)?;
            }
            return Ok((
                ReviewRef {
                    number: pull.number,
                    head_sha: pull.head.sha.clone(),
                    url: pull.html_url.clone(),
                },
                pull.draft,
            ));
        }
        if let Some(pull) = existing.first() {
            bail!(
                "an open review request for {} targets {} instead of {}; close it or pass --base {}",
                request.head_branch,
                pull.base.git_ref,
                request.base_branch,
                pull.base.git_ref
            );
        }
        let created: Pull = self
            .write_json(
                reqwest::Method::POST,
                &self.repo_path("pulls"),
                &json!({
                    "title": request.title,
                    "head": request.head_branch,
                    "base": request.base_branch,
                    "body": request.body,
                    "draft": draft,
                }),
            )
            .await
            .and_then(|(status, body)| {
                if (200..300).contains(&status) {
                    Ok(body)
                } else {
                    Err(anyhow!(
                        "opening the review request failed: {status}: {body}"
                    ))
                }
            })
            .and_then(|body| serde_json::from_str(&body).context("decode the review request"))
            .context("open the review request")?;
        if release {
            self.verify_release_source(&created, &request)?;
            anyhow::ensure!(
                created.draft == draft,
                "forge created the wrong review state"
            );
        }
        Ok((
            ReviewRef {
                number: created.number,
                head_sha: created.head.sha,
                url: created.html_url,
            },
            created.draft,
        ))
    }

    fn verify_release_source(&self, pull: &Pull, request: &ReviewRequest) -> Result<()> {
        anyhow::ensure!(
            pull.base.git_ref == request.base_branch
                && pull.head.branch.as_ref() == Some(&request.head_branch)
                && pull.head.repo.as_ref().is_some_and(|repo| repo
                    .full_name
                    .eq_ignore_ascii_case(&format!("{}/{}", self.owner, self.name))),
            "review differs from the requested repository or branches"
        );
        Ok(())
    }
}

#[async_trait]
impl super::release_review::ReleaseForge for GitHubForge {
    async fn source(&self) -> Result<super::release_review::Source> {
        let source: super::release_review::Source = self.get_json(&self.repo_path("")).await?;
        source.verify(&format!("{}/{}", self.owner, self.name))?;
        Ok(source)
    }

    async fn is_draft(&self, review: &ReviewRef) -> Result<bool> {
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{}", review.number)))
            .await?;
        anyhow::ensure!(pull.head.sha == review.head_sha, "review revision changed");
        Ok(pull.draft)
    }

    async fn deployment_run(
        &self,
        merge: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>> {
        self.workflow_run(merge, "cd.yml", "push", saved_url).await
    }

    async fn main_revision(&self) -> Result<String> {
        let branch: serde_json::Value = self.get_json(&self.repo_path("branches/main")).await?;
        branch["commit"]["sha"]
            .as_str()
            .map(str::to_owned)
            .context("GitHub main has no commit")
    }

    async fn required_check_contexts(&self, base: &str) -> Result<Vec<String>> {
        let rules = self.branch_rules(base).await?;
        Ok(Self::required_contexts(&rules)
            .filter_map(|check| check["context"].as_str().map(str::to_owned))
            .collect())
    }

    async fn verify_protection(&self, base: &str) -> Result<()> {
        let rules = self.branch_rules(base).await?;
        // A Project repository's thin caller of the shared gate workflow posts
        // `ci / ci` (`<caller job> / <called job>`); an aggregating job posts `ci`.
        anyhow::ensure!(
            Self::required_contexts(&rules)
                .any(|check| matches!(check["context"].as_str(), Some("ci" | "ci / ci"))),
            "base branch {base} does not require ci"
        );
        anyhow::ensure!(
            rules
                .iter()
                .any(|rule| rule["type"] == "required_signatures"),
            "base branch {base} does not require signed commits"
        );
        anyhow::ensure!(
            rules.iter().any(|rule| rule["type"] == "pull_request"
                && rule["parameters"]["allowed_merge_methods"] == serde_json::json!(["squash"])),
            "base branch {base} does not require squash-only pull requests"
        );
        Ok(())
    }

    async fn checks(&self, review: &ReviewRef, base: &str) -> Result<bool> {
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{}", review.number)))
            .await?;
        anyhow::ensure!(
            pull.head.sha == review.head_sha && pull.base.git_ref == base,
            "review revision changed"
        );
        self.required_checks(review, base).await
    }

    async fn mark_ready(&self, review: &ReviewRef) -> Result<()> {
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{}", review.number)))
            .await?;
        anyhow::ensure!(pull.head.sha == review.head_sha, "review revision changed");
        if !pull.draft {
            return Ok(());
        }
        anyhow::ensure!(!pull.node_id.is_empty(), "review omitted its node ID");
        let (status, body) = self.write_json(reqwest::Method::POST, "/graphql", &json!({
            "query": "mutation($pr: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $pr}) { pullRequest { number } } }",
            "variables": {"pr": pull.node_id},
        })).await?;
        anyhow::ensure!(
            (200..300).contains(&status),
            "GitHub readiness returned {status}"
        );
        let response: Graphql = serde_json::from_str(&body)?;
        anyhow::ensure!(
            response.errors.is_empty(),
            "GitHub refused review readiness"
        );
        anyhow::ensure!(!self.is_draft(review).await?, "review is still a draft");
        Ok(())
    }

    async fn open_release_review(
        &self,
        request: ReviewRequest,
        draft: bool,
    ) -> Result<(ReviewRef, bool)> {
        self.open(request, draft, true).await
    }
}

#[async_trait]
impl Forge for GitHubForge {
    async fn identity(&self) -> Result<String> {
        let user: User = self.get_json("/user").await?;
        Ok(user.login)
    }

    async fn remote_reachable(&self) -> Result<()> {
        self.get_json::<serde_json::Value>(&self.repo_path(""))
            .await
            .with_context(|| format!("reach {}/{} on GitHub", self.owner, self.name))?;
        Ok(())
    }

    async fn open_review(&self, request: ReviewRequest) -> Result<ReviewRef> {
        self.open(request, false, false)
            .await
            .map(|(review, _)| review)
    }

    async fn find_merged_review(
        &self,
        branch: &str,
        base: &str,
        sha: &str,
    ) -> Result<Option<ReviewRef>> {
        let Some(number) = self.merged_review_for_head(branch, base, sha).await? else {
            return Ok(None);
        };
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{number}")))
            .await?;
        anyhow::ensure!(
            pull.merged && pull.base.git_ref == base && pull.head.sha == sha,
            "the merged review no longer matches the selected change"
        );
        Ok(Some(ReviewRef {
            number,
            head_sha: pull.head.sha,
            url: pull.html_url,
        }))
    }

    async fn arm_merge(&self, review: &ReviewRef) -> Result<ArmOutcome> {
        let pull_path = self.repo_path(&format!("pulls/{}", review.number));
        let pull: Pull = self.get_json(&pull_path).await?;
        anyhow::ensure!(!pull.draft, "a draft review request cannot arm auto-merge");
        anyhow::ensure!(
            pull.head.sha == review.head_sha,
            "review head changed before arming merge"
        );
        if pull.merged {
            return pull
                .merge_commit_sha
                .map(|merge_commit| ArmOutcome::MergedNow { merge_commit })
                .context("merged review omitted its merge commit");
        }
        if pull.auto_merge.is_some() {
            return Ok(ArmOutcome::AlreadyArmed);
        }
        anyhow::ensure!(
            !pull.node_id.is_empty(),
            "review request omitted its GraphQL node id"
        );
        let (status, body) = self.write_json(reqwest::Method::POST, "/graphql", &json!({
            "query": "mutation($pr: ID!, $head: GitObjectID!) { enablePullRequestAutoMerge(input: {pullRequestId: $pr, expectedHeadOid: $head, mergeMethod: SQUASH}) { pullRequest { number } } }",
            "variables": {"pr": pull.node_id, "head": review.head_sha},
        })).await?;
        anyhow::ensure!(
            (200..300).contains(&status),
            "GitHub auto-merge returned {status}"
        );
        let response: Graphql =
            serde_json::from_str(&body).context("decode auto-merge response")?;
        let messages: Vec<_> = response
            .errors
            .iter()
            .map(|error| error.message.as_str())
            .collect();
        if messages
            .iter()
            .any(|message| message.contains("clean status") || message.contains("unstable status"))
        {
            return self.merge_ready(review, &pull.base.git_ref).await;
        }
        anyhow::ensure!(
            messages.is_empty(),
            "GitHub refused auto-merge: {}",
            messages.join("; ")
        );
        let readback: Pull = self.get_json(&pull_path).await?;
        anyhow::ensure!(
            readback.head.sha == review.head_sha,
            "review head changed during merge arming"
        );
        if readback.merged {
            return readback
                .merge_commit_sha
                .map(|merge_commit| ArmOutcome::MergedNow { merge_commit })
                .context("merged review omitted its merge commit");
        }
        anyhow::ensure!(
            readback.auto_merge.is_some(),
            "merge-when-green did not stay armed"
        );
        Ok(ArmOutcome::Armed)
    }

    async fn check_verdict(&self, review: &ReviewRef) -> Result<CheckVerdict> {
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{}", review.number)))
            .await?;
        anyhow::ensure!(
            pull.head.sha == review.head_sha,
            "review head changed; re-run the verb"
        );
        let state = if pull.merged {
            "clean"
        } else {
            pull.mergeable_state.as_deref().unwrap_or("unknown")
        };
        let runs: CheckRuns = self
            .get_json(&self.repo_path(&format!("commits/{}/check-runs", review.head_sha)))
            .await?;
        Ok(verdict(state, &runs.check_runs))
    }

    async fn merge_commit(&self, review: &ReviewRef) -> Result<Option<String>> {
        let pull: Pull = self
            .get_json(&self.repo_path(&format!("pulls/{}", review.number)))
            .await?;
        anyhow::ensure!(
            pull.head.sha == review.head_sha,
            "review head changed while waiting for merge"
        );
        if pull.merged {
            Ok(pull.merge_commit_sha.filter(|sha| !sha.is_empty()))
        } else {
            Ok(None)
        }
    }

    async fn deployment(&self, merge_commit: &str) -> Result<Option<DeploymentRun>> {
        self.workflow_run(merge_commit, "cd.yml", "push", None)
            .await
    }

    async fn verification(&self, review: &ReviewRef) -> Result<Option<DeploymentRun>> {
        self.workflow_run(&review.head_sha, "ci.yml", "pull_request", None)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::{verdict, GitHubForge};
    use crate::projects::forge::{ArmOutcome, CheckVerdict, Forge, ReviewRef, ReviewRequest};
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The shared gate workflow reports `ci / ci`; an aggregating job reports
    /// `ci`. Either passes, and protection still holds without a required
    /// check, signed commits, or squash-only pull requests.
    #[tokio::test]
    async fn verify_protection_accepts_the_gate_context_and_holds_on_missing_rules() {
        use crate::projects::release_review::ReleaseForge;
        let signed = json!({"type": "required_signatures"});
        let squash =
            json!({"type": "pull_request", "parameters": {"allowed_merge_methods": ["squash"]}});
        let check = |context: &str| json!({"type": "required_status_checks", "parameters": {"required_status_checks": [{"context": context}]}});
        for (rules, refusal) in [
            (json!([check("ci / ci"), signed, squash]), None),
            (json!([check("ci"), signed, squash]), None),
            (
                json!([check("ci / other"), signed, squash]),
                Some("does not require ci"),
            ),
            (json!([signed, squash]), Some("does not require ci")),
            (
                json!([check("ci / ci"), squash]),
                Some("does not require signed commits"),
            ),
            (
                json!([check("ci / ci"), signed]),
                Some("does not require squash-only"),
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/acme/nav/rules/branches/main"))
                .respond_with(ResponseTemplate::new(200).set_body_json(rules))
                .mount(&server)
                .await;
            let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
            let outcome = forge.verify_protection("main").await;
            match refusal {
                None => outcome.unwrap(),
                Some(refusal) => assert!(format!("{:#}", outcome.unwrap_err()).contains(refusal)),
            }
        }
    }

    #[test]
    fn repository_item_path_has_no_trailing_slash() {
        let github = GitHubForge::new("https://api.github.com", "acme", "nav", "test").unwrap();
        assert_eq!(github.repo_path(""), "/repos/acme/nav");
        assert_eq!(github.repo_path("/"), "/repos/acme/nav");
        assert_eq!(github.repo_path("pulls/7"), "/repos/acme/nav/pulls/7");
    }

    #[tokio::test]
    async fn reconciliation_requires_a_merged_same_repository_main_review() {
        for (merged, base, repository, accepted) in [
            (true, "main", "acme/nav", true),
            (false, "main", "acme/nav", false),
            (true, "other", "acme/nav", false),
            (true, "main", "fork/nav", false),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/acme/nav/pulls/7"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "merged": merged, "merge_commit_sha": "merged",
                    "base": {"ref": base}, "head": {"sha": "reviewed", "ref": "topic",
                    "repo": {"full_name": repository}}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let github = GitHubForge::new(&server.uri(), "acme", "nav", "test").unwrap();
            let result = github.merged_review(7).await;
            assert_eq!(result.is_ok(), accepted);
            if accepted {
                assert_eq!(
                    result.unwrap(),
                    ("topic".into(), "reviewed".into(), "merged".into())
                );
            }
        }
    }

    #[tokio::test]
    async fn mirror_review_matches_only_a_merged_main_review_for_the_exact_source_tip() {
        let server = MockServer::start().await;
        let pull = |number, repo, sha, merged_at: Option<&str>| {
            json!({
                "number": number, "merged_at": merged_at, "base": {"ref": "main"},
                "head": {"sha": sha, "ref": "push/change", "repo": {"full_name": repo}}
            })
        };
        let merged = Some("2026-10-31T12:00:00Z");
        let first_page = vec![pull(1, "acme/nav", "old", merged); 100];
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .and(query_param("head", "acme:push/change"))
            .and(query_param("state", "closed"))
            .and(query_param("base", "main"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(first_page))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                pull(2, "someone-else/nav", "current", merged),
                pull(3, "acme/nav", "current", None),
                pull(4, "acme/nav", "current", merged)
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/4"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(pull_body(4, "current", "clean", true)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let github = GitHubForge::new(&server.uri(), "acme", "nav", "test").unwrap();
        assert_eq!(
            github
                .find_merged_review("push/change", "main", "current")
                .await
                .unwrap(),
            Some(review(4, "current"))
        );
        assert_eq!(
            github
                .merged_review_for_head("push/change", "main", "unknown")
                .await
                .unwrap(),
            None
        );
    }

    fn review(number: u64, head_sha: &str) -> ReviewRef {
        ReviewRef {
            number,
            head_sha: head_sha.to_string(),
            url: format!("https://github.com/acme/nav/pull/{number}"),
        }
    }

    fn check_run(name: &str, status: &str, conclusion: Option<&str>) -> serde_json::Value {
        json!({
            "name": name,
            "status": status,
            "conclusion": conclusion,
        })
    }

    fn pull_body(
        number: u64,
        head_sha: &str,
        mergeable_state: &str,
        merged: bool,
    ) -> serde_json::Value {
        json!({
            "number": number,
            "head": { "sha": head_sha },
            "base": { "ref": "main" },
            "html_url": format!("https://github.com/acme/nav/pull/{number}"),
            "state": if merged { "closed" } else { "open" },
            "merged": merged,
            "merge_commit_sha": if merged { json!("merge555") } else { serde_json::Value::Null },
            "mergeable_state": mergeable_state,
        })
    }

    #[test]
    fn absent_checks_and_unknown_mergeability_stay_pending() {
        assert_eq!(verdict("clean", &[]), CheckVerdict::Pending);
        let runs = vec![serde_json::from_value::<super::CheckRun>(check_run(
            "ci / ci",
            "completed",
            Some("success"),
        ))
        .unwrap()];
        assert_eq!(verdict("unknown", &runs), CheckVerdict::Pending);
    }

    #[test]
    fn a_failing_check_run_names_itself_as_the_forge_reports_it() {
        let runs = vec![
            serde_json::from_value::<super::CheckRun>(check_run(
                "ci / test",
                "completed",
                Some("failure"),
            ))
            .unwrap(),
            serde_json::from_value::<super::CheckRun>(check_run(
                "ci / gate",
                "completed",
                Some("success"),
            ))
            .unwrap(),
        ];
        assert_eq!(
            verdict("clean", &runs),
            CheckVerdict::Failed("ci / test".to_string())
        );
    }

    #[test]
    fn a_running_check_run_is_pending() {
        let runs = vec![serde_json::from_value::<super::CheckRun>(check_run(
            "ci / test",
            "in_progress",
            None,
        ))
        .unwrap()];
        assert_eq!(verdict("blocked", &runs), CheckVerdict::Pending);
    }

    #[test]
    fn green_checks_answer_by_mergeable_state() {
        let runs = vec![serde_json::from_value::<super::CheckRun>(check_run(
            "ci / test",
            "completed",
            Some("success"),
        ))
        .unwrap()];
        assert_eq!(verdict("clean", &runs), CheckVerdict::Green);
        assert_eq!(verdict("behind", &runs), CheckVerdict::BranchBehind);
        assert_eq!(verdict("blocked", &runs), CheckVerdict::HeldReview);
        assert_eq!(verdict("dirty", &runs), CheckVerdict::Conflict);
    }

    #[test]
    fn skipped_and_stale_conclusions_do_not_fail_the_check() {
        let runs = vec![
            serde_json::from_value::<super::CheckRun>(check_run(
                "ci / macos",
                "completed",
                Some("skipped"),
            ))
            .unwrap(),
            serde_json::from_value::<super::CheckRun>(check_run(
                "ci / linux",
                "completed",
                Some("stale"),
            ))
            .unwrap(),
        ];
        assert_eq!(verdict("clean", &runs), CheckVerdict::Green);
    }

    #[tokio::test]
    async fn deployment_reads_only_the_merge_commit_cd_run_and_all_jobs() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/actions/workflows/cd.yml/runs"))
            .and(query_param("head_sha", "merge555"))
            .and(query_param("event", "push"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "workflow_runs": [
                    {"id": 9, "html_url": "wrong", "head_sha": "another", "event": "push",
                     "status": "completed", "conclusion": "success"},
                    {"id": 8, "html_url": "https://github.com/acme/nav/actions/runs/8",
                     "head_sha": "merge555", "event": "push", "status": "completed",
                     "conclusion": "failure"}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/actions/runs/8/jobs"))
            .and(query_param("filter", "latest"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "jobs": [{"name": "gate / seeds", "conclusion": "failure"},
                         {"name": "gate / notify", "conclusion": "skipped"}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        let run = forge.deployment("merge555").await.unwrap().unwrap();
        assert_eq!(run.commit, "merge555");
        assert_eq!(run.conclusion.as_deref(), Some("failure"));
        assert_eq!(run.jobs.len(), 2);
        assert_eq!(run.jobs[1].conclusion.as_deref(), Some("skipped"));
    }

    #[tokio::test]
    async fn open_review_reuses_the_open_request_for_the_head_branch() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .and(query_param("head", "acme:push-a-change"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "number": 7,
                "head": { "sha": "abc123" },
                "base": { "ref": "main" },
                "html_url": "https://github.com/acme/nav/pull/7",
            }])))
            .expect(1)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        let opened = forge
            .open_review(ReviewRequest {
                head_branch: "push-a-change".to_string(),
                base_branch: "main".to_string(),
                title: "A change".to_string(),
                body: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(opened.number, 7);
        assert_eq!(opened.head_sha, "abc123");
    }

    #[tokio::test]
    async fn open_review_refuses_a_request_aimed_at_another_base() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "number": 7,
                "head": { "sha": "abc123" },
                "base": { "ref": "release/26.10" },
                "html_url": "https://github.com/acme/nav/pull/7",
            }])))
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        let error = forge
            .open_review(ReviewRequest {
                head_branch: "push-a-change".to_string(),
                base_branch: "main".to_string(),
                title: "A change".to_string(),
                body: String::new(),
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("targets release/26.10"));
    }

    #[tokio::test]
    async fn arm_merge_uses_graphql_and_reads_the_arm_back() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let server = MockServer::start().await;
        let reads = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/7"))
            .respond_with(move |_: &wiremock::Request| {
                let mut pull = pull_body(7, "abc123", "blocked", false);
                pull["node_id"] = json!("PR_7");
                pull["auto_merge"] = if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    json!(null)
                } else {
                    json!({"merge_method": "squash"})
                };
                ResponseTemplate::new(200).set_body_json(pull)
            })
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"data": {"enablePullRequestAutoMerge": {"pullRequest": {"number": 7}}}}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        assert_eq!(
            forge.arm_merge(&review(7, "abc123")).await.unwrap(),
            ArmOutcome::Armed
        );
    }

    #[tokio::test]
    async fn a_request_that_merges_now_requires_the_live_gate_and_pinned_head() {
        use wiremock::matchers::body_json;
        let server = MockServer::start().await;
        let mut pull = pull_body(7, "abc123", "clean", false);
        pull["node_id"] = json!("PR_7");
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(pull))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"errors": [{"message": "Pull request is in clean status"}]}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/repos/acme/nav/rules/branches/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"type": "required_status_checks", "parameters": {"required_status_checks": [{"context": "ci / ci"}]}}])))
            .mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/commits/abc123/check-runs"))
            .and(query_param("check_name", "ci / ci"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"check_runs": [{"name": "ci / ci", "head_sha":"abc123", "status": "completed", "conclusion": "success"}]}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/repos/acme/nav/pulls/7/merge"))
            .and(body_json(
                json!({"sha": "abc123", "merge_method": "squash"}),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"sha": "merge555", "merged": true})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        assert_eq!(
            forge.arm_merge(&review(7, "abc123")).await.unwrap(),
            ArmOutcome::MergedNow {
                merge_commit: "merge555".into()
            }
        );
    }

    #[tokio::test]
    async fn immediate_merge_is_refused_without_a_required_gate() {
        let server = MockServer::start().await;
        let mut pull = pull_body(7, "abc123", "clean", false);
        pull["node_id"] = json!("PR_7");
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(pull))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"errors": [{"message": "Pull request is in clean status"}]}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/rules/branches/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/repos/acme/nav/pulls/7/merge"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        let error = forge.arm_merge(&review(7, "abc123")).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("base branch has no required check"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn merged_reviews_do_not_wait_for_mergeability_to_be_recomputed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/7"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(pull_body(7, "abc123", "unknown", true)),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/commits/abc123/check-runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"check_runs": [check_run("ci / ci", "completed", Some("success"))]}),
            ))
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        assert_eq!(
            forge.check_verdict(&review(7, "abc123")).await.unwrap(),
            CheckVerdict::Green
        );
    }

    #[tokio::test]
    async fn merge_commit_answers_the_sha_only_after_the_merge() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls/7"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(pull_body(7, "abc123", "clean", true)),
            )
            .mount(&server)
            .await;
        let forge = GitHubForge::new(&server.uri(), "acme", "nav", "t").unwrap();
        assert_eq!(
            forge.merge_commit(&review(7, "abc123")).await.unwrap(),
            Some("merge555".to_string())
        );
    }
}
