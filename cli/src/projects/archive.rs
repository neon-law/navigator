//! File the exact Project snapshot, then freeze its recorded private forges.

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use model::projects::ClosureReason;
use serde::{Deserialize, Serialize};
use std::{path::Path, process::ExitCode};

use super::{
    forge_forgejo::ForgejoForge,
    lifecycle::{git_text, published_main},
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
    forgejo: ForgejoForge,
}

#[derive(Serialize)]
struct ForgeStates {
    forgejo: ForgeState,
}

impl ForgeStates {
    fn verify(&self, expected: &str) -> Result<()> {
        ensure!(
            self.forgejo.main.eq_ignore_ascii_case(expected),
            "Project archive main differs: checkout or filed commit {expected}, Forgejo {}",
            self.forgejo.main,
        );
        Ok(())
    }
}

impl Forges {
    fn connect(code: &str, remotes: workspace::Remotes) -> Result<Self> {
        let primary = remotes
            .origin
            .context("the Project has no recorded repository")?;
        // Check the name before reading any credential.
        let name = primary.trim_end_matches('/').trim_end_matches(".git");
        ensure!(
            name.rsplit(['/', ':']).next() == Some(code),
            "the Forgejo repository name differs from the Project"
        );
        Ok(Self {
            forgejo: ForgejoForge::from_remote(&primary)?,
        })
    }

    async fn states(&self) -> Result<ForgeStates> {
        let forgejo = self
            .forgejo
            .archive_state()
            .await
            .context("read Forgejo archive state")?;
        Ok(ForgeStates { forgejo })
    }

