//! File the exact Project snapshot, then freeze its recorded private forges.

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use model::projects::ClosureReason;
use serde::{Deserialize, Serialize};
use std::{path::Path, process::ExitCode};
use uuid::Uuid;

use super::{
    forge_forgejo::ForgejoForge,
    forge_github::GitHubForge,
    lifecycle::{git_text, github_origin, github_token, published_main},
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
                && self
                    .github
                    .as_ref()
                    .is_none_or(|state| state.main.eq_ignore_ascii_case(expected)),
            "Project archive main differs: checkout or filed commit {expected}, Forgejo {}, GitHub {}",
            self.forgejo.main,
            self.github
                .as_ref()
                .map_or("not configured", |state| state.main.as_str())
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

struct FiledArchive {
    commit: String,
    slug: String,
}

/// The newest `closed_repository` row is the live archive. A later filing
/// uses its slug, so the new bytes are a revision of that asset.
pub(super) fn newest_closed_repository(
    documents: &[remote::LiveDocumentSummary],
) -> Option<&remote::LiveDocumentSummary> {
    documents
        .iter()
        .filter(|doc| doc.kind.as_deref() == Some("closed_repository"))
        .max_by_key(|doc| doc.id)
}

fn filed_archive_from(archive: &remote::LiveDocumentSummary) -> Result<FiledArchive> {
    let commit = archive
        .metadata
        .as_ref()
        .and_then(|metadata| metadata["commit_sha"].as_str())
        .context("the filed repository archive has no recorded commit")?;
    let slug = archive
        .slug
        .clone()
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(|| "closed_repository.zip".to_string());
    Ok(FiledArchive {
        commit: commit.to_string(),
        slug,
    })
}

async fn filed_archive(client: &DocumentClient) -> Result<Option<FiledArchive>> {
    let documents = client.list_documents().await?;
    newest_closed_repository(&documents)
        .map(filed_archive_from)
        .transpose()
}

async fn filed_commit(client: &DocumentClient) -> Result<Option<String>> {
    Ok(filed_archive(client).await?.map(|archive| archive.commit))
}

// The flags mirror the CLI's close flags one-for-one; bundling them is the
// point of the struct.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct CloseOptions {
    pub reason: ClosureReason,
    pub effective_at: Option<DateTime<Utc>>,
    /// Print the closeout plan and exit without closing or committing.
    pub plan_only: bool,
    pub deadlines: Option<super::deadline::DeadlineChoice>,
    pub no_archive: bool,
    pub dry_run: bool,
    /// Close the live Project with no checkout and file no repository snapshot.
    pub no_repository: bool,
}

/// Warn, before a close, about billing still to settle and a testimonial still to request. A warning, never a
/// refusal: a withdrawal or a declined pitch closes with either open.
pub(crate) async fn warn_closeout(host: Option<&str>, code: &str) {
    match super::status::read(host, Some(code)).await {
        Ok(value) => {
            let lines = super::status::closeout_lines(&value);
            if lines.iter().any(|line| line.contains("not complete")) {
                eprintln!(
                    "navigator project close: before closing {code}, finish the Closeout Checks:"
                );
                for line in lines {
                    eprintln!("  {line}");
                }
                eprintln!(
                    "  Settle billing with `navigator project billing status --project {code}` and \
                     `navigator project invoice list --project {code}`; ask the client for a testimonial \
                     from the Project portal."
                );
            }
        }
        Err(error) => {
            eprintln!("navigator project close: could not read the Closeout Checks: {error:#}");
        }
    }
}

