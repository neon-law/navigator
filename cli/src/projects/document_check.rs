//! The live half of `navigator project gate --check`.
//!
//! Committed pointers and the live asset rows are checked in both directions.
//! A drifted pointer, a live document with no pointer, and a missing
//! `documents/.gitignore` are rewritten in the checkout. The live site is never
//! written. A live document whose pointer the repository removed is a pending
//! deletion: it is reported, never rewritten, and `navigator project sync` asks
//! whether to soft-delete it. A missing storage object is
//! `navigator site document repair`. A live row with no slug is
//! `navigator site document slug`. Under `--ci` the same fixes are reported and
//! nothing is written.
//!
//! External-id checks (an invoice, a completed envelope) are the server's
//! `integrations` list on `GET /app/api/projects/{id}/documents/integrity`.
//! A pointer has no external-id field, so that list is empty.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use model::document_pointers::{DocumentPointer, PointerVersion};
use uuid::Uuid;

use crate::document_deletion::{short_commit, RemovedPointers};
use crate::document_read::{discover_pointers, slug_from_pointer};
use crate::document_sync::{read_manifest, read_pointer, slash_path, write_pointer_atomically};
use crate::remote::{DocumentClient, IntegrityAsset, RevisionSummary, RevisionsResponse};

const REWRITE: &str = "rewrite the drifted pointer";
pub(super) const WRITE_POINTER: &str = "write the missing pointer";
const IGNORED_POINTER: &str = "this Pointer is Git-ignored, so a commit never records it; move the document with `navigator site document reslug` to a path Git tracks";
const NO_LIVE_DOCUMENT: &str = "no live document for this pointer; run `navigator project sync` to upload it or remove the pointer";
const INCONCLUSIVE: &str = "live check inconclusive";
const MOVE_LEGACY_POINTERS: &str = "move the legacy pointers from documents/ to blobs/";

/// The Case Timeline drift gate: every record file in
/// `documents/Case Timeline/` must be exactly the rendering of its Docket
/// Entry row. The records are renderings the store owns — the canonical
/// `case-timeline` skill keeps the docket in Navigator, never a hand-edited
/// memo — so a hand-edited record, and a record whose entry the store no
/// longer carries, are drift; `navigator project sync` repairs the checkout.
pub fn check_timeline_records(dir: &Path, rows: &[serde_json::Value]) -> Result<()> {
    let timeline = crate::projects::docket::timeline_write::plan(dir, rows)?;
    let mut drift: Vec<String> = timeline
        .writes
        .iter()
        .filter(|write| write.stale)
        .map(|write| format!("{} disagrees with its Docket Entry", write.relative))
        .collect();
    drift.extend(
        timeline
            .removals
            .iter()
            .map(|relative| format!("{relative} names no Docket Entry")),
    );
    if drift.is_empty() {
        return Ok(());
    }
    drift.push("run `navigator project sync` to reconcile the records".to_string());
    Err(anyhow!("{}", drift.join("\n")))
}

/// One live-record failure. `location` is the pointer path, or the asset id
/// when the row has no slug.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CheckFailure {
    pub location: String,
    pub message: String,
}

/// One checkout edit the check made, or would make when it is not allowed to
/// write.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CheckFix {
    pub path: String,
    pub action: String,
    /// Digest of the canonical YAML proposed by a Pointer repair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub errors: Vec<CheckFailure>,
    pub fixes: Vec<CheckFix>,
    /// Findings reported in the output that never fail the run — a chain a
    /// later writer extended while the pointer's own revision is intact
    /// (LAW-284). Real drift never lands here.
    pub warnings: Vec<CheckFailure>,
}

impl Outcome {
    /// Hard errors always fail. A fix fails only when the run is not allowed
    /// to write, which is `--ci`.
    #[cfg(test)]
    #[must_use]
    fn rejects(&self, ci: bool) -> bool {
        !self.errors.is_empty() || (ci && !self.fixes.is_empty())
    }
}

enum Local {
    Pointer {
        relative: String,
        absolute: PathBuf,
        pointer: Box<DocumentPointer>,
    },
    Unusable {
        relative: String,
    },
}

impl Local {
    fn relative(&self) -> &str {
        match self {
            Self::Pointer { relative, .. } | Self::Unusable { relative } => relative,
        }
    }
}

/// Read `navigator.yaml` and run the live document check.
///
/// `write` is false under `--ci`: the outcome lists the fixes and the
/// checkout is left alone. `deep` asks the server to re-hash each object.
pub async fn run(dir: &Path, ci: bool, deep: bool) -> Result<Outcome> {
    let (project, host) = read_manifest(dir)?;
    let host = host
        .filter(|host| !host.trim().is_empty())
        .ok_or_else(|| anyhow!("navigator.yaml names no host"))?;
    if !ci {
        let client = DocumentClient::connect(Some(&host), &project).await?;
        return check_with(dir, &client, None, true, deep).await;
    }
    let (base, token) = crate::remote::resolve_ci_document(&host).await?;
    let client = DocumentClient::with_credential(base, token, &project).await?;
    // The CI session lives at most ten minutes; renewal mints a fresh one
    // from this run's OIDC token exactly the way the first mint did.
    let remint: Remint = Box::new(move || {
        let host = host.clone();
        Box::pin(async move {
            crate::remote::resolve_ci_document(&host)
                .await
                .map(|(_, token)| token)
        })
    });
    check_with(dir, &client, Some(&remint), false, deep).await
}

/// Compare only changed pointers, without editing the checkout or narrowing
/// the required full Project gate.
pub(crate) async fn check_since(dir: &Path, reference: &str) -> Result<Outcome> {
    let (project, host) = read_manifest(dir)?;
    let client = DocumentClient::connect(host.as_deref(), &project).await?;
    check_changed_pointers(dir, &client, reference).await
}

async fn check_changed_pointers(
    dir: &Path,
    client: &DocumentClient,
    reference: &str,
) -> Result<Outcome> {
    let base = merge_base(dir, reference, "HEAD")?;
    let changes = pointer_changes(dir, &base, None)?;
    check_pointer_changes(dir, client, changes).await
}

/// The `navigator jj push` document preflight: verify only the Pointers the
/// pushed revision adds, edits, or removes against their live chains. The
/// `gate / gate (pull_request)` check still covers the whole committed tree.
/// The checkout must hold the revision's content.
pub async fn push_preflight(dir: &Path, head: &str) -> Result<Outcome> {
    let (project, host) = read_manifest(dir)?;
    let host = host
        .filter(|host| !host.trim().is_empty())
        .ok_or_else(|| anyhow!("navigator.yaml names no host"))?;
    let client = DocumentClient::connect(Some(&host), &project).await?;
    push_preflight_with(dir, &client, head).await
}

/// [`push_preflight`] with an already authenticated client.
pub async fn push_preflight_with(
    dir: &Path,
    client: &DocumentClient,
    head: &str,
) -> Result<Outcome> {
    let base = merge_base(dir, "refs/remotes/origin/main", head)?;
    let changes = pointer_changes(dir, &base, Some(head))?;
    check_pointer_changes(dir, client, changes).await
}

/// Tracked Pointers one side of a diff adds or edits, and those it removes.
#[derive(Debug, Default)]
struct PointerChanges {
    present: Vec<PathBuf>,
    removed: Vec<PathBuf>,
}

async fn check_pointer_changes(
    dir: &Path,
    client: &DocumentClient,
    changes: PointerChanges,
) -> Result<Outcome> {
    use futures::StreamExt as _;

    let total = changes.present.len() + changes.removed.len();
    eprintln!(
        "documents: checking {total} changed pointers ({} removed)",
        changes.removed.len()
    );
    let reads = changes
        .present
        .iter()
        .map(|relative| (relative, false))
        .chain(changes.removed.iter().map(|relative| (relative, true)));
    let mut checked = futures::stream::iter(reads)
        .map(|(relative, removed)| async move {
            let result = if removed {
                check_one_removed_pointer(dir, client, relative).await
            } else {
                check_one_changed_pointer(dir, client, relative).await
            };
            (relative, result)
        })
        .buffered(REVISION_CONCURRENCY);
    let mut errors = Vec::new();
    let mut verified = 0;
    while let Some((relative, result)) = checked.next().await {
        match result {
            Ok(()) => {
                verified += 1;
                eprintln!("documents: verified {}", relative.display());
            }
            Err(error) if is_session_failure(&error) => return Err(error),
            Err(error) if crate::remote::is_rate_limited(&error) => {
                return Err(error.context(INCONCLUSIVE));
            }
            Err(error) => errors.push(CheckFailure {
                location: relative.display().to_string(),
                message: format!("{error:#}"),
            }),
        }
    }
    eprintln!("documents: verified {verified} of {total} changed pointers");
    Ok(Outcome {
        errors,
        fixes: Vec::new(),
        warnings: Vec::new(),
    })
}

fn merge_base(dir: &Path, reference: &str, head: &str) -> Result<String> {
    use super::lifecycle::git_text;
    let commit = |name: &str| {
        git_text(
            dir,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ],
        )
    };
    let (reference, head) = (commit(reference)?, commit(head)?);
    git_text(dir, &["merge-base", &reference, &head])
}

/// The tracked Pointers that differ between `base` and `head`, or the work
/// tree when `head` is `None`. Untracked files are not part of either side.
fn pointer_changes(dir: &Path, base: &str, head: Option<&str>) -> Result<PointerChanges> {
    use std::os::unix::ffi::OsStrExt as _;

    use super::lifecycle::git;
    let list = |filter: &str| -> Result<Vec<PathBuf>> {
        let filter = format!("--diff-filter={filter}");
        let mut arguments = vec![
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            filter.as_str(),
            base,
        ];
        arguments.extend(head);
        arguments.extend(["--", "blobs"]);
        let output = git(dir, &arguments)?;
        anyhow::ensure!(
            output.status.success(),
            "could not find changed pointers: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| PathBuf::from(std::ffi::OsStr::from_bytes(name)))
            .filter(|path| crate::document_sync::is_pointer_path(path))
            .collect())
    };
    Ok(PointerChanges {
        present: list("d")?,
        removed: list("D")?,
    })
}

async fn check_one_changed_pointer(
    dir: &Path,
    client: &DocumentClient,
    relative: &Path,
) -> Result<()> {
    for prefix in relative
        .ancestors()
        .filter(|path| !path.as_os_str().is_empty())
    {
        let metadata = dir
            .join(prefix)
            .symlink_metadata()
            .with_context(|| format!("could not read {}", relative.display()))?;
        anyhow::ensure!(
            !metadata.is_symlink(),
            "a changed pointer cannot be verified through a symlink"
        );
    }
    let local = read_pointer(&dir.join(relative))?
        .ok_or_else(|| anyhow!("changed path contains no document pointer"))?;
    if local.authority_id.is_none() {
        let slug = slug_from_pointer(dir, relative)?;
        let (_, live) =
            crate::document_read::read_pointer_chain(client, slug, Some(&local)).await?;
        check_pointer_visibility(&local, &live.revisions)?;
    }
    Ok(())
}

/// Refuse a pushed Pointer whose visibility is not the live row's. This sits
/// in the preflight and not in `check_pointer_drift`, so `document get` and
/// `document log` still read a document whose visibility moved.
fn check_pointer_visibility(local: &DocumentPointer, live: &[RevisionSummary]) -> Result<()> {
    let operative = live
        .iter()
        .find(|revision| revision.operative && revision.deleted_at.is_none());
    match operative {
        Some(operative) if operative.visibility != local.visibility => Err(anyhow!(
            "the pointer says visibility `{}` and the live document is `{}`; run `navigator project gate --check` to record the live visibility",
            local.visibility,
            operative.visibility
        )),
        _ => Ok(()),
    }
}

/// A removed Pointer whose live document is still open is the pending
/// deletion the full check reports: `navigator project sync` asks first.
/// A chain already soft-deleted (by `project sync` or `site document
/// retire`) has nothing left to ask, so its removal pushes.
async fn check_one_removed_pointer(
    dir: &Path,
    client: &DocumentClient,
    relative: &Path,
) -> Result<()> {
    let slug = slug_from_pointer(dir, relative)?;
    match client.list_revisions(&slug).await {
        Ok(live)
            if live.kind != "closed_repository"
                && live
                    .revisions
                    .iter()
                    .any(|revision| revision.deleted_at.is_none()) =>
        {
            Err(anyhow!(
                "its pointer was removed; `navigator project sync` asks whether to soft-delete the live document"
            ))
        }
        Ok(_) => Ok(()),
        Err(error) if error.is::<crate::remote::RevisionNotFound>() => Ok(()),
        Err(error) => Err(error),
    }
}

/// Read the live document ledger with the local site session and report every
/// checkout edit a publish preflight would need. This stays read-only while
/// using the same credentials as the local `project gate --check` command.
pub async fn publish_preflight(dir: &Path) -> Result<Outcome> {
    let (project, host) = crate::document_sync::read_manifest(dir)?;
    let host = host
        .filter(|host| !host.trim().is_empty())
        .ok_or_else(|| anyhow!("navigator.yaml names no host"))?;
    let client = DocumentClient::connect(Some(&host), &project).await?;
    publish_preflight_with(dir, &client).await
}

/// Evaluate the same publish preflight with an already authenticated client.
/// Kept separate so isolated repository tests exercise the live-data path
/// without credentials or a deployed Project.
pub async fn publish_preflight_with(dir: &Path, client: &DocumentClient) -> Result<Outcome> {
    check_with(dir, client, None, false, false).await
}

/// Mint a fresh bearer for the same deployment and Project.
pub type Remint =
    Box<dyn Fn() -> futures::future::BoxFuture<'static, Result<String>> + Send + Sync>;

/// How many revision reads the check keeps in flight at once.
const REVISION_CONCURRENCY: usize = 8;

/// How many integrity pages the check keeps in flight at once.
const INTEGRITY_PAGE_CONCURRENCY: usize = 4;

/// Chain reads at or above this count report progress this often.
const CHAIN_PROGRESS_EVERY: usize = 50;

/// One progress line per folded integrity page, when there is more than one.
fn report_integrity_progress(merged: &crate::remote::IntegrityResponse, paged: bool) {
    if !paged {
        return;
    }
    let read = merged.assets.len();
    match merged.total {
        Some(total) => eprintln!("document integrity: read {read} of {total} asset rows"),
        None => eprintln!("document integrity: read {read} asset rows"),
    }
}

/// The CI session's server-side TTL is ten minutes at most (`CI_SESSION_TTL_SECS`
/// in the portal); the runner's OIDC token can only shorten it, and the mint
/// door answers no expiry — the reactive `401` renewal covers that case.
const CI_SESSION_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// Renew the session proactively once the run has held it for this share of
/// its TTL — before it expires, instead of paying a refused-read-plus-remint
/// tax on every expiry.
const SESSION_RENEW_AT: f64 = 0.8;

/// A revision read the deployment refused for want of a live session.
#[derive(Debug)]
struct SessionExpired(String);

impl std::fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionExpired {}

/// Whether a failed read says nothing about the document, only the session.
fn is_session_failure(error: &anyhow::Error) -> bool {
    error.downcast_ref::<SessionExpired>().is_some() || crate::remote::is_session_refused(error)
}

/// The remote reads of one check run — revision chains and integrity pages.
/// A `401` renews the session once through `remint` and retries the read;
/// when there is no `remint`, or the renewed session is refused too, the
/// read fails as an expired session — a `401` never reads as a missing
/// document.
struct LiveSession<'a> {
    initial: &'a DocumentClient,
    remint: Option<&'a Remint>,
    state: std::sync::Mutex<SessionState>,
    renewing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct SessionState {
    /// Bumped by each successful renewal, so reads refused under an older
    /// session reuse the newer one instead of minting again.
    generation: u64,
    renewed: Option<std::sync::Arc<DocumentClient>>,
    /// Set once a renewal fails or a renewed session is refused too.
    exhausted: Option<String>,
    /// Set once a read exhausts its waits on the site's rate limit, so the
    /// reads behind it fail the same way without spending more of the budget.
    rate_limited: Option<crate::remote::RateLimited>,
    /// When the current session was minted, so renewal can fire ahead of
    /// its expiry instead of after a refused read.
    minted_at: Option<tokio::time::Instant>,
}

impl<'a> LiveSession<'a> {
    fn new(initial: &'a DocumentClient, remint: Option<&'a Remint>) -> Self {
        Self {
            initial,
            remint,
            state: std::sync::Mutex::new(SessionState {
                minted_at: Some(tokio::time::Instant::now()),
                ..SessionState::default()
            }),
            renewing: tokio::sync::Mutex::new(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn list_revisions(&self, slug: &str) -> Result<RevisionsResponse> {
        self.renewing_read(|client| {
            let slug = slug.to_string();
            Box::pin(async move { client.list_revisions(&slug).await })
        })
        .await
    }

    /// Every asset row the deployment sees, paged through the renewable
    /// session: a `401` on any page renews the session once and retries
    /// that page, so a long run never loses the job to a session that died
    /// mid-paging. Once the first page names the total, the remaining pages
    /// are read concurrently and folded in order; a page whose `next_offset`
    /// departs from that plan drops the rest and pages on one at a time.
    async fn integrity(&self, deep: bool) -> Result<crate::remote::IntegrityResponse> {
        use futures::StreamExt as _;

        let limit = crate::remote::integrity_page_limit(deep);
        let mut merged = crate::remote::IntegrityResponse {
            assets: Vec::new(),
            total: None,
            next_offset: None,
            integrations: Vec::new(),
            onboarding: None,
        };
        let page = |offset: usize| {
            self.renewing_read(move |client| {
                Box::pin(async move { client.integrity_page(deep, offset, limit).await })
            })
        };
        let mut next = crate::remote::integrity_advance(&mut merged, page(0).await?, 0)?;
        report_integrity_progress(&merged, next.is_some());
        if let (Some(step), Some(total)) = (next, merged.total) {
            let planned = (step..total).step_by(step);
            let mut pages = futures::stream::iter(planned)
                .map(|offset| async move { (offset, page(offset).await) })
                .buffered(INTEGRITY_PAGE_CONCURRENCY);
            while let Some((offset, read)) = pages.next().await {
                if next != Some(offset) {
                    break;
                }
                next = crate::remote::integrity_advance(&mut merged, read?, offset)?;
                report_integrity_progress(&merged, true);
            }
        }
        while let Some(offset) = next {
            next = crate::remote::integrity_advance(&mut merged, page(offset).await?, offset)?;
            report_integrity_progress(&merged, true);
        }
        Ok(merged)
    }

    /// One read against the live session: renew ahead of the session's
    /// expiry, read with the current session, and on a refusal renew once
    /// through the shared mutex and retry the same read; a second refusal
    /// marks the session exhausted — a `401` never reads as a missing
    /// document.
    async fn renewing_read<T>(
        &self,
        read: impl for<'c> Fn(&'c DocumentClient) -> futures::future::BoxFuture<'c, Result<T>>,
    ) -> Result<T> {
        if let Some(limited) = self.state().rate_limited.clone() {
            return Err(limited.into());
        }
        let result = self.read_renewing_once(read).await;
        if let Err(error) = &result {
            if let Some(limited) = error.downcast_ref::<crate::remote::RateLimited>() {
                self.state().rate_limited.get_or_insert(limited.clone());
            }
        }
        result
    }

    async fn read_renewing_once<T>(
        &self,
        read: impl for<'c> Fn(&'c DocumentClient) -> futures::future::BoxFuture<'c, Result<T>>,
    ) -> Result<T> {
        self.renew_ahead_of_expiry().await?;
        let (generation, renewed) = {
            let state = self.state();
            (state.generation, state.renewed.clone())
        };
        let client = renewed.as_deref().unwrap_or(self.initial);
        let refused = match read(client).await {
            Err(error) if crate::remote::is_session_refused(&error) => error,
            other => return other,
        };
        let fresh = match self.renew(generation).await {
            Ok(fresh) => fresh,
            Err(reason) => return Err(self.expired(&format!("{refused:#}; {reason}"))),
        };
        match read(&fresh).await {
            Err(error) if crate::remote::is_session_refused(&error) => {
                let reason = format!("the renewed session was refused too: {error:#}");
                self.state().exhausted.get_or_insert(reason.clone());
                Err(self.expired(&reason))
            }
            other => other,
        }
    }

    /// Renew ahead of the session's expiry once the run has held the current
    /// session for most of its TTL, so a long run re-mints before the session
    /// dies. A no-op without a way to renew (a local login). Serialized
    /// through the same `renewing` mutex as a reactive renewal, so concurrent
    /// reads mint at most once per session window; a failed renewal is the
    /// same terminal exhaustion a refused reactive renewal is.
    async fn renew_ahead_of_expiry(&self) -> Result<()> {
        if self.remint.is_none() {
            return Ok(());
        }
        let (generation, minted_at) = {
            let state = self.state();
            (state.generation, state.minted_at)
        };
        let Some(minted_at) = minted_at else {
            return Ok(());
        };
        if minted_at.elapsed() < CI_SESSION_TTL.mul_f64(SESSION_RENEW_AT) {
            return Ok(());
        }
        match self.renew(generation).await {
            Ok(_) => Ok(()),
            Err(reason) => Err(self.expired(&format!(
                "renewing ahead of the session's expiry failed: {reason}"
            ))),
        }
    }

    /// The session to retry with: a renewal another read already made since
    /// `seen`, or a fresh mint.
    async fn renew(
        &self,
        seen: u64,
    ) -> std::result::Result<std::sync::Arc<DocumentClient>, String> {
        let Some(remint) = self.remint else {
            return Err("run `navigator site login` and re-run the check".to_string());
        };
        let _renewing = self.renewing.lock().await;
        {
            let state = self.state();
            if let Some(reason) = &state.exhausted {
                return Err(reason.clone());
            }
            if state.generation != seen {
                if let Some(renewed) = &state.renewed {
                    return Ok(renewed.clone());
                }
            }
        }
        match remint().await {
            Ok(token) => {
                let fresh = std::sync::Arc::new(self.initial.with_token(token));
                let mut state = self.state();
                state.generation += 1;
                state.renewed = Some(fresh.clone());
                state.minted_at = Some(tokio::time::Instant::now());
                Ok(fresh)
            }
            Err(error) => {
                let reason = format!("renewing it failed: {error:#}");
                self.state().exhausted = Some(reason.clone());
                Err(reason)
            }
        }
    }

    fn expired(&self, reason: &str) -> anyhow::Error {
        let who = if self.remint.is_some() {
            "CI session"
        } else {
            "Navigator session"
        };
        anyhow::Error::new(SessionExpired(format!(
            "{who} expired or is unauthenticated: {reason}"
        )))
    }

    /// Read each slug's revisions with bounded concurrency, answered in the
    /// order of `slugs`.
    /// A large read reports its progress as it goes, so a long check never
    /// looks hung.
    async fn list_each<'s>(
        &self,
        slugs: impl IntoIterator<Item = &'s String>,
    ) -> Vec<(&'s String, Result<RevisionsResponse>)> {
        use futures::StreamExt as _;
        let slugs: Vec<&'s String> = slugs.into_iter().collect();
        let total = slugs.len();
        let mut reads = futures::stream::iter(slugs)
            .map(|slug| async move { (slug, self.list_revisions(slug).await) })
            .buffered(REVISION_CONCURRENCY);
        let mut answered = Vec::with_capacity(total);
        while let Some(read) = reads.next().await {
            answered.push(read);
            let done = answered.len();
            if total >= CHAIN_PROGRESS_EVERY && (done % CHAIN_PROGRESS_EVERY == 0 || done == total)
            {
                eprintln!("documents: read {done} of {total} live chains");
            }
        }
        answered
    }
}