    async fn apply(&self, expected: &str) -> Result<()> {
        let before = self.states().await?;
        before.verify(expected)?;
        let forgejo = if before.forgejo.archived {
            Ok(())
        } else {
            self.forgejo.set_archived().await
        };
        // A write can succeed even when its response is lost. Read the provider state again.
        let after = self
            .states()
            .await
            .with_context(|| format!("archive readback failed (Forgejo: {forgejo:?})"))?;
        println!("{}", serde_json::to_string(&after)?);
        after.verify(expected)?;
        ensure!(
            after.forgejo.archived,
            "Forgejo did not confirm the archive: {forgejo:?}"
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
        let forges = Forges::connect(code, remotes)?;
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

pub(crate) struct CloseOptions {
    pub reason: ClosureReason,
    pub effective_at: Option<DateTime<Utc>>,
    pub no_archive: bool,
    pub dry_run: bool,
    pub deadlines: Option<super::deadline::DeadlineChoice>,
    /// Close the live Project with no checkout and file no repository snapshot.
    pub no_repository: bool,
}

/// Check claims before applying the Deadline plan. The shared transition
/// rechecks claim settlement when it writes the close.
async fn check_closeout(
    host: Option<&str>,
    code: &str,
    reason: ClosureReason,
    mut warn: impl FnMut(&str),
) -> Result<()> {
    let routine = reason == ClosureReason::EngagementCompleted;
    match super::status::read(host, Some(code)).await {
        Ok(value) => {
            if reason == ClosureReason::PitchDeclined {
                warn_about_pitch_envelopes(&value, &mut warn);
            }
            if routine {
                let checks = &value["closeout"];
                if let Some(error) = checks["error"].as_str() {
                    anyhow::bail!("{error}. Could not verify Legal Plan payment before closing");
                }
                if let Some(blockers) = checks["legal_plan_payment_blockers"].as_array() {
                    let blockers: Vec<_> = blockers
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect();
                    ensure!(blockers.is_empty(), "{}", blockers.join("\n"));
                }
            }
            let lines = super::status::closeout_lines(&value);
            if lines.iter().any(|line| line.contains("not complete")) {
                warn(&format!(
                    "navigator project close: before closing {code}, finish the Closeout Checks:"
                ));
                for line in lines {
                    warn(&format!("  {line}"));
                }
                warn(&format!(
                    "  Settle billing with `navigator project billing status --project {code}` and \
                     `navigator project invoice list --project {code}`; ask the client for a testimonial \
                     from the Project portal."
                ));
            }
        }
        Err(error) if routine => {
            return Err(error).context("Could not verify Legal Plan payment before closing");
        }
        Err(error) => {
            warn(&format!(
                "navigator project close: could not read the Closeout Checks: {error:#}"
            ));
        }
    }
    Ok(())
}

/// Use the Project's recorded envelopes. Review the provider state before deciding whether to void.
fn warn_about_pitch_envelopes(value: &serde_json::Value, warn: &mut impl FnMut(&str)) {
    let envelopes = value["envelopes"]
        .as_array()
        .or_else(|| value["adopted_envelopes"].as_array());
    for entry in envelopes.into_iter().flatten() {
        let envelope = &entry["envelope"];
        let Some(state @ ("requested" | "sent" | "delivered" | "signed" | "correct")) =
            envelope["status"].as_str()
        else {
            continue;
        };
        let Some(id) = envelope["envelopeId"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
        else {
            continue;
        };
        warn(&format!(
            "navigator project close: envelope {id} is recorded as {state} and may still be out for signature.\n  \
             Review current status and signers on the same host with `navigator project envelope read {id}`.\n  \
             If the lawyer approves voiding it, run `navigator project envelope void {id} --reason <reason>` on that host."
        ));
    }
}

async fn preview_tasks(host: Option<&str>, code: &str) -> Result<()> {
    use super::task::{self, TaskCmd, TaskList};

    let report = task::execute(host, Some(code), TaskCmd::List(TaskList::default())).await?;
    let tasks = report["tasks"]
        .as_array()
        .context("the Project response has no Task array")?;
    for row in tasks.iter().filter(|row| task::is_open(row)) {
        let id = row["id"]
            .as_str()
            .context("an open Task has no id")?
            .parse::<uuid::Uuid>()
            .context("an open Task has an invalid id")?;
        let state = row["state"].as_str().unwrap_or_default();
        println!("Task {id} ({state}): review for retirement");
    }
    Ok(())
}

/// Preview the recorded choice or the decision still needed. On a live run,
/// collect a choice for each open Deadline before applying any dispositions.
pub(crate) async fn plan_deadlines(
    host: Option<&str>,
    code: &str,
    choice: Option<super::deadline::DeadlineChoice>,
    dry_run: bool,
) -> Result<()> {
    let open = super::deadline::fetch_open_deadlines(host, code).await?;
    if dry_run && choice.is_none() {
        for deadline in open {
            println!("Deadline {}: choose complete, cancel, or keep", deadline.id);
        }
        return Ok(());
    }
    let plan = match choice {
        Some(choice) => super::deadline::scripted_deadline_plan(&open, Some(choice))?,
        None if std::io::IsTerminal::is_terminal(&std::io::stdin()) => {
            super::deadline::prompt_deadline_plan(&open)?
        }
        None => super::deadline::scripted_deadline_plan(&open, None)?,
    };
    if !dry_run {
        super::deadline::apply_deadline_plan(host, code, &plan).await?;
    }
    for (id, choice) in &plan {
        println!("Deadline {id}: {}", choice.as_str());
    }
    Ok(())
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
    let reconcile = options.dry_run && status == "closed";
    ensure!(
        reconcile || matches!(status, "pitch" | "open"),
        "Project is not open or in pitch (status {status})"
    );
    if !reconcile {
        check_closeout(host, code, options.reason, |line| eprintln!("{line}")).await?;
    }
    if options.dry_run {
        preview_tasks(host, code).await?;
    }
    plan_deadlines(host, code, options.deadlines, options.dry_run).await?;
    if options.dry_run {
        if reconcile {
            println!("dry run: reviewed open work on closed Project {code}");
        } else {
            println!(
                "dry run: would close {code} ({}) and file no repository snapshot",
                options.reason.as_str()
            );
        }
        return Ok(());
    }
    let closed = remote::matter_close(host, code, options.reason, options.effective_at).await;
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
        let forges = Forges::connect(code, project.repository_remotes)?;
        let states = forges.states().await?;
        states.verify(&commit)?;
        let manifest = manifest::read(root).context("missing Project manifest")?;
        let host = host.or(manifest.host.as_deref());
        if project.status != "closed" {
            check_closeout(host, code, options.reason, |line| eprintln!("{line}")).await?;
            if !options.dry_run {
                plan_deadlines(host, code, options.deadlines, false).await?;
            }
        }
        if options.dry_run {
            preview_tasks(host, code).await?;
            plan_deadlines(host, code, options.deadlines, true).await?;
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
                remote::matter_close(host, code, options.reason, options.effective_at).await;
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
        let forges = Forges::connect(code, project.repository_remotes)?;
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
        matchers::{body_json, header, method, path},
        Mock, MockServer, Request, ResponseTemplate,
    };

    const HEAD: &str = "baaaaaaaaabaaaaaaaaabaaaaaaaaabaaaaaaaaa";
    const OTHER: &str = "caaaaaaaaacaaaaaaaaacaaaaaaaaacaaaaaaaaa";

    async fn forge(repo: &str, sha: &str, mutations: u64) -> MockServer {
        let server = MockServer::start().await;
        mount_forge(&server, repo, sha, mutations).await;
        server
    }

    async fn mount_forge(server: &MockServer, repo: &str, sha: &str, mutations: u64) {
        let archived = Arc::new(AtomicBool::new(false));
        let state = Arc::clone(&archived);
        let base = format!("/api/v1/repos/{repo}");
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
        let commit = serde_json::json!({"id":sha});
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
    async fn archive_confirms_forgejo_and_a_retry_does_not_write_twice() -> Result<()> {
        let forgejo = forge("firm/matter", HEAD, 1).await;
        let forges = Forges {
            forgejo: ForgejoForge::new(&forgejo.uri(), "firm/matter", "mock-token".into())?,
        };
        assert!(!forges.states().await?.forgejo.archived);
        forges.apply(HEAD).await?;
        forges.apply(HEAD).await?;
        forgejo.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn archive_refuses_drift_without_writes() -> Result<()> {
        let forgejo = forge("firm/matter", OTHER, 0).await;
        let forges = Forges {
            forgejo: ForgejoForge::new(&forgejo.uri(), "firm/matter", "mock-token".into())?,
        };
        let error = forges.apply(HEAD).await.unwrap_err().to_string();
        assert!(error.contains(HEAD) && error.contains(OTHER), "{error}");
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

    #[test]
    fn forge_binding_refuses_an_unusable_inventory_before_any_credential() {
        for (inventory, reason) in [
            (
                serde_json::json!({"origin": null}),
                "no recorded repository",
            ),
            (
                serde_json::json!({"origin": "https://forge.example.test/firm/other"}),
                "Forgejo repository name differs",
            ),
        ] {
            let error = Forges::connect("matter", remotes(inventory))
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
        empty_tasks(&server, id).await;
        let not_a_checkout = tempfile::tempdir().unwrap();
        let host = server.uri();
        let options = || CloseOptions {
            reason: ClosureReason::FirmWithdrew,
            effective_at: None,
            no_archive: false,
            dry_run: true,
            deadlines: Some(super::super::deadline::DeadlineChoice::Cancel),
            no_repository: true,
        };
        assert_eq!(
            close(Some(&host), "matter", not_a_checkout.path(), options()).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn closeout_preview_reads_open_work_on_an_already_closed_project() {
        let project = uuid::Uuid::now_v7();
        let task = uuid::Uuid::now_v7();
        let deadline = uuid::Uuid::now_v7();
        let (site, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "matter", "status": "closed"}
        ]))
        .await;
        for (resource, response) in [
            (
                "tasks",
                serde_json::json!({"tasks": [{"id": task, "state": "todo"}]}),
            ),
            (
                "deadlines",
                serde_json::json!([{"id": deadline, "status": "open"}]),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/app/api/projects/{project}/{resource}")))
                .and(header("Authorization", "Bearer test-token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(response))
                .expect(1)
                .mount(&site)
                .await;
        }
        let host = site.uri();
        close_without_repository(
            Some(&host),
            "matter",
            CloseOptions {
                reason: ClosureReason::FirmWithdrew,
                effective_at: None,
                no_archive: false,
                dry_run: true,
                deadlines: Some(super::super::deadline::DeadlineChoice::Keep),
                no_repository: true,
            },
        )
        .await
        .expect("preview existing open work");
        assert!(site
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    async fn pitch_decline_warns_about_recorded_open_envelopes_without_writes() -> Result<()> {
        let id = uuid::Uuid::new_v4();
        let sent = uuid::Uuid::new_v4();
        let observed = uuid::Uuid::new_v4();
        let unconfirmed = uuid::Uuid::new_v4();
        let terminal = uuid::Uuid::new_v4();
        let draft = uuid::Uuid::new_v4();
        let (site, _login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": id, "code": "matter", "status": "pitch" }]),
        )
        .await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/status"),
            200,
            serde_json::json!({
                "envelopes": [
                    {"notation_id": uuid::Uuid::new_v4(), "envelope": {"envelopeId": sent, "status": "sent"}},
                    {"notation_id": null, "envelope": {"envelopeId": observed, "status": "delivered"}},
                    {"notation_id": uuid::Uuid::new_v4(), "envelope": {"envelopeId": unconfirmed, "status": "requested"}},
                    {"notation_id": null, "envelope": {"envelopeId": terminal, "status": "voided"}},
                    {"notation_id": null, "envelope": {"envelopeId": draft, "status": "draft"}},
                    {"notation_id": null, "envelope": {"envelopeId": "unverified", "status": "sent"}}
                ],
                "adopted_envelopes": [
                    {"notation_id": uuid::Uuid::new_v4(), "envelope": {"envelopeId": sent, "status": "sent"}}
                ]
            }),
        )
        .await;

        let host = site.uri();
        let warnings = std::cell::RefCell::new(Vec::new());
        let record = |line: &str| warnings.borrow_mut().push(line.to_owned());
        check_closeout(Some(&host), "matter", ClosureReason::PitchDeclined, record).await?;
        assert_eq!(warnings.borrow().len(), 3, "{warnings:?}");
        let displayed = warnings.borrow().join("\n");
        for (envelope, state) in [
            (sent, "sent"),
            (observed, "delivered"),
            (unconfirmed, "requested"),
        ] {
            assert!(displayed.contains(&format!("envelope {envelope} is recorded as {state}")));
        }
        for envelope in [terminal, draft] {
            assert!(!displayed.contains(&envelope.to_string()));
        }
        assert!(!displayed.contains("unverified"));
        assert!(displayed.contains(&format!("navigator project envelope read {sent}")));
        assert!(displayed.contains(&format!("navigator project envelope void {sent}")));

        warnings.borrow_mut().clear();
        check_closeout(Some(&host), "matter", ClosureReason::FirmWithdrew, record).await?;
        assert!(warnings.borrow().is_empty(), "{warnings:?}");

        let requests = site.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
        Ok(())
    }

    /// A routine close needs a readable, settled Legal Plan closeout; any
    /// close warns about unfinished Closeout Checks.
    #[tokio::test]
    async fn a_routine_close_refuses_unverified_or_unpaid_legal_plan_closeouts() -> Result<()> {
        let id = uuid::Uuid::new_v4();
        let (site, _login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": id, "code": "matter", "status": "open" }]),
        )
        .await;
        let host = site.uri();
        let route = format!("/app/api/projects/{id}/status");
        let closeout = |reason| {
            let host = &host;
            async move {
                let mut warnings = Vec::new();
                let warn = |line: &str| warnings.push(line.to_owned());
                check_closeout(Some(host), "matter", reason, warn).await?;
                Ok::<_, anyhow::Error>(warnings)
            }
        };
        // An unreadable status refuses a routine close and only warns otherwise.
        let error = closeout(ClosureReason::EngagementCompleted)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("Could not verify Legal Plan payment"));
        let warnings = closeout(ClosureReason::FirmWithdrew).await?;
        assert!(
            warnings[0].contains("could not read the Closeout Checks"),
            "{warnings:?}"
        );

        for (checks, expected) in [
            (
                serde_json::json!({"error": "billing unavailable"}),
                "billing unavailable. Could not verify",
            ),
            (
                serde_json::json!({"legal_plan_payment_blockers": ["claim 7 is unpaid", 3]}),
                "claim 7 is unpaid",
            ),
        ] {
            let mounted = wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path(route.as_str()))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({ "closeout": checks })),
                )
                .mount_as_scoped(&site)
                .await;
            let error = closeout(ClosureReason::EngagementCompleted)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
            drop(mounted);
        }

        crate::projects::test_login::answer(
            &site,
            "GET",
            &route,
            200,
            serde_json::json!({"closeout": {
                "legal_plan_payment_blockers": [],
                "billing_complete": false,
                "testimonial_complete": true,
                "billing_open": ["invoice 12 is unpaid"],
            }}),
        )
        .await;
        let warnings = closeout(ClosureReason::EngagementCompleted).await?;
        let shown = warnings.join("\n");
        assert!(shown.contains("finish the Closeout Checks"), "{shown}");
        assert!(
            shown.contains("billing: not complete (invoice 12 is unpaid)"),
            "{shown}"
        );
        assert!(shown.contains("navigator project billing status --project matter"));
        Ok(())
    }

    #[test]
    fn pitch_envelope_warning_reads_adopted_evidence_when_the_unified_list_is_absent() {
        let id = uuid::Uuid::new_v4();
        let status = serde_json::json!({
            "adopted_envelopes": [{"envelope": {"envelopeId": id, "status": "sent"}}]
        });
        let mut warnings = Vec::new();
        warn_about_pitch_envelopes(&status, &mut |line| warnings.push(line.to_owned()));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains(&format!("envelope {id} is recorded as sent")));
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
        mount_forge(&forgejo, "firm/matter", &head, mutations).await;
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
            &format!("/app/api/projects/{id}/status"),
            200,
            serde_json::json!({
                "closeout": {"billing_complete": true, "testimonial_complete": true}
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
        empty_tasks(&site, id).await;
        let credential = ForgeCredential::for_root(&forgejo.uri());
        (dir, site, forgejo, login, credential)
    }

    async fn empty_tasks(site: &MockServer, project: uuid::Uuid) {
        crate::projects::test_login::answer(
            site,
            "GET",
            &format!("/app/api/projects/{project}/tasks"),
            200,
            serde_json::json!({"tasks": []}),
        )
        .await;
    }

    fn filed_at(head: &str) -> serde_json::Value {
        serde_json::json!([document(
            "closed_repository",
            &serde_json::json!({"commit_sha": head})
        )])
    }

    #[tokio::test]
    async fn a_closed_project_retry_archives_its_forgejo_primary_at_the_filed_commit() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_closed_project_retry_archives_its_forgejo_primary_at_the_filed_commit"
        )) {
            return;
        }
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
        // Closing it again files no second archive of the same commit.
        let options = CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive: true,
            dry_run: false,
            deadlines: None,
            no_repository: false,
        };
        assert_eq!(
            close(Some(&host), "matter", root, options).await,
            ExitCode::SUCCESS
        );
        assert!(posted(&site, "/documents").await.is_empty());
        forgejo.verify().await;
    }

    /// At a terminal the lawyer answers for each open Deadline.
    #[tokio::test]
    async fn a_close_at_a_terminal_asks_about_each_open_deadline() {
        if crate::test_paths::run_on_terminal(
            concat!(
                module_path!(),
                "::a_close_at_a_terminal_asks_about_each_open_deadline"
            ),
            "cancel\n",
        ) {
            return;
        }
        let (id, deadline) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        let (site, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "matter"}]))
                .await;
        let answer = crate::projects::test_login::answer;
        let route = format!("/app/api/projects/{id}/deadlines");
        let row = serde_json::json!([{
            "id": deadline, "status": "open", "title": "File the reply",
            "due_at": "2026-12-30T17:00:00Z",
        }]);
        answer(&site, "GET", &route, 200, row).await;
        let cancel = format!("{route}/{deadline}/cancel");
        answer(&site, "POST", &cancel, 200, serde_json::json!({})).await;
        // A dry run names each Deadline without asking or changing it.
        for dry_run in [true, false] {
            plan_deadlines(Some(&site.uri()), "matter", None, dry_run)
                .await
                .unwrap();
        }
        let requests = site.received_requests().await.unwrap();
        let cancelled = requests
            .iter()
            .filter(|request| request.url.path() == cancel)
            .count();
        assert_eq!(cancelled, 1);
    }

    #[tokio::test]
    async fn an_open_project_dry_run_reads_both_states_and_refuses_a_second_filing() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_open_project_dry_run_reads_both_states_and_refuses_a_second_filing"
        )) {
            return;
        }
        let (dir, site, forgejo, _login, _credential) = bound("open", filed_at, 0).await;
        let root = dir.path();
        let host = site.uri();
        let options = |dry_run| CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive: false,
            dry_run,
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

    /// Answer the site's close transition and its document upload door.
    async fn accept_close_and_filing(site: &MockServer) {
        use wiremock::matchers::path_regex;
        Mock::given(method("POST"))
            .and(path_regex("^/app/api/projects/[^/]+/lifecycle$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(site)
            .await;
        Mock::given(method("POST"))
            .and(path_regex("^/app/api/projects/[^/]+/documents$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "closed_repository",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": uuid::Uuid::new_v4(),
                    "created_at": "2026-01-01T00:00:00Z",
                    "sha256": "aa",
                    "size_bytes": 1
                }
            })))
            .mount(site)
            .await;
    }

    /// The requests the site received at routes ending in `suffix`.
    async fn posted(site: &MockServer, suffix: &str) -> Vec<serde_json::Value> {
        let requests = site.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .filter(|request| request.url.path().ends_with(suffix))
            .map(|request| request.body_json().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn an_open_project_closes_files_its_archive_then_archives_its_forgejo_primary() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_open_project_closes_files_its_archive_then_archives_its_forgejo_primary"
        )) {
            return;
        }
        let unfiled = |_: &str| serde_json::json!([]);
        let (dir, site, forgejo, _login, _credential) = bound("open", unfiled, 1).await;
        accept_close_and_filing(&site).await;
        let root = dir.path();
        let host = site.uri();
        let head = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        let options = |no_archive| CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive,
            dry_run: false,
            deadlines: None,
            no_repository: false,
        };
        assert_eq!(
            close(Some(&host), "matter", root, options(true)).await,
            ExitCode::SUCCESS
        );
        let filed = posted(&site, "/documents").await;
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0]["slug"], "closed_repository.zip");
        assert_eq!(filed[0]["metadata"]["commit_sha"], head.as_str());
        let transitions = posted(&site, "/lifecycle").await;
        assert_eq!(transitions[0]["transition"], "close");
        assert!(forgejo
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));

        assert_eq!(
            close(Some(&host), "matter", root, options(false)).await,
            ExitCode::SUCCESS
        );
        forgejo.verify().await;
    }

    #[tokio::test]
    async fn a_closed_project_retry_files_a_missing_archive_before_archiving() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_closed_project_retry_files_a_missing_archive_before_archiving"
        )) {
            return;
        }
        let unfiled = |_: &str| serde_json::json!([]);
        let (dir, site, forgejo, _login, _credential) = bound("closed", unfiled, 1).await;
        accept_close_and_filing(&site).await;
        let host = site.uri();
        assert_eq!(
            retry(Some(&host), "matter", dir.path(), false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(posted(&site, "/documents").await.len(), 1);
        assert!(posted(&site, "/lifecycle").await.is_empty());
        forgejo.verify().await;
    }

    /// A closed Project whose filed archive holds another commit gets the
    /// current one as a revision of the same document.
    #[tokio::test]
    async fn a_closed_project_revises_an_archive_of_another_commit() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_closed_project_revises_an_archive_of_another_commit"
        )) {
            return;
        }
        let stale = |_: &str| {
            let mut archives = filed_at(OTHER);
            archives[0]["slug"] = serde_json::json!("source_archive.zip");
            archives
        };
        let (dir, site, forgejo, _login, _credential) = bound("closed", stale, 1).await;
        accept_close_and_filing(&site).await;
        let host = site.uri();
        let options = CloseOptions {
            reason: ClosureReason::EngagementCompleted,
            effective_at: None,
            no_archive: true,
            dry_run: false,
            deadlines: None,
            no_repository: false,
        };
        let root = dir.path();
        assert_eq!(
            close(Some(&host), "matter", root, options).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            retry(Some(&host), "matter", root, false).await,
            ExitCode::SUCCESS
        );
        let filed = posted(&site, "/documents").await;
        assert_eq!(filed.len(), 2);
        for revision in filed {
            assert_eq!(revision["slug"], "source_archive.zip");
        }
        assert!(posted(&site, "/lifecycle").await.is_empty());
        forgejo.verify().await;
    }

    /// Offboarding closes the Project and archives its repository, both from a
    /// filed offboarding PDF and from a signed letter's Pointer.
    #[tokio::test]
    async fn an_offboarding_closes_the_project_and_archives_its_repository() {
        use crate::projects::lifecycle::{offboard, Disengagement, OffboardOptions};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_offboarding_closes_the_project_and_archives_its_repository"
        )) {
            return;
        }
        for filed in [true, false] {
            let letter =
                |_: &str| serde_json::json!([document("offboarding", &serde_json::json!({}))]);
            let (dir, site, forgejo, _login, _credential) = bound("open", letter, 1).await;
            accept_close_and_filing(&site).await;
            let requests = site.received_requests().await.unwrap();
            assert!(requests.is_empty());
            let root = dir.path();
            let host = site.uri();
            let pointer = format!(
                "kind: offboarding\nvisibility: internal\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
                "a".repeat(64)
            );
            for (path, contents) in [
                (
                    "navigator.yaml",
                    format!("project:\n  host: {host}\n  name: matter\n  client_dri: client@example.com\n"),
                ),
                (
                    "drafts/offboarding__letter.md",
                    "---\nkind: offboarding\ntitle: Letter\n---\nThank you.\n".to_owned(),
                ),
                ("blobs/offboarding/letter_signed.pdf.yaml", pointer),
            ] {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            git_text(root, &["add", "-A"]).unwrap();
            git_text(root, &["commit", "-qm", "File the signed letter"]).unwrap();
            let head = git_text(root, &["rev-parse", "HEAD"]).unwrap();
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/firm/matter/branches/main"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"name": "main", "commit": {"id": head}})),
                )
                .with_priority(1)
                .mount(&forgejo)
                .await;
            Mock::given(wiremock::matchers::path_regex("/notation-inventory$"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&site)
                .await;
            // A close names what is unfinished and still closes.
            Mock::given(wiremock::matchers::path_regex("/status$"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "closeout": {"billing_complete": false, "testimonial_complete": true}
                })))
                .with_priority(1)
                .mount(&site)
                .await;
            let options = OffboardOptions {
                filed,
                cancel: false,
            };
            let flags = Disengagement::default();
            assert_eq!(
                offboard(Some(&host), root, None, &flags, &options).await,
                ExitCode::SUCCESS
            );
            let archives = posted(&site, "/documents").await;
            assert_eq!(archives.len(), 1);
            assert_eq!(archives[0]["metadata"]["commit_sha"], head.as_str());
            assert_eq!(posted(&site, "/lifecycle").await.len(), 1);
            forgejo.verify().await;
        }
    }

    /// Each open Deadline is planned, applied unless the run is dry, and printed.
    /// Closing without a checkout files the no-snapshot record.
    #[tokio::test]
    async fn closing_without_a_checkout_plans_deadlines_and_files_the_no_snapshot_record() {
        let (open, closed) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        let (site, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": open, "code": "matter"}, {"id": closed, "code": "old", "status": "closed"},
        ]))
        .await;
        let answer = crate::projects::test_login::answer;
        let route = format!("/app/api/projects/{open}/deadlines");
        let deadline = uuid::Uuid::now_v7();
        let row = serde_json::json!([{
            "id": deadline, "status": "open", "title": "File the reply", "due_at": "2026-12-30T17:00:00Z",
        }]);
        answer(&site, "GET", &route, 200, row).await;
        empty_tasks(&site, open).await;
        let cancel = format!("{route}/{deadline}/cancel");
        answer(&site, "POST", &cancel, 200, serde_json::json!({})).await;
        accept_close_and_filing(&site).await;
        let host = site.uri();
        let options = |dry_run| CloseOptions {
            reason: ClosureReason::FirmWithdrew,
            effective_at: None,
            no_archive: false,
            dry_run,
            deadlines: Some(crate::projects::deadline::DeadlineChoice::Cancel),
            no_repository: true,
        };
        let root = tempfile::tempdir().unwrap();
        for dry_run in [true, false] {
            assert_eq!(
                close(Some(&host), "matter", root.path(), options(dry_run)).await,
                ExitCode::SUCCESS
            );
        }
        let filed = posted(&site, "/documents").await;
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0]["slug"], "closed_without_repository.txt");
        assert_eq!(filed[0]["metadata"]["repository_snapshot"], "not_filed");
        let sent = site.received_requests().await.unwrap();
        let canceled = sent.iter().filter(|call| call.url.path() == cancel);
        assert_eq!(canceled.count(), 1);
        let error = close_without_repository(Some(&host), "old", options(false))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("status closed"), "{error:#}");
    }

    /// Every status a close can read, for a routine reason and the others: the
    /// refusal it raises, or the warnings it prints and closes anyway.
    #[tokio::test]
    async fn each_closeout_status_is_refused_warned_about_or_quiet() {
        use ClosureReason::{EngagementCompleted, FirmWithdrew, PitchDeclined};
        let id = uuid::Uuid::now_v7();
        let (site, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "matter"}]))
                .await;
        let host = site.uri();
        let settled = serde_json::json!({
            "legal_plan_payment_blockers": [], "billing_complete": true,
            "testimonial_complete": true, "billing_open": [],
        });
        let mut unfinished = settled.clone();
        unfinished["billing_complete"] = serde_json::json!(false);
        let failed = serde_json::json!({"error": "billing unavailable"});
        let unplanned = serde_json::json!({"billing_complete": true, "testimonial_complete": true});
        let unpaid = serde_json::json!({"legal_plan_payment_blockers": ["claim 7 is unpaid"]});
        let mut warnings = Vec::new();
        let mut warn = |line: &str| warnings.push(line.to_owned());
        for (status, closeout, reason, refusal) in [
            (500, &settled, EngagementCompleted, "Could not verify"),
            (200, &failed, EngagementCompleted, "billing unavailable"),
            (200, &unpaid, EngagementCompleted, "claim 7 is unpaid"),
            (500, &settled, FirmWithdrew, ""),
            (200, &unfinished, EngagementCompleted, ""),
            (200, &settled, EngagementCompleted, ""),
            (200, &unplanned, EngagementCompleted, ""),
            (200, &settled, PitchDeclined, ""),
        ] {
            let _answer = Mock::given(method("GET"))
                .and(path(format!("/app/api/projects/{id}/status")))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_json(serde_json::json!({"closeout": closeout})),
                )
                .mount_as_scoped(&site)
                .await;
            let outcome = check_closeout(Some(&host), "matter", reason, &mut warn).await;
            let shown = outcome.map_or_else(|error| error.to_string(), |()| String::new());
            assert!(shown.contains(refusal), "{shown}");
            assert_eq!(shown.is_empty(), refusal.is_empty(), "{shown}");
        }
        assert!(warnings[0].contains("could not read the Closeout Checks"));
        assert!(warnings[1].contains("finish the Closeout Checks"));
        assert!(warnings.last().unwrap().contains("Settle billing"));
    }

    #[tokio::test]
    async fn an_unreadable_forge_after_the_archive_write_is_a_failed_readback() {
        let server = MockServer::start().await;
        let base = "/api/v1/repos/firm/matter";
        for (route, body) in [
            (
                base.to_owned(),
                serde_json::json!({"private": true, "archived": false,
                    "default_branch": "main", "full_name": "firm/matter"}),
            ),
            (
                format!("{base}/branches/main"),
                serde_json::json!({"name": "main", "commit": {"id": HEAD}}),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .up_to_n_times(1)
                .mount(&server)
                .await;
        }
        let forges = Forges {
            forgejo: ForgejoForge::new(&server.uri(), "firm/matter", "mock-token".into()).unwrap(),
        };
        let error = forges.apply(HEAD).await.unwrap_err();
        assert!(
            error.to_string().starts_with("archive readback failed"),
            "{error:#}"
        );
    }
}
