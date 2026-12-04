//! File the exact Project snapshot, then freeze its recorded private forges.

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use model::projects::ClosureReason;
use serde::{Deserialize, Serialize};
use std::{path::Path, process::ExitCode};

use super::{
    forge_forgejo::ForgejoForge,
    forge_github::GitHubForge,
    lifecycle::{git_text, github_origin, github_token},
    manifest, workspace,
};
use crate::remote::{self, DocumentClient};

#[derive(Deserialize)]
pub(super) struct MainBranch {
    name: String,
    commit: MainCommit,
}

#[derive(Deserialize)]
struct MainCommit {
    #[serde(alias = "id")]
    sha: String,
}

#[derive(Serialize)]
pub(super) struct ForgeState {
    main: String,
    archived: bool,
}

impl MainBranch {
    pub(super) fn state(self, archived: bool) -> Result<ForgeState> {
        ensure!(
            self.name == "main"
                && matches!(self.commit.sha.len(), 40 | 64)
                && self.commit.sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "forge did not return an exact main commit"
        );
        Ok(ForgeState {
            main: self.commit.sha,
            archived,
        })
    }
}

struct Forges {
    github: Option<GitHubForge>,
    forgejo: ForgejoForge,
}

#[derive(Serialize)]
struct ForgeStates {
    github: Option<ForgeState>,
    forgejo: ForgeState,
}

impl ForgeStates {
    fn verify(&self, expected: &str) -> Result<()> {
        ensure!(
            self.forgejo.main.eq_ignore_ascii_case(expected)
                && self.github.as_ref().is_none_or(|state| state.main.eq_ignore_ascii_case(expected)),
            "Project archive main differs: checkout or filed commit {expected}, Forgejo {}, GitHub {}",
            self.forgejo.main,
            self.github.as_ref().map_or("not configured", |state| state.main.as_str())
        );
        Ok(())
    }
}

impl Forges {
    async fn connect(dir: &Path, code: &str, remotes: workspace::Remotes) -> Result<Self> {
        ensure!(
            !remotes.github_unavailable,
            "the Project's registered GitHub mirror is unavailable to this login"
        );
        let primary = remotes
            .origin
            .context("the Project has no recorded repository")?;
        let primary_github = github_origin(dir, &primary).await;
        let (github, forgejo) = if let Some(github) = primary_github {
            ensure!(
                remotes.forgejo_status == "verified",
                "the Project's Forgejo repository is unverified ({})",
                remotes.forgejo_status
            );
            (
                Some(github),
                remotes
                    .forgejo
                    .context("the Project's Forgejo mirror URL is missing")?,
            )
        } else {
            let github = match remotes.github.as_deref() {
                Some(mirror) => Some(
                    github_origin(dir, mirror)
                        .await
                        .context("invalid recorded GitHub mirror")?,
                ),
                None => None,
            };
            (github, primary)
        };
        let github = github
            .map(|(owner, name)| {
                ensure!(
                    name == code,
                    "the GitHub repository name differs from the Project"
                );
                model::forgejo_governance::repository_target(&format!("{owner}/{name}"))?;
                GitHubForge::new("https://api.github.com", &owner, &name, &github_token()?)
            })
            .transpose()?;
        let forgejo = ForgejoForge::from_remote(&forgejo)?;
        ensure!(
            forgejo.repository_name() == code,
            "the Forgejo repository name differs from the Project"
        );
        Ok(Self { github, forgejo })
    }

    async fn states(&self) -> Result<ForgeStates> {
        let github = async {
            match &self.github {
                Some(forge) => forge
                    .archive_state()
                    .await
                    .map(Some)
                    .context("read GitHub archive state"),
                None => Ok(None),
            }
        };
        let forgejo = async {
            self.forgejo
                .archive_state()
                .await
                .context("read Forgejo archive state")
        };
        let (github, forgejo) = tokio::try_join!(github, forgejo)?;
        Ok(ForgeStates { github, forgejo })
    }

