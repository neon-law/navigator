//! `navigator project repository push` — push this change to the navigator.
//!
//! One verb, run from a gated Project checkout, that lands the change and
//! follows it through the whole merge loop instead of an agent transcribing
//! `gh` per session (LAW-220): preflight the forge auth, the push remote,
//! commit signing, and this CLI release against the manifest's pin; branch,
//! signed commit, push; open the review request ready for review; arm
//! merge-when-green and read the arm back; watch the required check to a
//! verdict, naming each stall separately; capture the merge commit; then
//! hand the merge commit to the merge watcher. Review and deployment queries use the [`Forge`] seam. A
//! read-only live document preflight runs before any branch, staging, or
//! review request change.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use futures::future::BoxFuture;
use tokio::time::Instant;

use super::forge::{ArmOutcome, CheckVerdict, DeploymentRun, Forge, ReviewRef, ReviewRequest};
use super::forge_forgejo::ForgejoForge;
use super::lifecycle::{git, git_text};
use super::manifest;
use super::release_review::ReleaseForge as _;

/// How often the lane re-reads the required check while it runs.
pub const CHECK_POLL: Duration = Duration::from_secs(15);
/// How long the lane waits for the required check and the merge to happen.
pub const CHECK_TIMEOUT: Duration = Duration::from_mins(30);

/// What the lane did, as the structured report renders it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaneReport {
    pub review_url: String,
    pub merge_commit: String,
    pub deployment: Option<DeploymentRun>,
    pub ci: Option<DeploymentRun>,
    pub unverified: Vec<String>,
}

/// How the lane waits between reads of the forge.
pub(super) type Sleep = fn(Duration) -> BoxFuture<'static, ()>;

pub(super) fn wait(time: Duration) -> BoxFuture<'static, ()> {
    Box::pin(tokio::time::sleep(time))
}

/// Build the real backend and run the lane. The dispatch half is the only
/// untested seam here: it resolves live credentials, which no test can hold.
pub async fn dispatch(
    dir: &Path,
    base: &str,
    branch: Option<&str>,
    title: &str,
    body: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    run_document_preflight(dir).await?;
    let forge = checkout_forge(dir)?;
    run(
        dir,
        base,
        branch,
        title,
        body,
        dry_run,
        forge.as_ref(),
        wait,
    )
    .await?;
    Ok(())
}

/// File explicitly named local bytes before entering the normal review lane.
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_with_documents(
    dir: &Path,
    base: &str,
    branch: Option<&str>,
    title: &str,
    body: Option<&str>,
    dry_run: bool,
    documents: &[PathBuf],
) -> Result<()> {
    if documents.is_empty() && dry_run {
        return dispatch(dir, base, branch, title, body, true).await;
    }
    let root = super::pointer_land::require_checkout(dir)?;
    let documents = selected_document_paths(&root, documents)?;
    if dry_run {
        checkout_forge(&root)?;
        for document in &documents {
            println!(
                "would file {} and verify its Pointer in the review",
                document.display()
            );
        }
        return Ok(());
    }
    // Refuse predictable publication failures before filing the selected bytes.
    check_signing(&root)?;
    check_version_pin(
        require_manifest(&root).as_deref(),
        env!("CARGO_PKG_VERSION"),
    )?;
    let forge = super::release_review::verify_manifest_review_destination(&root).await?;
    run_forge_preflight(&forge).await?;
    super::set::refresh_from_live(&root).await?;
    let diff = git_text(
        &root,
        &["diff", "--no-ext-diff", "HEAD", "--", manifest::FILE],
    )?;
    let manifest_diff = super::release_review::manifest_review_diff(&diff);
    let body = [body.unwrap_or_default(), &manifest_diff]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let pointers = prepare_selected_pointers(&root, &documents).await?;
    run_document_preflight(&root).await?;
    anyhow::ensure!(
        super::gate::live_status(&root, false).await == std::process::ExitCode::SUCCESS,
        "live Project check needs attention"
    );
    let report = run(&root, base, branch, title, Some(&body), false, &forge, wait).await?;
    if pointers.is_empty() {
        return Ok(());
    }
    verify_review_pointers(&root, &report.merge_commit, &pointers)
}

fn selected_document_paths(root: &Path, documents: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut validated = std::collections::BTreeSet::new();
    for document in documents {
        anyhow::ensure!(
            !document.is_absolute()
                && document
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
            "--document must name a file relative to the Project repository"
        );
        let path = root.join(document);
        anyhow::ensure!(
            crate::document_layout::relative_of_bytes(root, &path).is_some(),
            "--document accepts files below documents/ or mail/"
        );
        crate::document_sync::ensure_document_path_is_safe(root, &path, false, true)?;
        crate::document_sync::raw_document_is_git_ignored(root, &path)?;
        crate::remote::refuse_editor_artifact(&path)?;
        validated.insert(document.clone());
    }
    Ok(validated.into_iter().collect())
}

async fn prepare_selected_pointers(
    root: &Path,
    documents: &[PathBuf],
) -> Result<Vec<(String, Vec<u8>)>> {
    let (code, host) = crate::document_sync::read_manifest(root)?;
    let client = crate::remote::DocumentClient::connect(host.as_deref(), &code).await?;
    let mut pointers = Vec::new();
    for document in documents {
        let path = root.join(document);
        let before =
            std::fs::read(&path).with_context(|| format!("read {}", document.display()))?;
        crate::document_sync::file_selected_for_review(root, &client, document).await?;
        let slug = crate::document_read::slug_from_pointer(root, document)?;
        let pointer_location = super::document_check::pointer_relative(&slug);
        let pointer_file = root.join(&pointer_location);
        crate::document_sync::ensure_document_path_is_safe(root, &pointer_file, false, true)?;
        let raw = std::fs::read(&pointer_file)?;
        pointers.push((pointer_location, filed_as_selected(document, raw, &before)?));
    }
    Ok(pointers)
}

/// The Pointer `raw`, once it names exactly the bytes selected for review.
fn filed_as_selected(document: &Path, raw: Vec<u8>, selected: &[u8]) -> Result<Vec<u8>> {
    let version = model::document_pointers::DocumentPointer::from_yaml(std::str::from_utf8(&raw)?)?
        .current_version;
    anyhow::ensure!(
        version.sha256 == model::documents::sha256_hex(selected)
            && version.size_bytes == i64::try_from(selected.len())?,
        "{} was not filed with the selected bytes; resolve the document's revisions before retrying",
        document.display()
    );
    Ok(raw)
}

fn verify_review_pointers(root: &Path, merge: &str, pointers: &[(String, Vec<u8>)]) -> Result<()> {
    anyhow::ensure!(
        merge.len() == 40 && merge.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "the review did not return a full merge commit ID"
    );
    git_text(
        root,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "origin",
            merge,
        ],
    )?;
    for (path, expected) in pointers {
        let output = git(root, &["cat-file", "blob", &format!("{merge}:{path}")])?;
        anyhow::ensure!(
            output.status.success() && &output.stdout == expected,
            "merge {merge} does not contain the exact reviewed Pointer at {path}"
        );
    }
    Ok(())
}

fn checkout_forge(dir: &Path) -> Result<Box<dyn Forge>> {
    Ok(Box::new(ForgejoForge::from_checkout(dir)?))
}

/// Validate the delivery lane before changing a live document.
pub(crate) async fn prepare_document_edit(dir: &Path) -> Result<()> {
    anyhow::ensure!(
        git_text(dir, &["status", "--porcelain", "--untracked-files=all"])?.is_empty(),
        "finish the checkout's pending changes before editing a live document"
    );
    check_signing(dir)?;
    check_version_pin(require_manifest(dir).as_deref(), env!("CARGO_PKG_VERSION"))?;
    let origin = git_text(dir, &["remote", "get-url", "origin"])?;
    super::workspace::verify_checkout_binding(dir, &origin).await?;
    super::watch::verify_release_remotes(dir, &origin)?;
    let forge = ForgejoForge::from_remote(&origin)?;
    forge.source().await?.writable()?;
    run_forge_preflight(&forge).await?;
    git_text(dir, &["fetch", "origin", "main"])?;
    let base = if dir.join(".jj").is_dir() {
        anyhow::ensure!(
            super::jj::output(dir, &["diff", "--summary"])?.is_empty(),
            "finish the working-copy change before editing a live document"
        );
        super::jj_changes::change(dir, "@-")?.commit_id
    } else {
        git_text(dir, &["rev-parse", "HEAD"])?
    };
    anyhow::ensure!(
        base == git_text(dir, &["rev-parse", "refs/remotes/origin/main"])?,
        "update the checkout to origin/main before editing a live document"
    );
    Ok(())
}