/// Compare `dir` with the live records `client` can see, never renewing the
/// session.
#[cfg(test)]
pub async fn check(
    dir: &Path,
    client: &DocumentClient,
    write: bool,
    deep: bool,
) -> Result<Outcome> {
    check_with(dir, client, None, write, deep).await
}

/// Compare `dir` with the live records `client` can see, renewing the session
/// through `remint` when the deployment refuses it mid-run.
pub async fn check_with(
    dir: &Path,
    client: &DocumentClient,
    remint: Option<&Remint>,
    write: bool,
    deep: bool,
) -> Result<Outcome> {
    let session = LiveSession::new(client, remint);
    let mut fixes = Vec::new();
    let mut warnings = Vec::new();
    if let Some(outcome) = reconcile_legacy_layout(dir, write, &mut fixes)? {
        return Ok(outcome);
    }
    let integrity = session.integrity(deep).await.map_err(inconclusive)?;
    let mut errors = Vec::new();
    let mut locals = index_pointers(dir, &mut errors)?;
    let assets_by_id: BTreeMap<_, _> = integrity
        .assets
        .iter()
        .rev()
        .map(|asset| (asset.asset_id, asset))
        .collect();

    for asset in &integrity.assets {
        for message in row_problems(asset, deep) {
            errors.push(CheckFailure {
                location: location_for(asset, &locals),
                message,
            });
        }
        if let Some(message) = transcript_source_problem(asset, &integrity.assets) {
            errors.push(CheckFailure {
                location: location_for(asset, &locals),
                message,
            });
        }
    }
    // LAW-586: an official onboarding's signed PDF and certificate, once each.
    for message in integrity
        .onboarding
        .iter()
        .flat_map(|evidence| evidence.missing.iter())
    {
        errors.push(CheckFailure {
            location: "onboarding".into(),
            message: message.clone(),
        });
    }
    for finding in &integrity.integrations {
        errors.push(CheckFailure {
            location: finding.asset_id.to_string(),
            message: format!(
                "{}: {}: {}",
                finding.integration, finding.outcome, finding.detail
            ),
        });
    }

    let removed = RemovedPointers::scan(dir);
    let mut claimed: BTreeSet<String> = BTreeSet::new();
    let (resolved, colliding, unread) =
        resolve_live_slugs(&session, &integrity.assets, &locals, &mut errors).await;
    claimed.extend(colliding.iter().cloned());
    if write {
        repair_reslugged_pointers(
            dir,
            &resolved,
            &colliding,
            &assets_by_id,
            deep,
            &mut locals,
            &mut fixes,
        )?;
    }
    let mismatched = report_pointer_path_mismatches(&resolved, &locals, &mut errors, &mut warnings);
    claimed.extend(mismatched.iter().cloned());
    for (slug, live, key) in resolved {
        if colliding.contains(&key) || mismatched.contains(&key) {
            continue;
        }
        reconcile_slug(
            dir,
            &slug,
            key,
            &live,
            &assets_by_id,
            &mut locals,
            write,
            deep,
            &mut errors,
            &mut fixes,
            &mut warnings,
            &mut claimed,
            &removed,
        )?;
    }
    report_unclaimed_pointers(dir, &session, &locals, &claimed, &unread, &mut errors).await;
    warnings.extend(unfiled_attachments(dir, &integrity.assets)?);
    report_git_ignored_pointers(dir, &fixes, &mut errors)?;
    Ok(Outcome {
        errors,
        fixes,
        warnings,
    })
}

/// Saved mail whose attachments the Project does not hold. `mail/` is
/// Git-ignored, so only a lawyer's checkout has any, and `mail parse
/// --no-attachments` leaves them there on purpose: a warning, never a failure.
fn unfiled_attachments(dir: &Path, assets: &[IntegrityAsset]) -> Result<Vec<CheckFailure>> {
    let held = assets.iter().map(|asset| asset.sha256.clone()).collect();
    crate::mail::backfill::unfiled(&dir.join("mail"), &held)?
        .into_iter()
        .map(|message| {
            Ok(CheckFailure {
                location: slash_path(message.path.strip_prefix(dir)?)?,
                message: format!(
                    "{} attachment(s) not filed: {}. Run `navigator mail backfill`",
                    message.attachments.len(),
                    message.attachments.join(", ")
                ),
            })
        })
        .collect()
}

/// A Pointer Git will not commit is an error even when its bytes match the
/// live document. The filesystem walk still sees the file. A checkout whose
/// `.git` entry is not a work tree skips the scan; `git ls-files` there is
/// not a document finding.
fn report_git_ignored_pointers(
    dir: &Path,
    fixes: &[CheckFix],
    errors: &mut Vec<CheckFailure>,
) -> Result<()> {
    if !inside_git_work_tree(dir) {
        return Ok(());
    }
    for path in super::push::ignored_pointer_paths(dir, fixes)? {
        errors.push(CheckFailure {
            location: path,
            message: IGNORED_POINTER.to_string(),
        });
    }
    Ok(())
}

fn inside_git_work_tree(dir: &Path) -> bool {
    super::lifecycle::git(dir, &["rev-parse", "--is-inside-work-tree"])
        .is_ok_and(|output| output.status.success() && output.stdout.starts_with(b"true"))
}

/// Move only a uniquely identified Pointer whose operative revision still matches.
fn repair_reslugged_pointers(
    dir: &Path,
    resolved: &[(String, RevisionsResponse, String)],
    colliding: &BTreeSet<String>,
    assets: &BTreeMap<Uuid, &IntegrityAsset>,
    deep: bool,
    locals: &mut BTreeMap<String, Local>,
    fixes: &mut Vec<CheckFix>,
) -> Result<()> {
    let mut sources = BTreeMap::<Uuid, Vec<String>>::new();
    for (key, local) in &*locals {
        if let Some(pointer) = local_pointer(Some(local)) {
            if pointer.authority_id.is_none() {
                sources
                    .entry(pointer.current_version.asset_id)
                    .or_default()
                    .push(key.clone());
            }
        }
    }
    let live_keys: BTreeSet<_> = resolved.iter().map(|(_, _, key)| key.as_str()).collect();
    for (slug, live, key) in resolved {
        if slug != key || colliding.contains(key) || locals.contains_key(key) {
            continue;
        }
        let Some(head) = live
            .revisions
            .iter()
            .find(|row| row.operative && row.deleted_at.is_none())
        else {
            continue;
        };
        if assets.get(&head.asset_id).is_none_or(|asset| {
            slug_of(asset) != Some(slug.as_str()) || storage_problem(asset, deep).is_some()
        }) {
            continue;
        }
        let Some([source]) = sources.get(&head.asset_id).map(Vec::as_slice) else {
            continue;
        };
        if live_keys.contains(source.as_str()) {
            continue;
        }
        let pointer = local_pointer(locals.get(source)).expect("indexed Pointer");
        if pointer.current_version.sha256 != head.sha256
            || pointer.current_version.size_bytes != head.size_bytes
        {
            continue;
        }
        let Some(relative) = crate::remote::move_reslugged_pointer(dir, source, key)? else {
            continue;
        };
        let absolute = dir.join(&relative);
        let pointer = read_pointer(&absolute)?.context("read the moved Pointer")?;
        locals.remove(source);
        locals.insert(
            key.clone(),
            Local::Pointer {
                relative: relative.clone(),
                absolute,
                pointer: Box::new(pointer),
            },
        );
        fixes.push(CheckFix {
            path: relative,
            action: format!("move the Pointer from {}", pointer_relative(source)),
            pointer_sha256: None,
        });
    }
    Ok(())
}

/// The checked-in path and live slug can move independently. Match the
/// revision identity first so a misplaced pointer is never recreated as
/// a second file or silently overwritten by another chain.
fn report_pointer_path_mismatches(
    resolved: &[(String, RevisionsResponse, String)],
    locals: &BTreeMap<String, Local>,
    errors: &mut Vec<CheckFailure>,
    warnings: &mut Vec<CheckFailure>,
) -> BTreeSet<String> {
    let revision_paths: BTreeMap<_, _> = resolved
        .iter()
        .flat_map(|(slug, live, key)| {
            live.revisions
                .iter()
                .map(move |revision| (revision.asset_id, (slug, key)))
        })
        .collect();
    let mut mismatched = BTreeSet::new();
    for (path, local) in locals {
        let Local::Pointer {
            relative, pointer, ..
        } = local
        else {
            continue;
        };
        let Some((slug, key)) = revision_paths.get(&pointer.current_version.asset_id) else {
            continue;
        };
        if path == *slug {
            continue;
        }
        let message = format!(
            "this pointer names revision {} at live slug `{slug}`; reconcile the pointer path and live slug before removing or rewriting it",
            pointer.current_version.asset_id
        );
        let finding = CheckFailure {
            location: relative.clone(),
            message,
        };
        if path == *key {
            // The filename supplies the extension this slug lacks. Keeping
            // that pointer is safe until the live slug can be reslugged.
            warnings.push(finding);
        } else {
            errors.push(finding);
            mismatched.insert(path.clone());
            if !locals.contains_key(*key) {
                mismatched.insert((*key).clone());
            }
        }
    }
    mismatched
}

async fn report_unclaimed_pointers(
    dir: &Path,
    session: &LiveSession<'_>,
    locals: &BTreeMap<String, Local>,
    claimed: &BTreeSet<String>,
    unread: &BTreeSet<String>,
    errors: &mut Vec<CheckFailure>,
) {
    let unclaimed = locals.iter().filter(|(slug, local)| {
        // A live slug whose revisions could not be read already carries
        // that failure; it is not a missing document.
        if claimed.contains(*slug) || unread.contains(*slug) {
            return false;
        }
        // LAW-82: an Authority-backed pointer never has a live Project row —
        // its bytes are archived under a global Authority, never filed on
        // this Project as a document — so there is no live chain to report
        // missing.
        matches!(local, Local::Pointer { pointer, .. } if pointer.authority_id.is_none())
    });
    let unclaimed: BTreeMap<&String, &Local> = unclaimed.collect();
    for (slug, read) in session.list_each(unclaimed.keys().copied()).await {
        let message = match read {
            Ok(live)
                if live
                    .revisions
                    .iter()
                    .any(|revision| revision.operative && revision.deleted_at.is_none()) =>
            {
                "the live chain is missing from the integrity report".to_string()
            }
            Ok(live)
                if live
                    .revisions
                    .iter()
                    .all(|revision| revision.deleted_at.is_some()) =>
            {
                if let Some(latest) = live.revisions.first() {
                    let code =
                        read_manifest(dir).map_or_else(|_| "<code>".to_string(), |(code, _)| code);
                    format!(
                        "the live chain is soft-deleted. Run `navigator site document restore --project {code} {}` or remove the pointer",
                        latest.asset_id
                    )
                } else {
                    NO_LIVE_DOCUMENT.to_string()
                }
            }
            Err(error) if !error.is::<crate::remote::RevisionNotFound>() => read_failure(&error),
            _ => NO_LIVE_DOCUMENT.to_string(),
        };
        errors.push(CheckFailure {
            location: unclaimed[slug].relative().to_string(),
            message,
        });
    }
}

/// Name a rate limit as an inconclusive check; any other error is unchanged.
fn inconclusive(error: anyhow::Error) -> anyhow::Error {
    if crate::remote::is_rate_limited(&error) {
        error.context(INCONCLUSIVE)
    } else {
        error
    }
}

/// What a chain that could not be read reports. A rate limit says nothing
/// about the document, so it leaves the pointer unchecked rather than wrong.
fn read_failure(error: &anyhow::Error) -> String {
    if crate::remote::is_rate_limited(error) {
        format!("{INCONCLUSIVE}: {error:#}")
    } else {
        format!("{error:#}")
    }
}

fn transcript_source_problem(asset: &IntegrityAsset, assets: &[IntegrityAsset]) -> Option<String> {
    if asset.kind.as_deref() != Some("transcript") {
        return None;
    }
    let source = asset.derived_from.as_ref()?;
    let document_id = source
        .get("document_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let version = source
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| usize::try_from(version).ok());
    let sha256 = source.get("sha256").and_then(serde_json::Value::as_str);
    let (Some(document_id), Some(version), Some(sha256)) = (document_id, version, sha256) else {
        return Some(
            "transcript source linkage is incomplete; re-transcribe from the source document's Pointer".into(),
        );
    };
    let Some(source_asset) = assets
        .iter()
        .find(|candidate| candidate.asset_id == document_id)
    else {
        return Some("transcript source revision is missing from the live matter".into());
    };
    if !source_asset.operative
        || source_asset.version != Some(version)
        || source_asset.sha256 != sha256
    {
        return Some(
            "transcript source revision is stale; re-transcribe from the current source document's Pointer"
                .into(),
        );
    }
    None
}

fn slug_of(asset: &IntegrityAsset) -> Option<&str> {
    asset.slug.as_deref().filter(|slug| !slug.is_empty())
}

fn location_for(asset: &IntegrityAsset, locals: &BTreeMap<String, Local>) -> String {
    match slug_of(asset) {
        Some(slug) => located(locals, slug),
        None => asset.asset_id.to_string(),
    }
}

fn located(locals: &BTreeMap<String, Local>, slug: &str) -> String {
    locals.get(slug).map_or_else(
        || pointer_relative(slug),
        |local| local.relative().to_string(),
    )
}

pub(super) fn pointer_relative(slug: &str) -> String {
    format!("{}/{slug}.yaml", crate::document_sync::POINTER_DIRECTORY)
}

fn filename_extension(filename: &str) -> Option<&str> {
    Path::new(filename)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
}

/// The local pointer key for a live `slug`. A document filed before #786 can
/// carry a `slug` with no extension of its own (LAW-62): the committed
/// pointer must still retain the document extension ahead of its `.yaml`
/// suffix (`Y003`), so this takes the extension from the operative
/// revision's stored `filename` and appends it, unless `slug` already ends
/// with it.
fn local_key(slug: &str, filename: &str) -> String {
    match filename_extension(filename) {
        Some(extension) if !slug.ends_with(&format!(".{extension}")) => {
            format!("{slug}.{extension}")
        }
        _ => slug.to_string(),
    }
}

/// Problems with one row. A missing slug and a bad object are both reported.
/// Size and digest are only meaningful once the object is there.
fn row_problems(asset: &IntegrityAsset, deep: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if slug_of(asset).is_none() {
        problems.push("live row has no slug".to_string());
    }
    if let Some(problem) = storage_problem(asset, deep) {
        problems.push(problem);
    }
    problems
}

fn storage_problem(asset: &IntegrityAsset, deep: bool) -> Option<String> {
    if !asset.exists {
        return Some("storage object missing".to_string());
    }
    if asset.size_bytes != Some(asset.recorded_size) {
        let got = asset
            .size_bytes
            .map_or_else(|| "none".to_string(), |size| size.to_string());
        return Some(format!(
            "stored size {got} does not match the recorded size {}",
            asset.recorded_size
        ));
    }
    if deep && asset.sha256_matches != Some(true) {
        return Some("stored bytes do not hash to the recorded sha256".to_string());
    }
    None
}

fn index_pointers(dir: &Path, errors: &mut Vec<CheckFailure>) -> Result<BTreeMap<String, Local>> {
    let mut locals: BTreeMap<String, Local> = BTreeMap::new();
    for path in discover_pointers(dir)? {
        let slug = slug_from_pointer(dir, &path)?;
        let relative = slash_path(&path)?;
        let absolute = dir.join(&path);
        if let Some(existing) = locals.get_mut(&slug) {
            errors.push(CheckFailure {
                location: relative,
                message: format!("two committed pointers name `{slug}`"),
            });
            *existing = Local::Unusable {
                relative: existing.relative().to_string(),
            };
            continue;
        }
        let read =
            read_pointer(&absolute).and_then(|pointer| pointer.context("pointer file disappeared"));
        let local = match read {
            Ok(pointer) => Local::Pointer {
                relative,
                absolute,
                pointer: Box::new(pointer),
            },
            Err(error) => {
                errors.push(CheckFailure {
                    location: relative.clone(),
                    message: format!("{error:#}"),
                });
                Local::Unusable { relative }
            }
        };
        locals.insert(slug, local);
    }
    Ok(locals)
}

/// The chain the integrity rows of one slug carry, when they are all of it:
/// versions `1..=n` with only the newest operative. The lawyer lens reports the
/// same revision summary there as the revisions door, so a complete chain
/// settles its pointer, drifted or not, without a request of its own. A gap (a
/// soft-deleted revision), a page torn by a concurrent upload, and a server
/// that sends no revision detail go through the revisions door.
fn integrity_chain(slug: &str, rows: &[&IntegrityAsset]) -> Option<(RevisionsResponse, String)> {
    let mut chain: Vec<_> = rows
        .iter()
        .map(|row| {
            let revision = row.revision.as_ref()?;
            (revision.asset_id == row.asset_id
                && revision.sha256 == row.sha256
                && revision.size_bytes == row.recorded_size
                && Some(revision.version) == row.version
                && row.filename.as_ref() == Some(&revision.filename)
                && revision.operative == row.operative
                && revision.deleted_at.is_none())
            .then_some((revision, row.kind.as_deref()))
        })
        .collect::<Option<_>>()?;
    chain.sort_unstable_by_key(|(revision, _)| std::cmp::Reverse(revision.version));
    let complete = chain.iter().enumerate().all(|(index, (revision, _))| {
        revision.version == chain.len() - index && revision.operative == (index == 0)
    });
    let kind = chain.first()?.1?.to_string();
    let live = RevisionsResponse {
        kind,
        revisions: chain
            .into_iter()
            .map(|(revision, _)| revision.clone())
            .collect(),
    };
    let key = pointer_key(slug, &live);
    complete.then_some((live, key))
}

/// Resolve each live slug from integrity or a bounded parallel read, then group by
/// pointer key. A slug whose revisions could not be read is reported in
/// `errors` and named in the third returned set.
///
/// A slug that turns out to share another slug's pointer key (LAW-81 — a
/// bare legacy slug and its extension-carrying twin both resolving to the
/// same `documents/<key>.yaml`) is reported directly in `errors` and named in
/// the second returned set instead of being handed to [`reconcile_slug`]:
/// reconciling both in turn would rewrite the one pointer back and forth,
/// which reads like an ordinary drifted pointer and invites another commit
/// round.
async fn resolve_live_slugs(
    session: &LiveSession<'_>,
    assets: &[IntegrityAsset],
    locals: &BTreeMap<String, Local>,
    errors: &mut Vec<CheckFailure>,
) -> (
    Vec<(String, RevisionsResponse, String)>,
    BTreeSet<String>,
    BTreeSet<String>,
) {
    let mut resolved: Vec<(String, RevisionsResponse, String)> = Vec::new();
    let mut unread: BTreeSet<String> = BTreeSet::new();
    let mut by_slug = BTreeMap::<&str, Vec<&IntegrityAsset>>::new();
    for asset in assets {
        if let Some(slug) = slug_of(asset) {
            by_slug.entry(slug).or_default().push(asset);
        }
    }
    let mut pending = BTreeSet::new();
    for (slug, rows) in by_slug {
        if let Some((live, key)) = integrity_chain(slug, &rows) {
            resolved.push((slug.to_string(), live, key));
        } else {
            pending.insert(slug.to_string());
        }
    }
    if resolved.len() + pending.len() >= 100 {
        eprintln!(
            "documents: read {} of {} live chains from integrity",
            resolved.len(),
            resolved.len() + pending.len()
        );
    }
    for (slug, read) in session.list_each(&pending).await {
        match read {
            Ok(live) => {
                let key = pointer_key(slug, &live);
                resolved.push((slug.clone(), live, key));
            }
            Err(error) => {
                errors.push(CheckFailure {
                    location: located(locals, slug),
                    message: read_failure(&error),
                });
                unread.insert(slug.clone());
            }
        }
    }
    resolved.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut by_key: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (slug, _, key) in &resolved {
        by_key.entry(key.as_str()).or_default().push(slug.as_str());
    }
    let mut colliding: BTreeSet<String> = BTreeSet::new();
    for (key, slugs) in &by_key {
        if slugs.len() < 2 {
            continue;
        }
        colliding.insert((*key).to_string());
        let names = slugs
            .iter()
            .map(|slug| format!("`{slug}`"))
            .collect::<Vec<_>>()
            .join(" and ");
        errors.push(CheckFailure {
            location: located(locals, key),
            message: format!(
                "live chains {names} both resolve to `{}`",
                pointer_relative(key)
            ),
        });
    }
    (resolved, colliding, unread)
}

