//! Forgejo's governed review and merge loop for a Project checkout.

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use model::forgejo_governance::{Forgejo, MergeRequestOutcome, REQUIRED_CHECK_CONTEXT};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::forgejo_release::git_credential_token;

use super::forge::{
    ArmOutcome, CheckVerdict, DeploymentJob, DeploymentRun, Forge, ReviewRef, ReviewRequest,
};
use super::lifecycle::git_text;

pub struct ForgejoForge {
    http: reqwest::Client,
    root: String,
    repository: String,
    token: String,
    /// Where `token` came from, named in the message when Forgejo refuses it.
    credential: String,
    governance: Forgejo,
    /// The Project checkout this forge was read from, when there is one.
    checkout: Option<PathBuf>,
}

impl ForgejoForge {
    pub fn new(root: &str, repository: &str, token: String) -> Result<Self> {
        model::forgejo_governance::repository_target(repository)?;
        let governance = Forgejo::with_bearer(root, &token)?;
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            root: root.trim_end_matches('/').into(),
            repository: repository.into(),
            token,
            credential: "the supplied token".into(),
            governance,
            checkout: None,
        })
    }

    fn with_credential(mut self, credential: String) -> Self {
        self.credential = credential;
        self
    }

    pub fn from_checkout(dir: &Path) -> Result<Self> {
        let remote = git_text(dir, &["remote", "get-url", "origin"])?;
        Ok(Self {
            checkout: Some(dir.to_path_buf()),
            ..Self::from_remote(&remote)?
        })
    }

    pub(super) fn from_remote(remote: &str) -> Result<Self> {
        Self::from_remote_with(remote, |root| git_credential_token(root, &[]))
    }

    pub(super) fn release_registry(&self) -> Result<crate::forgejo_release::Registry> {
        crate::forgejo_release::Registry::with_credential(
            &self.root,
            crate::forgejo_release::Credential::from(self.token.as_str()),
        )
    }

    /// Bind a checkout's remote to the forge it names. The root is
    /// `NAVIGATOR_FORGEJO_ROOT_URL` when set, otherwise the remote's own host,
    /// which callers have already tied to the Project's recorded source. The
    /// credential comes from the person's HTTPS Git OAuth login for that origin.
    pub(super) fn from_remote_with(
        remote: &str,
        git_token: impl FnOnce(&str) -> Result<String>,
    ) -> Result<Self> {
        let root = match set_env("NAVIGATOR_FORGEJO_ROOT_URL") {
            Some(root) => root,
            None => Self::remote_root(remote)?,
        };
        let repository = Self::remote_repository(&root, remote)?;
        let token = git_token(&root)?;
        let credential = format!(
            "the git credential for {}",
            root.trim_start_matches("https://")
        );
        Ok(Self::new(&root, &repository, token)?.with_credential(credential))
    }

    /// The forge's origin as the remote names it: its scheme and authority,
    /// with ssh and scp-style remotes read as the forge's https origin.
    pub(crate) fn remote_root(remote: &str) -> Result<String> {
        if !remote.contains("://") {
            let (user_host, path) = remote
                .split_once(':')
                .context("checkout remote is not a Forgejo URL")?;
            ensure!(
                !path.starts_with('/') && !user_host.contains('/'),
                "checkout remote is not a Forgejo URL"
            );
            let host = user_host.rsplit('@').next().unwrap_or(user_host);
            return Ok(format!("https://{host}"));
        }
        let url = url::Url::parse(remote).context("parse Forgejo origin remote")?;
        let host = url.host_str().context("Forgejo origin needs a host")?;
        match url.scheme() {
            "ssh" => Ok(format!("https://{host}")),
            scheme @ ("http" | "https") => Ok(match url.port() {
                Some(port) => format!("{scheme}://{host}:{port}"),
                None => format!("{scheme}://{host}"),
            }),
            scheme => bail!("checkout remote scheme `{scheme}` is not a Forgejo origin"),
        }
    }

    pub(super) fn remote_repository(root: &str, remote: &str) -> Result<String> {
        let origin = url::Url::parse(root)?;
        let host = origin.host_str().context("Forgejo origin needs a host")?;
        if !remote.contains("://") {
            if let Some((_, path)) = remote
                .split_once('@')
                .filter(|(_, rest)| rest.starts_with(&format!("{host}:")))
                .map(|(user, rest)| (user, &rest[host.len() + 1..]))
            {
                return Ok(path.trim_end_matches(".git").to_owned());
            }
        }
        let url = url::Url::parse(remote).context("parse Forgejo origin remote")?;
        ensure!(
            url.host_str() == Some(host) && url.query().is_none() && url.fragment().is_none(),
            "checkout remote differs from configured Forgejo host"
        );
        let path = if url.scheme() == "ssh" {
            url.path().trim_start_matches('/')
        } else {
            // `https://user@host/...` is the same origin; a password is not.
            ensure!(
                url.origin() == origin.origin() && url.password().is_none(),
                "checkout remote differs from configured Forgejo origin"
            );
            let prefix = format!("{}/", origin.path().trim_end_matches('/'));
            url.path()
                .strip_prefix(&prefix)
                .context("checkout remote is outside the configured Forgejo root")?
        };
        Ok(path.trim_end_matches(".git").to_owned())
    }

    pub(super) async fn archive_state(&self) -> Result<super::archive::ForgeState> {
        let source = super::release_review::ReleaseForge::source(self).await?;
        let archived = source.archive_state(&self.repository)?;
        let branch: super::archive::MainBranch = self.get("branches/main").await?;
        branch.state(archived)
    }

    pub(super) async fn verify_firm_library(&self) -> Result<()> {
        #[derive(Deserialize)]
        struct Repository {
            empty: bool,
        }
        let repository: Repository = match self
            .request(Method::GET, &format!("repos/{}", self.repository), None)
            .await
        {
            Err(error)
                if error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                    == Some(reqwest::StatusCode::NOT_FOUND) =>
            {
                return Err(error.context(
                    "repository is absent or hidden from the current Forgejo credential",
                ));
            }
            result => result?,
        };
        ensure!(!repository.empty, "repository is empty");
        let branch: super::archive::MainBranch = self
            .get("branches/main")
            .await
            .context("repository is readable, but its main branch could not be verified")?;
        branch.state(false)?;
        Ok(())
    }

    pub(super) async fn set_archived(&self) -> Result<()> {
        self.request::<serde_json::Value>(
            Method::PATCH,
            &format!("repos/{}", self.repository),
            Some(&json!({"archived":true})),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn review_page(&self, page: usize) -> Result<Vec<super::reviews::Review>> {
        self.get(&format!("pulls?state=open&limit=50&page={page}"))
            .await
    }

    pub(super) async fn require_review_team(&self, team: &str, dry_run: bool) -> Result<()> {
        self.governance
            .require_review_team(&self.repository, team, dry_run)
            .await?;
        if dry_run {
            println!(
                "Review policy preview: main requires the selected team's approval after apply."
            );
        } else {
            println!("Verified the required review team on main.");
        }
        Ok(())
    }

    pub(super) async fn reconcile_policy(&self, dry_run: bool) -> Result<()> {
        let drift = self
            .governance
            .reconcile(&self.repository, REQUIRED_CHECK_CONTEXT, dry_run)
            .await?;
        if drift.is_empty() {
            println!("Repository review settings match.");
        } else {
            let action = if dry_run {
                "Would reconcile"
            } else {
                "Reconciled"
            };
            println!("{action} {}", drift.join(", "));
        }
        Ok(())
    }

    /// Read the bound primary's review controls and Actions setting.
    pub(super) async fn verify_workspace(&self) -> Result<()> {
        let repository: serde_json::Value = self
            .request(Method::GET, &format!("repos/{}", self.repository), None)
            .await?;
        ensure!(
            repository["has_actions"].as_bool() == Some(true),
            "Forgejo Actions are disabled for the Project's primary repository"
        );
        self.governance
            .verify(
                &self.repository,
                &model::forgejo_governance::Policy::new(REQUIRED_CHECK_CONTEXT)?,
            )
            .await
    }

    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<T> {
        let mut request = self
            .http
            .request(method, format!("{}/api/v1/{path}", self.root))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await?;
        ensure!(
            !matches!(response.status().as_u16(), 401 | 403),
            "{}",
            self.refusal()
        );
        response
            .error_for_status()
            .context("Forgejo request refused")?
            .json()
            .await
            .context("decode Forgejo response")
    }

    /// What a `401` or `403` means for this credential, naming the sign-in step.
    pub(super) fn refusal(&self) -> String {
        format!(
            "Forgejo refused {}; the `{}` token for this host is revoked or missing a scope: create it again and store it with `git credential approve`",
            self.credential,
            super::release_review::TOKEN_NAME
        )
    }

    /// One call on this repository's API, answered whatever its status. An
    /// error never repeats the address, which can carry a caller's filter.
    pub(super) async fn repository_call(
        &self,
        method: Method,
        suffix: &str,
    ) -> Result<reqwest::Response> {
        let call = self.http.request(
            method.clone(),
            format!("{}/api/v1/repos/{}/{suffix}", self.root, self.repository),
        );
        // The proxy in front of Forgejo refuses a POST that states no length.
        let call = if method == Method::GET {
            call
        } else {
            call.header(reqwest::header::CONTENT_LENGTH, 0)
        };
        call.bearer_auth(&self.token)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("reach the Forgejo API")
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, suffix: &str) -> Result<T> {
        self.request(
            Method::GET,
            &format!("repos/{}/{suffix}", self.repository),
            None,
        )
        .await
    }

    /// The head a closed review merged. While its topic branch lives, Forgejo
    /// reports the branch tip as the review's head, so a topic pushed again
    /// after the merge would otherwise read as already merged.
    async fn retained_head(&self, number: u64) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Reference {
            #[serde(rename = "ref")]
            name: String,
            object: Object,
        }
        #[derive(Deserialize)]
        struct Object {
            sha: String,
        }
        let name = format!("refs/pull/{number}/head");
        let references: Vec<Reference> = self.get(&format!("git/{name}")).await?;
        Ok(references
            .into_iter()
            .find(|reference| reference.name == name)
            .map(|reference| reference.object.sha))
    }

    pub(super) async fn merged_review_for_commit(
        &self,
        base: &str,
        commit: &str,
    ) -> Result<ReviewRef> {
        let pull: Pull = self.get(&format!("commits/{commit}/pull")).await?;
        ensure!(
            pull.merged
                && pull.merge_commit_sha.as_deref() == Some(commit)
                && pull.base.name == base
                && pull
                    .base
                    .repo
                    .as_ref()
                    .is_some_and(|repo| repo.full_name == self.repository)
                && pull
                    .head
                    .repo
                    .as_ref()
                    .is_some_and(|repo| repo.full_name == self.repository),
            "Forgejo did not return a same-repository review that merged the staging commit"
        );
        pull.review(false).map(|(review, _)| review)
    }

    async fn pull(&self, review: &ReviewRef) -> Result<Pull> {
        let pull: Pull = self.get(&format!("pulls/{}", review.number)).await?;
        ensure!(
            pull.head.sha == review.head_sha,
            "review head changed; re-run the verb before merging"
        );
        Ok(pull)
    }
    async fn workflow_run(
        &self,
        merge_commit: &str,
        event: &str,
        workflow: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>> {
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            id: u64,
            index_in_repo: u64,
            commit_sha: String,
            workflow_id: String,
            event: String,
            html_url: String,
            status: String,
        }
        #[derive(Deserialize)]
        struct Tasks {
            workflow_runs: Vec<Task>,
        }
        #[derive(Deserialize)]
        struct Task {
            name: String,
            status: String,
            head_sha: String,
            workflow_id: String,
            run_number: u64,
        }
        let runs: Runs = self
            .get(&format!(
                "actions/runs?head_sha={merge_commit}&event={event}&workflow_id={workflow}&limit=50"
            ))
            .await?;
        let Some(run) = runs
            .workflow_runs
            .into_iter()
            .filter(|run| {
                run.commit_sha == merge_commit
                    && run.event == event
                    && run.workflow_id == workflow
                    && saved_url.is_none_or(|url| run.html_url == url)
            })
            .max_by_key(|run| run.id)
        else {
            return Ok(None);
        };
        let mut page = 1;
        let mut jobs = Vec::new();
        loop {
            let tasks: Tasks = self
                .get(&format!("actions/tasks?page={page}&limit=50"))
                .await?;
            let count = tasks.workflow_runs.len();
            jobs.extend(
                tasks
                    .workflow_runs
                    .into_iter()
                    .filter(|task| {
                        task.head_sha == merge_commit
                            && task.workflow_id == run.workflow_id
                            && task.run_number == run.index_in_repo
                    })
                    .map(|task| DeploymentJob {
                        name: task.name,
                        conclusion: terminal(&task.status),
                    }),
            );
            if count < 50 {
                break;
            }
            page += 1;
        }
        Ok(Some(DeploymentRun {
            url: run.html_url,
            commit: run.commit_sha,
            conclusion: terminal(&run.status),
            jobs,
        }))
    }
}