/// Land the Pointer edit through the Project's normal review and deployment lane.
pub(crate) async fn land_document_edit(dir: &Path, title: &str) -> Result<()> {
    if git_text(dir, &["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Ok(());
    }
    if dir.join(".jj").is_dir() {
        super::jj::output(dir, &["describe", "-m", title])?;
        dispatch_jj(dir, "@", &[], false).await
    } else {
        let branch = commit_document_edit(dir, title)?;
        dispatch(dir, "main", Some(&branch), title, None, false)
            .await
            .with_context(|| format!("resume repository push with --branch {branch}"))
    }
    .context("live document changed; finish landing the Pointer change from this checkout")
}

/// Keep the signed Pointer edit in the checkout even if the forge is unavailable.
pub(crate) fn commit_document_edit(dir: &Path, title: &str) -> Result<String> {
    let changed = git(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    anyhow::ensure!(changed.status.success(), "could not read checkout changes");
    let paths: Vec<_> = std::str::from_utf8(&changed.stdout)?
        .split_terminator('\0')
        .map(|entry| entry.get(3..).context("invalid Git status record"))
        .collect::<Result<_>>()?;
    anyhow::ensure!(
        !paths.is_empty() && paths.iter().all(|path| document_pointer_path(path)),
        "the live document changed; review checkout edits before committing the Pointer"
    );
    let branch = format!("push/document-{}", uuid::Uuid::now_v7());
    git_text(dir, &["checkout", "-b", &branch])?;
    let mut add = vec!["--literal-pathspecs", "add", "--"];
    add.extend(paths);
    git_text(dir, &add)?;
    git_text(dir, &["commit", "-S", "-m", title])?;
    Ok(branch)
}

fn document_pointer_path(path: &str) -> bool {
    crate::document_sync::slug_for_pointer(Path::new(path)).is_some()
        && Path::new(path).starts_with("blobs")
}

/// Deliver exactly one selected Jujutsu head and the changes it introduces.
/// Pin the commit and use the full change ID
/// for the topic so a rewrite keeps the same review branch.
///
/// The document preflight checks only the Pointers the revision touches;
/// `full_document_check` checks every live document in the Project instead.
pub async fn dispatch_jj(
    dir: &Path,
    revision: &str,
    documents: &[PathBuf],
    full_document_check: bool,
) -> Result<()> {
    let mut selected = super::jj_changes::change(dir, revision)?;
    let forge = checkout_forge(dir)?;
    let pointers = if documents.is_empty() {
        Vec::new()
    } else {
        let root = super::pointer_land::require_checkout(dir)?;
        let working = super::jj_changes::change(&root, "@")?;
        anyhow::ensure!(
            selected.commit_id == working.commit_id && !working.conflict && !working.divergent,
            "select a non-conflicted working-copy change before adding document Pointers"
        );
        let documents = selected_document_paths(&root, documents)?;
        check_signing(&root)?;
        check_version_pin(
            require_manifest(&root).as_deref(),
            env!("CARGO_PKG_VERSION"),
        )?;
        run_forge_preflight(forge.as_ref()).await?;
        let pointers = prepare_selected_pointers(&root, &documents).await?;
        selected = super::jj_changes::change(&root, "@")?;
        anyhow::ensure!(
            selected.change_id == working.change_id,
            "Jujutsu changed the working-copy selection before delivery"
        );
        let files = git_text(
            &root,
            &[
                "diff",
                "--name-only",
                &working.commit_id,
                &selected.commit_id,
            ],
        )?;
        anyhow::ensure!(
            files.lines().all(|path| pointers.iter().any(|(selected, _)| selected == path)),
            "Jujutsu snapshotted changes outside the selected Pointers; inspect the change before retrying"
        );
        pointers
    };
    let report = run_jj(dir, selected, forge.as_ref(), full_document_check).await?;
    if !pointers.is_empty() {
        verify_review_pointers(dir, &report.merge_commit, &pointers)?;
    }
    Ok(())
}

async fn run_jj(
    dir: &Path,
    selected: super::jj_changes::JujutsuChange,
    forge: &dyn Forge,
    full_document_check: bool,
) -> Result<LaneReport> {
    anyhow::ensure!(
        !selected.conflict && !selected.divergent,
        "resolve the selected change before pushing"
    );
    let target = format!("push/{}", selected.change_id);
    let head = selected.commit_id;
    run_forge_preflight(forge).await?;
    let review = if let Some(review) = forge.find_merged_review(&target, "main", &head).await? {
        review
    } else {
        // The document gate reads the checkout, so it must see the same
        // content as the selected revision.
        anyhow::ensure!(
            super::jj::output(dir, &["diff", "--from", &head, "--to", "@", "--summary"])?
                .trim()
                .is_empty(),
            "the selected change differs from the checkout; select or open its checkout before delivery"
        );
        let manifest =
            manifest::read(dir).context("a Project navigator.yaml is required to push")?;
        let pin = check_version_pin(manifest.version.as_deref(), env!("CARGO_PKG_VERSION"))?;
        println!("  {pin}");
        check_signing(dir)?;
        // The narrow preflight diffs against the fetched main.
        super::jj::output(dir, &["git", "fetch", "--remote", "origin"])?;
        if full_document_check {
            run_document_preflight(dir).await?;
        } else {
            let outcome = super::document_check::push_preflight(dir, &head).await?;
            report_document_preflight(dir, &outcome)?;
        }
        let outgoing = super::jj_changes::changes(
            dir,
            &format!("ancestors({head}) ~ ancestors(main@origin)"),
        )?;
        anyhow::ensure!(
            !outgoing.is_empty(),
            "the selected change is already on main"
        );
        for change in &outgoing {
            anyhow::ensure!(
                change.signed && !change.conflict && !change.divergent,
                "sign and resolve outgoing change {} before pushing",
                change.change_id
            );
        }

        super::jj::push_revision(dir, &head, true)?;
        super::jj::push_revision(dir, &head, false)?;
        if let Some(review) = forge.find_merged_review(&target, "main", &head).await? {
            review
        } else {
            let reference = format!("refs/heads/{target}");
            let advertised = git_text(dir, &["ls-remote", "--refs", "origin", &reference])
                .context("verify the pushed review branch on origin")?;
            anyhow::ensure!(
                advertised == format!("{head}\t{reference}"),
                "origin does not advertise the selected commit on the review branch"
            );
            let title = selected
                .description
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("Billing-Time:"))
                .unwrap_or("Update repository");
            forge
                .open_review(ReviewRequest {
                    head_branch: target.clone(),
                    base_branch: "main".to_string(),
                    title: title.to_string(),
                    body: String::new(),
                })
                .await?
        }
    };
    anyhow::ensure!(
        review.head_sha == head,
        "the review head differs from the selected Jujutsu commit; retry after inspecting the branch"
    );
    let report = land_review(forge, review, wait).await?;
    if dir.join(".jj").is_dir() {
        rest_on_merged_main(dir, &report.merge_commit)?;
    }
    Ok(report)
}

/// After the merge lands, the working copy sits on the published main.
///
/// A checkout left on the pre-merge parent archives that parent. `jj new
/// main@origin` is the move onto the commit `origin/main` now names.
pub(super) fn rest_on_merged_main(dir: &Path, merge_commit: &str) -> Result<()> {
    anyhow::ensure!(
        dir.join(".jj").is_dir(),
        "navigator jj push rests a Jujutsu working copy"
    );
    super::jj::output(dir, &["git", "fetch", "--remote", "origin"])?;
    let main = git_text(dir, &["rev-parse", "--verify", "origin/main^{commit}"])?;
    anyhow::ensure!(
        main.eq_ignore_ascii_case(merge_commit),
        "origin/main {main} differs from the merged commit {merge_commit}"
    );
    let head = git_text(dir, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !head.eq_ignore_ascii_case(&main) {
        super::jj::output(dir, &["new", "main@origin"])?;
    }
    let head = git_text(dir, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    anyhow::ensure!(
        head.eq_ignore_ascii_case(&main),
        "working copy {head} is not on merged main {main}"
    );
    Ok(())
}

/// Check the live document ledger before the push lane can create a branch,
/// stage files, or open a review request. The check uses the local site
/// session, writes no pointers, and names all metadata paths that need review.
async fn run_document_preflight(dir: &Path) -> Result<()> {
    report_document_preflight(dir, &super::document_check::publish_preflight(dir).await?)
}

/// Print a preflight outcome and refuse the push on any difference.
fn report_document_preflight(dir: &Path, outcome: &super::document_check::Outcome) -> Result<()> {
    for warning in &outcome.warnings {
        println!(
            "document preflight warning: {}: {}",
            warning.location, warning.message
        );
    }
    for fix in &outcome.fixes {
        println!("document preflight would {}: {}", fix.action, fix.path);
    }
    let ignored = ignored_pointer_paths(dir, &outcome.fixes)?;
    for path in &ignored {
        eprintln!("document preflight ignored Pointer: {path}");
    }
    for error in &outcome.errors {
        eprintln!(
            "document preflight error: {}: {}",
            error.location, error.message
        );
    }
    anyhow::ensure!(
        outcome.errors.is_empty() && outcome.fixes.is_empty() && ignored.is_empty(),
        "live document preflight found differences; review the reported metadata, run `navigator project repository sync-skills` if an ignore rule hides a Pointer, run `navigator project gate --check` to reconcile the checkout, and retry"
    );
    println!("document preflight: live documents match the committed Pointers");
    Ok(())
}

/// Return ignored Pointer paths already in the tree and paths the live check
/// would create. Git's normal status omits the former, while check-ignore sees
/// the latter before they exist.
pub(super) fn ignored_pointer_paths(
    dir: &Path,
    fixes: &[super::document_check::CheckFix],
) -> Result<Vec<String>> {
    let output = git(
        dir,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
            "blobs/",
        ],
    )
    .context("list ignored files below blobs/")?;
    anyhow::ensure!(
        output.status.success(),
        "could not inspect ignored Project Pointer paths"
    );
    let mut ignored = std::collections::BTreeSet::new();
    for relative in String::from_utf8_lossy(&output.stdout).lines() {
        let path = Path::new(relative);
        if !crate::document_sync::is_pointer_path(path) {
            continue;
        }
        crate::document_sync::read_pointer(&dir.join(path))
            .with_context(|| format!("inspect ignored Pointer metadata at {relative}"))?;
        ignored.insert(relative.to_string());
    }
    for fix in fixes {
        if !crate::document_sync::is_pointer_path(Path::new(&fix.path)) {
            continue;
        }
        let check = git(dir, &["check-ignore", "--quiet", "--", &fix.path])
            .context("check whether a proposed Pointer is ignored")?;
        match check.status.code() {
            Some(0) => {
                ignored.insert(fix.path.clone());
            }
            Some(1) => {}
            _ => anyhow::bail!("could not inspect Git ignore rules for a proposed Pointer"),
        }
    }
    Ok(ignored.into_iter().collect())
}

/// The landing lane. The `sleep` injection is what keeps the watch loop
/// testable: production passes [`wait`], tests pass an instant
/// no-op and drive the loop with a mocked forge. The parameters mirror the
/// verb's CLI surface plus the two test injections (the forge and the
/// sleep), so the count is intentional.
#[allow(clippy::too_many_arguments)]
async fn run(
    dir: &Path,
    base: &str,
    branch: Option<&str>,
    title: &str,
    body: Option<&str>,
    dry_run: bool,
    forge: &dyn Forge,
    sleep: Sleep,
) -> Result<LaneReport> {
    run_forge_preflight(forge).await?;
    check_signing(dir)?;
    println!("  commit signing is on");
    let pin = check_version_pin(require_manifest(dir).as_deref(), env!("CARGO_PKG_VERSION"))?;
    println!("  {pin}");

    let target = branch.map_or_else(
        || branch_slug(title, Utc::now().date_naive()),
        str::to_string,
    );
    if dry_run {
        println!(
            "dry run: would branch a fresh push/<date>-<slug> branch, commit the change signed, \
             push it to origin, open a review request ready for review, arm merge-when-green and \
             read the arm back, watch the required check to a verdict, and follow the merge \
             commit through the deployment run."
        );
        bail!("dry run: nothing was pushed");
    }

    // Branch (LAW-220 step 2). An existing branch is checked out, not
    // clobbered: re-running the verb after a named stall continues the same
    // change.
    let current = git_text(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if current == target {
        println!("branch: already on the push branch");
    } else {
        let exists = git(
            dir,
            &["rev-parse", "--verify", &format!("refs/heads/{target}")],
        )?
        .status
        .success();
        if exists {
            git_text(dir, &["checkout", &target]).context("check out the existing push branch")?;
        } else {
            git_text(dir, &["checkout", "-b", &target]).context("create the push branch")?;
        }
        println!("branch: the push branch is checked out");
    }

    git_text(dir, &["add", "-A"]).context("stage the change")?;
    let retry_head = if git_text(dir, &["status", "--porcelain"])?.is_empty() {
        println!("commit: nothing to commit; checking for an existing review request");
        Some(git_text(dir, &["rev-parse", "HEAD"])?)
    } else {
        git_text(dir, &["commit", "-S", "-m", title]).context("signed commit")?;
        println!("commit: signed");
        None
    };

    if let Some(head) = &retry_head {
        if let Some(review) = forge.find_merged_review(&target, base, head).await? {
            return land_review(forge, review, sleep).await;
        }
    }

    push_topic(dir, &target)?;

    // An armed review can merge while the retry is publishing its branch.
    let merged = match retry_head {
        Some(head) => forge.find_merged_review(&target, base, &head).await?,
        None => None,
    };
    let review = match merged {
        Some(review) => review,
        None => {
            forge
                .open_review(ReviewRequest {
                    head_branch: target.clone(),
                    base_branch: base.to_string(),
                    title: title.to_string(),
                    body: body.unwrap_or_default().to_string(),
                })
                .await?
        }
    };
    land_review(forge, review, sleep).await
}

async fn run_forge_preflight(forge: &dyn Forge) -> Result<()> {
    println!("preflight:");
    let identity = forge
        .identity()
        .await
        .context("forge authentication is missing; authenticate and re-run")?;
    println!("  authenticated as {identity}");
    forge
        .remote_reachable()
        .await
        .context("the push remote did not answer")?;
    println!("  the push remote answers");
    Ok(())
}

async fn land_review(forge: &dyn Forge, review: ReviewRef, sleep: Sleep) -> Result<LaneReport> {
    println!("review request: {} ({})", review.url, review.head_sha);

    // Merge-when-green, armed and read back (LAW-220 step 3), then the
    // required check to a verdict and the merge commit captured (steps 4–5).
    let outcome = forge.arm_merge(&review).await?;
    let merge_commit = match outcome {
        ArmOutcome::MergedNow { merge_commit } => {
            println!("merge: verified for the reviewed head");
            merge_commit
        }
        ArmOutcome::Armed | ArmOutcome::AlreadyArmed | ArmOutcome::Scheduled => {
            watch_check(forge, &review, sleep).await?
        }
    };

    finish_delivery(
        forge,
        &review,
        merge_commit,
        Instant::now() + CHECK_TIMEOUT,
        sleep,
    )
    .await
}

fn push_topic(dir: &Path, target: &str) -> Result<()> {
    let pushed = git(dir, &["push", "-u", "origin", target])?;
    if !pushed.status.success() {
        bail!(
            "git push failed: {}",
            String::from_utf8_lossy(&pushed.stderr).trim()
        );
    }
    println!("push: the push branch is on origin");
    Ok(())
}

async fn finish_delivery(
    forge: &dyn Forge,
    review: &ReviewRef,
    merge_commit: String,
    deadline: Instant,
    sleep: Sleep,
) -> Result<LaneReport> {
    let mut unverified = Vec::new();
    let ci = match forge.verification(review).await {
        Ok(Some(run)) if run.commit == review.head_sha => Some(run),
        Ok(_) => {
            unverified.push("CI run details unavailable for the reviewed head".into());
            None
        }
        Err(error) => {
            unverified.push(format!("CI run lookup failed: {error:#}"));
            None
        }
    };
    let deployment = match watch_deployment(forge, &merge_commit, deadline, sleep).await {
        Ok(run) => Some(run),
        Err(error) => {
            unverified.push(format!("deployment unverified: {error:#}"));
            None
        }
    };
    for (stage, run) in [("CI", ci.as_ref()), ("deployment", deployment.as_ref())] {
        if let Some(run) = run {
            if run.jobs.is_empty() {
                unverified.push(format!("{stage} job details unavailable"));
            }
            if run.conclusion.is_none() {
                unverified.push(format!("{stage} has not completed"));
            }
        }
    }
    let report = LaneReport {
        review_url: review.url.clone(),
        merge_commit,
        deployment,
        ci,
        unverified,
    };
    println!("{}", render_report(&report));
    for run in [&report.ci, &report.deployment].into_iter().flatten() {
        explain_failure(forge, run).await;
    }
    if let Some(result) = forge.drive_export(&report.merge_commit).await {
        println!("Drive Export {result}");
    }
    match report
        .deployment
        .as_ref()
        .map(|run| run.conclusion.as_deref())
    {
        Some(Some("success")) => {}
        Some(Some(_)) => {
            bail!("merged, but deployment did not succeed; inspect the delivery report")
        }
        Some(None) => bail!("merged; deployment is still in progress; re-run to check delivery"),
        None => bail!("merged; deployment remains unverified; inspect the delivery report"),
    }
    anyhow::ensure!(
        report.unverified.is_empty(),
        "delivery includes unverified stages; inspect the delivery report"
    );
    anyhow::ensure!(
        report
            .ci
            .as_ref()
            .is_some_and(|run| run.conclusion.as_deref() == Some("success")),
        "delivery CI did not succeed; inspect the delivery report"
    );
    Ok(report)
}

/// Return a terminal deployment, or retain the last observed run at the deadline.
/// A pending conclusion remains unverified and cannot count as successful delivery.
pub(super) async fn watch_deployment(
    forge: &dyn Forge,
    merge_commit: &str,
    deadline: Instant,
    sleep: Sleep,
) -> Result<DeploymentRun> {
    let mut observed = None;
    loop {
        if let Some(run) = forge.deployment(merge_commit).await? {
            anyhow::ensure!(
                run.commit == merge_commit,
                "deployment run belongs to another commit"
            );
            if run.conclusion.is_some() {
                return Ok(run);
            }
            observed = Some(run);
        }
        if Instant::now() >= deadline {
            if let Some(run) = observed {
                return Ok(run);
            }
            bail!(
                "merged {merge_commit}; cd deployment remains unverified after {} seconds",
                CHECK_TIMEOUT.as_secs()
            );
        }
        sleep(CHECK_POLL).await;
    }
}

/// Read the manifest's CLI version pin. The verb runs from a Project
/// repository, so the manifest is not optional; one without a pin is
/// reported, not refused.
fn require_manifest(dir: &Path) -> Option<String> {
    let pinned = manifest::read(dir).unwrap_or_default().version;
    if pinned.is_none() {
        println!("  the manifest carries no CLI version pin");
    }
    pinned
}

/// Commit signing is a preflight question, not a hope: the lane's commits
/// are signed because the gate requires it.
pub fn check_signing(dir: &Path) -> Result<()> {
    let setting = git(dir, &["config", "--get", "commit.gpgsign"])?;
    let value = String::from_utf8_lossy(&setting.stdout).trim().to_string();
    if setting.status.success() && value.eq_ignore_ascii_case("true") {
        Ok(())
    } else {
        bail!(
            "commit signing is off in {}; set commit.gpgsign so the lane's commits are signed",
            dir.display()
        )
    }
}

/// Compare this binary's release with the manifest's pin. A pin newer than
/// the running CLI is a refusal: a lane run by yesterday's binary cannot be
/// trusted with today's gate.
pub fn check_version_pin(pin: Option<&str>, binary: &str) -> Result<String> {
    let Some(pin) = pin.map(str::trim).filter(|pin| !pin.is_empty()) else {
        return Ok("no CLI version pin in the manifest".to_string());
    };
    let pinned = semver::Version::parse(pin)
        .with_context(|| format!("the manifest's version pin {pin:?} is not a semver version"))?;
    let mine = semver::Version::parse(binary)
        .with_context(|| format!("this binary's version {binary:?} is not a semver version"))?;
    if pinned > mine {
        bail!("this CLI is {mine} but the manifest pins {pinned}; upgrade the CLI and re-run");
    }
    Ok(format!(
        "this CLI release {mine} satisfies the manifest pin {pinned}"
    ))
}

/// The branch name the verb derives from a title when `--branch` is omitted:
/// `push/<date>-<slug>`, at most five slug words long, so two runs of the
/// verb on the same change on the same day share one branch.
pub fn branch_slug(title: &str, today: chrono::NaiveDate) -> String {
    let words: Vec<String> = title
        .split_whitespace()
        .take(5)
        .map(slug_word)
        .filter(|word| !word.is_empty())
        .collect();
    let slug = if words.is_empty() {
        "change".to_string()
    } else {
        words.join("-")
    };
    format!("push/{today}-{slug}")
}

fn slug_word(word: &str) -> String {
    let mut out = String::new();
    for character in word.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Watch the required check to a verdict (LAW-220 step 4), naming each stall
/// separately — failed check, held review, branch behind — then capture the
/// merge commit (step 5). Green without a merge yet is the ordinary path:
/// the arm takes a moment to squash.
pub async fn watch_check(forge: &dyn Forge, review: &ReviewRef, sleep: Sleep) -> Result<String> {
    let deadline = Instant::now() + CHECK_TIMEOUT;
    loop {
        let verdict = forge.check_verdict(review).await?;
        if let Some(stall) = check_stall(&verdict) {
            if matches!(verdict, CheckVerdict::HeldReview | CheckVerdict::Conflict) {
                if let Some(sha) = forge.merge_commit(review).await? {
                    return Ok(sha);
                }
            }
            explain_failed_check(forge, review, &verdict).await;
            bail!("{stall}");
        }
        if let CheckVerdict::Green = verdict {
            return merge_commit_within(forge, review, deadline, sleep).await;
        }
        if Instant::now() >= deadline {
            bail!(
                "the required check did not reach a verdict within {} seconds",
                CHECK_TIMEOUT.as_secs()
            );
        }
        sleep(CHECK_POLL).await;
    }
}

/// Print a failed run's failed step and the end of its log, where the forge
/// serves them. A log can carry document file names: it goes to the terminal
/// and stays out of the delivery report.
async fn explain_failure(forge: &dyn Forge, run: &DeploymentRun) {
    if run.conclusion.as_deref() == Some("failure") {
        if let Some(detail) = forge.failure_detail(run).await {
            eprint!("{detail}");
        }
    }
}

async fn explain_failed_check(forge: &dyn Forge, review: &ReviewRef, verdict: &CheckVerdict) {
    if let CheckVerdict::Failed(_) = verdict {
        if let Ok(Some(run)) = forge.verification(review).await {
            explain_failure(forge, &run).await;
        }
    }
}

/// The stall a non-green, non-pending verdict names, so the watch loop and
/// the merge wait name it identically.
fn check_stall(verdict: &CheckVerdict) -> Option<String> {
    match verdict {
        CheckVerdict::Failed(name) => Some(format!(
            "required check {name} failed; fix it and re-run the verb on the same branch"
        )),
        CheckVerdict::BranchBehind => Some(
            "the review request is behind its base; rebase the branch and re-run the verb"
                .to_string(),
        ),
        CheckVerdict::HeldReview => Some(
            "the review request is held for review; resolve the review and re-run the verb"
                .to_string(),
        ),
        CheckVerdict::Conflict => Some(
            "the review request has a merge conflict; rebase the branch and re-run the verb"
                .to_string(),
        ),
        CheckVerdict::Green | CheckVerdict::Pending => None,
    }
}

/// Poll for the merge commit until the forge reports one or the lane's clock
/// runs out. The verdict keeps being polled while the merge is awaited: the
/// arm reports the merge on a later poll than the green one, and a re-run can
/// flip the check back to a stall. A merged-but-unreported window is a cache,
/// not a verdict.
async fn merge_commit_within(
    forge: &dyn Forge,
    review: &ReviewRef,
    deadline: Instant,
    sleep: Sleep,
) -> Result<String> {
    loop {
        let verdict = forge.check_verdict(review).await?;
        if let Some(sha) = forge.merge_commit(review).await? {
            return Ok(sha);
        }
        if let Some(stall) = check_stall(&verdict) {
            explain_failed_check(forge, review, &verdict).await;
            bail!("{stall}");
        }
        if let CheckVerdict::Pending = verdict {
            if Instant::now() >= deadline {
                bail!(
                    "the required check did not reach a verdict within {} seconds",
                    CHECK_TIMEOUT.as_secs()
                );
            }
            sleep(CHECK_POLL).await;
            continue;
        }
        if Instant::now() >= deadline {
            bail!(
                "the review request did not merge within {} seconds of a green check",
                CHECK_TIMEOUT.as_secs()
            );
        }
        sleep(CHECK_POLL).await;
    }
}

/// The structured report (LAW-220 step 7): review URL, merge commit, and
/// where the required check landed.
#[must_use]
pub fn render_report(report: &LaneReport) -> String {
    format!(
        "Merged. Portal publishing is retired; publish is a no-op.\n{}",
        serde_json::to_string_pretty(report).expect("invariant: a report serializes")
    )
}

#[cfg(test)]
mod tests {
    use super::{
        branch_slug, check_signing, check_version_pin, ignored_pointer_paths, render_report,
        watch_check,
    };
    use crate::projects::forge::{ArmOutcome, CheckVerdict, Forge, ReviewRef, ReviewRequest};
    use crate::projects::test_forge;
    use anyhow::Result;
    use async_trait::async_trait;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;
    use tokio::time::Instant;

    #[test]
    fn selected_pointer_verification_reads_the_merge_instead_of_the_current_checkout() {
        use super::git_text;
        let repo = tempfile::tempdir().unwrap();
        let merged = repo.path();
        git_text(merged, &["init", "-q"]).unwrap();
        git_text(merged, &["config", "user.email", "fixture@example.test"]).unwrap();
        git_text(merged, &["config", "user.name", "Synthetic fixture"]).unwrap();
        std::fs::create_dir(merged.join("blobs")).unwrap();
        let pointer = "blobs/example.pdf.yaml";
        let reviewed = b"reviewed pointer";
        std::fs::write(merged.join(pointer), reviewed).unwrap();
        git_text(merged, &["add", "--", pointer]).unwrap();
        git_text(
            merged,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Synthetic merge",
            ],
        )
        .unwrap();
        let merge = git_text(merged, &["rev-parse", "HEAD"]).unwrap();

        let local = tempfile::tempdir().unwrap();
        git_text(local.path(), &["init", "-q"]).unwrap();
        git_text(
            local.path(),
            &["remote", "add", "origin", merged.to_str().unwrap()],
        )
        .unwrap();
        assert!(super::verify_review_pointers(
            local.path(),
            &merge,
            &[(pointer.into(), reviewed.to_vec())]
        )
        .is_ok());
        assert!(super::verify_review_pointers(
            local.path(),
            &merge,
            &[(pointer.into(), b"edited".to_vec())]
        )
        .unwrap_err()
        .to_string()
        .contains("exact reviewed Pointer"));
    }

    #[test]
    fn selected_delivery_accepts_only_named_ignored_document_bytes() {
        use super::git_text;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_text(root, &["init", "-q"]).unwrap();
        std::fs::create_dir(root.join("documents")).unwrap();
        std::fs::write(root.join(".gitignore"), "documents/\n").unwrap();
        for name in ["a.pdf", "b.pdf"] {
            std::fs::write(root.join("documents").join(name), "synthetic bytes").unwrap();
        }
        let selection = std::path::PathBuf::from("documents/a.pdf");
        assert_eq!(
            super::selected_document_paths(root, &[selection.clone(), selection.clone()]).unwrap(),
            vec![selection.clone()]
        );
        for refused in [
            "documents",
            "../documents/a.pdf",
            ".gitignore",
            "documents/no.pdf",
        ] {
            assert!(
                super::selected_document_paths(root, &[refused.into()]).is_err(),
                "{refused}"
            );
        }
        git_text(root, &["add", "-f", "--", "documents/a.pdf"]).unwrap();
        assert!(super::selected_document_paths(root, &[selection]).is_err());
    }

    #[test]
    fn preflight_reports_a_proposed_pointer_hidden_by_the_legacy_mail_rule() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "mail/\n").unwrap();
        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(initialized.success());
        let fixes = [super::super::document_check::CheckFix {
            path: "blobs/mail/message/file.pdf.yaml".to_string(),
            action: "write the missing pointer".to_string(),
            pointer_sha256: None,
        }];

        let ignored = ignored_pointer_paths(dir.path(), &fixes).unwrap();

        assert_eq!(ignored, vec!["blobs/mail/message/file.pdf.yaml"]);
        assert!(!dir.path().join("blobs").exists());
    }

    #[test]
    fn preflight_finds_an_existing_untracked_pointer_hidden_by_the_legacy_mail_rule() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "mail/\n").unwrap();
        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(initialized.success());
        let relative = "blobs/mail/message/file.pdf.yaml";
        let pointer = "kind: filing\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 018f0000-0000-7000-8000-000000000001\n  created_at: \"2026-09-05T12:00:00Z\"\n  sha256: 0000000000000000000000000000000000000000000000000000000000000000\n  size_bytes: 18\n";
        let path = dir.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, pointer).unwrap();

        let ignored = ignored_pointer_paths(dir.path(), &[]).unwrap();

        assert_eq!(ignored, vec![relative]);
    }

    /// The selected bytes are filed through the Project's live document door
    /// and come back as the Pointer the delivery verifies after merge.
    #[tokio::test]
    async fn selected_documents_file_and_return_their_exact_pointers() {
        use super::git_text;
        let project = uuid::Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        let documents = format!("/app/api/projects/{project}/documents");
        crate::projects::test_login::answer(&server, "GET", &documents, 200, serde_json::json!([]))
            .await;
        let bytes = b"synthetic selected filing";
        let receipt = serde_json::json!({
            "kind": "filing", "visibility": "internal",
            "current_version": {
                "version": 1, "asset_id": uuid::Uuid::now_v7(),
                "created_at": "2026-09-23T12:00:00Z",
                "sha256": model::documents::sha256_hex(bytes), "size_bytes": bytes.len()
            }
        });
        crate::projects::test_login::answer(&server, "POST", &documents, 201, receipt).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_text(root, &["init", "-q"]).unwrap();
        std::fs::write(
            root.join("navigator.yaml"),
            format!(
                "project:\n  name: sample-matter\n  host: {}\n",
                server.uri()
            ),
        )
        .unwrap();
        std::fs::write(root.join(".gitignore"), "documents/\n").unwrap();
        let selected = PathBuf::from("documents/Docket Filings/selected.pdf");
        std::fs::create_dir_all(root.join(selected.parent().unwrap())).unwrap();
        std::fs::write(root.join(&selected), bytes).unwrap();

        let pointers = super::prepare_selected_pointers(root, std::slice::from_ref(&selected))
            .await
            .unwrap();
        assert_eq!(pointers.len(), 1);
        let (location, raw) = &pointers[0];
        assert!(location.starts_with("blobs/"), "{location}");
        assert_eq!(&std::fs::read(root.join(location)).unwrap(), raw);

        // Bytes edited after filing no longer match the Pointer the door recorded.
        std::fs::write(root.join(&selected), b"edited after filing").unwrap();
        assert!(super::prepare_selected_pointers(root, &[selected])
            .await
            .is_err());
    }

    /// A forge that answers from a script, so the watch loop and the verb
    /// run against a mocked backend and no network.
    struct MockForge {
        review: ReviewRef,
        arm: ArmOutcome,
        merge_sha: String,
        /// The verdict every poll answers with; the verb reaches a verdict
        /// immediately or names the stall, so a static answer covers both.
        check: CheckVerdict,
        polls: Mutex<usize>,
        /// How many polls must pass before the merge is reported.
        merge_after_polls: usize,
        opened: Mutex<Vec<ReviewRequest>>,
        deployment_conclusion: String,
        pending_deployments: Mutex<usize>,
        deployment_missing: bool,
        identity_ok: bool,
        remote_ok: bool,
        /// `success`, `failed`, `absent`, `broken`, or `no-jobs`.
        verification: &'static str,
        /// How many merged-review lookups answer that nothing merged yet.
        merged_after_lookups: Mutex<Option<usize>>,
        /// The runs whose failure the lane asked the forge to explain.
        explained: Mutex<Vec<String>>,
    }

    impl MockForge {
        fn green_after(polls: usize) -> Self {
            Self {
                review: ReviewRef {
                    number: 7,
                    head_sha: "abc123".to_string(),
                    url: "https://forge.example/review/7".to_string(),
                },
                arm: ArmOutcome::Armed,
                merge_sha: "merge111".to_string(),
                check: CheckVerdict::Green,
                polls: Mutex::new(0),
                merge_after_polls: polls,
                opened: Mutex::new(Vec::new()),
                deployment_conclusion: "success".into(),
                pending_deployments: Mutex::new(0),
                deployment_missing: false,
                identity_ok: true,
                remote_ok: true,
                verification: "success",
                merged_after_lookups: Mutex::default(),
                explained: Mutex::default(),
            }
        }

        /// A forge whose required check answers the same stall forever.
        fn stuck(check: CheckVerdict) -> Self {
            let mut forge = Self::green_after(usize::MAX);
            forge.check = check;
            forge
        }
    }

    #[async_trait]
    impl Forge for MockForge {
        async fn identity(&self) -> Result<String> {
            if self.identity_ok {
                Ok("mock".to_string())
            } else {
                anyhow::bail!("token rejected")
            }
        }

        async fn remote_reachable(&self) -> Result<()> {
            if self.remote_ok {
                Ok(())
            } else {
                anyhow::bail!("offline")
            }
        }

        async fn open_review(&self, request: ReviewRequest) -> Result<ReviewRef> {
            self.opened.lock().unwrap().push(request);
            Ok(self.review.clone())
        }

        async fn find_merged_review(
            &self,
            branch: &str,
            base: &str,
            sha: &str,
        ) -> Result<Option<ReviewRef>> {
            if matches!(self.arm, ArmOutcome::MergedNow { .. }) {
                assert_eq!(branch, "push/stable-change");
                assert_eq!(base, "main");
                assert_eq!(sha, self.review.head_sha);
                return Ok(Some(self.review.clone()));
            }
            let mut lookups = self.merged_after_lookups.lock().unwrap();
            if *lookups == Some(0) {
                return Ok(Some(self.review.clone()));
            }
            *lookups = lookups.map(|left| left - 1);
            Ok(None)
        }

        async fn arm_merge(&self, _review: &ReviewRef) -> Result<ArmOutcome> {
            Ok(self.arm.clone())
        }

        async fn check_verdict(&self, _review: &ReviewRef) -> Result<CheckVerdict> {
            let mut polls = self.polls.lock().unwrap();
            *polls += 1;
            Ok(self.check.clone())
        }

        async fn merge_commit(&self, _review: &ReviewRef) -> Result<Option<String>> {
            if *self.polls.lock().unwrap() >= self.merge_after_polls {
                Ok(Some(self.merge_sha.clone()))
            } else {
                Ok(None)
            }
        }

        async fn deployment(&self, merge_commit: &str) -> Result<Option<super::DeploymentRun>> {
            if self.deployment_missing {
                return Ok(None);
            }
            let mut pending = self.pending_deployments.lock().unwrap();
            let conclusion = (*pending == 0 && !self.deployment_conclusion.is_empty())
                .then(|| self.deployment_conclusion.clone());
            *pending = pending.saturating_sub(1);
            Ok(Some(super::DeploymentRun {
                url: "https://forge.example/run/8".into(),
                commit: merge_commit.into(),
                conclusion: conclusion.clone(),
                jobs: vec![crate::projects::forge::DeploymentJob {
                    name: "seeds".into(),
                    conclusion,
                }],
            }))
        }

        async fn verification(&self, review: &ReviewRef) -> Result<Option<super::DeploymentRun>> {
            let conclusion = match self.verification {
                "absent" => return Ok(None),
                "broken" => anyhow::bail!("lookup refused"),
                "failed" => "failure",
                _ => "success",
            };
            let jobs = if self.verification == "no-jobs" {
                Vec::new()
            } else {
                vec![crate::projects::forge::DeploymentJob {
                    name: "ci".into(),
                    conclusion: Some(conclusion.into()),
                }]
            };
            Ok(Some(super::DeploymentRun {
                url: "https://forge.example/run/7".into(),
                commit: review.head_sha.clone(),
                conclusion: Some(conclusion.into()),
                jobs,
            }))
        }

        async fn failure_detail(&self, run: &super::DeploymentRun) -> Option<String> {
            self.explained.lock().unwrap().push(run.url.clone());
            Some("ci failed at step \"gate\"\n".into())
        }
    }

    fn instant_sleep(_: std::time::Duration) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    #[tokio::test]
    async fn jj_retry_after_merge_tracks_the_merge_deployment_without_opening_a_review() {
        let dir = tempfile::tempdir().unwrap();
        let mut forge = MockForge::green_after(1);
        forge.arm = ArmOutcome::MergedNow {
            merge_commit: forge.merge_sha.clone(),
        };
        let selected = serde_json::from_value(serde_json::json!({
            "commit_id": forge.review.head_sha,
            "change_id": "stable-change",
            "description": "Signed change",
            "author": "lawyer@example.com",
            "signed": true,
            "conflict": false,
            "divergent": false,
        }))
        .unwrap();

        // No Git checkout, site session, or manifest is needed to resume a
        // verified merger. The review identifies the work that already landed.
        let report = super::run_jj(dir.path(), selected, &forge, false)
            .await
            .unwrap();

        assert!(forge.opened.lock().unwrap().is_empty());
        assert_eq!(report.merge_commit, forge.merge_sha);
        assert_eq!(report.deployment.unwrap().commit, forge.merge_sha);
        assert_eq!(report.ci.unwrap().commit, forge.review.head_sha);
    }

    #[tokio::test]
    async fn retrying_a_merged_git_review_does_not_republish_its_head() {
        let checkout = TempCheckout::new().with_signing();
        let branch = "push/stable-change";
        git_sh(Some(checkout.path()), &["checkout", "-b", branch]);
        let mut forge = MockForge::green_after(1);
        forge.review.head_sha = super::git_text(checkout.path(), &["rev-parse", "HEAD"]).unwrap();
        forge.arm = ArmOutcome::MergedNow {
            merge_commit: forge.merge_sha.clone(),
        };

        let report = super::run(
            checkout.path(),
            "main",
            Some(branch),
            "Signed change",
            None,
            false,
            &forge,
            instant_sleep,
        )
        .await
        .unwrap();

        assert!(forge.opened.lock().unwrap().is_empty());
        assert!(super::git_text(checkout.path(), &["ls-remote", "origin"])
            .unwrap()
            .is_empty());
        assert_eq!(report.merge_commit, forge.merge_sha);
        assert_eq!(report.deployment.unwrap().commit, forge.merge_sha);
    }

    #[tokio::test]
    async fn deployment_failure_is_reported_after_merge() {
        let mut forge = MockForge::green_after(1);
        forge.deployment_conclusion = "failure".into();
        let report = super::watch_deployment(
            &forge,
            "merge111",
            Instant::now() + super::CHECK_TIMEOUT,
            instant_sleep,
        )
        .await
        .unwrap();
        assert_eq!(report.conclusion.as_deref(), Some("failure"));
        assert_eq!(report.jobs[0].name, "seeds");
    }

    #[tokio::test]
    async fn pending_deployment_retains_run_evidence_at_timeout() {
        let mut forge = MockForge::green_after(1);
        forge.deployment_conclusion.clear();
        let run = super::watch_deployment(&forge, "merge111", Instant::now(), instant_sleep)
            .await
            .unwrap();
        assert_eq!(run.url, "https://forge.example/run/8");
        assert_eq!(run.commit, "merge111");
        assert_eq!(run.conclusion, None);
        assert_eq!(run.jobs[0].name, "seeds");
    }

    #[tokio::test]
    async fn missing_deployment_remains_unverified_at_timeout() {
        let mut forge = MockForge::green_after(1);
        forge.deployment_missing = true;
        let error = super::watch_deployment(&forge, "merge111", Instant::now(), instant_sleep)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("deployment remains unverified"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn pending_deployment_cannot_complete_delivery() {
        let mut forge = MockForge::green_after(1);
        forge.deployment_conclusion.clear();
        let error = super::finish_delivery(
            &forge,
            &forge.review,
            "merge111".into(),
            Instant::now(),
            instant_sleep,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("deployment is still in progress"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn a_review_that_merges_while_polled_waits_for_its_deployment() {
        let mut forge = MockForge::green_after(1);
        forge.check = CheckVerdict::HeldReview;
        *forge.pending_deployments.lock().unwrap() = 2;

        let commit = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap();
        let report = super::finish_delivery(
            &forge,
            &forge.review,
            commit,
            Instant::now() + super::CHECK_TIMEOUT,
            instant_sleep,
        )
        .await
        .unwrap();
        assert_eq!(report.merge_commit, forge.merge_sha);
        assert_eq!(
            report.deployment.unwrap().conclusion.as_deref(),
            Some("success")
        );
    }

    #[tokio::test]
    async fn successful_deployment_reports_its_exact_commit() {
        let forge = MockForge::green_after(1);
        let run = super::watch_deployment(
            &forge,
            "merge111",
            Instant::now() + super::CHECK_TIMEOUT,
            instant_sleep,
        )
        .await
        .unwrap();
        assert_eq!(run.commit, "merge111");
        assert_eq!(run.conclusion.as_deref(), Some("success"));
    }

    #[tokio::test]
    async fn the_watch_names_a_failed_check_by_its_forged_name() {
        let forge = MockForge::stuck(CheckVerdict::Failed("ci / ci".to_string()));
        let error = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ci / ci"), "{error:#}");
        // A forge that cannot show the failed run leaves only the check's name.
        let mut forge = MockForge::stuck(CheckVerdict::Failed("ci / ci".to_string()));
        forge.verification = "broken";
        let error = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ci / ci"), "{error:#}");
        assert!(forge.explained.lock().unwrap().is_empty());
    }

    #[test]
    fn a_pointer_must_name_the_selected_bytes() {
        let digest = model::documents::sha256_hex(b"selected");
        let pointer = format!(
            "kind: letter\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: 01990000-0000-7000-8000-000000000001\n  \
             created_at: '2026-01-01T00:00:00Z'\n  sha256: {digest}\n  size_bytes: 8\n"
        );
        let check = |selected: &[u8]| {
            super::filed_as_selected(
                Path::new("documents/letter.txt"),
                pointer.clone().into_bytes(),
                selected,
            )
        };
        assert_eq!(check(b"selected").unwrap(), pointer.as_bytes());
        let error = check(b"replaced").unwrap_err();
        assert!(error
            .to_string()
            .starts_with("documents/letter.txt was not filed with the selected bytes"));
    }

    /// A failed check or deployment is explained from the forge's own run:
    /// the failed gate run before the merge, and each failed stage after it.
    /// A run that did not fail is never read.
    #[tokio::test]
    async fn a_failed_check_or_deployment_asks_the_forge_for_the_failed_step() {
        let mut forge = MockForge::stuck(CheckVerdict::Failed("ci / ci".to_string()));
        forge.verification = "failed";
        watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert_eq!(
            *forge.explained.lock().unwrap(),
            ["https://forge.example/run/7"]
        );

        let mut forge = MockForge::green_after(0);
        forge.deployment_conclusion = "failure".into();
        super::finish_delivery(
            &forge,
            &forge.review,
            "merge111".into(),
            Instant::now(),
            instant_sleep,
        )
        .await
        .unwrap_err();
        assert_eq!(
            *forge.explained.lock().unwrap(),
            ["https://forge.example/run/8"]
        );

        let forge = MockForge::green_after(0);
        super::finish_delivery(
            &forge,
            &forge.review,
            "merge111".into(),
            Instant::now(),
            instant_sleep,
        )
        .await
        .unwrap();
        assert!(forge.explained.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_watch_names_a_held_review_its_own_stall() {
        let forge = MockForge::stuck(CheckVerdict::HeldReview);
        let error = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("held for review"), "{error:#}");
    }

    #[tokio::test]
    async fn the_watch_names_a_branch_behind_its_own_stall() {
        let forge = MockForge::stuck(CheckVerdict::BranchBehind);
        let error = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("behind its base"), "{error:#}");
    }

    #[tokio::test]
    async fn the_watch_names_a_merge_conflict_its_own_stall() {
        let forge = MockForge::stuck(CheckVerdict::Conflict);
        let error = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("merge conflict"), "{error:#}");
    }

    #[tokio::test]
    async fn the_watch_polls_pending_then_captures_the_merge_commit() {
        // Green on the first poll, but the merge is only reported on the
        // second: the arm squashes a moment after the check goes green.
        let forge = MockForge::green_after(2);
        let sha = watch_check(&forge, &forge.review, instant_sleep)
            .await
            .unwrap();
        assert_eq!(sha, "merge111");
        assert_eq!(*forge.polls.lock().unwrap(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_watch_gives_up_on_a_check_with_no_verdict() {
        let started = Instant::now();
        let forge = MockForge::stuck(CheckVerdict::Pending);
        let error = watch_check(&forge, &forge.review, super::wait)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("did not reach a verdict within"),
            "{error:#}"
        );
        assert!(started.elapsed() >= super::CHECK_TIMEOUT);
        assert!(*forge.polls.lock().unwrap() > 1);
    }

    /// A review that merges while the retry publishes its branch is followed,
    /// not opened a second time.
    #[tokio::test]
    async fn a_review_merged_during_the_push_is_not_opened_again() {
        let checkout = TempCheckout::new().with_signing();
        let dir = checkout.path();
        let branch = "push/the-change";
        git_sh(Some(dir), &["checkout", "-b", branch]);
        let mut forge = MockForge::green_after(1);
        forge.review.head_sha = super::git_text(dir, &["rev-parse", "HEAD"]).unwrap();
        forge.merged_after_lookups = Mutex::new(Some(1));
        let push = || {
            super::run(
                dir,
                "main",
                Some(branch),
                "the change",
                None,
                false,
                &forge,
                instant_sleep,
            )
        };
        let report = push().await.unwrap();
        assert_eq!(report.merge_commit, "merge111");
        assert!(forge.opened.lock().unwrap().is_empty());

        git_sh(Some(dir), &["checkout", "--quiet", "main"]);
        let _broken = crate::projects::test_git::break_command(&["rev-parse", "--verify"]);
        let error = push().await.unwrap_err();
        assert!(error.to_string().starts_with("run git"), "{error:#}");
    }

    #[tokio::test]
    async fn the_watch_gives_up_when_the_merge_never_arrives() {
        let forge = MockForge::green_after(usize::MAX);
        let deadline = Instant::now();
        let error = super::merge_commit_within(&forge, &forge.review, deadline, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not merge"), "{error:#}");
    }

    #[test]
    fn the_report_names_the_review_request_and_the_merge_commit() {
        let rendered = render_report(&super::LaneReport {
            review_url: "https://forge.example/review/7".to_string(),
            merge_commit: "merge111".to_string(),
            deployment: Some(super::DeploymentRun {
                url: "https://forge.example/run/8".into(),
                commit: "merge111".into(),
                conclusion: Some("success".into()),
                jobs: vec![],
            }),
            ci: None,
            unverified: vec!["CI run details unavailable".into()],
        });
        assert!(rendered.contains("https://forge.example/review/7"));
        assert!(rendered.contains("merge111"));
        assert!(rendered.contains("success"));
    }

    #[test]
    fn branch_slugs_come_from_the_title_and_the_date() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert_eq!(
            branch_slug("Land this change, signed!", today),
            "push/2026-10-30-land-this-change-signed"
        );
        assert_eq!(
            branch_slug("One Two Three Four Five Six Seven", today),
            "push/2026-10-30-one-two-three-four-five"
        );
        assert_eq!(branch_slug("…", today), "push/2026-10-30-change");
    }

    #[test]
    fn the_version_pin_refuses_a_newer_manifest_and_accepts_the_rest() {
        assert!(check_version_pin(Some("99.0.0"), "26.10.30").is_err());
        assert!(check_version_pin(Some("26.10.30"), "26.10.30").is_ok());
        assert!(check_version_pin(Some("26.10.29"), "26.10.30").is_ok());
        assert!(check_version_pin(Some("not-a-version"), "26.10.30").is_err());
        assert!(check_version_pin(None, "26.10.30").is_ok());
        assert!(check_version_pin(Some("  "), "26.10.30").is_ok());
    }

    /// A throwaway Project repository with ssh-signed commits configured.
    /// The lane's own preflight requires signing, so its tests do too.
    struct TempCheckout {
        root: PathBuf,
        temp: tempfile::TempDir,
    }

    impl TempCheckout {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let repo = root.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            git_sh(Some(&repo), &["init", "--initial-branch=main"]);
            git_sh(Some(&repo), &["config", "user.email", "agent@example.com"]);
            git_sh(Some(&repo), &["config", "user.name", "Agent"]);
            git_sh(Some(&repo), &["config", "commit.gpgsign", "false"]);
            std::fs::write(
                repo.join("navigator.yaml"),
                format!("version: \"{}\"\n", env!("CARGO_PKG_VERSION")),
            )
            .unwrap();
            git_sh(Some(&repo), &["add", "-A"]);
            git_sh(Some(&repo), &["commit", "-m", "first"]);
            // The bare origin a push can reach with no network.
            git_sh(
                None,
                &["init", "--bare", root.join("origin.git").to_str().unwrap()],
            );
            git_sh(
                Some(&repo),
                &[
                    "remote",
                    "add",
                    "origin",
                    root.join("origin.git").to_str().unwrap(),
                ],
            );
            Self { root: repo, temp }
        }

        fn with_signing(self) -> Self {
            let key = self.root.parent().unwrap().join("signing.key");
            let generated = Command::new("ssh-keygen")
                .args([
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-f",
                    key.to_str().unwrap(),
                    "-C",
                    "test",
                ])
                .output()
                .expect("ssh-keygen on the host");
            assert!(generated.status.success(), "ssh-keygen failed");
            // ssh-keygen names the public half `signing.key.pub`; `with_extension`
            // would replace the extension and point git at a nonexistent file.
            let public_key = PathBuf::from(format!("{}.pub", key.display()));
            git_sh(Some(&self.root), &["config", "gpg.format", "ssh"]);
            git_sh(
                Some(&self.root),
                &["config", "user.signingkey", public_key.to_str().unwrap()],
            );
            git_sh(Some(&self.root), &["config", "commit.gpgsign", "true"]);
            self
        }

        fn path(&self) -> &Path {
            &self.root
        }
    }

    fn git_sh(dir: Option<&Path>, args: &[&str]) {
        let mut command = Command::new("git");
        if let Some(dir) = dir {
            command.arg("-C").arg(dir);
        }
        let output = command.args(args).output().expect("git on the host");
        assert!(output.status.success(), "git {args:?} failed: {output:?}");
    }

    #[test]
    fn a_merged_push_rests_the_working_copy_on_origin_main() {
        let checkout = TempCheckout::new();
        let dir = checkout.path();
        git_sh(Some(dir), &["push", "--quiet", "-u", "origin", "main"]);
        git_sh(
            Some(dir),
            &["commit", "--quiet", "--allow-empty", "-m", "merged"],
        );
        let merged = super::git_text(dir, &["rev-parse", "HEAD"]).unwrap();
        git_sh(Some(dir), &["push", "--quiet", "origin", "main"]);
        git_sh(Some(dir), &["reset", "--quiet", "--hard", "HEAD~1"]);
        let stale = super::git_text(dir, &["rev-parse", "HEAD"]).unwrap();
        assert_ne!(stale, merged);
        std::fs::create_dir(dir.join(".jj")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        super::rest_on_merged_main(dir, &merged).unwrap();
        assert_eq!(
            super::git_text(dir, &["rev-parse", "HEAD"]).unwrap(),
            merged
        );
    }

    #[test]
    fn signing_preflight_holds_when_signing_is_off() {
        let checkout = TempCheckout::new();
        assert!(check_signing(checkout.path()).is_err());
    }

    #[test]
    fn signing_preflight_passes_when_signing_is_on() {
        let checkout = TempCheckout::new().with_signing();
        assert!(check_signing(checkout.path()).is_ok());
    }

    #[tokio::test]
    async fn the_verb_refuses_to_call_a_failed_deployment_complete() {
        let checkout = TempCheckout::new().with_signing();
        std::fs::write(checkout.path().join("letter.md"), "# A change\n").unwrap();
        let forge = MockForge::green_after(1);
        let mut forge = forge;
        forge.deployment_conclusion = "failure".into();
        let error = super::run(
            checkout.path(),
            "main",
            Some("push/the-change"),
            "the change",
            Some("body"),
            false,
            &forge,
            instant_sleep,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("deployment did not succeed"));
        // The branch is on the bare origin under the name the verb chose.
        let head = Command::new("git")
            .arg("-C")
            .arg(checkout.path())
            .args(["rev-parse", "--verify", "origin/push/the-change"])
            .output()
            .unwrap();
        assert!(head.status.success(), "the branch was not pushed");
        // Two verdict polls: the watch loop's gate, then the merge wait's
        // re-poll (a merged-but-unreported window is a cache, not a verdict).
        assert_eq!(*forge.polls.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn the_verb_reports_verified_ci_and_deployment_after_merge() {
        let checkout = TempCheckout::new().with_signing();
        std::fs::write(checkout.path().join("letter.md"), "# A change\n").unwrap();
        let forge = MockForge::green_after(1);
        let report = super::run(
            checkout.path(),
            "main",
            Some("push/the-change"),
            "the change",
            Some("body"),
            false,
            &forge,
            instant_sleep,
        )
        .await
        .unwrap();
        assert_eq!(report.merge_commit, "merge111");
        assert_eq!(report.ci.unwrap().commit, forge.review.head_sha);
        assert_eq!(
            report.deployment.unwrap().conclusion.as_deref(),
            Some("success")
        );
        assert!(report.unverified.is_empty());
    }

    #[tokio::test]
    async fn a_dry_run_pushes_nothing() {
        let checkout = TempCheckout::new().with_signing();
        std::fs::write(checkout.path().join("letter.md"), "# A change\n").unwrap();
        let forge = MockForge::green_after(1);
        let error = super::run(
            checkout.path(),
            "main",
            Some("push/the-change"),
            "the change",
            None,
            true,
            &forge,
            instant_sleep,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("dry run"), "{error:#}");
        let branch = Command::new("git")
            .arg("-C")
            .arg(checkout.path())
            .args(["rev-parse", "--verify", "push/the-change"])
            .output()
            .unwrap();
        assert!(!branch.status.success(), "a dry run created a branch");
    }

    #[tokio::test]
    async fn forge_preflight_names_a_rejected_token_and_a_silent_remote() {
        let mut forge = MockForge::green_after(1);
        forge.identity_ok = false;
        let error = super::run_forge_preflight(&forge).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("forge authentication is missing"),
            "{error:#}"
        );
        forge.identity_ok = true;
        forge.remote_ok = false;
        let error = super::run_forge_preflight(&forge).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("push remote did not answer"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn delivery_names_failed_missing_and_jobless_ci_after_a_green_deployment() {
        let mut forge = MockForge::green_after(1);
        #[allow(clippy::items_after_statements)]
        async fn deliver(forge: &MockForge) -> Result<super::LaneReport> {
            super::finish_delivery(
                forge,
                &forge.review,
                "merge111".into(),
                Instant::now(),
                instant_sleep,
            )
            .await
        }
        forge.verification = "failed";
        let failed = deliver(&forge).await.unwrap_err();
        assert!(failed.to_string().contains("delivery CI did not succeed"));
        forge.verification = "absent";
        let absent = deliver(&forge).await.unwrap_err();
        assert!(absent.to_string().contains("unverified stages"));
        forge.verification = "broken";
        let broken = deliver(&forge).await.unwrap_err();
        assert!(broken.to_string().contains("unverified stages"));
        forge.verification = "no-jobs";
        let jobless = deliver(&forge).await.unwrap_err();
        assert!(jobless.to_string().contains("unverified stages"));
    }

    #[tokio::test]
    async fn a_pending_check_and_a_stall_during_the_merge_wait_are_named() {
        let pending = MockForge::stuck(CheckVerdict::Pending);
        let error =
            super::merge_commit_within(&pending, &pending.review, Instant::now(), instant_sleep)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("did not reach a verdict"));
        let stalled = MockForge::stuck(CheckVerdict::Failed("ci".into()));
        let error =
            super::merge_commit_within(&stalled, &stalled.review, Instant::now(), instant_sleep)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("required check ci failed"));
    }

    /// A green check keeps being polled until the forge reports the merge; a
    /// check still pending is polled again; a green check that never merges
    /// names the merge, and a merge with no deployment is not a delivery.
    #[tokio::test]
    async fn the_merge_wait_polls_again_and_a_missing_deployment_is_not_delivery() {
        let later = || Instant::now() + super::CHECK_TIMEOUT;
        let merging = MockForge::green_after(3);
        let sha = super::merge_commit_within(&merging, &merging.review, later(), instant_sleep)
            .await
            .unwrap();
        assert_eq!(sha, "merge111");
        assert_eq!(*merging.polls.lock().unwrap(), 3);

        let mut pending = MockForge::green_after(2);
        pending.check = CheckVerdict::Pending;
        let sha = super::merge_commit_within(&pending, &pending.review, later(), instant_sleep)
            .await
            .unwrap();
        assert_eq!(sha, "merge111");

        let unmerged = MockForge::green_after(usize::MAX);
        let now = Instant::now();
        let error = super::merge_commit_within(&unmerged, &unmerged.review, now, instant_sleep)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not merge within"));

        let mut undeployed = MockForge::green_after(1);
        undeployed.deployment_missing = true;
        let merged = "merge111".to_string();
        let error =
            super::finish_delivery(&undeployed, &undeployed.review, merged, now, instant_sleep)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("deployment remains unverified"));
    }

    #[test]
    fn the_binary_pin_refuses_a_mismatch() {
        let error = check_version_pin(Some("1.0.0"), "not-a-version").unwrap_err();
        assert!(error.to_string().contains("this binary's version"));
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 29).expect("date");
        assert_eq!(branch_slug("a--b", today), "push/2026-11-29-a-b");
        let dir = tempfile::tempdir().expect("temp");
        assert!(super::require_manifest(dir.path()).is_none());
    }

    #[test]
    fn signing_accepts_an_uppercase_true() {
        let checkout = TempCheckout::new();
        git_sh(Some(checkout.path()), &["config", "commit.gpgsign", "TRUE"]);
        check_signing(checkout.path()).expect("uppercase true");
    }

    #[test]
    fn an_ignored_non_pointer_is_skipped_and_a_broken_repo_cannot_be_inspected() {
        let dir = tempfile::tempdir().expect("temp");
        let error = ignored_pointer_paths(dir.path(), &[]).unwrap_err();
        assert!(
            format!("{error:#}").contains("could not inspect ignored Project Pointer paths"),
            "{error:#}"
        );
        git_sh(Some(dir.path()), &["init", "--quiet"]);
        let visible = [super::super::document_check::CheckFix {
            path: "blobs/visible.pdf.yaml".into(),
            action: "write".into(),
            pointer_sha256: None,
        }];
        assert!(ignored_pointer_paths(dir.path(), &visible)
            .expect("a tracked path is not ignored")
            .is_empty());
        let outside = [super::super::document_check::CheckFix {
            path: "../outside.pdf.yaml".into(),
            action: "write".into(),
            pointer_sha256: None,
        }];
        let error = ignored_pointer_paths(dir.path(), &outside).unwrap_err();
        assert!(error.to_string().contains("Git ignore rules"), "{error:#}");
        std::fs::write(dir.path().join(".gitignore"), "blobs/\n").expect("gitignore");
        let blobs = dir.path().join("blobs");
        std::fs::create_dir_all(&blobs).expect("blobs");
        std::fs::write(blobs.join("note.txt"), b"note").expect("note");
        std::fs::write(blobs.join("file.pdf.yaml"), "kind: [\n").expect("pointer");
        let skipped = [super::super::document_check::CheckFix {
            path: "notes/file.md".into(),
            action: "leave".into(),
            pointer_sha256: None,
        }];
        let error = ignored_pointer_paths(dir.path(), &skipped).unwrap_err();
        assert!(
            format!("{error:#}").contains("inspect ignored Pointer"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn an_existing_push_branch_is_checked_out_and_a_missing_origin_fails_the_push() {
        let checkout = TempCheckout::new().with_signing();
        git_sh(Some(checkout.path()), &["branch", "push/the-change"]);
        std::fs::write(checkout.path().join("letter.md"), "# A change\n").expect("letter");
        let forge = MockForge::green_after(1);
        super::run(
            checkout.path(),
            "main",
            Some("push/the-change"),
            "the change",
            None,
            false,
            &forge,
            instant_sleep,
        )
        .await
        .expect("existing branch");
        assert_eq!(forge.opened.lock().expect("opened").len(), 1);
        let missing = checkout.temp.path().join("missing.git");
        git_sh(
            Some(checkout.path()),
            &[
                "remote",
                "set-url",
                "origin",
                missing.to_str().expect("path"),
            ],
        );
        std::fs::write(checkout.path().join("again.md"), "more\n").expect("again");
        let error = super::run(
            checkout.path(),
            "main",
            Some("push/another"),
            "another",
            None,
            false,
            &forge,
            instant_sleep,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("git push failed"), "{error}");
    }

    #[tokio::test]
    async fn a_conflicted_jujutsu_change_is_refused_before_any_forge_call() {
        let dir = tempfile::tempdir().expect("temp");
        let selected = serde_json::from_value(serde_json::json!({
            "commit_id": "abc",
            "change_id": "stable",
            "description": "Billing-Time: 1\n",
            "author": "lawyer",
            "signed": true,
            "conflict": true,
            "divergent": false,
        }))
        .expect("change");
        let forge = MockForge::green_after(1);
        let error = super::run_jj(dir.path(), selected, &forge, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("resolve the selected change"));
        let divergent = serde_json::from_value(serde_json::json!({
            "commit_id": "abc",
            "change_id": "stable",
            "description": "Billing-Time: 1\n",
            "author": "lawyer",
            "signed": true,
            "conflict": false,
            "divergent": true,
        }))
        .expect("divergent change");
        let error = super::run_jj(dir.path(), divergent, &forge, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("resolve the selected change"));
        assert!(forge.opened.lock().expect("opened").is_empty());
    }

    #[test]
    fn the_document_preflight_refuses_any_difference_and_passes_a_match() {
        use super::super::document_check::{CheckFailure, CheckFix, Outcome};
        let dir = tempfile::tempdir().expect("temp");
        git_sh(Some(dir.path()), &["init", "--quiet"]);
        let clean = Outcome {
            errors: Vec::new(),
            fixes: Vec::new(),
            warnings: vec![CheckFailure {
                location: "blobs/a.pdf.yaml".into(),
                message: "a later writer extended the chain".into(),
            }],
        };
        super::report_document_preflight(dir.path(), &clean).expect("warnings never fail");
        let drift = Outcome {
            errors: vec![CheckFailure {
                location: "blobs/b.pdf.yaml".into(),
                message: "digest differs".into(),
            }],
            fixes: vec![CheckFix {
                path: "blobs/c.pdf.yaml".into(),
                action: "write".into(),
                pointer_sha256: None,
            }],
            warnings: Vec::new(),
        };
        let error = super::report_document_preflight(dir.path(), &drift).unwrap_err();
        assert!(error.to_string().contains("found differences"), "{error:#}");
    }

    #[tokio::test]
    async fn a_retry_with_nothing_to_commit_republishes_the_branch_and_opens_its_review() {
        let checkout = TempCheckout::new().with_signing();
        git_sh(
            Some(checkout.path()),
            &["checkout", "-b", "push/the-change"],
        );
        let forge = MockForge::green_after(1);
        let report = super::run(
            checkout.path(),
            "main",
            Some("push/the-change"),
            "the change",
            None,
            false,
            &forge,
            instant_sleep,
        )
        .await
        .expect("a retry lands");
        assert_eq!(report.merge_commit, "merge111");
        let opened = forge.opened.lock().expect("opened");
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].head_branch, "push/the-change");
        assert!(super::git_text(checkout.path(), &["ls-remote", "origin"])
            .unwrap()
            .contains("refs/heads/push/the-change"));
    }

    #[tokio::test]
    async fn without_a_branch_the_title_names_the_push_branch() {
        let checkout = TempCheckout::new().with_signing();
        std::fs::write(checkout.path().join("letter.md"), "# A change\n").expect("letter");
        let forge = MockForge::green_after(1);
        super::run(
            checkout.path(),
            "main",
            None,
            "File the synthetic letter",
            None,
            false,
            &forge,
            instant_sleep,
        )
        .await
        .expect("lands");
        let branch = super::git_text(checkout.path(), &["rev-parse", "--abbrev-ref", "HEAD"])
            .expect("branch");
        assert!(
            branch.starts_with("push/") && branch.ends_with("-file-the-synthetic-letter"),
            "{branch}"
        );
    }

    /// A selected Jujutsu change that has not merged yet is checked against
    /// the live documents, pushed, opened for review, landed, and the working
    /// copy rests on the merged main.
    #[tokio::test]
    async fn a_new_jujutsu_change_opens_its_review_lands_and_rests_on_main() {
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "sample"}]))
                .await;
        let checkout = TempCheckout::new().with_signing();
        let dir = checkout.path();
        std::fs::write(
            dir.join("navigator.yaml"),
            format!(
                "version: \"{}\"\nproject:\n  host: {}\n  name: sample\n",
                env!("CARGO_PKG_VERSION"),
                site.uri()
            ),
        )
        .unwrap();
        git_sh(Some(dir), &["commit", "--quiet", "-am", "bind the host"]);
        git_sh(Some(dir), &["push", "--quiet", "-u", "origin", "main"]);
        std::fs::write(dir.join("letter.md"), "# A change\n").unwrap();
        git_sh(Some(dir), &["add", "letter.md"]);
        git_sh(Some(dir), &["commit", "--quiet", "-m", "File the letter"]);
        let head = super::git_text(dir, &["rev-parse", "HEAD"]).unwrap();
        // The stand-in push is a no-op; publish the topic and the merge the
        // forge reports so origin advertises both.
        git_sh(
            Some(dir),
            &[
                "push",
                "--quiet",
                "origin",
                &format!("{head}:refs/heads/push/new-change"),
                &format!("{head}:refs/heads/main"),
            ],
        );
        std::fs::create_dir(dir.join(".jj")).unwrap();
        let change = serde_json::json!({
            "commit_id": head, "change_id": "new-change",
            "description": "File the letter\n\nBilling-Time: 1",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(dir.join(".jj/log"), format!("{change}\n")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let mut forge = MockForge::green_after(1);
        forge.review.head_sha.clone_from(&head);
        forge.merge_sha.clone_from(&head);
        let selected = serde_json::from_value(change).unwrap();
        let report = super::run_jj(dir, selected, &forge, false).await.unwrap();
        assert_eq!(report.merge_commit, head);
        {
            let opened = forge.opened.lock().unwrap();
            assert_eq!(opened.len(), 1);
            assert_eq!(opened[0].head_branch, "push/new-change");
            assert_eq!(opened[0].title, "File the letter");
            assert_eq!(super::git_text(dir, &["rev-parse", "HEAD"]).unwrap(), head);
        }

        // The review merges between the lookup and the push.
        let selected = serde_json::from_str(&std::fs::read_to_string(dir.join(".jj/log")).unwrap());
        *forge.merged_after_lookups.lock().unwrap() = Some(1);
        super::run_jj(dir, selected.unwrap(), &forge, false)
            .await
            .unwrap();
        assert_eq!(forge.opened.lock().unwrap().len(), 1);

        // A revset Jujutsu cannot read stops the push.
        *forge.merged_after_lookups.lock().unwrap() = None;
        let selected = serde_json::from_str(&std::fs::read_to_string(dir.join(".jj/log")).unwrap());
        std::fs::write(dir.join(".jj/log"), "not JSON\n").unwrap();
        super::run_jj(dir, selected.unwrap(), &forge, false)
            .await
            .unwrap_err();
        assert_eq!(forge.opened.lock().unwrap().len(), 1);
    }

    /// A selected change that is already on main, or that carries an unsigned
    /// outgoing change, is refused before anything is pushed.
    #[tokio::test]
    async fn an_unsigned_or_already_merged_jujutsu_change_is_refused() {
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "sample"}]))
                .await;
        let checkout = TempCheckout::new().with_signing();
        let dir = checkout.path();
        std::fs::write(
            dir.join("navigator.yaml"),
            format!(
                "version: \"{}\"\nproject:\n  host: {}\n  name: sample\n",
                env!("CARGO_PKG_VERSION"),
                site.uri()
            ),
        )
        .unwrap();
        git_sh(Some(dir), &["commit", "--quiet", "-am", "bind the host"]);
        git_sh(Some(dir), &["push", "--quiet", "-u", "origin", "main"]);
        let head = super::git_text(dir, &["rev-parse", "HEAD"]).unwrap();
        std::fs::create_dir(dir.join(".jj")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let change = |signed: bool| {
            serde_json::json!({
                "commit_id": head, "change_id": "old-change", "description": "",
                "signed": signed, "conflict": false, "divergent": false,
            })
        };
        let forge = MockForge::green_after(1);
        let error = super::run_jj(
            dir,
            serde_json::from_value(change(true)).unwrap(),
            &forge,
            false,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("already on main"), "{error:#}");
        std::fs::write(dir.join(".jj/log"), format!("{}\n", change(false))).unwrap();
        let error = super::run_jj(
            dir,
            serde_json::from_value(change(true)).unwrap(),
            &forge,
            false,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("sign and resolve"), "{error:#}");
        std::fs::write(dir.join(".jj/diff"), "M letter.md\n").unwrap();
        let error = super::run_jj(
            dir,
            serde_json::from_value(change(true)).unwrap(),
            &forge,
            false,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("differs from the checkout"),
            "{error:#}"
        );
        assert!(forge.opened.lock().unwrap().is_empty());
    }

    /// The checkout-facing verbs bind their forge from origin with the Git
    /// credential for it: a dry run with named documents lists what it would
    /// file, a plain dry run stops after the live document preflight, and a
    /// conflicted Jujutsu selection is refused before any forge call.
    #[tokio::test]
    async fn the_verbs_bind_the_checkout_forge_and_stop_before_publishing() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_verbs_bind_the_checkout_forge_and_stop_before_publishing"
        )) {
            return;
        }
        let id = uuid::Uuid::new_v4();
        let (site, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "sample"}]))
                .await;
        crate::projects::test_login::answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}/documents/integrity"),
            200,
            serde_json::json!({"assets": []}),
        )
        .await;
        let checkout = TempCheckout::new();
        let dir = checkout.path().canonicalize().unwrap();
        let config = dir.parent().unwrap().join("gitconfig");
        std::fs::write(
            &config,
            "[credential]\n\thelper = \"!f() { echo username=synthetic; echo password=fixture-only; }; f\"\n",
        )
        .unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        std::fs::write(
            dir.join("navigator.yaml"),
            format!(
                "version: \"{}\"\nproject:\n  host: {}\n  name: sample\n",
                env!("CARGO_PKG_VERSION"),
                site.uri()
            ),
        )
        .unwrap();
        std::fs::write(dir.join(".gitignore"), "documents/\n").unwrap();
        git_sh(Some(&dir), &["add", "-A"]);
        git_sh(Some(&dir), &["commit", "--quiet", "-m", "bind the host"]);
        git_sh(
            Some(&dir),
            &[
                "remote",
                "set-url",
                "origin",
                "http://127.0.0.1:9/firm/sample.git",
            ],
        );
        std::fs::create_dir_all(dir.join("documents")).unwrap();
        std::fs::write(dir.join("documents/letter.txt"), "synthetic").unwrap();
        let documents = [PathBuf::from("documents/letter.txt")];
        super::dispatch_with_documents(&dir, "main", None, "File", None, true, &documents)
            .await
            .unwrap();
        let error =
            super::dispatch_with_documents(&dir, "main", None, "File", None, false, &documents)
                .await
                .unwrap_err();
        assert!(
            error.to_string().contains("commit signing is off"),
            "{error:#}"
        );
        let error = super::dispatch_with_documents(
            &dir,
            "main",
            None,
            "File",
            None,
            true,
            &[PathBuf::from("/absolute")],
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("relative"), "{error:#}");
        let error = super::dispatch_with_documents(&dir, "main", None, "File", None, true, &[])
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("authentication"), "{error:#}");

        std::fs::create_dir(dir.join(".jj")).unwrap();
        let head = super::git_text(&dir, &["rev-parse", "HEAD"]).unwrap();
        let conflicted = serde_json::json!({
            "commit_id": head, "change_id": "conflicted", "description": "",
            "signed": true, "conflict": true, "divergent": false,
        });
        std::fs::write(dir.join(".jj/log"), format!("{conflicted}\n")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let error = super::dispatch_jj(&dir, "@", &[], false).await.unwrap_err();
        assert!(
            error.to_string().contains("resolve the selected change"),
            "{error:#}"
        );
        let error = super::dispatch_jj(&dir, "@", &documents, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("non-conflicted"), "{error:#}");
    }

    /// With signing on and a forge credential that can push, named documents
    /// reach the filing step, where a document the site does not take stops
    /// the push before any branch or review exists.
    #[tokio::test]
    async fn named_documents_are_filed_before_the_review_lane() {
        use crate::projects::test_login::{answer, site};
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::named_documents_are_filed_before_the_review_lane"
        )) {
            return;
        }
        let id = uuid::Uuid::new_v4();

        let firm = uuid::Uuid::from_u128(8);
        let (site, _login) = site(json!([
            {"id": id, "code": "sample", "firm_id": firm, "brand": "neon"}
        ]))
        .await;
        let forge = MockServer::start().await;
        let origin = format!("{}/firm/sample.git", forge.uri());
        answer(
            &site,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({
                "code": "sample", "status": "open", "firm_id": firm, "brand": "neon",
                "repository_remotes": {"origin": origin}
            }),
        )
        .await;
        answer(&site, "GET", &format!("/app/api/project-surfaces/{id}"), 200, json!({
            "code": "sample", "lawyer_dri": ["lawyer@example.com"], "client_dri": ["client@example.com"]
        })).await;
        let host = "firm.example.test";
        let credential_path = crate::credentials::default_credentials_path();
        let mut sessions = crate::credentials::load(&credential_path).unwrap();
        sessions.served_by.insert(
            crate::credentials::origin(host),
            crate::credentials::ServedBy {
                base: site.uri(),
                checked_at: chrono::Utc::now().timestamp(),
            },
        );
        crate::credentials::save(&credential_path, &sessions).unwrap();
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm/sample/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "full_name": "firm/sample", "permissions": {"push": true},
                "private": true, "archived": false, "default_branch": "main"
            })))
            .mount(&forge)
            .await;
        let checkout = TempCheckout::new().with_signing();
        let dir = checkout.path().canonicalize().unwrap();
        let config = dir.parent().unwrap().join("gitconfig");
        std::fs::write(
            &config,
            "[credential]\n\thelper = \"!f() { echo username=synthetic; echo password=fixture-only; }; f\"\n",
        )
        .unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        std::fs::write(
            dir.join("navigator.yaml"),
            format!(
                "version: \"{}\"\nproject:\n  host: {host}\n  name: sample\n  private_slack_channel: not provisioned\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        std::fs::write(dir.join(".gitignore"), "documents/\n").unwrap();
        git_sh(Some(&dir), &["add", "-A"]);
        git_sh(Some(&dir), &["commit", "--quiet", "-m", "bind the host"]);
        git_sh(Some(&dir), &["remote", "set-url", "origin", &origin]);
        std::fs::create_dir_all(dir.join("documents")).unwrap();
        std::fs::write(dir.join("documents/letter.txt"), "synthetic").unwrap();
        let documents = [PathBuf::from("documents/letter.txt")];
        assert!(super::dispatch_with_documents(
            &dir, "main", None, "File", None, false, &documents
        )
        .await
        .is_err());
        std::fs::create_dir(dir.join(".jj")).unwrap();
        let head = super::git_text(&dir, &["rev-parse", "HEAD"]).unwrap();
        let change = serde_json::json!({
            "commit_id": head, "change_id": "filing", "description": "File",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(dir.join(".jj/log"), format!("{change}\n")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        assert!(super::dispatch_jj(&dir, "@", &documents, false)
            .await
            .is_err());
        assert_eq!(
            super::git_text(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(),
            "main"
        );
    }

    /// A signed-in Project on a loopback forge: the live site accepts one
    /// filing and then serves it back as the matter's only document.
    struct FilingLane {
        forge: test_forge::TestForge,
        root: PathBuf,
        site: wiremock::MockServer,
        _login: crate::projects::test_login::Login,
    }

    async fn filing_lane() -> FilingLane {
        filing_lane_on(None).await
    }

    /// A manifest names `host`, which the site serves, or the site itself.
    async fn filing_lane_on(host: Option<&str>) -> FilingLane {
        use crate::projects::test_login::{answer, site};
        use serde_json::json;
        let bytes = b"synthetic filing";
        let project = uuid::Uuid::from_u128(1);
        let asset = uuid::Uuid::from_u128(2);
        let firm = uuid::Uuid::from_u128(3);
        let brand = views::brand::BrandKey::Neon.as_str();
        let forge = test_forge::TestForge::start("firm/sample").await;
        let (site, login) = site(json!([
            {"id": project, "code": "sample", "status": "open", "firm_id": firm, "brand": brand}
        ]))
        .await;
        let live = json!({
            "code": "sample", "status": "open", "firm_id": firm, "brand": brand,
            "repository_remotes": {"origin": forge.remote()}
        });
        let at = format!("/app/api/projects/{project}");
        answer(&site, "GET", &at, 200, live).await;
        let handles = json!({
            "code": "sample", "lawyer_dri": ["lawyer@example.com"],
            "client_dri": ["client@example.com"]
        });
        let surfaces = format!("/app/api/project-surfaces/{project}");
        answer(&site, "GET", &surfaces, 200, handles).await;
        let filed = std::sync::Arc::new(Mutex::new(test_forge::UNFILED.to_owned()));
        let receipt = filed.clone();
        let digest = model::documents::sha256_hex(bytes);
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(format!("{at}/documents")))
            .respond_with(move |_: &wiremock::Request| {
                "letter.txt".clone_into(&mut receipt.lock().unwrap());
                wiremock::ResponseTemplate::new(201).set_body_json(json!({
                    "kind": "memo", "visibility": "internal",
                    "current_version": {"version": 1, "asset_id": asset,
                        "created_at": "2026-12-01T00:00:00Z", "sha256": digest,
                        "size_bytes": bytes.len()}
                }))
            })
            .mount(&site)
            .await;
        test_forge::document_named(&site, project, asset, "letter.txt", bytes, filed).await;
        let handles = host.map_or("", |_| {
            "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n"
        });
        let manifest = format!(
            "version: \"{}\"\nproject:\n  host: {}\n  name: sample\n  firm: {firm}\n  brand: {brand}\n{handles}",
            env!("CARGO_PKG_VERSION"),
            host.map_or_else(|| site.uri(), str::to_owned)
        );
        if let Some(host) = host {
            crate::projects::test_login::serve(host, &site.uri());
        }
        let root = forge.checkout(
            "sample",
            &[
                ("navigator.yaml", &manifest),
                (".gitignore", "documents/\n"),
            ],
        );
        std::fs::create_dir(root.join("documents")).unwrap();
        std::fs::write(root.join("documents/letter.txt"), bytes).unwrap();
        FilingLane {
            forge,
            root,
            site,
            _login: login,
        }
    }

    /// A manifest the live refresh cannot accept stops a delivery before any
    /// bytes are filed or a review is opened.
    #[tokio::test]
    async fn an_invalid_manifest_stops_a_filing_before_anything_is_sent() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_invalid_manifest_stops_a_filing_before_anything_is_sent"
        )) {
            return;
        }
        let lane = filing_lane().await;
        let documents = [PathBuf::from("documents/letter.txt")];
        // A loopback origin is not a hostname a Project manifest may record.
        let error = super::dispatch_with_documents(
            &lane.root,
            "main",
            None,
            "File the letter",
            Some("For review."),
            false,
            &documents,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("is not a hostname"));
        assert!(lane.forge.titles().is_empty());
        assert!(!lane.root.join("blobs").exists());
        let requests = lane.site.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    /// A delivery with no named document lands the change and verifies no
    /// Pointer; a merge without the filed Pointer is not a delivery.
    #[tokio::test]
    async fn a_merge_without_the_filed_pointer_is_not_a_delivery() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_merge_without_the_filed_pointer_is_not_a_delivery"
        )) {
            return;
        }
        let lane = filing_lane().await;
        let root = &lane.root;
        git_sh(Some(root), &["checkout", "--quiet", "-b", "push/filing"]);
        git_sh(
            Some(root),
            &["commit", "--quiet", "--allow-empty", "-m", "File"],
        );
        git_sh(Some(root), &["push", "--quiet", "origin", "push/filing"]);
        let head = super::git_text(root, &["rev-parse", "HEAD"]).unwrap();
        // The checkout stays on main, so it can follow the squash merge.
        git_sh(Some(root), &["checkout", "--quiet", "main"]);
        std::fs::create_dir(root.join(".jj")).unwrap();
        std::fs::write(root.join(".jj/.gitignore"), "/*\n").unwrap();
        let change = serde_json::json!({
            "commit_id": head, "change_id": "filing", "description": "File",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(root.join(".jj/log"), format!("{change}\n")).unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let documents = [PathBuf::from("documents/letter.txt")];
        // The stand-in working copy never snapshots, so the pushed change
        // lacks the Pointer the filing wrote.
        let error = super::dispatch_jj(root, "@", &documents, true)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not contain the exact reviewed Pointer"));
        assert_eq!(lane.forge.titles(), ["File"]);
        assert_eq!(
            super::git_text(root, &["rev-parse", "HEAD"]).unwrap(),
            lane.forge.main()
        );
    }

    /// A live document edit starts only from a clean checkout of current main,
    /// bound to the Project's recorded origin.
    #[tokio::test]
    async fn a_document_edit_starts_only_from_a_clean_current_main() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_document_edit_starts_only_from_a_clean_current_main"
        )) {
            return;
        }
        let lane = filing_lane().await;
        let root = &lane.root;
        {
            let _broken = crate::projects::test_git::break_command(&["status", "--porcelain=v1"]);
            let error = super::commit_document_edit(root, "Edit").unwrap_err();
            assert!(error.to_string().starts_with("run git"), "{error:#}");
        }
        super::prepare_document_edit(root).await.unwrap();
        super::land_document_edit(root, "Nothing").await.unwrap();
        assert!(lane.forge.titles().is_empty());

        std::fs::write(root.join("notes.md"), "pending\n").unwrap();
        let error = super::prepare_document_edit(root).await.unwrap_err();
        assert!(error.to_string().contains("pending changes"));
        let error = super::land_document_edit(root, "Notes").await.unwrap_err();
        assert!(format!("{error:#}").contains("review checkout edits"));
        git_sh(Some(root), &["add", "notes.md"]);
        git_sh(Some(root), &["commit", "--quiet", "-m", "Local"]);
        let error = super::prepare_document_edit(root).await.unwrap_err();
        assert!(error.to_string().contains("update the checkout"));

        // A Jujutsu working copy is compared by its parent change.
        std::fs::create_dir(root.join(".jj")).unwrap();
        std::fs::write(root.join(".jj/.gitignore"), "/*\n").unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let change = serde_json::json!({
            "commit_id": lane.forge.main(), "change_id": "main", "description": "Base",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(root.join(".jj/log"), format!("{change}\n")).unwrap();
        super::prepare_document_edit(root).await.unwrap();
        std::fs::write(root.join(".jj/diff"), "M notes.md\n").unwrap();
        let error = super::prepare_document_edit(root).await.unwrap_err();
        assert!(error.to_string().contains("working-copy change"));

        // A committed Pointer edit that cannot be delivered names its branch.
        std::fs::remove_dir_all(root.join(".jj")).unwrap();
        std::fs::create_dir(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/letter.txt.yaml"), "kind: memo\n").unwrap();
        lane.forge.state.lock().unwrap().check = "failure";
        let error = super::land_document_edit(root, "Edit").await.unwrap_err();
        let branch = super::git_text(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();
        assert!(branch.starts_with("push/document-"), "{branch}");
        assert!(
            format!("{error:#}").contains(&format!("--branch {branch}")),
            "{error:#}"
        );
    }

    /// The preflight names a Pointer an ignore rule hides, skips every other
    /// ignored file, and refuses a proposed path Git cannot place.
    #[test]
    fn a_hidden_pointer_holds_the_preflight_and_other_paths_are_skipped() {
        let dir = tempfile::tempdir().expect("temp");
        git_sh(Some(dir.path()), &["init", "--quiet"]);
        std::fs::write(dir.path().join(".gitignore"), "blobs/\n").expect("gitignore");
        std::fs::create_dir_all(dir.path().join("blobs/x")).expect("blobs");
        std::fs::write(dir.path().join("blobs/note.txt"), b"note").expect("note");
        let pointer = format!(
            "kind: letter\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 00000000-0000-4000-8000-000000000001\n  created_at: 2026-01-01T00:00:00Z\n  sha256: '{}'\n  size_bytes: 1\n",
            "0".repeat(64)
        );
        std::fs::write(dir.path().join("blobs/a.pdf.yaml"), pointer).expect("pointer");
        let fix = |path: &str| super::super::document_check::CheckFix {
            path: path.into(),
            action: "write".into(),
            pointer_sha256: None,
        };
        let fixes = [fix("notes/file.md"), fix("blobs/b.pdf.yaml")];
        let hidden = ignored_pointer_paths(dir.path(), &fixes).expect("inspected");
        assert_eq!(hidden, ["blobs/a.pdf.yaml", "blobs/b.pdf.yaml"]);
        let outcome = super::super::document_check::Outcome {
            errors: Vec::new(),
            fixes: Vec::new(),
            warnings: Vec::new(),
        };
        assert!(super::report_document_preflight(dir.path(), &outcome).is_err());
    }

    /// A checkout pinned to a newer Navigator, or whose Git stops answering,
    /// opens no review.
    #[tokio::test]
    async fn a_newer_pin_or_a_failing_git_stops_the_delivery() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_newer_pin_or_a_failing_git_stops_the_delivery"
        )) {
            return;
        }
        let lane = filing_lane_on(Some("firm.example.test")).await;
        let root = &lane.root;
        let documents = [PathBuf::from("documents/letter.txt")];
        let named =
            || super::dispatch_with_documents(root, "main", None, "File", None, false, &documents);
        std::fs::create_dir(root.join(".jj")).unwrap();
        std::fs::write(root.join(".jj/.gitignore"), "/*\n").unwrap();
        let _jj = super::super::test_login::jj_stand_in();
        let change = serde_json::json!({
            "commit_id": lane.forge.main(), "change_id": "main", "description": "Base",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(root.join(".jj/log"), format!("{change}\n")).unwrap();
        let break_command = crate::projects::test_git::break_command;
        {
            let _broken = break_command(&["diff", "--no-ext-diff"]);
            let error = named().await.unwrap_err();
            assert!(error.to_string().starts_with("run git"), "{error:#}");
        }
        {
            let _broken = break_command(&["diff", "--name-only"]);
            let error = super::dispatch_jj(root, "@", &documents, false)
                .await
                .unwrap_err();
            assert!(error.to_string().starts_with("run git"), "{error:#}");
        }

        let manifest = std::fs::read_to_string(root.join("navigator.yaml")).unwrap();
        let pinned = manifest.replace(env!("CARGO_PKG_VERSION"), "99.1.1");
        std::fs::write(root.join("navigator.yaml"), pinned).unwrap();
        let expected = check_version_pin(Some("99.1.1"), env!("CARGO_PKG_VERSION"))
            .unwrap_err()
            .to_string();
        assert_eq!(named().await.unwrap_err().to_string(), expected);
        let error = super::dispatch_jj(root, "@", &documents, false)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(lane.forge.titles().is_empty());
    }

    /// A named document is filed, carried by the review with the refreshed
    /// manifest, and proven at the merge.
    #[tokio::test]
    async fn a_filed_document_lands_with_its_exact_pointer() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_filed_document_lands_with_its_exact_pointer"
        )) {
            return;
        }
        let lane = filing_lane_on(Some("firm.example.test")).await;
        let documents = [PathBuf::from("documents/letter.txt")];
        let deliver = |title: &'static str, documents: &'static [PathBuf]| {
            let root = lane.root.clone();
            async move {
                super::dispatch_with_documents(&root, "main", None, title, None, false, documents)
                    .await
            }
        };
        deliver("File the letter", Vec::leak(documents.to_vec()))
            .await
            .unwrap();
        let main = lane.forge.main();
        assert!(test_forge::holds(
            &lane.forge.bare,
            &main,
            "blobs/letter.txt.yaml"
        ));
        let manifest = super::git_text(&lane.forge.bare, &["show", "main:navigator.yaml"]).unwrap();
        assert!(manifest.contains("client@example.com"));
        {
            let state = lane.forge.state.lock().unwrap();
            assert!(state.pulls[0]["body"]
                .as_str()
                .unwrap()
                .contains("## navigator.yaml"));
        }

        // A later change without documents verifies no Pointer.
        git_sh(Some(&lane.root), &["checkout", "--quiet", "main"]);
        git_sh(
            Some(&lane.root),
            &["pull", "--quiet", "--ff-only", "origin", "main"],
        );
        std::fs::write(lane.root.join("notes.md"), "# Notes\n").unwrap();
        deliver("Add the notes", &[]).await.unwrap();
        assert_eq!(lane.forge.titles(), ["File the letter", "Add the notes"]);
    }

    /// `jj` over a detached working copy: reading `@` snapshots edits into
    /// the one change, and a push publishes it.
    const SNAPSHOTTING_JJ: &str = r#"#!/bin/sh