// A legacy extensionless slug (LAW-62) is keyed in `locals` under the
// pointer's own filename-derived key, not the bare slug, because the pointer
// must retain the document extension (`Y003`).
fn pointer_key(slug: &str, live: &RevisionsResponse) -> String {
    live.revisions
        .iter()
        .find(|revision| revision.operative)
        .map_or_else(
            || slug.to_string(),
            |revision| local_key(slug, &revision.filename),
        )
}

#[allow(clippy::too_many_arguments)]
fn reconcile_slug(
    dir: &Path,
    slug: &str,
    key: String,
    live: &RevisionsResponse,
    assets: &BTreeMap<Uuid, &IntegrityAsset>,
    locals: &mut BTreeMap<String, Local>,
    write: bool,
    deep: bool,
    errors: &mut Vec<CheckFailure>,
    fixes: &mut Vec<CheckFix>,
    warnings: &mut Vec<CheckFailure>,
    claimed: &mut BTreeSet<String>,
    removed: &RemovedPointers,
) -> Result<()> {
    // A pointer the repository removed asks `navigator project sync` to
    // soft-delete the live document. Writing it back would undo that, so it
    // is reported as drift instead, and this check never writes the cloud.
    if locals.get(&key).is_none() && live.kind != "closed_repository" {
        if let Some(commit) = removed.pending_removal(slug) {
            errors.push(CheckFailure {
                location: pointer_relative(&key),
                message: format!(
                    "its pointer was removed in {}; `navigator project sync` asks whether to soft-delete the live document",
                    short_commit(commit)
                ),
            });
            claimed.insert(key);
            return Ok(());
        }
    }
    let mut desired =
        match desired_pointer(local_pointer(locals.get(&key)), &live.kind, &live.revisions) {
            Ok(pointer) => pointer,
            Err(message) => {
                errors.push(CheckFailure {
                    location: located(locals, slug),
                    message,
                });
                return Ok(());
            }
        };
    if !locals.contains_key(&key) {
        desired.folder = assets
            .get(&desired.current_version.asset_id)
            .and_then(|asset| asset.matter_folder.clone())
            .and_then(|folder| crate::document_layout::recorded_folder(&desired.kind, folder));
    }
    let storage_ok = operative_storage_ok(assets, desired.current_version.asset_id, deep, errors);
    match locals.get(&key) {
        Some(Local::Pointer {
            relative,
            absolute,
            pointer,
        }) => {
            if pointer.as_ref() == &desired {
                claimed.insert(key);
                return Ok(());
            }
            // LAW-284: a chain a later writer extended while the pointer's
            // own revision is intact is not drift this run can fix — the
            // remedy is adopting the extension, not rewriting the pointer
            // over it.
            if let Some(message) = chain_extension_warning(pointer, live) {
                let relative = relative.clone();
                warnings.push(CheckFailure {
                    location: relative,
                    message,
                });
                claimed.insert(key);
                return Ok(());
            }
            let relative = relative.clone();
            let absolute = absolute.clone();
            apply_fix(write, &absolute, &relative, REWRITE, &desired, fixes)?;
            claimed.insert(key);
        }
        // The site reads a scan on its own schedule, so its transcript can
        // arrive after the commit under check. It is no drift in that commit.
        None if storage_ok
            && !write
            && assets
                .get(&desired.current_version.asset_id)
                .is_some_and(|asset| {
                    asset.kind.as_deref() == Some("transcript") && asset.derived_from.is_some()
                }) =>
        {
            warnings.push(CheckFailure {
                location: pointer_relative(&key),
                message: "the site filed this transcript after the checkout; run `navigator project sync` to record its pointer".into(),
            });
            claimed.insert(key);
        }
        None if storage_ok => {
            let relative = pointer_relative(&key);
            let absolute = dir.join(&relative);
            apply_fix(write, &absolute, &relative, WRITE_POINTER, &desired, fixes)?;
            claimed.insert(key.clone());
            if write {
                if let Ok(Some(pointer)) = read_pointer(&absolute) {
                    locals.insert(
                        key,
                        Local::Pointer {
                            relative,
                            absolute,
                            pointer: Box::new(pointer),
                        },
                    );
                }
            }
        }
        Some(Local::Unusable { .. }) | None => {}
    }
    Ok(())
}

/// Whether a pointer that disagrees with the live chain names a revision a
/// later writer extended rather than bytes the chain no longer holds
/// (LAW-284): the named revision is still a live member of the chain
/// (present, never soft-deleted) and byte-identical to what the pointer
/// recorded, while the chain's head was created after the pointer's. The
/// revisions door marks only the head `operative` — the caller's lens's
/// newest row — so a superseded member always reads back `operative:
/// false` exactly when this tolerance applies; "still operative" here
/// means a live chain member, not the flag. Any other miss — a revision
/// the chain no longer holds, a soft-deleted one, changed bytes or size,
/// or a head no newer than the pointer — keeps the blocking verdict, so
/// real drift can never pass as an extension.
fn chain_extension_warning(pointer: &DocumentPointer, live: &RevisionsResponse) -> Option<String> {
    let named = live
        .revisions
        .iter()
        .find(|revision| revision.asset_id == pointer.current_version.asset_id)?;
    if named.deleted_at.is_some() {
        return None;
    }
    if named.sha256 != pointer.current_version.sha256
        || named.size_bytes != pointer.current_version.size_bytes
    {
        return None;
    }
    let head = live.revisions.first()?;
    if head.asset_id == named.asset_id || head.deleted_at.is_some() {
        return None;
    }
    let pointer_created =
        chrono::DateTime::parse_from_rfc3339(&pointer.current_version.created_at).ok()?;
    let head_created = chrono::DateTime::parse_from_rfc3339(&head.created_at).ok()?;
    if head_created <= pointer_created {
        return None;
    }
    Some(format!(
        "a later upload extended this slug (revision {}); run `navigator project sync` to adopt it",
        head.version
    ))
}

fn local_pointer(local: Option<&Local>) -> Option<&DocumentPointer> {
    if let Some(Local::Pointer { pointer, .. }) = local {
        Some(pointer.as_ref())
    } else {
        None
    }
}

/// Whether the operative object's storage is healthy. A missing integrity row
/// is its own error, and it blocks creating a pointer for a document the
/// checkout does not already name.
fn operative_storage_ok(
    assets: &BTreeMap<Uuid, &IntegrityAsset>,
    asset_id: Uuid,
    deep: bool,
    errors: &mut Vec<CheckFailure>,
) -> bool {
    if let Some(asset) = assets.get(&asset_id) {
        return storage_problem(asset, deep).is_none();
    }
    errors.push(CheckFailure {
        location: asset_id.to_string(),
        message: "operative revision is absent from the integrity report".to_string(),
    });
    false
}

fn desired_pointer(
    local: Option<&DocumentPointer>,
    kind: &str,
    revisions: &[RevisionSummary],
) -> Result<DocumentPointer, String> {
    let operative = revisions
        .iter()
        .find(|revision| revision.operative)
        .ok_or_else(|| "the live chain has no operative revision".to_string())?;
    if !matches!(operative.visibility.as_str(), "internal" | "client") {
        return Err("the operative revision has no visibility".to_string());
    }
    let previous_version = if operative.version == 1 {
        None
    } else {
        Some(
            revisions
                .iter()
                .find(|revision| revision.version + 1 == operative.version)
                .map(|revision| revision.asset_id)
                .ok_or_else(|| {
                    format!(
                        "the live chain has no revision {} to name as previous_version",
                        operative.version - 1
                    )
                })?,
        )
    };
    // ENG-859: `docusign_envelope_id` and the invoice record keys are, like
    // `authority_id`, facts this offline reconciliation never resolves for
    // itself — it only carries a local value forward when the operative
    // revision it names is unchanged. Live resolution against DocuSign is
    // `project gate --check`'s separate live-check pass (ENG-863).
    let (authority_id, canonical_url, checked_on, docusign_envelope_id, invoice, evidence) =
        match local {
            Some(pointer) if pointer.current_version.asset_id == operative.asset_id => (
                pointer.authority_id,
                pointer.current_version.canonical_url.clone(),
                pointer.current_version.checked_on.clone(),
                pointer.docusign_envelope_id,
                (
                    pointer.stripe_invoice_id.clone(),
                    pointer.source,
                    pointer.external_id.clone(),
                ),
                pointer.evidence.clone(),
            ),
            _ => (None, None, None, None, (None, None, None), None),
        };
    let pointer = DocumentPointer {
        receipt: local
            .filter(|pointer| {
                kind == "receipt" && pointer.current_version.asset_id == operative.asset_id
            })
            .and_then(|pointer| pointer.receipt.clone()),
        checkout_path: None,
        kind: kind.to_string(),
        visibility: operative.visibility.clone(),
        // The live chain has no folder; a committed one is kept (LAW-189).
        folder: local.and_then(|pointer| pointer.folder.clone()),
        current_version: PointerVersion {
            version: operative.version,
            asset_id: operative.asset_id,
            created_at: crate::document_sync::normalize_created_at(&operative.created_at),
            sha256: operative.sha256.clone(),
            size_bytes: operative.size_bytes,
            canonical_url,
            checked_on,
        },
        previous_version,
        authority_id,
        docusign_envelope_id,
        // The retainer an executed engagement records is kept while the
        // committed pointer still names the operative revision.
        retainer: local
            .filter(|pointer| pointer.current_version.asset_id == operative.asset_id)
            .and_then(|pointer| pointer.retainer.clone()),
        stripe_invoice_id: invoice.0,
        source: invoice.1,
        external_id: invoice.2,
        // The live revision's record wins; a block recorded by hand on the
        // committed pointer is kept while it still names this revision and
        // the live row has none.
        signing: operative.signing.or_else(|| {
            local
                .filter(|pointer| pointer.current_version.asset_id == operative.asset_id)
                .and_then(|pointer| pointer.signing)
        }),
        notarization: if operative.notarization.is_empty() {
            local
                .filter(|pointer| pointer.current_version.asset_id == operative.asset_id)
                .map(|pointer| pointer.notarization.clone())
                .unwrap_or_default()
        } else {
            operative.notarization.clone()
        },
        // The committed pointer's exhibit provenance is carried while it
        // still names the operative revision; reconciliation never drops a
        // recorded key.
        evidence,
        // The live inventory carries no service list; the committed one is
        // kept while it still names this revision.
        service: local
            .filter(|pointer| pointer.current_version.asset_id == operative.asset_id)
            .map(|pointer| pointer.service.clone())
            .unwrap_or_default(),
    };
    pointer.validate().map_err(|error| error.to_string())?;
    Ok(pointer)
}

fn apply_fix(
    write: bool,
    absolute: &Path,
    relative: &str,
    action: &str,
    pointer: &DocumentPointer,
    fixes: &mut Vec<CheckFix>,
) -> Result<()> {
    let yaml = pointer.to_yaml()?;
    if write {
        write_pointer_atomically(absolute, &yaml)?;
    }
    fixes.push(CheckFix {
        path: relative.to_string(),
        action: action.to_string(),
        pointer_sha256: Some(model::documents::sha256_hex(yaml.as_bytes())),
    });
    Ok(())
}

/// Move a checkout still on the legacy layout — pointers beside their bytes
/// under `documents/` — to `blobs/` before anything is compared, so a moved
/// pointer is never reported missing. Under `--ci` the checkout is left
/// alone and the one finding is the whole outcome.
fn reconcile_legacy_layout(
    dir: &Path,
    write: bool,
    fixes: &mut Vec<CheckFix>,
) -> Result<Option<Outcome>> {
    let (legacy, guard) = crate::document_sync::legacy_layout(dir)?;
    if legacy.is_empty() && guard.is_none() {
        return Ok(None);
    }
    if !write {
        return Ok(Some(Outcome {
            errors: vec![CheckFailure {
                location: crate::document_sync::DOCUMENT_DIRECTORY.to_string(),
                message: format!(
                    "{} still sit under documents/; run `navigator project gate` locally to move to the blobs/ layout and commit the move",
                    crate::document_sync::describe_legacy_layout(legacy.len(), guard.is_some())
                ),
            }],
            fixes: Vec::new(),
            warnings: Vec::new(),
        }));
    }
    crate::document_sync::migrate_legacy_layout(dir)?;
    fixes.push(CheckFix {
        path: crate::document_sync::POINTER_DIRECTORY.to_string(),
        action: MOVE_LEGACY_POINTERS.to_string(),
        pointer_sha256: None,
    });
    Ok(None)
}

/// The path prefix Google Drive for desktop mounts matter folders under,
/// below `$HOME` (LAW-217).
const CLOUD_STORAGE: &str = "Library/CloudStorage";

/// The `EPERM` explanation for a path under `~/Library/CloudStorage`
/// (LAW-217): macOS privacy controls block that folder for processes
/// without the permission, and `Operation not permitted` alone says nothing
/// about why or what would fix it. `None` for every other error.
#[must_use]
pub fn cloud_storage_permission_note(error: &std::io::Error, path: &Path) -> Option<String> {
    if error.kind() != std::io::ErrorKind::PermissionDenied {
        return None;
    }
    let home = std::env::var("HOME").ok()?;
    let cloud = Path::new(&home).join(CLOUD_STORAGE);
    note_for_block(error, path, &cloud)
}

/// The core of [`cloud_storage_permission_note`], testable without touching
/// `$HOME`: the note when `path` sits under `cloud_storage` and `error` is
/// the permission error macOS gives.
fn note_for_block(error: &std::io::Error, path: &Path, cloud_storage: &Path) -> Option<String> {
    if error.kind() != std::io::ErrorKind::PermissionDenied || !path.starts_with(cloud_storage) {
        return None;
    }
    Some(format!(
        "macOS blocked access to {cloud}: allow the terminal app under Files and Folders or Full \
         Disk Access in System Settings, Privacy & Security, or fetch the file through the Drive \
         API instead",
        cloud = cloud_storage.display(),
    ))
}

/// An `anyhow` error for `path` carrying the [`cloud_storage_permission_note`]
/// when macOS blocked it, the plain context otherwise. Shared by every read
/// the standalone check makes, so one blocked folder explains itself once.
pub fn with_permission_note<T>(result: std::io::Result<T>, path: &Path) -> anyhow::Result<T> {
    result.map_err(|error| io_error_with(error, path, "read"))
}

/// The macOS permission note when the block is the `CloudStorage` one,
/// otherwise `error` under the context `action` plus `path`.
fn io_error_with(error: std::io::Error, path: &Path, action: &str) -> anyhow::Error {
    match cloud_storage_permission_note(&error, path) {
        Some(note) => anyhow!("{}: {note}", path.display()),
        None => anyhow::Error::new(error).context(format!("{action} {}", path.display())),
    }
}

/// The offline document checks over any tree laid out like `documents/`
/// (LAW-217): the same matter-folder, filename, and collision rules a
/// checkout's `documents/` lives under, run read-only over any root — a
/// Google-Drive matter folder included. Nothing is uploaded, renamed, or
/// moved.
///
/// Each failure's `location` is the path below the tree root, so the same
/// tree reports identically wherever it lives.
pub fn check_documents_root(documents: &Path) -> Result<Vec<CheckFailure>> {
    match std::fs::symlink_metadata(documents) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(anyhow!("{} is not a directory", documents.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!("{} does not exist", documents.display()));
        }
        Err(error) => return Err(io_error_with(error, documents, "inspect")),
    }
    let mut errors = Vec::new();
    let mut unknown: Vec<PathBuf> = Vec::new();
    // `slug -> the first path filing as it`, for the collision rule.
    let mut filed: BTreeMap<String, String> = BTreeMap::new();
    // Sorted: which of two same-slug files is reported as the collision
    // finding must not depend on readdir order, and two filesystems holding
    // the same tree must produce the same report (LAW-217).
    for entry in walkdir::WalkDir::new(documents)
        .sort_by_file_name()
        .follow_links(false)
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Err(walk_error(error, documents)),
        };
        let path = entry.path().to_path_buf();
        let relative = path.strip_prefix(documents)?;
        // The Case Timeline records are checked against their Docket
        // Entries by `check_timeline_records`, never as documents.
        if crate::document_layout::is_case_timeline(relative) {
            continue;
        }
        if entry.file_type().is_dir() {
            // A Project lays out its own folders (Waleed, 2026-12-11): any
            // top-level directory is a folder, standard or the Project's own.
            // Only a name that cannot be a folder at all — surrounding
            // spaces, a control character — is one finding, and nothing
            // below it is checked file by file. A dot-directory is Finder and
            // sync-tool litter, like `.DS_Store`, and is never a document.
            if entry.depth() == 1 && !entry.file_name().to_string_lossy().starts_with('.') {
                let name = relative.display().to_string();
                if !crate::document_layout::is_sibling(relative)
                    && relative.to_str() != Some(crate::document_layout::MAIL_DIRECTORY)
                {
                    if let Err(error) = model::document_pointers::Folder::parse(&name) {
                        errors.push(CheckFailure {
                            location: name,
                            message: error.to_string(),
                        });
                        unknown.push(relative.to_path_buf());
                    }
                }
            }
            continue;
        }
        if unknown.iter().any(|folder| relative.starts_with(folder)) {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy();
        // An editor's lock file, the `.DS_Store` a Finder window leaves, and
        // anything below a hidden folder such as `.replaced/` are never
        // documents.
        if model::editor_files::path_has_editor_artifact(relative)
            || super::court_paper::is_packet_file(relative)
        {
            continue;
        }
        let location = slash_path(relative)?;
        // A pointer left under documents/ is the legacy-layout trap
        // `slug_from_pointer` refuses: as bytes it names a document that does
        // not exist. (Authority sidecars are not pointer paths.)
        if crate::document_sync::is_pointer_path(&path) {
            errors.push(CheckFailure {
                location,
                message: format!(
                    "looks like a committed Pointer left under the tree; Pointers live under {}/",
                    crate::document_sync::POINTER_DIRECTORY
                ),
            });
            continue;
        }
        // The invoice folder's filename rule, the same one `project sync`
        // refuses a capture on before anything is uploaded. The message
        // names no path: `location` already does, and keeping the finding
        // root-independent means the same tree reports identically wherever
        // it lives (LAW-217).
        if crate::document_sync::is_invoice_capture(relative)
            && !crate::document_sync::is_invoice_filename(&file_name)
        {
            errors.push(CheckFailure {
                location,
                message: "does not match the invoice filename pattern \
                          `INV-<digits>.<ext>` (e.g. INV-1.pdf)"
                    .to_string(),
            });
            continue;
        }
        // A document's filename follows `YYYY.MM.DD_name.ext` (LAW-196), so
        // the matter folder sorts chronologically and an agent never guesses
        // a name or a date. Names that already carry their own date or
        // convention are exempt: docket ingest's names under `Docket
        // Filings/` (`DKT NNNN - <title>.pdf`, and the older `di-…` form),
        // the `INV-<digits>` invoices the check above, an Authority sidecar
        // (metadata, not a document), Markdown work product (the lawyer's
        // editable source), and a file inside a date-named folder, whose
        // folder already dates it.
        if let Some(message) = document_filename_finding(relative, &path, &file_name) {
            errors.push(CheckFailure { location, message });
            continue;
        }
        // Two files naming one slug cannot both be filed: a Pointer claims
        // the slug, and `project sync` uploads at most one of them.
        let (slug, _) = crate::document_layout::slug_of_bytes(relative);
        let slug = slash_path(&slug)?;
        match filed.get(&slug) {
            Some(first) => errors.push(CheckFailure {
                location,
                message: format!("files as `{slug}`, which `{first}` already files"),
            }),
            None => {
                filed.insert(slug, location);
            }
        }
    }
    Ok(errors)
}

/// The filename finding for a file at `path`, at `relative` below a
/// documents tree: `None` when the name is one of the shipped folder
/// conventions (docket ingest's names under `Docket Filings/`, the
/// `INV-<digits>` invoices, an Authority sidecar, a court filing's
/// `Drafts/`, `Exhibits/`, and `File-Ready/`, whose names `C006` governs),
/// is an editor's lock or temporary file, is Markdown work product, sits in
/// a date-named folder, or already follows the
/// `YYYY.MM.DD_name.ext` convention (C004); the message naming the
/// convention otherwise. Shared by the document walk and the gate's
/// name-only pass.
pub fn document_filename_finding(relative: &Path, path: &Path, file_name: &str) -> Option<String> {
    let is_docket_filing = crate::document_layout::matter_folder_of(relative)
        == Some(model::document_pointers::MatterFolder::DocketFilings);
    let is_in_date_named_folder = relative
        .parent()
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(rules::c004::is_date_named_directory);
    if is_docket_filing
        || super::court_paper::is_named_by_court_paper_rules(relative)
        || model::editor_files::is_editor_artifact(file_name)
        || crate::document_sync::is_invoice_capture(relative)
        || crate::document_sync::is_authority_sidecar_path(path)
        || rules::c004::is_markdown_work_product(file_name)
        || is_in_date_named_folder
        || rules::c004::is_conventional_filename(file_name)
    {
        return None;
    }
    Some(rules::c004::finding_message(file_name))
}