#[derive(Deserialize)]
struct Branch {
    sha: String,
    #[serde(rename = "ref")]
    name: String,
    label: Option<String>,
    repo: Option<Repository>,
}
#[derive(Deserialize)]
struct Repository {
    full_name: String,
}
#[derive(Deserialize)]
struct Pull {
    number: u64,
    title: Option<String>,
    head: Branch,
    base: Branch,
    html_url: String,
    draft: bool,
    merged: bool,
    merge_commit_sha: Option<String>,
    mergeable: bool,
}
impl Pull {
    fn review(self, allow_draft: bool) -> Result<(ReviewRef, bool)> {
        ensure!(
            allow_draft || !self.draft,
            "the existing review request is a draft; mark it ready before continuing"
        );
        Ok((
            ReviewRef {
                number: self.number,
                head_sha: self.head.sha,
                url: self.html_url,
            },
            self.draft,
        ))
    }
}

impl ForgejoForge {
    async fn open(
        &self,
        request: ReviewRequest,
        draft: bool,
        release: bool,
    ) -> Result<(ReviewRef, bool)> {
        let mut page = 1;
        loop {
            let pulls: Vec<Pull> = self
                .get(&format!("pulls?state=open&page={page}&limit=50"))
                .await?;
            let count = pulls.len();
            for pull in pulls {
                if pull.head.name == request.head_branch
                    && pull
                        .head
                        .repo
                        .as_ref()
                        .is_some_and(|repo| repo.full_name == self.repository)
                {
                    ensure!(
                        pull.base.name == request.base_branch,
                        "existing review request targets another base"
                    );
                    return pull.review(release);
                }
            }
            if count < 50 {
                break;
            }
            page += 1;
        }
        let pull: Pull = self
            .request(
                Method::POST,
                &format!("repos/{}/pulls", self.repository),
                Some(&json!({"title": if draft { format!("WIP: {}", request.title) } else { request.title }, "head": request.head_branch,
                "base": request.base_branch, "body": request.body})),
            )
            .await?;
        ensure!(
            pull.head
                .repo
                .as_ref()
                .is_some_and(|repo| repo.full_name == self.repository),
            "created review request belongs to another source repository"
        );
        ensure!(
            pull.base.name == request.base_branch && pull.head.name == request.head_branch,
            "forge returned different review branches"
        );
        ensure!(!draft || pull.draft, "forge did not create a draft");
        pull.review(draft)
    }
}