/// Build the closeout plan from the live preview: every open Task retires,
/// every open Deadline takes the chosen or prompted decision. The plan rides
/// the close call itself, so the dispositions and the close commit in one
/// server-side transaction — the per-deadline HTTP calls are gone. With
/// `plan_only` the ID-and-disposition table prints and nothing is planned:
/// no close, no commit.
///
/// `None` means the matter holds no open items and closes without a plan.
pub(crate) async fn prepare_close_plan(
    host: Option<&str>,
    code: &str,
    choice: Option<super::deadline::DeadlineChoice>,
    plan_only: bool,
) -> Result<Option<serde_json::Value>> {
    let preview = crate::remote::closeout_preview(host, code).await?;
    let open_tasks: Vec<Uuid> = preview["tasks"]
        .as_array()
        .map_or(&[][..], |tasks| tasks.as_slice())
        .iter()
        .filter_map(|task| task["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()))
        .collect();
    let open_deadlines: Vec<super::deadline::OpenDeadline> = preview["deadlines"]
        .as_array()
        .map_or(&[][..], |deadlines| deadlines.as_slice())
        .iter()
        .filter_map(|deadline| {
            let id = deadline["id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())?;
            let title = deadline["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or("Deadline")
                .to_string();
            Some(super::deadline::OpenDeadline { id, title })
        })
        .collect();

    if plan_only {
        print_plan_table(&preview_table_rows(&preview, choice));
        println!("plan only: nothing was closed or dispositioned");
        return Ok(None);
    }
    if open_tasks.is_empty() && open_deadlines.is_empty() {
        return Ok(None);
    }

    let decisions = match choice {
        Some(choice) => open_deadlines
            .iter()
            .map(|deadline| {
                serde_json::json!({ "deadline_id": deadline.id, "decision": choice.as_str() })
            })
            .collect::<Vec<_>>(),
        None if std::io::IsTerminal::is_terminal(&std::io::stdin()) => {
            super::deadline::prompt_deadline_plan(&open_deadlines)?
                .into_iter()
                .map(|(id, chosen)| {
                    serde_json::json!({ "deadline_id": id, "decision": chosen.as_str() })
                })
                .collect::<Vec<_>>()
        }
        None => {
            // The refusal is the preview table itself: the same rows a
            // plan-only run prints, so the next close can carry the plan.
            // The table rides in the error too, where the CLI and MCP
            // surfaces surface it verbatim.
            print_plan_table(&preview_table_rows(&preview, None));
            let table = preview_table_rows(&preview, None).join("\n");
            anyhow::bail!(
                "open items need a decision before this Project can close. \
                 Pass --deadlines complete, --deadlines cancel, or --deadlines keep; \
                 run with --plan-only to print the proposed table.
{table}"
            );
        }
    };

    if !decisions.is_empty() || !open_tasks.is_empty() {
        print_plan_table(&preview_table_rows(&preview, choice));
    }
    Ok(Some(serde_json::json!({
        "closeout_id": Uuid::new_v4(),
        "closeout_reason": serde_json::Value::Null,
        "deadlines": decisions,
        "expected_open_task_ids": open_tasks,
    })))
}

/// The ID-and-disposition rows the plan-only table prints: the open Tasks
/// (always proposed retired) and each open Deadline under its chosen or
/// proposed decision.
fn preview_table_rows(
    preview: &serde_json::Value,
    choice: Option<super::deadline::DeadlineChoice>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for task in preview["tasks"]
        .as_array()
        .map_or(&[][..], |tasks| tasks.as_slice())
    {
        let id = task["id"].as_str().unwrap_or("?");
        let title = task["title"].as_str().unwrap_or("Task");
        let state = task["state"].as_str().unwrap_or("?");
        lines.push(format!("  Task {id} \"{title}\" (state {state}) — retire"));
    }
    for deadline in preview["deadlines"]
        .as_array()
        .map_or(&[][..], |deadlines| deadlines.as_slice())
    {
        let id = deadline["id"].as_str().unwrap_or("?");
        let title = deadline["title"].as_str().unwrap_or("Deadline");
        let due = deadline["due_at"].as_str().unwrap_or("?");
        let decision = match choice {
            Some(choice) => choice.as_str(),
            None => deadline["proposed_decision"].as_str().unwrap_or("retire"),
        };
        lines.push(format!(
            "  Deadline {id} \"{title}\" (due {due}) — {decision}"
        ));
    }
    lines
}

fn print_plan_table(lines: &[String]) {
    if !lines.is_empty() {
        println!("Closeout plan (nothing committed yet):");
        for line in lines {
            println!("{line}");
        }
    }
}

/// Close a Project that has no checkout, or whose checkout can never match the
/// live Brand (a retired host). The live Project, read through the signed-in
/// session, is the authority. No snapshot is filed; an internal note on the
/// Project says so.
async fn close_without_repository(
    host: Option<&str>,
    code: &str,
    options: CloseOptions,
) -> Result<()> {
    let (base, token) = remote::resolve(host)?;
    let project = super::surfaces::resolve_visible_project(&base, &token, code).await?;
    let status = project.status.as_deref().unwrap_or("open");
    ensure!(
        matches!(status, "pitch" | "open"),
        "Project is not open or in pitch (status {status})"
    );
    warn_closeout(host, code).await;
    let plan = prepare_close_plan(host, code, options.deadlines, options.plan_only).await?;
    if options.plan_only || options.dry_run {
        println!(
            "dry run: would close {code} ({}) and file no repository snapshot",
            options.reason.as_str()
        );
        return Ok(());
    }
    let closed = remote::matter_close(host, code, options.reason, options.effective_at, plan).await;
    ensure!(closed == ExitCode::SUCCESS, "could not close the Project");
    let client = DocumentClient::connect(host, code).await?;
    client
        .upload_bytes(
            &format!("{code}-closed-without-repository.txt"),
            format!(
                "{code} was closed ({}) with no repository snapshot: no checkout was available.\n",
                options.reason.as_str()
            )
            .as_bytes(),
            rules::kind::Kind::Unclassified.as_str(),
            None,
            Some("Closed without a repository snapshot"),
            Some("text/plain"),
            Some("closed_without_repository.txt"),
            Some(serde_json::json!({ "repository_snapshot": "not_filed" })),
        )
        .await
        .context("the Project closed, but the no-snapshot record could not be filed")?;
    println!("closed {code}; no repository snapshot was filed");
    Ok(())
}

pub(crate) async fn close(
    host: Option<&str>,
    code: &str,
    root: &Path,
    options: CloseOptions,
) -> ExitCode {
    if options.no_repository {
        let result = close_without_repository(host, code, options).await;
        return outcome(result, code);
    }
    let result = async {
        checkout_head(root)?;
        let commit = published_main(root)?;
        let project = workspace::checkout_project(root, host).await?;
        ensure!(
            project.code == code,
            "selected Project differs from the checkout"
        );
        let forges = Forges::connect(root, code, project.repository_remotes).await?;
        let states = forges.states().await?;
        states.verify(&commit)?;
        let manifest = manifest::read(root).context("missing Project manifest")?;
        let host = host.or(manifest.host.as_deref());
        let mut plan = None;
        if project.status != "closed" {
            warn_closeout(host, code).await;
            plan = prepare_close_plan(host, code, options.deadlines, options.plan_only).await?;
            if options.plan_only {
                return Ok(());
            }
        }
        if options.dry_run {
            println!("{}", serde_json::to_string(&states)?);
            return Ok(());
        }
        let client = DocumentClient::connect(host, code).await?;
        let filed = filed_archive(&client).await?;
        let already_closed = project.status == "closed";
        if !already_closed {
            ensure!(
                matches!(project.status.as_str(), "pitch" | "open"),
                "Project is not open, in pitch, or closed"
            );
            ensure!(
                filed.is_none(),
                "the Project already has a filed repository archive"
            );
            let closed =
                remote::matter_close(host, code, options.reason, options.effective_at, plan).await;
            ensure!(closed == ExitCode::SUCCESS, "could not close the Project");
        }
        let same_commit = filed
            .as_ref()
            .is_some_and(|archive| archive.commit.eq_ignore_ascii_case(&commit));
        if !same_commit {
            let slug = filed
                .as_ref()
                .map_or("closed_repository.zip", |archive| archive.slug.as_str());
            remote::file_archive_at(&client, code, root, &commit, slug).await?;
        }
        if options.no_archive {
            return Ok(());
        }
        forges.apply(&commit).await
    }
    .await;
    outcome(result, code)
}

pub(crate) async fn retry(host: Option<&str>, code: &str, root: &Path, dry_run: bool) -> ExitCode {
    let result = async {
        checkout_head(root)?;
        let commit = published_main(root)?;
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
        states.verify(&commit)?;
        let filed = filed_archive(&client).await?;
        if dry_run {
            println!("{}", serde_json::to_string(&states)?);
            return Ok(());
        }
        let same_commit = filed
            .as_ref()
            .is_some_and(|archive| archive.commit.eq_ignore_ascii_case(&commit));
        if !same_commit {
            let slug = filed
                .as_ref()
                .map_or("closed_repository.zip", |archive| archive.slug.as_str());
            remote::file_archive_at(&client, code, root, &commit, slug).await?;
        }
        forges.apply(&commit).await
    }
    .await;
    outcome(result, code)
}

fn outcome(result: Result<()>, code: &str) -> ExitCode {
    if let Err(error) = result {
        eprintln!("Project repository archive failed: {error:#}");
        eprintln!(
            "After fixing the failure for a closed Project, retry from its checkout with `navigator project repository archive {code}`"
        );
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
        mount_forge(&server, repo, sha, github, mutations).await;
        server
    }

    async fn mount_forge(server: &MockServer, repo: &str, sha: &str, github: bool, mutations: u64) {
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
            .mount(server)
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
            .mount(server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&base))
            .and(body_json(serde_json::json!({"archived":true})))
            .respond_with(move |_: &Request| {
                archived.store(true, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"archived":true}))
            })
            .expect(mutations)
            .mount(server)
            .await;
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

    fn closed_repository(id: u128, slug: &str, commit: &str) -> remote::LiveDocumentSummary {
        remote::LiveDocumentSummary {
            metadata: Some(serde_json::json!({ "commit_sha": commit })),
            id: uuid::Uuid::from_u128(id),
            byte_size: 1,
            sha256_hex: "aa".into(),
            filename: Some(slug.to_string()),
            kind: Some("closed_repository".into()),
            visibility: "internal".into(),
            slug: Some(slug.into()),
            inserted_at: "2026-01-01T00:00:00Z".into(),
            source: None,
            signing: None,
            notarization: Vec::new(),
            folder: None,
        }
    }

    fn remotes(value: serde_json::Value) -> workspace::Remotes {
        serde_json::from_value(value).unwrap()
    }

    fn document(kind: &str, metadata: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "id": uuid::Uuid::new_v4(), "byte_size": 1, "sha256_hex": "00",
            "filename": null, "kind": kind, "visibility": "internal", "slug": null,
            "inserted_at": "2026-01-01T00:00:00Z", "metadata": metadata,
        })
    }

    #[tokio::test]
    async fn forge_binding_refuses_an_unusable_inventory_before_any_credential() {
        let dir = Path::new(".");
        for (inventory, reason) in [
            (
                serde_json::json!({"origin": "https://github.com/firm/matter", "github": null,
                    "github_unavailable": true, "forgejo": null, "forgejo_status": "verified"}),
                "unavailable to this login",
            ),
            (
                serde_json::json!({"origin": null, "github": null, "forgejo": null,
                    "forgejo_status": "verified"}),
                "no recorded repository",
            ),
            (
                serde_json::json!({"origin": "https://github.com/firm/matter", "github": null,
                    "forgejo": "https://forge.example.test/firm/matter", "forgejo_status": "missing"}),
                "unverified (missing)",
            ),
            (
                serde_json::json!({"origin": "https://github.com/firm/matter", "github": null,
                    "forgejo": null, "forgejo_status": "verified"}),
                "mirror URL is missing",
            ),
            (
                serde_json::json!({"origin": "https://github.com/firm/other", "github": null,
                    "forgejo": "https://forge.example.test/firm/matter", "forgejo_status": "verified"}),
                "GitHub repository name differs",
            ),
            (
                serde_json::json!({"origin": "https://forge.example.test/firm/matter",
                    "github": "https://example.test/not-github", "forgejo": null,
                    "forgejo_status": "verified"}),
                "invalid recorded GitHub mirror",
            ),
        ] {
            let error = Forges::connect(dir, "matter", remotes(inventory))
                .await
                .err()
                .expect("refused");
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }

    #[test]
    fn a_rearchive_keeps_the_newest_closed_repository_slug() {
        let current_id = uuid::Uuid::from_u128(2);
        let letter = remote::LiveDocumentSummary {
            kind: Some("letter".into()),
            ..closed_repository(9, "letter.pdf", HEAD)
        };
        let rows = [
            letter,
            closed_repository(1, "closed_repository.zip", HEAD),
            closed_repository(2, "closed_repository.zip", OTHER),
        ];
        let chosen = newest_closed_repository(&rows).unwrap();
        assert_eq!(chosen.id, current_id);
        assert_eq!(chosen.slug.as_deref(), Some("closed_repository.zip"));
        let filed = filed_archive_from(chosen).unwrap();
        assert_eq!(filed.commit, OTHER);
        assert_eq!(filed.slug, "closed_repository.zip");
    }

    #[test]
    fn only_an_exact_main_commit_is_a_forge_state() {
        let branch = |name: &str, sha: &str| -> MainBranch {
            serde_json::from_value(serde_json::json!({"name": name, "commit": {"sha": sha}}))
                .unwrap()
        };
        assert!(branch("main", HEAD).state(false).is_ok());
        assert!(branch("trunk", HEAD).state(false).is_err());
        assert!(branch("main", "abc").state(false).is_err());
        assert!(branch("main", &"z".repeat(40)).state(false).is_err());
    }

    fn checkout(manifest: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.test"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git_text(root, args).unwrap();
        }
        std::fs::write(root.join("navigator.yaml"), manifest).unwrap();
        git_text(root, &["add", "navigator.yaml"]).unwrap();
        git_text(root, &["commit", "-qm", "base"]).unwrap();
        // The checkout is its own origin, so `origin/main` is the published HEAD.
        git_text(root, &["remote", "add", "origin", "."]).unwrap();
        dir
    }

    #[test]
    fn the_archive_files_only_a_clean_checkout_root() {
        let dir = checkout("project: matter\n");
        let root = dir.path();
        assert_eq!(
            checkout_head(root).unwrap(),
            git_text(root, &["rev-parse", "HEAD"]).unwrap()
        );
        std::fs::create_dir(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/file"), "x").unwrap();
        let error = checkout_head(&root.join("nested")).unwrap_err();
        assert!(error.to_string().contains("checkout root"), "{error:#}");
        let error = checkout_head(root).unwrap_err();
        assert!(error.to_string().contains("dirty"), "{error:#}");
    }

    /// ENG-1488: no checkout and no forge are consulted; the live Project is
    /// closed and a no-snapshot note is filed.
    #[tokio::test]
    async fn no_repository_closes_the_live_project_without_a_checkout() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": id, "code": "matter", "status": "open" }]),
        )
        .await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}/deadlines"),
            200,
            serde_json::json!([]),
        )
        .await;
        let not_a_checkout = tempfile::tempdir().unwrap();
        let host = server.uri();
        let options = || CloseOptions {
            reason: ClosureReason::FirmWithdrew,
            effective_at: None,
            no_archive: false,
            dry_run: true,
            plan_only: false,
            deadlines: Some(super::super::deadline::DeadlineChoice::Cancel),
            no_repository: true,
        };
        assert_eq!(
            close(Some(&host), "matter", not_a_checkout.path(), options()).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn close_and_retry_refuse_a_project_in_the_wrong_state() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) =
            crate::projects::test_login::site(serde_json::json!([{ "id": id, "code": "matter" }]))
                .await;
        let project = |status: &str| {
            serde_json::json!({
                "code": "matter", "status": status, "firm_id": null, "brand": "neon",
                "repository_remotes": { "origin": null, "github": null, "forgejo": null,
                    "forgejo_status": "verified" },
            })
        };
        crate::projects::test_login::answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            project("closed"),
        )
        .await;
        let dir = checkout(&format!("host: {}\nproject: matter\n", server.uri()));
        let root = dir.path();
        let host = server.uri();
        let options = || CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive: false,
            dry_run: true,
            plan_only: false,
            deadlines: None,
            no_repository: false,
        };
        assert_eq!(
            close(Some(&host), "matter", root, options()).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            close(Some(&host), "other", root, options()).await,
            ExitCode::FAILURE
        );
        // A closed Project passes the state check and stops at its missing repository.
        assert_eq!(
            retry(Some(&host), "matter", root, true).await,
            ExitCode::FAILURE
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            retry(Some(&host), "matter", empty.path(), true).await,
            ExitCode::FAILURE
        );
        assert_eq!(outcome(Ok(()), "matter"), ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn the_filed_archive_commit_is_read_from_the_one_closed_repository_revision() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) =
            crate::projects::test_login::site(serde_json::json!([{ "id": id, "code": "matter" }]))
                .await;
        let documents = format!("/app/api/projects/{id}/documents");
        let client = DocumentClient::connect(Some(&server.uri()), "matter")
            .await
            .unwrap();
        let reply = |body: serde_json::Value| {
            Mock::given(method("GET"))
                .and(path(documents.clone()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .up_to_n_times(1)
        };
        reply(serde_json::json!([document(
            "pleading",
            &serde_json::json!({})
        )]))
        .mount(&server)
        .await;
        assert_eq!(filed_commit(&client).await.unwrap(), None);
        reply(serde_json::json!([document(
            "closed_repository",
            &serde_json::json!({"commit_sha": HEAD})
        )]))
        .mount(&server)
        .await;
        assert_eq!(filed_commit(&client).await.unwrap().as_deref(), Some(HEAD));
        reply(serde_json::json!([document(
            "closed_repository",
            &serde_json::json!({})
        )]))
        .mount(&server)
        .await;
        assert!(filed_commit(&client).await.is_err());

        let status = status(
            &server.uri(),
            "matter",
            remotes(
                serde_json::json!({"origin": null, "github": null, "forgejo": null,
                "forgejo_status": "verified"}),
            ),
        )
        .await;
        assert!(status["error"]
            .as_str()
            .unwrap()
            .contains("no recorded repository"));
    }

    /// A short-lived Git credential for one Forgejo root, through the
    /// environment's Git configuration, removed when dropped.
    struct ForgeCredential;

    impl ForgeCredential {
        fn for_root(root: &str) -> Self {
            std::env::set_var("GIT_CONFIG_COUNT", "1");
            std::env::set_var("GIT_CONFIG_KEY_0", format!("credential.{root}.helper"));
            std::env::set_var(
                "GIT_CONFIG_VALUE_0",
                "!f() { echo username=navigator; echo password=forge-token; \
                 echo password_expiry_utc=$(( $(date +%s) + 600 )); }; f",
            );
            Self
        }
    }

    impl Drop for ForgeCredential {
        fn drop(&mut self) {
            for name in ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"] {
                std::env::remove_var(name);
            }
        }
    }

    /// A clean checkout bound to a signed-in site whose Project `matter` has
    /// `status` and a Forgejo primary that reports the checkout's head.
    async fn bound(
        status: &str,
        filed: impl FnOnce(&str) -> serde_json::Value,
        mutations: u64,
    ) -> (
        tempfile::TempDir,
        MockServer,
        MockServer,
        crate::projects::test_login::Login,
        ForgeCredential,
    ) {
        let forgejo = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        let (site, login) =
            crate::projects::test_login::site(serde_json::json!([{ "id": id, "code": "matter" }]))
                .await;
        let dir = checkout(&format!("host: {}\nproject: matter\n", site.uri()));
        let head = git_text(dir.path(), &["rev-parse", "HEAD"]).unwrap();
        mount_forge(&forgejo, "firm/matter", &head, false, mutations).await;
        let answer = crate::projects::test_login::answer;
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            serde_json::json!({
                "code": "matter", "status": status, "firm_id": null, "brand": "neon",
                "repository_remotes": { "origin": format!("{}/firm/matter.git", forgejo.uri()),
                    "github": null, "forgejo": null, "forgejo_status": "verified" },
            }),
        )
        .await;
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/documents"),
            200,
            filed(&head),
        )
        .await;
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/deadlines"),
            200,
            serde_json::json!([]),
        )
        .await;
        let credential = ForgeCredential::for_root(&forgejo.uri());
        (dir, site, forgejo, login, credential)
    }

    fn filed_at(head: &str) -> serde_json::Value {
        serde_json::json!([document(
            "closed_repository",
            &serde_json::json!({"commit_sha": head})
        )])
    }

    #[tokio::test]
    async fn a_closed_project_retry_archives_its_forgejo_primary_at_the_filed_commit() {
        let (dir, site, forgejo, _login, _credential) = bound("closed", filed_at, 1).await;
        let root = dir.path();
        let host = site.uri();
        assert_eq!(
            retry(Some(&host), "matter", root, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            retry(Some(&host), "matter", root, false).await,
            ExitCode::SUCCESS
        );
        forgejo.verify().await;
    }

    #[tokio::test]
    async fn an_open_project_dry_run_reads_both_states_and_refuses_a_second_filing() {
        let (dir, site, forgejo, _login, _credential) = bound("open", filed_at, 0).await;
        let root = dir.path();
        let host = site.uri();
        let options = |dry_run| CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive: false,
            dry_run,
            plan_only: false,
            deadlines: None,
            no_repository: false,
        };
        assert_eq!(
            close(Some(&host), "matter", root, options(true)).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            close(Some(&host), "matter", root, options(false)).await,
            ExitCode::FAILURE
        );
        let remotes = remotes(serde_json::json!({
            "origin": format!("{}/firm/matter.git", forgejo.uri()), "github": null,
            "forgejo": null, "forgejo_status": "verified"}));
        let report = status(&host, "matter", remotes).await;
        assert_eq!(report["matches_filed_commit"], true, "{report}");
        assert_eq!(report["forges"]["forgejo"]["archived"], false);
        forgejo.verify().await;
    }
}