set -eu
case "$*" in
  *"git push"*--dry-run) exit 0 ;;
  *"git push"*) exec git push --quiet --force origin HEAD:refs/heads/push/filing ;;
  "new main@origin") exec git checkout --quiet --detach origin/main ;;
  "describe -m "*) exit 0 ;;
  "log --no-graph --no-pager -r "*)
    if [ -n "$(git status --porcelain)" ]; then
      git add -A
      if [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ]; then
        git commit --quiet -m Edit
      else
        git commit --quiet --amend --no-edit
      fi
    fi
    printf '{"commit_id":"%s","change_id":"filing","description":"%s","signed":true,"conflict":false,"divergent":false}\n' \
      "$(git rev-parse HEAD)" "$(git log -1 --format=%s)" ;;
  *) exec "STANDIN" "$@" ;;
esac
"#;

    /// A Jujutsu delivery snapshots the filed Pointer into the selected
    /// change and proves it at the merge, then a document edit follows.
    #[tokio::test]
    async fn a_jujutsu_filing_snapshots_its_pointer_and_an_edit_follows_it() {
        use std::os::unix::fs::PermissionsExt as _;

        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_jujutsu_filing_snapshots_its_pointer_and_an_edit_follows_it"
        )) {
            return;
        }
        let lane = filing_lane().await;
        let root = &lane.root;
        git_sh(Some(root), &["checkout", "--quiet", "--detach"]);
        git_sh(
            Some(root),
            &["commit", "--quiet", "--allow-empty", "-m", "File"],
        );
        std::fs::create_dir(root.join(".jj")).unwrap();
        std::fs::write(root.join(".jj/.gitignore"), "/*\n").unwrap();
        let stand_in = super::super::test_login::jj_stand_in();
        let jj = stand_in.path().join("snapshotting");
        let delegate = stand_in.path().join("jj");
        let script = SNAPSHOTTING_JJ.replace("STANDIN", delegate.to_str().unwrap());
        std::fs::write(&jj, script).unwrap();
        std::fs::set_permissions(&jj, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _jj = crate::test_paths::Override::new(&crate::test_paths::JJ, jj);

        let documents = [PathBuf::from("documents/letter.txt")];
        super::dispatch_jj(root, "@", &documents, false)
            .await
            .unwrap();
        let pointer = "blobs/letter.txt.yaml";
        assert!(test_forge::holds(&lane.forge.bare, "main", pointer));

        std::fs::write(root.join("notes.md"), "# Notes\n").unwrap();
        super::land_document_edit(root, "Edit").await.unwrap();
        assert!(test_forge::holds(&lane.forge.bare, "main", "notes.md"));
        assert_eq!(lane.forge.titles(), ["File", "Edit"]);
        assert_eq!(
            super::git_text(root, &["rev-parse", "HEAD"]).unwrap(),
            lane.forge.main()
        );
    }

    /// A filing whose document is gone, or whose stored revision holds other
    /// bytes, never reaches a review.
    #[tokio::test]
    async fn a_missing_or_superseded_document_is_not_filed() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_missing_or_superseded_document_is_not_filed"
        )) {
            return;
        }
        let lane = filing_lane().await;
        let documents = [PathBuf::from("documents/letter.txt")];
        std::fs::remove_file(lane.root.join("documents/letter.txt")).unwrap();
        let error = super::prepare_selected_pointers(&lane.root, &documents)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("read documents/letter.txt"));

        // The site records the lane's own filing whatever bytes it receives.
        std::fs::write(lane.root.join("documents/letter.txt"), "a later draft").unwrap();
        let error = super::prepare_selected_pointers(&lane.root, &documents)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("pointer sha256 mismatch"),
            "{error:#}"
        );
        assert!(super::verify_review_pointers(&lane.root, &"0".repeat(40), &[]).is_err());
        assert!(lane.forge.titles().is_empty());
    }
}