#[async_trait]
impl super::release_review::ReleaseForge for ForgejoForge {
    async fn source(&self) -> Result<super::release_review::Source> {
        let source: super::release_review::Source = self
            .request(Method::GET, &format!("repos/{}", self.repository), None)
            .await?;
        source.verify(&self.repository)?;
        Ok(source)
    }

    async fn is_draft(&self, review: &ReviewRef) -> Result<bool> {
        Ok(self.pull(review).await?.draft)
    }

    async fn deployment_run(
        &self,
        merge: &str,
        saved_url: Option<&str>,
    ) -> Result<Option<DeploymentRun>> {
        self.workflow_run(merge, "push", "cd.yml", saved_url).await
    }

    async fn main_revision(&self) -> Result<String> {
        let branch: serde_json::Value = self.get("branches/main").await?;
        branch["commit"]["id"]
            .as_str()
            .map(str::to_owned)
            .context("Forgejo main has no commit")
    }

    async fn verify_protection(&self, base: &str) -> Result<()> {
        let rules: serde_json::Value = self.get(&format!("branch_protections/{base}")).await?;
        ensure!(
            rules["enable_status_check"] == true
                && rules["status_check_contexts"]
                    .as_array()
                    .is_some_and(|contexts| {
                        contexts
                            .iter()
                            .any(|context| context == REQUIRED_CHECK_CONTEXT)
                    }),
            "base branch {base} does not require {REQUIRED_CHECK_CONTEXT}"
        );
        ensure!(
            rules["require_signed_commits"] == true
                && rules["apply_to_admins"] == true
                && rules["enable_push"] == false
                && rules["enable_push_whitelist"] == false,
            "base branch {base} does not require signed commits through review"
        );
        let repo: serde_json::Value = self
            .request(Method::GET, &format!("repos/{}", self.repository), None)
            .await?;
        ensure!(
            repo["allow_squash_merge"] == true
                && [
                    "allow_merge_commits",
                    "allow_rebase",
                    "allow_rebase_explicit",
                    "allow_fast_forward_only_merge"
                ]
                .iter()
                .all(|key| repo[*key] == false),
            "repository does not enforce squash-only reviews"
        );
        Ok(())
    }

    /// ENG-1492: the org runner queue endpoint the standing controller polls
    /// every tick, read with the preview credential. A refusal means no
    /// standing runner can ever pick the gate job up.
    async fn standing_runner_queue(&self) -> Result<Value> {
        let (owner, _) = self
            .repository
            .split_once('/')
            .context("Forgejo repository needs an owner")?;
        // Forgejo writes `null`, not `[]`, when no job waits.
        let queue = self
            .request::<Option<Vec<Value>>>(
                Method::GET,
                &format!("orgs/{owner}/actions/runners/jobs?labels=self-hosted"),
                None,
            )
            .await
            .with_context(|| format!("the standing runner queue is unreadable for {owner}"))?
            .unwrap_or_default();
        let waiting = queue
            .iter()
            .filter(|job| matches!(job["status"].as_str(), None | Some("waiting")))
            .count();
        Ok(json!({"status": "ready", "waiting_jobs": waiting}))
    }

    async fn checks(&self, review: &ReviewRef, base: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct Protection {
            enable_status_check: bool,
            status_check_contexts: Vec<String>,
        }
        ensure!(
            self.pull(review).await?.base.name == base,
            "review base changed"
        );
        let combined: serde_json::Value = self
            .get(&format!("commits/{}/status", review.head_sha))
            .await?;
        ensure!(
            combined["sha"] == review.head_sha,
            "check result belongs to another commit"
        );
        let statuses = combined["statuses"]
            .as_array()
            .context("missing status list")?;
        let rules: Protection = self.get(&format!("branch_protections/{base}")).await?;
        ensure!(
            rules.enable_status_check && !rules.status_check_contexts.is_empty(),
            "base branch has no required check"
        );
        let mut passed = true;
        for context in rules.status_check_contexts {
            let latest = statuses
                .iter()
                .filter(|s| s["context"] == context)
                .max_by_key(|s| s["id"].as_u64());
            if let Some(check) = latest {
                match ["status", "state"]
                    .iter()
                    .find_map(|key| check[*key].as_str())
                {
                    Some("success") => (),
                    Some("pending" | "running") => passed = false,
                    _ => bail!("required Forgejo check {context} did not pass"),
                }
            } else {
                passed = false;
            }
        }
        Ok(passed)
    }

    async fn pending_hold(&self, review: &ReviewRef, tag: &str) -> Option<serde_json::Value> {
        let runs: serde_json::Value = self
            .get(&format!(
                "actions/runs?head_sha={}&event=pull_request&limit=50",
                review.head_sha
            ))
            .await
            .ok()?;
        let latest = runs["workflow_runs"]
            .as_array()?
            .iter()
            .filter(|run| {
                run["commit_sha"] == review.head_sha
                    && run["event"] == "pull_request"
                    && matches!(run["workflow_id"].as_str(), Some("gate.yml" | "ci.yml"))
            })
            .max_by_key(|run| run["id"].as_u64())?;
        if latest["status"] != "waiting" {
            return None;
        }
        // The standing controller registers ephemeral runners on the exact repository.
        let reason = match self.get::<Vec<serde_json::Value>>("actions/runners").await {
            Ok(runners) if runners.is_empty() => "no runner registered",
            Ok(_) => return None,
            Err(_) => "waiting for a runner; registration could not be verified",
        };
        let registry = self.release_registry().ok()?;
        let (package, publisher) = match registry.is_available(tag).await {
            Ok(true) => ("available", "not_required"),
            Ok(false) => ("missing", "required"),
            Err(_) => ("unverified", "unverified"),
        };
        Some(json!({
            "reason": reason,
            "issue": "ENG-1449",
            "package": package,
            "publisher": publisher
        }))
    }