/// The walk error for [`check_documents_root`], naming the folder that
/// stopped the walk.
fn walk_error(error: walkdir::Error, documents: &Path) -> anyhow::Error {
    let path = error.path().unwrap_or(documents).to_path_buf();
    io_error_with(error.into(), &path, "walk")
}

/// Resolve the Project's matter folder in Google Drive for desktop to its
/// path on this machine (LAW-217): a folder named after the Project code in
/// `~/Library/CloudStorage/GoogleDrive-*/My Drive/` or
/// `~/Library/CloudStorage/GoogleDrive-*/Shared drives/<drive>/`, so nobody
/// types the `CloudStorage` path. A folder the Project records by id (LAW-213)
/// is not resolved here yet: offline, the name is the only handle this
/// machine has.
pub fn resolve_drive_local(project: &str) -> Result<PathBuf> {
    let home = std::env::var("HOME")
        .map_err(|_| anyhow!("HOME is not set; cannot look for the Drive for desktop mount"))?;
    resolve_drive_local_in(project, &Path::new(&home).join(CLOUD_STORAGE))
}

/// The testable core of [`resolve_drive_local`]: search one
/// `~/Library/CloudStorage` root.
fn resolve_drive_local_in(project: &str, cloud_storage: &Path) -> Result<PathBuf> {
    let mounts =
        std::fs::read_dir(cloud_storage).and_then(Iterator::collect::<std::io::Result<Vec<_>>>);
    let mounts = match mounts {
        Ok(mounts) => mounts,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!(
                "no Google Drive for desktop mount: {} does not exist",
                cloud_storage.display()
            ));
        }
        Err(error) => return Err(io_error_with(error, cloud_storage, "read")),
    };
    let mut found = Vec::new();
    for mount in mounts {
        if !mount
            .file_name()
            .to_string_lossy()
            .starts_with("GoogleDrive-")
        {
            continue;
        }
        let mount = mount.path();
        for roots in [
            vec![mount.join("My Drive")],
            read_mount_children(&mount.join("Shared drives"))?,
        ] {
            for root in roots {
                let candidate = root.join(project);
                match std::fs::symlink_metadata(&candidate) {
                    Ok(metadata) if metadata.is_dir() => found.push(candidate),
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return with_permission_note(Err(error), &candidate),
                }
            }
        }
    }
    match found.as_slice() {
        [] => Err(anyhow!(
            "no folder named `{project}` was found under any Drive for desktop mount in {}; \
             pass --documents-dir to point the check at the folder itself",
            cloud_storage.display()
        )),
        [only] => Ok(only.clone()),
        many => Err(anyhow!(
            "{} folders named `{project}` exist across the Drive for desktop mounts; \
             pass --documents-dir to choose one",
            many.len()
        )),
    }
}