    async fn apply(&self, expected: &str) -> Result<()> {
        let before = self.states().await?;
        before.verify(expected)?;
        let github = async {
            if let Some((forge, state)) = self.github.as_ref().zip(before.github.as_ref()) {
                if !state.archived {
                    forge.set_archived().await?;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let forgejo = async {
            if !before.forgejo.archived {
                self.forgejo.set_archived().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (github, forgejo) = tokio::join!(github, forgejo);
        // A write can succeed even when its response is lost. Read the provider state again.
        let after = self.states().await.with_context(|| {
            format!("archive readback failed (GitHub: {github:?}; Forgejo: {forgejo:?})")
        })?;
        println!("{}", serde_json::to_string(&after)?);
        after.verify(expected)?;
        ensure!(
            after.forgejo.archived,
            "Forgejo did not confirm the archive: {forgejo:?}"
        );
        ensure!(
            after.github.as_ref().is_none_or(|state| state.archived),
            "GitHub did not confirm the archive: {github:?}"
        );
        Ok(())
    }
}

pub(super) async fn status(
    host: &str,
    code: &str,
    remotes: workspace::Remotes,
) -> serde_json::Value {
    let result = async {
        let forges = Forges::connect(Path::new("."), code, remotes).await?;
        let states = forges.states().await?;
        let client = DocumentClient::connect(Some(host), code).await?;
        let filed = filed_commit(&client).await?;
        let parity = filed
            .as_deref()
            .is_some_and(|commit| states.verify(commit).is_ok());
        Ok::<_, anyhow::Error>(
            serde_json::json!({"forges":states,"filed_commit":filed,"matches_filed_commit":parity}),
        )
    }
    .await;
    result.unwrap_or_else(|error| serde_json::json!({"error":format!("{error:#}")}))
}

fn checkout_head(root: &Path) -> Result<String> {
    let checkout = root.canonicalize()?;
    ensure!(
        Path::new(&git_text(root, &["rev-parse", "--show-toplevel"])?).canonicalize()? == checkout,
        "use the Project checkout root"
    );
    ensure!(
        git_text(root, &["status", "--porcelain"])?.is_empty(),
        "refusing to archive a dirty Project repository"
    );
    git_text(root, &["rev-parse", "--verify", "HEAD^{commit}"])
}

async fn filed_commit(client: &DocumentClient) -> Result<Option<String>> {
    let documents = client.list_documents().await?;
    let mut archives = documents
        .iter()
        .filter(|doc| doc.kind.as_deref() == Some("closed_repository"));
    let Some(archive) = archives.next() else {
        return Ok(None);
    };
    ensure!(
        archives.next().is_none(),
        "more than one closed_repository revision needs reconciliation"
    );
    let commit = archive
        .metadata
        .as_ref()
        .and_then(|metadata| metadata["commit_sha"].as_str())
        .context("the filed repository archive has no recorded commit")?;
    Ok(Some(commit.to_string()))
}

pub(crate) struct CloseOptions {
    pub reason: ClosureReason,
    pub effective_at: Option<DateTime<Utc>>,
    pub no_archive: bool,
    pub dry_run: bool,
}

pub(crate) async fn close(
    host: Option<&str>,
    code: &str,
    root: &Path,
    options: CloseOptions,
) -> ExitCode {
    if options.no_archive && !options.dry_run {
        let closed = remote::matter_close(host, code, options.reason, options.effective_at).await;
        if closed != ExitCode::SUCCESS {
            return closed;
        }
        return remote::archive_repository(host, code, root).await;
    }
    let result = async {
        let head = checkout_head(root)?;
        let project = workspace::checkout_project(root, host).await?;
        ensure!(project.code == code, "selected Project differs from the checkout");
        ensure!(matches!(project.status.as_str(), "pitch" | "open"), "Project is not open or in pitch; use the repository archive command for an already closed Project");
        let forges = Forges::connect(root, code, project.repository_remotes).await?;
        let states = forges.states().await?;
        states.verify(&head)?;
        if options.dry_run {
            println!("{}", serde_json::to_string(&states)?);
            return Ok(());
        }
        let manifest = manifest::read(root).context("missing Project manifest")?;
        let host = host.or(manifest.host.as_deref());
        let client = DocumentClient::connect(host, code).await?;
        ensure!(filed_commit(&client).await?.is_none(), "the Project already has a filed repository archive");
        let closed = remote::matter_close(host, code, options.reason, options.effective_at).await;
        ensure!(closed == ExitCode::SUCCESS, "could not close the Project");
        remote::file_archive_at(&client, code, root, &head).await?;
        forges.apply(&head).await
    }.await;
    outcome(result, code)
}

pub(crate) async fn retry(host: Option<&str>, code: &str, root: &Path, dry_run: bool) -> ExitCode {
    let result = async {
        let head = checkout_head(root)?;
        let project = workspace::checkout_project(root, host).await?;
        ensure!(
            project.code == code,
            "selected Project differs from the checkout"
        );
        ensure!(
            project.status == "closed",
            "repository archive retry requires an already closed Project"
        );
        let manifest = manifest::read(root).context("missing Project manifest")?;
        let client = DocumentClient::connect(host.or(manifest.host.as_deref()), code).await?;
        let forges = Forges::connect(root, code, project.repository_remotes).await?;
        let states = forges.states().await?;
        states.verify(&head)?;
        let filed = filed_commit(&client).await?;
        if let Some(commit) = filed.as_deref() {
            states.verify(commit)?;
        }
        if dry_run {
            println!("{}", serde_json::to_string(&states)?);
            return Ok(());
        }
        if filed.is_none() {
            remote::file_archive_at(&client, code, root, &head).await?;
        }
        forges.apply(&head).await
    }
    .await;
    outcome(result, code)
}

fn outcome(result: Result<()>, code: &str) -> ExitCode {
    if let Err(error) = result {
        eprintln!("Project repository archive failed: {error:#}");
        eprintln!("After fixing the failure for a closed Project, retry from its checkout with `navigator project repository archive {code}`");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use wiremock::{
        matchers::{body_json, method, path},
        Mock, MockServer, Request, ResponseTemplate,
    };

    const HEAD: &str = "baaaaaaaaabaaaaaaaaabaaaaaaaaabaaaaaaaaa";
    const OTHER: &str = "caaaaaaaaacaaaaaaaaacaaaaaaaaacaaaaaaaaa";

    async fn forge(repo: &str, sha: &str, github: bool, mutations: u64) -> MockServer {
        let server = MockServer::start().await;
        let archived = Arc::new(AtomicBool::new(false));
        let state = Arc::clone(&archived);
        let provider = if github { "/repos" } else { "/api/v1/repos" };
        let base = format!("{provider}/{repo}");
        let full_name = repo.to_owned();
        Mock::given(method("GET"))
            .and(path(&base))
            .respond_with(move |_: &Request| {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "private": true,
                    "archived": state.load(Ordering::SeqCst),
                    "default_branch": "main",
                    "full_name": full_name,
                }))
            })
            .mount(&server)
            .await;
        let commit = if github {
            serde_json::json!({"sha":sha})
        } else {
            serde_json::json!({"id":sha})
        };
        Mock::given(method("GET"))
            .and(path(format!("{base}/branches/main")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"name":"main","commit":commit})),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&base))
            .and(body_json(serde_json::json!({"archived":true})))
            .respond_with(move |_: &Request| {
                archived.store(true, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"archived":true}))
            })
            .expect(mutations)
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn archive_confirms_both_forges_and_a_retry_does_not_write_twice() -> Result<()> {
        let github = forge("firm/matter", HEAD, true, 1).await;
        let forgejo = forge("firm/matter", HEAD, false, 1).await;
        let forges = Forges {
            github: Some(GitHubForge::new(
                &github.uri(),
                "firm",
                "matter",
                "mock-token",
            )?),
            forgejo: ForgejoForge::new(&forgejo.uri(), "firm/matter", "mock-token".into())?,
        };
        assert!(!forges.states().await?.forgejo.archived);
        forges.apply(HEAD).await?;
        forges.apply(HEAD).await?;
        github.verify().await;
        forgejo.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn archive_refuses_drift_without_writes_and_names_an_absent_mirror() -> Result<()> {
        let forgejo = forge("firm/matter", OTHER, false, 0).await;
        let forges = Forges {
            github: None,
            forgejo: ForgejoForge::new(&forgejo.uri(), "firm/matter", "mock-token".into())?,
        };
        let error = forges.apply(HEAD).await.unwrap_err().to_string();
        assert!(
            error.contains(HEAD)
                && error.contains(OTHER)
                && error.contains("GitHub not configured"),
            "{error}"
        );
        forgejo.verify().await;
        Ok(())
    }
}