    async fn mark_ready(&self, review: &ReviewRef) -> Result<()> {
        let pull = self.pull(review).await?;
        if !pull.draft {
            return Ok(());
        }
        let title = pull
            .title
            .as_deref()
            .and_then(|title| title.strip_prefix("WIP: "))
            .filter(|title| !title.is_empty())
            .context("the draft title needs review before marking it ready")?;
        let ready: Pull = self
            .request(
                Method::PATCH,
                &format!("repos/{}/pulls/{}", self.repository, review.number),
                Some(&json!({"title": title})),
            )
            .await?;
        ensure!(
            ready.head.sha == review.head_sha && !ready.draft,
            "review readiness is unconfirmed"
        );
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
impl Forge for ForgejoForge {
    async fn identity(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct RepositoryAccess {
            full_name: String,
            permissions: PushPermission,
        }
        #[derive(Deserialize)]
        struct PushPermission {
            push: bool,
        }
        let access: RepositoryAccess = self.get("").await?;
        ensure!(
            access.full_name == self.repository && access.permissions.push,
            "Forgejo credential needs push access to the selected repository"
        );
        Ok(format!("repository credential for {}", access.full_name))
    }

    async fn remote_reachable(&self) -> Result<()> {
        self.get::<serde_json::Value>("").await?;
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
        let mut page = 1;
        loop {
            let pulls: Vec<Pull> = self
                .get(&format!("pulls?state=closed&page={page}&limit=50"))
                .await?;
            let count = pulls.len();
            for pull in pulls {
                // Forgejo keeps the original topic in the label after it
                // replaces a deleted branch with the review's retained ref.
                let matches_topic = pull.head.name == branch
                    || (pull.head.label.as_deref() == Some(branch)
                        && pull.head.name == format!("refs/pull/{}/head", pull.number));
                if pull.merged
                    && pull.base.name == base
                    && matches_topic
                    && pull.head.sha == sha
                    && pull
                        .head
                        .repo
                        .as_ref()
                        .is_some_and(|repo| repo.full_name == self.repository)
                    && (pull.head.name != branch
                        || self.retained_head(pull.number).await?.as_deref() == Some(sha))
                {
                    return pull.review(false).map(|(review, _)| Some(review));
                }
            }
            if count < 50 {
                return Ok(None);
            }
            page += 1;
        }
    }

    async fn arm_merge(&self, review: &ReviewRef) -> Result<ArmOutcome> {
        if let Some(merge_commit) = self.merge_commit(review).await? {
            return Ok(ArmOutcome::MergedNow { merge_commit });
        }
        match self
            .governance
            .schedule_expected(
                &self.repository,
                REQUIRED_CHECK_CONTEXT,
                review.number,
                Some(&review.head_sha),
            )
            .await?
        {
            MergeRequestOutcome::ConflictNeedsInspection { detail } => {
                // The review can finish while Forgejo answers the request.
                match self.merge_commit(review).await? {
                    Some(merge_commit) => Ok(ArmOutcome::MergedNow { merge_commit }),
                    None => bail!("{detail}; review {}", review.url),
                }
            }
            MergeRequestOutcome::Accepted => {
                if let Some(merge_commit) = self.merge_commit(review).await? {
                    Ok(ArmOutcome::MergedNow { merge_commit })
                } else {
                    // Forgejo's API acknowledges scheduling, but exposes no queue read API.
                    // Only the observed merge proves completion; the watcher keeps polling.
                    Ok(ArmOutcome::Scheduled)
                }
            }
        }
    }

    async fn check_verdict(&self, review: &ReviewRef) -> Result<CheckVerdict> {
        #[derive(Deserialize)]
        struct Status {
            context: String,
            #[serde(alias = "status")]
            state: String,
        }
        #[derive(Deserialize)]
        struct Combined {
            statuses: Vec<Status>,
        }
        let pull = self.pull(review).await?;
        let combined: Combined = self
            .get(&format!("commits/{}/status", review.head_sha))
            .await?;
        let Some(status) = combined
            .statuses
            .iter()
            .find(|status| status.context == REQUIRED_CHECK_CONTEXT)
        else {
            return Ok(CheckVerdict::Pending);
        };
        Ok(match status.state.as_str() {
            "failure" | "error" => CheckVerdict::Failed(status.context.clone()),
            "success" if pull.merged || pull.mergeable => CheckVerdict::Green,
            "success" => CheckVerdict::Conflict,
            _ => CheckVerdict::Pending,
        })
    }

    async fn merge_commit(&self, review: &ReviewRef) -> Result<Option<String>> {
        let pull = self.pull(review).await?;
        Ok(if pull.merged {
            pull.merge_commit_sha.filter(|sha| !sha.is_empty())
        } else {
            None
        })
    }

    async fn deployment(&self, merge_commit: &str) -> Result<Option<DeploymentRun>> {
        self.workflow_run(merge_commit, "push", "cd.yml", None)
            .await
    }

    async fn verification(&self, review: &ReviewRef) -> Result<Option<DeploymentRun>> {
        self.workflow_run(&review.head_sha, "pull_request", "gate.yml", None)
            .await
    }

    async fn failure_detail(&self, run: &DeploymentRun) -> Option<String> {
        let mut detail = Vec::new();
        super::runs::write_failure(self, &run.url, &mut detail)
            .await
            .ok()?;
        String::from_utf8(detail).ok()
    }

    async fn drive_export(&self, merge_commit: &str) -> Option<String> {
        let checkout = self.checkout.as_deref()?;
        Some(super::drive_export::for_commit(checkout, merge_commit).await)
    }
}

fn terminal(status: &str) -> Option<String> {
    match status {
        "success" | "failure" | "cancelled" | "skipped" => Some(status.into()),
        _ => None,
    }
}

/// A variable's value, when it is set and not blank.
fn set_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::release_review::ReleaseForge as _;
    use super::*;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn firm_library_release_requires_a_readable_main() {
        let main = "0".repeat(40);
        for (repository, branch, expected) in [
            (
                ResponseTemplate::new(404),
                None,
                Some("repository is absent or hidden from the current Forgejo credential"),
            ),
            (
                ResponseTemplate::new(401),
                None,
                Some("Forgejo refused the supplied token"),
            ),
            (
                ResponseTemplate::new(403),
                None,
                Some("Forgejo refused the supplied token"),
            ),
            (
                ResponseTemplate::new(200).set_body_json(json!({"empty": true})),
                None,
                Some("is empty"),
            ),
            (
                ResponseTemplate::new(200).set_body_json(json!({"empty": false})),
                Some(ResponseTemplate::new(404)),
                Some("main branch could not be verified"),
            ),
            (
                ResponseTemplate::new(200).set_body_json(json!({"empty": false})),
                Some(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"name": "main", "commit": {"id": main}})),
                ),
                None,
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/example/library"))
                .respond_with(repository)
                .expect(1)
                .mount(&server)
                .await;
            if let Some(branch) = branch {
                Mock::given(method("GET"))
                    .and(path("/api/v1/repos/example/library/branches/main"))
                    .respond_with(branch)
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            let forge =
                ForgejoForge::new(&server.uri(), "example/library", "fixture-only".into()).unwrap();
            let result = forge.verify_firm_library().await;
            if let Some(message) = expected {
                let diagnostic = format!("{:#}", result.unwrap_err());
                assert!(diagnostic.contains(message), "{diagnostic}");
                if message.starts_with("Forgejo refused") {
                    assert!(!diagnostic.contains("absent"), "{diagnostic}");
                }
            } else {
                result.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn fleet_hold_identifies_the_exact_waiting_head_and_missing_package() {
        use crate::projects::release_review::ReleaseForge as _;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/example-process/actions/runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": [
                {"id": 2, "commit_sha": "waiting", "event": "pull_request", "workflow_id": "ci.yml", "status": "waiting"},
                {"id": 3, "commit_sha": "running", "event": "pull_request", "workflow_id": "gate.yml", "status": "waiting"},
                {"id": 4, "commit_sha": "running", "event": "pull_request", "workflow_id": "gate.yml", "status": "running"}
            ]})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/packages/navigator/generic/navigator/26.12.2/navigator-26.12.2-linux.tar.gz",
            ))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/v1/repos/example/example-process/actions/runners",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        let forge =
            ForgejoForge::new(&server.uri(), "example/example-process", "fixture".into()).unwrap();
        let mut review = ReviewRef {
            number: 1,
            head_sha: "running".into(),
            url: String::new(),
        };
        assert_eq!(forge.pending_hold(&review, "26.12.2").await, None);
        review.head_sha = "waiting".into();
        let hold = forge.pending_hold(&review, "26.12.2").await.unwrap();
        assert_eq!(hold["reason"], "no runner registered");
        assert_eq!(hold["issue"], "ENG-1449");
        assert_eq!(hold["package"], "missing");
        assert_eq!(hold["publisher"], "required");
    }

    /// ENG-1492: the preview reads the standing runner queue from the same
    /// org endpoint the in-cluster controller polls, counts the jobs waiting
    /// for a runner, and refuses an unreadable queue instead of guessing.
    #[tokio::test]
    async fn the_standing_runner_queue_is_read_or_refused() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example/actions/runners/jobs"))
            .and(query_param("labels", "self-hosted"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 1, "repo_id": 7, "status": "waiting"},
                {"id": 2, "repo_id": 7},
                {"id": 3, "repo_id": 9, "status": "running"}
            ])))
            .mount(&server)
            .await;
        let forge = ForgejoForge::new(&server.uri(), "example/sample-litigation", "fixture".into())
            .unwrap();
        let queue = forge.standing_runner_queue().await.unwrap();
        assert_eq!(queue["status"], "ready");
        assert_eq!(queue["waiting_jobs"], 2);

        // Forgejo answers an idle queue with `null`.
        for idle in [json!(null), json!([])] {
            let queue = queue_answering(ResponseTemplate::new(200).set_body_json(idle))
                .await
                .unwrap();
            assert_eq!(queue["status"], "ready");
            assert_eq!(queue["waiting_jobs"], 0);
        }

        for refusal in [
            ResponseTemplate::new(403),
            ResponseTemplate::new(500),
            ResponseTemplate::new(200).set_body_json(json!({"jobs": 1})),
        ] {
            let error = queue_answering(refusal).await.unwrap_err().to_string();
            assert!(error.contains("standing runner queue"), "{error}");
        }
    }

    async fn queue_answering(answer: ResponseTemplate) -> Result<Value> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example/actions/runners/jobs"))
            .respond_with(answer)
            .mount(&server)
            .await;
        ForgejoForge::new(&server.uri(), "example/sample-litigation", "fixture".into())?
            .standing_runner_queue()
            .await
    }

    #[test]
    fn release_remote_uses_the_configured_forgejo_root() -> Result<()> {
        let root = "https://forge.example.test/git/";
        assert_eq!(
            ForgejoForge::remote_repository(root, "https://forge.example.test/git/firm/matter.git")
                .unwrap(),
            "firm/matter"
        );
        assert_eq!(
            ForgejoForge::remote_repository(root, "git@forge.example.test:firm/matter.git")?,
            "firm/matter"
        );
        assert!(ForgejoForge::remote_repository(
            root,
            "https://forge.example.test/other/firm/matter"
        )
        .is_err());
        Ok(())
    }
    #[tokio::test]
    async fn deployment_selects_exact_push_commit_and_its_jobs() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample-litigation/actions/runs"))
            .and(query_param("head_sha", "merged"))
            .and(query_param("event", "push"))
            .and(query_param("workflow_id", "cd.yml"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": [
                {"id": 4, "index_in_repo": 3, "commit_sha": "merged", "workflow_id": "cd.yml",
                 "event": "push", "html_url": "https://forge.example/actions/runs/3", "status": "failure"},
                {"id": 5, "index_in_repo": 4, "commit_sha": "different", "workflow_id": "cd.yml",
                 "event": "push", "html_url": "wrong", "status": "success"},
                {"id": 6, "index_in_repo": 5, "commit_sha": "merged", "workflow_id": "gate.yml",
                 "event": "push", "html_url": "wrong workflow", "status": "success"}
            ]}))).expect(1).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample-litigation/actions/tasks"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": [
                {"name": "seeds", "status": "failure", "head_sha": "merged", "workflow_id": "cd.yml", "run_number": 3},
                {"name": "gate", "status": "success", "head_sha": "merged", "workflow_id": "cd.yml", "run_number": 2}
            ]}))).expect(1).mount(&server).await;
        let forge =
            ForgejoForge::new(&server.uri(), "example/sample-litigation", "t".into()).unwrap();
        let run = forge.deployment("merged").await.unwrap().unwrap();
        assert_eq!(run.conclusion.as_deref(), Some("failure"));
        assert_eq!(run.jobs.len(), 1);
        assert_eq!(run.jobs[0].name, "seeds");
    }

    #[tokio::test]
    async fn branch_reuse_ignores_a_fork_with_the_same_branch_name() {
        let server = MockServer::start().await;
        let pull = |number, repository| {
            json!({
                "number": number,
                "head": {"sha": "head", "ref": "change", "repo": {"full_name": repository}},
                "base": {"sha": "base", "ref": "main"},
                "html_url": format!("https://forge.example/pulls/{number}"),
                "draft": false, "merged": false, "merge_commit_sha": null, "mergeable": true
            })
        };
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample-litigation/pulls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                pull(7, "another/sample-litigation"),
                pull(8, "example/sample-litigation")
            ])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/repos/example/sample-litigation/pulls"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let forge =
            ForgejoForge::new(&server.uri(), "example/sample-litigation", "t".into()).unwrap();
        let review = forge
            .open_review(ReviewRequest {
                head_branch: "change".into(),
                base_branch: "main".into(),
                title: "A change".into(),
                body: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(review.number, 8);
    }

    #[tokio::test]
    async fn merged_review_resumption_matches_the_exact_topic_and_head() {
        let server = MockServer::start().await;
        let pull = |number, repository, head, topic, base| {
            json!({
                "number": number,
                "head": {
                    "sha": head,
                    "ref": format!("refs/pull/{number}/head"),
                    "label": topic,
                    "repo": {"full_name": repository}
                },
                "base": {"sha": "base", "ref": base},
                "html_url": format!("https://forge.example/pulls/{number}"),
                "draft": false, "merged": true, "merge_commit_sha": "merged", "mergeable": false
            })
        };
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample-litigation/pulls"))
            .and(query_param("state", "closed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                pull(
                    7,
                    "another/sample-litigation",
                    "head",
                    "push/change",
                    "release"
                ),
                pull(
                    8,
                    "example/sample-litigation",
                    "older-head",
                    "push/change",
                    "release"
                ),
                pull(
                    9,
                    "example/sample-litigation",
                    "head",
                    "push/other",
                    "release"
                ),
                pull(
                    10,
                    "example/sample-litigation",
                    "head",
                    "push/change",
                    "main"
                ),
                pull(
                    11,
                    "example/sample-litigation",
                    "head",
                    "push/change",
                    "release"
                ),
            ])))
            .expect(1)
            .mount(&server)
            .await;
        let forge =
            ForgejoForge::new(&server.uri(), "example/sample-litigation", "t".into()).unwrap();
        let review = forge
            .find_merged_review("push/change", "release", "head")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(review.number, 11);
    }

    #[tokio::test]
    async fn a_missing_required_status_stays_pending() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/example/sample-litigation/pulls/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "number": 7, "head": {"sha": "head", "ref": "change"},
                "base": {"sha": "base", "ref": "main"}, "html_url": "https://forge.example/pulls/7",
                "draft": false, "merged": false, "merge_commit_sha": null, "mergeable": true
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/v1/repos/example/sample-litigation/commits/head/status",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"statuses": []})))
            .mount(&server)
            .await;
        let forge =
            ForgejoForge::new(&server.uri(), "example/sample-litigation", "t".into()).unwrap();
        let review = ReviewRef {
            number: 7,
            head_sha: "head".into(),
            url: "https://forge.example/pulls/7".into(),
        };
        assert_eq!(
            forge.check_verdict(&review).await.unwrap(),
            CheckVerdict::Pending
        );
    }

    const REPOSITORY: &str = "example/sample-litigation";

    fn review() -> ReviewRef {
        ReviewRef {
            number: 7,
            head_sha: "head".into(),
            url: "https://forge.example/pulls/7".into(),
        }
    }

    /// Pull 7 from this repository's `change` branch, with `fields` laid over it.
    fn pull_with(fields: &serde_json::Value) -> serde_json::Value {
        let mut pull = json!({
            "number": 7,
            "head": {"sha": "head", "ref": "change", "repo": {"full_name": REPOSITORY}},
            "base": {"sha": "base", "ref": "main"},
            "html_url": "https://forge.example/pulls/7",
            "draft": false, "merged": false, "merge_commit_sha": null, "mergeable": true
        });
        for (key, value) in fields.as_object().unwrap() {
            pull[key] = value.clone();
        }
        pull
    }

    async fn answer(server: &MockServer, verb: &str, suffix: &str, body: serde_json::Value) {
        Mock::given(method(verb))
            .and(path(format!("/api/v1/{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    /// A run whose jobs the forge does not serve has no failure detail.
    #[tokio::test]
    async fn a_run_the_forge_cannot_describe_has_no_failure_detail() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        let run = DeploymentRun {
            url: format!("{}/{REPOSITORY}/actions/runs/7", server.uri()),
            commit: "a".repeat(40),
            conclusion: Some("failure".into()),
            jobs: Vec::new(),
        };
        assert_eq!(forge.failure_detail(&run).await, None);
    }

    #[tokio::test]
    async fn the_required_status_and_mergeability_decide_the_verdict() {
        for (pull, state, expected) in [
            (
                json!({}),
                "failure",
                CheckVerdict::Failed(REQUIRED_CHECK_CONTEXT.into()),
            ),
            (json!({}), "success", CheckVerdict::Green),
            (
                json!({"mergeable": false}),
                "success",
                CheckVerdict::Conflict,
            ),
            (
                json!({"mergeable": false, "merged": true}),
                "success",
                CheckVerdict::Green,
            ),
            (json!({}), "pending", CheckVerdict::Pending),
        ] {
            let server = MockServer::start().await;
            let pulls = format!("repos/{REPOSITORY}/pulls/7");
            answer(&server, "GET", &pulls, pull_with(&pull)).await;
            let statuses = json!({"statuses": [
                {"context": "another", "state": "failure"},
                {"context": REQUIRED_CHECK_CONTEXT, "state": state},
            ]});
            let status = format!("repos/{REPOSITORY}/commits/head/status");
            answer(&server, "GET", &status, statuses).await;
            let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
            assert_eq!(forge.check_verdict(&review()).await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn a_merge_is_reported_only_from_the_reviewed_head() {
        for (pull, expected) in [
            (json!({}), Ok(None)),
            (
                json!({"merged": true, "merge_commit_sha": "merged"}),
                Ok(Some("merged".to_string())),
            ),
            (json!({"merged": true, "merge_commit_sha": ""}), Ok(None)),
            (
                json!({"head": {"sha": "newer", "ref": "change"}}),
                Err("review head changed; re-run the verb before merging".to_string()),
            ),
        ] {
            let server = MockServer::start().await;
            let pulls = format!("repos/{REPOSITORY}/pulls/7");
            answer(&server, "GET", &pulls, pull_with(&pull)).await;
            let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
            let merged = forge.merge_commit(&review()).await;
            assert_eq!(merged.map_err(|error| error.to_string()), expected);
            if let Ok(Some(merge_commit)) = expected {
                let armed = forge.arm_merge(&review()).await.unwrap();
                assert_eq!(armed, ArmOutcome::MergedNow { merge_commit });
            }
        }
    }

    #[tokio::test]
    async fn a_new_review_is_opened_for_this_repository_and_never_as_a_draft() {
        let request = || ReviewRequest {
            head_branch: "change".into(),
            base_branch: "main".into(),
            title: "A change".into(),
            body: "Why".into(),
        };
        for (existing, created, expected) in [
            (json!([]), json!({}), Ok(7)),
            (
                json!([]),
                json!({"head": {"sha": "head", "ref": "change", "repo": {"full_name": "fork/x"}}}),
                Err("created review request belongs to another source repository"),
            ),
            (
                json!([pull_with(&json!({"draft": true}))]),
                json!({}),
                Err("the existing review request is a draft; mark it ready before continuing"),
            ),
            (
                json!([pull_with(
                    &json!({"base": {"sha": "base", "ref": "release"}})
                )]),
                json!({}),
                Err("existing review request targets another base"),
            ),
        ] {
            let server = MockServer::start().await;
            let pulls = format!("repos/{REPOSITORY}/pulls");
            answer(&server, "GET", &pulls, existing).await;
            Mock::given(method("POST"))
                .and(path(format!("/api/v1/{pulls}")))
                .and(wiremock::matchers::body_json(json!({
                    "title": "A change", "head": "change", "base": "main", "body": "Why"
                })))
                .respond_with(ResponseTemplate::new(201).set_body_json(pull_with(&created)))
                .mount(&server)
                .await;
            let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
            let opened = forge.open_review(request()).await;
            assert_eq!(
                opened
                    .map(|review| review.number)
                    .map_err(|error| error.to_string()),
                expected.map_err(str::to_owned)
            );
        }
    }

    /// A topic branch pushed again after its review merged: Forgejo reports
    /// the merged review's head as the branch tip, so only the review's
    /// retained ref names the head that merged.
    #[tokio::test]
    async fn a_reused_topic_after_its_review_merged_opens_a_new_review() {
        for (branch_tip, retained, resumed) in [("new-head", "head", false), ("head", "head", true)]
        {
            let server = MockServer::start().await;
            let pulls = format!("/api/v1/repos/{REPOSITORY}/pulls");
            Mock::given(method("GET"))
                .and(path(&pulls))
                .and(query_param("state", "closed"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([pull_with(
                    &json!({
                        "head": {"sha": branch_tip, "ref": "change", "repo": {"full_name": REPOSITORY}},
                        "merged": true, "merge_commit_sha": "old-merge", "mergeable": false
                    })
                )])))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(&pulls))
                .and(query_param("state", "open"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&server)
                .await;
            answer(
                &server,
                "GET",
                &format!("repos/{REPOSITORY}/git/refs/pull/7/head"),
                json!([{"ref": "refs/pull/7/head", "object": {"type": "commit", "sha": retained}}]),
            )
            .await;
            Mock::given(method("POST"))
                .and(path(&pulls))
                .respond_with(ResponseTemplate::new(201).set_body_json(pull_with(&json!({
                    "number": 8,
                    "head": {"sha": "new-head", "ref": "change", "repo": {"full_name": REPOSITORY}},
                    "html_url": "https://forge.example/pulls/8"
                }))))
                .mount(&server)
                .await;
            let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
            let found = forge
                .find_merged_review("change", "main", branch_tip)
                .await
                .unwrap();
            assert_eq!(found.map(|review| review.number), resumed.then_some(7));
            if !resumed {
                let opened = forge
                    .open_review(ReviewRequest {
                        head_branch: "change".into(),
                        base_branch: "main".into(),
                        title: "A change".into(),
                        body: String::new(),
                    })
                    .await
                    .unwrap();
                assert_eq!((opened.number, opened.head_sha.as_str()), (8, "new-head"));
            }
        }
    }

    #[tokio::test]
    async fn scoped_preflight_refuses_wrong_repository_or_read_only_access() {
        for (full_name, push) in [(REPOSITORY, false), ("other/repository", true)] {
            let server = MockServer::start().await;
            let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
            answer(
                &server,
                "GET",
                &format!("repos/{REPOSITORY}/"),
                json!({
                    "full_name": full_name, "permissions": {"push": push}
                }),
            )
            .await;
            assert!(forge.identity().await.is_err());
        }
    }

    #[tokio::test]
    async fn repository_scoped_access_needs_no_user_lookup_and_still_checks_actions() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        let error = forge.identity().await.unwrap_err();
        assert_eq!(error.to_string(), "Forgejo request refused");
        assert!(forge.remote_reachable().await.is_err());
        assert!(forge
            .find_merged_review("change", "main", "head")
            .await
            .is_err());

        let repository = format!("repos/{REPOSITORY}/");
        answer(
            &server,
            "GET",
            &repository,
            json!({
                "full_name": REPOSITORY, "permissions": {"push": true}
            }),
        )
        .await;
        assert_eq!(
            forge.identity().await.unwrap(),
            format!("repository credential for {REPOSITORY}")
        );
        forge.remote_reachable().await.unwrap();
        let primary = format!("repos/{REPOSITORY}");
        answer(&server, "GET", &primary, json!({"has_actions": false})).await;
        let error = forge.verify_workspace().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Forgejo Actions are disabled for the Project's primary repository"
        );
        let runs = format!("repos/{REPOSITORY}/actions/runs");
        answer(&server, "GET", &runs, json!({"workflow_runs": []})).await;
        assert!(forge.verification(&review()).await.unwrap().is_none());
        assert!(ForgejoForge::new(&server.uri(), "not a repository", "t".into()).is_err());
    }

    #[test]
    fn a_checkout_binds_only_to_the_configured_forgejo_origin() {
        std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", "https://forge.example.test");
        for (origin, expected) in [
            (
                "git@forge.example.test:example/sample-litigation.git",
                Ok(()),
            ),
            (
                "https://forge.example.test/example/sample-litigation",
                Ok(()),
            ),
            (
                "ssh://git@forge.example.test/example/sample-litigation.git",
                Ok(()),
            ),
            (
                "https://other.example.test/example/sample-litigation",
                Err("checkout remote differs from configured Forgejo host"),
            ),
            (
                "http://forge.example.test/example/sample-litigation",
                Err("checkout remote differs from configured Forgejo origin"),
            ),
        ] {
            let bound = ForgejoForge::from_remote_with(origin, |_| Ok("test-oauth-token".into()));
            assert_eq!(
                bound
                    .map(|forge| assert_eq!(forge.repository, REPOSITORY))
                    .map_err(|error| error.to_string()),
                expected.map_err(str::to_owned),
                "{origin}"
            );
        }
    }

    #[test]
    fn the_forge_root_comes_from_the_remote_when_none_is_configured() {
        for (remote, root) in [
            (
                "git@forge.example.test:a/b.git",
                "https://forge.example.test",
            ),
            (
                "ssh://git@forge.example.test:2222/a/b",
                "https://forge.example.test",
            ),
            (
                "https://forge.example.test/a/b",
                "https://forge.example.test",
            ),
            (
                "https://git@forge.example.test:3000/a/b",
                "https://forge.example.test:3000",
            ),
            ("http://127.0.0.1:8080/a/b", "http://127.0.0.1:8080"),
        ] {
            assert_eq!(ForgejoForge::remote_root(remote).unwrap(), root, "{remote}");
        }
        for remote in [
            "file:///srv/a/b",
            "/srv/a/b",
            "ftp://forge.example.test/a/b",
        ] {
            assert!(ForgejoForge::remote_root(remote).is_err(), "{remote}");
        }
    }

    /// `git clone https://user@host/...` is the same origin as the plain URL;
    /// only an embedded password is refused.
    #[test]
    fn a_remote_that_names_a_user_is_the_same_origin() {
        let root = "https://forge.example.test";
        for remote in [
            "https://git@forge.example.test/a/b.git",
            "https://nick@forge.example.test/a/b",
        ] {
            assert_eq!(
                ForgejoForge::remote_repository(root, remote).unwrap(),
                "a/b"
            );
        }
        let error =
            ForgejoForge::remote_repository(root, "https://nick:secret@forge.example.test/a/b")
                .unwrap_err();
        assert!(error.to_string().contains("differs from configured"));
        assert!(!error.to_string().contains("secret"));
    }

    #[test]
    fn the_checkout_uses_the_origin_bound_git_credential() {
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        let remote = "https://git@forge.example.test/example/sample-litigation.git";
        let forge = ForgejoForge::from_remote_with(remote, |root| {
            assert_eq!(root, "https://forge.example.test");
            Ok("git-token".to_owned())
        })
        .unwrap();
        assert_eq!(forge.token, "git-token");
        assert_eq!(forge.repository, REPOSITORY);
        let error = ForgejoForge::from_remote_with(remote, |_| bail!("no credential"))
            .err()
            .unwrap();
        assert!(error.to_string().contains("no credential"));
    }

    /// The real lookup, against an isolated git configuration whose helper
    /// holds one credential: no keychain, no prompt, nothing printed.
    #[test]
    fn git_credential_fill_reads_the_helper_for_the_forge_host_only() {
        let minted = chrono::Utc::now().timestamp();
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("gitconfig");
        std::fs::write(
            &config,
            format!("[credential \"https://forge.example.test\"]\n\thelper = \"!f() {{ echo username=oauth; echo password=oauth-token; echo password_expiry_utc={}; }}; f\"\n", minted + 300),
        )
        .unwrap();
        let env = [
            ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ];
        assert_eq!(
            git_credential_token("https://forge.example.test", &env).unwrap(),
            "oauth-token"
        );
        let error = git_credential_token("https://other.example.test", &env).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("other.example.test"), "{message}");
        assert!(message.contains("navigator-release"), "{message}");
        assert!(!message.contains("oauth-token"), "{message}");
        let mismatched = std::fs::read_to_string(&config).unwrap().replace(
            "echo username=oauth",
            "echo host=other.example.test; echo username=oauth",
        );
        std::fs::write(&config, mismatched).unwrap();
        assert!(git_credential_token("https://forge.example.test", &env).is_err());
        // The standing token carries no expiry; a minted one past an hour is refused.
        let expiry = format!("; echo password_expiry_utc={}", minted + 300);
        let standing = std::fs::read_to_string(&config)
            .unwrap()
            .replace("echo host=other.example.test; ", "");
        std::fs::write(&config, standing.replace(&expiry, "")).unwrap();
        assert_eq!(
            git_credential_token("https://forge.example.test", &env).unwrap(),
            "oauth-token"
        );
        let long_lived = format!(
            "; echo password_expiry_utc={}",
            chrono::Utc::now().timestamp() + 7200
        );
        std::fs::write(&config, standing.replace(&expiry, &long_lived)).unwrap();
        assert!(git_credential_token("https://forge.example.test", &env).is_err());
    }

    #[tokio::test]
    async fn a_refused_credential_names_its_source_and_the_recovery() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into())
            .unwrap()
            .with_credential("the git credential for forge.example.test".into());
        for status in [401, 403] {
            wiremock::Mock::given(wiremock::matchers::any())
                .respond_with(wiremock::ResponseTemplate::new(status))
                .mount(&server)
                .await;
            let message = forge.remote_reachable().await.unwrap_err().to_string();
            assert!(
                message.contains("the git credential for forge.example.test"),
                "{message}"
            );
            assert!(message.contains("navigator-release"), "{message}");
            server.reset().await;
        }
    }

    /// Archiving patches the repository, the review page reads open pulls,
    /// and a dry-run reconcile names each control that drifted without
    /// writing.
    #[tokio::test]
    async fn archive_reviews_and_a_policy_preview_read_this_repository() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/repos/{REPOSITORY}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"archived": true})))
            .expect(1)
            .mount(&server)
            .await;
        forge.set_archived().await.unwrap();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{REPOSITORY}/pulls")))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "number": 3, "title": "Synthetic review", "draft": false,
                "html_url": "https://forge.example/pulls/3", "user": {"login": "synthetic"},
                "requested_reviewers": [], "requested_teams": []
            }])))
            .mount(&server)
            .await;
        assert_eq!(forge.review_page(2).await.unwrap().len(), 1);

        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}"),
            json!({"private": true}),
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}/branch_protections"),
            json!([]),
        )
        .await;
        forge.reconcile_policy(true).await.unwrap();
        assert!(forge.require_review_team("Not A Slug", true).await.is_err());
        assert_eq!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|request| request.method.as_str() == "PATCH")
                .count(),
            1,
            "the preview writes nothing"
        );
    }

    /// A repository whose readable controls already match the policy passes
    /// the workspace check, previews and applies no reconcile drift, and keeps
    /// the selected reviewer team it already requires.
    #[tokio::test]
    async fn matching_governance_verifies_and_keeps_the_review_team() {
        use model::forgejo_governance::Policy;
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        let mut repository = Policy::repository();
        repository["private"] = json!(true);
        repository["has_actions"] = json!(true);
        repository["full_name"] = json!(REPOSITORY);
        let read = repository.clone();
        answer(&server, "GET", &format!("repos/{REPOSITORY}"), read).await;
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/repos/{REPOSITORY}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1..)
            .mount(&server)
            .await;
        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}/branch_protections"),
            json!([{"rule_name": "main"}]),
        )
        .await;
        let mut main = Policy::new(REQUIRED_CHECK_CONTEXT).unwrap().branch();
        for (key, value) in [
            ("required_approvals", json!(1)),
            ("enable_approvals_whitelist", json!(true)),
            ("approvals_whitelist_teams", json!(["reviewers"])),
            ("approvals_whitelist_username", json!([])),
            ("dismiss_stale_approvals", json!(true)),
        ] {
            main[key] = value;
        }
        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}/branch_protections/main"),
            main,
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}/teams/reviewers"),
            json!({"name": "reviewers", "permission": "admin"}),
        )
        .await;
        forge.verify_workspace().await.unwrap();
        // A setting that drifted once is named, then written.
        let mut drifted = repository.clone();
        drifted["allow_rebase"] = json!(true);
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{REPOSITORY}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(drifted))
            .with_priority(1)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        forge.reconcile_policy(false).await.unwrap();
        forge.reconcile_policy(true).await.unwrap();
        forge.reconcile_policy(false).await.unwrap();
        forge.require_review_team("reviewers", true).await.unwrap();
        forge.require_review_team("reviewers", false).await.unwrap();
    }

    #[test]
    fn an_unset_root_falls_back_to_the_remotes_own_host() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_unset_root_falls_back_to_the_remotes_own_host"
        )) {
            return;
        }
        let bind = |remote: &str| {
            ForgejoForge::from_remote_with(remote, |root: &str| {
                assert_eq!(root, "https://forge.example.test");
                Ok("fixture".to_owned())
            })
        };
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        let forge = bind("git@forge.example.test:firm/matter.git").unwrap();
        assert_eq!(forge.repository, "firm/matter");
        assert!(bind("not a remote").is_err());
        std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", "https://forge.example.test");
        let forge = bind("https://forge.example.test/firm/matter.git").unwrap();
        assert_eq!(forge.repository, "firm/matter");
        assert!(bind("https://other.example.test/firm/matter.git").is_err());
        assert!(bind("git@other.example.test:firm/matter.git").is_err());
    }

    #[tokio::test]
    async fn a_full_page_of_jobs_or_reviews_reads_the_next_one() {
        let server = MockServer::start().await;
        let page = |leaf: &'static str, number: &'static str, body: serde_json::Value| {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/{REPOSITORY}/{leaf}")))
                .and(query_param("page", number))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
        };
        let job = |head: &str| json!({"name": "ship", "status": "success", "head_sha": head, "workflow_id": "cd.yml", "run_number": 3});
        let others = vec![job("other"); 50];
        page("actions/tasks", "1", json!({"workflow_runs": others})).await;
        page(
            "actions/tasks",
            "2",
            json!({"workflow_runs": [job("merged")]}),
        )
        .await;
        let elsewhere = pull_with(&json!({"head": {"sha": "head", "ref": "other"}}));
        page("pulls", "1", json!(vec![elsewhere; 50])).await;
        page("pulls", "2", json!([pull_with(&json!({}))])).await;
        let runs = json!({"workflow_runs": [
            {"id": 4, "index_in_repo": 3, "commit_sha": "merged", "workflow_id": "cd.yml",
             "event": "push", "html_url": "https://forge.example/actions/runs/3", "status": "success"}
        ]});
        answer(
            &server,
            "GET",
            &format!("repos/{REPOSITORY}/actions/runs"),
            runs,
        )
        .await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        let run = forge.deployment("merged").await.unwrap().unwrap();
        assert_eq!(run.jobs.len(), 1);
        let request = ReviewRequest {
            head_branch: "change".into(),
            base_branch: "main".into(),
            title: "A change".into(),
            body: String::new(),
        };
        assert_eq!(forge.open_review(request).await.unwrap().number, 7);
    }

    #[tokio::test]
    async fn the_main_revision_is_the_branchs_commit() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), REPOSITORY, "t".into()).unwrap();
        assert!(forge.main_revision().await.is_err());
        let route = format!("repos/{REPOSITORY}/branches/main");
        answer(&server, "GET", &route, json!({"commit": {"id": "abc"}})).await;
        assert_eq!(forge.main_revision().await.unwrap(), "abc");
    }
}