/// Every child directory of a mount's `Shared drives/`, or none when the
/// mount has no such folder. A read the macOS permission block refuses
/// carries the explanation (LAW-217).
fn read_mount_children(shared_drives: &Path) -> Result<Vec<PathBuf>> {
    match std::fs::read_dir(shared_drives) {
        Ok(drives) => Ok(drives
            .filter_map(std::result::Result::ok)
            .filter(|drive| drive.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|drive| drive.path())
            .collect()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error_with(error, shared_drives, "read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::DocumentClient;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const OTHER_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const BODY: &str = "Synthetic fixture bytes.\n";

    /// A row the way the docket doors return one, with a linked document.
    fn timeline_row() -> serde_json::Value {
        serde_json::json!({
            "id": "0190c2a0-0000-7000-8000-000000000009",
            "entry_number": "4",
            "kind": "hearing",
            "title": "Notice of Hearing",
            "party": "Court",
            "filed_or_served_on": "2026-03-05",
            "scheduled_on": "2026-04-01T16:00:00Z",
            "supersedes": null,
            "document_asset_id": "0190c2a0-0000-7000-8000-000000000001"
        })
    }

    fn timeline_checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "host: h.example.com\nproject: acme\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("documents/Case Timeline")).unwrap();
        dir
    }

    #[test]
    fn the_timeline_gate_accepts_records_that_match_their_docket_entries() {
        let dir = timeline_checkout();
        crate::projects::docket::timeline_write::write_after(dir.path(), "acme", &timeline_row())
            .unwrap();
        check_timeline_records(dir.path(), &[timeline_row()]).unwrap();
    }

    #[test]
    fn the_timeline_gate_refuses_a_hand_edited_record() {
        let dir = timeline_checkout();
        crate::projects::docket::timeline_write::write_after(dir.path(), "acme", &timeline_row())
            .unwrap();
        let record = dir
            .path()
            .join("documents/Case Timeline/DKT 0004 - Notice of Hearing.yaml");
        std::fs::write(&record, "number: '4'\ntitle: Hand-edited\n").unwrap();
        let error = check_timeline_records(dir.path(), &[timeline_row()]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("disagrees with its Docket Entry"),
            "{error}"
        );
        assert!(
            error.to_string().contains("navigator project sync"),
            "{error}"
        );
    }

    /// LAW-401: the folder sync renders the records into is a known folder
    /// to the Documents Check, and its records are not documents.
    #[test]
    fn the_documents_check_accepts_the_case_timeline_sync_writes() {
        let dir = timeline_checkout();
        let documents = dir.path().join("documents");
        matter_tree(&documents);
        crate::projects::docket::timeline_write::write_after(dir.path(), "acme", &timeline_row())
            .unwrap();
        assert!(documents.join("Case Timeline").is_dir());
        let errors = check_documents_root(&documents).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn the_timeline_gate_refuses_a_record_no_entry_names() {
        let dir = timeline_checkout();
        std::fs::create_dir_all(dir.path().join("documents/Case Timeline")).unwrap();
        std::fs::write(
            dir.path()
                .join("documents/Case Timeline/DKT 0009 - Ghost.yaml"),
            "number: '9'\n",
        )
        .unwrap();
        let error = check_timeline_records(dir.path(), &[]).unwrap_err();
        assert!(
            error.to_string().contains("names no Docket Entry"),
            "{error}"
        );
    }

    #[test]
    fn transcript_gate_rejects_a_source_revision_that_is_no_longer_operative() {
        let source_id = Uuid::now_v7();
        let transcript = IntegrityAsset {
            filename: None,
            revision: None,
            asset_id: Uuid::now_v7(),
            slug: Some("transcripts/order.transcript.md".into()),
            kind: Some("transcript".into()),
            sha256: OTHER_SHA.into(),
            derived_from: Some(serde_json::json!({
                "document_id": source_id,
                "version": 1,
                "sha256": SHA,
            })),
            operative: true,
            version: Some(1),
            exists: true,
            size_bytes: Some(100),
            recorded_size: 100,
            sha256_matches: None,
            docket_name_matches: None,
            docket_link: None,
            matter_folder: None,
        };
        let source = IntegrityAsset {
            filename: None,
            revision: None,
            asset_id: source_id,
            slug: Some("pleadings/order.pdf".into()),
            kind: Some("filing".into()),
            sha256: SHA.into(),
            derived_from: None,
            operative: false,
            version: Some(1),
            exists: true,
            size_bytes: Some(200),
            recorded_size: 200,
            sha256_matches: None,
            docket_name_matches: None,
            docket_link: None,
            matter_folder: None,
        };
        let message = transcript_source_problem(&transcript, &[transcript.clone(), source])
            .expect("stale transcript is a gate failure");
        assert!(message.contains("source revision is stale"));
    }

    #[test]
    fn transcript_gate_checks_linkage_and_accepts_the_current_source_revision() {
        let source_id = Uuid::now_v7();
        let transcript = IntegrityAsset {
            filename: None,
            revision: None,
            asset_id: Uuid::now_v7(),
            slug: Some("transcripts/order.transcript.md".into()),
            kind: Some("transcript".into()),
            sha256: OTHER_SHA.into(),
            derived_from: Some(serde_json::json!({
                "document_id": source_id,
                "version": 1,
                "sha256": SHA,
            })),
            operative: true,
            version: Some(1),
            exists: true,
            size_bytes: Some(100),
            recorded_size: 100,
            sha256_matches: None,
            docket_name_matches: None,
            docket_link: None,
            matter_folder: None,
        };
        let source = IntegrityAsset {
            filename: None,
            revision: None,
            asset_id: source_id,
            slug: Some("pleadings/order.pdf".into()),
            kind: Some("filing".into()),
            sha256: SHA.into(),
            derived_from: None,
            operative: true,
            version: Some(1),
            exists: true,
            size_bytes: Some(200),
            recorded_size: 200,
            sha256_matches: None,
            docket_name_matches: None,
            docket_link: None,
            matter_folder: None,
        };
        assert!(transcript_source_problem(&transcript, std::slice::from_ref(&source)).is_none());

        let mut stale_source = source.clone();
        stale_source.version = Some(2);
        assert!(
            transcript_source_problem(&transcript, &[stale_source.clone()])
                .expect("a changed version is stale")
                .contains("source revision is stale")
        );
        stale_source.version = Some(1);
        stale_source.sha256 = OTHER_SHA.into();
        assert!(transcript_source_problem(&transcript, &[stale_source])
            .expect("changed bytes are stale")
            .contains("source revision is stale"));

        let incomplete = IntegrityAsset {
            derived_from: Some(serde_json::json!({"document_id": "not-a-uuid"})),
            ..transcript.clone()
        };
        assert!(transcript_source_problem(&incomplete, &[])
            .expect("invalid linkage is rejected")
            .contains("linkage is incomplete"));
        assert!(transcript_source_problem(&transcript, &[])
            .expect("missing source is rejected")
            .contains("source revision is missing"));

        let ordinary_asset = IntegrityAsset {
            kind: Some("filing".into()),
            ..transcript
        };
        assert!(transcript_source_problem(&ordinary_asset, &[]).is_none());
    }

    fn operative_revision(asset_id: Uuid) -> crate::remote::RevisionSummary {
        crate::remote::RevisionSummary {
            version: 1,
            asset_id,
            created_at: "2026-09-05T12:00:00Z".into(),
            sha256: SHA.into(),
            size_bytes: 18,
            filename: "letter_signed.pdf".into(),
            visibility: "internal".into(),
            operative: true,
            deleted_at: None,
            signing: None,
            notarization: Vec::new(),
        }
    }

    #[test]
    fn desired_pointer_refuses_a_chain_it_cannot_describe() {
        let asset_id = Uuid::now_v7();
        let mut hidden = operative_revision(asset_id);
        hidden.visibility = String::new();
        assert!(desired_pointer(None, "onboarding", &[hidden])
            .unwrap_err()
            .contains("no visibility"));
        let mut orphan = operative_revision(asset_id);
        orphan.version = 3;
        assert!(desired_pointer(None, "onboarding", &[orphan])
            .unwrap_err()
            .contains("no revision 2"));
        let mut superseded = operative_revision(asset_id);
        superseded.operative = false;
        assert!(desired_pointer(None, "onboarding", &[superseded])
            .unwrap_err()
            .contains("no operative revision"));
        let mut second = operative_revision(Uuid::now_v7());
        second.version = 2;
        let mut first = operative_revision(asset_id);
        first.operative = false;
        let pointer = desired_pointer(None, "onboarding", &[first, second]).unwrap();
        assert_eq!(pointer.current_version.version, 2);
    }

    /// The live signing record lands on the pointer; a block recorded by
    /// hand survives while the live row has none and the pointer still
    /// names the operative revision; neither is required.
    #[test]
    fn desired_pointer_carries_the_signing_record() {
        let asset_id = Uuid::now_v7();
        let wet_ink = store::documents::Signing {
            method: store::documents::SigningMethod::WetInk,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
        };
        let docusign = store::documents::Signing {
            method: store::documents::SigningMethod::Docusign,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 5).unwrap(),
        };

        let unsigned =
            desired_pointer(None, "onboarding", &[operative_revision(asset_id)]).unwrap();
        assert_eq!(unsigned.signing, None);

        let mut live = operative_revision(asset_id);
        live.signing = Some(wet_ink);
        let from_live = desired_pointer(None, "onboarding", &[live.clone()]).unwrap();
        assert_eq!(from_live.signing, Some(wet_ink));

        let mut hand_recorded = unsigned.clone();
        hand_recorded.signing = Some(docusign);
        hand_recorded.notarization = vec![store::documents::Notarization {
            method: store::documents::NotarizationMethod::InPerson,
            acknowledged_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
            state: "NV".into(),
            county: "Clark".into(),
            commission_expires: chrono::NaiveDate::from_ymd_opt(2029, 1, 31).unwrap(),
        }];
        let kept = desired_pointer(
            Some(&hand_recorded),
            "onboarding",
            &[operative_revision(asset_id)],
        )
        .unwrap();
        assert_eq!(kept, hand_recorded);
        assert_eq!(
            desired_pointer(Some(&hand_recorded), "onboarding", &[live])
                .unwrap()
                .signing,
            Some(wet_ink)
        );
        let newer = desired_pointer(
            Some(&hand_recorded),
            "onboarding",
            &[operative_revision(Uuid::now_v7())],
        )
        .unwrap();
        assert_eq!(newer.signing, None);
        assert!(newer.notarization.is_empty());

        // The live notarization wins over the committed one.
        let mut notarized = operative_revision(asset_id);
        notarized
            .notarization
            .clone_from(&hand_recorded.notarization);
        let from_live = desired_pointer(None, "onboarding", &[notarized]).unwrap();
        assert_eq!(from_live.notarization, hand_recorded.notarization);

        // A digest that is not SHA-256 cannot be committed, and a receipt
        // pointer without a recorded receipt gains none.
        let mut undigested = operative_revision(asset_id);
        undigested.sha256 = "short".into();
        assert!(desired_pointer(None, "onboarding", &[undigested]).is_err());
        let plain = desired_pointer(Some(&unsigned), "receipt", &[operative_revision(asset_id)]);
        assert!(plain.unwrap().receipt.is_none());
    }

    /// The integrity rows settle a chain whatever order they arrive in, and a
    /// chain with a gap is left to the revisions door.
    #[test]
    fn an_integrity_chain_is_ordered_newest_first_and_needs_every_version() {
        let row = |version: u64, operative: bool| -> IntegrityAsset {
            let asset_id = Uuid::now_v7();
            let mut row = complete_row(asset_id, "a.pdf", "a.pdf");
            row["version"] = serde_json::json!(version);
            row["operative"] = serde_json::json!(operative);
            row["revision"]["version"] = row["version"].clone();
            row["revision"]["operative"] = row["operative"].clone();
            serde_json::from_value(row).unwrap()
        };
        let (first, second, third) = (row(1, false), row(2, false), row(3, true));
        let (chain, _) = integrity_chain("a.pdf", &[&first, &third, &second]).unwrap();
        let versions: Vec<_> = chain.revisions.iter().map(|row| row.version).collect();
        assert_eq!(versions, [3, 2, 1]);
        assert!(integrity_chain("a.pdf", &[&first, &third]).is_none());
    }

    /// A reslug the checkout cannot follow keeps the committed Pointer: the
    /// stored object is missing, another live document still uses the old
    /// slug, or the bytes changed. A file in the way ends the check.
    #[tokio::test]
    async fn a_reslug_the_checkout_cannot_follow_keeps_its_pointer() {
        for case in ["missing object", "old slug live", "other bytes", "occupied"] {
            let (server, project_id, asset_id) = server().await;
            let dir = tempfile::tempdir().unwrap();
            let old = "blobs/old.pdf.yaml";
            write_tree(dir.path(), old, &pointer_yaml(asset_id, SHA));
            gitignore(dir.path());
            let mut moved = asset(asset_id, Some("new.pdf"), case != "missing object", None);
            let mut assets = Vec::new();
            let mut sha = SHA;
            match case {
                "old slug live" => {
                    let other = Uuid::now_v7();
                    assets.push(asset(other, Some("old.pdf"), true, None));
                    mount_revisions(&server, project_id, "old.pdf", other, SHA).await;
                }
                "other bytes" => {
                    sha = OTHER_SHA;
                    moved["sha256"] = serde_json::json!(OTHER_SHA);
                }
                "occupied" => {
                    write_tree(dir.path(), "blobs/new.pdf.yaml/kept", "synthetic");
                }
                _ => {}
            }
            assets.push(moved);
            mount_integrity(&server, project_id, serde_json::json!({ "assets": assets })).await;
            mount_revisions(&server, project_id, "new.pdf", asset_id, sha).await;
            let checked = check(dir.path(), &client(&server, project_id), true, false).await;
            if case == "occupied" {
                let error = checked.unwrap_err();
                assert!(error.to_string().contains("already exists"), "{error:#}");
            } else {
                let outcome = checked.unwrap();
                assert!(
                    !outcome
                        .fixes
                        .iter()
                        .any(|fix| fix.action.starts_with("move")),
                    "{case}: {:?}",
                    outcome.fixes
                );
            }
            assert!(dir.path().join(old).is_file(), "{case}");
        }
    }

    /// A live document whose folder is a file in the checkout cannot be
    /// written, and the check names the folder.
    #[tokio::test]
    async fn a_pointer_folder_that_is_a_file_ends_the_check() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), "blobs/pleadings", "not a folder");
        gitignore(dir.path());
        let slug = "pleadings/summons.pdf";
        let assets = serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, None)] });
        mount_integrity(&server, project_id, assets).await;
        mount_revisions(&server, project_id, slug, asset_id, SHA).await;
        let error = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap_err();
        let folder = dir.path().join("blobs/pleadings");
        assert_eq!(error.to_string(), format!("create {}", folder.display()));
    }

    fn pointer_yaml(asset_id: Uuid, sha: &str) -> String {
        format!(
            "kind: filing\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: {asset_id}\n  created_at: \"2026-09-05T12:00:00Z\"\n  sha256: {sha}\n  \
             size_bytes: 18\n"
        )
    }

    fn write_tree(dir: &Path, relative: &str, bytes: &str) {
        let path = dir.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn gitignore(dir: &Path) {
        write_tree(
            dir,
            ".gitignore",
            crate::projects::repository::ROOT_GITIGNORE,
        );
    }

    async fn server() -> (MockServer, Uuid, Uuid) {
        (MockServer::start().await, Uuid::now_v7(), Uuid::now_v7())
    }

    fn client(server: &MockServer, project_id: Uuid) -> DocumentClient {
        DocumentClient::for_check_tests(server.uri(), project_id)
    }

    async fn mount_integrity(server: &MockServer, project_id: Uuid, body: serde_json::Value) {
        mount_integrity_bearer(server, project_id, "test-token", body).await;
    }

    /// The integrity door answers one request carrying a specific bearer —
    /// pinning the bearer lets a test prove which session ran the read.
    async fn mount_integrity_bearer(
        server: &MockServer,
        project_id: Uuid,
        bearer: &str,
        body: serde_json::Value,
    ) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .and(header("authorization", format!("Bearer {bearer}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(server)
            .await;
    }

    async fn mount_revisions(
        server: &MockServer,
        project_id: Uuid,
        slug: &str,
        asset_id: Uuid,
        sha: &str,
    ) {
        mount_revisions_named(server, project_id, slug, asset_id, sha, "summons.pdf").await;
    }

    async fn mount_revisions_named(
        server: &MockServer,
        project_id: Uuid,
        slug: &str,
        asset_id: Uuid,
        sha: &str,
        filename: &str,
    ) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", slug))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1,
                    "asset_id": asset_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": sha,
                    "size_bytes": 18,
                    "filename": filename,
                    "visibility": "internal",
                    "operative": true
                }]
            })))
            .expect(1)
            .mount(server)
            .await;
    }

    /// The revisions door under the renewed bearer, for the session-renewal
    /// cases — a read that follows a re-mint carries `fresh-token`.
    async fn mount_revisions_fresh(
        server: &MockServer,
        project_id: Uuid,
        slug: &str,
        asset_id: Uuid,
    ) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", slug))
            .and(header("authorization", "Bearer fresh-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1,
                    "asset_id": asset_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": SHA,
                    "size_bytes": 18,
                    "filename": slug.rsplit('/').next().unwrap_or(slug),
                    "visibility": "internal",
                    "operative": true
                }]
            })))
            .mount(server)
            .await;
    }

    fn asset(
        asset_id: Uuid,
        slug: Option<&str>,
        exists: bool,
        sha256_matches: Option<bool>,
    ) -> serde_json::Value {
        let mut value = serde_json::json!({
            "asset_id": asset_id,
            "slug": slug,
            "exists": exists,
            "recorded_size": 18,
        });
        if exists {
            value["size_bytes"] = serde_json::json!(18);
        }
        if let Some(matches) = sha256_matches {
            value["sha256_matches"] = serde_json::json!(matches);
        }
        value
    }

    /// A one-revision row carrying its whole chain, as the lawyer lens reads it.
    fn complete_row(asset_id: Uuid, slug: &str, filename: &str) -> serde_json::Value {
        let mut row = asset(asset_id, Some(slug), true, None);
        row["kind"] = serde_json::json!("filing");
        row["sha256"] = serde_json::json!(SHA);
        row["filename"] = serde_json::json!(filename);
        row["operative"] = serde_json::json!(true);
        row["version"] = serde_json::json!(1);
        row["revision"] = serde_json::json!({
            "asset_id": asset_id, "sha256": SHA, "filename": filename,
            "size_bytes": 18, "version": 1, "operative": true,
            "created_at": "2026-09-05T12:00:00Z", "visibility": "internal"
        });
        row
    }

    #[tokio::test]
    async fn a_generated_transcript_and_unfiled_mail_warn_without_failing_ci() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let (scan, text) = (Uuid::now_v7(), Uuid::now_v7());
        let dir = tempfile::tempdir().unwrap();
        let mut source = asset(scan, Some("Emails/m/2026.01.02_scan.pdf"), true, None);
        source["sha256"] = serde_json::json!(SHA);
        source["operative"] = serde_json::json!(true);
        source["version"] = serde_json::json!(1);
        let slug = "transcripts/2026.01.02_scan.transcript.md";
        let mut transcript = asset(text, Some(slug), true, None);
        transcript["kind"] = serde_json::json!("transcript");
        transcript["derived_from"] =
            serde_json::json!({"document_id": scan, "version": 1, "sha256": SHA});
        let mut assets = vec![transcript];
        assets.push(source);
        mount_integrity(&server, project_id, serde_json::json!({ "assets": assets })).await;
        mount_revisions_named(
            &server,
            project_id,
            slug,
            text,
            SHA,
            "2026.01.02_scan.transcript.md",
        )
        .await;
        mount_revisions_named(
            &server,
            project_id,
            "Emails/m/2026.01.02_scan.pdf",
            scan,
            SHA,
            "2026.01.02_scan.pdf",
        )
        .await;
        std::fs::create_dir(dir.path().join("mail")).unwrap();
        std::fs::write(
            dir.path().join("mail/note.eml"),
            "From: a@example.test\r\nDate: Thu, 09 Oct 2025 00:03:00 +0100\r\n\
             Content-Type: application/pdf; name=\"lease.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"lease.pdf\"\r\n\r\n%PDF-lease\r\n",
        )
        .unwrap();

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        // Only the scan itself still needs its pointer.
        assert_eq!(outcome.fixes.len(), 1, "{:?}", outcome.fixes);
        let locations: Vec<_> = outcome
            .warnings
            .iter()
            .map(|w| w.location.as_str())
            .collect();
        assert_eq!(
            locations,
            [format!("blobs/{slug}.yaml").as_str(), "mail/note.eml"]
        );
        assert!(outcome.warnings[1].message.contains("lease.pdf"));
    }

    #[tokio::test]
    async fn a_deleted_chain_names_restore_or_pointer_removal_in_the_gate() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), "navigator.yaml", "project: synthetic-project\n");
        write_tree(
            dir.path(),
            "blobs/draft.pdf.yaml",
            &pointer_yaml(asset_id, SHA),
        );
        gitignore(dir.path());
        mount_integrity(&server, project_id, serde_json::json!({"assets": []})).await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents/revisions")))
            .and(query_param("slug", "draft.pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1, "asset_id": asset_id, "created_at": "2026-09-05T12:00:00Z",
                    "sha256": SHA, "size_bytes": 18, "filename": "draft.pdf",
                    "visibility": "internal", "operative": true, "deleted_at": "2026-09-06T12:00:00Z"
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        let failure = &outcome.errors[0];
        assert_eq!(failure.location, "blobs/draft.pdf.yaml");
        assert!(failure.message.contains("soft-deleted"), "{failure:?}");
        assert!(
            failure.message.contains(&format!(
                "navigator site document restore --project synthetic-project {asset_id}"
            )),
            "{failure:?}"
        );
        assert!(
            failure.message.contains("remove the pointer"),
            "{failure:?}"
        );
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
    }

    #[tokio::test]
    async fn a_large_matching_inventory_needs_no_per_pointer_reads() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let rows: Vec<_> = (0..700)
            .map(|index| {
                let slug = format!("filings/notice-{index}.pdf");
                let filename = format!("notice-{index}.pdf");
                let asset_id = Uuid::now_v7();
                write_tree(
                    dir.path(),
                    &pointer_relative(&slug),
                    &pointer_yaml(asset_id, SHA),
                );
                complete_row(asset_id, &slug, &filename)
            })
            .collect();
        mount_integrity(&server, project_id, serde_json::json!({ "assets": rows })).await;

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            check(dir.path(), &client(&server, project_id), false, false),
        )
        .await
        .expect("the complete matching inventory should bypass individual revision reads")
        .unwrap();

        assert!(!outcome.rejects(true), "{outcome:?}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    /// The production page budget: `budget` requests, then an empty `429`
    /// that names a 60-second wait, the way the site's limiter answers.
    struct Metered<R> {
        budget: usize,
        served: std::sync::atomic::AtomicUsize,
        inner: R,
    }

    impl<R: wiremock::Respond> wiremock::Respond for Metered<R> {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let served = self
                .served
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if served < self.budget && !request.url.path().ends_with("/integrity") {
                ResponseTemplate::new(404)
            } else if served < self.budget {
                self.inner.respond(request)
            } else {
                ResponseTemplate::new(429).insert_header("retry-after", "60")
            }
        }
    }

    /// ENG-1595: a filing renamed for its Docket Entry keeps the filename it
    /// was uploaded under, and its chain still comes from the integrity pages.
    /// A 1,500-pointer Project stays inside one minute of the CI page budget.
    #[tokio::test]
    async fn a_1500_pointer_docket_passes_inside_the_ci_page_budget() {
        const PAGES_PER_MINUTE: usize = 300;
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let rows: Vec<_> = (0..1500)
            .map(|index| {
                let slug = format!("Docket Filings/DKT {index:04} - Notice.pdf");
                let asset_id = Uuid::now_v7();
                write_tree(
                    dir.path(),
                    &pointer_relative(&slug),
                    &pointer_yaml(asset_id, SHA),
                );
                complete_row(asset_id, &slug, &format!("upload-{index}.pdf"))
            })
            .collect();
        Mock::given(method("GET"))
            .respond_with(Metered {
                budget: PAGES_PER_MINUTE,
                served: std::sync::atomic::AtomicUsize::new(0),
                inner: Paged {
                    rows,
                    limits: std::sync::Arc::default(),
                },
            })
            .mount(&server)
            .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(
            !outcome.rejects(true),
            "{} errors, {} fixes, first: {:?}",
            outcome.errors.len(),
            outcome.fixes.len(),
            outcome.errors.first()
        );
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 30, "one request per 50-row page");
    }

    /// ENG-1595: a `429` on a revision read is waited out and the read
    /// repeated; it never reads as an invisible or missing document.
    #[tokio::test]
    async fn a_rate_limited_revision_read_is_waited_out() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let slug = "pleadings/summons.pdf";
        write_tree(
            dir.path(),
            &pointer_relative(slug),
            &pointer_yaml(asset_id, SHA),
        );
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, None)] }),
        )
        .await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "1"))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        mount_revisions(&server, project_id, slug, asset_id, SHA).await;

        let started = std::time::Instant::now();
        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(true), "{outcome:?}");
        assert!(
            started.elapsed() >= std::time::Duration::from_secs(1),
            "Retry-After is honored"
        );
    }

    /// ENG-1595: when the limit holds, every unread pointer is inconclusive,
    /// never missing, and the reads behind the exhausted one are not sent.
    #[tokio::test]
    async fn a_persistent_rate_limit_is_inconclusive_and_stops_the_reads() {
        const POINTERS: usize = 60;
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let mut rows = Vec::new();
        for index in 0..POINTERS {
            let slug = format!("filings/notice-{index:02}.pdf");
            let asset_id = Uuid::now_v7();
            write_tree(
                dir.path(),
                &pointer_relative(&slug),
                &pointer_yaml(asset_id, SHA),
            );
            // Half are live with no revision detail; half have no live row.
            if index % 2 == 0 {
                rows.push(asset(asset_id, Some(&slug), true, None));
            }
        }
        mount_integrity(&server, project_id, serde_json::json!({ "assets": rows })).await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
            .mount(&server)
            .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert_eq!(outcome.errors.len(), POINTERS, "{:?}", outcome.errors);
        assert!(outcome.rejects(true), "an inconclusive check fails the job");
        for error in &outcome.errors {
            assert!(
                error
                    .message
                    .starts_with("live check inconclusive: rate limited"),
                "{error:?}"
            );
            assert!(!error.message.contains("no live document"), "{error:?}");
            assert!(!error.message.contains("no revision"), "{error:?}");
        }
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        let sent = server.received_requests().await.unwrap().len();
        assert!(
            sent <= 1 + 2 * REVISION_CONCURRENCY * 6,
            "{sent} requests for {POINTERS} pointers"
        );
    }

    /// ENG-1595: the push preflight and the integrity pages fail as rate
    /// limited too, instead of naming a pointer or a document.
    #[tokio::test]
    async fn a_rate_limited_page_or_preflight_fails_as_rate_limited() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let relative = pointer_relative("filings/notice.pdf");
        write_tree(dir.path(), &relative, &pointer_yaml(asset_id, SHA));
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
            .mount(&server)
            .await;
        let client = client(&server, project_id);
        let page = check(dir.path(), &client, false, false).await.unwrap_err();
        let changes = PointerChanges {
            present: vec![PathBuf::from(&relative)],
            removed: Vec::new(),
        };
        let preflight = check_pointer_changes(dir.path(), &client, changes)
            .await
            .unwrap_err();
        for error in [page, preflight] {
            let message = format!("{error:#}");
            assert!(
                message.starts_with("live check inconclusive: rate limited"),
                "{message}"
            );
        }
    }

    #[tokio::test]
    async fn changed_pointer_check_reads_only_the_three_changed_tracked_pointers() {
        use super::super::lifecycle::git_text;

        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        git_text(dir.path(), &["init", "-q"]).unwrap();
        git_text(
            dir.path(),
            &["config", "user.email", "fixture@example.test"],
        )
        .unwrap();
        git_text(dir.path(), &["config", "user.name", "Synthetic fixture"]).unwrap();
        for index in 0..4 {
            let slug = format!("filings/notice-{index}.pdf");
            write_tree(
                dir.path(),
                &pointer_relative(&slug),
                &pointer_yaml(Uuid::now_v7(), SHA),
            );
        }
        git_text(dir.path(), &["add", "blobs"]).unwrap();
        git_text(
            dir.path(),
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Synthetic base",
            ],
        )
        .unwrap();

        for index in 0..3 {
            let slug = format!("filings/notice-{index}.pdf");
            let asset_id = Uuid::now_v7();
            write_tree(
                dir.path(),
                &pointer_relative(&slug),
                &pointer_yaml(asset_id, SHA),
            );
            mount_revisions(
                &server,
                project_id,
                &slug,
                asset_id,
                if index == 1 { OTHER_SHA } else { SHA },
            )
            .await;
        }
        write_tree(
            dir.path(),
            &pointer_relative("filings/untracked.pdf"),
            &pointer_yaml(Uuid::now_v7(), SHA),
        );

        let outcome = check_changed_pointers(dir.path(), &client(&server, project_id), "HEAD")
            .await
            .unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        assert_eq!(
            outcome.errors[0].location,
            "blobs/filings/notice-1.pdf.yaml"
        );
        assert!(
            outcome.errors[0].message.contains("sha256 mismatch"),
            "{outcome:?}"
        );
        assert!(outcome.fixes.is_empty());
    }

    /// ENG-1563: the `navigator jj push` preflight reads only the Pointers
    /// the pushed revision adds, edits, or removes against fetched main —
    /// never the integrity inventory or an untouched Pointer — and still
    /// refuses an edit that names a revision the live document lacks.
    #[tokio::test]
    async fn the_push_preflight_reads_only_the_pointers_the_revision_touches() {
        use super::super::lifecycle::git_text;

        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut full = vec![
                "-c",
                "user.name=Synthetic fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
            ];
            full.extend(args);
            git_text(dir.path(), &full).unwrap()
        };
        git(&["init", "-q"]);
        let removed_id = Uuid::now_v7();
        write_tree(
            dir.path(),
            &pointer_relative("filings/untouched.pdf"),
            &pointer_yaml(Uuid::now_v7(), SHA),
        );
        write_tree(
            dir.path(),
            &pointer_relative("filings/edited.pdf"),
            &pointer_yaml(Uuid::now_v7(), SHA),
        );
        write_tree(
            dir.path(),
            &pointer_relative("filings/removed.pdf"),
            &pointer_yaml(removed_id, SHA),
        );
        git(&["add", "blobs"]);
        git(&["commit", "-qm", "Synthetic base"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);

        let added_id = Uuid::now_v7();
        let edited_id = Uuid::now_v7();
        write_tree(
            dir.path(),
            &pointer_relative("filings/added.pdf"),
            &pointer_yaml(added_id, SHA),
        );
        write_tree(
            dir.path(),
            &pointer_relative("filings/edited.pdf"),
            &pointer_yaml(edited_id, SHA),
        );
        std::fs::remove_file(dir.path().join(pointer_relative("filings/removed.pdf"))).unwrap();
        git(&["add", "-A", "blobs"]);
        git(&["commit", "-qm", "Synthetic change"]);
        let head = git(&["rev-parse", "HEAD"]);
        mount_revisions(&server, project_id, "filings/added.pdf", added_id, SHA).await;
        mount_revisions(
            &server,
            project_id,
            "filings/edited.pdf",
            edited_id,
            OTHER_SHA,
        )
        .await;
        mount_revisions(&server, project_id, "filings/removed.pdf", removed_id, SHA).await;

        let outcome = push_preflight_with(dir.path(), &client(&server, project_id), &head)
            .await
            .unwrap();

        let paths: BTreeSet<_> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.to_string())
            .collect();
        assert_eq!(paths.len(), 3, "{paths:?}");
        assert!(
            paths
                .iter()
                .all(|path| !path.contains("integrity") && !path.contains("untouched")),
            "{paths:?}"
        );
        let errors: BTreeMap<_, _> = outcome
            .errors
            .iter()
            .map(|error| (error.location.as_str(), error.message.as_str()))
            .collect();
        assert_eq!(errors.len(), 2, "{outcome:?}");
        assert!(errors["blobs/filings/edited.pdf.yaml"].contains("sha256 mismatch"));
        assert!(errors["blobs/filings/removed.pdf.yaml"].contains("its pointer was removed"));
        assert!(outcome.fixes.is_empty());
    }

    /// Sharing a court copy moves the live row to `client`. A pointer still
    /// saying `internal` is refused here, before the merge gate would.
    #[tokio::test]
    async fn the_push_preflight_refuses_a_pointer_behind_the_live_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let relative = pointer_relative("filings/order.pdf");
        let mut messages = Vec::new();
        for visibility in ["client", "internal"] {
            let (server, project_id, asset_id) = server().await;
            mount_revisions(&server, project_id, "filings/order.pdf", asset_id, SHA).await;
            write_tree(
                dir.path(),
                &relative,
                &pointer_yaml(asset_id, SHA)
                    .replace("visibility: internal", &format!("visibility: {visibility}")),
            );
            let changes = PointerChanges {
                present: vec![PathBuf::from(&relative)],
                removed: Vec::new(),
            };
            let outcome = check_pointer_changes(dir.path(), &client(&server, project_id), changes)
                .await
                .unwrap();
            messages.push(
                outcome
                    .errors
                    .into_iter()
                    .map(|error| error.message)
                    .collect::<Vec<_>>(),
            );
        }
        let [differing, matching] = messages.try_into().unwrap();
        assert_eq!(differing.len(), 1, "{differing:?}");
        assert!(differing[0].contains("visibility"), "{differing:?}");
        assert!(
            differing[0].contains("navigator project gate --check"),
            "{differing:?}"
        );
        assert!(matching.is_empty(), "{matching:?}");
    }

    /// A page whose `next_offset` departs from the planned concurrent reads
    /// drops the plan and pages on one at a time, with no row lost or
    /// repeated.
    #[tokio::test]
    async fn uneven_integrity_pages_fall_back_to_sequential_paging() {
        struct Uneven(Vec<serde_json::Value>);
        impl wiremock::Respond for Uneven {
            fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
                let query: BTreeMap<_, _> = request.url.query_pairs().into_owned().collect();
                let offset: usize = query["offset"].parse().unwrap();
                let end = (offset + if offset == 2 { 1 } else { 2 }).min(self.0.len());
                let mut body = serde_json::json!({
                    "assets": self.0[offset..end],
                    "total": self.0.len(),
                });
                if end < self.0.len() {
                    body["next_offset"] = serde_json::json!(end);
                }
                ResponseTemplate::new(200).set_body_json(body)
            }
        }
        let (server, project_id, _) = server().await;
        let ids: Vec<_> = (0..5).map(|_| Uuid::now_v7()).collect();
        let rows = ids
            .iter()
            .enumerate()
            .map(|(index, id)| asset(*id, Some(&format!("d/{index}.pdf")), true, None))
            .collect();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(Uneven(rows))
            .mount(&server)
            .await;
        let client = client(&server, project_id);

        let integrity = LiveSession::new(&client, None)
            .integrity(false)
            .await
            .unwrap();

        assert_eq!(
            integrity
                .assets
                .iter()
                .map(|asset| asset.asset_id)
                .collect::<Vec<_>>(),
            ids
        );
    }

    /// A complete chain in the integrity rows settles its pointer with no
    /// second request, drift included; an incomplete one is read on its own.
    #[tokio::test]
    async fn a_complete_integrity_chain_settles_its_pointer_without_a_revision_read() {
        let slug = "pleadings/summons.pdf";
        for (case, settled, fixed) in [
            ("match", true, false),
            ("filename", true, false),
            ("asset_id", true, true),
            ("sha256", true, true),
            ("size_bytes", true, true),
            ("visibility", true, true),
            ("missing filename", false, false),
            ("legacy response", false, false),
            ("incomplete chain", false, false),
        ] {
            let (server, project_id, asset_id) = server().await;
            let dir = tempfile::tempdir().unwrap();
            write_tree(
                dir.path(),
                "blobs/pleadings/summons.pdf.yaml",
                &pointer_yaml(asset_id, SHA),
            );
            gitignore(dir.path());
            let mut row = complete_row(asset_id, slug, "summons.pdf");
            match case {
                "filename" => {
                    row["filename"] = serde_json::json!("other.pdf");
                    row["revision"]["filename"] = row["filename"].clone();
                }
                "asset_id" => {
                    row["asset_id"] = serde_json::json!(Uuid::now_v7());
                    row["revision"]["asset_id"] = row["asset_id"].clone();
                }
                "sha256" => {
                    row["sha256"] = serde_json::json!(OTHER_SHA);
                    row["revision"]["sha256"] = row["sha256"].clone();
                }
                "size_bytes" => {
                    row["recorded_size"] = serde_json::json!(19);
                    row["size_bytes"] = row["recorded_size"].clone();
                    row["revision"]["size_bytes"] = row["recorded_size"].clone();
                }
                "visibility" => row["revision"]["visibility"] = serde_json::json!("client"),
                "missing filename" => {
                    row.as_object_mut().unwrap().remove("filename");
                }
                "legacy response" => {
                    row.as_object_mut().unwrap().remove("filename");
                    row.as_object_mut().unwrap().remove("revision");
                }
                "incomplete chain" => {
                    row["version"] = serde_json::json!(2);
                    row["revision"]["version"] = row["version"].clone();
                }
                _ => {}
            }
            mount_integrity(&server, project_id, serde_json::json!({ "assets": [row] })).await;
            if !settled {
                mount_revisions(&server, project_id, slug, asset_id, SHA).await;
            }

            let outcome = check(dir.path(), &client(&server, project_id), false, false)
                .await
                .unwrap();

            assert!(outcome.errors.is_empty(), "{case}: {:?}", outcome.errors);
            let rewrites = outcome.fixes.iter().any(|fix| fix.action == REWRITE);
            assert_eq!(rewrites, fixed, "{case}: {:?}", outcome.fixes);
            let requests = server.received_requests().await.unwrap().len();
            assert_eq!(requests, if settled { 1 } else { 2 }, "{case}");
        }
    }

    #[tokio::test]
    async fn a_missing_object_fails_when_the_pointer_matches_the_row() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        let yaml = pointer_yaml(asset_id, SHA);
        write_tree(dir.path(), relative, &yaml);
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), false, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.errors.iter().any(|error| {
            error.location == relative && error.message.contains("storage object missing")
        }));
        assert!(outcome.fixes.is_empty());
        assert!(outcome.rejects(false));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(relative)).unwrap(),
            yaml
        );
    }

    #[tokio::test]
    async fn a_live_mail_document_reports_its_pointer_path_without_writing_it() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let repository = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(repository.success());
        write_tree(
            dir.path(),
            "mail/private.eml",
            "Synthetic private message.\n",
        );
        let root_mail_ignored = std::process::Command::new("git")
            .args(["check-ignore", "--quiet", "mail/private.eml"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(root_mail_ignored.success(), "root mail/ remains private");
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("mail/message/file.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "mail/message/file.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(
            outcome.fixes,
            vec![CheckFix {
                path: "blobs/mail/message/file.pdf.yaml".to_string(),
                action: WRITE_POINTER.to_string(),
                pointer_sha256: outcome
                    .fixes
                    .first()
                    .and_then(|fix| fix.pointer_sha256.clone()),
            }]
        );
        let fix = &outcome.fixes[0];
        assert_eq!(fix.pointer_sha256.as_ref().map(String::len), Some(64));
        assert!(outcome.rejects(true));
        assert!(!dir.path().join("blobs").exists());
        let ignored = std::process::Command::new("git")
            .args([
                "check-ignore",
                "--quiet",
                "blobs/mail/message/file.pdf.yaml",
            ])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(
            !ignored.success(),
            "a Pointer below blobs/ must be stageable"
        );
    }

    #[tokio::test]
    async fn a_pointer_under_a_gitignored_folder_is_an_error() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let repository = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(repository.success());
        let slug = "Emails/notice.root.local/2026.01.02_notice.eml";
        let relative = format!("blobs/{slug}.yaml");
        write_tree(dir.path(), &relative, &pointer_yaml(asset_id, SHA));
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, Some(true))] }),
        )
        .await;
        mount_revisions_named(
            &server,
            project_id,
            slug,
            asset_id,
            SHA,
            "2026.01.02_notice.eml",
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(
            outcome
                .errors
                .iter()
                .any(|error| { error.location == relative && error.message == IGNORED_POINTER }),
            "{:?}",
            outcome.errors
        );
        assert!(outcome.rejects(false));
    }

    #[tokio::test]
    async fn a_clean_isolated_version_bump_passes_against_live_document_metadata() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        write_tree(
            dir.path(),
            "Cargo.toml",
            "[workspace.package]\nversion = \"26.11.20\"\n",
        );
        write_tree(
            dir.path(),
            "blobs/mail/message/file.pdf.yaml",
            &pointer_yaml(asset_id, SHA),
        );
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.test"])
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        git(&["add", "-A"]);
        git(&["commit", "--quiet", "-m", "isolated version bump"]);
        let tracked = std::process::Command::new("git")
            .args([
                "ls-files",
                "--error-unmatch",
                "blobs/mail/message/file.pdf.yaml",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(tracked.status.success(), "the mail Pointer must be tracked");
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("mail/message/file.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "mail/message/file.pdf", asset_id, SHA).await;

        let outcome = publish_preflight_with(dir.path(), &client(&server, project_id))
            .await
            .unwrap();

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(status.status.success());
        assert!(status.stdout.is_empty(), "{:?}", status.stdout);
    }

    /// ENG-862: a pointer the lawyer removed is a pending deletion. The check
    /// reports it as drift and does not write the pointer back; a document
    /// that never had a pointer still gets one.
    #[tokio::test]
    async fn a_removed_pointer_is_reported_as_a_pending_deletion_and_not_rewritten() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, SHA));
        git(&["add", "blobs"]);
        git(&["commit", "--quiet", "-m", "file"]);
        git(&["rm", "--quiet", relative]);
        git(&["commit", "--quiet", "-m", "remove"]);
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.rejects(false));
        assert!(
            outcome.errors.iter().any(|error| error.location == relative
                && error.message.contains("its pointer was removed in")),
            "{:?}",
            outcome.errors
        );
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        assert!(!dir.path().join(relative).exists());
    }

    #[tokio::test]
    async fn a_local_check_writes_the_missing_pointer_and_gitignore() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(false), "{outcome:?}");
        let pointer = DocumentPointer::from_yaml(
            &std::fs::read_to_string(dir.path().join("blobs/pleadings/summons.pdf.yaml")).unwrap(),
        )
        .unwrap();
        assert_eq!(pointer.current_version.asset_id, asset_id);
        assert_eq!(pointer.current_version.sha256, SHA);
    }

    #[tokio::test]
    async fn a_matching_live_reslug_moves_the_pointer_locally() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let old = "blobs/old.pdf.yaml";
        let new = "blobs/new.pdf.yaml";
        write_tree(dir.path(), old, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "assets": [asset(asset_id, Some("new.pdf"), true, None)]
            })))
            .expect(2)
            .mount(&server)
            .await;
        let revision = revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, true);
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", "new.pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing", "revisions": [revision]
            })))
            .expect(2)
            .mount(&server)
            .await;

        let client = client(&server, project_id);
        let ci = check(dir.path(), &client, false, false).await.unwrap();
        assert!(ci.rejects(true));
        assert!(dir.path().join(old).is_file());

        let local = check(dir.path(), &client, true, false).await.unwrap();
        assert!(!local.rejects(false), "{local:?}");
        assert!(!dir.path().join(old).exists());
        assert!(dir.path().join(new).is_file());
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    async fn a_soft_deleted_chain_keeps_its_pointer_for_review() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let slug = "pleadings/summons.pdf";
        let relative = pointer_relative(slug);
        write_tree(dir.path(), &relative, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        mount_integrity(&server, project_id, serde_json::json!({"assets": []})).await;
        let mut revision = revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, false);
        revision["deleted_at"] = serde_json::json!("2026-12-21T12:00:00Z");
        mount_revisions_chain(&server, project_id, slug, vec![revision]).await;
        let local = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();
        assert!(local
            .errors
            .iter()
            .any(|error| error.message.contains("the live chain is soft-deleted")));
        assert!(dir.path().join(relative).is_file());
    }

    #[tokio::test]
    async fn auto_fix_rewrites_a_drifted_pointer() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, OTHER_SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(
            outcome.fixes,
            vec![CheckFix {
                path: relative.to_string(),
                action: REWRITE.to_string(),
                pointer_sha256: outcome
                    .fixes
                    .first()
                    .and_then(|fix| fix.pointer_sha256.clone()),
            }]
        );
        let pointer = DocumentPointer::from_yaml(
            &std::fs::read_to_string(dir.path().join(relative)).unwrap(),
        )
        .unwrap();
        let written = std::fs::read(dir.path().join(relative)).unwrap();
        assert_eq!(
            outcome.fixes[0].pointer_sha256.as_deref(),
            Some(model::documents::sha256_hex(&written).as_str())
        );
        assert_eq!(pointer.current_version.sha256, SHA);
        assert!(!outcome.rejects(false));
    }

    #[tokio::test]
    async fn ci_reports_a_drifted_pointer_and_does_not_write_it() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        let original = pointer_yaml(asset_id, OTHER_SHA);
        write_tree(dir.path(), relative, &original);
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.rejects(true));
        assert!(outcome.fixes.iter().any(|fix| fix.action == REWRITE));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(relative)).unwrap(),
            original
        );
    }

    /// One row of a revisions chain the way the door reports it: newest
    /// first, `operative` on the caller's lens's newest row only, and
    /// `deleted_at` set once the chain has been soft-deleted.
    fn revision_json(
        asset_id: Uuid,
        version: usize,
        created_at: &str,
        sha: &str,
        operative: bool,
    ) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "asset_id": asset_id,
            "created_at": created_at,
            "sha256": sha,
            "size_bytes": 18,
            "filename": "summons.pdf",
            "visibility": "internal",
            "operative": operative
        })
    }

    async fn mount_revisions_chain(
        server: &MockServer,
        project_id: Uuid,
        slug: &str,
        revisions: Vec<serde_json::Value>,
    ) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", slug))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing",
                "revisions": revisions
            })))
            .expect(1)
            .mount(server)
            .await;
    }

    /// ENG-1587: once `project sync` or `site document retire` soft-deletes
    /// the chain, removing its Pointer pushes; a still-live chain is refused.
    #[tokio::test]
    async fn a_removed_pointer_pushes_once_its_chain_is_soft_deleted() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let revision = |deleted_at: Option<&str>| {
            let mut row = serde_json::json!({
                "version": 1, "asset_id": asset_id, "created_at": "2026-09-05T12:00:00Z",
                "sha256": SHA, "size_bytes": 18, "filename": "summons.pdf",
                "visibility": "internal", "operative": true
            });
            if let Some(at) = deleted_at {
                row["deleted_at"] = serde_json::json!(at);
            }
            row
        };
        mount_revisions_chain(
            &server,
            project_id,
            "filings/retired.pdf",
            vec![revision(Some("2026-12-21T12:00:00Z"))],
        )
        .await;
        mount_revisions_chain(
            &server,
            project_id,
            "filings/live.pdf",
            vec![revision(None)],
        )
        .await;
        let client = client(&server, project_id);

        check_one_removed_pointer(
            dir.path(),
            &client,
            Path::new(&pointer_relative("filings/retired.pdf")),
        )
        .await
        .unwrap();
        let refused = check_one_removed_pointer(
            dir.path(),
            &client,
            Path::new(&pointer_relative("filings/live.pdf")),
        )
        .await
        .unwrap_err();
        assert!(
            refused.to_string().contains("its pointer was removed"),
            "{refused:#}"
        );
    }

    /// A removed Pointer that never had a live chain pushes; a chain the site
    /// refuses to show stops the push with the site's own refusal.
    #[tokio::test]
    async fn a_removed_pointer_without_a_chain_pushes_and_a_refused_read_does_not() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let client = client(&server, project_id);
        let removed = pointer_relative("filings/never-filed.pdf");
        let absent = Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(404))
            .mount_as_scoped(&server)
            .await;
        check_one_removed_pointer(dir.path(), &client, Path::new(&removed))
            .await
            .unwrap();
        drop(absent);
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
            .mount(&server)
            .await;
        let refused = check_one_removed_pointer(dir.path(), &client, Path::new(&removed))
            .await
            .unwrap_err();
        assert!(format!("{refused:#}").contains("403"), "{refused:#}");
    }

    /// LAW-284: a pointer whose own revision is intact but superseded by a
    /// later writer's upload is advice, not drift — reported as a warning,
    /// never blocking cd, and the pointer is left exactly as committed.
    #[tokio::test]
    async fn a_chain_extension_warns_and_does_not_block_ci() {
        let (server, project_id, asset_id) = server().await;
        let head_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        let committed = pointer_yaml(asset_id, SHA);
        write_tree(dir.path(), relative, &committed);
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [
                asset(asset_id, Some("pleadings/summons.pdf"), true, None),
                asset(head_id, Some("pleadings/summons.pdf"), true, None),
            ]}),
        )
        .await;
        mount_revisions_chain(
            &server,
            project_id,
            "pleadings/summons.pdf",
            vec![
                revision_json(head_id, 2, "2026-09-06T12:00:00Z", OTHER_SHA, true),
                revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, false),
            ],
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(true), "{outcome:?}");
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        assert_eq!(outcome.warnings.len(), 1, "{outcome:?}");
        assert_eq!(outcome.warnings[0].location, relative);
        assert!(
            outcome.warnings[0]
                .message
                .contains("a later upload extended this slug"),
            "{:?}",
            outcome.warnings
        );
        assert!(
            outcome.warnings[0]
                .message
                .contains("navigator project sync"),
            "{:?}",
            outcome.warnings
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(relative)).unwrap(),
            committed,
            "the check never rewrites an extended chain's pointer"
        );
    }

    /// LAW-284: a pointer naming a revision the live chain no longer holds
    /// is real drift — the tolerance never rescues it.
    #[tokio::test]
    async fn a_pointer_whose_revision_the_chain_no_longer_holds_still_rejects() {
        let (server, project_id, asset_id) = server().await;
        let ghost_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(ghost_id, SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.rejects(true), "{outcome:?}");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(outcome.fixes.iter().any(|fix| fix.action == REWRITE));
    }

    /// LAW-284: a superseded pointer whose bytes no longer match the named
    /// revision is real drift — digest mismatch keeps failing cd.
    #[tokio::test]
    async fn a_superseded_pointer_with_mismatched_digest_still_rejects() {
        let (server, project_id, asset_id) = server().await;
        let head_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, OTHER_SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [
                asset(asset_id, Some("pleadings/summons.pdf"), true, None),
                asset(head_id, Some("pleadings/summons.pdf"), true, None),
            ]}),
        )
        .await;
        mount_revisions_chain(
            &server,
            project_id,
            "pleadings/summons.pdf",
            vec![
                revision_json(head_id, 2, "2026-09-06T12:00:00Z", SHA, true),
                revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, false),
            ],
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.rejects(true), "{outcome:?}");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(outcome.fixes.iter().any(|fix| fix.action == REWRITE));
    }

    /// LAW-284: a pointer whose named revision the chain has soft-deleted
    /// is real drift — soft-deletion keeps failing cd.
    #[tokio::test]
    async fn a_pointer_to_a_soft_deleted_revision_still_rejects() {
        let (server, project_id, asset_id) = server().await;
        let head_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [
                asset(asset_id, Some("pleadings/summons.pdf"), true, None),
                asset(head_id, Some("pleadings/summons.pdf"), true, None),
            ]}),
        )
        .await;
        let mut named = revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, false);
        named["deleted_at"] = serde_json::json!("2026-09-07T00:00:00Z");
        mount_revisions_chain(
            &server,
            project_id,
            "pleadings/summons.pdf",
            vec![
                revision_json(head_id, 2, "2026-09-06T12:00:00Z", OTHER_SHA, true),
                named,
            ],
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.rejects(true), "{outcome:?}");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(outcome.fixes.iter().any(|fix| fix.action == REWRITE));
    }

    /// LAW-284: the extension definition needs a head created after the
    /// pointer's revision — a head dated before it is a stale chain, not an
    /// extension, and keeps failing cd.
    #[tokio::test]
    async fn a_head_dated_before_the_pointer_keeps_the_blocking_verdict() {
        let (server, project_id, asset_id) = server().await;
        let head_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [
                asset(asset_id, Some("pleadings/summons.pdf"), true, None),
                asset(head_id, Some("pleadings/summons.pdf"), true, None),
            ]}),
        )
        .await;
        mount_revisions_chain(
            &server,
            project_id,
            "pleadings/summons.pdf",
            vec![
                revision_json(head_id, 2, "2026-09-01T12:00:00Z", OTHER_SHA, true),
                revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, false),
            ],
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert!(outcome.rejects(true), "{outcome:?}");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(outcome.fixes.iter().any(|fix| fix.action == REWRITE));
    }

    #[tokio::test]
    async fn a_deep_hash_mismatch_fails_without_rewriting_the_pointer() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let relative = "blobs/pleadings/summons.pdf.yaml";
        let yaml = pointer_yaml(asset_id, SHA);
        write_tree(dir.path(), relative, &yaml);
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({
                "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, Some(false))]
            }),
        )
        .await;
        mount_revisions(&server, project_id, "pleadings/summons.pdf", asset_id, SHA).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, true)
            .await
            .unwrap();

        assert!(outcome
            .errors
            .iter()
            .any(|error| { error.message.contains("do not hash to the recorded sha256") }));
        assert!(outcome.fixes.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(relative)).unwrap(),
            yaml
        );
    }

    #[tokio::test]
    async fn a_slugless_row_is_an_error_named_by_asset_id() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, None, true, None)] }),
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.errors.iter().any(|error| {
            error.location == asset_id.to_string() && error.message.contains("no slug")
        }));
        assert!(!dir.path().join("documents").exists());
    }

    /// LAW-62: a document filed before #786 can carry a live `slug` with no
    /// extension of its own. Writing the pointer at `documents/<slug>.yaml`
    /// fails `Y003` (no document extension before the `.yaml` suffix), so
    /// the check must take the extension from the stored filename and write
    /// `documents/<slug>.<ext>.yaml` instead.
    #[tokio::test]
    async fn a_legacy_extensionless_slug_writes_a_pointer_with_the_stored_extension() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let slug = "summons-wendell-prine";
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, None)] }),
        )
        .await;
        mount_revisions_named(
            &server,
            project_id,
            slug,
            asset_id,
            SHA,
            "summons-wendell-prine.pdf",
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(false), "{outcome:?}");
        assert!(
            outcome.fixes.iter().any(|fix| {
                fix.path == "blobs/summons-wendell-prine.pdf.yaml" && fix.action == WRITE_POINTER
            }),
            "{:?}",
            outcome.fixes
        );
        assert!(dir
            .path()
            .join("blobs/summons-wendell-prine.pdf.yaml")
            .exists());
        assert!(!dir.path().join("blobs/summons-wendell-prine.yaml").exists());
    }

    /// The extension-carrying pointer this fix writes must not be mistaken
    /// for an orphan (no live document matches its filename-derived local
    /// key) or rewritten on every subsequent run.
    #[tokio::test]
    async fn a_legacy_extensionless_pointer_already_on_disk_is_not_reported_as_orphaned() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let slug = "summons-wendell-prine";
        let relative = "blobs/summons-wendell-prine.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, None)] }),
        )
        .await;
        mount_revisions_named(
            &server,
            project_id,
            slug,
            asset_id,
            SHA,
            "summons-wendell-prine.pdf",
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(false), "{outcome:?}");
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
    }

    #[tokio::test]
    async fn a_misplaced_pointer_names_its_live_slug_without_creating_a_second_pointer() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let slug = "mail/source/0";
        let relative = "blobs/mail/misplaced.pdf.yaml";
        write_tree(dir.path(), relative, &pointer_yaml(asset_id, SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some(slug), true, None)] }),
        )
        .await;
        mount_revisions_named(&server, project_id, slug, asset_id, SHA, "notice.pdf").await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        assert_eq!(outcome.errors[0].location, relative);
        assert!(outcome.errors[0].message.contains(slug), "{outcome:?}");
        assert!(outcome.fixes.is_empty(), "{outcome:?}");
        assert!(!dir.path().join("blobs/mail/source/0.pdf.yaml").exists());
    }

    /// LAW-82: an Authority-backed pointer's asset id names the Authority's
    /// archived asset, which carries no `project_id` and so never appears in
    /// this Project's integrity report. The gate must not mistake that for a
    /// missing live document.
    #[tokio::test]
    async fn an_authority_backed_pointer_is_not_reported_as_missing_its_live_document() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let authority_asset = Uuid::now_v7();
        let authority_id = Uuid::now_v7();
        let relative = "blobs/cases/roe.html.yaml";
        write_tree(
            dir.path(),
            relative,
            &format!(
                "kind: ''\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
                 asset_id: {authority_asset}\n  created_at: \"2026-09-05T12:00:00Z\"\n  \
                 sha256: {SHA}\n  size_bytes: 18\nauthority_id: {authority_id}\n"
            ),
        );
        gitignore(dir.path());
        mount_integrity(&server, project_id, serde_json::json!({ "assets": [] })).await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(!outcome.rejects(false), "{outcome:?}");
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
    }

    /// LAW-586: the gate fails while an official onboarding's signed record
    /// is missing, naming what to file.
    #[tokio::test]
    async fn an_official_onboarding_without_its_signed_record_fails_the_check() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({
                "assets": [],
                "onboarding": {
                    "official": true, "signed_pdf": null, "certificate": null,
                    "missing": ["The onboarding is signed but no signed engagement letter PDF is filed"],
                },
            }),
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.rejects(false), "{outcome:?}");
        assert_eq!(outcome.errors.len(), 1);
        assert_eq!(outcome.errors[0].location, "onboarding");
        assert!(outcome.errors[0]
            .message
            .contains("signed engagement letter PDF"));
    }

    /// An integration's finding about a live asset fails the check under that
    /// asset's id, naming the integration and its outcome.
    #[tokio::test]
    async fn an_integration_finding_fails_the_check_under_its_asset() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let asset_id = Uuid::now_v7();
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({
                "assets": [],
                "integrations": [{
                    "asset_id": asset_id, "integration": "docusign",
                    "outcome": "mismatch", "detail": "the envelope names another revision",
                }],
            }),
        )
        .await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.rejects(false), "{outcome:?}");
        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        assert_eq!(outcome.errors[0].location, asset_id.to_string());
        assert_eq!(
            outcome.errors[0].message,
            "docusign: mismatch: the envelope names another revision"
        );
    }

    /// Two committed pointers for one slug (`.yaml` beside `.yml`) are both
    /// unusable and reported, never reconciled against the live row.
    #[test]
    fn two_committed_pointers_for_one_slug_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        let yaml = pointer_yaml(Uuid::now_v7(), SHA);
        std::fs::write(blobs.join("twin.pdf.yaml"), &yaml).unwrap();
        std::fs::write(blobs.join("twin.pdf.yml"), &yaml).unwrap();
        let mut errors = Vec::new();
        let locals = index_pointers(dir.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].message.contains("two committed pointers name"),
            "{errors:?}"
        );
        assert_eq!(locals.len(), 1);
        assert!(matches!(
            locals.values().next().unwrap(),
            Local::Unusable { .. }
        ));
    }

    /// LAW-81: a bare legacy slug and its extension-carrying twin both
    /// resolve to the same pointer key. Reconciling either one in turn would
    /// rewrite `documents/x.md.yaml` back and forth forever; the check must
    /// instead report the collision directly and leave the pointer alone.
    #[tokio::test]
    async fn two_live_chains_resolving_to_the_same_pointer_are_reported_and_not_rewritten() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let bare_id = Uuid::now_v7();
        let dotted_id = Uuid::now_v7();
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({
                "assets": [
                    asset(bare_id, Some("x"), true, None),
                    asset(dotted_id, Some("x.md"), true, None),
                ]
            }),
        )
        .await;
        mount_revisions_named(&server, project_id, "x", bare_id, SHA, "x.md").await;
        mount_revisions_named(&server, project_id, "x.md", dotted_id, OTHER_SHA, "x.md").await;

        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();

        assert!(outcome.rejects(false), "{outcome:?}");
        assert!(
            outcome.errors.iter().any(|error| {
                error.message.contains("`x`")
                    && error.message.contains("`x.md`")
                    && error.message.contains("blobs/x.md.yaml")
            }),
            "{:?}",
            outcome.errors
        );
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        assert!(!dir.path().join("blobs/x.md.yaml").exists());
        assert!(!dir.path().join("blobs/x.yaml").exists());
    }

    /// Serves `rows` the way the integrity route does: `limit` rows from
    /// `offset`, with `total` and `next_offset`.
    struct Paged {
        rows: Vec<serde_json::Value>,
        limits: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    }

    impl wiremock::Respond for Paged {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let query: BTreeMap<_, _> = request.url.query_pairs().into_owned().collect();
            let offset: usize = query["offset"].parse().unwrap();
            let limit: usize = query["limit"].parse().unwrap();
            self.limits.lock().unwrap().push(limit);
            let end = (offset + limit).min(self.rows.len());
            let mut body = serde_json::json!({
                "assets": self.rows[offset..end],
                "total": self.rows.len(),
            });
            if end < self.rows.len() {
                body["next_offset"] = serde_json::json!(end);
            }
            ResponseTemplate::new(200).set_body_json(body)
        }
    }

    /// LAW-146: roughly 380 pointers are fetched as bounded pages and merged,
    /// so no single request carries the whole matter. A deep check pages
    /// smaller still, because each row costs a full read.
    #[tokio::test]
    async fn a_large_matter_is_fetched_in_bounded_pages_and_fully_checked() {
        for (deep, page) in [(false, 50), (true, 10)] {
            let (server, project_id, _) = server().await;
            let rows: Vec<_> = (0..380)
                .map(|index| {
                    asset(
                        Uuid::now_v7(),
                        Some(&format!("d/{index:04}.pdf")),
                        true,
                        None,
                    )
                })
                .collect();
            let limits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/integrity"
                )))
                .respond_with(Paged {
                    rows,
                    limits: limits.clone(),
                })
                .mount(&server)
                .await;

            let integrity = client(&server, project_id).integrity(deep).await.unwrap();

            assert_eq!(integrity.assets.len(), 380);
            let ids: BTreeSet<_> = integrity
                .assets
                .iter()
                .map(|asset| asset.asset_id)
                .collect();
            assert_eq!(ids.len(), 380);
            let limits = limits.lock().unwrap();
            assert_eq!(limits.len(), 380_usize.div_ceil(page));
            assert!(limits.iter().all(|limit| *limit == page));
        }
    }

    /// A gateway error on one page is retried and the check still covers
    /// every row.
    #[tokio::test]
    async fn a_gateway_error_on_one_page_is_retried() {
        let (server, project_id, _) = server().await;
        let path_ = format!("/app/api/projects/{project_id}/documents/integrity");
        Mock::given(method("GET"))
            .and(path(path_.clone()))
            .respond_with(ResponseTemplate::new(502).set_body_string("<html><head>502 Bad Gateway"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(path_))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({ "assets": [asset(Uuid::now_v7(), Some("a.pdf"), true, None)] }),
            ))
            .mount(&server)
            .await;

        let integrity = client(&server, project_id).integrity(false).await.unwrap();

        assert_eq!(integrity.assets.len(), 1);
    }

    /// LAW-268: a `401` on the first integrity page renews the session once
    /// and retries that page — the run finishes with the full page set
    /// checked, and no `401` ever reads as a missing document.
    #[tokio::test]
    async fn an_integrity_page_refused_once_is_renewed_and_the_page_retried() {
        let (server, project_id, first_id) = server().await;
        let second_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let route = format!("/app/api/projects/{project_id}/documents/integrity");
        // The first page request carries the lapsed session and is refused
        // once; every later request carries the renewed bearer.
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(401).set_body_string("session expired"))
            .expect(1)
            .mount(&server)
            .await;
        let page = |asset_id: Uuid, slug: &str, next: serde_json::Value| {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "assets": [asset(asset_id, Some(slug), true, None)],
                "total": 2,
                "next_offset": next,
            }))
        };
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .and(query_param("offset", "0"))
            .and(header("authorization", "Bearer fresh-token"))
            .respond_with(page(first_id, "a.pdf", serde_json::json!(1)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .and(query_param("offset", "1"))
            .and(header("authorization", "Bearer fresh-token"))
            .respond_with(page(second_id, "b.pdf", serde_json::Value::Null))
            .expect(1)
            .mount(&server)
            .await;
        mount_revisions_fresh(&server, project_id, "a.pdf", first_id).await;
        mount_revisions_fresh(&server, project_id, "b.pdf", second_id).await;
        let (remint, mints) = counting_remint();

        let outcome = check_with(
            dir.path(),
            &client(&server, project_id),
            Some(&remint),
            false,
            false,
        )
        .await
        .unwrap();

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            outcome
                .fixes
                .iter()
                .map(|fix| fix.path.as_str())
                .collect::<Vec<_>>(),
            ["blobs/a.pdf.yaml", "blobs/b.pdf.yaml"]
        );
    }

    #[tokio::test]
    async fn a_large_ci_document_gate_resumes_at_the_expired_page_and_checks_every_pointer() {
        const ROWS: usize = 1_053;
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let limits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let route = format!("/app/api/projects/{project_id}/documents/integrity");
        let mut rows = Vec::new();
        for index in 0..ROWS {
            let filename = format!("{index:04}.pdf");
            let slug = format!("d/{filename}");
            let id = Uuid::now_v7();
            write_tree(
                dir.path(),
                &format!("blobs/{slug}.yaml"),
                &pointer_yaml(id, SHA),
            );
            let mut row = asset(id, Some(&slug), true, None);
            row["kind"] = serde_json::json!("filing");
            row["sha256"] = serde_json::json!(SHA);
            row["filename"] = serde_json::json!(filename);
            row["operative"] = serde_json::json!(true);
            row["version"] = serde_json::json!(1);
            row["revision"] = serde_json::json!({
                "asset_id": id, "sha256": SHA, "filename": filename, "version": 1,
                "size_bytes": 18, "operative": true, "visibility": "internal",
                "created_at": "2026-09-05T12:00:00Z"
            });
            rows.push(row);
        }
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .and(header("authorization", "Bearer test-token"))
            .and(query_param("offset", "1000"))
            .respond_with(ResponseTemplate::new(401).set_body_string("session expired"))
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(Paged {
                rows: rows.clone(),
                limits: limits.clone(),
            })
            .with_priority(2)
            // Pages read concurrently: the page after the refused one may
            // already be in flight under the lapsed session.
            .expect(20..=21)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .and(header("authorization", "Bearer fresh-token"))
            .and(query_param("offset", "1000"))
            .respond_with(Paged {
                rows: rows.clone(),
                limits: limits.clone(),
            })
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .and(header("authorization", "Bearer fresh-token"))
            .and(query_param("offset", "1050"))
            .respond_with(Paged {
                rows,
                limits: limits.clone(),
            })
            .expect(0..=1)
            .mount(&server)
            .await;
        let (remint, mints) = counting_remint();

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            check_with(
                dir.path(),
                &client(&server, project_id),
                Some(&remint),
                false,
                false,
            ),
        )
        .await
        .expect("the batched gate stays within 30 seconds")
        .unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(outcome.fixes.is_empty(), "{:?}", outcome.fixes);
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(limits.lock().unwrap().as_slice(), &[50; 22]);
    }

    /// LAW-268: an integrity page the deployment keeps refusing after
    /// renewal fails the run with the session-exhausted wording — never a
    /// missing document — and is renewed only once.
    #[tokio::test]
    async fn an_integrity_refusal_after_renewal_is_session_exhaustion() {
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(ResponseTemplate::new(401).set_body_string("session expired"))
            .mount(&server)
            .await;
        let (remint, mints) = counting_remint();

        let error = check_with(
            dir.path(),
            &client(&server, project_id),
            Some(&remint),
            false,
            false,
        )
        .await
        .unwrap_err()
        .to_string();

        assert!(
            error.starts_with("CI session expired or is unauthenticated"),
            "{error}"
        );
        assert!(
            error.contains("the renewed session was refused too"),
            "{error}"
        );
        assert!(!error.contains("no live document"), "{error}");
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// LAW-268: holding the session past 80% of its TTL renews it ahead of
    /// its expiry — exactly one proactive mint, no read refused. The mint's
    /// timestamp is stepped back across the threshold with no request in
    /// flight (a paused clock would fire the 100 s request timeout before
    /// any mock answer arrives).
    #[tokio::test]
    async fn a_session_held_past_eighty_percent_of_its_ttl_is_renewed_ahead_of_expiry() {
        let (server, project_id, asset_id) = server().await;
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("a.pdf"), true, None)] }),
        )
        .await;
        mount_revisions_fresh(&server, project_id, "a.pdf", asset_id).await;
        let client = client(&server, project_id);
        let (remint, mints) = counting_remint();
        let session = LiveSession::new(&client, Some(&remint));

        // A fresh session: the first page fetch mints nothing.
        let integrity = session.integrity(false).await.unwrap();
        assert_eq!(integrity.assets.len(), 1);
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Hold the session across 80% of its TTL with no request in flight.
        {
            let mut state = session.state();
            state.minted_at =
                Some(tokio::time::Instant::now() - CI_SESSION_TTL.mul_f64(SESSION_RENEW_AT));
        }

        // The next page fetch renews ahead of expiry — exactly one mint —
        // and the stream continues with the renewed bearer, no read refused.
        // The door answers only the renewed bearer, so this fetch cannot
        // succeed unless the proactive mint actually happened.
        let b_id = Uuid::now_v7();
        mount_integrity_bearer(
            &server,
            project_id,
            "fresh-token",
            serde_json::json!({ "assets": [asset(b_id, Some("b.pdf"), true, None)] }),
        )
        .await;
        mount_revisions_fresh(&server, project_id, "b.pdf", b_id).await;
        let integrity = session.integrity(false).await.unwrap();
        assert_eq!(integrity.assets.len(), 1);
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A read after the proactive renewal runs on the renewed session —
        // the fresh-token door answers, and no further mint fires.
        session.list_revisions("b.pdf").await.unwrap();
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A session with no recorded mint time is not renewed ahead of a refusal.
    #[tokio::test]
    async fn a_session_without_a_mint_time_is_read_as_it_is() {
        let (server, project_id, _) = server().await;
        mount_integrity(&server, project_id, serde_json::json!({ "assets": [] })).await;
        let client = client(&server, project_id);
        let (remint, mints) = counting_remint();
        let session = LiveSession::new(&client, Some(&remint));
        session.state().minted_at = None;
        assert!(session.integrity(false).await.unwrap().assets.is_empty());
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A page that never recovers fails the check, naming the status, the
    /// page, the attempts and the elapsed time without dumping the HTML body.
    #[tokio::test]
    async fn a_page_that_keeps_failing_fails_with_bounded_diagnostics() {
        let (server, project_id, _) = server().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(
                ResponseTemplate::new(502)
                    .set_body_string(format!("<html><head>{}", "x".repeat(5000))),
            )
            .expect(3)
            .mount(&server)
            .await;

        let error = client(&server, project_id)
            .integrity(true)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("502 Bad Gateway"), "{error}");
        assert!(error.contains("offset 0"), "{error}");
        assert!(error.contains("10 per page, deep"), "{error}");
        assert!(error.contains("attempt 3 of 3"), "{error}");
        assert!(!error.contains("<html"), "{error}");
        assert!(error.len() < 400, "{error}");
    }

    /// LAW-157: a gateway that gives up on a page is reported as a timeout
    /// naming the page, not as the gateway's HTML.
    #[tokio::test]
    async fn a_gateway_timeout_is_reported_as_a_timeout() {
        let (server, project_id, _) = server().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(
                ResponseTemplate::new(504).set_body_string(
                    "<html><head><title>504 Gateway Time-out</title></head></html>",
                ),
            )
            .expect(3)
            .mount(&server)
            .await;

        let error = client(&server, project_id)
            .integrity(false)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("504 Gateway Timeout"), "{error}");
        assert!(error.contains("timed out"), "{error}");
        assert!(error.contains("offset 0"), "{error}");
        assert!(!error.contains("<html"), "{error}");
        assert!(!error.contains("<title"), "{error}");
    }

    /// A page that is not a gateway failure is not retried.
    #[tokio::test]
    async fn a_refusal_is_not_retried() {
        let (server, project_id, _) = server().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
            .expect(1)
            .mount(&server)
            .await;

        let error = client(&server, project_id)
            .integrity(false)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("404 Not Found: not found"), "{error}");
        assert!(error.contains("attempt 1 of 3"), "{error}");
    }

    /// A renewal the deployment refuses ends the run as an expired CI
    /// session, and a read that saw the earlier session reuses a renewal
    /// another read already made instead of minting again.
    #[tokio::test]
    async fn a_refused_renewal_ends_the_session_and_a_made_renewal_is_shared() {
        let (server, project_id, _) = server().await;
        let client = client(&server, project_id);
        let refused: Remint = Box::new(|| Box::pin(async { Err(anyhow!("mint refused")) }));
        let session = LiveSession::new(&client, Some(&refused));
        session.state().minted_at =
            Some(tokio::time::Instant::now() - CI_SESSION_TTL.mul_f64(SESSION_RENEW_AT));
        let error = session.integrity(false).await.unwrap_err().to_string();
        assert!(error.starts_with("CI session expired"), "{error}");
        assert!(error.contains("renewing ahead of the session's expiry failed"));
        assert!(
            error.contains("renewing it failed: mint refused"),
            "{error}"
        );
        assert!(server.received_requests().await.unwrap().is_empty());

        let (remint, mints) = counting_remint();
        let session = LiveSession::new(&client, Some(&remint));
        let first = session.renew(0).await.unwrap();
        let shared = session.renew(0).await.unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &shared));
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A generation this session never reached has nothing to share.
        let session = LiveSession::new(&client, Some(&remint));
        session.renew(7).await.unwrap();
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A renewal that counts its mints and hands back `fresh-token`.
    fn counting_remint() -> (Remint, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let remint: Remint = Box::new(move || {
            let counter = counter.clone();
            Box::pin(async move {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok("fresh-token".to_string())
            })
        });
        (remint, calls)
    }

    fn revisions_route(project_id: Uuid) -> String {
        format!("/app/api/projects/{project_id}/documents/revisions")
    }

    /// LAW-268: the CI session lapses mid-run. The refused read renews the
    /// session once and is retried, and the run finishes clean.
    #[tokio::test]
    async fn a_session_refused_mid_run_is_renewed_once_and_the_read_retried() {
        let (server, project_id, first_id) = server().await;
        let second_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [
                asset(first_id, Some("a.pdf"), true, None),
                asset(second_id, Some("b.pdf"), true, None),
            ] }),
        )
        .await;
        mount_revisions_named(&server, project_id, "a.pdf", first_id, SHA, "a.pdf").await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .and(query_param("slug", "b.pdf"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(401).set_body_string("session expired"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .and(query_param("slug", "b.pdf"))
            .and(header("authorization", "Bearer fresh-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1,
                    "asset_id": second_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": SHA,
                    "size_bytes": 18,
                    "filename": "b.pdf",
                    "visibility": "internal",
                    "operative": true
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let (remint, mints) = counting_remint();

        let outcome = check_with(
            dir.path(),
            &client(&server, project_id),
            Some(&remint),
            false,
            false,
        )
        .await
        .unwrap();

        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            outcome
                .fixes
                .iter()
                .map(|fix| fix.path.as_str())
                .collect::<Vec<_>>(),
            ["blobs/a.pdf.yaml", "blobs/b.pdf.yaml"]
        );
    }

    /// A session the deployment keeps refusing after renewal is reported as
    /// an expired session on every pointer — never as a missing document —
    /// and is renewed only once.
    #[tokio::test]
    async fn a_persistent_refusal_is_an_expired_session_not_a_missing_document() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let live = "blobs/pleadings/summons.pdf.yaml";
        let orphan = "blobs/pleadings/answer.pdf.yaml";
        write_tree(dir.path(), live, &pointer_yaml(asset_id, SHA));
        write_tree(dir.path(), orphan, &pointer_yaml(Uuid::now_v7(), OTHER_SHA));
        gitignore(dir.path());
        mount_integrity(
            &server,
            project_id,
            serde_json::json!({ "assets": [asset(asset_id, Some("pleadings/summons.pdf"), true, None)] }),
        )
        .await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(401).set_body_string("session expired"))
            .mount(&server)
            .await;
        let (remint, mints) = counting_remint();

        let outcome = check_with(
            dir.path(),
            &client(&server, project_id),
            Some(&remint),
            false,
            false,
        )
        .await
        .unwrap();

        assert_eq!(
            locations(&outcome.errors),
            [live, orphan],
            "{:?}",
            outcome.errors
        );
        for error in &outcome.errors {
            assert!(
                error
                    .message
                    .starts_with("CI session expired or is unauthenticated"),
                "{error:?}"
            );
            assert!(!error.message.contains("no live document"), "{error:?}");
        }
        assert_eq!(mints.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Without a way to renew (a local login), a refusal names the login,
    /// never a missing document.
    #[tokio::test]
    async fn a_refusal_without_renewal_names_the_expired_login() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        write_tree(
            dir.path(),
            "blobs/pleadings/answer.pdf.yaml",
            &pointer_yaml(asset_id, SHA),
        );
        gitignore(dir.path());
        mount_integrity(&server, project_id, serde_json::json!({ "assets": [] })).await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();

        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        let message = &outcome.errors[0].message;
        assert!(
            message.starts_with("Navigator session expired or is unauthenticated"),
            "{message}"
        );
        assert!(message.contains("navigator site login"), "{message}");
    }

    /// Revision reads run eight at a time, so a matter with hundreds of
    /// pointers finishes well inside one session, and the findings still
    /// come back in slug order.
    #[tokio::test]
    async fn revision_reads_run_concurrently_and_report_in_slug_order() {
        const SLUGS: usize = 24;
        const DELAY: std::time::Duration = std::time::Duration::from_millis(250);
        let (server, project_id, _) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let assets: Vec<serde_json::Value> = (0..SLUGS)
            .map(|index| {
                asset(
                    Uuid::now_v7(),
                    Some(&format!("doc-{index:02}.pdf")),
                    true,
                    None,
                )
            })
            .collect();
        mount_integrity(&server, project_id, serde_json::json!({ "assets": assets })).await;
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_string("not found")
                    .set_delay(DELAY),
            )
            .expect(u64::try_from(SLUGS).unwrap())
            .mount(&server)
            .await;

        let started = std::time::Instant::now();
        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();
        let elapsed = started.elapsed();

        let expected: Vec<String> = (0..SLUGS)
            .map(|index| format!("blobs/doc-{index:02}.pdf.yaml"))
            .collect();
        assert_eq!(locations(&outcome.errors), expected);
        assert!(
            elapsed < DELAY * u32::try_from(SLUGS).unwrap() / 2,
            "{SLUGS} reads took {elapsed:?}"
        );
    }

    /// A tree laid out like `documents/`: one Matter Folder, a good invoice,
    /// and a Finder stray. Document names follow `YYYY.MM.DD_name.ext`
    /// (LAW-196).
    fn matter_tree(root: &std::path::Path) {
        std::fs::create_dir_all(root.join("Work Product")).unwrap();
        std::fs::create_dir_all(root.join("invoices")).unwrap();
        std::fs::create_dir_all(root.join(".apupdates")).unwrap();
        std::fs::write(root.join("Work Product/2026.10.12_memo.md"), BODY).unwrap();
        std::fs::write(root.join("invoices/INV-1.pdf"), BODY).unwrap();
        std::fs::write(root.join(".DS_Store"), b"").unwrap();
    }

    fn locations(errors: &[CheckFailure]) -> Vec<&str> {
        errors
            .iter()
            .map(|failure| failure.location.as_str())
            .collect()
    }

    /// A Project lays out its own folders: a top-level folder outside the
    /// standard ones is checked like any other, and only a name that cannot
    /// be a folder at all is reported, beside a bad invoice.
    #[test]
    fn a_projects_own_folder_passes_and_an_unusable_name_and_a_bad_invoice_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        matter_tree(dir.path());
        std::fs::create_dir_all(dir.path().join("Licenses and Renewals/2027")).unwrap();
        std::fs::write(
            dir.path()
                .join("Licenses and Renewals/2027/2027.01.04_renewal-confirmation.pdf"),
            BODY,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("Padded ")).unwrap();
        std::fs::write(dir.path().join("Padded /2026.01.02_note.pdf"), BODY).unwrap();
        std::fs::write(dir.path().join("invoices/receipt.pdf"), BODY).unwrap();

        let errors = check_documents_root(dir.path()).unwrap();
        let locations = locations(&errors);
        assert_eq!(
            locations,
            vec!["Padded ", "invoices/receipt.pdf"],
            "both findings, with the paths below the tree root"
        );
        assert!(
            errors[0].message.contains("is not a usable folder name"),
            "{errors:?}"
        );
        assert!(
            errors[1]
                .message
                .contains("does not match the invoice filename pattern"),
            "{errors:?}"
        );
    }

    #[test]
    fn the_same_tree_reports_identically_wherever_it_lives() {
        let checkout = tempfile::tempdir().unwrap();
        matter_tree(&checkout.path().join("documents"));
        let drive = tempfile::tempdir().unwrap();
        matter_tree(&drive.path().join("shook-estate"));

        let from_checkout = check_documents_root(&checkout.path().join("documents")).unwrap();
        let from_drive = check_documents_root(&drive.path().join("shook-estate")).unwrap();
        assert_eq!(from_checkout, from_drive);
    }

    #[test]
    fn a_clean_tree_has_no_findings() {
        let dir = tempfile::tempdir().unwrap();
        matter_tree(dir.path());
        assert!(check_documents_root(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_loose_file_at_the_root_is_the_tolerated_legacy_layout() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("2026.10.12_memo.md"), BODY).unwrap();
        assert!(check_documents_root(dir.path()).unwrap().is_empty());
    }

    /// LAW-196: a document whose filename is not `YYYY.MM.DD_name.ext` is a
    /// finding naming the rule code, and the renamed file passes.
    #[test]
    fn a_non_conforming_document_name_is_a_finding_naming_the_code() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Work Product")).unwrap();
        std::fs::write(
            dir.path()
                .join("Work Product/complaint-annulment-2026-10-12.pdf"),
            BODY,
        )
        .unwrap();

        let errors = check_documents_root(dir.path()).unwrap();
        assert_eq!(
            locations(&errors),
            vec!["Work Product/complaint-annulment-2026-10-12.pdf"]
        );
        assert!(errors[0].message.contains("C004"), "{}", errors[0].message);

        std::fs::rename(
            dir.path()
                .join("Work Product/complaint-annulment-2026-10-12.pdf"),
            dir.path()
                .join("Work Product/2026.10.12_complaint-annulment.pdf"),
        )
        .unwrap();
        assert!(check_documents_root(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn synced_engagement_documents_follow_the_filename_convention() {
        let dir = tempfile::tempdir().unwrap();
        let engagement = dir.path().join("Engagement");
        std::fs::create_dir(&engagement).unwrap();
        for name in [
            "2026.10.16_engagement-letter_signed.pdf",
            "2026.10.16_engagement-letter_certificate.pdf",
        ] {
            std::fs::write(engagement.join(name), BODY).unwrap();
        }
        assert!(check_documents_root(dir.path()).unwrap().is_empty());
    }

    /// The folders whose naming another shipped convention governs are
    /// exempt: docket ingest's names under `Docket Filings/`, the
    /// `INV-<digits>` invoices, and an Authority sidecar.
    #[test]
    fn docket_invoice_and_sidecar_names_are_exempt() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Docket Filings")).unwrap();
        std::fs::create_dir_all(dir.path().join("invoices")).unwrap();
        std::fs::create_dir_all(dir.path().join("cases")).unwrap();
        std::fs::create_dir_all(dir.path().join("onboarding")).unwrap();
        std::fs::write(
            dir.path()
                .join("Docket Filings/DKT 0004 - Notice of Hearing.pdf"),
            BODY,
        )
        .unwrap();
        std::fs::write(dir.path().join("Docket Filings/di-12-order.pdf"), BODY).unwrap();
        std::fs::write(dir.path().join("invoices/INV-1.pdf"), BODY).unwrap();
        std::fs::write(dir.path().join("cases/acme.authority.yaml"), BODY).unwrap();
        // The `_signed` suffix a signed copy requires composes with the
        // convention.
        std::fs::write(
            dir.path()
                .join("onboarding/2026.10.16_engagement-letter_signed.pdf"),
            BODY,
        )
        .unwrap();

        assert!(check_documents_root(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn two_folders_filing_one_slug_is_a_collision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Work Product")).unwrap();
        std::fs::create_dir_all(dir.path().join("Discovery")).unwrap();
        std::fs::write(
            dir.path().join("Work Product/2026.10.12_complaint.pdf"),
            BODY,
        )
        .unwrap();
        std::fs::write(dir.path().join("Discovery/2026.10.12_complaint.pdf"), BODY).unwrap();

        let errors = check_documents_root(dir.path()).unwrap();
        assert_eq!(
            locations(&errors),
            vec!["Work Product/2026.10.12_complaint.pdf"]
        );
        assert!(
            errors[0].message.contains(
                "files as `2026.10.12_complaint.pdf`, which `Discovery/2026.10.12_complaint.pdf` already",
            ),
            "{errors:?}"
        );
    }

    #[test]
    fn a_pointer_left_under_the_tree_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Work Product")).unwrap();
        std::fs::write(dir.path().join("Work Product/memo.md.yaml"), BODY).unwrap();
        // An Authority sidecar is not a pointer path and is not reported.
        std::fs::create_dir_all(dir.path().join("cases")).unwrap();
        std::fs::write(dir.path().join("cases/acme.authority.yaml"), BODY).unwrap();

        let errors = check_documents_root(dir.path()).unwrap();
        assert_eq!(locations(&errors), vec!["Work Product/memo.md.yaml"]);
        assert!(errors[0].message.contains("Pointers live under blobs/"));
    }

    #[test]
    fn a_missing_or_non_directory_root_is_an_error_of_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let error = check_documents_root(&dir.path().join("absent"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not exist"), "{error}");
        std::fs::write(dir.path().join("a-file"), b"").unwrap();
        let error = check_documents_root(&dir.path().join("a-file"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not a directory"), "{error}");
    }

    #[test]
    fn the_permission_note_names_the_macos_setting_for_cloud_storage_paths_only() {
        let cloud = Path::new("/home/lawyer/Library/CloudStorage");
        let blocked = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let note = note_for_block(&blocked, &cloud.join("GoogleDrive-x/My Drive/acme"), cloud)
            .expect("the CloudStorage block is explained");
        assert!(note.contains("Full Disk Access"), "{note}");
        assert!(note.contains("Files and Folders"), "{note}");

        let elsewhere = Path::new("/home/lawyer/documents");
        assert!(note_for_block(&blocked, elsewhere, cloud).is_none());
        assert!(note_for_block(
            &std::io::Error::from(std::io::ErrorKind::NotFound),
            &cloud.join("x"),
            cloud
        )
        .is_none());
    }

    #[test]
    fn an_unreadable_mount_root_or_drive_names_the_folder_it_could_not_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let locked = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let cloud = tempfile::tempdir().unwrap();
        let root = cloud.path().join("CloudStorage");
        let my_drive = root.join("GoogleDrive-lawyer@example.test/My Drive");
        std::fs::create_dir_all(&my_drive).unwrap();
        std::fs::write(root.join("README.txt"), "not a mount").unwrap();

        locked(&my_drive, 0o000);
        let candidate = resolve_drive_local_in("sample-matter", &root).unwrap_err();
        locked(&my_drive, 0o755);
        assert!(
            format!("{candidate:#}").contains("sample-matter"),
            "{candidate:#}"
        );

        locked(&root, 0o000);
        let mount = resolve_drive_local_in("sample-matter", &root).unwrap_err();
        locked(&root, 0o755);
        assert!(format!("{mount:#}").starts_with("read "), "{mount:#}");
        let other = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(cloud_storage_permission_note(&other, &root), None);
    }

    #[test]
    fn unreadable_folders_name_the_failed_read_and_cloud_storage_explains_itself() {
        use std::os::unix::fs::PermissionsExt as _;
        let locked = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let dir = tempfile::tempdir().unwrap();
        let documents = dir.path().join("documents");
        std::fs::create_dir_all(documents.join("Correspondence")).unwrap();
        locked(&documents.join("Correspondence"), 0o000);
        let walked = check_documents_root(&documents).map(|_| ()).unwrap_err();
        locked(&documents.join("Correspondence"), 0o755);
        assert!(format!("{walked:#}").contains("walk "), "{walked:#}");

        let cloud = tempfile::tempdir().unwrap();
        let shared = cloud
            .path()
            .join("GoogleDrive-lawyer@example.test/Shared drives");
        std::fs::create_dir_all(&shared).unwrap();
        locked(&shared, 0o000);
        let unreadable = resolve_drive_local_in("sample-matter", cloud.path()).unwrap_err();
        locked(&shared, 0o755);
        assert!(
            format!("{unreadable:#}").contains("read "),
            "{unreadable:#}"
        );

        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let home = std::env::var("HOME").unwrap();
        let mounted = Path::new(&home)
            .join(CLOUD_STORAGE)
            .join("GoogleDrive-x/acme");
        let explained = with_permission_note::<()>(Err(denied()), &mounted).unwrap_err();
        assert!(
            explained.to_string().contains("Full Disk Access"),
            "{explained}"
        );
        let plain = with_permission_note::<()>(Err(denied()), dir.path()).unwrap_err();
        assert!(plain.to_string().starts_with("read "), "{plain}");
    }

    #[test]
    fn a_machine_without_a_home_has_no_drive_mount() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_machine_without_a_home_has_no_drive_mount"
        )) {
            return;
        }
        std::env::remove_var("HOME");
        let error = resolve_drive_local("sample-matter").unwrap_err();
        assert!(
            error.to_string().starts_with("HOME is not set"),
            "{error:#}"
        );
    }

    #[test]
    fn drive_local_finds_one_project_folder_across_mounts() {
        let cloud = tempfile::tempdir().unwrap();
        let mount = cloud.path().join("GoogleDrive-nick@firm");
        std::fs::create_dir_all(mount.join("My Drive/other")).unwrap();
        std::fs::create_dir_all(mount.join("Shared drives/Legal/shook-estate")).unwrap();
        let resolved = resolve_drive_local_in("shook-estate", cloud.path()).unwrap();
        assert_eq!(resolved, mount.join("Shared drives/Legal/shook-estate"));
    }

    #[test]
    fn drive_local_refuses_an_ambiguous_or_absent_folder() {
        let cloud = tempfile::tempdir().unwrap();
        let error = resolve_drive_local_in("shook-estate", cloud.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("no folder named `shook-estate`"), "{error}");
        assert!(error.contains("--documents-dir"), "{error}");

        for drive in ["Shared drives/Legal", "Shared drives/Other", "My Drive"] {
            std::fs::create_dir_all(
                cloud
                    .path()
                    .join("GoogleDrive-nick@firm")
                    .join(drive)
                    .join("shook-estate"),
            )
            .unwrap();
        }
        let error = resolve_drive_local_in("shook-estate", cloud.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("pass --documents-dir to choose one"),
            "{error}"
        );
    }

    #[test]
    fn drive_local_skips_other_mounts_and_files_and_names_a_missing_mount_root() {
        let cloud = tempfile::tempdir().unwrap();
        let error = resolve_drive_local_in("shook-estate", &cloud.path().join("absent"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no Google Drive for desktop mount"),
            "{error}"
        );
        std::fs::create_dir_all(cloud.path().join("OneDrive-firm/shook-estate")).unwrap();
        let mount = cloud.path().join("GoogleDrive-lawyer@example.com/My Drive");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("shook-estate"), b"not a folder").unwrap();
        let error = resolve_drive_local_in("shook-estate", cloud.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("no folder named `shook-estate`"), "{error}");
    }

    #[test]
    fn a_legacy_layout_is_one_ci_finding_and_moves_on_a_local_check() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), "documents/.gitignore", "*\n");
        let mut fixes = Vec::new();
        let outcome = reconcile_legacy_layout(dir.path(), false, &mut fixes)
            .unwrap()
            .expect("CI names the legacy layout");
        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].message.contains("blobs/ layout"));
        assert!(fixes.is_empty());
        assert!(reconcile_legacy_layout(dir.path(), true, &mut fixes)
            .unwrap()
            .is_none());
        assert_eq!(fixes[0].action, MOVE_LEGACY_POINTERS);
        assert!(reconcile_legacy_layout(dir.path(), false, &mut Vec::new())
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn every_entry_point_reads_the_manifest_host_with_the_stored_login() {
        let project_id = Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project_id, "code": "sample-matter"}
        ]))
        .await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        write_tree(
            dir.path(),
            "navigator.yaml",
            &format!("project: sample-matter\nhost: {}\n", server.uri()),
        );
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/integrity"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"assets": []})),
            )
            .mount(&server)
            .await;
        let checked = run(dir.path(), false, false).await.unwrap();
        assert!(!checked.rejects(false), "{checked:?}");
        let preflight = publish_preflight(dir.path()).await.unwrap();
        assert!(preflight.errors.is_empty(), "{preflight:?}");
        // Outside a Git checkout, the narrow checks cannot diff a revision.
        assert!(check_since(dir.path(), "main").await.is_err());
        assert!(push_preflight(dir.path(), "HEAD").await.is_err());

        write_tree(dir.path(), "navigator.yaml", "project: sample-matter\n");
        for error in [
            run(dir.path(), true, false).await.unwrap_err(),
            publish_preflight(dir.path()).await.unwrap_err(),
            push_preflight(dir.path(), "HEAD").await.unwrap_err(),
        ] {
            assert!(error.to_string().contains("names no host"), "{error:#}");
        }
    }

    #[test]
    fn a_storage_problem_names_the_size_or_hash_the_object_breaks() {
        let row = |size: Option<i64>, hashed: Option<bool>| -> crate::remote::IntegrityAsset {
            serde_json::from_value(serde_json::json!({
                "asset_id": Uuid::now_v7(), "slug": "pleadings/summons.pdf", "filename": null,
                "revision": null, "exists": true, "size_bytes": size, "recorded_size": 18,
                "sha256_matches": hashed,
            }))
            .unwrap()
        };
        assert_eq!(
            storage_problem(&row(None, None), false).unwrap(),
            "stored size none does not match the recorded size 18"
        );
        assert!(storage_problem(&row(Some(17), None), false)
            .unwrap()
            .starts_with("stored size 17"));
        assert!(storage_problem(&row(Some(18), Some(false)), false).is_none());
        assert!(storage_problem(&row(Some(18), Some(false)), true)
            .unwrap()
            .contains("do not hash"));
    }

    #[test]
    fn an_unreadable_pointer_is_indexed_as_unusable_with_its_error() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), "blobs/pleadings/summons.pdf.yaml", "kind: [\n");
        let mut errors = Vec::new();
        let locals = index_pointers(dir.path(), &mut errors).unwrap();
        assert!(matches!(
            locals.get("pleadings/summons.pdf"),
            Some(Local::Unusable { .. })
        ));
        assert_eq!(errors[0].location, "blobs/pleadings/summons.pdf.yaml");
    }

    /// A CI check outlives its short session by minting another one from the
    /// same runner identity.
    #[tokio::test]
    async fn a_ci_check_mints_a_second_session_when_the_first_is_refused() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_ci_check_mints_a_second_session_when_the_first_is_refused"
        )) {
            return;
        }
        let project_id = Uuid::from_u128(1);
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project_id, "code": "sample-matter"}
        ]))
        .await;
        let issuer = MockServer::start().await;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", issuer.uri());
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "runner-request");
        let answer = crate::projects::test_login::answer;
        answer(&issuer, "GET", "/", 200, serde_json::json!({"value": "id"})).await;
        for (session, uses) in [("first", 1), ("second", 5)] {
            Mock::given(method("POST"))
                .and(path(crate::remote::DOCUMENT_MINT_PATH))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "token": session, "exp": 1, "project_code": "sample-matter",
                })))
                .up_to_n_times(uses)
                .mount(&server)
                .await;
        }
        let integrity = format!("/app/api/projects/{project_id}/documents/integrity");
        for (session, status) in [("first", 401), ("second", 200)] {
            Mock::given(method("GET"))
                .and(path(integrity.clone()))
                .and(header("authorization", format!("Bearer {session}")))
                .respond_with(
                    ResponseTemplate::new(status).set_body_json(serde_json::json!({"assets": []})),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        let manifest = format!("project: sample-matter\nhost: {}\n", server.uri());
        write_tree(dir.path(), "navigator.yaml", &manifest);
        let checked = run(dir.path(), true, false).await.unwrap();
        assert!(!checked.rejects(true));
        server.verify().await;
    }

    #[test]
    fn a_revision_the_integrity_report_omits_is_not_healthy_storage() {
        let mut errors = Vec::new();
        let asset = Uuid::from_u128(1);
        assert!(!operative_storage_ok(
            &BTreeMap::new(),
            asset,
            false,
            &mut errors
        ));
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].location, asset.to_string());
        assert!(errors[0]
            .message
            .contains("absent from the integrity report"));
    }

    /// A failed live read is reported as what it is: a chain the integrity report
    /// omitted, a chain with no revisions, or no document at all.
    #[tokio::test]
    async fn an_unclaimed_pointer_says_what_its_live_chain_answers() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        for name in ["deleted", "empty", "live", "refused"] {
            let pointer = pointer_yaml(Uuid::now_v7(), SHA);
            write_tree(dir.path(), &format!("blobs/{name}.pdf.yaml"), &pointer);
        }
        mount_integrity(&server, project_id, serde_json::json!({"assets": []})).await;
        let at = "2026-09-05T12:00:00Z";
        mount_revisions_chain(&server, project_id, "empty.pdf", Vec::new()).await;
        let live = revision_json(asset_id, 1, at, SHA, true);
        mount_revisions_chain(&server, project_id, "live.pdf", vec![live]).await;
        let mut deleted = revision_json(asset_id, 1, at, SHA, true);
        deleted["deleted_at"] = serde_json::json!(at);
        mount_revisions_chain(&server, project_id, "deleted.pdf", vec![deleted]).await;
        let outcome = check(dir.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();
        let said: Vec<_> = outcome
            .errors
            .iter()
            .map(|error| error.message.as_str())
            .collect();
        assert_eq!(said.len(), 4, "{said:?}");
        assert!(said[0].contains("--project <code>"), "{said:?}");
        assert_eq!(said[1], NO_LIVE_DOCUMENT);
        assert!(
            said[2].contains("missing from the integrity report"),
            "{said:?}"
        );
        assert_eq!(said[3], NO_LIVE_DOCUMENT);
    }

    /// A chain no pointer can describe, an unusable pointer, and a transcript
    /// with no source linkage are findings, and nothing is written for them.
    #[tokio::test]
    async fn a_chain_with_no_operative_revision_and_an_unlinked_transcript_are_findings() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        gitignore(dir.path());
        write_tree(dir.path(), "blobs/broken.pdf.yaml", "kind: [\n");
        write_tree(
            dir.path(),
            "blobs/extended.pdf.yaml",
            &pointer_yaml(asset_id, SHA),
        );
        let (transcript, broken) = (Uuid::now_v7(), Uuid::now_v7());
        let mut row = asset(transcript, Some("retired.pdf"), true, None);
        row["kind"] = serde_json::json!("transcript");
        row["derived_from"] = serde_json::json!({"document_id": "unknown"});
        let rows = [
            row,
            asset(broken, Some("broken.pdf"), true, None),
            asset(asset_id, Some("extended.pdf"), true, None),
        ];
        mount_integrity(&server, project_id, serde_json::json!({"assets": rows})).await;
        let at = "2026-09-05T12:00:00Z";
        let chain = |id, operative| {
            let mut revision = revision_json(id, 1, at, SHA, operative);
            revision["filename"] = serde_json::json!("broken.pdf");
            vec![revision]
        };
        mount_revisions_chain(&server, project_id, "retired.pdf", chain(transcript, false)).await;
        mount_revisions_chain(&server, project_id, "broken.pdf", chain(broken, true)).await;
        // The head the site no longer serves is not an extension to adopt.
        let mut head = revision_json(Uuid::now_v7(), 2, "2026-09-07T12:00:00Z", SHA, false);
        head["deleted_at"] = serde_json::json!(at);
        head["filename"] = serde_json::json!("extended.pdf");
        let mut named = revision_json(asset_id, 1, at, SHA, true);
        named["filename"] = serde_json::json!("extended.pdf");
        named["visibility"] = serde_json::json!("client");
        mount_revisions_chain(&server, project_id, "extended.pdf", vec![head, named]).await;
        let outcome = check(dir.path(), &client(&server, project_id), true, false)
            .await
            .unwrap();
        let said: Vec<_> = outcome
            .errors
            .iter()
            .map(|error| error.message.as_str())
            .collect();
        assert!(
            said.iter()
                .any(|said| said.contains("linkage is incomplete")),
            "{said:?}"
        );
        assert!(
            outcome
                .errors
                .iter()
                .any(|error| error.location == "blobs/broken.pdf.yaml"),
            "{said:?}"
        );
        assert!(
            !outcome.fixes.iter().any(|fix| fix.path.contains("broken")),
            "{:?}",
            outcome.fixes
        );
        assert!(
            !outcome.fixes.iter().any(|fix| fix.path.contains("retired")),
            "{:?}",
            outcome.fixes
        );

        // The whole-checkout check stops at a legacy layout before any live read.
        let legacy = tempfile::tempdir().unwrap();
        write_tree(legacy.path(), "documents/.gitignore", "*\n");
        let unread = check(legacy.path(), &client(&server, project_id), false, false)
            .await
            .unwrap();
        assert!(unread.errors[0].message.contains("blobs/ layout"));
    }

    /// Large reads report their progress and answer in the order asked.
    #[tokio::test]
    async fn a_large_revision_read_answers_every_slug_in_order() {
        let (server, project_id, asset_id) = server().await;
        let revision = revision_json(asset_id, 1, "2026-09-05T12:00:00Z", SHA, true);
        Mock::given(method("GET"))
            .and(path(revisions_route(project_id)))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"kind": "filing", "revisions": [revision]})),
            )
            .mount(&server)
            .await;
        let client = client(&server, project_id);
        let session = LiveSession::new(&client, None);
        let slugs: Vec<String> = (0..=CHAIN_PROGRESS_EVERY)
            .map(|n| format!("{n}.pdf"))
            .collect();
        let answered = session.list_each(&slugs).await;
        assert!(answered.iter().map(|(slug, _)| *slug).eq(slugs.iter()));
        assert!(answered.iter().all(|(_, read)| read.is_ok()));
        let merged = serde_json::from_value(serde_json::json!({"assets": []})).unwrap();
        report_integrity_progress(&merged, true);
    }

    /// A changed pointer that is gone, is reached through a link, or holds no
    /// pointer is refused; one for an archived authority needs no live read.
    #[tokio::test]
    async fn a_changed_pointer_that_cannot_be_read_is_refused_by_path() {
        let (server, project_id, asset_id) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let client = client(&server, project_id);
        let authority = format!(
            "{}authority_id: {}\n",
            pointer_yaml(asset_id, SHA).replace("kind: filing", "kind: ''"),
            Uuid::now_v7()
        );
        write_tree(dir.path(), "blobs/authority.pdf.yaml", &authority);
        std::fs::create_dir_all(dir.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("../elsewhere", dir.path().join("blobs/linked")).unwrap();
        for (relative, reason) in [
            ("blobs/authority.pdf.yaml", ""),
            ("blobs/gone.pdf.yaml", "could not read blobs/gone.pdf.yaml"),
            (
                "blobs/linked/a.pdf.yaml",
                "could not read blobs/linked/a.pdf.yaml",
            ),
        ] {
            let checked = check_one_changed_pointer(dir.path(), &client, Path::new(relative)).await;
            let said = checked
                .err()
                .map_or_else(String::new, |error| error.to_string());
            assert!(
                said.contains(reason) && said.is_empty() == reason.is_empty(),
                "{relative}: {said}"
            );
        }
        assert!(server.received_requests().await.unwrap().is_empty());
        let error = pointer_changes(dir.path(), "main", None).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("could not find changed pointers"),
            "{error:#}"
        );

        let blocked = dir.path().join("elsewhere/file");
        std::fs::write(&blocked, "x").unwrap();
        let pointer = DocumentPointer::from_yaml(&pointer_yaml(asset_id, SHA)).unwrap();
        let below = blocked.join("a.pdf.yaml");
        let error = apply_fix(true, &below, "a", REWRITE, &pointer, &mut Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), format!("create {}", blocked.display()));
        // A tree root below a file cannot be inspected, and a mount root that is
        // a file cannot be read.
        let error = check_documents_root(&blocked.join("documents"))
            .err()
            .unwrap();
        assert!(error.to_string().starts_with("inspect "), "{error:#}");
        let error = resolve_drive_local_in("sample-matter", &blocked).unwrap_err();
        assert!(error.to_string().starts_with("read "), "{error:#}");
    }
}
