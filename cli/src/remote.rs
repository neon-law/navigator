//! Authenticated HTTP client for the `navigator` CLI.
//!
//! Every command here is a thin wrapper over an **existing** `web` route,
//! sent with `Authorization: Bearer <token>` — no parallel JSON API. The
//! server resolves the bearer back into the caller's session and runs the
//! same handler the browser does, so `is_lawyer_tier`, the `lawyer_review`
//! gate, and `authored_by` provenance all hold unchanged.
//!
//! | command | route |
//! | --- | --- |
//! | `projects create` | `POST /app/api/projects` (plus `GET /app/api/people`, `/entities`, `/entity-types`, `/jurisdictions`) |
//! | `projects close` | `POST /app/api/projects/{id}/lifecycle`, then a repository archive upload |
//! | `project setup` | `GET /app/api/projects` plus the authenticated surface, Slack, and Notion setup doors |
//! | `project sync` | `GET /app/api/projects/{id}/documents` plus each current revision's download door |
//! | `document upload` | `POST /app/api/projects/{id}/documents`, or above the buffered cap the streaming session doors — `POST .../documents/upload-session`, `.../upload-session/chunk`, `.../upload-session/status`, `.../upload-session/complete` (LAW-172; session ids ride in bodies, never URLs) |
//! | `document slug` | `PATCH /app/api/projects/{id}/documents/{asset_id}` |
//! | `document reclassify` | `POST /app/api/projects/{id}/documents/{asset_id}/reclassify` |
//! | `document repair` | `POST /app/api/projects/{id}/documents/{asset_id}/storage` |
//! | `notation create`  | `POST /app/projects/{project_code}/notations/new` |
//! | `notation preview` | `POST /app/projects/{project_code}/notations/draft` |
//! | `navigator site import` | `POST /app/api/seed` (optional `POST /auth/ci/forgejo/seed-token`) |

use std::io::{IsTerminal, Write};
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use futures::future::{BoxFuture, FutureExt as _};
use model::document_pointers::{DocumentPointer, Folder};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::credentials::{self, default_credentials_path, HostCredential};
use crate::login::resolve_base;
use crate::palette;

/// A definite authentication refusal, before any document was filed.
#[derive(Debug, thiserror::Error)]
#[error("the session for {0} has expired — run `navigator site login --host {0}`")]
struct UploadSessionExpired(String);

/// Resolve `(base_url, bearer_token)` for `host`, erroring clearly when
/// there's no login or the stored token has expired.
pub fn resolve(host: Option<&str>) -> Result<(String, String)> {
    let mut creds = credentials::load(&default_credentials_path())?;
    if let Some(host) = host {
        crate::serving_host::learn_before_request(host, &creds);
        creds = credentials::load(&default_credentials_path())?;
    }
    let base = resolve_base(host, &creds)?;
    let cred: &HostCredential = creds.get(&base).ok_or_else(|| NotLoggedIn(base.clone()))?;
    if cred.is_expired(now_secs()) {
        return Err(UploadSessionExpired(base).into());
    }
    Ok((base, cred.token.clone()))
}

/// No stored login for this deployment.
#[derive(Debug, thiserror::Error)]
#[error("not logged in to {0} — run `navigator site login --host …`")]
struct NotLoggedIn(String);

/// Whether signing in would resolve `error`: no stored login, or an expired one.
pub(crate) fn needs_sign_in(error: &anyhow::Error) -> bool {
    error.is::<NotLoggedIn>() || error.is::<UploadSessionExpired>()
}

/// Return only a current login keyed to this manifest host. Validation must
/// never fall back to the sole session for some other deployment.
pub enum MatchingSession {
    Valid(String, String),
    Absent,
    Expired,
}

pub fn matching_stored_session(host: &str) -> Result<MatchingSession> {
    let creds = credentials::load(&default_credentials_path())?;
    let base = credentials::base_url(host);
    Ok(match creds.get(&base) {
        None => MatchingSession::Absent,
        Some(credential) if credential.is_expired(now_secs()) => MatchingSession::Expired,
        Some(credential) => MatchingSession::Valid(base, credential.token.clone()),
    })
}

/// How `navigator site import` authenticates to the deployment.
pub enum SeedCredential {
    /// Bearer from `navigator site login` (`~/.navigator.json`).
    Stored { host: Option<String> },
    /// Forgejo Actions OIDC exchanged at `POST /auth/ci/forgejo/seed-token`.
    Ci { host: String },
}

/// How one `POST /app/api/seed` is asked to behave.
#[derive(Clone, Copy, Default)]
pub struct SeedOptions<'a> {
    pub overwrite: bool,
    pub dry_run: bool,
    /// Ask the deployment to apply the scoped-session rules a CI-minted
    /// session would carry, scoped to this Project code, so an operator's
    /// dry run answers whether CI could perform the same write. The server
    /// refuses it on anything but a plain dry run.
    pub as_ci_project: Option<&'a str>,
    /// Scope Project-owned seed models to the checked-out Project.
    pub project: Option<&'a str>,
}

/// The Project code `--as-ci` scopes a dry run to: the checkout's own
/// `navigator.yaml`, because that is the Project CI would be minted for.
pub fn as_ci_project_code() -> Result<String> {
    crate::projects::manifest::read(Path::new("."))
        .and_then(|manifest| manifest.project)
        .ok_or_else(|| {
            anyhow!(
                "--as-ci needs a Project checkout: navigator.yaml names the project CI is scoped to"
            )
        })
}

/// `navigator site import <model> <file> [--overwrite] [--dry-run] [--as-ci]`
/// — submit one standard seed YAML document to the logged-in deployment. The
/// CLI deliberately reads no database environment: authentication,
/// authorization, lookup, and the typed write boundary all belong to the
/// server.
///
/// A large document goes in chunks of [`SEED_CHUNK_RECORDS`]. The exit code
/// says what was committed: `0` all of it, `4` some of it, `2` none.
pub async fn seed(
    credential: SeedCredential,
    model: &str,
    file: &Path,
    options: SeedOptions<'_>,
) -> ExitCode {
    run(async {
        let yaml = std::fs::read_to_string(file)
            .with_context(|| format!("read seed file {}", file.display()))?;
        let session = resolve_seed_credential(&credential).await?;
        post_seed(&session, model, &yaml, options)
            .await
            .map_err(|failure| failure.into_error(0))?;
        Ok(())
    })
    .await
}

/// One whole seed document through `POST /app/api/seed` under a stored
/// session, never overwriting: what `navigator project reference add` sends.
pub async fn send_seed_document(
    session: &(String, String),
    model: &str,
    yaml: &str,
) -> Result<String> {
    send_seed(session, model, yaml, SeedOptions::default()).await
}

/// `navigator site import` with no `MODEL_NAME`/`SEED_FILE` — submit every
/// supported seed document in `dir`, in [`model::seed::SeedModel::ALL`]
/// order. A missing `dir` prints a notice and succeeds, the same convention
/// `project portal` uses for a repository with no portal: the gate still
/// passes, there is simply nothing to import.
pub async fn seed_directory(
    credential: SeedCredential,
    dir: &Path,
    options: SeedOptions<'_>,
) -> ExitCode {
    run(async {
        if !dir.is_dir() {
            println!("no {} — nothing to import", dir.display());
            return Ok(());
        }
        let documents = seed_documents_in(dir)?;
        if documents.is_empty() {
            eprintln!("no seed documents in {} — nothing to import", dir.display());
            return Ok(());
        }
        let session = resolve_seed_credential(&credential).await?;
        let mut committed = 0usize;
        for (model, path) in documents {
            let yaml = std::fs::read_to_string(&path)
                .with_context(|| format!("read seed file {}", path.display()))?;
            committed += post_seed(&session, model.term(), &yaml, options)
                .await
                .map_err(|failure| failure.into_error(committed))?;
        }
        Ok(())
    })
    .await
}

/// The model a seed file's name selects.
fn seed_model(path: &Path) -> Result<model::seed::SeedModel> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    model::seed::SeedModel::parse(&stem).with_context(|| {
        format!(
            "seed file {} is not a supported `navigator site import` model",
            path.display()
        )
    })
}

fn seed_documents_in(dir: &Path) -> Result<Vec<(model::seed::SeedModel, std::path::PathBuf)>> {
    let mut documents = Vec::new();
    for path in crate::files::list(dir)? {
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        if !matches!(ext, "yaml" | "yml") {
            continue;
        }
        documents.push((seed_model(&path)?, path));
    }
    documents.sort_by(|(left_model, left_path), (right_model, right_path)| {
        let left = model::seed::SeedModel::ALL
            .iter()
            .position(|model| model == left_model)
            .unwrap_or(usize::MAX);
        let right = model::seed::SeedModel::ALL
            .iter()
            .position(|model| model == right_model)
            .unwrap_or(usize::MAX);
        left.cmp(&right).then_with(|| left_path.cmp(right_path))
    });
    Ok(documents)
}

/// How many records one `POST /app/api/seed` carries. A proxy in front of a
/// deployment can answer `502` while the server goes on to finish a large
/// write; small chunks keep each request well inside its timeout, and a
/// failed one small enough to re-check.
pub const SEED_CHUNK_RECORDS: usize = 50;

/// The counts a seed reconcile reports, summed over every chunk.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SeedCounts {
    #[serde(default)]
    pub created: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub unchanged: usize,
}

impl SeedCounts {
    fn add(&mut self, other: Self) {
        self.created += other.created;
        self.updated += other.updated;
        self.unchanged += other.unchanged;
    }
}

/// A seed import that stopped part-way: `committed` records are in place, the
/// rest are not. The `run` wrapper exits `4` for it — see [`exit_code_for`].
#[derive(Debug)]
pub struct PartialImport {
    pub committed: usize,
}

impl std::fmt::Display for PartialImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} record(s) were committed before the import stopped",
            self.committed
        )
    }
}

impl std::error::Error for PartialImport {}

/// Why a chunked import stopped, and how much of it had committed.
pub struct SeedFailure {
    committed: usize,
    error: anyhow::Error,
}

impl SeedFailure {
    /// Renumber a refused record from the whole document, for a chunk that
    /// began after `first_record` records.
    fn counted_from(mut self, first_record: usize) -> Self {
        if let Some(refused) = self.error.downcast_mut::<SeedRefused>() {
            refused.count_from(first_record);
        }
        self
    }

    /// The error a caller reports, marked [`PartialImport`] when anything —
    /// including `earlier` records from documents before this one — committed.
    #[must_use]
    pub fn into_error(self, earlier: usize) -> anyhow::Error {
        let committed = earlier + self.committed;
        if committed == 0 {
            self.error
        } else {
            self.error.context(PartialImport { committed })
        }
    }
}

/// One `POST /app/api/seed` that did not succeed. `status` is `None` when the
/// request never got an answer. `record` is the seed record a scope refusal
/// names, so the error says which record to fix.
#[derive(Debug)]
struct SeedRefused {
    status: Option<reqwest::StatusCode>,
    message: String,
    record: Option<RefusedRecord>,
}

/// The `record` of a `403 scope_violation` answer: its 1-based position in
/// the document the request carried, its key, and the server's reason.
#[derive(Debug, Deserialize)]
struct RefusedRecord {
    position: usize,
    key: String,
    #[serde(skip)]
    reason: String,
}

impl SeedRefused {
    /// The refusal a deployment answered with. A scope refusal that names a
    /// record reads `record <position> (<key>): <reason>`; anything else
    /// carries the first line of the body.
    fn answered(model: &str, status: reqwest::StatusCode, body: &str) -> Self {
        let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
        let record = parsed.as_ref().and_then(|value| {
            let mut record =
                serde_json::from_value::<RefusedRecord>(value.get("record")?.clone()).ok()?;
            record.reason = value["message"].as_str().unwrap_or_default().to_string();
            Some(record)
        });
        let message = if record.is_some() {
            format!("seed {model} failed: {status}")
        } else {
            format!("seed {model} failed: {status}: {}", first_line(body))
        };
        Self {
            status: Some(status),
            message,
            record,
        }
    }

    /// Count a named record's position from the whole document, for a chunk
    /// that began after `first_record` records.
    fn count_from(&mut self, first_record: usize) {
        if let Some(record) = &mut self.record {
            record.position += first_record;
        }
    }

    /// A gateway or server error, or no answer at all: the write may still
    /// have landed, so the chunk is worth re-checking.
    fn may_have_committed(&self) -> bool {
        self.status.is_none_or(|status| status.is_server_error())
    }
}

impl std::fmt::Display for SeedRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.record {
            Some(record) => write!(
                f,
                "{}: record {} ({}): {}",
                self.message, record.position, record.key, record.reason
            ),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for SeedRefused {}

/// Import `records` of one seed `model` through the logged-in deployment, in
/// chunks of [`SEED_CHUNK_RECORDS`]. Never overwrites an existing record.
pub async fn import_records(
    host: Option<&str>,
    model: &str,
    lookup_fields: &[&str],
    records: &[serde_json::Value],
) -> Result<SeedCounts> {
    let session = resolve(host)?;
    let mut counts = SeedCounts::default();
    let mut committed = 0usize;
    for chunk in records.chunks(SEED_CHUNK_RECORDS) {
        let yaml = seed_document(lookup_fields, chunk);
        let (chunk_counts, _) =
            send_chunk(&session, model, &yaml, chunk.len(), SeedOptions::default())
                .await
                .map_err(|failure| failure.counted_from(committed).into_error(committed))?;
        committed += chunk.len();
        counts.add(chunk_counts);
    }
    Ok(counts)
}

fn seed_document<F: serde::Serialize, R: serde::Serialize>(
    lookup_fields: &[F],
    records: &[R],
) -> String {
    #[derive(serde::Serialize)]
    struct Document<'a, F, R> {
        lookup_fields: &'a [F],
        records: &'a [R],
    }
    serde_yaml::to_string(&Document {
        lookup_fields,
        records,
    })
    .expect("invariant: parsed YAML and JSON values serialize as YAML")
}

/// The `lookup_fields` and `records` of a seed document, when it has that
/// shape. Anything else is sent whole for the server to refuse by name.
fn seed_records(yaml: &str) -> Option<(Vec<serde_yaml::Value>, Vec<serde_yaml::Value>)> {
    let document: serde_yaml::Value = serde_yaml::from_str(yaml).ok()?;
    let lookup_fields = document.get("lookup_fields")?.as_sequence()?.clone();
    let records = document.get("records")?.as_sequence()?.clone();
    Some((lookup_fields, records))
}

/// Submit one seed document, chunked when it carries more than
/// [`SEED_CHUNK_RECORDS`] records, and print each chunk's report. Returns how
/// many records were committed; on failure, how many had been.
async fn post_seed(
    session: &(String, String),
    model: &str,
    yaml: &str,
    options: SeedOptions<'_>,
) -> std::result::Result<usize, SeedFailure> {
    let Some((lookup_fields, records)) =
        seed_records(yaml).filter(|(_, records)| records.len() > SEED_CHUNK_RECORDS)
    else {
        let count = seed_records(yaml).map_or(0, |(_, records)| records.len());
        let (_, body) = send_chunk(session, model, yaml, count, options).await?;
        println!("{body}");
        return Ok(count);
    };
    let total = records.len();
    let mut committed = 0usize;
    for chunk in records.chunks(SEED_CHUNK_RECORDS) {
        let document = seed_document(&lookup_fields, chunk);
        let (_, body) = send_chunk(session, model, &document, chunk.len(), options)
            .await
            .map_err(|failure| {
                println!("committed {committed} of {total} {model} record(s)");
                SeedFailure {
                    committed,
                    error: failure.error,
                }
                .counted_from(committed)
            })?;
        println!("{body}");
        committed += chunk.len();
    }
    println!("committed {committed} of {total} {model} record(s)");
    Ok(committed)
}

/// Send one chunk. When the answer is lost — a gateway error, a server
/// error, or none at all — re-send it as a dry run: a chunk whose every
/// record now reads unchanged was committed after all.
async fn send_chunk(
    session: &(String, String),
    model: &str,
    yaml: &str,
    records: usize,
    options: SeedOptions<'_>,
) -> std::result::Result<(SeedCounts, String), SeedFailure> {
    let error = match send_seed(session, model, yaml, options).await {
        Ok(body) => return Ok((parse_seed_counts(&body), body)),
        Err(error) => error,
    };
    let may_have_committed = !options.dry_run
        && error
            .downcast_ref::<SeedRefused>()
            .is_some_and(SeedRefused::may_have_committed);
    if may_have_committed {
        if let Ok(body) = send_seed(
            session,
            model,
            yaml,
            SeedOptions {
                dry_run: true,
                ..options
            },
        )
        .await
        {
            let check = parse_seed_counts(&body);
            if records > 0 && check.created == 0 && check.updated == 0 && check.unchanged == records
            {
                eprintln!(
                    "the server answered `{error}`, but a re-check finds all {records} {model} \
                     record(s) committed"
                );
                return Ok((check, body));
            }
        }
    }
    Err(SeedFailure {
        committed: 0,
        error,
    })
}

fn parse_seed_counts(body: &str) -> SeedCounts {
    serde_json::from_str(body).unwrap_or_default()
}

/// Create a Person through the Firm-scoped administration endpoint.
pub async fn create_person(
    host: Option<String>,
    firm: &str,
    name: &str,
    email: &str,
    role: &str,
) -> ExitCode {
    #[derive(serde::Deserialize)]
    struct CreatedPerson {
        id: uuid::Uuid,
    }
    run(async {
        let (base, token) = resolve(host.as_deref())?;
        let firm_id = resolve_firm(&base, &token, firm, None).await?;
        let response = reqwest::Client::new()
            .post(format!("{base}/app/api/firms/{firm_id}/people"))
            .bearer_auth(token)
            .json(&serde_json::json!({ "name": name, "email": email, "role": role }))
            .send()
            .await
            .context("POST /app/api/firms/{id}/people")?;
        let status = response.status();
        if status != reqwest::StatusCode::CREATED {
            let error = response.json::<serde_json::Value>().await.ok();
            let message = error.as_ref().and_then(|body| body["message"].as_str());
            anyhow::bail!(
                "create Person refused: {status}: {}",
                message.unwrap_or_default()
            );
        }
        let person: CreatedPerson = response.json().await.context("read created Person")?;
        println!("{}", person.id);
        Ok(())
    })
    .await
}

/// `hudson site person merge <keep> <drop>`: one `POST
/// /app/api/people/merge`, printing how many addresses the kept Person answers to (never the
/// parsed `keep`/`drop` arguments, which `CodeQL` treats as secrets).
pub async fn merge_people(host: Option<String>, keep: &str, drop: &str) -> ExitCode {
    run(async {
        let (base, token) = resolve(host.as_deref())?;
        let response = reqwest::Client::new()
            .post(format!("{base}/app/api/people/merge"))
            .bearer_auth(token)
            .json(&serde_json::json!({ "keep": keep, "drop": drop }))
            .send()
            .await
            .context("POST /app/api/people/merge")?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|value| value["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| first_line(&body));
            return Err(anyhow!("merge refused: {status}: {message}"));
        }
        let report: serde_json::Value = serde_json::from_str(&body).context("read merge report")?;
        let addresses = report["emails"].as_array().map_or(0, Vec::len);
        println!("merged the two People; the kept Person answers to {addresses} address(es)");
        Ok(())
    })
    .await
}

/// One `POST /app/api/seed`, returning the server's JSON report.
pub(crate) async fn import_person_phone(
    session: &(String, String),
    email: &str,
    number: &str,
    label: &str,
    dry_run: bool,
) -> Result<SeedCounts> {
    let record = serde_json::json!({
        "email": email,
        "phones": [{ "number": number, "label": label }],
    });
    let yaml = seed_document(&["email"], &[record]);
    let (counts, _) = send_chunk(
        session,
        "person",
        &yaml,
        1,
        SeedOptions {
            dry_run,
            ..Default::default()
        },
    )
    .await
    .map_err(|error| error.into_error(0))?;
    anyhow::ensure!(
        counts.created == 0 && counts.updated + counts.unchanged == 1,
        "the server omitted the Person Phone import result"
    );
    Ok(counts)
}

async fn send_seed(
    (base, token): &(String, String),
    model: &str,
    yaml: &str,
    options: SeedOptions<'_>,
) -> Result<String> {
    let mut body = serde_json::json!({
        "model": model,
        "yaml": yaml,
        "overwrite": options.overwrite,
        "dry_run": options.dry_run,
    });
    if let Some(project) = options.as_ci_project {
        body["as_ci"] = serde_json::json!(true);
        body["project"] = serde_json::json!(project);
    } else if let Some(project) = options.project {
        body["project"] = serde_json::json!(project);
    }
    let request = reqwest::Client::new()
        .post(format!("{base}/app/api/seed"))
        .bearer_auth(token)
        .json(&body);
    let response = send_within_rate_limit(request, "POST /app/api/seed")
        .await?
        .map_err(|error| {
            anyhow::Error::new(SeedRefused {
                status: None,
                message: format!("POST /app/api/seed: {error}"),
                record: None,
            })
        })?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow::Error::new(SeedRefused::answered(
            model, status, &body,
        )));
    }
    Ok(body)
}

async fn resolve_seed_credential(credential: &SeedCredential) -> Result<(String, String)> {
    match credential {
        SeedCredential::Stored { host } => resolve(host.as_deref()),
        SeedCredential::Ci { host } => resolve_ci(host).await,
    }
}

/// The `/auth/ci/*` door that mints a document-scoped session for this
/// Forgejo Actions run's OIDC token.
pub const DOCUMENT_MINT_PATH: &str = "/auth/ci/forgejo/document-token";

/// The `/auth/ci/*` door that mints a seed session for this Forgejo Actions
/// run's OIDC token. The deployment decides write versus dry-run from the run.
pub const SEED_MINT_PATH: &str = "/auth/ci/forgejo/seed-token";

/// The `/auth/ci/*` door that lets a CD run on `main` start its Drive Export.
pub const DRIVE_EXPORT_MINT_PATH: &str = "/auth/ci/forgejo/drive-export-token";

/// Whether this runner can request an OIDC ID token. Forgejo's runner exports
/// both variables empty when the job did not opt in, so empty is unset.
#[must_use]
pub fn ci_oidc_available() -> bool {
    [
        "ACTIONS_ID_TOKEN_REQUEST_URL",
        "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    ]
    .iter()
    .all(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty()))
}

/// Exchange the Forgejo Actions OIDC ID token for a project-scoped Navigator
/// seed bearer. The OIDC token is read from the runner environment; the
/// minted Navigator token is held in memory for this process only. The
/// deployment, not this process, decides whether the run may write (a push
/// or dispatch on `main` from the trusted `cd.yml`) or only dry-run (a pull
/// request).
async fn resolve_ci(host: &str) -> Result<(String, String)> {
    let base = credentials::base_url(host);
    let minted = mint_actions_ci_token(&base, SEED_MINT_PATH).await?;
    minted.credentials(&base)
}

/// Exchange this run's Actions OIDC ID token for a Navigator session bound to
/// this repository's live Project, for `navigator project gate --check --ci`.
/// The server gives this token only the Project lookup, revision metadata,
/// and document-integrity reads; lawyer-tier attribution never widens that
/// capability.
pub async fn resolve_ci_document(host: &str) -> Result<(String, String)> {
    resolve_ci_door(host, DOCUMENT_MINT_PATH).await
}

/// Exchange this run's Actions OIDC ID token for a session that can start and
/// follow this repository's Drive Export, and nothing else.
pub async fn resolve_ci_drive_export(host: &str) -> Result<(String, String)> {
    resolve_ci_door(host, DRIVE_EXPORT_MINT_PATH).await
}

async fn resolve_ci_door(host: &str, mint_path: &str) -> Result<(String, String)> {
    let base = credentials::base_url(host);
    preflight_dns(&base, mint_path)?;
    let minted = mint_actions_ci_token(&base, mint_path).await?;
    minted.credentials(&base)
}

/// One gate remote-call attempt, classified for [`retry_gate_call`]. A
/// transient outcome (a connect error, a request timeout, or a 500/502-504
/// status) is retried while attempts remain; a terminal one gives up on the
/// first attempt. A 4xx is a deterministic refusal and is never retried here;
/// [`send_within_rate_limit`] waits out a `429` before an attempt is classified.
pub enum AttemptOutcome<T> {
    /// The call succeeded.
    Done(T),
    /// Recoverable — retry while attempts remain, then return this error.
    Transient(anyhow::Error),
    /// Final — return this error immediately.
    Terminal(anyhow::Error),
}

/// Runs `attempt` up to `attempts` times, sleeping `delay` scaled by the
/// attempt number before each retry. The posture
/// [`fetch_project_list_with`] established for the gate's idempotent reads,
/// shared by the mint path and the revision reads. The attempt number lets
/// an attempt shape its own final error, so an exhausted call reports the
/// same status, annotation, and exit code it would have carried without the
/// retry.
pub async fn retry_gate_call<T, F, Fut>(
    attempts: u32,
    delay: std::time::Duration,
    mut attempt: F,
) -> Result<T>
where
    F: FnMut(u32) -> Fut,
    Fut: std::future::Future<Output = AttemptOutcome<T>>,
{
    let mut attempt_number = 1;
    loop {
        match attempt(attempt_number).await {
            AttemptOutcome::Done(value) => return Ok(value),
            AttemptOutcome::Terminal(error) => return Err(error),
            AttemptOutcome::Transient(error) if attempt_number >= attempts => {
                return Err(error);
            }
            AttemptOutcome::Transient(_) => tokio::time::sleep(delay * attempt_number).await,
        }
        attempt_number += 1;
    }
}

/// Waits one request makes on `429` answers before it gives up. The site
/// counts requests in one-minute windows and names a 60-second wait, so this
/// outlasts several windows other CI runs share.
const RATE_LIMIT_WAITS: u32 = 5;
/// The longest single wait a `429` may ask for.
const RATE_LIMIT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// The deployment kept answering `429 Too Many Requests`. It says nothing
/// about the record a request names, so a caller reports the limit, never a
/// missing or refused record.
#[derive(Debug, Clone, thiserror::Error)]
#[error("rate limited: {request} was refused with 429 Too Many Requests after {waits} wait(s); retry later")]
pub struct RateLimited {
    request: String,
    waits: u32,
}

/// Whether `error` is a [`RateLimited`].
#[must_use]
pub fn is_rate_limited(error: &anyhow::Error) -> bool {
    error.downcast_ref::<RateLimited>().is_some()
}

/// How long to wait after the `waited`-th `429`: what `Retry-After` asks, or a
/// doubling delay when the answer names none. `None` gives up.
fn rate_limit_wait(
    retry_after: Option<std::time::Duration>,
    waited: u32,
) -> Option<std::time::Duration> {
    let wait = retry_after.unwrap_or_else(|| std::time::Duration::from_secs(2 << waited.min(5)));
    (waited < RATE_LIMIT_WAITS && wait <= RATE_LIMIT_MAX_WAIT).then_some(wait)
}

/// Set by the first `429` this process meets. From then on its requests go
/// one at a time, and none before the wait the site last named, so the reads
/// that were in flight together do not return as one burst when it ends.
struct Throttle {
    one_at_a_time: tokio::sync::Mutex<()>,
    not_before: std::sync::Mutex<Option<std::time::Instant>>,
}

static THROTTLE: Throttle = Throttle {
    one_at_a_time: tokio::sync::Mutex::const_new(()),
    not_before: std::sync::Mutex::new(None),
};

impl Throttle {
    fn not_before(&self) -> Option<std::time::Instant> {
        *self
            .not_before
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn defer(&self, wait: std::time::Duration) {
        let until = std::time::Instant::now() + wait;
        let mut not_before = self
            .not_before
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *not_before = Some(not_before.map_or(until, |current| current.max(until)));
    }
}

/// Send `request`, waiting out each `429` within [`RATE_LIMIT_WAITS`] and
/// lowering this process to one request at a time after the first. The
/// site's limiter answers before any handler runs, so repeating a write is
/// safe. Every other answer and every transport error is the caller's.
pub(crate) async fn send_within_rate_limit(
    request: reqwest::RequestBuilder,
    name: &str,
) -> std::result::Result<reqwest::Result<reqwest::Response>, RateLimited> {
    let mut waits = 0;
    let mut turn = None;
    loop {
        if let Some(until) = THROTTLE.not_before() {
            if turn.is_none() {
                turn = Some(THROTTLE.one_at_a_time.lock().await);
            }
            // Re-read: the request ahead of this one may have been told to wait longer.
            let until = THROTTLE.not_before().unwrap_or(until);
            tokio::time::sleep(until.saturating_duration_since(std::time::Instant::now())).await;
        }
        // Only a streamed body cannot be repeated, and no caller sends one.
        let Some(attempt) = request.try_clone() else {
            return Ok(send(request).await);
        };
        let response = match send(attempt).await {
            Ok(response) if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => response,
            other => return Ok(other),
        };
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok())
            .map(std::time::Duration::from_secs);
        let Some(wait) = rate_limit_wait(retry_after, waits) else {
            return Err(RateLimited {
                request: name.to_string(),
                waits,
            });
        };
        eprintln!(
            "rate limited: waiting {}s before repeating {name}, then one request at a time",
            wait.as_secs()
        );
        THROTTLE.defer(wait);
        waits += 1;
    }
}

/// Tries per gate mint or OIDC token fetch before the run gives up.
const GATE_MINT_ATTEMPTS: u32 = 4;
/// Wait before the nth retry of a gate mint or OIDC token fetch.
const GATE_MINT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
/// Per-request bound on a gate mint or OIDC token fetch, so a hung endpoint
/// burns an attempt instead of the job's six-hour runner budget.
const GATE_MINT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether a response status is safe to repeat — a plain `500` and the
/// gateway errors. A 4xx is a deterministic refusal and never retried here.
#[must_use]
pub fn transient_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 500 | 502..=504)
}

/// Whether a transport error is recoverable — the request never left
/// (connect failure) or gave up on its timeout.
#[must_use]
pub fn transient_transport(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect()
}

/// Fetch this Forgejo Actions run's own OIDC ID token, audienced to `base` —
/// shared by every `/auth/ci/*` mint. The runner answers with a
/// `{"value": …}` body.
async fn actions_oidc_token(client: &reqwest::Client, base: &str) -> Result<String> {
    let runner = "Forgejo Actions";
    let read = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .with_context(|| {
                format!(
                    "{name} is unset — this command runs on {runner} with \
                     `enable-openid-connect: true`"
                )
            })
    };
    let request_url = read("ACTIONS_ID_TOKEN_REQUEST_URL")?;
    let request_token = read("ACTIONS_ID_TOKEN_REQUEST_TOKEN")?;
    // The token endpoint answers a plain GET, so a transient failure — the
    // runner's token service 5xx-ing or hanging — is retried like every
    // other gate remote call instead of failing the run on one attempt.
    retry_gate_call(GATE_MINT_ATTEMPTS, GATE_MINT_RETRY_DELAY, |attempt| {
        let request = client
            .get(&request_url)
            .query(&[("audience", base)])
            .bearer_auth(&request_token)
            .header(reqwest::header::ACCEPT, "application/json")
            .timeout(GATE_MINT_TIMEOUT);
        async move {
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) if transient_transport(&error) => {
                    return AttemptOutcome::Transient(
                        anyhow::Error::new(error.without_url())
                            .context(format!("request {runner} OIDC token")),
                    );
                }
                Err(error) => {
                    return AttemptOutcome::Terminal(
                        anyhow::Error::new(error.without_url())
                            .context(format!("request {runner} OIDC token")),
                    );
                }
            };
            let status = response.status();
            if !status.is_success() {
                let failure = anyhow!("{runner} OIDC token request failed: {status}");
                if transient_status(status) && attempt < GATE_MINT_ATTEMPTS {
                    return AttemptOutcome::Transient(failure);
                }
                return AttemptOutcome::Terminal(failure);
            }
            match response.json::<ActionsOidcResponse>().await {
                Ok(token) => AttemptOutcome::Done(token.value),
                Err(error) => AttemptOutcome::Terminal(
                    anyhow::Error::new(error.without_url())
                        .context(format!("parse {runner} OIDC token response")),
                ),
            }
        }
    })
    .await
}

async fn mint_actions_ci_token(base: &str, mint_path: &str) -> Result<CiSeedTokenResponse> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    mint_ci_token(&client, base, mint_path, &mut || {
        actions_oidc_token(&client, base).boxed()
    })
    .await
}

/// Exchange a job's token. A failed response can arrive after Navigator has
/// spent the token, so each retry must start with a fresh issuance. Forgejo
/// can return identical JWTs within a second, even for different jobs.
async fn mint_ci_token<'a>(
    client: &reqwest::Client,
    base: &str,
    mint_path: &str,
    issue: &mut (dyn FnMut() -> BoxFuture<'a, Result<String>> + Send + 'a),
) -> Result<CiSeedTokenResponse> {
    let mut submitted = Vec::new();
    let mut failure = None;
    for attempt in 1..=GATE_MINT_ATTEMPTS {
        let token = issue().await?;
        if !submitted.contains(&token) {
            match exchange_ci_token(client, base, mint_path, &token).await {
                AttemptOutcome::Done(minted) => return Ok(minted),
                AttemptOutcome::Terminal(error) => {
                    failure = Some(error);
                    break;
                }
                AttemptOutcome::Transient(error) => failure = Some(error),
            }
            submitted.push(token);
        }
        if attempt < GATE_MINT_ATTEMPTS {
            tokio::time::sleep(GATE_MINT_RETRY_DELAY * attempt).await;
        }
    }
    let error = failure.context("OIDC exchange ended without a response")?;
    eprintln!("::error::{error}");
    Err(error)
}

async fn exchange_ci_token(
    client: &reqwest::Client,
    base: &str,
    mint_path: &str,
    token: &str,
) -> AttemptOutcome<CiSeedTokenResponse> {
    let request = client
        .post(format!("{base}{mint_path}"))
        .json(&serde_json::json!({ "token": token }))
        .timeout(GATE_MINT_TIMEOUT);
    let response = match send_within_rate_limit(request, &format!("POST {mint_path}")).await {
        Err(limited) => return AttemptOutcome::Terminal(limited.into()),
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            let transient =
                !is_dns_failure(&error) && (transient_transport(&error) || error.is_request());
            let error = unreachable_host_error(base, &format!("POST {mint_path}"), error);
            return if transient {
                AttemptOutcome::Transient(error)
            } else {
                AttemptOutcome::Terminal(error)
            };
        }
    };
    let status = response.status();
    if status.is_success() {
        return match response.json::<CiSeedTokenResponse>().await {
            Ok(minted) if !minted.token.trim().is_empty() => AttemptOutcome::Done(minted),
            _ => AttemptOutcome::Transient(anyhow::Error::new(MintRefusal).context(format!(
                "CI token mint at {mint_path} returned an incomplete response"
            ))),
        };
    }
    if transient_status(status) {
        return AttemptOutcome::Transient(anyhow::Error::new(MintRefusal).context(format!(
            "CI token mint at {mint_path} unavailable: {status}"
        )));
    }
    let message = mint_refusal_message(&response.text().await.unwrap_or_default());
    let refusal = anyhow::Error::new(MintRefusal).context(format!(
        "CI token mint at {mint_path} failed: {status}: {message}"
    ));
    if status == reqwest::StatusCode::UNAUTHORIZED
        && message == "Forgejo Actions OIDC token has already been exchanged"
    {
        AttemptOutcome::Transient(refusal)
    } else {
        AttemptOutcome::Terminal(refusal)
    }
}

/// Resolve the serving host before any request leaves the runner, so a host
/// with no DNS record fails at the earliest step — before the OIDC audience
/// request — with the host-naming remedies and the CI annotation instead of a
/// raw resolver error mid-mint. A lookup failure that is not a name miss is
/// left for the real request to report.
fn preflight_dns(base: &str, mint_path: &str) -> Result<()> {
    let Some((host, port)) = dns_target(base) else {
        return Ok(());
    };
    match (host.as_str(), port).to_socket_addrs() {
        Err(error) if error_chain_names_dns(&error) => {
            let request = format!("POST {mint_path}");
            let message = unreachable_host_message(base, &request);
            eprintln!("{}", mint_refusal_annotation(mint_path, &message));
            Err(anyhow!(message))
        }
        // Resolved, or a lookup failure that is not a name miss: the real
        // request reports the latter in its own words.
        _ => Ok(()),
    }
}

/// The name and port a pre-flight lookup asks for, from a base URL.
fn dns_target(base: &str) -> Option<(String, u16)> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?.to_string();
    Some((host, url.port_or_known_default().unwrap_or(443)))
}

/// The error a request reports when it never reached Navigator — the mint
/// POST and the gate's projects fetch share it. A host with no DNS record (a
/// Brand host not yet published, say) is named as such, so the run says which
/// `project.host` to fix rather than surfacing a raw resolver error; any
/// other transport failure still names the host.
#[must_use]
pub fn unreachable_host_error(base: &str, request: &str, error: reqwest::Error) -> anyhow::Error {
    let message = if is_dns_failure(&error) {
        unreachable_host_message(base, request)
    } else {
        format!("{request} could not reach project.host `{}`", host_of(base))
    };
    anyhow::Error::new(error).context(message)
}

/// The host-naming message every DNS-refused request shares: the host, the
/// fact nothing was reached, and both remedies — publish the record, or point
/// `project.host` at a host this deployment serves.
fn unreachable_host_message(base: &str, request: &str) -> String {
    format!(
        "project.host `{}` could not be resolved by this CLI's DNS lookup, so \
         {request} never reached Navigator. Check the local DNS resolver and \
         VPN/network settings, and confirm the host's DNS record.",
        host_of(base)
    )
}

/// The host part of a base URL, for naming it in refusals.
fn host_of(base: &str) -> &str {
    base.split_once("://")
        .map_or(base, |(_, rest)| rest)
        .trim_end_matches('/')
}

/// Whether a transport error is a name-resolution failure, judged by its
/// source chain: reqwest reports a resolver failure as a connect error whose
/// cause reads `dns error`, with the platform resolver's own words beneath.
fn is_dns_failure(error: &reqwest::Error) -> bool {
    error_chain_names_dns(error)
}

/// Whether an error's source chain reads as a name-resolution failure — the
/// needles cover both the wording under a reqwest connect error and the words
/// an `std::io::Error` from a direct lookup carries.
fn error_chain_names_dns(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        let text = current.to_string().to_ascii_lowercase();
        if [
            "dns error",
            "failed to lookup address",
            "nodename nor servname",
            "name or service not known",
            "no such host",
        ]
        .iter()
        .any(|needle| text.contains(needle))
        {
            return true;
        }
        source = current.source();
    }
    false
}

/// The `::error::` workflow-command annotation `mint_ci_token` and the
/// DNS pre-flight print for a refused mint, naming the door (`mint_path`) and
/// the reason — a server status with its message, or a host that does not
/// resolve — so a repository's Actions log shows *why* the run was refused
/// rather than a generic HTTP status.
fn mint_refusal_annotation(mint_path: &str, reason: &str) -> String {
    format!("::error::CI token mint at {mint_path} was refused: {reason}")
}

/// A CI token mint refused by one of the `/auth/ci/*` doors
/// itself. `mint_ci_token` has already printed the `::error::`
/// annotation; this marker only carries which exit code the caller's `run`
/// wrapper should choose — see [`exit_code_for`].
#[derive(Debug)]
pub struct MintRefusal;

impl std::fmt::Display for MintRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CI token mint was refused")
    }
}

impl std::error::Error for MintRefusal {}

/// The exit code a `run` wrapper should return for `error`: `3` when the
/// chain carries a [`MintRefusal`] (the CI door refused the mint itself),
/// `4` when a seed import stopped after committing part of its records
/// ([`PartialImport`]), and `2` for every other failure — the ordinary
/// gate-failure code. Documented in cli/README.md.
pub fn exit_code_for(error: &anyhow::Error) -> ExitCode {
    if error
        .chain()
        .any(<dyn std::error::Error>::is::<MintRefusal>)
    {
        ExitCode::from(3)
    } else if error.downcast_ref::<PartialImport>().is_some() {
        ExitCode::from(4)
    } else {
        ExitCode::from(2)
    }
}

/// The door's own `message` field when the refusal body is the JSON
/// `{"error", "message"}` shape `ci_auth::MintError` renders; the raw first
/// line otherwise, so a refusal from something other than that door (a proxy,
/// a timeout page) still surfaces as text rather than an empty annotation.
fn mint_refusal_message(body: &str) -> String {
    #[derive(Deserialize)]
    struct RefusalBody {
        message: String,
    }
    serde_json::from_str::<RefusalBody>(body)
        .map_or_else(|_| first_line(body), |refusal| refusal.message)
}

#[derive(Debug, Deserialize)]
struct ActionsOidcResponse {
    value: String,
}

#[derive(Debug, Deserialize)]
struct CiSeedTokenResponse {
    token: String,
    #[serde(default)]
    api_base_path: String,
}

impl CiSeedTokenResponse {
    fn credentials(self, base: &str) -> Result<(String, String)> {
        anyhow::ensure!(
            matches!(self.api_base_path.as_str(), "" | "/integrations/ci"),
            "CI token exchange returned an invalid API base path"
        );
        Ok((format!("{base}{}", self.api_base_path), self.token))
    }
}

#[derive(Debug, Deserialize)]
struct VisibleProject {
    id: Uuid,
    code: String,
}

/// One revision as reported by `GET
/// /app/api/projects/{id}/documents/revisions?slug=` — what `navigator
/// document log`/`get`/`diff` (#485) read.
#[derive(Debug, Clone, Deserialize)]
pub struct RevisionSummary {
    pub version: usize,
    pub asset_id: Uuid,
    pub created_at: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub filename: String,
    #[serde(default)]
    pub visibility: String,
    pub operative: bool,
    /// When this revision was soft-deleted. Only a lawyer-lens caller reads
    /// a soft-deleted chain at all, and the door omits the field on every
    /// live row; the gate uses it to keep a soft-deleted revision out of
    /// the chain-extension tolerance (LAW-284).
    #[serde(default)]
    pub deleted_at: Option<String>,
    #[serde(default)]
    pub signing: Option<model::documents::Signing>,
    #[serde(default)]
    pub notarization: Vec<model::documents::Notarization>,
}

/// Rows one integrity request asks for. Each row costs the server a storage
/// read, so a page stays well inside the gateway's timeout.
const INTEGRITY_PAGE: usize = 50;
/// Rows per request when the server re-hashes each object.
const INTEGRITY_DEEP_PAGE: usize = 10;

/// The page size for an integrity fetch, deep or shallow.
#[must_use]
pub fn integrity_page_limit(deep: bool) -> usize {
    if deep {
        INTEGRITY_DEEP_PAGE
    } else {
        INTEGRITY_PAGE
    }
}

/// An integrity report with no rows yet, ready to fold pages into.
fn empty_integrity_response() -> IntegrityResponse {
    IntegrityResponse {
        assets: Vec::new(),
        total: None,
        next_offset: None,
        integrations: Vec::new(),
        onboarding: None,
    }
}

/// Fold one fetched integrity page into `merged`, reporting the offset of
/// the next page — `None` when the fetch is complete.
pub fn integrity_advance(
    merged: &mut IntegrityResponse,
    page: IntegrityResponse,
    offset: usize,
) -> Result<Option<usize>> {
    merged.total = page.total;
    merged.assets.extend(page.assets);
    merged.integrations.extend(page.integrations);
    if merged.onboarding.is_none() {
        merged.onboarding = page.onboarding;
    }
    match page.next_offset {
        None => Ok(None),
        Some(next) if next > offset => Ok(Some(next)),
        Some(next) => Err(anyhow!(
            "document integrity paging did not advance: the server answered \
             next_offset {next} for offset {offset}"
        )),
    }
}
/// Tries per page or per revision read before the check fails. The reads
/// share one budget: both are bounded idempotent GETs, and both retry a
/// plain 500 alongside the gateway errors.
const INTEGRITY_ATTEMPTS: u32 = 3;
const INTEGRITY_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(100);
const INTEGRITY_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// One asset row from `GET /app/api/projects/{id}/documents/integrity`.
#[derive(Debug, Clone, Deserialize)]
pub struct IntegrityAsset {
    pub asset_id: Uuid,
    pub slug: Option<String>,
    pub filename: Option<String>,
    pub revision: Option<RevisionSummary>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub derived_from: Option<serde_json::Value>,
    #[serde(default)]
    pub operative: bool,
    #[serde(default)]
    pub version: Option<usize>,
    pub exists: bool,
    #[serde(default)]
    pub size_bytes: Option<i64>,
    pub recorded_size: i64,
    #[serde(default)]
    pub sha256_matches: Option<bool>,
    #[serde(default)]
    pub docket_name_matches: Option<bool>,
    /// Derived link state. Absent from a server that only reports the boolean.
    #[serde(default)]
    pub docket_link: Option<model::document_pointers::DocketLink>,
    #[serde(default)]
    pub matter_folder: Option<model::document_pointers::Folder>,
}

/// One server-side external-id finding. Empty until a pointer carries an
/// external id.
#[derive(Debug, Clone, Deserialize)]
pub struct IntegrationFinding {
    pub asset_id: Uuid,
    pub integration: String,
    pub outcome: String,
    pub detail: String,
}

#[derive(Debug, Deserialize)]
pub struct IntegrityResponse {
    pub assets: Vec<IntegrityAsset>,
    /// Rows across every page. Absent from a server that does not page.
    #[serde(default)]
    pub total: Option<usize>,
    /// Where the next page starts. Absent on the last page.
    #[serde(default)]
    pub next_offset: Option<usize>,
    #[serde(default)]
    pub integrations: Vec<IntegrationFinding>,
    /// Whether an official onboarding's signed record is filed once.
    /// Absent from a server that does not report it.
    #[serde(default)]
    pub onboarding: Option<OnboardingEvidence>,
}

/// The server's onboarding evidence check: what an official onboarding
/// still lacks, or copies filed twice.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OnboardingEvidence {
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct RevisionsResponse {
    pub kind: String,
    /// Newest first, matching `model::assets::revisions`.
    pub revisions: Vec<RevisionSummary>,
}

/// One filed document revision returned by the Project inventory door. The
/// server applies the caller's matter lens before this shape reaches the CLI.
#[derive(Debug, Clone, Deserialize)]
pub struct LiveDocumentSummary {
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    pub id: Uuid,
    pub byte_size: i64,
    pub sha256_hex: String,
    pub filename: Option<String>,
    pub kind: Option<String>,
    pub visibility: String,
    pub slug: Option<String>,
    pub inserted_at: String,
    /// The inbound channel that filed the row (`email`, `upload`, …).
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub signing: Option<model::documents::Signing>,
    #[serde(default)]
    pub notarization: Vec<model::documents::Notarization>,
    /// The folder the live row sits in (LAW-241); `None` is the kind's
    /// default placement, not a folder the API refuses to say.
    #[serde(default)]
    pub folder: Option<String>,
}

/// Optional placement and execution metadata for a document upload.
#[derive(Debug, Clone, Default)]
pub struct DocumentExecution {
    pub folder: Option<model::document_pointers::Folder>,
    pub envelope_id: Option<Uuid>,
    pub receipt: Option<model::documents::ReceiptMetadata>,
    pub signing: Option<model::documents::Signing>,
    pub notarization: Vec<model::documents::Notarization>,
    pub evidence: Option<model::documents::Evidence>,
    pub(crate) review_head: Option<ReviewHead>,
}

#[derive(Debug, Clone)]
pub(crate) enum ReviewHead {
    NewDocument,
    Existing(ExpectedHead),
}

impl DocumentExecution {
    fn add_to(&self, body: &mut serde_json::Value) -> Result<()> {
        model::documents::validate_onboarding_envelope(
            body["kind"].as_str().unwrap_or_default(),
            self.signing,
            self.envelope_id,
        )
        .map_err(anyhow::Error::msg)?;
        if let Some(folder) = &self.folder {
            body["folder"] = serde_json::json!(folder.as_str());
        }
        if let Some(id) = self.envelope_id {
            body["envelope_id"] = serde_json::json!(id);
        }
        if let Some(signing) = self.signing {
            body["signing"] = serde_json::to_value(signing).context("encode signing")?;
        }
        if !self.notarization.is_empty() {
            body["notarization"] =
                serde_json::to_value(&self.notarization).context("encode notarization")?;
        }
        if let Some(evidence) = &self.evidence {
            body["evidence"] = serde_json::to_value(evidence).context("encode evidence")?;
        }
        if let Some(receipt) = &self.receipt {
            receipt.validate(body["kind"].as_str().unwrap_or_default())?;
            if body.get("metadata").is_none() {
                body["metadata"] = serde_json::json!({});
            }
            let metadata = body["metadata"].as_object_mut().ok_or_else(|| {
                anyhow!("document metadata must be an object when attaching a receipt")
            })?;
            metadata.insert("receipt".to_string(), serde_json::to_value(receipt)?);
        }
        Ok(())
    }
}

/// Which upload door carries a document: the buffered door for everything
/// that fits its per-kind cap, the streaming lane above it (LAW-172).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadLane {
    Buffered,
    Streaming,
}

/// The lane for a document of `size` bytes and `kind`. Inclusive at the
/// per-kind cap, so every upload that works today stays on the buffered
/// door and only the previously rejected sizes take the streaming lane.
#[must_use]
pub fn upload_lane_for(size: usize, kind: &str) -> UploadLane {
    if size <= model::documents::max_document_upload_bytes(kind) {
        UploadLane::Buffered
    } else {
        UploadLane::Streaming
    }
}

/// The wire shape of a streaming upload session: where the upload stands
/// and what the next chunk must carry. The id is parsed from the same
/// response.
#[derive(Debug, Clone, Deserialize)]
struct StreamingSessionStatus {
    id: Uuid,
    chunk_size: u64,
    received_bytes: u64,
}

/// The deployment answered `401 Unauthorized`: the session expired or never
/// authenticated. It says nothing about whether a document exists, so a
/// caller reports it as a session failure, never as a missing document.
#[derive(Debug)]
pub struct SessionRefused {
    pub detail: String,
}

impl std::fmt::Display for SessionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the deployment refused the session (401 Unauthorized)")?;
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for SessionRefused {}

/// Whether `error` is a [`SessionRefused`].
#[must_use]
pub fn is_session_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<SessionRefused>().is_some()
}

/// The requested document chain was not found under the caller's lens.
#[derive(Debug, thiserror::Error)]
#[error("no revision of `{slug}` is visible on this matter: 404 Not Found: {detail}")]
pub(crate) struct RevisionNotFound {
    slug: String,
    detail: String,
}

/// Authenticated client for the one Project's document-sync operations.
#[derive(Debug)]
pub struct DocumentClient {
    base: String,
    token: String,
    client: reqwest::Client,
    project_id: Uuid,
    project_code: String,
}

/// Build an authenticated transfer transport for the selected deployment.
/// Remote endpoints require HTTPS; loopback HTTP supports the local fixture.
/// Redirects stay disabled so credentials and payloads remain on that endpoint.
///
/// # Errors
///
/// Rejects invalid URLs and non-loopback plaintext origins.
pub fn authenticated_client_builder(base: &str) -> Result<reqwest::ClientBuilder> {
    let origin = url::Url::parse(base).context("parse authenticated deployment URL")?;
    let loopback = match origin.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    };
    anyhow::ensure!(
        origin.scheme() == "https" || (origin.scheme() == "http" && loopback),
        "authenticated transfers require HTTPS except for a loopback deployment"
    );
    Ok(reqwest::Client::builder()
        .https_only(!loopback)
        .redirect(reqwest::redirect::Policy::none()))
}

/// `base` with `segments` appended to its path, each one escaped.
pub(crate) fn url_below<'a>(
    base: &reqwest::Url,
    segments: impl IntoIterator<Item = &'a str>,
) -> Result<reqwest::Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| anyhow!("{base} cannot accept path segments"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

/// The client [`authenticated_client_builder`] configures, with no further option.
pub(crate) fn authenticated_client(base: &str) -> Result<reqwest::Client> {
    Ok(authenticated_client_builder(base)?.build()?)
}

/// Send `request`. A write ingress requires an explicit length even when the
/// caller sends no body, so every bodiless or empty-bodied write declares
/// `Content-Length: 0`.
pub(crate) async fn send(request: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let (client, request) = request.build_split();
    let mut request = request?;
    let empty = request
        .body()
        .is_none_or(|body| body.as_bytes().is_some_and(<[u8]>::is_empty));
    if empty
        && matches!(
            *request.method(),
            reqwest::Method::POST
                | reqwest::Method::PATCH
                | reqwest::Method::PUT
                | reqwest::Method::DELETE
        )
    {
        request.headers_mut().insert(
            reqwest::header::CONTENT_LENGTH,
            reqwest::header::HeaderValue::from_static("0"),
        );
    }
    client.execute(request).await
}

/// The chain-head triple a conditional append expects (LAW-284): the
/// asset id, one-based version, and digest of the head the caller read
/// before uploading. The doors answer a stale triple with
/// `409 head_conflict` naming the live one.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedHead {
    pub asset_id: Uuid,
    pub version: u32,
    pub sha256: String,
}

/// The body of a `409 head_conflict` answer.
#[derive(Debug, Deserialize)]
struct HeadConflictBody {
    error: String,
    current: Option<ExpectedHead>,
}

/// A conditional append lost the race (LAW-284): the live head no longer
/// matches the one the upload expected. `current` is the server-named
/// live head the restart adopts.
#[derive(Debug, thiserror::Error)]
#[error("expected-head conflict on `{slug}`")]
struct HeadConflict {
    slug: String,
    expected: Option<ExpectedHead>,
    current: Option<ExpectedHead>,
}

/// How many times one upload may restart its conditional append on a
/// `409 head_conflict` (LAW-284): adopt the server-named current head
/// and re-send once. A persistent conflict is a terminal error, never a
/// livelock.
const UPLOAD_RESTART_ATTEMPTS: u32 = 1;

/// Parse a `409` body into a head-conflict restart error. Any other
/// `409` — a deleted document, an incomplete session — is not a head
/// conflict and keeps its ordinary failure.
fn head_conflict_of(
    slug: &str,
    expected: Option<&ExpectedHead>,
    body: &str,
) -> Option<HeadConflict> {
    let parsed: HeadConflictBody = serde_json::from_str(body).ok()?;
    (parsed.error == "head_conflict").then(|| HeadConflict {
        slug: slug.to_string(),
        expected: expected.cloned(),
        current: parsed.current,
    })
}

/// The `asset v<version> sha256:<digest>` rendering used in the terminal
/// conflict message, naming both triples so the operator can reconcile.
fn head_triple_display(head: Option<&ExpectedHead>) -> String {
    match head {
        Some(head) => format!("{} v{} sha256:{}", head.asset_id, head.version, head.sha256),
        None => "no head".to_string(),
    }
}

impl DocumentClient {
    /// The deployment this client is logged in to.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The bearer token the login resolved, for a sibling door on the same
    /// deployment and Project.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The Project the client files into.
    #[must_use]
    pub fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub(crate) fn from_project(
        base: String,
        token: String,
        project_id: Uuid,
        project_code: String,
    ) -> Result<Self> {
        let client = authenticated_client(&base)?;
        Ok(Self {
            base,
            token,
            client,
            project_id,
            project_code,
        })
    }

    /// Resolve a logged-in host and one visible Project code.
    pub async fn connect(host: Option<&str>, project_code: &str) -> Result<Self> {
        let (base, token) = resolve(host)?;
        Self::with_credential(base, token, project_code).await
    }

    /// Build a client from an already-minted `(base, token)` pair — the
    /// `navigator project gate --check --ci` path, which authenticates via
    /// Forgejo Actions OIDC rather than a stored `~/.navigator.json` login.
    /// Its requests carry the integrity client's 100 s bound, so a hung
    /// gateway burns an attempt instead of the job's six-hour budget.
    pub async fn with_credential(base: String, token: String, project_code: &str) -> Result<Self> {
        Self::with_timeout(base, token, project_code, Some(INTEGRITY_REQUEST_TIMEOUT)).await
    }

    /// Bounded, read-only validation requests. The normal client keeps its
    /// existing transfer policy for document uploads and downloads.
    pub async fn for_validation(base: String, token: String, project_code: &str) -> Result<Self> {
        Self::with_timeout(
            base,
            token,
            project_code,
            Some(std::time::Duration::from_secs(10)),
        )
        .await
    }

    async fn with_timeout(
        base: String,
        token: String,
        project_code: &str,
        timeout: Option<std::time::Duration>,
    ) -> Result<Self> {
        let mut builder = authenticated_client_builder(&base)?;
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        let client = builder.build().context("build document transfer client")?;
        let body = fetch_project_list(&client, &base, &token).await?;
        let projects: Vec<VisibleProject> =
            serde_json::from_str(&body).context("parse GET /app/api/projects")?;
        let project_id = projects
            .iter()
            .find(|project| project.code == project_code)
            .map(|project| project.id)
            .ok_or_else(|| anyhow!("no visible matter with code `{project_code}`"))?;
        Ok(Self {
            base,
            token,
            client,
            project_id,
            project_code: project_code.to_string(),
        })
    }

    /// The revision chain of `slug` under the caller's own lens
    /// (`GET /app/api/projects/{id}/documents/revisions?slug=`).
    ///
    /// The read is idempotent, so a transient failure — a 500, a gateway
    /// 502-504, a timeout, a dropped connection — is retried before one
    /// slug's read becomes a `CheckFailure`. A 401 is never retried here:
    /// it means the session lapsed, and renewal above this layer (`LiveSession`)
    /// stays the one path that answers it. A 429 is waited out, then a
    /// [`RateLimited`].
    pub async fn list_revisions(&self, slug: &str) -> Result<RevisionsResponse> {
        let url = format!(
            "{}/app/api/projects/{}/documents/revisions",
            self.base, self.project_id
        );
        retry_gate_call(INTEGRITY_ATTEMPTS, INTEGRITY_RETRY_DELAY, |attempt| {
            let url = url.clone();
            let request = self
                .client
                .get(&url)
                .query(&[("slug", slug)])
                .bearer_auth(&self.token)
                .timeout(INTEGRITY_REQUEST_TIMEOUT);
            async move {
                let sent = send_within_rate_limit(request, "GET documents/revisions").await;
                let response = match sent {
                    Err(limited) => return AttemptOutcome::Terminal(limited.into()),
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) if transient_transport(&error) => {
                        return AttemptOutcome::Transient(
                            anyhow::Error::new(error).context(format!("GET {url}")),
                        );
                    }
                    Ok(Err(error)) => {
                        return AttemptOutcome::Terminal(
                            anyhow::Error::new(error).context(format!("GET {url}")),
                        );
                    }
                };
                let status = response.status();
                let text = response.text().await.unwrap_or_default();
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    return AttemptOutcome::Terminal(anyhow::Error::new(SessionRefused {
                        detail: first_line(&text),
                    }));
                }
                if status.is_success() {
                    return match serde_json::from_str(&text) {
                        Ok(revisions) => AttemptOutcome::Done(revisions),
                        Err(error) => AttemptOutcome::Terminal(
                            anyhow::Error::new(error).context("parse document revisions response"),
                        ),
                    };
                }
                if status == reqwest::StatusCode::NOT_FOUND {
                    return AttemptOutcome::Terminal(anyhow::Error::new(RevisionNotFound {
                        slug: slug.to_string(),
                        detail: first_line(&text),
                    }));
                }
                let failure = anyhow!(
                    "no revision of `{slug}` is visible on this matter: {status}: {}",
                    first_line(&text)
                );
                if transient_status(status) && attempt < INTEGRITY_ATTEMPTS {
                    AttemptOutcome::Transient(failure)
                } else {
                    AttemptOutcome::Terminal(failure)
                }
            }
        })
        .await
    }

    /// The same deployment, Project, and transport with a freshly minted
    /// bearer — the gate's renewal after a CI session lapses mid-run.
    #[must_use]
    pub fn with_token(&self, token: String) -> Self {
        Self {
            base: self.base.clone(),
            token,
            client: self.client.clone(),
            project_id: self.project_id,
            project_code: self.project_code.clone(),
        }
    }

    /// Every asset row the caller's lens can see, with storage presence and
    /// size. `deep` asks the server to re-hash each object.
    ///
    /// The server answers in bounded pages, so a matter with hundreds of
    /// pointers never waits on one gateway-length request. A page that fails
    /// at the gateway or times out is retried; the rest of the pages are
    /// never skipped, so every row is still checked. A `401` on any page is
    /// a [`SessionRefused`] — renewal above this layer (`LiveSession`)
    /// answers it; here it is never retried.
    pub async fn integrity(&self, deep: bool) -> Result<IntegrityResponse> {
        let limit = integrity_page_limit(deep);
        let mut merged = empty_integrity_response();
        let mut offset = 0;
        loop {
            let page = self.integrity_page(deep, offset, limit).await?;
            match integrity_advance(&mut merged, page, offset)? {
                None => return Ok(merged),
                Some(next) => offset = next,
            }
        }
    }

    /// One bounded page of the integrity report. A page that fails at the
    /// gateway or times out is retried; a `401` is a [`SessionRefused`] —
    /// it says nothing about the documents, only the session, and renewal
    /// above this layer (`LiveSession`) stays the one path that answers it.
    pub async fn integrity_page(
        &self,
        deep: bool,
        offset: usize,
        limit: usize,
    ) -> Result<IntegrityResponse> {
        let url = format!(
            "{}/app/api/projects/{}/documents/integrity",
            self.base, self.project_id
        );
        let started = std::time::Instant::now();
        let mut attempt = 1;
        loop {
            let failure;
            let mut request = self
                .client
                .get(&url)
                .bearer_auth(&self.token)
                .timeout(INTEGRITY_REQUEST_TIMEOUT)
                .query(&[("offset", offset), ("limit", limit)]);
            if deep {
                request = request.query(&[("deep", "true")]);
            }
            let sent = send_within_rate_limit(request, "GET documents/integrity").await?;
            let retryable = match sent {
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    if status.is_success() {
                        return serde_json::from_str(&text).with_context(|| {
                            format!("parse document integrity response at offset {offset}")
                        });
                    }
                    if status == reqwest::StatusCode::UNAUTHORIZED {
                        return Err(anyhow::Error::new(SessionRefused {
                            detail: first_line(&text),
                        }));
                    }
                    failure = integrity_failure(Ok((status, &text)), INTEGRITY_REQUEST_TIMEOUT);
                    transient_status(status)
                }
                Err(error) => {
                    failure = integrity_failure(Err(&error), INTEGRITY_REQUEST_TIMEOUT);
                    transient_transport(&error)
                }
            };
            if !retryable || attempt == INTEGRITY_ATTEMPTS {
                return Err(anyhow!(
                    "document integrity failed: {failure} (rows from offset {offset}, \
                     {limit} per page{}, attempt {attempt} of {INTEGRITY_ATTEMPTS}, \
                     {}s elapsed)",
                    if deep { ", deep" } else { "" },
                    started.elapsed().as_secs()
                ));
            }
            tokio::time::sleep(INTEGRITY_RETRY_DELAY * attempt).await;
            attempt += 1;
        }
    }

    /// Send one JSON request to a door under `/app/api/projects/{id}/` and
    /// return the success body. A refusal reads
    /// `"{action} failed: {status}: {first line}"`.
    async fn door(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
        action: &str,
    ) -> Result<String> {
        let url = format!("{}/app/api/projects/{}/{path}", self.base, self.project_id);
        let mut request = self
            .client
            .request(method.clone(), &url)
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = send(request)
            .await
            .with_context(|| format!("{method} {url}"))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!("{action} failed: {status}: {}", first_line(&text)));
        }
        Ok(text)
    }

    /// Every document revision visible through the caller's Project lens.
    pub async fn list_documents(&self) -> Result<Vec<LiveDocumentSummary>> {
        let text = self
            .door(reqwest::Method::GET, "documents", None, "list documents")
            .await?;
        serde_json::from_str(&text).context("parse document inventory response")
    }

    /// The full live inventory is required to check for superseded revisions.
    pub(crate) async fn list_firm_documents(&self) -> Result<Vec<LiveDocumentSummary>> {
        #[derive(Deserialize)]
        struct FirmInventory {
            documents: Vec<LiveDocumentSummary>,
        }

        let text = self
            .door(
                reqwest::Method::GET,
                "documents?firm_inventory=true",
                None,
                "list Firm documents",
            )
            .await?;
        let inventory: FirmInventory =
            serde_json::from_str(&text).context("read the Firm document inventory")?;
        Ok(inventory.documents)
    }

    pub(crate) async fn handoff_preview(&self, recipient: Uuid) -> Result<serde_json::Value> {
        let path = format!("handoffs?recipient_person_id={recipient}");
        let body = self
            .door(
                reqwest::Method::GET,
                &path,
                None,
                "preview document handoff",
            )
            .await?;
        serde_json::from_str(&body).context("read handoff preview")
    }

    /// `GET /app/api/projects/{id}/service` — every Service on the Project.
    pub async fn list_service(&self) -> Result<Vec<model::project_service::ProjectService>> {
        let text = self
            .door(reqwest::Method::GET, "service", None, "list service")
            .await?;
        serde_json::from_str(&text).context("parse service response")
    }

    /// Project the repository's governing jurisdiction into Navigator.
    pub async fn put_jurisdiction(&self, code: &str) -> Result<()> {
        let url = format!(
            "{}/app/api/projects/{}/jurisdiction",
            self.base, self.project_id
        );
        self.client
            .put(url)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await?
            .error_for_status()
            .context("sync Project jurisdiction")?;
        Ok(())
    }

    /// `PUT /app/api/projects/{id}/pages` — replace the Project's stored
    /// Matter Pages with `pages`. Returns how many the server stored.
    pub async fn put_pages(&self, pages: &[rules::pages::PageEntry]) -> Result<usize> {
        let body = serde_json::json!({ "pages": pages });
        let text = self
            .door(
                reqwest::Method::PUT,
                "pages",
                Some(body),
                "store matter pages",
            )
            .await?;
        let body: serde_json::Value =
            serde_json::from_str(&text).context("parse matter pages response")?;
        Ok(body["pages"].as_array().map_or(0, Vec::len))
    }

    /// `PUT /app/api/projects/{id}/matter` — replace the Project's stored
    /// Matter Caption with `matter`; `None` removes it. Returns whether the
    /// server now holds one.
    pub async fn put_matter(&self, matter: Option<&word::matter::Matter>) -> Result<bool> {
        let body = serde_json::json!({ "matter": matter });
        let action = "store matter caption";
        let text = self
            .door(reqwest::Method::PUT, "matter", Some(body), action)
            .await?;
        let body: serde_json::Value =
            serde_json::from_str(&text).context("parse matter caption response")?;
        Ok(!body["matter"].is_null())
    }

    /// A client aimed at a test server, with no login lookup.
    #[cfg(test)]
    pub fn for_check_tests(base: impl Into<String>, project_id: Uuid) -> Self {
        Self {
            base: base.into(),
            token: "test-token".into(),
            client: reqwest::Client::new(),
            project_id,
            project_code: "acme".into(),
        }
    }

    /// Fetch one revision's bytes through the existing Project-scoped download
    /// route — the same cross-project and caller-lens guards the browser's
    /// download link applies. `reqwest`'s default client follows the redirect
    /// to a signed storage URL (production) transparently; `FsStorage`
    /// (local dev) streams bytes directly from the same route.
    pub async fn download_revision(&self, asset_id: Uuid) -> Result<Vec<u8>> {
        Ok(self
            .download_revision_response(asset_id)
            .await?
            .bytes()
            .await
            .context("read revision bytes")?
            .to_vec())
    }

    /// Open a revision response so the workspace sync can write it in chunks.
    pub(crate) async fn download_revision_response(
        &self,
        asset_id: Uuid,
    ) -> Result<reqwest::Response> {
        let url = format!(
            "{}/app/projects/{}/documents/{asset_id}/download",
            self.base, self.project_code
        );
        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(anyhow!(
                "download of revision {asset_id} failed: {status}: {}",
                first_line(&text)
            ));
        }
        Ok(response)
    }

    /// Fetch an Authority's archived bytes through its read door
    /// (`GET /app/api/authorities/{id}/archive`), gated like the write.
    pub async fn download_authority_archive(&self, authority_id: Uuid) -> Result<Vec<u8>> {
        let url = format!("{}/app/api/authorities/{authority_id}/archive", self.base);
        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(anyhow!(
                "download of authority {authority_id} failed: {status}: {}",
                first_line(&text)
            ));
        }
        Ok(response
            .bytes()
            .await
            .context("read authority archive bytes")?
            .to_vec())
    }

    /// Upload one revision from bytes already in memory — the archive
    /// command's own path, which has no file on disk to read (ENG-481).
    /// `metadata`, when present, is passed through to the asset row's own
    /// `metadata` column verbatim (a source repository's commit SHA, for
    /// instance); the content hash needs no separate field, since the
    /// server derives it from the bytes themselves.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_bytes(
        &self,
        filename: &str,
        bytes: &[u8],
        kind: &str,
        visibility: Option<&str>,
        description: Option<&str>,
        content_type: Option<&str>,
        slug: Option<&str>,
        metadata: Option<serde_json::Value>,
    ) -> Result<model::document_pointers::DocumentPointer> {
        self.upload_bytes_with_details(
            filename,
            bytes,
            kind,
            visibility,
            description,
            content_type,
            slug,
            metadata,
            None,
            None,
            &DocumentExecution::default(),
            None,
        )
        .await
    }

    /// Upload a revision with the structured OCR provenance fields. Routes
    /// by size: the buffered door for everything that fits its per-kind cap,
    /// the streaming lane above it (LAW-172) — one lane choice, made here,
    /// so no upload command needs to know the difference. `mail_provenance`,
    /// when present, stamps mail-message provenance on a buffered upload's
    /// asset row (LAW-470); the streaming session protocol does not carry
    /// it, so an oversized mail document files without the stamp.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_bytes_with_details(
        &self,
        filename: &str,
        bytes: &[u8],
        kind: &str,
        visibility: Option<&str>,
        description: Option<&str>,
        content_type: Option<&str>,
        slug: Option<&str>,
        metadata: Option<serde_json::Value>,
        derived_from: Option<serde_json::Value>,
        transcript_quality: Option<&str>,
        execution: &DocumentExecution,
        mail_provenance: Option<serde_json::Value>,
    ) -> Result<model::document_pointers::DocumentPointer> {
        model::documents::validate_onboarding_envelope(
            kind,
            execution.signing,
            execution.envelope_id,
        )
        .map_err(anyhow::Error::msg)?;
        validate_streaming_upload_size(bytes.len())?;
        // The conditional append's precondition (LAW-284): the chain head as
        // this upload starts. Restartable on the server's `409
        // head_conflict` below.
        let effective_slug = slug
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(filename);
        let mut expected = self
            .expected_head_for_upload(effective_slug, execution.review_head.as_ref())
            .await?;
        let lane = upload_lane_for(bytes.len(), kind);
        let mut restarts = 0_u32;
        loop {
            let result = match lane {
                UploadLane::Buffered => {
                    self.upload_bytes_buffered(
                        filename,
                        bytes,
                        kind,
                        visibility,
                        description,
                        content_type,
                        slug,
                        metadata.clone(),
                        derived_from.clone(),
                        transcript_quality,
                        execution,
                        expected.as_ref(),
                        mail_provenance.clone(),
                    )
                    .await
                }
                UploadLane::Streaming => {
                    self.upload_bytes_streaming(
                        filename,
                        bytes,
                        kind,
                        visibility,
                        description,
                        content_type,
                        slug,
                        metadata.clone(),
                        derived_from.clone(),
                        transcript_quality,
                        execution,
                        expected.as_ref(),
                    )
                    .await
                }
            };
            match result {
                Ok(pointer) => return Ok(pointer),
                Err(error) => {
                    let Some(conflict) = error.downcast_ref::<HeadConflict>() else {
                        return Err(error);
                    };
                    if execution.review_head.is_some() {
                        return Err(error.context("the selected document changed while filing; reconcile it before pushing"));
                    }
                    // The loser of the append race (LAW-284): adopt the
                    // server-named current head — no second read — and
                    // re-send once. The re-send carries the same bytes, so
                    // the server's own dedupe answers an upload whose bytes
                    // the live head already holds with the unchanged
                    // pointer; a second conflict is a terminal error, never
                    // a livelock.
                    if restarts >= UPLOAD_RESTART_ATTEMPTS {
                        return Err(anyhow!(
                            "upload of `{slug}` lost the expected-head race and its restart \
                             conflicted again: expected {expected_triple}, the server's current \
                             head is {current_triple} — reconcile with \
                             `navigator project gate --check` before retrying",
                            slug = conflict.slug,
                            expected_triple = head_triple_display(conflict.expected.as_ref()),
                            current_triple = head_triple_display(conflict.current.as_ref()),
                        ));
                    }
                    restarts += 1;
                    eprintln!(
                        "note: `{slug}` moved while this upload ran ({moved}); restarting \
                         once against the head the server named",
                        slug = conflict.slug,
                        moved = conflict.current.as_ref().map_or_else(
                            || "the chain no longer has a live head".to_string(),
                            |current| format!(
                                "its head is now {}",
                                head_triple_display(Some(current))
                            ),
                        ),
                    );
                    expected.clone_from(&conflict.current);
                }
            }
        }
    }

    async fn expected_head_for_upload(
        &self,
        slug: &str,
        review_head: Option<&ReviewHead>,
    ) -> Result<Option<ExpectedHead>> {
        Ok(match review_head {
            None => self.read_expected_head(slug).await,
            Some(ReviewHead::NewDocument) => match self.list_revisions(slug).await {
                Err(error) if error.is::<RevisionNotFound>() => None,
                Err(error) => return Err(error),
                Ok(_) => anyhow::bail!(
                    "the selected document now has a live revision; reconcile it before pushing"
                ),
            },
            Some(ReviewHead::Existing(expected)) => {
                let live = self.list_revisions(slug).await?;
                let current = live.revisions.first().filter(|revision| revision.operative);
                anyhow::ensure!(
                    current.is_some_and(|revision| revision.asset_id == expected.asset_id
                        && revision.version == expected.version as usize
                        && revision.sha256 == expected.sha256),
                    "the selected document's live revision changed; reconcile it before pushing"
                );
                Some(expected.clone())
            }
        })
    }

    /// The head of `slug`'s live chain, as a conditional append expects it
    /// (LAW-284). `None` when the chain has no live revision yet (a first
    /// upload has nothing to protect), when the newest row the caller sees
    /// is not operative (a deleted or lensed chain — the doors' own guards
    /// are the right surface there), or when the pre-read itself failed:
    /// without a head the append is exactly the unconditional one today's
    /// behavior defines, and the gate still audits the chain afterward.
    async fn read_expected_head(&self, slug: &str) -> Option<ExpectedHead> {
        let response = match self.list_revisions(slug).await {
            Ok(response) => response,
            Err(error) => {
                eprintln!(
                    "note: pre-read of `{slug}` failed ({error:#}); \
                     uploading without the expected-head guard"
                );
                return None;
            }
        };
        let head = response.revisions.first()?;
        if !head.operative {
            return None;
        }
        Some(ExpectedHead {
            asset_id: head.asset_id,
            version: u32::try_from(head.version).ok()?,
            sha256: head.sha256.clone(),
        })
    }

    /// The buffered upload: one base64 JSON request — the lane every upload
    /// fit until the streaming lane existed, unchanged.
    #[allow(clippy::too_many_arguments)]
    async fn upload_bytes_buffered(
        &self,
        filename: &str,
        bytes: &[u8],
        kind: &str,
        visibility: Option<&str>,
        description: Option<&str>,
        content_type: Option<&str>,
        slug: Option<&str>,
        metadata: Option<serde_json::Value>,
        derived_from: Option<serde_json::Value>,
        transcript_quality: Option<&str>,
        execution: &DocumentExecution,
        expected: Option<&ExpectedHead>,
        mail_provenance: Option<serde_json::Value>,
    ) -> Result<model::document_pointers::DocumentPointer> {
        validate_document_upload_size_in_bytes(kind, bytes.len())?;
        let effective_slug = slug
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(filename);
        model::documents::validate_document_slug(filename, effective_slug)
            .map_err(anyhow::Error::from)?;
        let mut body = serde_json::json!({
            "filename": filename,
            "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "content_type": model::documents::upload_content_type(content_type, filename),
            "kind": kind,
            "visibility": visibility.unwrap_or("internal"),
        });
        if let Some(description) = description.map(str::trim).filter(|value| !value.is_empty()) {
            body["description"] = serde_json::Value::String(description.to_string());
        }
        if let Some(slug) = slug.map(str::trim).filter(|value| !value.is_empty()) {
            body["slug"] = serde_json::Value::String(slug.to_string());
        }
        if let Some(metadata) = metadata {
            body["metadata"] = metadata;
        }
        if let Some(derived_from) = derived_from {
            body["derived_from"] = derived_from;
        }
        if let Some(transcript_quality) = transcript_quality {
            body["transcript_quality"] = serde_json::Value::String(transcript_quality.to_string());
        }
        if let Some(mail_provenance) = mail_provenance {
            body["mail_provenance"] = mail_provenance;
        }
        if let Some(expected_head) = expected {
            body["expected_head"] =
                serde_json::to_value(expected_head).context("serialize expected head")?;
        }
        execution.add_to(&mut body)?;
        let url = format!(
            "{}/app/api/projects/{}/documents",
            self.base, self.project_id
        );
        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {url}: upload outcome unknown; reconcile with `navigator project gate --check` before retrying"))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(UploadSessionExpired(self.base.clone()).into());
        }
        if !matches!(status.as_u16(), 200 | 201) {
            if status == reqwest::StatusCode::CONFLICT {
                if let Some(conflict) = head_conflict_of(effective_slug, expected, &text) {
                    return Err(conflict.into());
                }
            }
            return Err(anyhow!(
                "document upload failed: {status}: {}",
                first_line(&text)
            ));
        }
        serde_json::from_str(&text).context("parse document pointer response: upload may be filed; reconcile with `navigator project gate --check` before retrying")
    }

    /// Upload one revision through the streaming lane (LAW-172): open (or
    /// resume) a session, send the bytes one server-sized chunk per call at
    /// exactly the offset the server acknowledges, and complete. Resumable
    /// by construction — re-running the command re-opens the same session
    /// (same filename, size, and digest), re-syncs from the acknowledged
    /// offset, and never re-sends a byte the server already counted. Files
    /// through the same ingest as the buffered door, so the pointer and its
    /// revisions are identical.
    #[allow(clippy::too_many_arguments)]
    async fn upload_bytes_streaming(
        &self,
        filename: &str,
        bytes: &[u8],
        kind: &str,
        visibility: Option<&str>,
        description: Option<&str>,
        content_type: Option<&str>,
        slug: Option<&str>,
        metadata: Option<serde_json::Value>,
        derived_from: Option<serde_json::Value>,
        transcript_quality: Option<&str>,
        execution: &DocumentExecution,
        expected: Option<&ExpectedHead>,
    ) -> Result<model::document_pointers::DocumentPointer> {
        let effective_slug = slug
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(filename);
        let mut body = serde_json::json!({
            "filename": filename,
            "content_type": model::documents::upload_content_type(content_type, filename),
            "kind": kind,
            "visibility": visibility.unwrap_or("internal"),
            "declared_size": bytes.len(),
            "declared_sha256": model::documents::sha256_hex(bytes),
        });
        if let Some(description) = description.map(str::trim).filter(|value| !value.is_empty()) {
            body["description"] = serde_json::Value::String(description.to_string());
        }
        if let Some(slug) = slug.map(str::trim).filter(|value| !value.is_empty()) {
            body["slug"] = serde_json::Value::String(slug.to_string());
        }
        if let Some(metadata) = metadata {
            body["metadata"] = metadata;
        }
        if let Some(derived_from) = derived_from {
            body["derived_from"] = derived_from;
        }
        if let Some(transcript_quality) = transcript_quality {
            body["transcript_quality"] = serde_json::Value::String(transcript_quality.to_string());
        }
        execution.add_to(&mut body)?;
        let session_url = format!(
            "{}/app/api/projects/{}/documents/upload-session",
            self.base, self.project_id
        );
        let response = self
            .client
            .post(&session_url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {session_url}: session open outcome unknown"))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(UploadSessionExpired(self.base.clone()).into());
        }
        if !matches!(status.as_u16(), 200 | 201) {
            return Err(anyhow!(
                "streaming upload failed to open a session: {status}: {}",
                first_line(&text)
            ));
        }
        let session: StreamingSessionStatus =
            serde_json::from_str(&text).context("parse upload session response")?;
        let session_id = session.id;
        self.stream_upload_chunks(bytes, session).await?;

        let complete_url = format!(
            "{}/app/api/projects/{}/documents/upload-session/complete",
            self.base, self.project_id
        );
        // The conditional append rides the completion — the moment the bytes
        // are actually filed (LAW-284); the session's open and chunk calls
        // are resumable and stage nothing on the chain.
        let mut complete_body = serde_json::json!({ "session_id": session_id });
        if let Some(expected_head) = expected {
            complete_body["expected_head"] =
                serde_json::to_value(expected_head).context("serialize expected head")?;
        }
        let response = self
            .client
            .post(&complete_url)
            .bearer_auth(&self.token)
            .json(&complete_body)
            .send()
            .await
            .with_context(|| {
                format!(
                    "POST {complete_url}: completion outcome unknown; re-running \
                     the command resumes from the acknowledged offset"
                )
            })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(UploadSessionExpired(self.base.clone()).into());
        }
        if !matches!(status.as_u16(), 200 | 201) {
            if status == reqwest::StatusCode::CONFLICT {
                if let Some(conflict) = head_conflict_of(effective_slug, expected, &text) {
                    return Err(conflict.into());
                }
            }
            return Err(anyhow!(
                "streaming upload completion failed: {status}: {} — the session \
                 kept its progress; re-run the command to retry",
                first_line(&text)
            ));
        }
        serde_json::from_str(&text).context(
            "parse document pointer response: upload may be filed; reconcile with \
             `navigator project gate --check` before retrying",
        )
    }

    async fn stream_upload_chunks(
        &self,
        bytes: &[u8],
        mut session: StreamingSessionStatus,
    ) -> Result<()> {
        let session_id = session.id;
        let mut offset = usize::try_from(session.received_bytes)
            .context("upload offset exceeds addressable memory")?;

        // A 409 means the server stands at a different offset than this run
        // assumed — a lost acknowledgement, or a chunk sized for a stale
        // session view. Re-sync from the status door and continue; after a
        // few consecutive refusals the mismatch is real, so fail with the
        // offset named instead of looping.
        let mut resyncs = 0_u32;
        while offset < bytes.len() {
            let chunk_len = usize::try_from(session.chunk_size.max(1))
                .context("upload chunk size exceeds addressable memory")?;
            let end = offset.saturating_add(chunk_len).min(bytes.len());
            let chunk = &bytes[offset..end];
            let chunk_url = format!(
                "{}/app/api/projects/{}/documents/upload-session/chunk",
                self.base, self.project_id
            );
            let response = self
                .client
                .post(&chunk_url)
                .bearer_auth(&self.token)
                .json(&serde_json::json!({
                    "session_id": session_id,
                    "offset": offset,
                    "content_base64":
                        base64::engine::general_purpose::STANDARD.encode(chunk),
                }))
                .send()
                .await
                .with_context(|| {
                    format!(
                        "POST {chunk_url}: chunk {offset} outcome unknown; \
                         re-running the command resumes from the acknowledged offset"
                    )
                })?;
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(UploadSessionExpired(self.base.clone()).into());
            }
            if status == reqwest::StatusCode::CONFLICT {
                resyncs += 1;
                if resyncs > 4 {
                    return Err(anyhow!(
                        "the server refused the chunk at offset {offset} repeatedly; \
                         re-run the command to resume from the acknowledged offset"
                    ));
                }
                session = self.upload_session_status(session_id).await?;
                offset = usize::try_from(session.received_bytes)
                    .context("upload offset exceeds addressable memory")?;
                continue;
            }
            if status == reqwest::StatusCode::GONE {
                return Err(anyhow!(
                    "the upload session expired mid-upload; re-run the command \
                     to open a new one (progress is not recoverable)"
                ));
            }
            if !status.is_success() {
                return Err(anyhow!(
                    "chunk at offset {offset} failed: {status}: {} — re-run the \
                     command to resume from the acknowledged offset",
                    first_line(&text)
                ));
            }
            let ack: StreamingSessionStatus =
                serde_json::from_str(&text).context("parse upload session acknowledgement")?;
            let acknowledged = usize::try_from(ack.received_bytes)
                .context("upload acknowledgement exceeds addressable memory")?;
            if acknowledged <= offset && end < bytes.len() {
                return Err(anyhow!(
                    "the server acknowledged {} bytes after the chunk at offset \
                     {offset}; re-run the command to resume",
                    ack.received_bytes
                ));
            }
            offset = acknowledged;
        }

        Ok(())
    }

    /// Read one streaming upload session's status — the resume point and the
    /// chunk size the server is enforcing.
    async fn upload_session_status(&self, session_id: Uuid) -> Result<StreamingSessionStatus> {
        let url = format!(
            "{}/app/api/projects/{}/documents/upload-session/status",
            self.base, self.project_id
        );
        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "session_id": session_id }))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(anyhow!(
                "the streaming upload session is gone (completed or expired); \
                 re-run the command to open a new one"
            ));
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(UploadSessionExpired(self.base.clone()).into());
        }
        if !status.is_success() {
            return Err(anyhow!(
                "upload session status failed: {status}: {}",
                first_line(&text)
            ));
        }
        serde_json::from_str(&text).context("parse upload session status")
    }

    /// Reconcile the desired pointer visibility through Navigator's API.
    pub async fn set_visibility(&self, asset_id: Uuid, visibility: &str) -> Result<()> {
        let body = serde_json::json!({ "visibility": visibility });
        self.patch_document(asset_id, body, "visibility").await?;
        Ok(())
    }

    /// File the document in `folder` (LAW-241); `None` is an explicit clear
    /// back to the kind's default placement. `null` on the wire carries the
    /// clear — the PATCH door's tri-state folder field needs the field
    /// present, not absent.
    pub async fn set_folder(&self, asset_id: Uuid, folder: Option<&str>) -> Result<()> {
        let body = serde_json::json!({ "folder": folder });
        self.patch_document(asset_id, body, "folder").await?;
        Ok(())
    }

    /// Set `slug` on a row that has none. `kind`, when set, is written in the
    /// same request. `dry_run` asks the server to validate and change nothing.
    pub async fn assign_slug(
        &self,
        asset_id: Uuid,
        slug: &str,
        kind: Option<&str>,
        dry_run: bool,
    ) -> Result<serde_json::Value> {
        let mut body = serde_json::json!({ "slug": slug, "dry_run": dry_run });
        if let Some(kind) = kind {
            body["kind"] = serde_json::Value::String(kind.to_string());
        }
        document_json(&self.patch_document(asset_id, body, "slug").await?, "slug")
    }

    /// Replace a legacy kind the asset lane rejects on a row and its chain.
    /// `dry_run` asks the server to validate and change nothing.
    pub async fn reclassify_kind(
        &self,
        asset_id: Uuid,
        kind: &str,
        dry_run: bool,
    ) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "kind": kind, "dry_run": dry_run });
        document_json(&self.patch_document(asset_id, body, "kind").await?, "kind")
    }

    /// Change a chain from one accepted kind to another.
    /// `dry_run` asks the server to validate and change nothing.
    pub async fn reclassify_accepted_kind(
        &self,
        asset_id: Uuid,
        kind: &str,
        dry_run: bool,
    ) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "kind": kind, "dry_run": dry_run });
        self.document_command(asset_id, "reclassify", Some(body))
            .await
    }

    /// Move the row's document identity to `new_slug`, across its whole chain.
    /// `dry_run` asks the server to validate and change nothing.
    pub async fn reslug(
        &self,
        asset_id: Uuid,
        new_slug: &str,
        dry_run: bool,
    ) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "slug": new_slug, "reslug": true, "dry_run": dry_run });
        document_json(
            &self.patch_document(asset_id, body, "reslug").await?,
            "reslug",
        )
    }

    /// Restore a missing storage object from a same-hash sibling.
    pub async fn repair_storage(&self, asset_id: Uuid, dry_run: bool) -> Result<serde_json::Value> {
        let text = self
            .door(
                reqwest::Method::POST,
                &format!("documents/{asset_id}/storage"),
                Some(serde_json::json!({ "dry_run": dry_run })),
                "document repair",
            )
            .await?;
        document_json(&text, "repair")
    }

    /// `PATCH` one document row; a refusal names `field`.
    async fn patch_document(
        &self,
        asset_id: Uuid,
        body: serde_json::Value,
        field: &str,
    ) -> Result<String> {
        self.door(
            reqwest::Method::PATCH,
            &format!("documents/{asset_id}"),
            Some(body),
            &format!("document {field}"),
        )
        .await
    }

    /// POST one command (`reclassify`, `delete`, `restore`, `hold`) for the
    /// document identity `asset_id` belongs to, and return the server's JSON.
    async fn document_command(
        &self,
        asset_id: Uuid,
        verb: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let text = self
            .door(
                reqwest::Method::POST,
                &format!("documents/{asset_id}/{verb}"),
                body,
                &format!("document {verb}"),
            )
            .await?;
        document_json(&text, verb)
    }

    /// Soft-delete the document `asset_id` belongs to for 180 days, recording
    /// the source commit that removed its pointer.
    pub async fn soft_delete(&self, asset_id: Uuid, commit_sha: &str) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "commit_sha": commit_sha });
        self.document_command(asset_id, "delete", Some(body)).await
    }

    /// Soft-delete a mistaken document chain that has no pointer-removal commit.
    pub async fn retire(&self, asset_id: Uuid) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "manual": true });
        self.document_command(asset_id, "delete", Some(body)).await
    }

    /// Restore a soft-deleted document with its revision history.
    pub async fn restore(&self, asset_id: Uuid) -> Result<serde_json::Value> {
        self.document_command(asset_id, "restore", None).await
    }

    /// Place (`held`) or release a Legal Hold on the document's chain.
    pub async fn set_legal_hold(&self, asset_id: Uuid, held: bool) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "held": held });
        self.document_command(asset_id, "hold", Some(body)).await
    }

    /// File one inbound message's attachments into the matter
    /// (`POST /app/api/projects/{id}/mail/file`, #517). Entirely
    /// server-side: only this JSON response travels back, never the
    /// attachment bytes.
    pub async fn file_mail(
        &self,
        message_id: Uuid,
        kind: &str,
        visibility: &str,
        dry_run: bool,
    ) -> Result<MailFileResponse> {
        let body = serde_json::json!({
            "message_id": message_id,
            "kind": kind,
            "visibility": visibility,
            "dry_run": dry_run,
        });
        let text = self
            .door(
                reqwest::Method::POST,
                "mail/file",
                Some(body),
                &format!("filing message {message_id}"),
            )
            .await?;
        serde_json::from_str(&text).context("parse mail-file response")
    }
}

/// One attachment as `POST /app/api/projects/{id}/mail/file` reports it,
/// filed or not.
#[derive(Debug, Deserialize)]
pub struct MailFileAttachment {
    pub filename: String,
    pub content_type: String,
    pub size_bytes: usize,
}

#[derive(Debug, Deserialize)]
pub struct MailFileResponse {
    pub attachments: Vec<MailFileAttachment>,
    /// One pointer per filed attachment, in message-part order. Empty on a
    /// dry run, or when the message carried no attachments.
    pub filed: Vec<model::document_pointers::DocumentPointer>,
}

/// Refuse a document over the shared maximum before it is encoded or sent.
///
/// Every upload this CLI makes routes through here, not just the one that
/// has a file to stat: [`archive_repository`] builds its zip in memory, and a
/// repository snapshot is the payload most likely to run past the limit. A
/// request carrying more than [`MAX_DOCUMENT_UPLOAD_REQUEST_BYTES`] never
/// reaches the door's own size check at all — it dies at the framework's
/// body cap and reports a raw buffering error, which is the failure ENG-602
/// set out to replace.
///
/// [`MAX_DOCUMENT_UPLOAD_REQUEST_BYTES`]: model::documents::MAX_DOCUMENT_UPLOAD_REQUEST_BYTES
fn validate_document_upload_size_in_bytes(kind: &str, actual: usize) -> Result<()> {
    if actual > model::documents::max_document_upload_bytes(kind) {
        return Err(anyhow!(
            model::documents::document_upload_size_message_for_kind(kind, actual)
        ));
    }
    Ok(())
}

fn document_file_size(file: &Path) -> Result<usize> {
    usize::try_from(
        file.metadata()
            .with_context(|| format!("read metadata for {}", file.display()))?
            .len(),
    )
    .context("document size exceeds the addressable range")
}

fn validate_document_upload_size(kind: &str, file: &Path) -> Result<()> {
    validate_document_upload_size_in_bytes(kind, document_file_size(file)?)
}

fn validate_streaming_upload_size(actual: usize) -> Result<()> {
    if actual > model::documents::MAX_STREAMING_UPLOAD_BYTES {
        return Err(anyhow!(
            "{}",
            model::documents::streaming_upload_size_message(actual)
        ));
    }
    Ok(())
}

/// Refuse an editor's lock file, temporary save, or folder metadata before
/// anything is read or sent: it is never a document.
pub fn refuse_editor_artifact(file: &Path) -> Result<()> {
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match model::editor_files::classify(&name) {
        Some(artifact) => Err(anyhow!("refusing {}: {}", file.display(), artifact.rule())),
        None => Ok(()),
    }
}

/// `navigator site document upload --project <code> --file … --kind …`
/// — file a local document into a matter through the REST door
/// (`POST /app/api/projects/{id}/documents`). `--kind` is required and must
/// be an asset-lane classification; the CLI does not default it.
#[allow(clippy::too_many_arguments)]
pub async fn document_upload(
    host: Option<&str>,
    project_code: &str,
    file: &Path,
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    slug: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
) -> ExitCode {
    document_upload_landing(
        host,
        project_code,
        file,
        kind,
        visibility,
        description,
        content_type,
        slug,
        transcript_quality,
        execution,
        folder,
        false,
    )
    .await
}

/// The single-file upload followed by opt-in protected pointer landing.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn document_upload_landing(
    host: Option<&str>,
    project_code: &str,
    file: &Path,
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    slug: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
    land: bool,
) -> ExitCode {
    if let Err(error) = refuse_editor_artifact(file) {
        eprintln!("navigator site document upload: {error}");
        return ExitCode::FAILURE;
    }
    if let Err(error) = model::documents::validate_onboarding_envelope(
        kind,
        execution.signing,
        execution.envelope_id,
    ) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    document_upload_from(
        Path::new("."),
        host,
        project_code,
        file,
        kind,
        visibility,
        description,
        content_type,
        slug,
        transcript_quality,
        execution,
        folder,
        land,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn document_upload_from(
    root: &Path,
    host: Option<&str>,
    project_code: &str,
    file: &Path,
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    slug: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
    land: bool,
) -> ExitCode {
    run(async {
        if transcript_quality.is_some() && kind != "transcript" {
            return Err(anyhow!("--quality is valid only with --kind transcript"));
        }
        let target = crate::upload_slug::resolve(root, project_code, file, slug)?;
        let landing = if land {
            let root = crate::projects::pointer_land::require_checkout(&target.root)?;
            let manifest =
                crate::projects::manifest::read(&root).context("read Project manifest")?;
            anyhow::ensure!(
                manifest.project.as_deref() == Some(project_code),
                "the document does not belong to this checkout"
            );
            if let (Some(provided), Some(declared)) = (host, manifest.host.as_deref()) {
                anyhow::ensure!(
                    crate::credentials::base_url(provided)
                        == crate::credentials::base_url(declared),
                    "the selected host differs from the Project checkout"
                );
            }
            Some((root, manifest.host))
        } else {
            None
        };
        let host = host.or_else(|| landing.as_ref().and_then(|(_, host)| host.as_deref()));
        validate_streaming_upload_size(document_file_size(&target.file)?)?;
        let bytes = crate::files::read(&target.file)?;
        let client = DocumentClient::connect(host, project_code).await?;
        file_upload_target(
            &client,
            project_code,
            &target,
            &bytes,
            kind,
            visibility,
            description,
            content_type,
            transcript_quality,
            execution,
            folder,
        )
        .await?;
        if let Some((root, _)) = landing {
            let name = target
                .slug
                .as_deref()
                .or_else(|| target.file.file_name().and_then(std::ffi::OsStr::to_str))
                .context("the document has no stable pointer path")?;
            let pointer = crate::document_sync::pointer_path_for_slug(&root, Path::new(name));
            crate::projects::pointer_land::land(&root, &[pointer]).await?;
        }
        Ok(())
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn file_upload_target(
    client: &DocumentClient,
    project_code: &str,
    target: &crate::upload_slug::UploadTarget,
    bytes: &[u8],
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
) -> Result<()> {
    if transcript_quality.is_some() && kind != "transcript" {
        return Err(anyhow!("--quality is valid only with --kind transcript"));
    }
    let (root, file, slug) = (
        target.root.as_path(),
        target.file.as_path(),
        target.slug.as_deref(),
    );
    if let Some(notice) = &target.notice {
        eprintln!("{notice}");
    }
    // The matter folder the bytes are kept in: `--folder`, else the one
    // `--file` already sits in (LAW-189).
    let requested_folder = folder.clone();
    let folder = folder.or_else(|| {
        let documents =
            std::fs::canonicalize(root.join(crate::document_sync::DOCUMENT_DIRECTORY)).ok()?;
        let canonical = std::fs::canonicalize(file).ok()?;
        crate::document_layout::folder_of(canonical.strip_prefix(documents).ok()?)
    });
    let mut pointer = client
        .upload_bytes_with_details(
            crate::files::name(file)?,
            bytes,
            kind,
            visibility,
            description,
            content_type,
            slug,
            None,
            None,
            transcript_quality,
            execution,
            None,
        )
        .await?;
    if let Some(folder) = folder {
        pointer.folder = crate::document_layout::recorded_folder(&pointer.kind, folder);
    }
    // Identical bytes file no new revision, so the upload alone leaves the
    // live row's folder as it was. An explicit `--folder` is the lawyer's
    // word for where the document belongs: set it on the row (LAW-527).
    if let Some(folder) = requested_folder {
        client
            .set_folder(pointer.current_version.asset_id, Some(folder.as_str()))
            .await?;
    }
    if let Some(notice) = visibility_mismatch_notice(
        visibility,
        &pointer.visibility,
        pointer.current_version.asset_id,
    ) {
        eprintln!("{notice}");
    }
    if crate::projects::manifest::read(root)
        .and_then(|manifest| manifest.project)
        .as_deref()
        == Some(project_code)
    {
        let filename = crate::files::name(file)?;
        let document_slug = slug.unwrap_or(filename);
        let pointer_path =
            crate::document_sync::write_uploaded_pointer(root, document_slug, &pointer)?;
        println!(
            "staged {}; landing requires --land or project repository push",
            pointer_path.display()
        );
    }
    print!("{}", pointer.to_yaml()?);
    Ok(())
}

/// Upload a directory using the supported browser login once if the session expires.
#[allow(clippy::too_many_arguments)]
pub async fn document_upload_directory(
    host: Option<&str>,
    project_code: &str,
    dir: &Path,
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
) -> ExitCode {
    if let Err(error) = model::documents::validate_onboarding_envelope(
        kind,
        execution.signing,
        execution.envelope_id,
    ) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    document_upload_directory_from(
        Path::new("."),
        host,
        project_code,
        dir,
        kind,
        visibility,
        description,
        content_type,
        transcript_quality,
        execution,
        folder,
        &pause_for_sign_in,
    )
    .await
}

/// Renew an expired session once in the middle of a batch.
fn pause_for_sign_in(base: String) -> BoxFuture<'static, Result<()>> {
    async move {
        eprintln!("Session expired; pausing the batch for sign-in once.");
        resumes_after(crate::login::run_login(&base, false).await)
    }
    .boxed()
}

fn resumes_after(sign_in: ExitCode) -> Result<()> {
    anyhow::ensure!(
        sign_in == ExitCode::SUCCESS,
        "sign-in did not complete; remaining files are unfiled"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn document_upload_directory_from(
    root: &Path,
    host: Option<&str>,
    project_code: &str,
    dir: &Path,
    kind: &str,
    visibility: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
    transcript_quality: Option<&str>,
    execution: &DocumentExecution,
    folder: Option<model::document_pointers::Folder>,
    login: &(dyn Fn(String) -> BoxFuture<'static, Result<()>> + Sync),
) -> ExitCode {
    run(async {
        let dir = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            root.join(dir)
        };
        let files = crate::upload_slug::directory_files(&dir)?;
        let mut table = Table::new();
        table.set_header(["File", "Outcome"]);
        let mut completed = std::collections::HashMap::<String, std::path::PathBuf>::new();
        let mut uncertain = std::collections::HashMap::<String, std::path::PathBuf>::new();
        let mut slugs = std::collections::HashSet::new();
        let mut login_attempted = false;
        let mut auth_stopped = false;
        let mut failed = 0usize;
        for file in files {
            let prepared = (|| -> Result<_> {
                let mut target = crate::upload_slug::resolve(root, project_code, &file, None)?;
                let filename = crate::files::name(&target.file)?;
                let slug = target.slug.get_or_insert_with(|| filename.to_string());
                // The upload door trims an explicit slug. Detect identities on that same spelling.
                if target.notice.is_some() && slug.trim() != slug {
                    return Err(anyhow!(
                        "pointer slug has surrounding whitespace; reslug before uploading"
                    ));
                }
                *slug = slug.trim().to_string();
                model::documents::validate_document_slug(filename, slug)?;
                validate_streaming_upload_size(document_file_size(&target.file)?)?;
                let bytes = crate::files::read(&target.file)?;
                Ok((target, bytes))
            })();
            let (target, bytes) = match prepared {
                Ok(value) => value,
                Err(error) => {
                    failed += 1;
                    table.add_row([file.display().to_string(), format!("unfiled: {error:#}")]);
                    continue;
                }
            };
            let digest = model::documents::sha256_hex(&bytes);
            if let Some(original) = completed.get(&digest) {
                table.add_row([
                    file.display().to_string(),
                    format!("duplicate of {}", original.display()),
                ]);
                continue;
            }
            if let Some(original) = uncertain.get(&digest) {
                failed += 1;
                table.add_row([
                    file.display().to_string(),
                    format!(
                        "unfiled: same bytes as unsuccessful {}; reconcile before retrying",
                        original.display()
                    ),
                ]);
                continue;
            }
            if !slugs.insert(target.slug.clone()) {
                failed += 1;
                table.add_row([file.display().to_string(), "unfiled: slug collision".into()]);
                continue;
            }
            let result = loop {
                if auth_stopped {
                    break Err(anyhow!("sign-in required; batch paused"));
                }
                let result = async {
                    // Reload on every file and after login; never reuse an expired bearer.
                    let client = DocumentClient::connect(host, project_code).await?;
                    file_upload_target(
                        &client,
                        project_code,
                        &target,
                        &bytes,
                        kind,
                        visibility,
                        description,
                        content_type,
                        transcript_quality,
                        execution,
                        folder.clone(),
                    )
                    .await
                }
                .await;
                let Some(expired) = result
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<UploadSessionExpired>())
                else {
                    break result;
                };
                if login_attempted {
                    auth_stopped = true;
                    break result;
                }
                login_attempted = true;
                if let Err(error) = Box::pin(login(expired.0.clone())).await {
                    auth_stopped = true;
                    break Err(error);
                }
            };
            match result {
                Ok(()) => {
                    completed.insert(digest, file.clone());
                    table.add_row([file.display().to_string(), "filed".into()]);
                }
                Err(error) => {
                    uncertain.insert(digest, file.clone());
                    failed += 1;
                    table.add_row([file.display().to_string(), format!("unfiled: {error:#}")]);
                }
            }
        }
        println!("{table}");
        if failed != 0 {
            return Err(anyhow!(
                "{failed} file(s) remain unfiled; successful uploads are preserved"
            ));
        }
        Ok(())
    })
    .await
}

/// `navigator site document transcribe <pointer>` — locally OCR the current
/// source revision and file its linked transcript under a stable Project slug.
pub async fn document_transcribe(pointer_path: &Path, text_file: Option<&Path>) -> ExitCode {
    document_transcribe_from(Path::new("."), pointer_path, text_file).await
}

fn read_reviewed_transcript(path: &Path) -> Result<String> {
    validate_document_upload_size("transcript", path)?;
    let transcript = std::fs::read_to_string(path)
        .with_context(|| format!("read reviewed UTF-8 transcript {}", path.display()))?;
    if transcript.trim().is_empty() {
        return Err(anyhow!("the reviewed transcript is empty"));
    }
    Ok(transcript)
}

async fn document_transcribe_from(
    root: &Path,
    pointer_path: &Path,
    text_file: Option<&Path>,
) -> ExitCode {
    run(async {
        let manifest = crate::projects::manifest::read(root)
            .ok_or_else(|| anyhow!("no navigator.yaml in the current directory"))?;
        let host = manifest
            .host
            .as_deref()
            .filter(|host| !host.trim().is_empty())
            .ok_or_else(|| anyhow!("navigator.yaml names no host"))?;
        let project = manifest
            .project
            .as_deref()
            .filter(|project| !project.trim().is_empty())
            .ok_or_else(|| anyhow!("navigator.yaml names no project.name"))?;
        let pointer_path = if pointer_path.is_absolute() {
            pointer_path.to_path_buf()
        } else {
            root.join(pointer_path)
        };
        let source_slug = crate::document_read::slug_from_pointer(root, &pointer_path)?;
        let pointer_path =
            crate::document_sync::pointer_path_for_slug(root, Path::new(&source_slug));
        let pointer = crate::document_sync::read_pointer(&pointer_path)?
            .ok_or_else(|| anyhow!("{} does not exist", pointer_path.display()))?;
        let media = crate::media_transcribe::known_format(Path::new(&source_slug)).is_some();
        if !media && !source_slug.to_ascii_lowercase().ends_with(".pdf") {
            return Err(anyhow!(
                "transcribe requires a PDF or supported recording pointer"
            ));
        }
        let reviewed = text_file.map(read_reviewed_transcript).transpose()?;
        if media {
            anyhow::ensure!(
                pointer.visibility == "internal",
                "the source recording must be internal"
            );
            let text = reviewed.as_deref().context(
                "run transcribe-media locally, then pass the reviewed text using --text-file",
            )?;
            crate::media_transcribe::verify_review(text, &pointer.current_version.sha256)?;
        }
        let client = DocumentClient::connect(Some(host), project).await?;
        let revisions = client.list_revisions(&source_slug).await?;
        let source = source_revision(&pointer.current_version, &revisions.revisions)?;
        if media {
            anyhow::ensure!(
                source.visibility == "internal",
                "the live source recording must be internal"
            );
        }
        let (transcript, quality, description) = if let Some(transcript) = reviewed {
            let description = if media {
                "Reviewed against the source recording."
            } else {
                "Reviewed against the source scan."
            };
            (transcript, "proofread", description)
        } else {
            let bytes = client.download_revision(source.asset_id).await?;
            let digest = model::documents::sha256_hex(&bytes);
            if digest != source.sha256 {
                return Err(anyhow!(
                    "downloaded source bytes do not match the pointer SHA-256"
                ));
            }
            (
                document_text::ocr::transcribe_pdf(&bytes)?,
                "machine",
                "Machine-generated OCR; verify quotations against the source scan.",
            )
        };
        let filed = upload_transcript(
            &client,
            &source_slug,
            source,
            &transcript,
            quality,
            description,
        )
        .await?;
        if media {
            crate::document_sync::validate_upload_receipt(&filed, transcript.as_bytes())?;
            let slug = transcript_slug(&source_slug)?;
            crate::document_sync::write_uploaded_pointer(root, &slug, &filed)?;
        }
        print!("{}", filed.to_yaml()?);
        Ok(())
    })
    .await
}

async fn upload_transcript(
    client: &DocumentClient,
    source_slug: &str,
    source: &RevisionSummary,
    transcript: &str,
    quality: &str,
    description: &str,
) -> Result<model::document_pointers::DocumentPointer> {
    let stem = Path::new(source_slug)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| anyhow!("source document slug has no filename stem"))?;
    let filename = format!("{stem}.transcript.md");
    let transcript_slug = transcript_slug(source_slug)?;
    let derived_from = serde_json::json!({
        "document_id": source.asset_id,
        "version": source.version,
        "sha256": source.sha256,
    });
    client
        .upload_bytes_with_details(
            &filename,
            transcript.as_bytes(),
            "transcript",
            Some("internal"),
            Some(description),
            Some("text/markdown; charset=utf-8"),
            Some(&transcript_slug),
            None,
            Some(derived_from),
            Some(quality),
            &DocumentExecution::default(),
            None,
        )
        .await
}

fn transcript_slug(source_slug: &str) -> Result<String> {
    if crate::media_transcribe::known_format(Path::new(source_slug)).is_some() {
        return Ok(format!("transcripts/{source_slug}.transcript.md"));
    }
    document_text::ocr::transcript_slug(source_slug)
}

fn source_revision<'a>(
    pointer: &model::document_pointers::PointerVersion,
    revisions: &'a [RevisionSummary],
) -> Result<&'a RevisionSummary> {
    let source = revisions
        .iter()
        .find(|revision| revision.asset_id == pointer.asset_id)
        .ok_or_else(|| {
            anyhow!("source document's Pointer revision is no longer on the live document chain")
        })?;
    if !source.operative || source.version != pointer.version || source.sha256 != pointer.sha256 {
        return Err(anyhow!(
            "source document's Pointer is stale; run `navigator project gate --check` before transcribing"
        ));
    }
    Ok(source)
}

/// `navigator site document slug <asset_id> --project <code> --slug …`
/// — set a slug on a live row that has none.
pub async fn document_slug(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    slug: &str,
    kind: Option<&str>,
    dry_run: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client.assign_slug(asset_id, slug, kind, dry_run).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        if let Some(stored) = body["kind"].as_str().filter(|stored| !is_asset_kind(stored)) {
            eprintln!(
                "warning: kind `{stored}` is not an accepted document kind, and the gate will reject \
                 this row's pointer; replace it with `navigator site document kind {asset_id} \
                 --project {project_code} --kind <kind>`"
            );
        }
        Ok(())
    })
    .await
}

fn is_asset_kind(kind: &str) -> bool {
    rules::kind::Kind::parse(kind).is_some_and(|parsed| parsed.valid_for(rules::kind::Lane::Asset))
}

/// `navigator site document kind <asset_id> --project <code> --kind …`
/// — replace a legacy kind the asset lane rejects on a live row.
pub async fn document_kind(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    kind: &str,
    dry_run: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client.reclassify_kind(asset_id, kind, dry_run).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        Ok(())
    })
    .await
}

/// `navigator site document reclassify <asset_id> --project <code> --kind …`
/// — change a live chain from one accepted kind to another.
pub async fn document_reclassify(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    kind: &str,
    dry_run: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client
            .reclassify_accepted_kind(asset_id, kind, dry_run)
            .await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        Ok(())
    })
    .await
}

/// Record a lawyer's review of a manually exported Dropbox Sign retainer.
pub async fn document_verify_dropbox_sign(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    file: &Path,
    review: &crate::matter_site::DropboxSignReview,
) -> ExitCode {
    run(async {
        let bytes = tokio::fs::read(file)
            .await
            .context("read the signed export")?;
        anyhow::ensure!(
            bytes.starts_with(b"%PDF-"),
            "the signed export must be a PDF"
        );
        let mut body = serde_json::to_value(review)?;
        body["sha256"] = serde_json::json!(model::documents::sha256_hex(&bytes));
        let client = DocumentClient::connect(host, project_code).await?;
        let result = client
            .document_command(asset_id, "verify-dropbox-sign", Some(body))
            .await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    })
    .await
}

/// An upload that matches the live revision's bytes files nothing, so the
/// row keeps the visibility it already had. Say so rather than print a pointer
/// that quietly disagrees with `--visibility` (LAW-102).
fn visibility_mismatch_notice(
    requested: Option<&str>,
    filed: &str,
    asset_id: Uuid,
) -> Option<String> {
    // Match to fixed labels before formatting; no caller-supplied string is returned or logged.
    let requested = match requested {
        Some("client") if filed != "client" => "client",
        Some("internal") if filed != "internal" => "internal",
        Some(other) if other != filed => "unrecognized",
        _ => return None,
    };
    let filed = match filed {
        "client" => "client",
        "internal" => "internal",
        _ => "unrecognized",
    };
    Some(format!(
        "warning: the document is filed as `{filed}`, not `{requested}`: identical bytes under          this slug file no new revision, so the existing visibility stays; change it with          `navigator site document visibility {asset_id} --visibility {requested}`"
    ))
}

/// The slug a file under the checkout's `documents/` folder files as when no
/// `--slug` is given: its path below `documents/`, so
/// `documents/onboarding/letter.pdf` is `onboarding/letter.pdf` and its
/// pointer lands at the mirrored `blobs/onboarding/letter.pdf.yaml` (LAW-102). `None` for a file at the
/// `documents/` root or outside it, which keep the filename as the slug.
#[must_use]
pub fn slug_from_documents_folder(root: &Path, file: &Path) -> Option<String> {
    // Canonical first, so the on-disk case and any `..` agree; the typed path
    // is the fallback for a file that does not exist yet.
    let relative = (|| {
        let root = std::fs::canonicalize(root).ok()?;
        let file = std::fs::canonicalize(file).ok()?;
        file.strip_prefix(root).ok().map(Path::to_path_buf)
    })()
    .or_else(|| file.strip_prefix(root).ok().map(Path::to_path_buf));
    let relative = relative.unwrap_or_else(|| file.to_path_buf());
    let parts: Vec<&str> = relative
        .components()
        .filter(|part| !matches!(part, std::path::Component::CurDir))
        .map(|part| match part {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    // A matter folder — including a fixed `Work Product` subfolder, whose
    // name spans two components (LAW-215) — is where the bytes live, not
    // part of the slug (LAW-189).
    if let Some(prefix) = documents_folder_prefix_len(&parts) {
        return Some(parts[1 + prefix..].join("/"));
    }
    if parts.len() > 2 && parts[0] == "documents" {
        return Some(parts[1..].join("/"));
    }
    None
}

/// How many leading components of `parts` spell a matter folder's name —
/// two for a fixed `Work Product` subfolder (LAW-215), one for every other.
/// The longest match wins, so `Work Product/Research (Work Product)/` never
/// degrades to its bare parent.
fn documents_folder_prefix_len(parts: &[&str]) -> Option<usize> {
    // Folder names are spelled below `documents/`; the leading component is
    // the checkout's documents root itself.
    if parts.first() != Some(&"documents") {
        return None;
    }
    let segments = &parts[1..];
    model::document_pointers::MatterFolder::ALL
        .iter()
        .filter_map(|folder| {
            let names: Vec<&str> = folder.as_str().split('/').collect();
            (segments.len() > names.len() && segments[..names.len()] == names[..])
                .then_some(names.len())
        })
        .max()
}

/// `navigator site document visibility <asset_id> --project <code> --visibility …`
/// — change who can see a filed revision, without filing a new one.
pub async fn document_visibility(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    visibility: &str,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        client.set_visibility(asset_id, visibility).await?;
        println!("{asset_id} is now {visibility}");
        Ok(())
    })
    .await
}

/// `navigator site document reslug <asset_id> --project <code> --slug …`
/// — move a document identity to another valid slug across the row's whole
/// chain, then move the checkout's committed pointer to follow it.
#[allow(clippy::too_many_arguments)] // The command's flags are independent.
pub async fn document_reslug(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    slug: &str,
    dir: &Path,
    dry_run: bool,
    no_checkout: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let checkout = document_edit_checkout(dir, project_code, &client, dry_run, no_checkout).await?;
        let body = reslug_document(&client, asset_id, slug, checkout.as_deref(), dry_run, true).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        if !dry_run {
            if let Some(root) = checkout {
                crate::projects::push::land_document_edit(&root, "Move Project document Pointer").await?;
            } else if let (Some(from), Some(to)) = (body["previous_slug"].as_str(), body["slug"].as_str()) {
                eprintln!(
                    "In the Project checkout, run `navigator project gate --check` to move blobs/{from}.yaml to blobs/{to}.yaml, then run `jj describe -m 'Move Project document Pointer'` and `navigator jj push`."
                );
            }
        }
        Ok(())
    })
    .await
}

/// Soft-delete a document chain and land the corresponding Pointer removal.
pub async fn document_retire(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    dry_run: bool,
    yes_retire: bool,
    no_checkout: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let checkout = document_edit_checkout(Path::new("."), project_code, &client, dry_run, no_checkout).await?;
        let body = retire_document(&client, asset_id, dry_run, yes_retire, checkout.as_deref()).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        if !dry_run {
            if let Some(root) = checkout {
                crate::projects::push::land_document_edit(&root, "Remove retired Project document Pointer").await?;
            } else if let Some(slug) = body["slug"].as_str() {
                eprintln!(
                    "In the Project checkout, remove blobs/{slug}.yaml and any downloaded copy, then run `jj describe -m 'Remove retired Project document Pointer'` and `navigator jj push`."
                );
            }
        }
        Ok(())
    })
    .await
}

async fn document_edit_checkout(
    dir: &Path,
    project: &str,
    client: &DocumentClient,
    dry_run: bool,
    no_checkout: bool,
) -> Result<Option<PathBuf>> {
    let checkout = crate::projects::lifecycle::git_text(dir, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
        .and_then(|root| crate::projects::manifest::read(&root).map(|manifest| (root, manifest)));
    let Some((root, manifest)) = checkout else {
        anyhow::ensure!(
            dry_run || no_checkout,
            "run in the Project checkout or pass --no-checkout to acknowledge the separate Pointer change"
        );
        return Ok(None);
    };
    anyhow::ensure!(
        manifest.project.as_deref() == Some(project)
            && manifest
                .host
                .as_deref()
                .map(crate::credentials::base_url)
                .as_deref()
                == Some(client.base()),
        "the command must target the Project and site named by this checkout"
    );
    if !dry_run {
        crate::projects::push::prepare_document_edit(&root).await?;
    }
    Ok(Some(root))
}

/// `navigator site document slugless --project <code> --dry-run` — slug or
/// retire the live rows an inbound email thread filed without a slug.
pub async fn document_slugless(
    host: Option<&str>,
    project_code: &str,
    dry_run: bool,
    yes: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = crate::slugless_mail_repair::repair(&client, dry_run, yes).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        if !dry_run {
            eprintln!("run `navigator project sync` in the checkout to write the new pointers");
        }
        Ok(())
    })
    .await
}

async fn retire_document(
    client: &DocumentClient,
    asset_id: Uuid,
    dry_run: bool,
    yes_retire: bool,
    checkout: Option<&Path>,
) -> Result<serde_json::Value> {
    let documents = client.list_documents().await?;
    let selected = documents
        .iter()
        .find(|document| document.id == asset_id)
        .ok_or_else(|| anyhow!("asset {asset_id} is not a live document on this matter"))?;
    let slug = selected
        .slug
        .as_deref()
        .ok_or_else(|| anyhow!("asset {asset_id} has no Document Identity to retire"))?;
    if selected.kind.as_deref() == Some("closed_repository") {
        return Err(anyhow!("closed_repository archives cannot be retired"));
    }
    let revisions = documents
        .iter()
        .filter(|document| document.slug.as_deref() == Some(slug))
        .count();
    if dry_run {
        return Ok(serde_json::json!({
            "slug": slug,
            "revisions": revisions,
            "dry_run": true,
        }));
    }
    if !yes_retire {
        return Err(anyhow!(
            "retiring {slug} needs an explicit confirmation; pass --yes-retire"
        ));
    }
    let pointer_path = if let Some(root) = checkout {
        retirement_pointer(root, selected, &documents)?
    } else {
        None
    };
    let mut body = client.retire(asset_id).await?;
    body["slug"] = serde_json::json!(slug);
    if let Some(path) = pointer_path {
        std::fs::remove_file(&path).with_context(|| {
            format!(
                "live chain retired; remove the Pointer at {}",
                path.display()
            )
        })?;
    }
    Ok(body)
}

fn retirement_pointer(
    root: &Path,
    selected: &LiveDocumentSummary,
    documents: &[LiveDocumentSummary],
) -> Result<Option<PathBuf>> {
    let slug = selected.slug.as_deref().context("document has no slug")?;
    crate::document_sync::ensure_documents_tree_is_safe(&root.join("blobs"))?;
    let mut matched = None;
    for crate::document_sync::CommittedPointer {
        relative, pointer, ..
    } in crate::document_sync::committed_pointers(root, |_| true)?
    {
        if documents.iter().any(|row| {
            row.slug.as_deref() == Some(slug) && row.id == pointer.current_version.asset_id
        }) {
            anyhow::ensure!(
                matched.is_none(),
                "more than one Pointer names the chain at {slug}"
            );
            matched = Some(root.join(relative));
        }
    }
    Ok(matched)
}

/// Validate the live move first, preflight both local destinations, then
/// change the live identity and move its local pair. A rejected server write
/// leaves the checkout untouched; a local failure attempts to restore the
/// live identity to its prior slug.
pub async fn reslug_with_local(
    client: &DocumentClient,
    asset_id: Uuid,
    new_slug: &str,
    dir: &Path,
    dry_run: bool,
) -> Result<serde_json::Value> {
    reslug_document(client, asset_id, new_slug, Some(dir), dry_run, false).await
}

async fn reslug_document(
    client: &DocumentClient,
    asset_id: Uuid,
    new_slug: &str,
    checkout: Option<&Path>,
    dry_run: bool,
    require_pointer: bool,
) -> Result<serde_json::Value> {
    let preview = client.reslug(asset_id, new_slug, true).await?;
    let previous = preview["previous_slug"]
        .as_str()
        .ok_or_else(|| anyhow!("document reslug preview omitted previous_slug"))?;
    let target = preview["slug"]
        .as_str()
        .ok_or_else(|| anyhow!("document reslug preview omitted slug"))?;
    if let Some(dir) = checkout {
        validate_local_pointer_move(dir, previous, target)?;
        if require_pointer && !dry_run {
            verify_reslug_source(dir, client, previous, target).await?;
        }
    }
    if dry_run {
        return Ok(preview);
    }

    let moved_live = match client.reslug(asset_id, target, false).await {
        Ok(response) => response,
        Err(error) => {
            let reslug_error = format!("{error:#}");
            let inventory = client.list_documents().await.map_err(|inventory_error| {
                anyhow!(
                    "{reslug_error}; the live reslug response was interrupted and its result could not be checked: {inventory_error:#}; compare the live slug with the checkout before retrying"
                )
            })?;
            match inventory.iter().find(|document| document.id == asset_id) {
                Some(document) if document.slug.as_deref() == Some(target) => {
                    serde_json::json!({
                        "slug": target,
                        "previous_slug": previous,
                        "dry_run": false,
                        "recovered_after_interruption": true,
                    })
                }
                Some(document) if document.slug.as_deref() == Some(previous) => {
                    return Err(anyhow!(reslug_error));
                }
                _ => {
                    return Err(anyhow!(
                        "{reslug_error}; the live reslug response was interrupted and the live identity is neither at the old nor target slug; reconcile the checkout manually"
                    ));
                }
            }
        }
    };
    let actual_previous = moved_live["previous_slug"].as_str();
    let actual_target = moved_live["slug"].as_str();
    if actual_previous != Some(previous) || actual_target != Some(target) {
        return Err(anyhow!(
            "document reslug changed concurrently; the checkout was left untouched, run `navigator project gate --check`"
        ));
    }

    complete_reslug_checkout(client, asset_id, previous, target, checkout).await?;
    Ok(moved_live)
}

async fn complete_reslug_checkout(
    client: &DocumentClient,
    asset_id: Uuid,
    previous: &str,
    target: &str,
    checkout: Option<&Path>,
) -> Result<()> {
    let Some(dir) = checkout else {
        let target_path = Path::new(target);
        if target_path.components().count() > 1 {
            let live = client.list_revisions(target).await?;
            let current = live
                .revisions
                .iter()
                .find(|revision| revision.operative)
                .context("the moved document has no operative revision")?;
            let folder = reslug_folder(&live.kind, target_path)?;
            client
                .set_folder(current.asset_id, folder.as_ref().map(Folder::as_str))
                .await?;
        }
        return Ok(());
    };
    let moved = match move_local_pointer(dir, previous, target) {
        Ok(moved) => moved,
        Err(error) => {
            return match client.reslug(asset_id, previous, false).await {
                Ok(_) => Err(error.context("local move failed; the live identity was restored")),
                Err(rollback) => Err(error.context(format!(
                    "local move failed and the live identity could not be restored: {rollback:#}"
                ))),
            };
        }
    };
    if let Some(moved) = moved {
        println!("moved {}", moved.pointer);
        if let Some(bytes) = moved.bytes {
            println!("moved {bytes}");
        }
        if let Some(pointer) = moved.updated_pointer {
            let update = async {
                let current = client
                    .list_revisions(target)
                    .await?
                    .revisions
                    .into_iter()
                    .find(|revision| revision.operative)
                    .context("the moved document has no operative revision")?;
                client
                    .set_folder(
                        current.asset_id,
                        pointer.folder.as_ref().map(Folder::as_str),
                    )
                    .await
            };
            update.await.context(
                "slug and checkout moved; run navigator project sync before committing the pointer to reconcile the live folder",
            )?;
        }
    }
    Ok(())
}

async fn verify_reslug_source(
    dir: &Path,
    client: &DocumentClient,
    previous: &str,
    target: &str,
) -> Result<()> {
    let path = pointer_candidates(previous, target)
        .into_iter()
        .map(|key| dir.join(blob_relative(&key)))
        .find(|path| path.is_file())
        .context(
            "run `navigator project gate --check` and land the source Pointer before reslugging",
        )?;
    let pointer = crate::document_sync::read_pointer(&path)?.context("invalid source Pointer")?;
    let chain = client.list_revisions(previous).await?;
    anyhow::ensure!(
        chain.revisions.iter().any(|row| {
            row.asset_id == pointer.current_version.asset_id
                && row.sha256 == pointer.current_version.sha256
                && row.deleted_at.is_none()
        }),
        "the source Pointer does not match the live document; run `navigator project gate --check`"
    );
    Ok(())
}

/// What [`move_local_pointer`] renamed under the checkout.
#[derive(Debug, PartialEq, Eq)]
struct CheckoutMove {
    pointer: String,
    bytes: Option<String>,
    /// The changed Pointer, including a folder override cleared to the default.
    updated_pointer: Option<DocumentPointer>,
}

/// The local key under `dir` for `slug` — its Blob is `blobs/<key>.yaml` and
/// its bytes `documents/<key>` — which a legacy slug with no extension of its
/// own keeps as `<slug>.<ext>`, using the extension of the slug it moved to.
fn pointer_candidates(slug: &str, extension_from: &str) -> Vec<String> {
    let mut candidates = vec![slug.to_string()];
    if let Some(extension) = Path::new(extension_from)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
    {
        if !slug.ends_with(&format!(".{extension}")) {
            candidates.push(format!("{slug}.{extension}"));
        }
    }
    candidates
}

/// The root-relative Blob for a local key.
fn blob_relative(key: &str) -> String {
    format!("{}/{key}.yaml", crate::document_sync::POINTER_DIRECTORY)
}

/// The root-relative bytes for a local key: below `documents/`, or in the
/// root `mail/` for a `mail/…` key.
fn bytes_relative(key: &str) -> String {
    crate::document_layout::bytes_path(Path::new(""), Path::new(key))
        .to_string_lossy()
        .replace('\\', "/")
}

struct CheckoutPlacement {
    source: String,
    target: String,
    pointer_update: Option<DocumentPointer>,
}

/// Resolve both byte paths from the same Pointer. A folder in the new slug
/// takes precedence over the old placement; a provider path is independent
/// of the slug.
fn checkout_move_placement(dir: &Path, source: &str, target: &str) -> Result<CheckoutPlacement> {
    use crate::document_layout::document_path;

    let pointer = crate::document_sync::read_pointer(&dir.join(blob_relative(source)))
        .ok()
        .flatten();
    let Some(mut pointer) = pointer else {
        return Ok(CheckoutPlacement {
            source: bytes_relative(source),
            target: bytes_relative(target),
            pointer_update: None,
        });
    };
    let source_path = document_path(Path::new(""), Path::new(source), &pointer);
    let from = if dir.join(&source_path).is_file() {
        source_path.to_string_lossy().into_owned()
    } else {
        bytes_relative(source)
    };

    let target_slug = Path::new(target);
    let old_folder = pointer.folder.clone();
    if pointer.checkout_path.is_none() && target_slug.components().count() > 1 {
        pointer.folder = reslug_folder(&pointer.kind, target_slug)?;
    }
    let destination = document_path(Path::new(""), target_slug, &pointer);
    Ok(CheckoutPlacement {
        source: from,
        target: destination.to_string_lossy().into_owned(),
        pointer_update: (pointer.folder != old_folder).then_some(pointer),
    })
}

fn reslug_folder(kind: &str, target: &Path) -> Result<Option<Folder>> {
    use crate::document_layout::{folder_of, is_sibling, recorded_folder, MAIL_DIRECTORY};

    if is_sibling(target) || target.starts_with(MAIL_DIRECTORY) {
        return Ok(None);
    }
    let folder = folder_of(target).with_context(|| {
        format!(
            "the new slug {} does not name a matter folder",
            target.display()
        )
    })?;
    Ok(recorded_folder(kind, folder))
}

/// A case-insensitive checkout can resolve the new spelling to the source entry.
fn is_case_alias(source: &Path, target: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    if source == target || !source.as_os_str().eq_ignore_ascii_case(target.as_os_str()) {
        return false;
    }
    let (Ok(source), Ok(target)) = (
        std::fs::symlink_metadata(source),
        std::fs::symlink_metadata(target),
    ) else {
        return false;
    };
    source.is_file()
        && target.is_file()
        && source.ino() == target.ino()
        && source.dev() == target.dev()
        && source.nlink() == 1
}

fn occupied_move_target(source: &Path, target: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(target) {
        Ok(_) => Ok(!is_case_alias(source, target)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", target.display())),
    }
}

/// Move one file. `alias` says both paths name the same directory entry.
fn rename_local_file(source: &Path, target: &Path, alias: bool) -> Result<()> {
    if !alias {
        std::fs::rename(source, target)?;
        return Ok(());
    }
    // POSIX rename can treat two spellings of the same directory entry as a no-op.
    let scratch = tempfile::tempdir_in(source.parent().context("source has no parent")?)?;
    std::fs::rename(source, scratch.path().join("move"))?;
    publish_staged(scratch, target, source)
}

/// Give the file staged in `scratch` its new spelling, or put it back as
/// `source`. When neither works the file stays where the error says.
fn publish_staged(scratch: tempfile::TempDir, target: &Path, source: &Path) -> Result<()> {
    let staged = scratch.path().join("move");
    let Err(error) = std::fs::rename(&staged, target) else {
        return Ok(());
    };
    if let Err(restore) = std::fs::rename(&staged, source) {
        let retained = scratch.keep().join("move");
        return Err(anyhow!(
            "{error}; could not restore the source: {restore}; retained {}",
            retained.display()
        ));
    }
    Err(error.into())
}

/// Refuse local destinations before the live Document Identity changes.
fn validate_local_pointer_move(dir: &Path, previous: &str, new_slug: &str) -> Result<()> {
    for slug in [previous, new_slug] {
        anyhow::ensure!(
            !slug.is_empty()
                && Path::new(slug)
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
            "invalid checkout Pointer path"
        );
    }
    for tree in ["blobs", "documents", "mail"] {
        crate::document_sync::ensure_documents_tree_is_safe(&dir.join(tree))?;
    }
    let Some(source) = pointer_candidates(previous, new_slug)
        .into_iter()
        .find(|key| dir.join(blob_relative(key)).is_file())
    else {
        return Ok(());
    };
    let placement = checkout_move_placement(dir, &source, new_slug)?;
    let source_blob = blob_relative(&source);
    let target_blob = blob_relative(new_slug);
    for (from, to) in [
        (source_blob, target_blob),
        (placement.source, placement.target),
    ] {
        if from != to && occupied_move_target(&dir.join(from), &dir.join(&to))? {
            return Err(anyhow!(
                "{to} already exists in the checkout; no live or local move was made"
            ));
        }
    }
    Ok(())
}

/// Apply the checkout side of an already verified live reslug.
pub(crate) fn move_reslugged_pointer(
    dir: &Path,
    previous: &str,
    new_slug: &str,
) -> Result<Option<String>> {
    validate_local_pointer_move(dir, previous, new_slug)?;
    Ok(move_local_pointer(dir, previous, new_slug)?.map(|moved| moved.pointer))
}

/// Move the committed pointer for `previous` to `blobs/<new_slug>.yaml`
/// under `dir`, and its bytes under `documents/` when they were pulled down.
/// Returns `None` when the checkout holds no pointer for `previous`. Refuses
/// to overwrite an existing pointer or existing bytes, and rolls a bytes
/// rename back if the pointer cannot follow it.
fn move_local_pointer(dir: &Path, previous: &str, new_slug: &str) -> Result<Option<CheckoutMove>> {
    if previous == new_slug {
        return Ok(None);
    }
    let Some(source_key) = pointer_candidates(previous, new_slug)
        .into_iter()
        .find(|key| dir.join(blob_relative(key)).is_file())
    else {
        return Ok(None);
    };
    let source = blob_relative(&source_key);
    let target_relative = blob_relative(new_slug);
    let target = dir.join(&target_relative);
    if occupied_move_target(&dir.join(&source), &target)? {
        return Err(anyhow!(
            "the document moved, but {target_relative} already exists in the checkout; \
             leave {source} in place and run `navigator project gate --check`"
        ));
    }
    let CheckoutPlacement {
        source: source_bytes_relative,
        target: target_bytes_relative,
        pointer_update,
    } = checkout_move_placement(dir, &source_key, new_slug)?;
    let target_bytes = dir.join(&target_bytes_relative);
    let source_bytes = dir.join(&source_bytes_relative);
    let same_placement = source_bytes_relative == target_bytes_relative;
    if !same_placement && occupied_move_target(&source_bytes, &target_bytes)? {
        return Err(anyhow!(
            "the document moved, but {target_bytes_relative} already exists in the checkout; \
             leave {source} in place and run `navigator project gate --check`"
        ));
    }
    let parent = target.parent().context("target pointer has no parent")?;
    crate::files::create_dir_all(parent)?;
    let rewritten = pointer_update
        .as_ref()
        .map(|pointer| -> Result<_> {
            use std::io::Write;

            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(pointer.to_yaml()?.as_bytes())?;
            Ok(file)
        })
        .transpose()?;
    let moved_bytes = source_bytes.is_file() && !same_placement;
    if moved_bytes {
        crate::files::create_parent(&target_bytes)?;
        let alias = is_case_alias(&source_bytes, &target_bytes);
        rename_local_file(&source_bytes, &target_bytes, alias)
            .with_context(|| format!("move {source_bytes_relative} to {target_bytes_relative}"))?;
    }
    if let Err(error) = rename_checkout_pointer(&dir.join(&source), &target, rewritten)
        .with_context(|| format!("move {source} to {target_relative}"))
    {
        if moved_bytes {
            put_back(&target_bytes, &source_bytes, &error)?;
        }
        return Err(error);
    }
    Ok(Some(CheckoutMove {
        pointer: target_relative,
        bytes: moved_bytes.then_some(target_bytes_relative),
        updated_pointer: pointer_update,
    }))
}

/// Move the pointer file and publish the prepared folder edit. A failed
/// publish leaves the original file available to move back.
fn rename_checkout_pointer(
    source: &Path,
    target: &Path,
    rewritten: Option<tempfile::NamedTempFile>,
) -> Result<()> {
    rename_local_file(source, target, is_case_alias(source, target))?;
    if let Some(Err(error)) = rewritten.map(|file| file.persist(target)) {
        let error = error.into();
        put_back(target, source, &error)?;
        return Err(error);
    }
    Ok(())
}

/// Undo one half of a move whose other half failed with `cause`.
fn put_back(moved: &Path, origin: &Path, cause: &anyhow::Error) -> Result<()> {
    rename_local_file(moved, origin, is_case_alias(moved, origin)).with_context(|| {
        let origin = origin.display();
        format!("restore {origin} after the pointer could not move: {cause:#}")
    })
}

/// `navigator site document repair <asset_id> --project <code>`
/// — restore a missing storage object from a same-hash sibling. Admin only.
pub async fn document_repair(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    dry_run: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client.repair_storage(asset_id, dry_run).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        Ok(())
    })
    .await
}

/// `navigator site document restore <asset_id> --project <code>` — bring a
/// soft-deleted document back with its revision history. The next
/// `navigator project sync` writes its pointer again.
pub async fn document_restore(host: Option<&str>, project_code: &str, asset_id: Uuid) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client.restore(asset_id).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        if body["changed"].as_bool() == Some(true) {
            println!(
                "{}",
                palette::dim("run `navigator project sync` to write the pointer again")
            );
        }
        Ok(())
    })
    .await
}

/// `navigator site document hold <asset_id> --project <code> [--release]` —
/// place or release a Legal Hold, which keeps a soft-deleted document out of
/// the retention purge.
pub async fn document_hold(
    host: Option<&str>,
    project_code: &str,
    asset_id: Uuid,
    held: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let body = client.set_legal_hold(asset_id, held).await?;
        println!("{}", serde_json::to_string_pretty(&body)?);
        Ok(())
    })
    .await
}

/// The second half of `navigator project close <code> [--dir .]` — zip the
/// repository's working tree at HEAD (no git history — a snapshot document,
/// not a clone), and file it as a `closed_repository` document, recording
/// the final commit SHA in the asset's `metadata` (ENG-481). The content
/// hash needs no separate recording: the server derives `sha256_hex` from
/// the uploaded bytes themselves, the same way template import already
/// records both for a notation body.
///
/// Runs after [`matter_close`] succeeds; it does not gate the close. `dir` is
/// the local checkout to archive — the repository this Project's
/// `repository_url` names.
pub async fn archive_repository(host: Option<&str>, project_code: &str, dir: &Path) -> ExitCode {
    run(async {
        let commit_sha = git_head_commit_sha(dir)?;
        let client = DocumentClient::connect(host, project_code).await?;
        file_archive_at(
            &client,
            project_code,
            dir,
            &commit_sha,
            "closed_repository.zip",
        )
        .await
    })
    .await
}

pub(crate) async fn file_archive_at(
    client: &DocumentClient,
    project_code: &str,
    dir: &Path,
    commit_sha: &str,
    slug: &str,
) -> Result<()> {
    let zip_bytes = git_archive_zip(dir, commit_sha)?;
    let kind = rules::kind::Kind::ClosedRepository.as_str();
    let pointer = client
        .upload_bytes(
            &format!("{project_code}-closed-repository.zip"),
            &zip_bytes,
            kind,
            None,
            Some(&format!(
                "Repository archive for {project_code} at commit {commit_sha}"
            )),
            Some("application/zip"),
            Some(slug),
            Some(serde_json::json!({ "commit_sha": commit_sha })),
        )
        .await?;
    println!(
        "{} {}",
        palette::dim("archived repository for"),
        palette::highlight(project_code)
    );
    println!("{}  {commit_sha}", palette::dim("commit:"));
    println!(
        "{}  {}",
        palette::dim("content sha256:"),
        pointer.current_version.sha256
    );
    println!(
        "{}  {}",
        palette::dim("asset id:"),
        pointer.current_version.asset_id
    );
    Ok(())
}

/// `navigator site mail file --message <id> --project <code> --kind …`
/// — file one inbound message's attachments into a matter, entirely
/// server-side (`POST /app/api/projects/{id}/mail/file`, #517). The
/// attachment bytes never reach this process; only the Pointer this
/// prints and stages under `blobs/mail/<message>/` does, so the result
/// is committable without the bytes ever having transited the checkout.
/// `--dry-run` writes nothing and only lists what would be filed.
#[allow(clippy::too_many_arguments)]
pub async fn mail_file(
    root: &Path,
    host: Option<&str>,
    project_code: &str,
    message: Uuid,
    kind: &str,
    visibility: &str,
    dry_run: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project_code).await?;
        let response = client.file_mail(message, kind, visibility, dry_run).await?;

        if response.attachments.is_empty() {
            println!("message {message} has no attachments — nothing to file");
            return Ok(());
        }

        if dry_run {
            for attachment in &response.attachments {
                println!(
                    "would file {} ({}, {} bytes)",
                    attachment.filename, attachment.content_type, attachment.size_bytes
                );
            }
            println!(
                "{} attachment(s) would be filed",
                response.attachments.len()
            );
            return Ok(());
        }

        let blobs_dir = root
            .join(crate::document_sync::POINTER_DIRECTORY)
            .join("mail")
            .join(message.to_string());
        crate::files::create_dir_all(&blobs_dir)?;
        for (index, pointer) in response.filed.iter().enumerate() {
            let path = blobs_dir.join(format!("{index}.yml"));
            crate::document_sync::write_pointer_atomically(&path, &pointer.to_yaml()?)?;
            println!("staged {}", path.display());
        }
        println!("{} attachment(s) filed", response.filed.len());
        Ok(())
    })
    .await
}

/// `git rev-parse HEAD` in `dir` — the commit the archive is a snapshot of.
fn git_head_commit_sha(dir: &Path) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .with_context(|| format!("run git rev-parse HEAD in {}", dir.display()))?;
    if !output.status.success() {
        return Err(anyhow!(
            "git rev-parse HEAD failed in {}: {}",
            dir.display(),
            first_line(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `git archive --format=zip` in `dir` — the tree at the verified commit, with
/// no `.git` history, exactly as `git archive` always produces: a snapshot,
/// never a clone.
fn git_archive_zip(dir: &Path, commit_sha: &str) -> Result<Vec<u8>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["archive", "--format=zip", commit_sha])
        .output()
        .with_context(|| {
            format!(
                "run git archive --format=zip {commit_sha} in {}",
                dir.display()
            )
        })?;
    if !output.status.success() {
        return Err(anyhow!(
            "git archive failed in {}: {}",
            dir.display(),
            first_line(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(output.stdout)
}

/// An HTTP client that does **not** follow redirects, so a handler's `303`
/// (the notation lifecycle POSTs redirect on success) reads as success
/// rather than following the `Location` into an HTML page.
fn no_redirect_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build http client")
}

/// One Project's result from an `/app/api/integrations/*` door — mirrors
/// `portal::integrations_api::ProjectOutcome`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct IntegrationOutcome {
    pub project_code: Option<String>,
    pub outcome: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct IntegrationReportBody {
    pub results: Vec<IntegrationOutcome>,
}

/// Post one of the authenticated Firm-integration doors and parse its
/// per-Project report. Setup composes these existing doors; it does not carry
/// provider credentials or bypass the server's AdminSession/Firm checks.
pub async fn post_integration_door(
    base: &str,
    token: &str,
    path: &str,
    payload: serde_json::Value,
) -> Result<IntegrationReportBody> {
    let url = format!("{base}{path}");
    let call = format!("POST {url}");
    let request = reqwest::Client::new().post(&url).json(&payload);
    let body = send_for_body(request, token, &call, "integration door").await?;
    serde_json::from_str(&body).with_context(|| format!("parse {call}"))
}

/// `navigator project close <project-code>` — move a matter directly to
/// `closed` through the REST lifecycle door
/// (`POST /app/api/projects/{id}/lifecycle`). Resolves the human-facing code
/// to the matter id the same way `document upload` and `projects surfaces
/// reconcile` do, through the visible-projects list, then posts the
/// transition and optional effective time. The server derives `closed_at`
/// from those command inputs; without an effective time, closing an
/// already-`closed` matter reports it unchanged, while an `archived` matter
/// refuses with a caller-readable error.
pub async fn matter_close(
    host: Option<&str>,
    project_code: &str,
    reason: model::projects::ClosureReason,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
    close_deadlines: Option<model::projects::DeadlineClose>,
) -> ExitCode {
    run(async {
        post_project_transition(
            host,
            project_code,
            "close",
            reason,
            effective_at,
            close_deadlines,
        )
        .await?;
        println!(
            "{} {}",
            palette::dim("closed matter"),
            palette::highlight(project_code)
        );
        Ok(())
    })
    .await
}

pub async fn matter_reopen(
    host: Option<&str>,
    project_code: &str,
    reason: model::projects::ReopenReason,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
) -> ExitCode {
    run(async {
        post_project_transition(host, project_code, "reopen", reason, effective_at, None).await?;
        println!(
            "Project reopened. If its source repository is archived, unarchive it in the forge."
        );
        Ok(())
    })
    .await
}

pub async fn matter_delete(host: Option<&str>, project_code: &str, dry_run: bool) -> ExitCode {
    run(async {
        let stdin = std::io::stdin();
        anyhow::ensure!(
            dry_run || stdin.is_terminal(),
            "Project deletion requires an interactive terminal. Use --dry-run to preview."
        );
        delete_pitch(host, project_code, dry_run, &mut stdin.lock()).await
    })
    .await
}

#[derive(Deserialize)]
struct PitchDeletionPreview {
    code: String,
    closed_at: String,
    deadlines: i64,
    tasks: i64,
}

fn read_answer(input: &mut dyn std::io::BufRead) -> Result<String> {
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(answer)
}

async fn delete_pitch(
    host: Option<&str>,
    project_code: &str,
    dry_run: bool,
    input: &mut dyn std::io::BufRead,
) -> Result<()> {
    let (base, token) = resolve(host)?;
    let id = visible_projects_on(&base, &token)
        .await?
        .into_iter()
        .find_map(|(id, code)| (code == project_code).then_some(id))
        .ok_or_else(|| anyhow!("no visible matter with code `{project_code}`"))?;
    let url = format!("{base}/app/api/projects/{id}/pitch-deletion");
    let client = authenticated_client(&base)?;
    let body = send_for_body(
        client.get(&url),
        &token,
        &format!("GET {url}"),
        "preview Project deletion",
    )
    .await?;
    let preview: PitchDeletionPreview =
        serde_json::from_str(&body).context("parse Project deletion preview")?;
    println!(
        "Project `{}` on {base} closed {}. Deletion removes its portal, {} Deadline(s), and {} live Task(s).",
        preview.code, preview.closed_at, preview.deadlines, preview.tasks
    );
    if dry_run {
        return Ok(());
    }
    print!(
        "Type the Project code `{}` to permanently delete it: ",
        preview.code
    );
    std::io::stdout().flush()?;
    let answer = read_answer(input)?;
    anyhow::ensure!(
        answer.trim_end_matches(['\r', '\n']) == preview.code,
        "Project deletion cancelled."
    );
    send_for_body(
        client.delete(&url).json(&serde_json::json!({
            "code": preview.code,
            "closed_at": preview.closed_at,
            "deadlines": preview.deadlines,
            "tasks": preview.tasks,
        })),
        &token,
        &format!("DELETE {url}"),
        "delete Project",
    )
    .await?;
    println!("Deleted Project `{project_code}`.");
    Ok(())
}

async fn post_project_transition(
    host: Option<&str>,
    project_code: &str,
    transition: &str,
    reason: impl serde::Serialize,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
    close_deadlines: Option<model::projects::DeadlineClose>,
) -> Result<()> {
    let (base, token) = resolve(host)?;
    let client = reqwest::Client::new();
    let list_body = fetch_project_list(&client, &base, &token).await?;
    let projects: Vec<VisibleProject> =
        serde_json::from_str(&list_body).context("parse GET /app/api/projects")?;
    let project = projects
        .iter()
        .find(|project| project.code == project_code)
        .ok_or_else(|| anyhow!("no visible matter with code `{project_code}`"))?;
    let url = format!("{base}/app/api/projects/{}/lifecycle", project.id);
    let mut payload = serde_json::json!({ "transition": transition, "reason": reason });
    if let Some(effective_at) = effective_at {
        payload["effective_at"] = serde_json::json!(effective_at);
    }
    if let Some(disposition) = close_deadlines {
        payload["close_deadlines"] = serde_json::json!(disposition);
    }
    let action = format!("{transition} project `{project_code}`");
    let request = client.post(&url).json(&payload);
    send_for_body(request, &token, &format!("POST {url}"), &action).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub(crate) struct VisiblePerson {
    pub(crate) id: Uuid,
    email: String,
    name: String,
    role: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PeopleResponse {
    Page {
        data: Vec<VisiblePerson>,
        links: PeopleLinks,
    },
    Array(Vec<VisiblePerson>),
}

#[derive(Deserialize)]
struct PeopleLinks {
    next: Option<String>,
}

pub(crate) async fn find_visible_person(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    email: &str,
) -> Result<Option<VisiblePerson>> {
    const PEOPLE_PATH: &str = "/app/api/people";
    let endpoint = format!("{base}{PEOPLE_PATH}");
    let mut request = client.get(&endpoint).query(&[("filter[email]", email)]);
    loop {
        let mut response = None;
        for attempt in 1..=PROJECT_LOOKUP_ATTEMPTS {
            match request
                .try_clone()
                .context("clone GET /app/api/people")?
                .bearer_auth(token)
                .send()
                .await
            {
                Ok(result) if result.status().is_success() => {
                    response = Some(result);
                    break;
                }
                Ok(result) => {
                    if matches!(result.status().as_u16(), 502..=504)
                        && attempt < PROJECT_LOOKUP_ATTEMPTS
                    {
                        tokio::time::sleep(PROJECT_LOOKUP_RETRY_DELAY * attempt).await;
                        continue;
                    }
                    response = Some(result);
                    break;
                }
                Err(error)
                    if (error.is_timeout() || error.is_connect())
                        && attempt < PROJECT_LOOKUP_ATTEMPTS =>
                {
                    tokio::time::sleep(PROJECT_LOOKUP_RETRY_DELAY * attempt).await;
                }
                Err(error) => {
                    return Err(unreachable_host_error(base, "GET /app/api/people", error));
                }
            }
        }
        let response = response.context("GET /app/api/people exhausted retries")?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!(
                "list people failed: {status}: {}",
                first_line(&body)
            ));
        }
        let (people, next) =
            match serde_json::from_str(&body).context("parse GET /app/api/people")? {
                PeopleResponse::Page { data, links } => (data, links.next),
                PeopleResponse::Array(people) => (people, None),
            };
        let person = people
            .into_iter()
            .find(|person| person.email.eq_ignore_ascii_case(email));
        if person.is_some() {
            return Ok(person);
        }
        let Some(next) = next else {
            return Ok(None);
        };
        let query = next
            .strip_prefix("/app/api/people?")
            .context("invalid next link from GET /app/api/people")?;
        request = client.get(format!("{endpoint}?{query}"));
    }
}

#[derive(Debug, Deserialize)]
struct VisibleEntity {
    id: Uuid,
    name: String,
}

#[derive(Debug, Deserialize)]
struct VisibleEntityType {
    id: Uuid,
    name: String,
}

#[derive(Debug, Deserialize)]
struct VisibleJurisdiction {
    id: Uuid,
    name: String,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreatedEntityId {
    id: Uuid,
}

#[derive(Debug, Deserialize)]
struct CreatedProjectResponse {
    id: Uuid,
    name: String,
    code: String,
    status: String,
    entity_id: Uuid,
    client_signature_warning: Option<String>,
}

/// Which entity `projects_create` resolves the matter against, decided once
/// from `--entity-name`/`--jurisdiction` before any network call.
#[derive(Clone, Copy)]
enum EntitySelection<'a> {
    /// Resolve an existing entity by name.
    Existing(&'a str),
    /// Create a `Human` entity for the client, in this jurisdiction.
    HumanIn(&'a str),
}

/// Send `request` as the caller and return the success body. `call` names
/// the request when it never arrives; a refusal reads
/// `"{action} failed: {status}: {first line}"`.
async fn send_for_body(
    request: reqwest::RequestBuilder,
    token: &str,
    call: &str,
    action: &str,
) -> Result<String> {
    let (status, body) = send_as(request, token, call).await?;
    if !status.is_success() {
        return Err(anyhow!("{action} failed: {status}: {}", first_line(&body)));
    }
    Ok(body)
}

/// Send `request` as the caller and return the status and body it answered.
async fn send_as(
    request: reqwest::RequestBuilder,
    token: &str,
    call: &str,
) -> Result<(reqwest::StatusCode, String)> {
    let response = send(request.bearer_auth(token))
        .await
        .with_context(|| call.to_string())?;
    let status = response.status();
    Ok((status, response.text().await.unwrap_or_default()))
}

/// [`send_for_body`] for the notation doors, whose refusals carry a JSON
/// `{error, reason}` body. `redirects` accepts a `3xx`: the lifecycle POSTs
/// redirect on success.
async fn send_notation(
    request: reqwest::RequestBuilder,
    token: &str,
    call: &str,
    action: &str,
    redirects: bool,
) -> Result<String> {
    let (status, body) = send_as(request, token, call).await?;
    if !(status.is_success() || (redirects && status.is_redirection())) {
        return Err(anyhow!("{action} failed: {}", server_error(status, &body)));
    }
    Ok(body)
}

/// `GET {base}{path}` as the caller, decoded as `T`.
async fn get_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    path: &str,
    action: &str,
) -> Result<T> {
    let call = format!("GET {path}");
    let body = send_for_body(client.get(format!("{base}{path}")), token, &call, action).await?;
    serde_json::from_str(&body).with_context(|| format!("parse {call}"))
}

/// Resolve an **existing** Entity by name over `GET /app/api/entities`.
/// Never creates one — a missing name is the caller's to fix.
async fn resolve_existing_entity(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    needle: &str,
) -> Result<Uuid> {
    let entities: Vec<VisibleEntity> =
        get_json(client, base, token, "/app/api/entities", "list entities").await?;
    entities
        .into_iter()
        .find(|e| e.name.eq_ignore_ascii_case(needle))
        .map(|e| e.id)
        .ok_or_else(|| anyhow!("no entity named `{needle}` — create it first"))
}

/// Create a `Human` entity named for the client, in `jurisdiction_name` —
/// the Human-entity rule
/// (`docs/project-repositories.md#an-individual-clients-entity`): an
/// individual client's matter opens against a `Human` entity in the
/// client's own jurisdiction, never guessed and never the firm's own.
async fn create_human_entity(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    client_name: &str,
    jurisdiction_name: &str,
) -> Result<(Uuid, Uuid)> {
    let (entity_type_id, jurisdiction_id) =
        human_entity_selection(client, base, token, jurisdiction_name).await?;
    let request = client
        .post(format!("{base}/app/api/entities"))
        .json(&serde_json::json!({
            "name": client_name,
            "entity_type_id": entity_type_id,
            "jurisdiction_id": jurisdiction_id,
        }));
    let action = format!("create the Human entity for `{client_name}`");
    let body = send_for_body(request, token, "POST /app/api/entities", &action).await?;
    let created: CreatedEntityId =
        serde_json::from_str(&body).context("parse POST /app/api/entities")?;
    Ok((created.id, jurisdiction_id))
}

/// The `Human` entity type and the named jurisdiction, read without writing
/// anything. The scaffold runs this before creating a missing contact, so an
/// invalid jurisdiction cannot leave a partially prepared directory behind.
async fn human_entity_selection(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    jurisdiction_name: &str,
) -> Result<(Uuid, Uuid)> {
    let entity_types: Vec<VisibleEntityType> = get_json(
        client,
        base,
        token,
        "/app/api/entity-types",
        "list entity types",
    )
    .await?;
    let entity_type_id = entity_types
        .into_iter()
        .find(|t| t.name.eq_ignore_ascii_case("Human"))
        .map(|t| t.id)
        .ok_or_else(|| anyhow!("no `Human` entity type on this deployment"))?;
    let jurisdiction_id = find_jurisdiction(client, base, token, jurisdiction_name)
        .await?
        .id;
    Ok((entity_type_id, jurisdiction_id))
}

async fn find_jurisdiction(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    jurisdiction_name: &str,
) -> Result<VisibleJurisdiction> {
    let jurisdictions: Vec<VisibleJurisdiction> = get_json(
        client,
        base,
        token,
        "/app/api/jurisdictions",
        "list jurisdictions",
    )
    .await?;
    jurisdictions
        .into_iter()
        .find(|j| {
            j.name.eq_ignore_ascii_case(jurisdiction_name)
                || j.code
                    .as_deref()
                    .is_some_and(|code| code.eq_ignore_ascii_case(jurisdiction_name))
        })
        .ok_or_else(|| anyhow!("no jurisdiction named `{jurisdiction_name}`"))
}

async fn resolve_entity_selection(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    client_name: &str,
    selection: EntitySelection<'_>,
) -> Result<(Uuid, Option<Uuid>)> {
    match selection {
        EntitySelection::Existing(needle) => Ok((
            resolve_existing_entity(client, base, token, needle).await?,
            None,
        )),
        EntitySelection::HumanIn(jurisdiction_name) => {
            let (entity_id, jurisdiction_id) =
                create_human_entity(client, base, token, client_name, jurisdiction_name).await?;
            Ok((entity_id, Some(jurisdiction_id)))
        }
    }
}

/// `navigator project create --code --name --client-email [--entity-name |
/// --jurisdiction] [--closed --closed-at] --attest` — open a matter through
/// the live site's `POST /app/api/projects`, the caller's own bearer token
/// attached so the conflict attestation stays a personal act rather than a
/// service credential's. The only CLI door onto `model::projects::open_matter`
/// now runs over HTTP; there is no equivalent that connects to the database
/// directly, so this works against any deployment the
/// operator has a login for, with no database connection required.
///
/// Resolves `--client-email` to the client-of-record Person over
/// `GET /app/api/people`, following the filtered directory pages until it
/// finds an exact, case-insensitive email match. With
/// `--entity-name`, resolves an **existing** Entity by that name over
/// `GET /app/api/entities` — this door never creates one. Without it,
/// creates a `Human` entity named for the client, in `--jurisdiction`
/// (required in that case): the Human-entity rule
/// (`docs/project-repositories.md#an-individual-clients-entity`) says an
/// individual client's matter opens against a `Human` entity in the
/// client's own jurisdiction, never guessed and never the firm's own.
///
/// `--attest` is the operator's explicit affirmation that the attorney has
/// checked for conflicts, and that either none prevent the open or this
/// Project is not legal advice; the server refuses the open without it.
/// `--closed`/`--closed-at` open the matter already closed (ENG-469) — both
/// required together, refused alone.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub async fn projects_create(
    host: Option<&str>,
    name: &str,
    code: &str,
    client_email: &str,
    entity_name: Option<&str>,
    jurisdiction: Option<&str>,
    attest: bool,
    closed_at: Option<chrono::DateTime<chrono::Utc>>,
) -> ExitCode {
    projects_create_named(
        host,
        name,
        code,
        "",
        client_email,
        entity_name,
        jurisdiction,
        attest,
        closed_at,
        None,
        None,
    )
    .await
}

/// Open with an explicit authorized Firm and brand, validated before creating contacts.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub async fn projects_create_named(
    host: Option<&str>,
    name: &str,
    code: &str,
    client_name: &str,
    client_email: &str,
    entity_name: Option<&str>,
    jurisdiction: Option<&str>,
    attest: bool,
    closed_at: Option<chrono::DateTime<chrono::Utc>>,
    firm: Option<&str>,
    brand: Option<&str>,
) -> ExitCode {
    projects_create_with_checkout(
        host,
        name,
        code,
        client_name,
        client_email,
        entity_name,
        jurisdiction,
        None,
        attest,
        closed_at,
        firm,
        brand,
        crate::projects::setup::WorkspaceMode::Pending,
    )
    .await
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn projects_create_with_checkout(
    host: Option<&str>,
    name: &str,
    code: &str,
    client_name: &str,
    client_email: &str,
    entity_name: Option<&str>,
    jurisdiction: Option<&str>,
    onboarding_jurisdiction: Option<&str>,
    attest: bool,
    closed_at: Option<chrono::DateTime<chrono::Utc>>,
    firm: Option<&str>,
    brand: Option<&str>,
    workspace: crate::projects::setup::WorkspaceMode,
) -> ExitCode {
    run(async {
        // Caller-correctable and independent of any connection: resolved
        // before requiring a login, matching every other "is this
        // combination even sensible" refusal in this command. Resolving it
        // once here, rather than matching on the raw `Option`s again where
        // `entity_id` is computed, is what keeps that later site provably
        // exhaustive with no unreachable-in-practice branch to justify.
        let entity_selection = match (entity_name, jurisdiction) {
            (Some(needle), _) => EntitySelection::Existing(needle),
            (None, Some(jurisdiction_name)) => EntitySelection::HumanIn(jurisdiction_name),
            (None, None) => {
                return Err(anyhow!(
                    "an individual client's matter opens against a Human entity in the \
                     client's own jurisdiction — pass --jurisdiction <name> (e.g. \
                     --jurisdiction Nevada), or pass --entity-name to open against an \
                     existing entity instead"
                ));
            }
        };

        let (base, token) = resolve(host)?;
        let client = reqwest::Client::new();
        if matches!(workspace, crate::projects::setup::WorkspaceMode::Finish) && project_code_exists(Some(&base), code).await? {
            anyhow::bail!("Project code `{code}` already exists; run navigator project setup {code}");
        }

        let ownership = match (firm, brand) {
            (Some(firm), Some(brand)) => Some((resolve_firm(&base, &token, firm, Some(brand)).await?, brand)),
            (None, None) => None,
            _ => anyhow::bail!("--firm and --brand must be supplied together"),
        };

        let onboarding_jurisdiction = match onboarding_jurisdiction {
            Some(jurisdiction) => Some(
                find_jurisdiction(&client, &base, &token, jurisdiction.trim())
                    .await?
                    .code
                    .filter(|code| !code.is_empty())
                    .context("the onboarding jurisdiction has no canonical code")?,
            ),
            None => None,
        };
        let existing_person = find_visible_person(&client, &base, &token, client_email).await?;
        // Resolve caller-supplied identity coordinates before any create:
        // duplicate entities and unknown jurisdictions must not leave a new
        // contact without a Project.
        match entity_selection {
            EntitySelection::Existing(needle) => {
                resolve_existing_entity(&client, &base, &token, needle).await?;
            }
            EntitySelection::HumanIn(jurisdiction_name) => {
                human_entity_selection(&client, &base, &token, jurisdiction_name).await?;
            }
        }
        let person = match existing_person {
            Some(person) => person,
            None if !client_name.trim().is_empty() => {
                let request = client
                    .post(format!("{base}/app/api/people"))
                    .json(&serde_json::json!({"name":client_name,"email":client_email,"role":"client"}));
                let body = send_for_body(request, &token, "POST /app/api/people", "create client contact").await?;
                serde_json::from_str::<VisiblePerson>(&body).context("parse POST /app/api/people")?
            }
            None => return Err(anyhow!("no person with email `{client_email}` — create it first with `navigator site import person <seed-file>`")),
        };
        if !person.role.eq_ignore_ascii_case("client") {
            return Err(anyhow!(
                "the client of record `{client_email}` must be a client person, not {}",
                person.role
            ));
        }

        let (entity_id, jurisdiction_id) =
            resolve_entity_selection(&client, &base, &token, &person.name, entity_selection)
                .await?;

        let mut payload = serde_json::json!({
            "name": name,
            "code": code,
            "client_id": person.id,
            "entity_id": entity_id,
            "attestation": attest,
        });
        if let Some((firm_id, brand)) = ownership {
            payload["firm_id"] = serde_json::json!(firm_id);
            payload["brand"] = serde_json::json!(brand);
        }
        if let Some(jurisdiction_id) = jurisdiction_id {
            payload["jurisdiction_id"] = serde_json::json!(jurisdiction_id);
        }
        if let Some(jurisdiction) = onboarding_jurisdiction {
            payload["onboarding_jurisdiction"] = serde_json::json!(jurisdiction);
        }
        if let Some(closed_at) = closed_at {
            payload["status"] = serde_json::json!("closed");
            payload["closed_at"] = serde_json::json!(closed_at);
        }
        let request = client.post(format!("{base}/app/api/projects")).json(&payload);
        let action = format!("create project `{code}`");
        let body = send_for_body(request, &token, "POST /app/api/projects", &action).await?;
        let created: CreatedProjectResponse =
            serde_json::from_str(&body).context("parse POST /app/api/projects")?;
        if let Some(warning) = created.client_signature_warning.as_deref() {
            eprintln!("{warning}");
        }
        println!(
            "{} {} (code={}, status={}, entity_id={})",
            palette::dim(format!("created project {}", created.id)),
            palette::highlight(&created.name),
            created.code,
            created.status,
            created.entity_id,
        );
        // A Project opened closed has nothing to provision.
        if closed_at.is_none() {
            crate::projects::setup::after_create(&base, &token, created.id, &created.code, workspace).await;
        }
        println!(
            "{}",
            palette::dim(format!(
                "open a notation with: navigator site notation create <template_code> --project {}",
                created.code
            )),
        );
        Ok(())
    })
    .await
}

/// Check the visible Project directory for an immutable code before the
/// scaffold creates contacts, Entities, or a Project. The server still owns
/// uniqueness and closes a race between this read and the final open.
pub async fn project_code_exists(host: Option<&str>, code: &str) -> Result<bool> {
    let projects = visible_projects(host).await?;
    Ok(projects.iter().any(|(_, visible)| visible == code))
}

/// Resolve an operator-entered Firm name from the caller's authorized
/// directory and update a live Project's Firm/brand pair.
pub async fn set_project_firm_brand(
    host: &str,
    project_code: &str,
    firm_name: &str,
    brand: &str,
) -> anyhow::Result<()> {
    let (base, token) = resolve(Some(host))?;
    let project_id =
        crate::projects::surfaces::resolve_project_id(&base, &token, project_code).await?;
    let firm_id = resolve_firm(&base, &token, firm_name, Some(brand)).await?;
    let request = reqwest::Client::new()
        .patch(format!("{base}/app/api/projects/{project_id}"))
        .json(&serde_json::json!({ "firm_id": firm_id, "brand": brand }));
    let action = "set Project Firm and brand";
    send_for_body(request, &token, "PATCH /app/api/projects/{id}", action).await?;
    Ok(())
}

/// Resolve a Firm name only within the caller's authorized directory.
pub async fn resolve_firm(
    base: &str,
    token: &str,
    needle: &str,
    brand: Option<&str>,
) -> Result<uuid::Uuid> {
    #[derive(serde::Deserialize)]
    struct Firm {
        id: uuid::Uuid,
        name: String,
        #[serde(default)]
        brands: Vec<String>,
    }
    let response = reqwest::Client::new()
        .get(format!("{base}/app/api/firms"))
        .bearer_auth(token)
        .send()
        .await
        .context("GET /app/api/firms")?;
    let response = response
        .error_for_status()
        .context("list authorized Firms")?;
    let firms: Vec<Firm> = response.json().await.context("parse Firm directory")?;
    let matches: Vec<_> = firms
        .iter()
        .filter(|firm| firm.name.eq_ignore_ascii_case(needle.trim()))
        .collect();
    let firm = match matches.as_slice() {
        [firm] => firm,
        [] => anyhow::bail!("no Firm with that name is visible to this caller"),
        _ => anyhow::bail!(
            "more than one visible Firm has that name; ask an administrator to disambiguate"
        ),
    };
    if let Some(brand) = brand.filter(|brand| !firm.brands.iter().any(|key| key == brand)) {
        // A brand key belongs to at most one Firm, so name which case this is
        // rather than one undifferentiated refusal (LAW-255).
        let worn = if firm.brands.is_empty() {
            "no brand".to_string()
        } else {
            firm.brands.join(", ")
        };
        let wearer = firms
            .iter()
            .find(|other| other.brands.iter().any(|key| key == brand));
        match wearer {
            Some(other) => anyhow::bail!(
                "brand `{brand}` is worn by a different Firm, `{}`; `{}` wears: {worn}",
                other.name,
                firm.name
            ),
            None => anyhow::bail!(
                "no visible Firm wears brand `{brand}`: the key is unknown or belongs to a Firm \
                 outside this caller's directory; `{}` wears: {worn}",
                firm.name
            ),
        }
    }
    Ok(firm.id)
}

/// `PATCH /app/api/projects/{id}` with `fields`, for the coordinates
/// `navigator project set` records on the live row. Returns the value of
/// [`model::project_surfaces::DRIVE_FOLDER_CHECK_HEADER`] when the server
/// checked a Drive folder named by the patch.
pub async fn patch_project_fields(
    host: &str,
    project_code: &str,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<Option<String>> {
    let (base, token) = resolve(Some(host))?;
    let project_id =
        crate::projects::surfaces::resolve_project_id(&base, &token, project_code).await?;
    let response = reqwest::Client::new()
        .patch(format!("{base}/app/api/projects/{project_id}"))
        .bearer_auth(&token)
        .json(fields)
        .send()
        .await
        .context("PATCH /app/api/projects/{id}")?;
    let status = response.status();
    let drive_folder_check = response
        .headers()
        .get(model::project_surfaces::DRIVE_FOLDER_CHECK_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow::anyhow!(
            "update live Project failed: {status}: {}",
            body.lines().next().unwrap_or_default().trim()
        ));
    }
    Ok(drive_folder_check)
}

/// A Project Draft as origin/main publishes it. Sent with a notation
/// create, it is the template the server opens, whether or not the server
/// hosts a copy of the Project repository.
#[derive(Debug)]
pub struct PublishedDraft {
    pub source: String,
    pub commit_sha: String,
}

/// `navigator site notation create <template-code> --project <code> --client-email …`
/// — open a notation on an **already-existing** matter and surface the
/// notation id. Every notation hangs on a pre-existing Project (the matter
/// is a deliberate prior step, `navigator project create`), so
/// `--project` is required: this resolves the human-facing matter **code**
/// to the Project id, then posts to the project-scoped create route
/// (`POST /app/projects/<project-code>/notations/new`). The template is read
/// from the Project's git repo when authored there, else from the bundled
/// firm catalog. Leaves the questionnaire ready for the site intake flow.
///
/// `answers_from` names a saved answers file (`site notation answers
/// --save-answers`): after the notation opens, every question the
/// questionnaire reaches is answered from the file, so the notation's
/// interpolated fields match the notation the file was saved from. A
/// question the file does not answer fails the create — prefill is whole,
/// never partial.
pub async fn notation_create(
    host: Option<&str>,
    template: &str,
    client_email: &str,
    project_code: &str,
    answers_from: Option<&Path>,
    delivery: Option<&str>,
    published: Option<&PublishedDraft>,
) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let saved = answers_from
            .map(crate::answers_file::load_answers_file)
            .transpose()?;
        // No-redirect client so we read the 303 `Location` (the step URL)
        // rather than following it into the walker's HTML.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("build http client")?;
        let url = format!("{base}/app/projects/{project_code}/notations/new");
        let mut form = vec![("template_code", template), ("client_email", client_email)];
        form.extend(delivery.map(|delivery| ("delivery", delivery)));
        if let Some(published) = published {
            form.push(("source", &published.source));
            form.push(("commit_sha", &published.commit_sha));
        }
        let resp = client
            .post(&url)
            .bearer_auth(&token)
            .form(&form)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        if status.as_u16() != 303 {
            // The walker re-renders its form (200) on a bad email/template;
            // anything but the redirect means no notation was created.
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "notation create did not start the questionnaire (status {status}). \
                 The server reported: {}",
                first_line(&body),
            ));
        }
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let notation_id: Uuid = location
            .trim_start_matches("/app/lawyer/notations/")
            .trim_end_matches("/step")
            .parse()
            .context("parse the notation id from the create redirect")?;
        if let Some(warning) = resp.headers()
            .get("x-navigator-client-signature-warning")
            .and_then(|value| value.to_str().ok())
        {
            eprintln!("{warning}");
        }
        if resp.headers().contains_key("x-navigator-notation-existing") {
            println!("notation {notation_id} already exists; the requested email and prefill were not applied");
            return Ok(());
        }
        println!(
            "{} {}",
            palette::dim("created notation; questionnaire ready — notation"),
            palette::highlight(notation_id.to_string()),
        );
        if let Some(saved) = saved {
            prefill_from_saved_answers(&client, &base, &token, notation_id, &saved).await?;
        }
        println!(
            "{}",
            palette::dim(format!(
                "continue this notation in the live site; notation id: {notation_id}"
            )),
        );
        Ok(())
    })
    .await
}

#[derive(serde::Deserialize)]
struct CreatedNotation {
    notation_id: Uuid,
}

/// Open a catalog or Project notation through the lawyer-scoped JSON API.
pub async fn notation_create_on_project(
    host: Option<&str>,
    template_code: &str,
    client_email: &str,
    project_code: &str,
    answers_from: Option<&Path>,
) -> ExitCode {
    match crate::projects::lifecycle::checkout_draft(Path::new("."), project_code, template_code) {
        Ok(Some(published)) => {
            return notation_create(
                host,
                template_code,
                client_email,
                project_code,
                answers_from,
                None,
                Some(&published),
            )
            .await;
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("navigator site notation create: {error:#}");
            return ExitCode::FAILURE;
        }
    }
    run(async {
        let saved = answers_from.map(crate::answers_file::load_answers_file).transpose()?;
        let (base, token) = resolve(host)?;
        let project_id = crate::projects::surfaces::resolve_project_id(&base, &token, project_code).await?;
        let client = authenticated_client(&base)?;
        let response = client
            .post(format!("{base}/app/api/projects/{project_id}/notations"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "template_code": template_code, "client_email": client_email }))
            .send()
            .await
            .context("POST Project notation")?;
        let status = response.status();
        if !matches!(status, reqwest::StatusCode::OK | reqwest::StatusCode::CREATED) {
            let body = response.text().await.unwrap_or_default();
            return Err(anyhow!("notation create failed: {}", server_error(status, &body)));
        }
        let CreatedNotation { notation_id } = response.json().await.context("read notation id")?;
        if status == reqwest::StatusCode::OK {
            println!("notation {notation_id} already exists; the requested email and prefill were not applied");
            return Ok(());
        }
        println!("created notation {notation_id}");
        if let Some(saved) = saved {
            prefill_from_saved_answers(&client, &base, &token, notation_id, &saved)
                .await
                .with_context(|| format!("resume notation {notation_id} with site notation fill"))?;
        }
        Ok(())
    })
    .await
}

pub async fn notation_retire(host: Option<&str>, notation_id: Uuid) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let request = authenticated_client_builder(&base)?
            .build()?
            .post(format!("{base}/app/api/notations/{notation_id}/retirement"))
            .bearer_auth(token);
        let response = send(request).await.context("retire notation")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!(
                "notation retirement failed: {}",
                server_error(status, &body)
            );
        }
        let saved: serde_json::Value = response.json().await.context("read retired notation")?;
        anyhow::ensure!(
            saved["notation_id"] == notation_id.to_string() && saved["state"] == "retired",
            "the server did not confirm retirement for notation {notation_id}"
        );
        println!("notation {notation_id} is retired; its history is preserved");
        Ok(())
    })
    .await
}

pub async fn notation_supersede(host: Option<&str>, notation_id: Uuid) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let request = authenticated_client_builder(&base)?
            .build()?
            .post(format!("{base}/app/api/notations/{notation_id}/supersession"))
            .bearer_auth(token);
        let response = send(request).await.context("supersede notation")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("notation supersession failed: {}", server_error(status, &body));
        }
        let saved: serde_json::Value = response.json().await.context("read superseded notation")?;
        anyhow::ensure!(
            saved["notation_id"] == notation_id.to_string() && saved["superseded_at"].is_string(),
            "the server did not confirm supersession for notation {notation_id}"
        );
        println!(
            "notation {notation_id} is superseded; open a new one from the published Draft with navigator project onboard"
        );
        Ok(())
    })
    .await
}

pub async fn notation_fill(host: Option<&str>, notation_id: Uuid, path: &Path) -> ExitCode {
    run(notation_prefill(host, notation_id, path)).await
}

/// Resume an existing notation's questionnaire with the saved answers.
pub(crate) async fn notation_prefill(
    host: Option<&str>,
    notation_id: Uuid,
    path: &Path,
) -> Result<()> {
    let saved = crate::answers_file::load_answers_file(path)?;
    let (base, token) = resolve(host)?;
    let client = authenticated_client(&base)?;
    prefill_from_saved_answers(&client, &base, &token, notation_id, &saved).await
}

/// Answer a notation's questionnaire entirely from a saved answers file:
/// walk the same `/app/lawyer/notations/:id/step` route the intake walker
/// uses, posting each question's saved `state: value` as the answer.
/// Scalars and record selections use the same form fields as the walker.
/// People answers use its ordered row fields.
async fn prefill_from_saved_answers(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    notation_id: Uuid,
    saved: &crate::answers_file::SavedAnswers,
) -> Result<()> {
    let mut answered = 0u32;
    let mut previous_question = None;
    loop {
        let step = fetch_step(client, base, token, notation_id).await?;
        let Some(question) = step.question else {
            if answered > 0 {
                println!(
                    "{} {} questions prefilled from the answers file",
                    palette::dim("prefilled"),
                    palette::highlight(answered.to_string()),
                );
                return Ok(());
            }
            // Every answer is already filed. A completion an earlier fill
            // could not carry to review resumes here; the server drives a
            // notation still at BEGIN exactly once.
            let resp = client
                .post(format!("{base}/app/lawyer/notations/{notation_id}/step"))
                .bearer_auth(token)
                .form(&[("_nav_action", "resume")])
                .send()
                .await
                .context("POST step (resume)")?;
            let status = resp.status();
            if !status.is_success() && !status.is_redirection() && status.as_u16() != 422 {
                let body = resp.text().await.unwrap_or_default();
                return Err(anyhow!(
                    "the questionnaire is complete but did not reach lawyer review: {}",
                    server_error(status, &body),
                ));
            }
            let state = fetch_status(base, token, notation_id).await?.state;
            if state == "BEGIN" {
                return Err(anyhow!(
                    "the questionnaire is complete but notation {notation_id} is still at BEGIN"
                ));
            }
            println!(
                "{} every question was already answered — state {}",
                palette::dim("resumed"),
                palette::highlight(&state),
            );
            return Ok(());
        };
        if previous_question.as_deref() == Some(question.code.as_str()) {
            return Err(anyhow!(
                "the questionnaire did not accept the saved answer for `{}`",
                question.code
            ));
        }
        let Some(value) = saved.get(&question.code) else {
            return Err(anyhow!(
                "the answers file has no answer for question `{}` ({}); prefill covers every \
                 question — save a complete notation's answers or answer `{}` interactively",
                question.code,
                question.prompt,
                question.code,
            ));
        };
        let mut fields = saved_step_fields(&question, value)
            .with_context(|| format!("read saved answer for `{}`", question.code))?;
        fields.push(("_nav_question_code".to_string(), question.code.clone()));
        let request = client
            .post(format!("{base}/app/lawyer/notations/{notation_id}/step"))
            .form(&fields);
        let action = format!("prefilling `{}`", question.code);
        send_notation(request, token, "POST step", &action, true).await?;
        println!(
            "{} {}",
            palette::dim("prefilled"),
            palette::highlight(&question.code)
        );
        previous_question = Some(question.code);
        answered += 1;
    }
}

fn saved_step_fields(
    question: &StepQuestion,
    answer: &serde_yaml::Value,
) -> Result<Vec<(String, String)>> {
    let value = answer.get("value").unwrap_or(answer);
    if model::question_registry::answer_type_is_aggregate(&question.answer_type) {
        let rows: Vec<std::collections::BTreeMap<String, serde_yaml::Value>> = match value.as_str()
        {
            Some(json) => serde_json::from_str(json).context("parse saved People rows")?,
            None => serde_yaml::from_value(value.clone()).context("read People rows")?,
        };
        let mut fields = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            for (part, value) in row {
                anyhow::ensure!(
                    model::question_registry::PERSON_ROW_PARTS.contains(&part.as_str()),
                    "unknown People row field `{part}`"
                );
                fields.push((
                    format!("p{index}_{part}"),
                    crate::answers_file::saved_scalar(value)?,
                ));
            }
        }
        return Ok(fields);
    }
    if question.answer_type == model::question_registry::QuestionType::Person.as_str() {
        if let Some(id) = saved_person_selection(question, answer)? {
            return Ok(vec![("id".into(), id.to_string())]);
        }
    }
    if let Some(id) = answer.get("id") {
        return picker_selection_fields(question, &crate::answers_file::saved_scalar(id)?);
    }
    let raw = crate::answers_file::saved_scalar(value)?;
    if question.has_candidates()
        && (raw.trim().parse::<usize>().is_ok() || raw.trim().parse::<Uuid>().is_ok())
    {
        return picker_selection_fields(question, &raw);
    }
    Ok(vec![("value".to_string(), raw)])
}

/// The step supplies only Person candidates in the Notation's Project scope.
/// Post their id so the server records the current Person name and identity.
fn saved_person_selection(
    question: &StepQuestion,
    answer: &serde_yaml::Value,
) -> Result<Option<Uuid>> {
    let record = answer.get("value").unwrap_or(answer);
    let matches: Vec<_> = if let Some(value) = answer.get("id").or_else(|| record.get("id")) {
        let id = crate::answers_file::saved_scalar(value)?;
        let id = Uuid::parse_str(id.trim()).context("Person id must be a UUID")?;
        question
            .candidates
            .iter()
            .filter(|person| person.id == id)
            .collect()
    } else if let Some(value) = record.get("email").or_else(|| answer.get("email")) {
        let email = crate::answers_file::saved_scalar(value)?;
        anyhow::ensure!(!email.trim().is_empty(), "Person email must be present");
        question
            .candidates
            .iter()
            .filter(|person| person.email.eq_ignore_ascii_case(email.trim()))
            .collect()
    } else if let Some(value) = record.get("name").or_else(|| answer.get("name")) {
        let name = crate::answers_file::saved_scalar(value)?;
        anyhow::ensure!(!name.trim().is_empty(), "Person name must be present");
        question
            .candidates
            .iter()
            .filter(|person| person.name.eq_ignore_ascii_case(name.trim()))
            .collect()
    } else if let Some(value) = record.as_str().map(str::trim) {
        if let Ok(id) = Uuid::parse_str(value) {
            question
                .candidates
                .iter()
                .filter(|person| person.id == id)
                .collect()
        } else if value.contains('@') {
            question
                .candidates
                .iter()
                .filter(|person| person.email.eq_ignore_ascii_case(value))
                .collect()
        } else {
            return Ok(None);
        }
    } else {
        return Ok(None);
    };
    let [person] = matches.as_slice() else {
        anyhow::bail!(
            "expected one matching Person on this Project; provide an unambiguous Person id or email"
        );
    };
    Ok(Some(person.id))
}

/// Server response to a notation-draft POST: the draft's path on the
/// deployment, plus the notation run the push opened (LAW-203). Joined
/// with `base` to print and open the full URLs.
#[derive(Debug, Deserialize)]
struct NotationDraftCreated {
    id: Uuid,
    path: String,
    /// The run the push opened, when it opened one.
    notation_id: Option<Uuid>,
}

/// `hudson notation preview <file>` (LAW-29) — push a template as a
/// **draft** to the Project it belongs to: `POST
/// /app/projects/{project_code}/notations/draft`. The push persists and
/// validates the pushed source, enforces the engagement-first rule, and
/// opens a real notation run — the server returns the draft's path and
/// the run's (see `portal::notation_draft`). `code` is the template's file
/// stem, which the server stores and lints it under. Returns the draft's
/// id, the run's id when one opened, and the draft's full URL on the
/// deployment.
pub async fn create_notation_draft(
    host: Option<&str>,
    project_code: &str,
    slug: &str,
    code: &str,
    source: &str,
) -> Result<(Uuid, Option<Uuid>, String)> {
    let (base, token) = resolve(host)?;
    let client = reqwest::Client::new();
    let url = format!("{base}/app/projects/{project_code}/notations/draft");
    let resp = client
        .post(&url)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "slug": slug, "code": code, "source": source }))
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(anyhow!(draft_push_refusal(status, &body)));
    }
    let created: NotationDraftCreated =
        resp.json().await.context("parse notation-draft response")?;
    Ok((
        created.id,
        created.notation_id,
        format!("{base}{}", created.path),
    ))
}

/// Open the selected bytes as a counsel-only review run, with no publication.
pub async fn review_local_notation_draft(
    file: &Path,
    project: Option<&str>,
    host: Option<&str>,
) -> ExitCode {
    run(async {
        let manifest = crate::projects::matter::find_manifest(file)
            .and_then(|path| crate::projects::manifest::read(path.parent()?));
        let project = project
            .or_else(|| manifest.as_ref().and_then(|manifest| manifest.project.as_deref()))
            .filter(|project| model::projects::is_valid_code(project))
            .context("pass a valid --project or use a Project checkout")?;
        let host = host.or_else(|| manifest.as_ref().and_then(|manifest| manifest.host.as_deref()));
        let code = file.file_stem().and_then(std::ffi::OsStr::to_str).context("Draft file must have a UTF-8 name")?;
        let source = std::fs::read_to_string(file).context("read local Draft")?;
        let (base, token) = resolve(host)?;
        let request = authenticated_client(&base)?
            .post(format!("{base}/app/projects/{project}/notations/draft"))
            .json(&serde_json::json!({
                "slug": code.replace('_', "-"), "code": code, "source": source, "counsel_only": true,
            }));
        let (status, body) = send_as(request, &token, "POST counsel Draft review").await?;
        if !status.is_success() {
            return Err(anyhow!(draft_push_refusal(status, &body)));
        }
        let preview: NotationDraftCreated = serde_json::from_str(&body).context("parse counsel Draft review")?;
        println!("{base}{}", preview.path);
        Ok(())
    }).await
}

/// The message for a refused draft push. A 422 is the server's verdict on
/// the template and lists every blocking violation one per line, so the
/// whole body is the answer; any other status keeps to its first line.
fn draft_push_refusal(status: reqwest::StatusCode, body: &str) -> String {
    let reported = if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
        let lines: Vec<&str> = body
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.trim().is_empty())
            .collect();
        if lines.is_empty() {
            first_line(body)
        } else {
            lines.join("\n")
        }
    } else {
        first_line(body)
    };
    format!("could not push a draft (status {status}). The server reported: {reported}")
}

/// `navigator site notation list --project <code>` — inspect the private
/// notation inventory for one matter without opening its browser workbench.
pub async fn notation_list(host: Option<&str>, project_code: &str, json: bool) -> ExitCode {
    run(async {
        let rows = fetch_notation_board(host, project_code).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            println!("{}", notation_board(&rows));
        }
        Ok(())
    })
    .await
}

/// List existing agreements with the identifiers needed to prepare a Notation or read a filed document.
pub async fn onboarding_agreements(host: Option<&str>, json: bool) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let rows: Vec<model::projects::OnboardingAgreement> = authenticated_client_builder(&base)?
            .build()?
            .get(format!("{base}/app/api/onboarding-agreements"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else if rows.is_empty() {
            println!("No onboarding agreements on your participating Projects.");
        } else {
            for row in rows {
                let reference = row
                    .notation_id
                    .map(|id| format!("notation {id}"))
                    .or_else(|| row.document_id.map(|id| format!("document {id}")))
                    .unwrap_or_default();
                println!(
                    "{}  {}  {}  {}",
                    row.project, row.title, row.state, reference
                );
            }
        }
        Ok(())
    })
    .await
}

/// `navigator project notations` — the manifest-scoped workflow board and its
/// pre-flight status. Exit non-zero when a template has never run or a review
/// state has exceeded the requested age.
pub async fn project_notations(
    host: Option<&str>,
    project_code: &str,
    stale_after: chrono::Duration,
    json: bool,
) -> ExitCode {
    run(async {
        let rows = fetch_notation_board(host, project_code).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            println!("{}", notation_board(&rows));
        }
        let now = chrono::Utc::now();
        let stale = rows.iter().any(|row| {
            let Some(state) = row.current_state.as_deref() else {
                return false;
            };
            if !(state.starts_with("reask__client") || state.starts_with("lawyer_review")) {
                return false;
            }
            row.last_transition_at
                .as_deref()
                .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                .is_none_or(|entered| now.signed_duration_since(entered) > stale_after)
        });
        let never_started = rows.iter().any(|row| row.notation_id.is_none());
        let stale_template = rows.iter().any(|row| row.template_stale);
        if stale || never_started || stale_template {
            return Err(anyhow!(
                "notation pre-flight found never-started work, stale review states, or runs whose template changed on main"
            ));
        }
        Ok(())
    })
    .await
}

/// One row of `GET /app/api/projects/{code}/notation-inventory`: a run or a
/// never-started template on the Project's notation board. The deployment's
/// `webapp::lawyer_project_notations::ProjectNotationRow` serializes it; the
/// CLI keeps its own read side so the lean binary never links the web client.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectNotationRow {
    pub template_code: String,
    pub notation_id: Option<String>,
    pub current_state: Option<String>,
    pub workflow_states: Vec<String>,
    pub state_entered_at: std::collections::BTreeMap<String, String>,
    pub respondent_email: Option<String>,
    pub signature_request_id: Option<String>,
    #[serde(default)]
    pub signature_state: Option<String>,
    /// The run was superseded and no longer holds the matter.
    #[serde(default)]
    pub superseded: bool,
    /// How a superseded run ended: `voided` or `cancelled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_state: Option<String>,
    pub last_transition_at: Option<String>,
    /// Whether the run's render no longer matches what the Project publishes:
    /// its Draft changed on main, or it was rendered on another Brand's
    /// letterhead.
    #[serde(default)]
    pub template_stale: bool,
    /// The Project repository commit the run's Draft was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_source_commit_sha: Option<String>,
    /// The Brand whose letterhead framed the run's rendered document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_brand_key: Option<String>,
}

impl ProjectNotationRow {
    /// Display the reason this row has no Notation UUID.
    #[must_use]
    pub fn unopened_label(&self) -> &'static str {
        match self.current_state.as_deref() {
            Some("creation_failed") => "creation failed",
            Some("published_draft_invalid") => "published Draft failed validation",
            Some("published_draft_unsupported_kind") => "published Draft has an unsupported kind",
            _ => "never started",
        }
    }
}

async fn fetch_notation_board(
    host: Option<&str>,
    project_code: &str,
) -> Result<Vec<ProjectNotationRow>> {
    let mut rows = fetch_site_notation_board(host, project_code).await?;
    if let Ok(root) = std::env::current_dir() {
        mark_checkout_stale_runs(&root, project_code, &mut rows);
    }
    Ok(rows)
}

/// Flag a run stale when this checkout's published Draft differs from the
/// Draft at the commit the run was opened from — the site cannot always read
/// the Project's repository, and the checkout can.
fn mark_checkout_stale_runs(root: &Path, project_code: &str, rows: &mut [ProjectNotationRow]) {
    for row in rows.iter_mut().filter(|row| !row.template_stale) {
        let Some(pinned) = row.template_source_commit_sha.as_deref() else {
            continue;
        };
        if crate::projects::lifecycle::published_draft_changed_since(
            root,
            project_code,
            &row.template_code,
            pinned,
        ) {
            row.template_stale = true;
        }
    }
}

async fn fetch_site_notation_board(
    host: Option<&str>,
    project_code: &str,
) -> Result<Vec<ProjectNotationRow>> {
    let client = DocumentClient::connect(host, project_code).await?;
    let url = format!(
        "{}/app/api/projects/{}/notation-inventory",
        client.base, client.project_id
    );
    let response = client
        .client
        .get(&url)
        .bearer_auth(&client.token)
        .send()
        .await
        .context("Notation inventory unavailable: site request failed")?;
    decode_notation_inventory(response).await
}

async fn decode_notation_inventory(response: reqwest::Response) -> Result<Vec<ProjectNotationRow>> {
    let status = response.status();
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|id| id.to_str().ok())
        .filter(|id| Uuid::parse_str(id).is_ok())
        .map_or_else(String::new, |id| format!(" (request {id})"));
    match status.as_u16() {
        401 | 403 | 404 => anyhow::bail!(
            "Notation inventory unavailable: verify site sign-in and Project participation ({status}){request_id}"
        ),
        _ if !status.is_success() => anyhow::bail!(
            "Notation inventory unavailable: the Navigator site could not read the inventory ({status}){request_id}"
        ),
        _ => {}
    }
    response.json().await.with_context(|| {
        format!("Notation inventory unavailable: response does not match the inventory schema{request_id}")
    })
}

#[cfg(test)]
#[tokio::test]
async fn notation_inventory_distinguishes_empty_permission_schema_and_upstream() {
    use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let request = "01800000-0000-7000-8000-000000000001";
    for (code, body, expected) in [
        (200, "[]", None),
        (403, "{}", Some("Project participation")),
        (200, "{}", Some("inventory schema")),
        (500, "{}", Some("site could not read the inventory")),
    ] {
        server.reset().await;
        Mock::given(path("/inventory"))
            .respond_with(
                ResponseTemplate::new(code)
                    .insert_header("x-request-id", request)
                    .set_body_string(body),
            )
            .mount(&server)
            .await;
        let response = reqwest::get(format!("{}/inventory", server.uri()))
            .await
            .unwrap();
        let result = decode_notation_inventory(response).await;
        if let Some(expected) = expected {
            let message = result
                .err()
                .expect("inventory read should fail")
                .to_string();
            assert!(
                message.contains(expected) && message.contains(request),
                "{message}"
            );
        } else {
            assert!(result.unwrap().is_empty());
        }
    }
}

/// The success body of `POST /app/api/notations/{id}/signature`.
#[derive(Deserialize)]
struct NotationEnvelope {
    notation_id: Uuid,
    state: String,
    signature_request_id: String,
}

/// Prepare or send one notation's signature envelope (LAW-270). The Project
/// — host and code — comes from the `navigator.yaml` in the current
/// checkout. A prepare holds a validated draft on the provider: the
/// workflow does not advance and no signer is notified. A send dispatches
/// the envelope — promoting one a previous prepare created instead of
/// creating a second one — and stamps the returned envelope id on the
/// notation's document pointer in the checkout, the committed `blobs/**`
/// YAML the signed copy files under.
pub async fn notation_envelope(
    host: Option<&str>,
    notation_id: Uuid,
    prepare: bool,
    open: bool,
) -> ExitCode {
    notation_envelope_in(Path::new("."), host, notation_id, prepare, open).await
}

/// [`notation_envelope`] against an explicit checkout root — the testable
/// core; the command reads the checkout the process sits in.
async fn notation_envelope_in(
    root: &Path,
    explicit_host: Option<&str>,
    notation_id: Uuid,
    prepare: bool,
    open: bool,
) -> ExitCode {
    let Some((host, project_code)) = envelope_target(root, explicit_host) else {
        return ExitCode::from(2);
    };
    run(async {
        let (base, token, client) = envelope_transport(&host, project_code.as_deref()).await?;
        let url = format!("{base}/app/api/notations/{notation_id}/signature");
        let request = client
            .post(&url)
            .json(&serde_json::json!({ "prepare": prepare }));
        let call = format!("POST {url}");
        let body = send_notation(request, &token, &call, "notation envelope", false).await?;
        let envelope: NotationEnvelope =
            serde_json::from_str(&body).with_context(|| format!("parse {url} response"))?;
        if prepare {
            println!(
                "prepared envelope {} for notation {} (state: {})",
                palette::highlight(&envelope.signature_request_id),
                palette::highlight(envelope.notation_id.to_string()),
                envelope.state
            );
            let href = sender_view_url(&base, envelope.notation_id);
            println!("open in DocuSign: {href}");
            if open {
                let _ = crate::host::open_browser(&href);
            }
            let site = explicit_host.map(|_| format!(" --host {base}")).unwrap_or_default();
            println!("after approval, dispatch with: navigator notation envelope send {notation_id}{site}");
            return Ok(());
        }
        println!(
            "sent envelope {} for notation {} (state: {})",
            palette::highlight(&envelope.signature_request_id),
            palette::highlight(envelope.notation_id.to_string()),
            envelope.state
        );
        if let Some(project_code) = project_code {
            stamp_envelope_on_pointer(root, &host, &project_code, &envelope).await;
        }
        Ok(())
    })
    .await
}

/// An explicit site selects a remote Notation without writing a local Project pointer.
fn envelope_target(root: &Path, host: Option<&str>) -> Option<(String, Option<String>)> {
    if let Some(host) = host {
        return Some((host.to_owned(), None));
    }
    let Some(manifest) = crate::projects::manifest::read(root) else {
        eprintln!(
            "navigator notation envelope: no navigator.yaml in the current directory; select a site with --host"
        );
        return None;
    };
    let (Some(host), Some(project)) = (manifest.host, manifest.project) else {
        eprintln!("navigator notation envelope: navigator.yaml must declare host and project.name");
        return None;
    };
    Some((host, Some(project)))
}

async fn envelope_transport(
    host: &str,
    project: Option<&str>,
) -> Result<(String, String, reqwest::Client)> {
    if let Some(project) = project {
        let site = DocumentClient::connect(Some(host), project).await?;
        return Ok((site.base, site.token, site.client));
    }
    let (base, token) = resolve(Some(host))?;
    let client = authenticated_client(&base)?;
    Ok((base, token, client))
}

fn sender_view_url(base: &str, notation_id: Uuid) -> String {
    format!("{base}/app/lawyer/notations/{notation_id}/sender-view")
}

/// Stamp the sent envelope's id on the checkout pointer the notation's
/// signed copy files under. The provider id must be a well-formed UUID —
/// the pointer field is a UUID by schema, and `DocuSign`'s ids are; a fake
/// provider's `fake-…-1` id is reported but not stamped. A checkout with
/// no matching pointer is a notice, not an error: the send itself
/// succeeded, and the id stays on the printed line.
async fn stamp_envelope_on_pointer(
    root: &Path,
    host: &str,
    project_code: &str,
    envelope: &NotationEnvelope,
) {
    let Ok(envelope_id) = Uuid::parse_str(&envelope.signature_request_id) else {
        eprintln!(
            "note: envelope id {} is not a UUID; the document pointer was not stamped",
            envelope.signature_request_id
        );
        return;
    };
    let template_code = match fetch_notation_board(Some(host), project_code).await {
        Ok(rows) => rows
            .into_iter()
            .find(|row| {
                row.notation_id.as_deref() == Some(envelope.notation_id.to_string().as_str())
            })
            .map(|row| row.template_code),
        Err(error) => {
            eprintln!(
                "note: could not list the notation board ({error:#}); the document pointer was not stamped"
            );
            return;
        }
    };
    let Some(template_code) = template_code else {
        eprintln!(
            "note: no notation board row for {}; the document pointer was not stamped",
            envelope.notation_id
        );
        return;
    };
    // The template's leading segment is the pointer folder the document
    // files under: `onboarding__letter` lives under `blobs/onboarding/`.
    let template_kind = template_code.split("__").next().unwrap_or(&template_code);
    match crate::document_sync::link_envelope_to_pointer(root, template_kind, envelope_id) {
        Ok(Some(path)) => println!(
            "stamped envelope {} on {}",
            envelope_id,
            palette::highlight(path.display().to_string())
        ),
        Ok(None) => eprintln!(
            "note: no unstamped pointer under blobs/{template_kind}/; the document pointer was not stamped"
        ),
        Err(error) => eprintln!("note: stamping the document pointer failed: {error:#}"),
    }
}

/// One declared signer's step in the envelope status body.
#[derive(Deserialize)]
struct NotationSignerStatus {
    role: String,
    signed: bool,
    name: Option<String>,
    email: Option<String>,
}

/// The success body of `GET /app/api/notations/{id}/signature`. Every
/// field beyond the notation id is absent for a notation that has not
/// prepared or sent an envelope yet.
#[derive(Deserialize)]
struct NotationSignatureStatus {
    notation_id: Uuid,
    #[serde(default)]
    signature_request_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    signers: Vec<NotationSignerStatus>,
    #[serde(default)]
    sender_view_href: Option<String>,
    #[serde(default)]
    provider_placements: Option<model::documents::ProviderSignaturePlacements>,
}

/// Inspect the anchors on the exact stored PDF without creating an envelope.
pub async fn notation_envelope_placements(
    host: Option<&str>,
    notation_id: Uuid,
    json: bool,
) -> ExitCode {
    let Some((host, project_code)) = envelope_target(Path::new("."), host) else {
        return ExitCode::from(2);
    };
    run(async {
        let (base, token, client) = envelope_transport(&host, project_code.as_deref()).await?;
        let pdf = fetch_notation_document(&client, &base, &token, notation_id).await?;
        let mut report = signature_placements(&pdf)?;
        let url = format!("{base}/app/api/notations/{notation_id}/signature");
        let body = send_notation(
            client.get(&url).query(&[("placements", true)]),
            &token,
            "GET signature placements",
            "notation envelope placements",
            false,
        )
        .await?;
        let envelope: NotationSignatureStatus =
            serde_json::from_str(&body).context("parse signature placements")?;
        if let Some(provider) = envelope.provider_placements {
            report.compare_provider(provider);
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("PDF SHA-256 {}", report.pdf_sha256);
            for row in &report.measured.fields {
                println!(
                    "  {} {} on page {} at ({:.2}, {:.2}) pt from top left [{}]",
                    row.role, row.field, row.page, row.x, row.y, row.anchor,
                );
            }
            for anchor in &report.measured.duplicate_anchors {
                println!("  duplicate anchor: {anchor}");
            }
            for anchor in &report.measured.missing_anchors {
                println!("  missing anchor: {anchor}");
            }
            if let Some(provider) = &report.provider {
                println!(
                    "DocuSign draft {} (provider coordinates)",
                    provider.draft.envelope_id
                );
                for row in &provider.draft.fields {
                    println!(
                        "  {} {} on page {:?} at ({:?}, {:?}) [{}]",
                        row.role.as_deref().unwrap_or("unknown signer"),
                        row.field,
                        row.page,
                        row.x,
                        row.y,
                        row.anchor.as_deref().unwrap_or("unanchored")
                    );
                }
                for anchor in &provider.missing {
                    println!("  missing at DocuSign: {anchor}");
                }
                for anchor in &provider.duplicates {
                    println!("  duplicate at DocuSign: {anchor}");
                }
                for anchor in &provider.unexpected {
                    println!("  missing from reviewed PDF: {anchor}");
                }
                for anchor in &provider.mismatched {
                    println!("  different signer, field, document, or page at DocuSign: {anchor}");
                }
            }
        }
        Ok(())
    })
    .await
}

#[derive(Serialize)]
struct SignaturePlacementReport {
    pdf_sha256: String,
    units: &'static str,
    origin: &'static str,
    #[serde(flatten)]
    measured: pdf::signing::MeasuredPlacements,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<ProviderPlacementComparison>,
}

#[derive(Serialize)]
struct ProviderPlacementComparison {
    draft: model::documents::ProviderSignaturePlacements,
    missing: Vec<String>,
    duplicates: Vec<String>,
    unexpected: Vec<String>,
    mismatched: Vec<String>,
}

impl SignaturePlacementReport {
    fn compare_provider(&mut self, draft: model::documents::ProviderSignaturePlacements) {
        use std::collections::{BTreeMap, BTreeSet};

        let mut provider_by_anchor = BTreeMap::<&str, Vec<_>>::new();
        for field in &draft.fields {
            if let Some(anchor) = field.anchor.as_deref() {
                provider_by_anchor.entry(anchor).or_default().push(field);
            }
        }
        let (mut missing, mut duplicates, mut mismatched) = (Vec::new(), Vec::new(), Vec::new());
        let local_anchors: BTreeSet<_> = self
            .measured
            .fields
            .iter()
            .map(|field| field.anchor.as_str())
            .collect();
        for field in &self.measured.fields {
            let anchor = field.anchor.as_str();
            match provider_by_anchor.get(anchor).map(Vec::as_slice) {
                None => missing.push(anchor.to_owned()),
                Some([actual]) => {
                    let page_matches = actual.page.is_none_or(|page| page as usize == field.page);
                    let document_matches = actual.document_id.as_deref().is_none_or(|id| id == "1");
                    if actual.role.as_deref() != Some(field.role.as_str())
                        || actual.field != field.field
                        || !page_matches
                        || !document_matches
                    {
                        mismatched.push(anchor.to_owned());
                    }
                }
                Some(_) => duplicates.push(anchor.to_owned()),
            }
        }
        let unexpected = provider_by_anchor
            .keys()
            .filter(|anchor| !local_anchors.contains(**anchor))
            .map(|anchor| (*anchor).to_owned())
            .collect();
        self.provider = Some(ProviderPlacementComparison {
            draft,
            missing,
            duplicates,
            unexpected,
            mismatched,
        });
    }
}

fn signature_placements(bytes: &[u8]) -> Result<SignaturePlacementReport> {
    Ok(SignaturePlacementReport {
        pdf_sha256: model::documents::sha256_hex(bytes),
        units: "points",
        origin: "top_left",
        measured: pdf::signing::measure(bytes)?,
        provider: None,
    })
}

#[cfg(test)]
#[test]
fn signing_placements_read_the_exact_two_page_pdf_and_report_anchor_collisions() {
    let rendered = pdf::render(concat!(
        "nlsig-client-signature-1 nlsig-client-date-1\n#pagebreak()\n",
        "nlsig-firm-signature-1 nlsig-firm-date-1",
    ))
    .unwrap();
    let report = signature_placements(&rendered).unwrap();
    assert_eq!(report.pdf_sha256, model::documents::sha256_hex(&rendered));
    let fields: Vec<_> = report
        .measured
        .fields
        .iter()
        .map(|row| (row.page, row.role.as_str(), row.field.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            (1, "client", "signature"),
            (1, "client", "date"),
            (2, "firm", "signature"),
            (2, "firm", "date"),
        ]
    );
    assert!(report.measured.fields.iter().all(|row| {
        row.x >= 0.0 && row.x < row.page_width && row.y >= 0.0 && row.y < row.page_height
    }));
    let provider = model::documents::ProviderSignaturePlacements {
        envelope_id: "synthetic-envelope".into(),
        fields: report
            .measured
            .fields
            .iter()
            .map(|field| model::documents::ProviderSignaturePlacement {
                role: Some(field.role.clone()),
                field: field.field.clone(),
                anchor: Some(field.anchor.clone()),
                document_id: Some("1".into()),
                page: u32::try_from(field.page).ok(),
                x: Some(80),
                y: Some(180),
            })
            .collect(),
    };
    let mut report = report;
    report.compare_provider(provider.clone());
    let compared = report.provider.unwrap();
    assert!(compared.missing.is_empty());
    assert!(compared.unexpected.is_empty());
    assert!(compared.duplicates.is_empty());
    assert!(compared.mismatched.is_empty());
    let edited = pdf::render(concat!(
        "nlsig-client-signature-1 nlsig-client-date-1\n#pagebreak()\n",
        "nlsig-firm-signature-1",
    ))
    .unwrap();
    let mut report = signature_placements(&edited).unwrap();
    report.compare_provider(provider.clone());
    assert_eq!(report.provider.unwrap().unexpected, ["nlsig-firm-date-1"]);
    let mut duplicate = provider;
    let repeated_field = duplicate.fields[0].clone();
    duplicate.fields.push(repeated_field);
    duplicate.fields.remove(3);
    let mut report = signature_placements(&rendered).unwrap();
    report.compare_provider(duplicate);
    let compared = report.provider.unwrap();
    assert_eq!(compared.duplicates, ["nlsig-client-signature-1"]);
    assert_eq!(compared.missing, ["nlsig-firm-date-1"]);
    let repeated = pdf::render("nlsig-client-signature-2 nlsig-client-signature-2").unwrap();
    let report = signature_placements(&repeated).unwrap();
    assert_eq!(
        report.measured.duplicate_anchors,
        ["nlsig-client-signature-2"]
    );
    assert_eq!(
        report.measured.missing_anchors,
        ["nlsig-client-signature-1"]
    );
}

/// Report one notation's envelope status (LAW-326). The Project — host and
/// code — comes from the `navigator.yaml` in the current checkout. The
/// read is the REST status door's composition: the durable signature
/// record the prepare/send flow wrote, stamped by the completion webhook.
/// `navigator notation envelope void <notation-id> --reason <reason>`: void
/// the envelope recorded on the notation through the Firm envelope door,
/// which records the void on the notation.
pub async fn notation_envelope_void(
    host: Option<&str>,
    notation_id: Uuid,
    reason: &str,
) -> ExitCode {
    let envelope = async {
        let (base, token) = resolve(host)?;
        let url = format!("{base}/app/api/notations/{notation_id}/signature");
        let response = authenticated_client_builder(&base)?
            .build()?
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::ensure!(
            status.is_success(),
            "GET {url}: {}",
            server_error(status, &body)
        );
        let envelope: NotationSignatureStatus =
            serde_json::from_str(&body).with_context(|| format!("parse {url} response"))?;
        envelope
            .signature_request_id
            .ok_or_else(|| anyhow!("notation {notation_id} has no envelope to void"))
    }
    .await;
    match envelope {
        Ok(envelope) => crate::projects::firm_envelope::void(host, &envelope, reason).await,
        Err(error) => {
            eprintln!("navigator notation envelope void: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn notation_envelope_status(host: Option<&str>, notation_id: Uuid) -> ExitCode {
    notation_envelope_status_in(Path::new("."), host, notation_id).await
}

/// [`notation_envelope_status`] against an explicit checkout root — the
/// testable core; the command reads the checkout the process sits in.
async fn notation_envelope_status_in(
    root: &Path,
    explicit_host: Option<&str>,
    notation_id: Uuid,
) -> ExitCode {
    let Some((host, project_code)) = envelope_target(root, explicit_host) else {
        return ExitCode::from(2);
    };
    run(async {
        let (base, token, client) = envelope_transport(&host, project_code.as_deref()).await?;
        let url = format!("{base}/app/api/notations/{notation_id}/signature");
        let call = format!("GET {url}");
        let action = "notation envelope status";
        let body = send_notation(client.get(&url), &token, &call, action, false).await?;
        let envelope: NotationSignatureStatus =
            serde_json::from_str(&body).with_context(|| format!("parse {url} response"))?;
        let (Some(request_id), Some(state)) = (&envelope.signature_request_id, &envelope.state)
        else {
            println!(
                "no envelope linked to notation {}",
                palette::highlight(envelope.notation_id.to_string())
            );
            println!("If you sent it in DocuSign, run navigator site notation adopt-envelope");
            let site = explicit_host
                .map(|_| format!(" --host {base}"))
                .unwrap_or_default();
            println!(
                "For a new envelope, run navigator notation envelope prepare {notation_id}{site}"
            );
            return Ok(());
        };
        println!(
            "envelope {} on {} via {} (state: {})",
            palette::highlight(request_id),
            palette::highlight(envelope.notation_id.to_string()),
            envelope.provider.as_deref().unwrap_or("unknown"),
            state
        );
        for signer in &envelope.signers {
            let step = if signer.signed {
                "signed"
            } else if matches!(state.as_str(), "requested" | "sent") {
                "waiting"
            } else {
                "not signed"
            };
            if let (Some(name), Some(email)) = (&signer.name, &signer.email) {
                println!("  {}: {name} <{email}> ({step})", signer.role);
            } else {
                println!("  {}: {}", signer.role, step);
            }
        }
        if let Some(href) = &envelope.sender_view_href {
            println!("open in DocuSign: {base}{href}");
        }
        Ok(())
    })
    .await
}

/// Resolve store defaults and optional saved Notation Answers for a PDF.
pub(crate) async fn pdf_project_answers(
    file: &Path,
    from: Option<&str>,
    overrides: Vec<(String, String)>,
) -> Result<crate::answers_file::PdfAnswers> {
    use std::collections::BTreeMap;

    let Some(manifest) = crate::projects::matter::find_manifest(file)
        .and_then(|path| crate::projects::manifest::read(path.parent()?))
    else {
        anyhow::ensure!(from.is_none(), "--answers-from requires a Project checkout");
        return Ok(crate::answers_file::PdfAnswers::with_overrides(
            BTreeMap::new(),
            BTreeMap::new(),
            overrides,
        ));
    };
    let Some(code) = manifest.project.as_deref() else {
        anyhow::ensure!(from.is_none(), "--answers-from requires a Project code");
        return Ok(crate::answers_file::PdfAnswers::with_overrides(
            BTreeMap::new(),
            BTreeMap::new(),
            overrides,
        ));
    };
    let host = manifest.host.as_deref();
    let remote = match DocumentClient::connect(host, code).await {
        Ok(remote) => remote,
        Err(_) if from.is_none() => {
            eprintln!("navigator: Project defaults are unavailable; using explicit Answers");
            return Ok(crate::answers_file::PdfAnswers::with_overrides(
                BTreeMap::new(),
                BTreeMap::new(),
                overrides,
            ));
        }
        Err(error) => return Err(error),
    };
    let project_path = format!("/app/api/projects/{}", remote.project_id);
    let template_text =
        std::fs::read_to_string(file).context("read Draft for PDF Answer defaults")?;
    let placeholders = crate::answers_file::pdf_placeholders(&template_text);
    let mut fields = remote
        .pdf_store_defaults(&project_path, &manifest, &placeholders)
        .await?;
    let mut sources: BTreeMap<_, _> = fields
        .keys()
        .map(|field| (field.clone(), "Project store"))
        .collect();
    for (prefix, email) in [
        ("person__client_dri", manifest.client_dri),
        ("person__firm_attorney", manifest.lawyer_dri),
    ] {
        if email.is_some() && fields.contains_key(prefix) {
            for field in fields.keys().filter(|field| field.starts_with(prefix)) {
                sources.insert(field.clone(), "manifest and Person store");
            }
        }
    }
    if let Some(from) = from {
        let previous = remote.pdf_prior_answers(&project_path, file, from).await?;
        sources.extend(
            previous
                .keys()
                .map(|field| (field.clone(), "previous Notation")),
        );
        fields.extend(previous);
    }
    Ok(crate::answers_file::PdfAnswers::with_overrides(
        fields, sources, overrides,
    ))
}

impl DocumentClient {
    async fn pdf_store_defaults(
        &self,
        project_path: &str,
        manifest: &crate::projects::manifest::Manifest,
        placeholders: &std::collections::BTreeSet<&str>,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        use std::collections::BTreeMap;
        let project = self
            .pdf_answer_json::<serde_json::Value>(project_path)
            .await?;
        let typed_prefixes: std::collections::BTreeSet<_> = placeholders
            .iter()
            .map(|field| field.split('.').next().unwrap_or(field))
            .collect();
        let mut fields = BTreeMap::new();
        for &prefix in typed_prefixes
            .iter()
            .filter(|field| field.starts_with("project__"))
        {
            write_pdf_record_defaults(&mut fields, prefix, &project, &["id", "name", "code"]);
        }
        if let Some(entity) = project["entity_id"].as_str() {
            let entity: serde_json::Value = self
                .pdf_answer_json(&format!("/app/api/entities/{entity}"))
                .await?;
            write_pdf_record_defaults(&mut fields, "entity__client", &entity, &["id", "name"]);
            if let Some(prefix) = sole_pdf_prefix(&typed_prefixes, "entity__") {
                write_pdf_record_defaults(&mut fields, prefix, &entity, &["id", "name"]);
            }
        }
        let participants: Vec<serde_json::Value> = self
            .pdf_answer_json(&format!("{project_path}/participants"))
            .await?;
        for (prefix, marker, expected) in [
            (
                "person__client_dri",
                "is_client_dri",
                manifest.client_dri.as_deref(),
            ),
            (
                "person__firm_attorney",
                "is_lawyer_dri",
                manifest.lawyer_dri.as_deref(),
            ),
        ] {
            let participants: std::collections::BTreeSet<_> = participants
                .iter()
                .filter(|row| row[marker] == true)
                .filter_map(|row| row["person_id"].as_str())
                .collect();
            let pinned = (marker == "is_client_dri")
                .then(|| project["client_dri_person_id"].as_str())
                .flatten();
            let candidates: Vec<_> = participants
                .into_iter()
                .filter(|id| pinned.is_none_or(|pinned| *id == pinned))
                .collect();
            if expected.is_none() && candidates.len() != 1 {
                continue;
            }
            let mut matched = None;
            for id in candidates {
                let person: serde_json::Value = self
                    .pdf_answer_json(&format!("/app/api/people/{id}"))
                    .await?;
                if expected.is_none_or(|expected| {
                    person["email"]
                        .as_str()
                        .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
                }) {
                    if matched.is_some() {
                        matched = None;
                        break;
                    }
                    matched = Some(person);
                }
            }
            if let Some(person) = matched {
                write_pdf_record_defaults(&mut fields, prefix, &person, PDF_PERSON_FIELDS);
            }
        }
        let generic_person = sole_pdf_prefix(&typed_prefixes, "person__")
            .filter(|prefix| !matches!(*prefix, "person__client_dri" | "person__firm_attorney"));
        if let Some(prefix) = generic_person {
            let client_ids: std::collections::BTreeSet<_> = participants
                .iter()
                .filter(|row| row["participation"] == "client")
                .filter_map(|row| row["person_id"].as_str())
                .collect();
            if let Some(id) = client_ids.first().filter(|_| client_ids.len() == 1) {
                let person: serde_json::Value = self
                    .pdf_answer_json(&format!("/app/api/people/{id}"))
                    .await?;
                write_pdf_record_defaults(&mut fields, prefix, &person, PDF_PERSON_FIELDS);
            }
        }
        Ok(fields)
    }

    async fn pdf_prior_answers(
        &self,
        project_path: &str,
        file: &Path,
        from: &str,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        let template = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .context("Draft has no template code")?;
        let board: Vec<ProjectNotationRow> = self
            .pdf_answer_json(&format!("{project_path}/notation-inventory"))
            .await?;
        let runs: Vec<serde_json::Value> = self
            .pdf_answer_json(&format!("{project_path}/notations"))
            .await?;
        let requested = if from == "latest" {
            None
        } else {
            Some(Uuid::parse_str(from).context("expected latest or a Notation UUID")?)
        };
        let id = runs
            .iter()
            .filter_map(|run| {
                let id = run["id"].as_str()?;
                let inserted_at =
                    chrono::DateTime::parse_from_rfc3339(run["inserted_at"].as_str()?).ok()?;
                (requested.is_none_or(|requested| Uuid::parse_str(id).ok() == Some(requested))
                    && board.iter().any(|row| {
                        (requested.is_some() || row.template_code == template)
                            && row.notation_id.as_deref() == Some(id)
                    }))
                .then_some((inserted_at, id))
            })
            .max()
            .map(|(_, id)| id)
            .context("no matching Notation for this Project and Draft")?;
        let answers: Vec<NotationAnswer> = self
            .pdf_answer_json(&format!("/app/api/notations/{id}/answers"))
            .await?;
        let saved = answers
            .into_iter()
            .filter_map(|answer| Some((answer.state_name?, answer.value)))
            .map(|(state, value)| Ok((state, serde_yaml::to_value(value)?)))
            .collect::<Result<_>>()?;
        crate::answers_file::pdf_fields(saved)
    }

    async fn pdf_answer_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.client
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .context("read PDF Answer source")
    }
}

const PDF_PERSON_FIELDS: &[&str] = &["id", "name", "email", "given_name", "family_name", "phone"];

fn sole_pdf_prefix<'a>(
    prefixes: &std::collections::BTreeSet<&'a str>,
    kind: &str,
) -> Option<&'a str> {
    let mut typed = prefixes
        .iter()
        .copied()
        .filter(|prefix| prefix.starts_with(kind));
    let first = typed.next()?;
    typed.next().is_none().then_some(first)
}

fn write_pdf_record_defaults(
    fields: &mut std::collections::BTreeMap<String, String>,
    prefix: &str,
    record: &serde_json::Value,
    properties: &[&str],
) {
    for key in properties {
        if let Some(value) = record[*key].as_str() {
            fields.insert(format!("{prefix}.{key}"), value.to_owned());
        }
    }
    if let Some(name) = record["name"].as_str() {
        fields.insert(prefix.to_owned(), name.to_owned());
    }
}

/// Read the notation board for a matter, for repository-root Project workflows.
pub async fn notation_rows(
    host: Option<&str>,
    project_code: &str,
) -> Result<Vec<ProjectNotationRow>> {
    fetch_notation_board(host, project_code).await
}

fn notation_board(rows: &[ProjectNotationRow]) -> Table {
    let mut states = Vec::new();
    for row in rows {
        for state in &row.workflow_states {
            if !states.contains(state) {
                states.push(state.clone());
            }
        }
    }
    let mut table = Table::new();
    table.load_style(UTF8_FULL);
    table
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(states.iter().cloned().chain([
            "TEMPLATE".to_string(),
            "NOTATION UUID".to_string(),
            "CLIENT EMAIL".to_string(),
            "SIGNATURE REQUEST".to_string(),
            "LAST".to_string(),
            "STALE".to_string(),
            "ENDED".to_string(),
        ]));
    for row in rows {
        let unopened = row.unopened_label();
        let mut cells = Vec::with_capacity(states.len() + 7);
        for state in &states {
            if !row.workflow_states.contains(state) {
                cells.push("—".to_string());
            } else if row.notation_id.is_none() {
                cells.push(unopened.to_string());
            } else if row.current_state.as_deref() == Some(state) {
                cells.push(format!(
                    "● {}",
                    row.state_entered_at.get(state).map_or("", String::as_str)
                ));
            } else if let Some(time) = row.state_entered_at.get(state) {
                cells.push(format!("✓ {time}"));
            } else {
                cells.push("·".to_string());
            }
        }
        cells.push(row.template_code.clone());
        cells.push(
            row.notation_id
                .clone()
                .unwrap_or_else(|| unopened.to_string()),
        );
        cells.push(
            row.respondent_email
                .clone()
                .unwrap_or_else(|| "—".to_string()),
        );
        cells.push(
            row.signature_request_id
                .clone()
                .unwrap_or_else(|| "—".to_string()),
        );
        cells.push(
            row.last_transition_at
                .clone()
                .unwrap_or_else(|| "—".to_string()),
        );
        cells.push(if row.template_stale {
            "template changed on main".to_string()
        } else {
            "—".to_string()
        });
        cells.push(row.end_state.clone().unwrap_or_else(|| "—".to_string()));
        table.add_row(cells);
    }
    table
}

#[derive(Debug, Deserialize, Serialize)]
struct NotationAnswer {
    id: Uuid,
    question_id: Uuid,
    state_name: Option<String>,
    value: serde_json::Value,
    source: String,
    authored_by_person_id: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
struct ProjectNotationAnswer {
    notation_id: Uuid,
    notation: String,
    question_code: String,
    prompt: String,
    answer: Option<String>,
    source: Option<String>,
    answered_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct ProjectNotationAnswers {
    rows: Vec<ProjectNotationAnswer>,
    question_routes_unavailable: Vec<Uuid>,
}

/// Read the Project's Notation Answers, with a row for each unanswered question on the route.
pub async fn project_notation_answers(
    host: Option<&str>,
    project: &str,
    notation: Option<Uuid>,
    json: bool,
) -> ExitCode {
    run(async {
        let client = DocumentClient::connect(host, project).await?;
        let url = format!(
            "{}/app/api/projects/{}/notation-answers",
            client.base, client.project_id
        );
        let mut request = client.client.get(url);
        if let Some(id) = notation {
            request = request.query(&[("notation", id)]);
        }
        let body = send_notation(
            request,
            &client.token,
            "GET Project Notation Answers",
            "read Project Notation Answers",
            false,
        )
        .await?;
        let report: ProjectNotationAnswers =
            serde_json::from_str(&body).context("parse Project Notation Answers")?;
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        if report.rows.is_empty() {
            println!("No Notation Answer rows.");
        } else {
            let mut table = Table::new();
            table.load_style(UTF8_FULL).set_header([
                "Notation",
                "Question code",
                "Prompt",
                "Answer",
                "Source",
                "Answered at",
            ]);
            for row in report.rows {
                table.add_row([
                    format!("{}\n{}", row.notation, row.notation_id),
                    row.question_code,
                    row.prompt,
                    row.answer.unwrap_or_else(|| "Unanswered".to_string()),
                    row.source.unwrap_or_default(),
                    row.answered_at.unwrap_or_default(),
                ]);
            }
            println!("{table}");
        }
        for id in report.question_routes_unavailable {
            eprintln!("Could not verify unanswered questions for Notation {id}.");
        }
        Ok(())
    })
    .await
}

/// `navigator site notation answers <id>` — read filed answers and their
/// provenance through the same lawyer-tier, matter-scoped API door as the
/// browser workbench. The door requires a firm-side participation row of every
/// tier, so an operator holding Owner or Admin and no row on the matter is
/// refused with the same `404` as anyone else.
///
/// `save_answers` persists the filed answers to a `state: value` YAML file
/// for `--answers-from` / `--answers-file` prefill — the save half of the
/// answer round trip.
pub async fn notation_answers(
    host: Option<&str>,
    notation_id: Uuid,
    json: bool,
    save_answers: Option<&Path>,
) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let url = format!("{base}/app/api/notations/{notation_id}/answers");
        let request = reqwest::Client::new().get(&url);
        let call = format!("GET {url}");
        let body = send_notation(request, &token, &call, "read notation answers", false).await?;
        let answers: Vec<NotationAnswer> =
            serde_json::from_str(&body).context("parse notation answers")?;
        if json {
            println!("{}", serde_json::to_string_pretty(&answers)?);
        } else if answers.is_empty() {
            println!("{}", palette::dim("no filed answers"));
        } else {
            for answer in &answers {
                let state = answer.state_name.as_deref().unwrap_or("unscoped");
                let author = answer
                    .authored_by_person_id
                    .map_or_else(|| "system".to_string(), |id| id.to_string());
                println!("{state}: {} [{} by {author}]", answer.value, answer.source);
            }
        }
        if let Some(path) = save_answers {
            let filed: Vec<crate::answers_file::FiledAnswer> = answers
                .iter()
                .map(|a| crate::answers_file::FiledAnswer {
                    state_name: a.state_name.clone(),
                    value: a.value.clone(),
                })
                .collect();
            let saved = crate::answers_file::save_answers_file(path, &filed)?;
            println!(
                "{} {} answers to {}",
                palette::dim("saved"),
                palette::highlight(saved.to_string()),
                path.display(),
            );
        }
        Ok(())
    })
    .await
}

/// `navigator site notation approve <id>` — render + park the notation's
/// document (`POST …/approve-send`): fill the bound packet (a formation's
/// official Secretary-of-State form, or a retainer PDF) for attorney review.
/// Idempotent server-side — a re-approve once the PDF exists is a success,
/// not an error.
pub async fn notation_approve(host: Option<&str>, notation_id: Uuid) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let request = reqwest::Client::new().post(format!(
            "{base}/app/lawyer/notations/{notation_id}/approve-send"
        ));
        send_notation(request, &token, "POST approve-send", "approve", false).await?;
        let st = fetch_status(&base, &token, notation_id).await?;
        println!(
            "{} {} — state {} (document_ready {})",
            palette::dim("approval submitted — notation"),
            palette::highlight(notation_id.to_string()),
            palette::highlight(&st.state),
            st.document_ready,
        );
        Ok(())
    })
    .await
}

pub async fn notation_adopt_envelope(
    host: Option<&str>,
    project: &str,
    draft: &str,
    envelope_id: Uuid,
) -> ExitCode {
    run(adopt_envelope_in(
        Path::new("."),
        host,
        project,
        draft,
        envelope_id,
    ))
    .await
}

async fn adopt_envelope_in(
    root: &Path,
    host: Option<&str>,
    project: &str,
    draft: &str,
    envelope_id: Uuid,
) -> Result<()> {
    let manifest = crate::projects::manifest::read(root).context("read Project navigator.yaml")?;
    if manifest.project.as_deref() != Some(project) {
        return Err(anyhow!(
            "run envelope adoption from the requested Project checkout"
        ));
    }
    let template_code = draft
        .strip_prefix("drafts/")
        .and_then(|name| name.strip_suffix(".md"))
        .filter(|code| {
            !code.is_empty()
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .context("expected a Draft path such as drafts/onboarding__letter.md")?;
    let published = crate::projects::lifecycle::published_draft(root, draft)?;
    let (base, token) = resolve(host)?;
    let project_id = crate::projects::surfaces::resolve_project_id(&base, &token, project).await?;
    let request = reqwest::Client::new()
        .post(format!(
            "{base}/app/api/projects/{project_id}/envelope-adoptions"
        ))
        .json(&serde_json::json!({
            "envelope_id": envelope_id,
            "template_code": template_code,
            "source": published.source,
            "commit_sha": published.commit_sha,
        }));
    let call = "POST envelope adoption";
    let body = send_notation(request, &token, call, "adoption", false).await?;
    let result: serde_json::Value = serde_json::from_str(&body).context("read adopted envelope")?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

/// Dispatch the approved notation through the same command as the lawyer's send button.
pub async fn notation_send(host: Option<&str>, notation_id: Uuid) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let request = reqwest::Client::new()
            .post(format!("{base}/app/api/notations/{notation_id}/signature"))
            .body(Vec::<u8>::new());
        let call = "POST notation signature";
        let body = send_notation(request, &token, call, "send", false).await?;
        let result: NotationStatus =
            serde_json::from_str(&body).context("read signature response")?;
        let request_id = result
            .signature_request_id
            .context("signature response has no request ID")?;
        println!(
            "notation {notation_id} — state {}, signature request {request_id}",
            result.state
        );
        Ok(())
    })
    .await
}

/// `navigator site notation request-changes <id> --question <code> [--note …]`
/// — send a notation parked at `lawyer_review` back for changes. Records the
/// flagged question codes + note and routes `lawyer_review -> reask__client`
/// so a rejected review re-collects the wrong answers instead of dead-ending
/// (`POST …/request-changes`). Declining the matter outright is a separate
/// action; this one loops back to review after the answers are corrected.
pub async fn notation_request_changes(
    host: Option<&str>,
    notation_id: Uuid,
    questions: &[String],
    note: Option<&str>,
) -> ExitCode {
    run(async {
        if questions.is_empty() {
            return Err(anyhow!(
                "pass at least one --question <code> to flag for re-collection"
            ));
        }
        let (base, token) = resolve(host)?;
        // Dynamic checkbox-style fields: `q:<code>=on` per flagged question,
        // plus the optional reviewer note — the shape the web form posts.
        let mut form: Vec<(String, String)> = questions
            .iter()
            .map(|code| (format!("q:{code}"), "on".to_string()))
            .collect();
        if let Some(note) = note {
            form.push(("note".to_string(), note.to_string()));
        }
        let request = no_redirect_client()?
            .post(format!(
                "{base}/app/lawyer/notations/{notation_id}/request-changes"
            ))
            .form(&form);
        let call = "POST request-changes";
        send_notation(request, &token, call, "request-changes", true).await?;
        println!(
            "{} {} — flagged {} for re-collection",
            palette::dim("sent back for changes — notation"),
            palette::highlight(notation_id.to_string()),
            palette::highlight(questions.join(", ")),
        );
        Ok(())
    })
    .await
}

/// `navigator site notation update <id> --answer <code=value>` — re-collect the
/// flagged answers on a notation parked at `reask__client` (lawyer on the
/// client's behalf) and resubmit for review (`POST …/reask`). The write is
/// gated server-side to the flagged set, and the corrected answers are what
/// the attorney re-reviews — answers and questions stay decoupled, so a
/// correction never re-walks the whole questionnaire.
pub async fn notation_update(
    host: Option<&str>,
    notation_id: Uuid,
    answers: &[String],
) -> ExitCode {
    run(async {
        if answers.is_empty() {
            return Err(anyhow!(
                "pass at least one --answer <code=value> to re-collect"
            ));
        }
        let mut form: Vec<(String, String)> = Vec::with_capacity(answers.len());
        for raw in answers {
            let (code, value) = raw
                .split_once('=')
                .ok_or_else(|| anyhow!("--answer must be `code=value`, got `{raw}`"))?;
            form.push((format!("a:{code}"), value.to_string()));
        }
        let (base, token) = resolve(host)?;
        let request = no_redirect_client()?
            .post(format!("{base}/app/lawyer/notations/{notation_id}/reask"))
            .form(&form);
        send_notation(request, &token, "POST reask", "update", true).await?;
        let st = fetch_status(&base, &token, notation_id).await?;
        println!(
            "{} {} — state {}",
            palette::dim("re-collected and resubmitted — notation"),
            palette::highlight(notation_id.to_string()),
            palette::highlight(&st.state),
        );
        Ok(())
    })
    .await
}

/// `navigator site notation document <id> --out <path>` — download the
/// notation's rendered document (the filled packet) to a local file via
/// the participation-gated `…/documents/document` route, the same per-
/// notation PDF the review surface shows.
pub async fn notation_document(host: Option<&str>, notation_id: Uuid, out: &Path) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let bytes =
            fetch_notation_document(&authenticated_client(&base)?, &base, &token, notation_id)
                .await?;
        crate::files::write(out, &bytes)?;
        println!(
            "{} {} ({} bytes)",
            palette::dim("wrote the filled packet to"),
            palette::highlight(out.display().to_string()),
            bytes.len(),
        );
        Ok(())
    })
    .await
}

async fn fetch_notation_document(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    notation_id: Uuid,
) -> Result<Vec<u8>> {
    // Follow a signed-URL storage redirect or read the streamed local copy.
    let response = client
        .get(format!(
            "{base}/app/lawyer/notations/{notation_id}/documents/document"
        ))
        .bearer_auth(token)
        .send()
        .await
        .context("GET document")?;
    let response = if response.status() == reqwest::StatusCode::TEMPORARY_REDIRECT {
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .context("document redirect has no Location")?
            .to_str()
            .context("read document redirect Location")?;
        let storage_url = response
            .url()
            .join(location)
            .context("parse document redirect URL")?;
        anyhow::ensure!(
            storage_url.username().is_empty() && storage_url.password().is_none(),
            "document redirect URL contains credentials"
        );
        // Only a local HTTP deployment may redirect to local HTTP storage.
        authenticated_client_builder(storage_url.as_str())?
            .https_only(response.url().scheme() == "https" || storage_url.scheme() == "https")
            .build()?
            .get(storage_url)
            .send()
            .await
            .context("GET document from storage")?
    } else {
        response
    };
    let status = response.status();
    if status.as_u16() == 404 {
        return Err(anyhow!(
            "no rendered document for notation {notation_id} — answer the questionnaire \
             (or `navigator site notation approve {notation_id}`) first"
        ));
    }
    anyhow::ensure!(status.is_success(), "document download failed: {status}");
    Ok(response
        .bytes()
        .await
        .context("read document bytes")?
        .to_vec())
}

/// `navigator site notation status <id>` — print the workflow state + the
/// signature request id from the review handler's JSON branch.
pub async fn notation_status(host: Option<&str>, notation_id: Uuid, json: bool) -> ExitCode {
    run(async {
        let (base, token) = resolve(host)?;
        let st = fetch_status(&base, &token, notation_id).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&st)?);
        } else {
            println!(
                "{} state {}{}{} (delivery {}, document_ready {})",
                palette::dim(format!("notation {notation_id}")),
                palette::highlight(&st.state),
                st.reviewer
                    .as_ref()
                    .map(|reviewer| format!(" (reviewer: {} <{}>)", reviewer.name, reviewer.email))
                    .unwrap_or_default(),
                st.signature_request_id
                    .as_deref()
                    .map(|id| format!(", signature request {id}"))
                    .unwrap_or_default(),
                st.delivery.as_deref().unwrap_or("—"),
                st.document_ready,
            );
            if let Some(render) = &st.render {
                println!("{}", render_line(render));
            }
        }
        Ok(())
    })
    .await
}

/// The review handler's `?format=json` body.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct NotationStatus {
    state: String,
    #[serde(default)]
    signature_request_id: Option<String>,
    #[serde(default)]
    delivery: Option<String>,
    /// Whether the worker has rendered + persisted the document PDF — the
    /// gate a client-side send must honor. Defaults to `false` for an older
    /// server that doesn't yet emit the field.
    #[serde(default)]
    document_ready: bool,
    /// What the rendered document was assembled from; absent before a render
    /// and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    render: Option<RenderProvenance>,
    /// The lawyer whose session moved the Notation into review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewer: Option<NotationReviewer>,
}

/// The review status body's `reviewer` object.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct NotationReviewer {
    name: String,
    email: String,
}

/// The review status body's `render` object.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct RenderProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brand_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    letterhead_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rendered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stale: Option<String>,
}

/// One line naming a render's source revision, letterhead Brand and
/// revision, and why it is stale when it is.
fn render_line(render: &RenderProvenance) -> String {
    let field = |value: &Option<String>| value.clone().unwrap_or_else(|| "—".to_string());
    let line = format!(
        "rendered {} from source {} on the {} letterhead (revision {})",
        field(&render.rendered_at),
        field(&render.source_revision),
        field(&render.brand_key),
        field(&render.letterhead_revision),
    );
    match &render.stale {
        Some(stale) => format!("{line} — stale: {stale}; supersede it and re-render"),
        None => line,
    }
}

/// Render a non-2xx server response into an actionable line. The app's
/// error routes answer with a JSON `{error, reason}` body (the council's
/// "no opaque 500" point); fall back to the first line of a plain-text
/// body when the response isn't that shape.
pub(crate) fn server_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        let error = v.get("error").and_then(serde_json::Value::as_str);
        let reason = v
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .or_else(|| v.get("message").and_then(serde_json::Value::as_str));
        match (error, reason) {
            (Some(e), Some(r)) => return format!("{status}: {e} — {r}"),
            (_, Some(r)) => return format!("{status}: {r}"),
            (Some(e), _) => return format!("{status}: {e}"),
            _ => {}
        }
    }
    format!("{status}: {}", first_line(body))
}

/// One step of the questionnaire walker's `?format=json` body.
#[derive(Debug, serde::Deserialize)]
struct StepResponse {
    /// The next question, or `None` once the questionnaire reaches END.
    #[serde(default)]
    question: Option<StepQuestion>,
}

/// The question metadata the walker shows for one step.
#[derive(Debug, serde::Deserialize)]
struct StepQuestion {
    code: String,
    prompt: String,
    answer_type: String,
    /// DB-backed picker candidates for singular record/reference
    /// questions, empty for primitive and aggregate answers.
    #[serde(default)]
    candidates: Vec<StepCandidate>,
}

impl StepQuestion {
    fn has_candidates(&self) -> bool {
        !self.candidates.is_empty()
    }
}

#[derive(Debug, serde::Deserialize)]
struct StepCandidate {
    id: Uuid,
    #[serde(default)]
    name: String,
    #[serde(default)]
    email: String,
}

/// GET the current questionnaire step as JSON.
async fn fetch_step(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    notation_id: Uuid,
) -> Result<StepResponse> {
    let resp = client
        .get(format!(
            "{base}/app/lawyer/notations/{notation_id}/step?format=json"
        ))
        .bearer_auth(token)
        .send()
        .await
        .context("GET step (json)")?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Err(anyhow!("no notation {notation_id} on {base}"));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(anyhow!("step failed: {}", server_error(status, &body)));
    }
    resp.json::<StepResponse>().await.context("parse step json")
}

fn picker_selection_fields(question: &StepQuestion, raw: &str) -> Result<Vec<(String, String)>> {
    let selected = select_candidate(question, raw.trim())?;
    Ok(vec![("id".to_string(), selected.id.to_string())])
}

fn select_candidate<'a>(question: &'a StepQuestion, raw: &str) -> Result<&'a StepCandidate> {
    if raw.is_empty() {
        return Err(anyhow!(
            "question `{}` needs a picker selection; enter a list number or row id",
            question.code
        ));
    }
    if let Ok(n) = raw.parse::<usize>() {
        return question.candidates.get(n.saturating_sub(1)).ok_or_else(|| {
            anyhow!(
                "selection {n} is out of range for question `{}` ({} option{})",
                question.code,
                question.candidates.len(),
                if question.candidates.len() == 1 {
                    ""
                } else {
                    "s"
                },
            )
        });
    }
    if let Ok(id) = Uuid::parse_str(raw) {
        return question
            .candidates
            .iter()
            .find(|candidate| candidate.id == id)
            .ok_or_else(|| {
                anyhow!(
                    "selection id {id} is not listed for question `{}`",
                    question.code
                )
            });
    }
    Err(anyhow!(
        "selection `{raw}` for question `{}` is not a list number or row id",
        question.code
    ))
}

async fn fetch_status(base: &str, token: &str, notation_id: Uuid) -> Result<NotationStatus> {
    let resp = reqwest::Client::new()
        .get(format!(
            "{base}/app/lawyer/notations/{notation_id}/review?format=json"
        ))
        .bearer_auth(token)
        .send()
        .await
        .context("GET notation review (json)")?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Err(anyhow!("no notation {notation_id} on {base}"));
    }
    if !status.is_success() {
        return Err(anyhow!("notation status failed: {status}"));
    }
    resp.json::<NotationStatus>()
        .await
        .context("parse notation status json")
}

/// First non-empty line of a response body, trimmed — for terse error
/// reporting without dumping a whole HTML page.
/// What one failed integrity page attempt reports. A gateway status whose
/// body is the gateway's own HTML page reads as the timeout it is, and a
/// request the CLI abandoned names its limit; any other failure keeps the
/// first line of the server's answer.
fn integrity_failure(
    outcome: std::result::Result<(reqwest::StatusCode, &str), &reqwest::Error>,
    limit: std::time::Duration,
) -> String {
    match outcome {
        Ok((status, body))
            if matches!(status.as_u16(), 502..=504) && body.trim_start().starts_with('<') =>
        {
            format!(
                "{status}: the gateway timed out or dropped the request before the server answered"
            )
        }
        Ok((status, body)) => format!("{status}: {}", first_line(body)),
        Err(error) if error.is_timeout() => format!(
            "timed out after {}s waiting for the server ({error})",
            limit.as_secs()
        ),
        Err(error) => error.to_string(),
    }
}

/// Decode a document door's JSON answer.
fn document_json(text: &str, verb: &str) -> Result<serde_json::Value> {
    serde_json::from_str(text).with_context(|| format!("parse document {verb} response"))
}

fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(empty response)")
        .chars()
        .take(200)
        .collect()
}

/// Tries before the project lookup gives up on a gateway error.
const PROJECT_LOOKUP_ATTEMPTS: u32 = 4;
const PROJECT_LOOKUP_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

fn retryable_lookup_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 502..=504)
}

/// `GET /app/api/projects` with the retry every project-code lookup shares.
/// The read is idempotent, so a 502, 503, 504, connect failure, or timeout is
/// retried with a growing delay; any other status (401, 404, ...) returns at
/// once. A 401 is a [`UploadSessionExpired`]. Returns the response body.
pub async fn fetch_project_list(
    client: &reqwest::Client,
    base: &str,
    token: &str,
) -> Result<String> {
    fetch_project_list_with(
        client,
        base,
        token,
        PROJECT_LOOKUP_ATTEMPTS,
        PROJECT_LOOKUP_RETRY_DELAY,
    )
    .await
}

/// Every Project the stored login can see, as `(id, code)` pairs — the
/// intake verbs' matter enumeration (`hudson downloads propose` and
/// `clean`).
pub async fn visible_projects(host: Option<&str>) -> Result<Vec<(Uuid, String)>> {
    let (base, token) = resolve(host)?;
    visible_projects_on(&base, &token).await
}

/// Every Project the stored login can see, with every field the site returns
/// — `navigator project find` matches on the name and shows the status.
pub async fn visible_project_rows(host: Option<&str>) -> Result<Vec<serde_json::Value>> {
    let (base, token) = resolve(host)?;
    let client = authenticated_client_builder(&base)?
        .build()
        .context("build Project list client")?;
    let body = fetch_project_list(&client, &base, &token).await?;
    serde_json::from_str(&body).context("parse GET /app/api/projects")
}

/// The same enumeration for a caller that already holds a login — `clean`
/// walks every matter with one login instead of re-resolving per project.
pub async fn visible_projects_on(base: &str, token: &str) -> Result<Vec<(Uuid, String)>> {
    let client = authenticated_client_builder(base)?
        .build()
        .context("build document transfer client")?;
    let body = fetch_project_list(&client, base, token).await?;
    let projects: Vec<VisibleProject> =
        serde_json::from_str(&body).context("parse GET /app/api/projects")?;
    Ok(projects
        .into_iter()
        .map(|project| (project.id, project.code))
        .collect())
}

async fn fetch_project_list_with(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    attempts: u32,
    delay: std::time::Duration,
) -> Result<String> {
    let mut attempt = 1;
    loop {
        let failure;
        let mut transport_error = None;
        let request = client
            .get(format!("{base}/app/api/projects"))
            .bearer_auth(token);
        let retryable = match send_within_rate_limit(request, "GET /app/api/projects").await? {
            Ok(response) => {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                if status.is_success() {
                    return Ok(body);
                }
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    return Err(UploadSessionExpired(base.to_string()).into());
                }
                if status == reqwest::StatusCode::NOT_FOUND {
                    return Err(not_a_workspace_host(base).await);
                }
                failure = format!("{status}: {}", trimmed_body(&body));
                retryable_lookup_status(status)
            }
            Err(error) => {
                failure = error.to_string();
                let retryable = error.is_timeout() || error.is_connect();
                transport_error = Some(error);
                retryable
            }
        };
        if !retryable || attempt >= attempts {
            if let Some(error) = transport_error.filter(|_| retryable) {
                return Err(unreachable_host_error(base, "GET /app/api/projects", error));
            }
            return Err(anyhow!(
                "list projects failed: {failure} (attempt {attempt} of {attempts})"
            ));
        }
        tokio::time::sleep(delay * attempt).await;
        attempt += 1;
    }
}

/// A host that answers `/app` with 404 serves only client pages. Name the
/// canonical host its deployment reports, rather than its HTML 404 page.
async fn not_a_workspace_host(base: &str) -> anyhow::Error {
    match crate::serving_host::canonical_host(base).await {
        Some(canonical) => anyhow!(
            "{base} serves only client pages; this deployment's workspace answers on \
             {canonical}: pass --host {canonical}"
        ),
        None => anyhow!(
            "{base} serves no Navigator workspace (/app); pass --host with your firm's host"
        ),
    }
}

/// A response body as one short line: markup tags dropped, whitespace
/// collapsed, capped at 200 characters.
fn trimmed_body(body: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return "(empty response)".to_string();
    }
    line.chars().take(200).collect()
}

/// Drive an async fallible command to an `ExitCode`, printing any error.
/// [`exit_code_for`] distinguishes a CI mint refusal (exit `3`) from every
/// other failure (the ordinary gate-failure exit `2`).
async fn run<F>(fut: F) -> ExitCode
where
    F: std::future::Future<Output = Result<()>>,
{
    match fut.await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("navigator: {e:#}");
            exit_code_for(&e)
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;
    /// A run pinned to a commit is marked stale only when the checkout can
    /// prove its Draft changed; outside a Project checkout nothing is marked,
    /// and a run already marked or with no pin is left as it is.
    #[test]
    fn checkout_staleness_marks_nothing_it_cannot_prove() {
        let root = tempfile::tempdir().unwrap();
        let row = |stale: bool, pinned: Option<&str>| super::ProjectNotationRow {
            template_code: "onboarding".into(),
            template_stale: stale,
            template_source_commit_sha: pinned.map(str::to_owned),
            ..super::ProjectNotationRow::default()
        };
        let mut rows = vec![
            row(false, Some(&"a".repeat(40))),
            row(false, None),
            row(true, None),
        ];
        super::mark_checkout_stale_runs(root.path(), "sample-matter", &mut rows);
        assert_eq!(
            rows.iter()
                .map(|row| row.template_stale)
                .collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    /// Revision and integrity reads name a refused connection, an unsendable
    /// request, a deterministic refusal, and an unreadable body.
    #[tokio::test]
    async fn document_reads_report_transport_refusal_and_body_failures() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let project = uuid::Uuid::now_v7();
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let unreachable =
            super::DocumentClient::for_check_tests(format!("http://{closed}"), project);
        assert!(unreachable.list_revisions("doc.pdf").await.is_err());
        let error = unreachable.integrity_page(false, 0, 10).await.unwrap_err();
        assert!(
            error.to_string().contains("attempt 3 of 3"),
            "a refused connection is retried: {error:#}"
        );
        let unsendable =
            super::DocumentClient::for_check_tests("unsupported://navigator.example", project);
        assert!(unsendable.list_revisions("doc.pdf").await.is_err());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/revisions"
            )))
            .respond_with(ResponseTemplate::new(400).set_body_string("bad slug"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/integrity"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let client = super::DocumentClient::for_check_tests(server.uri(), project);
        let error = client.list_revisions("doc.pdf").await.unwrap_err();
        assert!(error.to_string().contains("400"), "{error:#}");
        let error = client.integrity_page(true, 0, 10).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("parse document integrity response"),
            "{error:#}"
        );
    }

    #[test]
    fn an_editor_lock_file_is_refused_before_upload() {
        let error = super::refuse_editor_artifact(std::path::Path::new("documents/~$a.docx"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Office lock file"), "{error}");
        assert!(super::refuse_editor_artifact(std::path::Path::new("documents/a.docx")).is_ok());
    }

    use std::process::ExitCode;
    use std::sync::LazyLock;

    use super::move_local_pointer;
    use super::reslug_with_local;
    use super::retire_document;
    use super::{
        archive_repository, create_notation_draft, delete_pitch, document_reclassify,
        document_repair, document_slug, document_transcribe_from, document_upload,
        document_upload_from, document_visibility, fetch_status, find_visible_person, mail_file,
        matter_close, notation_answers, notation_approve, notation_create, notation_document,
        notation_list, notation_request_changes, notation_send, notation_status, notation_update,
        picker_selection_fields, project_code_exists, projects_create, projects_create_named,
        read_reviewed_transcript, seed, seed_directory, select_candidate, source_revision,
        DocumentClient, DocumentExecution, PublishedDraft, RevisionSummary, SeedCredential,
        SeedOptions, StepResponse,
    };
    use super::{
        exit_code_for, fetch_step, first_line, integrity_failure, mint_refusal_annotation,
        preflight_dns, server_error,
    };
    use super::{fetch_project_list_with, trimmed_body, UploadSessionExpired};
    use crate::credentials::{self, Credentials, HostCredential};
    use crate::test_paths::{Override, CREDENTIALS};
    use uuid::Uuid;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    static CREDENTIALS_ENV_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    struct CredentialsEnv {
        _path: Override,
        _dir: tempfile::TempDir,
    }

    /// The runner's OIDC request variables, cleared when the test ends.
    struct RunnerEnv;

    impl Drop for RunnerEnv {
        fn drop(&mut self) {
            std::env::remove_var("ACTIONS_ID_TOKEN_REQUEST_URL");
            std::env::remove_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN");
        }
    }

    #[derive(Clone, Copy)]
    struct LawyerRouteIds {
        notation: Uuid,
        project: Uuid,
    }

    impl CredentialsEnv {
        fn new(base: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("navigator.json");
            let mut creds = Credentials::default();
            creds.set(
                base,
                HostCredential {
                    token: "test-token".into(),
                    person_email: Some("lawyer@neonlaw.com".into()),
                    role: Some("lawyer".into()),
                    expires_at: super::now_secs() + 3600,
                },
            );
            credentials::save(&path, &creds).unwrap();
            Self {
                _path: Override::new(&CREDENTIALS, path),
                _dir: dir,
            }
        }
    }

    #[tokio::test]
    async fn create_person_posts_to_the_selected_firm() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let firm = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                { "id": Uuid::now_v7(), "name": "Other Practice" },
                { "id": firm, "name": "Example Practice" }
            ])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{firm}/people")))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(serde_json::json!({
                "name": "Example Person", "email": "person@example.com", "role": "admin"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": Uuid::now_v7()
            })))
            .expect(1)
            .mount(&server)
            .await;

        let result = super::create_person(
            Some(base),
            "Example Practice",
            "Example Person",
            "person@example.com",
            "admin",
        )
        .await;
        assert_eq!(result, ExitCode::SUCCESS);
    }

    /// LAW-241: `set_folder` `PATCH`es the document door with the folder
    /// alone; a clear goes on the wire as an explicit `null`, not an absent
    /// field, because the door's tri-state folder needs the field present.
    #[tokio::test]
    async fn set_folder_patches_the_folder_or_an_explicit_null() {
        let server = wiremock::MockServer::start().await;
        let asset_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        let url_path = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        wiremock::Mock::given(method("PATCH"))
            .and(path(url_path.clone()))
            .and(body_json(serde_json::json!({ "folder": "Discovery" })))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        wiremock::Mock::given(method("PATCH"))
            .and(path(url_path.clone()))
            .and(body_json(
                serde_json::json!({ "folder": serde_json::Value::Null }),
            ))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let client = super::DocumentClient::for_check_tests(server.uri(), project_id);
        client
            .set_folder(asset_id, Some("Discovery"))
            .await
            .expect("set the folder");
        client
            .set_folder(asset_id, None)
            .await
            .expect("clear the folder");
    }

    #[tokio::test]
    async fn firm_resolution_checks_brand_and_authorized_directory() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/app/api/firms"))
            .and(wiremock::matchers::header("authorization", "Bearer test-token"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":"00000000-0000-0000-0000-000000000001", "name":"Example Practice", "brands":["sample"]}
            ]))).mount(&server).await;
        let id = super::resolve_firm(
            &server.uri(),
            "test-token",
            "example practice",
            Some("sample"),
        )
        .await
        .unwrap();
        assert_eq!(id.to_string(), "00000000-0000-0000-0000-000000000001");
        assert!(
            super::resolve_firm(&server.uri(), "test-token", &id.to_string(), Some("sample"))
                .await
                .is_err()
        );
        assert!(super::resolve_firm(
            &server.uri(),
            "test-token",
            "Example Practice",
            Some("other")
        )
        .await
        .is_err());
        assert!(
            super::resolve_firm(&server.uri(), "test-token", "hidden", Some("sample"))
                .await
                .is_err()
        );
    }

    /// LAW-255: a refused brand names its case — a key another visible Firm
    /// wears, or a key no visible Firm wears — and lists the selected Firm's
    /// own keys.
    #[tokio::test]
    async fn firm_resolution_names_why_a_brand_is_refused() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/app/api/firms"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":"00000000-0000-0000-0000-000000000001", "name":"Example Practice", "brands":["sample", "second"]},
                {"id":"00000000-0000-0000-0000-000000000002", "name":"Other Practice", "brands":["elsewhere"]}
            ]))).mount(&server).await;
        let refusal = |brand: &'static str| {
            let base = server.uri();
            async move {
                super::resolve_firm(&base, "test-token", "Example Practice", Some(brand))
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };
        assert_eq!(
            refusal("elsewhere").await,
            "brand `elsewhere` is worn by a different Firm, `Other Practice`; \
             `Example Practice` wears: sample, second"
        );
        assert_eq!(
            refusal("no-such-brand").await,
            "no visible Firm wears brand `no-such-brand`: the key is unknown or belongs to a Firm \
             outside this caller's directory; `Example Practice` wears: sample, second"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn resolve_reports_an_expired_stored_token() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.json");
        let base = "https://live.example.com";
        let mut creds = Credentials::default();
        creds.set(
            base,
            HostCredential {
                token: "stale-token".into(),
                person_email: Some("lawyer@neonlaw.com".into()),
                role: Some("lawyer".into()),
                expires_at: super::now_secs() - 1,
            },
        );
        credentials::save(&path, &creds).unwrap();
        let _credentials = Override::new(&CREDENTIALS, path);
        let err = super::resolve(Some(base)).unwrap_err();

        assert!(
            err.to_string().contains("expired"),
            "expected an expired-token error, got: {err}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_notation_draft_posts_the_slug_and_source_and_joins_the_returned_path() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let draft_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();

        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/draft"))
            .and(body_json(serde_json::json!({
                "slug": "sample-letter",
                "code": "sample_letter",
                "source": "# Sample Letter\n",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": draft_id,
                "path": format!("/notations/drafts/{draft_id}"),
                "notation_id": run_id,
                "run_path": format!("/app/lawyer/notations/{run_id}/step"),
            })))
            .expect(1)
            .mount(&server)
            .await;

        // The push hands back the run it opened (LAW-203) beside the
        // draft — the CLI prints it so the lawyer knows the preview is
        // backed by a real questionnaire.
        let (id, run, url) = create_notation_draft(
            Some(&server_uri),
            "acme",
            "sample-letter",
            "sample_letter",
            "# Sample Letter\n",
        )
        .await
        .expect("the draft is pushed");

        assert_eq!(id, draft_id);
        assert_eq!(run, Some(run_id));
        assert_eq!(url, format!("{server_uri}/notations/drafts/{draft_id}"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_notation_draft_reports_the_servers_refusal() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("POST"))
            .and(path("/app/projects/no-such-matter/notations/draft"))
            .respond_with(ResponseTemplate::new(404).set_body_string("matter not found"))
            .expect(1)
            .mount(&server)
            .await;

        let err = create_notation_draft(
            Some(&server_uri),
            "no-such-matter",
            "sample-letter",
            "sample_letter",
            "# Sample Letter\n",
        )
        .await
        .expect_err("a 404 is not a pushed draft");

        assert!(err.to_string().contains("matter not found"), "{err}");
    }

    /// LAW-274: a 422 names every rule the template broke, not only the
    /// summary line — the CLI reports the server's whole verdict.
    #[tokio::test(flavor = "current_thread")]
    async fn create_notation_draft_reports_every_violation_the_server_lists() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/draft"))
            .respond_with(ResponseTemplate::new(422).set_body_string(
                "template `sample_letter` has 2 blocking rule violation(s); fix it and retry\n\
                 sample_letter.md:1 N101: Frontmatter is missing `title`\n\
                 sample_letter.md:9 S101: Line is 130 characters\n",
            ))
            .expect(1)
            .mount(&server)
            .await;

        let err = create_notation_draft(
            Some(&server_uri),
            "acme",
            "sample-letter",
            "sample_letter",
            "# Sample Letter\n",
        )
        .await
        .expect_err("a 422 is not a pushed draft");

        let message = err.to_string();
        assert!(message.contains("status 422"), "{message}");
        assert!(
            message.contains("\nsample_letter.md:1 N101: Frontmatter is missing `title`"),
            "{message}"
        );
        assert!(
            message.contains("\nsample_letter.md:9 S101: Line is 130 characters"),
            "{message}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn seed_posts_dry_run_and_overwrite_flags() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Person.yaml");
        let yaml = "lookup_fields:\n  - email\nrecords: []\n";
        std::fs::write(&file, yaml).unwrap();

        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .and(body_json(serde_json::json!({
                "model": "person",
                "yaml": yaml,
                "overwrite": true,
                "dry_run": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "person",
                "created": 0,
                "updated": 0,
                "unchanged": 0,
                "records": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            seed(
                SeedCredential::Stored {
                    host: Some(server_uri),
                },
                "person",
                &file,
                SeedOptions {
                    overwrite: true,
                    dry_run: true,
                    as_ci_project: None,
                    project: None,
                },
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn seed_ci_exchanges_forgejo_oidc_then_posts_the_seed() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let github = MockServer::start().await;
        let navigator = MockServer::start().await;
        let navigator_uri = navigator.uri();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Person.yaml");
        let yaml = "lookup_fields:\n  - email\nrecords: []\n";
        std::fs::write(&file, yaml).unwrap();

        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", github.uri());
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "github-oidc-request");

        Mock::given(method("GET"))
            .and(path("/"))
            .and(query_param("audience", navigator_uri.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": "github-jwt"
            })))
            .expect(1)
            .mount(&github)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/seed-token"))
            .and(body_json(serde_json::json!({ "token": "github-jwt" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "navigator-ci-token",
                "exp": 1,
                "project_code": "acme"
            })))
            .expect(1)
            .mount(&navigator)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .and(body_json(serde_json::json!({
                "model": "person",
                "yaml": yaml,
                "overwrite": false,
                "dry_run": false,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "person",
                "created": 0,
                "updated": 0,
                "unchanged": 0,
                "records": [],
            })))
            .expect(1)
            .mount(&navigator)
            .await;

        let result = seed(
            SeedCredential::Ci {
                host: navigator_uri,
            },
            "person",
            &file,
            SeedOptions::default(),
        )
        .await;

        assert_eq!(result, ExitCode::SUCCESS);
    }

    /// LAW-9: a mint refused by `/auth/ci/forgejo/seed-token` itself — the
    /// door said no before any gate ran — exits `3`, distinct from an ordinary
    /// gate-failure `2`, and `mint_ci_token` prints an `::error::`
    /// annotation naming the door and the door's own `message`.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_seed_mint_exits_3_not_the_gate_failure_2() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let github = MockServer::start().await;
        let navigator = MockServer::start().await;
        let navigator_uri = navigator.uri();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Person.yaml");
        std::fs::write(&file, "lookup_fields:\n  - email\nrecords: []\n").unwrap();

        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", github.uri());
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "github-oidc-request");

        Mock::given(method("GET"))
            .and(path("/"))
            .and(query_param("audience", navigator_uri.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": "github-jwt"
            })))
            .expect(1)
            .mount(&github)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/seed-token"))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": "forbidden",
                "message": "the live project has no lawyer-tier lawyer DRI to attribute a CI seed write to",
            })))
            .expect(1)
            .mount(&navigator)
            .await;

        let result = seed(
            SeedCredential::Ci {
                host: navigator_uri,
            },
            "person",
            &file,
            SeedOptions::default(),
        )
        .await;

        assert_eq!(result, ExitCode::from(3));
    }

    /// LAW-285: a transient 5xx from the runner's token service recovers —
    /// the OIDC fetch retries a 500, a gateway 502-504, a connect error, or
    /// a timeout instead of failing the run on the first attempt.
    #[tokio::test(flavor = "current_thread")]
    async fn an_oidc_token_fetch_survives_a_transient_5xx() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let github = MockServer::start().await;
        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", github.uri());
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "github-oidc-request");

        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .expect(2)
            .mount(&github)
            .await;
        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": "github-jwt"
            })))
            .expect(1)
            .mount(&github)
            .await;

        let token = super::actions_oidc_token(&reqwest::Client::new(), "https://navigator.example")
            .await
            .expect("the third attempt succeeds");
        assert_eq!(token, "github-jwt");
    }

    /// A 4xx from the token endpoint is a deterministic refusal — terminal on
    /// the first attempt, like every 4xx the gate sees.
    #[tokio::test(flavor = "current_thread")]
    async fn an_oidc_token_refusal_is_terminal_on_the_first_attempt() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let github = MockServer::start().await;
        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", github.uri());
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "github-oidc-request");

        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&github)
            .await;

        let error = super::actions_oidc_token(&reqwest::Client::new(), "https://navigator.example")
            .await
            .expect_err("a 403 is never retried");
        assert!(error.to_string().contains("403"), "{error:#}");
    }

    /// An unreadable token body and a request that cannot be sent are
    /// terminal; an endpoint that refuses connections is retried and then
    /// named in the error.
    #[tokio::test(flavor = "current_thread")]
    async fn an_oidc_token_body_or_transport_failure_is_reported() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let github = MockServer::start().await;
        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "github-oidc-request");
        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .expect(1)
            .mount(&github)
            .await;
        let client = reqwest::Client::new();
        let mut errors = Vec::new();
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        for url in [
            github.uri(),
            "unsupported://navigator.example".to_owned(),
            format!("http://{closed}/"),
        ] {
            std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", url);
            errors.push(
                super::actions_oidc_token(&client, "https://navigator.example")
                    .await
                    .expect_err("no token"),
            );
        }
        let first = errors[0].to_string();
        assert!(first.contains("parse Forgejo Actions OIDC"), "{first}");
        for error in &errors[1..] {
            assert!(
                error.to_string().contains("request Forgejo Actions OIDC"),
                "{error:#}"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn forgejo_seed_mint_fetches_a_fresh_id_token_after_a_replay_refusal() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _runner = RunnerEnv;
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", format!("{base}/issue"));
        std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "forgejo-runtime-token");

        for value in ["parallel-job-oidc", "fresh-oidc"] {
            Mock::given(method("GET"))
                .and(path("/issue"))
                .and(query_param("audience", base.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "value": value,
                })))
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        let mint_path = super::SEED_MINT_PATH;
        Mock::given(method("POST"))
            .and(path(mint_path))
            .and(body_json(
                serde_json::json!({ "token": "parallel-job-oidc" }),
            ))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "error": "unauthorized",
                "message": "Forgejo Actions OIDC token has already been exchanged",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(mint_path))
            .and(body_json(serde_json::json!({ "token": "fresh-oidc" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "ci-session",
                "project_code": "acme",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let result = super::resolve_ci(&base).await;
        assert_eq!(result.unwrap(), (base, "ci-session".to_owned()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mint_recovers_with_a_fresh_token_after_an_ambiguous_response() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        for (seed, lost_response) in [(false, false), (true, true)] {
            let issuer = MockServer::start().await;
            let navigator = MockServer::start().await;
            let base = navigator.uri();
            let _runner = RunnerEnv;
            std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", issuer.uri());
            std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "synthetic-runner");
            for token in ["first-id", "fresh-id"] {
                Mock::given(method("GET"))
                    .and(path("/"))
                    .and(query_param("audience", base.as_str()))
                    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "value": token,
                    })))
                    .up_to_n_times(1)
                    .expect(1)
                    .mount(&issuer)
                    .await;
            }
            let mint_path = if seed {
                super::SEED_MINT_PATH
            } else {
                super::DOCUMENT_MINT_PATH
            };
            let ambiguous = if lost_response {
                ResponseTemplate::new(200).set_body_raw("{", "application/json")
            } else {
                ResponseTemplate::new(502)
            };
            Mock::given(method("POST"))
                .and(path(mint_path))
                .and(body_json(serde_json::json!({ "token": "first-id" })))
                .respond_with(ambiguous)
                .up_to_n_times(1)
                .expect(1)
                .mount(&navigator)
                .await;
            Mock::given(method("POST"))
                .and(path(mint_path))
                .and(body_json(serde_json::json!({ "token": "first-id" })))
                .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                    "error": "unauthorized",
                    "message": "Forgejo Actions OIDC token has already been exchanged",
                })))
                .expect(0)
                .mount(&navigator)
                .await;
            Mock::given(method("POST"))
                .and(path(mint_path))
                .and(body_json(serde_json::json!({ "token": "fresh-id" })))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "token": "scoped-session",
                    "project_code": "sample",
                })))
                .expect(1)
                .mount(&navigator)
                .await;

            let result = if seed {
                super::resolve_ci(&base).await
            } else {
                super::resolve_ci_document(&base).await
            };
            assert_eq!(result.unwrap(), (base, "scoped-session".to_owned()));
        }
    }

    #[tokio::test]
    async fn a_dropped_mint_response_is_retried_with_another_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for token in ["first-synthetic-id", "fresh-synthetic-id"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut body = Vec::new();
                let mut buffer = [0; 1024];
                while !String::from_utf8_lossy(&body).contains(token) {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "mint request closed before the expected token");
                    body.extend_from_slice(&buffer[..count]);
                }
                if token == "fresh-synthetic-id" {
                    let json = r#"{"token":"scoped-session"}"#;
                    socket
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                                json.len()
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                // The first response is lost after the mint receives the token.
                socket.shutdown().await.unwrap();
            }
        });
        let mut issued = ["first-synthetic-id", "fresh-synthetic-id"].into_iter();
        let minted = super::mint_ci_token(
            &reqwest::Client::new(),
            &base,
            "/auth/ci/forgejo/document-token",
            &mut || std::future::ready(Ok(issued.next().unwrap().to_owned())).boxed(),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(minted.token, "scoped-session");
    }

    /// A transient 5xx from the mint door recovers: the third attempt mints
    /// the session the first two could not.
    #[tokio::test(flavor = "current_thread")]
    async fn a_transient_mint_status_recovers() {
        let navigator = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/document-token"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .expect(2)
            .mount(&navigator)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/document-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "ci-session",
                "project_code": "acme",
            })))
            .expect(1)
            .mount(&navigator)
            .await;

        let mut issued = 0;
        let minted = super::mint_ci_token(
            &reqwest::Client::new(),
            &navigator.uri(),
            "/auth/ci/forgejo/document-token",
            &mut || {
                issued += 1;
                std::future::ready(Ok(format!("synthetic-id-{issued}"))).boxed()
            },
        )
        .await
        .expect("the third attempt succeeds");
        assert_eq!(minted.token, "ci-session");
    }

    /// A 403 refusal from the mint door stays terminal on the first attempt
    /// with the exit-3 `MintRefusal` vocabulary — retries never soften or
    /// multiply a deterministic refusal.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_mint_stays_terminal_on_the_first_attempt() {
        let navigator = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/document-token"))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": "forbidden",
                "message": "the run is not bound to a live project",
            })))
            .expect(1)
            .mount(&navigator)
            .await;

        let error = super::mint_ci_token(
            &reqwest::Client::new(),
            &navigator.uri(),
            "/auth/ci/forgejo/document-token",
            &mut || std::future::ready(Ok("synthetic-id".to_owned())).boxed(),
        )
        .await
        .expect_err("a 403 refusal is never retried");
        assert_eq!(exit_code_for(&error), ExitCode::from(3));
        assert!(error.to_string().contains("403"), "{error:#}");
    }

    /// A mint that keeps 5xx-ing gives up after four attempts and reports
    /// the same exit-3 refusal it would have reported without the retry.
    /// Real clock: a paused clock auto-advances past the request timeout
    /// while the mock's response is still in flight, turning a 503 into a
    /// spurious transport timeout.
    #[tokio::test]
    async fn a_persistently_5xx_mint_gives_up_after_four_attempts() {
        let navigator = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/document-token"))
            .respond_with(ResponseTemplate::new(503))
            .expect(4)
            .mount(&navigator)
            .await;

        let mut issued = 0;
        let error = super::mint_ci_token(
            &reqwest::Client::new(),
            &navigator.uri(),
            "/auth/ci/forgejo/document-token",
            &mut || {
                issued += 1;
                std::future::ready(Ok(format!("synthetic-id-{issued}"))).boxed()
            },
        )
        .await
        .expect_err("a door that never answers cannot mint");
        assert_eq!(
            exit_code_for(&error),
            ExitCode::from(3),
            "a persistent 5xx must end as a refusal, not a plain failure: {error:#}"
        );
    }

    /// The mint path's requests carry the 30 s bound: a hung endpoint burns
    /// an attempt instead of hanging the job. The clock is paused, so the
    /// timed-out attempts and their delays pass without real waiting. An
    /// attempt may time out while connecting, before the mock receives it.
    #[tokio::test(start_paused = true)]
    async fn a_hung_mint_times_out_instead_of_hanging() {
        let navigator = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/auth/ci/forgejo/document-token"))
            .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(60)))
            .mount(&navigator)
            .await;

        let started = std::time::Instant::now();
        let error = super::mint_ci_token(
            &reqwest::Client::new(),
            &navigator.uri(),
            "/auth/ci/forgejo/document-token",
            &mut || std::future::ready(Ok("synthetic-id".to_owned())).boxed(),
        )
        .await
        .expect_err("a hung endpoint cannot mint");
        let timed_out = error.chain().any(|cause| {
            cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        });
        assert!(timed_out, "{error:#}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the 30 s bound fired without real waiting"
        );
    }

    /// Every gate remote call carries an explicit request timeout — the
    /// configuration the hangs are not testable against, asserted here
    /// because reqwest does not expose a client's own timeout for reading.
    #[test]
    fn the_gate_remote_calls_carry_explicit_bounds() {
        assert_eq!(super::GATE_MINT_TIMEOUT, std::time::Duration::from_secs(30));
        assert_eq!(
            super::INTEGRITY_REQUEST_TIMEOUT,
            std::time::Duration::from_secs(100)
        );
    }

    /// A hung deployment fails a document-client request at its timeout
    /// instead of hanging, and the timeout is classified transient — the
    /// projects fetch exhausts its four attempts rather than dying on one.
    #[tokio::test(flavor = "current_thread")]
    async fn a_document_client_request_times_out_and_retries() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([
                        {"id": Uuid::now_v7(), "code": "acme"}
                    ]))
                    .set_delay(std::time::Duration::from_millis(300)),
            )
            .expect(4)
            .mount(&server)
            .await;

        let error = DocumentClient::with_timeout(
            server.uri(),
            "test-token".into(),
            "acme",
            Some(std::time::Duration::from_millis(50)),
        )
        .await
        .expect_err("a 300 ms response cannot pass a 50 ms bound");
        let timed_out = error.chain().any(|cause| {
            cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        });
        assert!(timed_out, "{error:#}");
    }

    /// ENG-1595: every request the CI jobs make waits out a `429`, and a
    /// limit that holds is a `RateLimited` error, not a refusal of the record.
    #[tokio::test(flavor = "current_thread")]
    async fn a_429_is_waited_out_on_every_ci_request() {
        let limited = || ResponseTemplate::new(429).insert_header("retry-after", "0");
        for held in [false, true] {
            let server = MockServer::start().await;
            let refusals = Mock::given(wiremock::matchers::any()).respond_with(limited());
            if held {
                refusals.mount(&server).await;
            } else {
                // The first request of each path is refused.
                for route in ["/app/api/seed", "/app/api/projects", "/mint"] {
                    Mock::given(path(route))
                        .respond_with(limited())
                        .up_to_n_times(1)
                        .expect(1)
                        .mount(&server)
                        .await;
                }
            }
            Mock::given(path("/app/api/seed"))
                .respond_with(seed_report(1, 0))
                .mount(&server)
                .await;
            Mock::given(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&server)
                .await;
            Mock::given(path("/mint"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({ "token": "ci-session" })),
                )
                .mount(&server)
                .await;
            let client = reqwest::Client::new();
            let session = (server.uri(), "ci-session".to_string());
            let seed =
                super::send_seed(&session, "person", "records: []", SeedOptions::default()).await;
            let projects = super::fetch_project_list(&client, &server.uri(), "ci-session").await;
            let minted = super::mint_ci_token(&client, &server.uri(), "/mint", &mut || {
                std::future::ready(Ok("synthetic-id".to_owned())).boxed()
            })
            .await
            .map(|minted| minted.token);
            for result in [seed, projects, minted] {
                match result {
                    Ok(_) => assert!(!held),
                    Err(error) => {
                        assert!(held, "{error:#}");
                        assert!(super::is_rate_limited(&error), "{error:#}");
                    }
                }
            }
        }
    }

    /// A wait longer than the bound is refused at once: retrying sooner than
    /// the server asked would only be refused again. With no `Retry-After`
    /// the waits grow until they outlast a one-minute window.
    #[test]
    fn rate_limit_waits_are_bounded_and_outlast_the_window() {
        let secs = std::time::Duration::from_secs;
        assert_eq!(super::rate_limit_wait(Some(secs(60)), 0), Some(secs(60)));
        assert_eq!(super::rate_limit_wait(Some(secs(3600)), 0), None);
        assert_eq!(super::rate_limit_wait(Some(secs(1)), 5), None);
        let backoff: std::time::Duration = (0..5)
            .map(|waited| super::rate_limit_wait(None, waited).unwrap())
            .sum();
        assert!(backoff > secs(60), "{backoff:?}");
    }

    /// ENG-1595: after a `429`, the reads that were in flight together are
    /// repeated one at a time, each sent only once the one before it answered.
    #[tokio::test(flavor = "current_thread")]
    async fn a_rate_limit_lowers_the_process_to_one_request_at_a_time() {
        const READS: usize = 4;
        const ANSWER: std::time::Duration = std::time::Duration::from_millis(100);
        #[derive(Clone, Default)]
        struct Burst(std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>);
        impl wiremock::Respond for Burst {
            fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
                let mut arrivals = self.0.lock().unwrap();
                arrivals.push(std::time::Instant::now());
                if arrivals.len() <= READS {
                    ResponseTemplate::new(429).insert_header("retry-after", "0")
                } else {
                    ResponseTemplate::new(200)
                        .set_delay(ANSWER)
                        .set_body_json(serde_json::json!({ "kind": "documents", "revisions": [] }))
                }
            }
        }
        let server = MockServer::start().await;
        let burst = Burst::default();
        Mock::given(method("GET"))
            .respond_with(burst.clone())
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), Uuid::now_v7());

        let reads = futures::future::join_all((0..READS).map(|_| client.list_revisions("will")));
        for read in reads.await {
            read.expect("each read is repeated after its 429");
        }

        let arrivals = burst.0.lock().unwrap();
        assert_eq!(arrivals.len(), 2 * READS, "each read is sent twice");
        for pair in arrivals[READS..].windows(2) {
            let gap = pair[1].duration_since(pair[0]);
            assert!(gap >= ANSWER * 9 / 10, "repeats overlapped: {gap:?}");
        }
    }

    /// A plain 500 on a revision read recovers — the read is idempotent, so
    /// the second attempt answers what the first could not.
    #[tokio::test(flavor = "current_thread")]
    async fn a_revision_read_recovers_from_a_transient_500() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let revisions_path = format!("/app/api/projects/{project_id}/documents/revisions");
        Mock::given(method("GET"))
            .and(path(revisions_path.as_str()))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(revisions_path.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "documents",
                "revisions": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let revisions = client
            .list_revisions("will")
            .await
            .expect("the second attempt succeeds");
        assert!(revisions.revisions.is_empty());
    }

    /// An absent revision is a deterministic refusal — terminal on the first
    /// attempt, with the message the check reports unchanged.
    #[tokio::test(flavor = "current_thread")]
    async fn a_missing_revision_is_terminal_on_the_first_attempt() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = client
            .list_revisions("absent")
            .await
            .expect_err("a 404 is never retried");
        assert!(
            error
                .to_string()
                .contains("no revision of `absent` is visible on this matter: 404"),
            "{error:#}"
        );
    }

    /// An integrity page retries a plain 500 like the gateway errors — the
    /// same read, one more recovered page.
    #[tokio::test(flavor = "current_thread")]
    async fn an_integrity_page_retries_a_plain_500() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let integrity_path = format!("/app/api/projects/{project_id}/documents/integrity");
        Mock::given(method("GET"))
            .and(path(integrity_path.as_str()))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(integrity_path.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "assets": [],
                "integrations": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let page = client
            .integrity(false)
            .await
            .expect("the second attempt succeeds");
        assert!(page.assets.is_empty());
    }

    /// LAW-266: a `project.host` with no DNS record is named, not reported as
    /// a raw resolver error. `.invalid` never resolves (RFC 2606).
    #[tokio::test]
    async fn a_mint_against_an_unresolvable_host_names_the_host() {
        // No proxy: a runner's `HTTPS_PROXY` would answer for the host and
        // the test would stop exercising local DNS.
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let error = super::mint_ci_token(
            &client,
            "https://unpublished-brand-host.invalid",
            "/auth/ci/forgejo/document-token",
            &mut || std::future::ready(Ok("synthetic-id".to_owned())).boxed(),
        )
        .await
        .expect_err("an .invalid host cannot resolve");
        let message = error.to_string();
        assert!(
            message.contains("project.host `unpublished-brand-host.invalid` could not be resolved"),
            "{error:#}"
        );
        assert!(
            message.contains("POST /auth/ci/forgejo/document-token"),
            "{error:#}"
        );
        assert_eq!(exit_code_for(&error), ExitCode::from(2));
    }

    /// LAW-266: the pre-flight resolves the serving host before any request
    /// leaves the runner — the OIDC audience request included — so an
    /// unresolvable `project.host` is refused at the earliest step with the
    /// host-naming remedies. No `ACTIONS_ID_TOKEN_REQUEST_URL` is staged: if
    /// the pre-flight failed to fire, this call would die on the missing
    /// grant environment instead of naming the host.
    #[tokio::test]
    async fn ci_document_resolution_refuses_an_unresolvable_host_before_the_oidc_request() {
        let error = super::resolve_ci_document("brand.invalid")
            .await
            .expect_err("an .invalid host cannot resolve");
        let message = format!("{error:#}");
        assert!(
            message.contains("project.host `brand.invalid` could not be resolved"),
            "{message}"
        );
        assert!(
            message.contains("POST /auth/ci/forgejo/document-token"),
            "{message}"
        );
        assert!(
            message.contains("Check the local DNS resolver and VPN/network settings"),
            "{message}"
        );
        assert!(
            !message.contains("ACTIONS_ID_TOKEN_REQUEST_URL"),
            "{message}"
        );
    }

    /// A loopback host resolves everywhere, so a local mock deployment never
    /// trips the pre-flight.
    #[test]
    fn the_dns_preflight_passes_a_loopback_host_without_a_refusal() {
        preflight_dns("http://127.0.0.1:9", "/auth/ci/forgejo/document-token")
            .expect("loopback always resolves");
    }

    /// The classifier reads the resolver's own words, and only those: a plain
    /// connection refusal is a reachable host with a closed port, which the
    /// real request reports in its own words.
    #[test]
    fn the_dns_classifier_reads_the_resolver_words_only() {
        let miss = std::io::Error::other(
            "failed to lookup address information: Name or service not known",
        );
        assert!(super::error_chain_names_dns(&miss));

        let refused = std::io::Error::other("Connection refused (os error 111)");
        assert!(!super::error_chain_names_dns(&refused));
    }

    #[test]
    fn mint_refusal_annotation_names_the_door_and_the_servers_message() {
        assert_eq!(
            mint_refusal_annotation(
                "/auth/ci/forgejo/document-token",
                "403 Forbidden: the live project has no lawyer-tier lawyer DRI to attribute CI document verification to",
            ),
            "::error::CI token mint at /auth/ci/forgejo/document-token was refused: 403 Forbidden: \
             the live project has no lawyer-tier lawyer DRI to attribute CI document verification to"
        );
    }

    /// A DNS miss never got a server message, so the annotation carries the
    /// host-naming refusal instead of a status.
    #[test]
    fn mint_refusal_annotation_carries_the_dns_refusal_for_an_unresolvable_host() {
        let annotation = mint_refusal_annotation(
            "/auth/ci/forgejo/document-token",
            &super::unreachable_host_message(
                "https://brand.invalid",
                "POST /auth/ci/forgejo/document-token",
            ),
        );
        assert!(annotation.starts_with("::error::"), "{annotation}");
        assert!(
            annotation.contains("project.host `brand.invalid` could not be resolved"),
            "{annotation}"
        );
        assert!(
            annotation.contains("/auth/ci/forgejo/document-token"),
            "{annotation}"
        );
    }

    #[test]
    fn exit_code_for_a_mint_refusal_is_3_and_every_other_error_is_2() {
        let refusal = anyhow::Error::new(super::MintRefusal)
            .context("CI token mint at /auth/ci/forgejo/seed-token failed: 403 Forbidden: refused");
        assert_eq!(exit_code_for(&refusal), ExitCode::from(3));

        let gate_failure = anyhow::anyhow!("2 of 2 pointer(s) failed live verification");
        assert_eq!(exit_code_for(&gate_failure), ExitCode::from(2));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn seed_directory_imports_supported_stems_in_model_order() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let dir = tempfile::tempdir().unwrap();
        let person = "lookup_fields:\n  - email\nrecords: []\n";
        let roles = "lookup_fields:\n  - person_id\n  - project_id\nrecords: []\n";
        std::fs::write(dir.path().join("PersonProjectRole.yaml"), roles).unwrap();
        std::fs::write(dir.path().join("Person.yaml"), person).unwrap();

        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .and(body_json(serde_json::json!({
                "model": "person",
                "yaml": person,
                "overwrite": false,
                "dry_run": false,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "person",
                "created": 0,
                "updated": 0,
                "unchanged": 0,
                "records": [],
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .and(body_json(serde_json::json!({
                "model": "person_project_role",
                "yaml": roles,
                "overwrite": false,
                "dry_run": false,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "person_project_role",
                "created": 0,
                "updated": 0,
                "unchanged": 0,
                "records": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            seed_directory(
                SeedCredential::Stored {
                    host: Some(server_uri),
                },
                dir.path(),
                SeedOptions::default(),
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// A person seed of `count` records.
    fn people_yaml(count: usize) -> String {
        use std::fmt::Write as _;
        let mut yaml = String::from("lookup_fields:\n  - email\nrecords:\n");
        for index in 0..count {
            let _ = write!(
                yaml,
                "  - email: person{index}@example.com\n    name: Person {index}\n"
            );
        }
        yaml
    }

    fn seed_report(created: usize, unchanged: usize) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": "person",
            "created": created,
            "updated": 0,
            "unchanged": unchanged,
            "records": [],
        }))
    }

    /// The number of records a posted seed chunk carries, and its dry-run flag.
    fn posted_chunk(request: &wiremock::Request) -> (usize, bool) {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let yaml = body["yaml"].as_str().unwrap();
        (yaml.matches("- email: ").count(), body["dry_run"] == true)
    }

    async fn import_people(server: &MockServer, count: usize) -> ExitCode {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Person.yaml");
        std::fs::write(&file, people_yaml(count)).unwrap();
        seed(
            SeedCredential::Stored {
                host: Some(server.uri()),
            },
            "person",
            &file,
            SeedOptions::default(),
        )
        .await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_large_seed_document_is_posted_in_chunks() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let _env = CredentialsEnv::new(&server.uri());
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(|request: &wiremock::Request| {
                let (records, _) = posted_chunk(request);
                seed_report(records, 0)
            })
            .mount(&server)
            .await;

        assert_eq!(import_people(&server, 120).await, ExitCode::SUCCESS);
        let chunks: Vec<usize> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| posted_chunk(request).0)
            .collect();
        assert_eq!(chunks, vec![50, 50, 20]);
    }

    /// The proxy answers 502 but the server finished the write: the dry-run
    /// re-check reads every record unchanged, so the chunk counts as
    /// committed and the import succeeds.
    #[tokio::test(flavor = "current_thread")]
    async fn a_502_chunk_that_committed_anyway_succeeds() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let _env = CredentialsEnv::new(&server.uri());
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(|request: &wiremock::Request| match posted_chunk(request) {
                (records, true) => seed_report(0, records),
                (_, false) => ResponseTemplate::new(502).set_body_string("Bad Gateway"),
            })
            .mount(&server)
            .await;

        assert_eq!(import_people(&server, 10).await, ExitCode::SUCCESS);
    }

    /// The first chunk commits; the second answers 502 and its re-check
    /// still reads new records. Some of the import is in place, so it exits 4.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_chunk_after_a_committed_one_exits_four() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let _env = CredentialsEnv::new(&server.uri());
        let writes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with({
                let writes = writes.clone();
                move |request: &wiremock::Request| match posted_chunk(request) {
                    (records, true) => seed_report(records, 0),
                    (records, false) => {
                        if writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                            seed_report(records, 0)
                        } else {
                            ResponseTemplate::new(502).set_body_string("Bad Gateway")
                        }
                    }
                }
            })
            .mount(&server)
            .await;

        assert_eq!(import_people(&server, 80).await, ExitCode::from(4));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_import_that_committed_nothing_exits_two() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let _env = CredentialsEnv::new(&server.uri());
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(|request: &wiremock::Request| match posted_chunk(request) {
                (records, true) => seed_report(records, 0),
                (_, false) => ResponseTemplate::new(502).set_body_string("Bad Gateway"),
            })
            .mount(&server)
            .await;

        assert_eq!(import_people(&server, 80).await, ExitCode::from(2));
    }

    /// A repository with no `seeds/` directory succeeds without a login or a
    /// network call — the same convention `project portal` uses for a
    /// repository with no application.
    #[tokio::test(flavor = "current_thread")]
    async fn seed_directory_succeeds_with_no_directory() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("seeds");

        assert_eq!(
            seed_directory(
                SeedCredential::Stored { host: None },
                &missing,
                SeedOptions::default(),
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// LAW-189: `--folder` names the matter folder on the pointer, which
    /// lands under `blobs/`.
    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_with_folder_repairs_the_same_revision_and_preserves_evidence() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "unclassified",
                "visibility": "internal",
                "folder": "Mail (Correspondence)",
                "evidence": {"source": "Gmail thread synthetic-thread"},
                "current_version": {
                    "version": 1,
                    "asset_id": document_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": model::documents::sha256_hex(b"test document"),
                    "size_bytes": 13
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        // LAW-527: the explicit folder also lands on the live row, which an
        // identical-bytes upload would otherwise leave untouched.
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{document_id}"
            )))
            .and(body_json(serde_json::json!({ "folder": "Discovery" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("rogs.pdf");
        std::fs::write(&named, b"test document").unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.com\n  name: acme\n",
        )
        .unwrap();
        let blob = dir.path().join("blobs/rogs.pdf.yaml");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(
            &blob,
            format!(
                "kind: unclassified\nvisibility: internal\nfolder: Mail (Correspondence)\n\
                 current_version:\n  version: 1\n  asset_id: {document_id}\n  \
                 created_at: 2026-09-05T12:00:00Z\n  sha256: {}\n  size_bytes: 13\n\
                 evidence:\n  dated_at: 2026-09-04\n  supports: [synthetic claim]\n",
                model::documents::sha256_hex(b"test document"),
            ),
        )
        .unwrap();

        assert_eq!(
            document_upload_from(
                dir.path(),
                Some(server_uri.as_str()),
                "acme",
                &named,
                "unclassified",
                None,
                None,
                Some("application/pdf"),
                None,
                None,
                &DocumentExecution::default(),
                Some(store::document_pointers::MatterFolder::Discovery.into()),
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let raw = std::fs::read_to_string(blob).unwrap();
        let pointer = store::document_pointers::DocumentPointer::from_yaml(&raw).unwrap();
        assert_eq!(
            pointer.folder,
            Some(store::document_pointers::MatterFolder::Discovery.into())
        );
        assert_eq!(pointer.current_version.version, 1);
        assert_eq!(pointer.current_version.asset_id, document_id);
        let evidence = pointer.evidence.unwrap();
        assert_eq!(
            evidence.dated_at,
            chrono::NaiveDate::from_ymd_opt(2026, 9, 4)
        );
        assert_eq!(
            evidence.source.as_deref(),
            Some("Gmail thread synthetic-thread")
        );
        assert_eq!(evidence.supports, ["synthetic claim"]);
        assert!(raw.contains("folder: Discovery\n"), "{raw}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_writes_a_pointer_when_run_from_its_project_checkout() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .and(body_json(serde_json::json!({
                "filename": "note.txt",
                "content_base64": "dGVzdCBkb2N1bWVudA==",
                "content_type": "text/plain",
                "kind": "unclassified",
                "visibility": "internal"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "unclassified",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": document_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size_bytes": 13
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("note.txt");
        std::fs::write(&named, b"test document").unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.com\n  name: acme\n",
        )
        .unwrap();

        assert_eq!(
            document_upload_from(
                dir.path(),
                Some(server_uri.as_str()),
                "acme",
                &named,
                "unclassified",
                None,
                None,
                Some("text/plain"),
                None,
                None,
                &DocumentExecution::default(),
                None,
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let pointer_path = dir.path().join("blobs/note.txt.yaml");
        let pointer = store::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(pointer_path).unwrap(),
        )
        .unwrap();
        assert_eq!(pointer.current_version.asset_id, document_id);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn site_document_upload_resumes_a_file_above_the_buffered_limit() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("synthetic.eml");
        let size = model::documents::max_document_upload_bytes("exhibit") + 1;
        std::fs::File::create(&named)
            .unwrap()
            .set_len(size as u64)
            .unwrap();
        let sha = model::documents::sha256_hex(&std::fs::read(&named).unwrap());
        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").unwrap();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        let upload_route = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("POST"))
            .and(path(&upload_route))
            .respond_with(ResponseTemplate::new(413))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{upload_route}/upload-session")))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "slug": "synthetic.eml", "declared_size": size, "declared_sha256": sha
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": session_id, "chunk_size": 4, "received_bytes": size
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{upload_route}/upload-session/complete")))
            .and(body_json(serde_json::json!({"session_id": session_id})))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "exhibit",
                "visibility": "internal",
                "current_version": {
                    "version": 1, "asset_id": document_id, "created_at": "2026-09-05T12:00:00Z",
                    "sha256": sha, "size_bytes": size
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            document_upload_from(
                dir.path(),
                Some(&server_uri),
                "acme",
                &named,
                "exhibit",
                None,
                None,
                Some("message/rfc822"),
                Some("synthetic.eml"),
                None,
                &DocumentExecution::default(),
                None,
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let pointer = model::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(dir.path().join("blobs/synthetic.eml.yaml")).unwrap(),
        )
        .unwrap();
        assert_eq!(pointer.current_version.asset_id, document_id);
        assert_eq!(pointer.current_version.sha256, sha);
        assert_eq!(
            pointer.current_version.size_bytes,
            i64::try_from(size).unwrap()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_sends_the_execution_record_and_stages_it_on_the_pointer() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();
        let signing = serde_json::json!({ "method": "docusign", "signed_on": "2026-09-04" });
        let notarization = serde_json::json!([{
            "method": "remote_online",
            "acknowledged_on": "2026-09-04",
            "state": "NV",
            "county": "Clark",
            "commission_expires": "2029-01-31",
        }]);

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .and(body_json(serde_json::json!({
                "filename": "note.txt",
                "content_base64": "dGVzdCBkb2N1bWVudA==",
                "content_type": "text/plain",
                "kind": "onboarding",
                "visibility": "internal",
                "envelope_id": Uuid::from_u128(123),
                "signing": signing,
                "notarization": notarization,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "onboarding",
                "docusign_envelope_id": Uuid::from_u128(123),
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": document_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size_bytes": 13
                },
                "signing": signing,
                "notarization": notarization,
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("note.txt");
        std::fs::write(&named, b"test document").unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.com\n  name: acme\n",
        )
        .unwrap();

        let execution = DocumentExecution {
            envelope_id: Some(Uuid::from_u128(123)),
            signing: Some(store::documents::Signing {
                method: store::documents::SigningMethod::Docusign,
                signed_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
            }),
            notarization: vec![store::documents::Notarization {
                method: store::documents::NotarizationMethod::RemoteOnline,
                acknowledged_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
                state: "NV".into(),
                county: "Clark".into(),
                commission_expires: chrono::NaiveDate::from_ymd_opt(2029, 1, 31).unwrap(),
            }],
            ..Default::default()
        };
        assert_eq!(
            document_upload_from(
                dir.path(),
                Some(server_uri.as_str()),
                "acme",
                &named,
                "onboarding",
                None,
                None,
                Some("text/plain"),
                None,
                None,
                &execution,
                None,
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let pointer = crate::document_sync::read_pointer(&dir.path().join("blobs/note.txt.yaml"))
            .unwrap()
            .unwrap();
        assert_eq!(pointer.docusign_envelope_id, execution.envelope_id);
        assert_eq!(pointer.signing, execution.signing);
        assert_eq!(pointer.notarization, execution.notarization);
    }

    #[test]
    fn folder_slug_keeps_the_folders_below_documents_and_ignores_other_paths() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let slug = |file: &str| super::slug_from_documents_folder(root, &root.join(file));
        assert_eq!(
            slug("documents/onboarding/a_signed.pdf").as_deref(),
            Some("onboarding/a_signed.pdf")
        );
        assert_eq!(slug("documents/a/b/c.pdf").as_deref(), Some("a/b/c.pdf"));
        assert_eq!(
            slug("documents/documents/c.pdf").as_deref(),
            Some("documents/c.pdf")
        );
        // A matter folder is where bytes live, not part of the slug (LAW-189).
        assert_eq!(
            slug("documents/Discovery/set-one/c.pdf").as_deref(),
            Some("set-one/c.pdf")
        );
        assert_eq!(
            slug("documents/Work Product/c.pdf").as_deref(),
            Some("c.pdf")
        );
        // A fixed `Work Product` subfolder is matched whole, and its name is
        // not part of the slug (LAW-215); a lawyer-made subfolder inside one
        // stays in the slug.
        assert_eq!(
            slug("documents/Work Product/Research (Work Product)/memo.pdf").as_deref(),
            Some("memo.pdf")
        );
        assert_eq!(
            slug("documents/Work Product/Motions (Work Product)/motions/dismiss.pdf").as_deref(),
            Some("motions/dismiss.pdf")
        );
        // Files at the `documents/` root, or outside it, keep the filename slug.
        assert_eq!(slug("documents/c.pdf"), None);
        assert_eq!(slug("c.pdf"), None);
        assert_eq!(slug("scratch/onboarding/c.pdf"), None);
        // A relative path is read against the checkout it was typed in.
        assert_eq!(
            super::slug_from_documents_folder(root, std::path::Path::new("documents/x/y.pdf"))
                .as_deref(),
            Some("x/y.pdf")
        );
        assert_eq!(
            super::slug_from_documents_folder(root, std::path::Path::new("./documents/x/y.pdf"))
                .as_deref(),
            Some("x/y.pdf")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_slugs_a_file_under_documents_by_its_folder() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .and(body_json(serde_json::json!({
                "filename": "letter.txt",
                "content_base64": "dGVzdCBkb2N1bWVudA==",
                "content_type": "text/plain",
                "kind": "unclassified",
                "visibility": "internal",
                "slug": "onboarding/letter.txt"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "unclassified",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": document_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size_bytes": 13
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/onboarding")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/onboarding")).unwrap();
        let named = dir.path().join("documents/onboarding/letter.txt");
        std::fs::write(&named, b"test document").unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:
  host: navigator.example.com
  name: acme
",
        )
        .unwrap();

        assert_eq!(
            document_upload_from(
                dir.path(),
                Some(server_uri.as_str()),
                "acme",
                &named,
                "unclassified",
                None,
                None,
                Some("text/plain"),
                None,
                None,
                &DocumentExecution::default(),
                None,
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        assert!(dir
            .path()
            .join("blobs/onboarding/letter.txt.yaml")
            .is_file());
        assert!(!dir.path().join("blobs/letter.txt.yaml").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_slug_patches_the_asset_and_dry_run_sends_dry_run() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}"
            )))
            .and(body_json(serde_json::json!({
                "slug": "notes/note.txt",
                "kind": "exhibit",
                "dry_run": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "asset_id": asset_id,
                "slug": "notes/note.txt",
                "kind": "exhibit",
                "dry_run": true,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            document_slug(
                Some(server_uri.as_str()),
                "acme",
                asset_id,
                "notes/note.txt",
                Some("exhibit"),
                true,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn upload_visibility_notice_never_echoes_arbitrary_values() {
        for (requested, filed) in [
            ("synthetic-private-value", "internal"),
            ("client", "synthetic-private-value"),
        ] {
            let notice = super::visibility_mismatch_notice(Some(requested), filed, Uuid::nil())
                .expect("mismatched visibility is reported");
            assert!(
                !notice.contains("synthetic-private-value"),
                "visibility diagnostics must use closed labels"
            );
            assert!(notice.contains("unrecognized"));
        }
    }

    #[test]
    fn upload_visibility_notice_names_the_verb_when_the_filed_row_differs() {
        let notice = super::visibility_mismatch_notice(Some("client"), "internal", Uuid::nil())
            .expect("a differing visibility is reported");
        assert!(notice.contains("internal"), "{notice}");
        assert!(notice.contains("site document visibility"), "{notice}");
        assert!(notice.contains(&Uuid::nil().to_string()), "{notice}");
        assert_eq!(
            super::visibility_mismatch_notice(Some("client"), "client", Uuid::nil()),
            None
        );
        assert_eq!(
            super::visibility_mismatch_notice(None, "internal", Uuid::nil()),
            None
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_visibility_patches_only_the_visibility_of_the_asset() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}"
            )))
            .and(body_json(serde_json::json!({ "visibility": "client" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "changed": true })),
            )
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            document_visibility(Some(server_uri.as_str()), "acme", asset_id, "client").await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_visibility_fails_when_the_row_is_not_found() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        assert_eq!(
            document_visibility(Some(server_uri.as_str()), "acme", asset_id, "client").await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_repair_posts_storage_with_dry_run() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}/storage"
            )))
            .and(body_json(serde_json::json!({ "dry_run": false })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "storage_key": "projects/acme/documents/abc",
                "copied": true,
                "dry_run": false,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            document_repair(Some(server_uri.as_str()), "acme", asset_id, false).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_reclassify_posts_the_kind_to_its_own_door() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}/reclassify"
            )))
            .and(body_json(
                serde_json::json!({ "kind": "unclassified", "dry_run": true }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "asset_id": asset_id,
                "slug": "drafts/draft.md",
                "kind": "unclassified",
                "dry_run": true,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            document_reclassify(
                Some(server_uri.as_str()),
                "acme",
                asset_id,
                "unclassified",
                true
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_reclassify_fails_on_a_refusal() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": "kind_unchanged",
                "message": "The document is already filed as `memo`.",
            })))
            .mount(&server)
            .await;

        assert_eq!(
            document_reclassify(Some(server_uri.as_str()), "acme", asset_id, "memo", false).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_rejects_an_oversized_file_before_any_request() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("synthetic-document.bin");
        let file = std::fs::File::create(&named).unwrap();
        file.set_len((store::documents::MAX_STREAMING_UPLOAD_BYTES + 1) as u64)
            .unwrap();

        assert_eq!(
            document_upload(
                Some(server.uri().as_str()),
                "synthetic-project",
                &named,
                "unclassified",
                None,
                None,
                None,
                None,
                None,
                &DocumentExecution::default(),
                None,
            )
            .await,
            ExitCode::from(2)
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mail_file_dry_run_lists_attachments_and_writes_nothing() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let message_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/mail/file")))
            .and(body_json(serde_json::json!({
                "message_id": message_id,
                "kind": "exhibit",
                "visibility": "internal",
                "dry_run": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message_id": message_id,
                "dry_run": true,
                "attachments": [
                    {"filename": "photo.png", "content_type": "image/png", "size_bytes": 42}
                ],
                "filed": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            mail_file(
                root.path(),
                Some(server_uri.as_str()),
                "acme",
                message_id,
                "exhibit",
                "internal",
                true,
            )
            .await,
            ExitCode::SUCCESS
        );
        assert!(
            !root.path().join("documents").exists(),
            "a dry run must write nothing"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mail_file_stages_one_pointer_per_filed_attachment() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let message_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/mail/file")))
            .and(body_json(serde_json::json!({
                "message_id": message_id,
                "kind": "exhibit",
                "visibility": "internal",
                "dry_run": false,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "message_id": message_id,
                "dry_run": false,
                "attachments": [
                    {"filename": "photo.png", "content_type": "image/png", "size_bytes": 42}
                ],
                "filed": [
                    {
                        "kind": "exhibit",
                        "visibility": "internal",
                        "current_version": {
                            "version": 1,
                            "asset_id": asset_id,
                            "created_at": "2026-09-06T00:00:00Z",
                            "sha256": "a".repeat(64),
                            "size_bytes": 42
                        }
                    }
                ],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            mail_file(
                root.path(),
                Some(server_uri.as_str()),
                "acme",
                message_id,
                "exhibit",
                "internal",
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let staged = root
            .path()
            .join("blobs/mail")
            .join(message_id.to_string())
            .join("0.yml");
        assert!(staged.is_file(), "{}", staged.display());
        let pointer = store::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(&staged).unwrap(),
        )
        .unwrap();
        assert_eq!(pointer.current_version.asset_id, asset_id);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mail_file_with_no_attachments_writes_nothing_and_exits_cleanly() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let message_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/mail/file")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message_id": message_id,
                "dry_run": false,
                "attachments": [],
                "filed": [],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            mail_file(
                root.path(),
                Some(server_uri.as_str()),
                "acme",
                message_id,
                "exhibit",
                "internal",
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        assert!(!root.path().join("documents").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_refuses_an_unknown_matter_code() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "code": "acme"}
            ])))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("note.txt");
        std::fs::write(&named, b"test document").unwrap();

        assert_eq!(
            document_upload(
                Some(server_uri.as_str()),
                "not-a-matter",
                &named,
                "unclassified",
                None,
                None,
                None,
                None,
                None,
                &DocumentExecution::default(),
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    /// `git init`, one committed file, in a fresh temp dir. Returns the
    /// directory and the resulting commit SHA, so a test can assert the
    /// archive command reads back exactly what it just committed.
    fn git_fixture() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "--quiet"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("README.md"), b"hello").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "--quiet", "-m", "initial"]);
        let sha = std::process::Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git rev-parse HEAD");
        let sha = String::from_utf8_lossy(&sha.stdout).trim().to_string();
        (dir, sha)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn archive_repository_records_the_commit_sha_and_uploads_a_zip() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let (repo, commit_sha) = git_fixture();
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let document_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "closed_repository",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": document_id,
                    "created_at": "2026-09-05T12:00:00Z",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size_bytes": 300
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            archive_repository(Some(server_uri.as_str()), "acme", repo.path()).await,
            ExitCode::SUCCESS
        );

        // The exact body the mock above accepted (any body) is asserted more
        // precisely below via the request log, so the commit sha this test
        // fixture produced is provably what was sent, not merely a mock that
        // would have matched anything.
        let requests = server.received_requests().await.unwrap();
        let upload = requests
            .iter()
            .find(|r| r.url.path().ends_with("/documents"))
            .expect("the upload request was made");
        let body: serde_json::Value = serde_json::from_slice(&upload.body).unwrap();
        assert_eq!(body["kind"], "closed_repository");
        assert_eq!(body["slug"], "closed_repository.zip");
        assert_eq!(body["metadata"]["commit_sha"], commit_sha);
        assert_eq!(body["content_type"], "application/zip");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_bytes_refuses_an_oversized_document_before_sending_it() {
        // `archive_repository` has no file to stat — it builds a repository
        // snapshot in memory and hands it straight to `upload_bytes`, so the
        // limit has to hold at the shared choke point and not only at the
        // one command that can check a path's metadata first.
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;

        let client = DocumentClient::connect(Some(server_uri.as_str()), "acme")
            .await
            .expect("connect to the mock door");
        // The per-kind caps route sizes to a lane; the streaming ceiling is
        // the one size no lane accepts, and it is refused before anything
        // hits the wire.
        let oversized = vec![0u8; store::documents::MAX_STREAMING_UPLOAD_BYTES + 1];
        let error = client
            .upload_bytes(
                "synthetic-repository.zip",
                &oversized,
                "closed_repository",
                None,
                None,
                Some("application/zip"),
                None,
                None,
            )
            .await
            .expect_err("an upload above the streaming ceiling is refused before the request");

        assert!(error
            .to_string()
            .contains(&store::documents::MAX_STREAMING_UPLOAD_BYTES.to_string()));
        assert!(error.to_string().contains(&oversized.len().to_string()));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| {
                !request.url.path().ends_with("/documents")
                    && !request.url.path().contains("/upload-session")
            }));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_rejects_transcript_quality_for_other_asset_kinds() {
        assert_eq!(
            document_upload(
                None,
                "acme",
                std::path::Path::new("missing.pdf"),
                "filing",
                None,
                None,
                None,
                None,
                Some("machine"),
                &DocumentExecution::default(),
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    #[test]
    fn a_reviewed_transcript_requires_nonempty_utf8_and_keeps_the_reviewed_text() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "  ").unwrap();
        assert!(read_reviewed_transcript(file.path()).is_err());
        std::fs::write(file.path(), [0xff]).unwrap();
        assert!(read_reviewed_transcript(file.path()).is_err());
        std::fs::write(file.path(), "# Page 1\n\nReviewed text.\n").unwrap();
        assert_eq!(
            read_reviewed_transcript(file.path()).unwrap(),
            "# Page 1\n\nReviewed text.\n"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_transcribe_rejects_a_non_pdf_pointer_before_connecting() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  name: acme\n  host: https://navigator.example.com\n",
        )
        .unwrap();
        let pointer_path = root.path().join("blobs/cases/order.docx.yml");
        std::fs::create_dir_all(pointer_path.parent().unwrap()).unwrap();
        let pointer = store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "filing".into(),
            visibility: "internal".into(),
            folder: None,
            current_version: store::document_pointers::PointerVersion {
                version: 1,
                asset_id: Uuid::now_v7(),
                created_at: "2026-09-05T12:00:00Z".into(),
                sha256: "0".repeat(64),
                size_bytes: 1,
                canonical_url: None,
                checked_on: None,
            },
            previous_version: None,
            authority_id: None,
            docusign_envelope_id: None,
            retainer: None,
            stripe_invoice_id: None,
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        };
        std::fs::write(&pointer_path, pointer.to_yaml().unwrap()).unwrap();

        assert_eq!(
            document_transcribe_from(root.path(), &pointer_path, None).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_proofread_recording_transcript_carries_the_exact_internal_source_revision() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let host = server.uri();
        let _env = CredentialsEnv::new(&host);
        let project = Uuid::now_v7();
        let source_id = Uuid::now_v7();
        let transcript_id = Uuid::now_v7();
        let source_hash = "a".repeat(64);
        let reviewed = format!(
            "Reviewed against the recording.\nSource SHA-256: `{source_hash}`\nSynthetic transcript.\n"
        );
        let transcript_hash = model::documents::sha256_hex(reviewed.as_bytes());
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::write(
            root.join("navigator.yaml"),
            format!("host: {host}\nproject: acme\n"),
        )
        .unwrap();
        let slug = "Client Production/recording.wav";
        let linked = "transcripts/Client Production/recording.wav.transcript.md";
        let source_pointer = root.join(format!("blobs/{slug}.yaml"));
        std::fs::create_dir_all(source_pointer.parent().unwrap()).unwrap();
        let revision = |id, sha: &str, size, name: &str| {
            serde_json::json!({
                "version": 1, "asset_id": id, "created_at": "2026-12-01T00:00:00Z",
                "sha256": sha, "size_bytes": size, "filename": name, "operative": true,
                "visibility": "internal"
            })
        };
        let source = revision(source_id, &source_hash, 100, "recording.wav");
        let pointer_yaml = |kind: &str, version: serde_json::Value| {
            let current = serde_json::json!({
                "version": version["version"], "asset_id": version["asset_id"],
                "created_at": version["created_at"], "sha256": version["sha256"],
                "size_bytes": version["size_bytes"],
            });
            serde_json::json!({"kind": kind, "visibility": "internal", "current_version": current})
        };
        std::fs::write(
            &source_pointer,
            serde_yaml::to_string(&pointer_yaml("exhibit", source.clone())).unwrap(),
        )
        .unwrap();
        let text = root.join("review.md");
        std::fs::write(&text, &reviewed).unwrap();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"id": project, "code": "acme"}])),
            )
            .mount(&server)
            .await;
        let collection = format!("/app/api/projects/{project}/documents");
        let revisions = format!("{collection}/revisions");
        Mock::given(method("GET"))
            .and(path(&revisions))
            .and(wiremock::matchers::query_param("slug", slug))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"kind":"exhibit","revisions":[source]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&revisions))
            .and(wiremock::matchers::query_param("slug", linked))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"kind":"transcript","revisions":[]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(path(&collection)).and(wiremock::matchers::body_partial_json(
            serde_json::json!({"kind":"transcript","slug":linked,"visibility":"internal",
                "transcript_quality":"proofread","derived_from":{"document_id":source_id,"version":1,"sha256":source_hash}})
        )).respond_with(ResponseTemplate::new(201).set_body_json(pointer_yaml("transcript",
            revision(transcript_id, &transcript_hash, reviewed.len(), "recording.transcript.md")
        ))).expect(1).mount(&server).await;
        assert_eq!(
            document_transcribe_from(root, &source_pointer, Some(&text)).await,
            ExitCode::SUCCESS
        );
        assert!(root.join(format!("blobs/{linked}.yaml")).is_file());
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| { !request.url.path().ends_with("/download") }));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_transcribe_rejects_missing_project_inputs() {
        let root = tempfile::tempdir().unwrap();
        let pointer = std::path::Path::new("blobs/cases/order.pdf.yml");
        assert_eq!(
            document_transcribe_from(root.path(), pointer, None).await,
            ExitCode::from(2)
        );

        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  name: acme\n",
        )
        .unwrap();
        assert_eq!(
            document_transcribe_from(root.path(), pointer, None).await,
            ExitCode::from(2)
        );

        std::fs::write(
            root.path().join("navigator.yaml"),
            "host: https://navigator.example.com\n",
        )
        .unwrap();
        assert_eq!(
            document_transcribe_from(root.path(), pointer, None).await,
            ExitCode::from(2)
        );

        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  name: acme\n  host: https://navigator.example.com\n",
        )
        .unwrap();
        assert_eq!(
            document_transcribe_from(root.path(), pointer, None).await,
            ExitCode::from(2)
        );
    }

    #[test]
    fn transcript_source_revision_must_match_the_operative_pointer() {
        let asset_id = Uuid::now_v7();
        let pointer = store::document_pointers::PointerVersion {
            version: 1,
            asset_id,
            created_at: "2026-09-05T12:00:00Z".into(),
            sha256: "a".repeat(64),
            size_bytes: 1,
            canonical_url: None,
            checked_on: None,
        };
        let revision = RevisionSummary {
            version: 1,
            asset_id,
            created_at: "2026-09-05T12:00:00Z".into(),
            sha256: "a".repeat(64),
            size_bytes: 1,
            filename: "order.pdf".into(),
            visibility: "internal".into(),
            operative: true,
            deleted_at: None,
            signing: None,
            notarization: Vec::new(),
        };

        assert!(source_revision(&pointer, &[])
            .unwrap_err()
            .to_string()
            .contains("no longer on the live document chain"));
        assert!(source_revision(&pointer, std::slice::from_ref(&revision)).is_ok());

        let mut stale = revision.clone();
        stale.operative = false;
        assert!(source_revision(&pointer, std::slice::from_ref(&stale)).is_err());
        stale.operative = true;
        stale.version = 2;
        assert!(source_revision(&pointer, std::slice::from_ref(&stale)).is_err());
        stale.version = 1;
        stale.sha256 = "b".repeat(64);
        assert!(source_revision(&pointer, &[stale]).is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_bytes_refuses_a_slug_without_the_filename_extension() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;

        let client = DocumentClient::connect(Some(server_uri.as_str()), "acme")
            .await
            .expect("connect to the mock door");
        let error = client
            .upload_bytes(
                "complaint.pdf",
                b"synthetic document",
                "unclassified",
                None,
                None,
                Some("application/pdf"),
                Some("dkt-001-complaint"),
                None,
            )
            .await
            .expect_err("a bare slug cannot become a Pointer");

        assert_eq!(
            error.to_string(),
            "document slug `dkt-001-complaint` must carry the source extension from `complaint.pdf`; use `dkt-001-complaint.pdf` so it can be represented as a Pointer"
        );
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| !request.url.path().ends_with("/documents")));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn archive_repository_refuses_a_directory_with_no_git_head() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let empty = tempfile::tempdir().unwrap();

        assert_eq!(
            archive_repository(Some(server_uri.as_str()), "acme", empty.path()).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn matter_close_refuses_an_unknown_matter_code() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "code": "acme"}
            ])))
            .mount(&server)
            .await;

        assert_eq!(
            matter_close(
                Some(server_uri.as_str()),
                "not-a-matter",
                store::projects::ClosureReason::PitchDeclined,
                None,
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn matter_close_reports_a_server_refusal() {
        // An archived matter refuses every transition but a repeated
        // archive — the CLI must surface the server's 400, not claim success.
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/lifecycle")))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "invalid_request",
                "message": "This matter is archived; archiving is terminal.",
            })))
            .mount(&server)
            .await;

        assert_eq!(
            matter_close(
                Some(server_uri.as_str()),
                "acme",
                store::projects::ClosureReason::EngagementCompleted,
                None,
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn matter_close_posts_the_effective_time_to_the_lifecycle_api() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let effective_at: chrono::DateTime<chrono::Utc> = "2001-02-03T04:05:06Z".parse().unwrap();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/lifecycle")))
            .and(body_json(serde_json::json!({
                "transition": "close",
                "reason": "engagement_completed",
                "effective_at": "2001-02-03T04:05:06Z"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": project_id,
                "code": "acme",
                "status": "closed",
                "closed_at": "2001-02-03T04:05:06Z"
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            matter_close(
                Some(server_uri.as_str()),
                "acme",
                store::projects::ClosureReason::EngagementCompleted,
                Some(effective_at),
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn matter_delete_previews_and_requires_the_exact_project_code() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let _env = CredentialsEnv::new(&uri);
        let id = Uuid::now_v7();
        let endpoint = format!("/app/api/projects/{id}/pitch-deletion");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": id, "code": "test-pitch"}
            ])))
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "test-pitch", "closed_at": "2026-11-01T12:00:00Z", "deadlines": 2, "tasks": 1
            })))
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(&endpoint))
            .and(body_json(serde_json::json!({
                "code": "test-pitch",
                "closed_at": "2026-11-01T12:00:00Z",
                "deadlines": 2,
                "tasks": 1,
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let mut answers = &b"another-project\ntest-pitch\n"[..];
        let previewed = delete_pitch(Some(&uri), "test-pitch", true, &mut answers).await;
        assert!(previewed.is_ok());
        assert_eq!(answers.len(), 27, "a dry run asks nothing");
        let refused = delete_pitch(Some(&uri), "test-pitch", false, &mut answers).await;
        assert!(refused.is_err());
        let deleted = delete_pitch(Some(&uri), "test-pitch", false, &mut answers).await;
        assert!(deleted.is_ok() && answers.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn matter_reopen_posts_reason_and_effective_time_without_touching_the_forge() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let effective_at: chrono::DateTime<chrono::Utc> = "2001-02-03T04:05:06Z".parse().unwrap();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/lifecycle")))
            .and(body_json(serde_json::json!({
                "transition": "reopen",
                "reason": "new_matter_event",
                "effective_at": "2001-02-03T04:05:06Z"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": project_id,
                "code": "acme",
                "status": "open",
                "closed_at": null
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            super::matter_reopen(
                Some(server_uri.as_str()),
                "acme",
                store::projects::ReopenReason::NewMatterEvent,
                Some(effective_at)
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scaffold_duplicate_code_preflight_is_read_only() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "code": "matter-one"}
            ])))
            .expect(1)
            .mount(&server)
            .await;

        assert!(project_code_exists(Some(&server_uri), "matter-one")
            .await
            .unwrap());
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unknown_jurisdiction_is_refused_before_creating_a_contact() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entity-types"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":Uuid::now_v7(),"name":"Human"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/jurisdictions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;

        assert_eq!(
            projects_create_named(
                Some(&server_uri),
                "Matter",
                "matter-one",
                "New Client",
                "client@example.com",
                None,
                Some("Mars"),
                true,
                None,
                None,
                None,
            )
            .await,
            ExitCode::from(2)
        );
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scaffold_creates_missing_client_and_reuses_the_existing_entity() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/people"))
            .and(body_json(serde_json::json!({
                "name":"New Client", "email":"new-client@example.com", "role":"client"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id":client_id,"email":"new-client@example.com","name":"New Client","role":"client"
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":entity_id,"name":"Acme LLC"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .and(body_json(serde_json::json!({
                "name":"Acme Formation","code":"acme-formation","client_id":client_id,
                "entity_id":entity_id,"attestation":true
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id":project_id,"name":"Acme Formation","code":"acme-formation",
                "status":"open","entity_id":entity_id
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            projects_create_named(
                Some(&server_uri),
                "Acme Formation",
                "acme-formation",
                "New Client",
                "new-client@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
                None,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_resolves_client_and_existing_entity_then_opens() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "client@example.com"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": Uuid::now_v7(), "email": "other-client@example.com", "name": "Other Client", "role": "client"}],
                "links": {"next": "/app/api/people?filter%5Bemail%5D=client%40example.com&page%5Bafter%5D=second"},
                "meta": {"page": {"size": 50}}
            })))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "client@example.com"))
            .and(query_param("page[after]", "second"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": client_id, "email": "Client@example.com", "name": "Acme Client", "role": "client"}],
                "links": {},
                "meta": {"page": {"size": 50}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [],
                "links": {},
                "meta": {"page": {"size": 50}}
            })))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": entity_id, "name": "Acme LLC"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .and(body_json(serde_json::json!({
                "name": "Acme Formation",
                "code": "acme-formation",
                "client_id": client_id,
                "entity_id": entity_id,
                "attestation": true,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": project_id,
                "name": "Acme Formation",
                "code": "acme-formation",
                "status": "open",
                "entity_id": entity_id,
                "client_signature_warning": "Verify the client contact before signature.",
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "Acme Formation",
                "acme-formation",
                "client@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// The governing state is sent as its canonical code, and one without a
    /// code stops the command before anything is created.
    #[tokio::test]
    async fn an_onboarding_jurisdiction_is_sent_as_its_canonical_code() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let (client_id, entity_id) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let people = serde_json::json!({
            "data": [{"id": client_id, "email": "client@example.com", "name": "Sample", "role": "client"}],
            "links": {}, "meta": {"page": {"size": 50}}
        });
        answer(&server, "GET", "/app/api/people", 200, people).await;
        let entities = serde_json::json!([{"id": entity_id, "name": "Acme LLC"}]);
        answer(&server, "GET", "/app/api/entities", 200, entities).await;
        let states = serde_json::json!([
            {"id": Uuid::from_u128(3), "name": "Nevada", "code": "NV"},
            {"id": Uuid::from_u128(4), "name": "Uncoded", "code": ""}
        ]);
        answer(&server, "GET", "/app/api/jurisdictions", 200, states).await;
        let refusal = serde_json::json!({"error": "refused"});
        answer(&server, "POST", "/app/api/projects", 422, refusal).await;
        let host = server.uri();
        for state in ["Uncoded", "nevada"] {
            let exit = super::projects_create_with_checkout(
                Some(&host),
                "Acme Formation",
                "acme-formation",
                "Sample",
                "client@example.com",
                Some("Acme LLC"),
                None,
                Some(state),
                true,
                None,
                None,
                None,
                crate::projects::setup::WorkspaceMode::Pending,
            )
            .await;
            assert_ne!(exit, ExitCode::SUCCESS);
        }
        let requests = server.received_requests().await.unwrap();
        let sent: Vec<serde_json::Value> = requests
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| request.body_json().unwrap())
            .collect();
        assert_eq!(sent.len(), 1, "the uncoded state creates nothing");
        assert_eq!(sent[0]["onboarding_jurisdiction"], "NV");
    }

    /// Opening a Project finishes by running the same idempotent setup the
    /// `project setup` command runs: one call to the surfaces door and to each
    /// integration door, against the Project that was just created. A
    /// Project created closed gets none of it.
    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_runs_setup_for_the_new_project() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": client_id, "email": "client@example.com", "name": "Acme Client", "role": "client"}],
                "links": {},
                "meta": {"page": {"size": 50}}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": entity_id, "name": "Acme LLC"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": project_id,
                "name": "Acme Formation",
                "code": "acme-formation",
                "status": "open",
                "entity_id": entity_id,
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/project-surfaces/{project_id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "acme-formation",
                "documents_prefix": "projects/acme-formation/documents",
                "drive_folder_id": null,
                "drive_status": "created",
                "repository_url": null,
                "repository_status": "created",
            })))
            .expect(1)
            .mount(&server)
            .await;
        for door in [
            "slack/ensure",
            "calendar/ensure",
            "contacts/sync",
            "notion/ensure",
        ] {
            Mock::given(method("POST"))
                .and(path(format!("/app/api/integrations/{door}")))
                .and(body_json(
                    serde_json::json!({ "project_code": "acme-formation" }),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "results": [{"project_code": "acme-formation", "outcome": "created"}]
                })))
                .expect(1)
                .mount(&server)
                .await;
        }

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "Acme Formation",
                "acme-formation",
                "client@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// Opening a Project refuses, before any create, a half-named owner, an
    /// onboarding jurisdiction with no canonical code, an unknown client with
    /// no name to create, and a client of record who is not a client person.
    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_refuses_incomplete_ownership_and_unusable_clients() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        Mock::given(method("GET"))
            .and(path("/app/api/jurisdictions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "name": "Nevada", "code": ""}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": Uuid::now_v7(), "email": "counsel@example.com",
                          "name": "Sample Counsel", "role": "lawyer"}],
                "links": {},
                "meta": {"page": {"size": 50}}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "name": "Acme LLC"}
            ])))
            .mount(&server)
            .await;
        let create = |client_email: &'static str,
                      onboarding: Option<&'static str>,
                      firm: Option<&'static str>| {
            let host = server_uri.clone();
            async move {
                super::projects_create_with_checkout(
                    Some(&host),
                    "Acme Formation",
                    "acme-formation",
                    "",
                    client_email,
                    Some("Acme LLC"),
                    None,
                    onboarding,
                    true,
                    None,
                    firm,
                    None,
                    crate::projects::setup::WorkspaceMode::Pending,
                )
                .await
            }
        };
        assert_ne!(
            create("client@example.com", None, Some("sample-firm")).await,
            ExitCode::SUCCESS
        );
        assert_ne!(
            create("client@example.com", Some("Nevada"), None).await,
            ExitCode::SUCCESS
        );
        assert_ne!(
            create("client@example.com", None, None).await,
            ExitCode::SUCCESS
        );
        assert_ne!(
            create("counsel@example.com", None, None).await,
            ExitCode::SUCCESS
        );
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
        assert!(requests
            .iter()
            .any(|request| request.url.path() == "/app/api/jurisdictions"));
        assert!(requests
            .iter()
            .any(|request| request.url.path() == "/app/api/entities"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_refuses_a_people_link_to_another_host() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let other = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [],
                "links": {"next": format!("{}/app/api/people?page%5Bafter%5D=second", other.uri())},
                "meta": {"page": {"size": 50}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        assert_eq!(
            projects_create_named(
                Some(&server_uri),
                "Acme Formation",
                "acme-formation",
                "Acme Client",
                "client@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
                None,
                None,
            )
            .await,
            ExitCode::from(2)
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(other.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_sends_the_selected_firm_and_brand() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        let firm_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": firm_id, "name":"Example Practice", "brands":["sample"]}
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": client_id, "email": "client@example.com", "name": "Acme Client", "role": "client"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": entity_id, "name": "Acme LLC"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .and(body_json(serde_json::json!({
                "name": "Acme Formation",
                "code": "acme-formation",
                "client_id": client_id,
                "entity_id": entity_id,
                "attestation": true,
                "firm_id": firm_id,
                "brand": "sample",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": project_id,
                "name": "Acme Formation",
                "code": "acme-formation",
                "status": "open",
                "entity_id": entity_id,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            super::projects_create_named(
                Some(&server_uri),
                "Acme Formation",
                "acme-formation",
                "",
                "client@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
                Some("Example Practice"),
                Some("sample"),
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_without_entity_name_creates_a_human_entity_in_the_jurisdiction() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_type_id = Uuid::now_v7();
        let jurisdiction_id = Uuid::now_v7();
        let created_entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": client_id, "email": "solo@example.com", "name": "Solo Client", "role": "client"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entity-types"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": entity_type_id, "name": "Human"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/jurisdictions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": jurisdiction_id, "name": "California", "code": "CA"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/entities"))
            .and(body_json(serde_json::json!({
                "name": "Solo Client",
                "entity_type_id": entity_type_id,
                "jurisdiction_id": jurisdiction_id,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": created_entity_id,
                "name": "Solo Client",
                "entity_type_id": entity_type_id,
                "jurisdiction_id": jurisdiction_id,
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .and(body_json(serde_json::json!({
                "name": "Solo Matter",
                "code": "solo-matter",
                "client_id": client_id,
                "entity_id": created_entity_id,
                "attestation": true,
                "jurisdiction_id": jurisdiction_id,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": project_id,
                "name": "Solo Matter",
                "code": "solo-matter",
                "status": "open",
                "entity_id": created_entity_id,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "Solo Matter",
                "solo-matter",
                "solo@example.com",
                None,
                Some("CA"),
                true,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// ENG-469: `--closed`/`--closed-at` reach the server as `status`/
    /// `closed_at` on the same open call.
    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_opens_already_closed() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let client_id = Uuid::now_v7();
        let entity_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        let closed_at: chrono::DateTime<chrono::Utc> = "2026-06-01T00:00:00Z".parse().unwrap();

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": client_id, "email": "client@example.com", "name": "Acme Client", "role": "client"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": entity_id, "name": "Acme LLC"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects"))
            .and(body_json(serde_json::json!({
                "name": "Already Closed",
                "code": "already-closed",
                "client_id": client_id,
                "entity_id": entity_id,
                "attestation": true,
                "status": "closed",
                "closed_at": "2026-06-01T00:00:00Z",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": project_id,
                "name": "Already Closed",
                "code": "already-closed",
                "status": "closed",
                "entity_id": entity_id,
            })))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "Already Closed",
                "already-closed",
                "client@example.com",
                Some("Acme LLC"),
                None,
                true,
                Some(closed_at),
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_refuses_a_non_client_email() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "email": "lawyer@example.com", "name": "A Lawyer", "role": "lawyer"}
            ])))
            .mount(&server)
            .await;

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "Bad Client",
                "bad-client",
                "lawyer@example.com",
                Some("Acme LLC"),
                None,
                true,
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    /// Omitting both `--entity-name` and `--jurisdiction` is refused before
    /// any entity-resolving HTTP call — there is nothing to resolve a
    /// `Human` entity's jurisdiction from otherwise.
    #[tokio::test(flavor = "current_thread")]
    async fn projects_create_without_entity_name_or_jurisdiction_is_refused() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);

        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "email": "client@example.com", "name": "A Client", "role": "client"}
            ])))
            .mount(&server)
            .await;
        // No `/app/api/entity-types` mock: a call there would 404 and the
        // refusal would read as a server error rather than a caller error.

        assert_eq!(
            projects_create(
                Some(&server_uri),
                "No Entity",
                "no-entity",
                "client@example.com",
                None,
                None,
                true,
                None,
            )
            .await,
            ExitCode::from(2)
        );
    }

    #[test]
    fn integrity_paging_refuses_a_server_that_does_not_advance() {
        let page = |next_offset| super::IntegrityResponse {
            next_offset,
            ..super::empty_integrity_response()
        };
        let mut merged = super::empty_integrity_response();
        assert_eq!(
            super::integrity_advance(&mut merged, page(Some(50)), 0).unwrap(),
            Some(50)
        );
        assert_eq!(
            super::integrity_advance(&mut merged, page(None), 50).unwrap(),
            None
        );
        let error = super::integrity_advance(&mut merged, page(Some(50)), 50).unwrap_err();
        assert!(error.to_string().contains("did not advance"), "{error}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pdf_answers_fall_back_to_explicit_answers_only_without_answers_from() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let _env = CredentialsEnv::new("http://127.0.0.1:1");
        let dir = tempfile::tempdir().unwrap();
        let draft = dir.path().join("retainer.md");
        std::fs::write(&draft, "{{governing_law}}").unwrap();
        let explicit = || vec![("governing_law".to_string(), "Oregon".to_string())];
        let answers = |from: Option<&'static str>| {
            let draft = draft.clone();
            async move { super::pdf_project_answers(&draft, from, explicit()).await }
        };

        // No checkout: explicit Answers only, and `--answers-from` refused.
        assert_eq!(answers(None).await.unwrap().values, explicit());
        assert!(
            format!("{:#}", answers(Some("latest")).await.err().unwrap())
                .contains("requires a Project checkout")
        );

        // A checkout that names no Project code.
        std::fs::write(dir.path().join("navigator.yaml"), "version: v26.12.19\n").unwrap();
        assert_eq!(answers(None).await.unwrap().values, explicit());
        assert!(
            format!("{:#}", answers(Some("latest")).await.err().unwrap())
                .contains("requires a Project code")
        );

        // A Project whose site holds no login: defaults are skipped unless
        // `--answers-from` asked for them.
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: https://unlisted.example.com\n  name: synthetic\n",
        )
        .unwrap();
        assert_eq!(answers(None).await.unwrap().values, explicit());
        assert!(answers(Some("latest")).await.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pdf_answers_select_latest_run_for_the_project_draft() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let _env = CredentialsEnv::new(&uri);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!(
                "project:\n  host: {uri}\n  name: synthetic\n  client_dri: selected@example.test\n"
            ),
        )
        .unwrap();
        let draft = dir.path().join("retainer.md");
        std::fs::write(
            &draft,
            "{{project__engagement.name}} {{governing_law}} {{person__client_dri.name}}",
        )
        .unwrap();

        let (older, cross_draft, other) = mount_pdf_answer_routes(&server).await;
        let answers = super::pdf_project_answers(
            &draft,
            Some("latest"),
            vec![("governing_law".into(), "Oregon".into())],
        )
        .await
        .unwrap();
        let fields: std::collections::BTreeMap<_, _> = answers.values.into_iter().collect();
        assert_eq!(fields["project__engagement.name"], "Synthetic Project");
        assert_eq!(fields["person__client_dri.name"], "Selected Contact");
        assert_eq!(fields["governing_law"], "Oregon");
        assert_eq!(
            answers.sources["person__client_dri.name"],
            "manifest and Person store"
        );
        assert_eq!(answers.sources["governing_law"], "--answer override");

        let previous = super::pdf_project_answers(&draft, Some(&older.to_string()), Vec::new())
            .await
            .unwrap();
        assert!(previous
            .values
            .contains(&("governing_law".into(), "Utah".into())));
        assert_eq!(previous.sources["governing_law"], "previous Notation");
        let prior_draft =
            super::pdf_project_answers(&draft, Some(&cross_draft.to_string()), Vec::new())
                .await
                .unwrap();
        assert!(prior_draft
            .values
            .contains(&("governing_law".into(), "Maine".into())));
        let new_draft = dir.path().join("new.md");
        std::fs::write(
            &new_draft,
            "{{entity__company.name}} {{person__signer.name}}",
        )
        .unwrap();
        let defaults = super::pdf_project_answers(&new_draft, None, Vec::new())
            .await
            .unwrap();
        let fields: std::collections::BTreeMap<_, _> = defaults.values.into_iter().collect();
        assert_eq!(fields["entity__company.name"], "Example Holdings LLC");
        assert_eq!(fields["person__signer.name"], "Selected Contact");
        assert_eq!(defaults.sources["entity__company.name"], "Project store");
        assert_eq!(defaults.sources["person__signer.name"], "Project store");
        assert!(
            super::pdf_project_answers(&draft, Some(&other.to_string()), Vec::new())
                .await
                .is_err()
        );
    }

    async fn mount_pdf_answer_routes(server: &MockServer) -> (Uuid, Uuid, Uuid) {
        let project = Uuid::new_v4();
        let entity = Uuid::new_v4();
        let cross_draft = Uuid::new_v4();
        let latest = Uuid::new_v4();
        let older = Uuid::new_v4();
        let other = Uuid::new_v4();
        let different_dri = Uuid::from_u128(1);
        let selected_dri = Uuid::from_u128(2);
        let prefix = format!("/app/api/projects/{project}");
        let endpoints = [
            (
                "/app/api/projects".into(),
                serde_json::json!([{"id": project, "code": "synthetic"}]),
            ),
            (
                prefix.clone(),
                serde_json::json!({"id": project, "name": "Synthetic Project", "entity_id": entity}),
            ),
            (
                format!("/app/api/entities/{entity}"),
                serde_json::json!({"id": entity, "name": "Example Holdings LLC"}),
            ),
            (
                format!("{prefix}/participants"),
                serde_json::json!([
                    {"person_id": different_dri, "is_client_dri": true},
                    {"person_id": selected_dri, "is_client_dri": true, "participation": "client"}
                ]),
            ),
            (
                format!("/app/api/people/{different_dri}"),
                serde_json::json!({"name": "Different Contact", "email": "different@example.test"}),
            ),
            (
                format!("/app/api/people/{selected_dri}"),
                serde_json::json!({"name": "Selected Contact", "email": "selected@example.test"}),
            ),
            (
                format!("{prefix}/notation-inventory"),
                serde_json::json!([
                    (latest, "retainer"),
                    (older, "retainer"),
                    (cross_draft, "letter")
                ]
                .map(|(notation, code)| {
                    crate::remote::ProjectNotationRow {
                        template_code: code.into(),
                        notation_id: Some(notation.to_string()),
                        ..Default::default()
                    }
                })),
            ),
            (
                format!("{prefix}/notations"),
                serde_json::json!([
                    {"id": other, "inserted_at": "2026-11-02T00:00:00Z"},
                    {"id": cross_draft, "inserted_at": "2026-11-03T00:00:00Z"},
                    {"id": latest, "inserted_at": "2026-11-01T00:00:00Z"},
                    {"id": older, "inserted_at": "2026-10-31T00:00:00Z"}
                ]),
            ),
        ];
        for (route, response) in endpoints {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(response))
                .mount(server)
                .await;
        }
        for (notation_id, law) in [(latest, "Nevada"), (older, "Utah"), (cross_draft, "Maine")] {
            Mock::given(method("GET"))
                .and(path(format!("/app/api/notations/{notation_id}/answers")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"id": Uuid::new_v4(), "question_id": Uuid::new_v4(),
                     "state_name": "governing_law", "value": {"value": law},
                     "source": "lawyer", "authored_by_person_id": null}
                ])))
                .mount(server)
                .await;
        }
        (older, cross_draft, other)
    }

    async fn mount_project_routes(server: &MockServer, ids: LawyerRouteIds) {
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": ids.project, "code": "acme"}
            ])))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{}/lifecycle", ids.project)))
            .and(body_json(
                serde_json::json!({ "transition": "close", "reason": "engagement_completed" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": ids.project,
                "code": "acme",
                "name": "Acme",
                "status": "closed"
            })))
            .expect(1)
            .mount(server)
            .await;
    }

    async fn mount_notation_routes(server: &MockServer, ids: LawyerRouteIds) {
        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/new"))
            .respond_with(ResponseTemplate::new(303).append_header(
                "location",
                format!("/app/lawyer/notations/{}/step", ids.notation),
            ))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{}/step", ids.notation)))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "question": {"code": "q1", "prompt": "Question one", "answer_type": "text"}
            })))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/lawyer/notations/{}/approve-send",
                ids.notation
            )))
            .respond_with(ResponseTemplate::new(200))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/lawyer/notations/{}/documents/document",
                ids.notation
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"pdf bytes".to_vec()))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/notations/{}/signature",
                ids.notation
            )))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": ids.notation,
                "state": "sent_for_signature__pending",
                "signature_request_id": "00000000-0000-4000-8000-000000000001"
            })))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/lawyer/notations/{}/request-changes",
                ids.notation
            )))
            .respond_with(ResponseTemplate::new(303).append_header(
                "location",
                format!("/app/lawyer/notations/{}/reask", ids.notation),
            ))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/lawyer/notations/{}/reask",
                ids.notation
            )))
            .respond_with(ResponseTemplate::new(303).append_header(
                "location",
                format!("/app/lawyer/notations/{}/review", ids.notation),
            ))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/lawyer/notations/{}/review",
                ids.notation
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state": "lawyer_review",
                "delivery": "embedded",
                "document_ready": true
            })))
            .mount(server)
            .await;
    }

    async fn mount_notation_read_routes(server: &MockServer, ids: LawyerRouteIds) {
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{}/notation-inventory",
                ids.project
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{}/answers", ids.notation)))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(server)
            .await;
    }

    async fn exercise_project_commands(host: Option<&str>) {
        assert_eq!(
            matter_close(
                host,
                "acme",
                store::projects::ClosureReason::EngagementCompleted,
                None,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    async fn exercise_notation_commands(host: Option<&str>, server_uri: &str, ids: LawyerRouteIds) {
        for json in [true, false] {
            assert_eq!(notation_list(host, "acme", json).await, ExitCode::SUCCESS);
        }
        assert_eq!(
            notation_create(
                host,
                "memo__contract_review",
                "libra@example.com",
                "acme",
                None,
                None,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
        let client = reqwest::Client::new();
        assert!(fetch_step(&client, server_uri, "test-token", ids.notation)
            .await
            .unwrap()
            .question
            .is_some());
        assert_eq!(
            notation_approve(host, ids.notation).await,
            ExitCode::SUCCESS
        );
        assert_eq!(notation_send(host, ids.notation).await, ExitCode::SUCCESS);
        assert_eq!(
            notation_answers(host, ids.notation, true, None).await,
            ExitCode::SUCCESS
        );
        let out = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(
            notation_document(host, ids.notation, out.path()).await,
            ExitCode::SUCCESS
        );
        assert_eq!(std::fs::read(out.path()).unwrap(), b"pdf bytes");
        for json in [true, false] {
            assert_eq!(
                notation_status(host, ids.notation, json).await,
                ExitCode::SUCCESS
            );
        }
        assert_eq!(
            notation_request_changes(
                host,
                ids.notation,
                &["person__client".to_string()],
                Some("confirm the spelling"),
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            notation_update(
                host,
                ids.notation,
                &["person__client=Libra Jones".to_string()],
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            fetch_status(server_uri, "test-token", ids.notation)
                .await
                .unwrap()
                .state,
            "lawyer_review"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_notation_create_replay_never_prefills_the_existing_draft() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let _env = CredentialsEnv::new(&uri);
        let project = Uuid::new_v4();
        let notation = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": "synthetic"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project}/notations")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation, "created": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{notation}/step")))
            .respond_with(ResponseTemplate::new(400))
            .expect(0)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let answers = dir.path().join("answers.yaml");
        std::fs::write(&answers, "person__client: Synthetic").unwrap();
        assert_eq!(
            super::notation_create_on_project(
                Some(&uri),
                "onboarding__letter",
                "replacement@example.test",
                "synthetic",
                Some(&answers)
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mutual_nda_cli_creates_and_fills_people_rows() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let _env = CredentialsEnv::new(&uri);
        let project = Uuid::new_v4();
        let notation = Uuid::new_v4();
        let step_path = format!("/app/lawyer/notations/{notation}/step");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": "sample-project"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project}/notations")))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(serde_json::json!({
                "template_code": "mutual_nda",
                "client_email": "client@example.com"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "notation_id": notation
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&step_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "question": {
                    "code": "people__signatories",
                    "answer_type": "people_list",
                    "prompt": "Who signs?"
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&step_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&step_path))
            .respond_with(ResponseTemplate::new(303))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let answers = dir.path().join("answers.yaml");
        std::fs::write(
            &answers,
            concat!(
                "people__signatories:\n",
                "  - {name: Avery Example, email: avery@example.com}\n",
                "  - {name: Jordan Example, email: jordan@example.com}\n",
            ),
        )
        .unwrap();
        assert_eq!(
            crate::matter_site::run_notation(crate::matter_site::NotationAction::Create {
                host: crate::commands::HostOpt { host: Some(uri) },
                template_code: "mutual_nda".into(),
                client_email: "client@example.com".into(),
                project: "sample-project".into(),
                answers_from: Some(answers),
            })
            .await,
            ExitCode::SUCCESS,
        );
        let requests = server.received_requests().await.unwrap();
        let answer = requests
            .iter()
            .find(|r| r.method == "POST" && r.url.path() == step_path)
            .unwrap();
        let fields: std::collections::BTreeMap<_, _> = url::form_urlencoded::parse(&answer.body)
            .into_owned()
            .collect();
        assert_eq!(fields["p0_name"], "Avery Example");
        assert_eq!(fields["p1_email"], "jordan@example.com");
        assert_eq!(fields["_nav_question_code"], "people__signatories");
    }

    #[test]
    fn saved_person_answers_post_the_scoped_candidate_id() {
        use super::{saved_step_fields, StepCandidate, StepQuestion};

        let person = Uuid::new_v4();
        let outside = Uuid::new_v4();
        let question = StepQuestion {
            code: "person__client".into(),
            prompt: "Who is the client?".into(),
            answer_type: "person".into(),
            candidates: vec![StepCandidate {
                id: person,
                name: "Current Name".into(),
                email: "client@example.com".into(),
            }],
        };
        for yaml in [
            "CLIENT@example.com".to_owned(),
            person.to_string(),
            "{name: Previous Name, email: client@example.com}".to_owned(),
            "{name: Current Name}".to_owned(),
            format!("{{id: {person}, value: Previous Name}}"),
        ] {
            let value = serde_yaml::from_str(&yaml).unwrap();
            assert_eq!(
                saved_step_fields(&question, &value).unwrap(),
                [("id".into(), person.to_string())]
            );
        }
        for yaml in [outside.to_string(), "unrelated@example.com".to_owned()] {
            let value = serde_yaml::from_str(&yaml).unwrap();
            let error = saved_step_fields(&question, &value)
                .unwrap_err()
                .to_string();
            assert!(error.contains("one matching Person on this Project"));
            assert!(!error.contains(&yaml));
        }
    }

    /// The answer round trip: save a notation's filed answers with
    /// `--save-answers`, then prefill a second notation from that file with
    /// `--answers-from` and assert the second notation's walk POSTs
    /// exactly the saved values — a notation's interpolated fields are a
    /// pure function of its filed answers, so the two notations render the
    /// same fields.
    #[tokio::test(flavor = "current_thread")]
    async fn saved_answers_prefill_a_second_notation_with_the_same_fields() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let host = Some(uri.as_str());
        let _env = CredentialsEnv::new(&uri);
        let filed = Uuid::new_v4();
        let second = Uuid::new_v4();

        // The first notation's filed answers, as the answers door returns them.
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{filed}/answers")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {
                    "id": Uuid::new_v4(),
                    "question_id": Uuid::new_v4(),
                    "state_name": "client_full_name",
                    "value": "Libra Example",
                    "source": "client",
                    "authored_by_person_id": null,
                },
                {
                    "id": Uuid::new_v4(),
                    "question_id": Uuid::new_v4(),
                    "state_name": "matter_description",
                    "value": "Estate plan for Example Co",
                    "source": "client",
                    "authored_by_person_id": null,
                }
            ])))
            .expect(1)
            .mount(&server)
            .await;

        // Save half: persist the filed answers to disk.
        let dir = tempfile::tempdir().unwrap();
        let answers_path = dir.path().join("answers.yaml");
        assert_eq!(
            notation_answers(host, filed, false, Some(&answers_path)).await,
            ExitCode::SUCCESS
        );
        let saved = crate::answers_file::load_answers_file(&answers_path).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(
            crate::answers_file::saved_scalar(&saved["client_full_name"]).unwrap(),
            "Libra Example"
        );
        assert_eq!(
            crate::answers_file::saved_scalar(&saved["matter_description"]).unwrap(),
            "Estate plan for Example Co"
        );

        // Opening the second notation: the create 303s to the walker.
        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/new"))
            .respond_with(
                ResponseTemplate::new(303)
                    .append_header("location", format!("/app/lawyer/notations/{second}/step")),
            )
            .mount(&server)
            .await;

        // The prefill walk: the first step asks one text question the
        // answers file covers; every step after that is the completed page.
        // wiremock serves the first matching mock in registration order, so
        // the one-shot question mock must be mounted before the completed
        // fallback.
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{second}/step")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "question": {
                    "code": "client_full_name",
                    "prompt": "What is the client's full name?",
                    "answer_type": "text",
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{second}/step")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/lawyer/notations/{second}/step")))
            .respond_with(ResponseTemplate::new(303))
            .expect(1)
            .mount(&server)
            .await;

        // Prefill half: open the second notation from the saved file.
        assert_eq!(
            notation_create(
                host,
                "onboarding__letter",
                "libra@example.com",
                "acme",
                Some(&answers_path),
                Some("emailed"),
                Some(&PublishedDraft {
                    source: "# Letter\n".to_string(),
                    commit_sha: "0123abcd".to_string(),
                }),
            )
            .await,
            ExitCode::SUCCESS
        );

        assert_emailed_notation_prefill(&server, second).await;
    }

    /// Serve `state` from the notation status read the fill ends with.
    async fn mount_review_state(server: &MockServer, notation_id: Uuid, state: &str) {
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{notation_id}/review")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "state": state })),
            )
            .mount(server)
            .await;
    }

    async fn assert_emailed_notation_prefill(server: &MockServer, notation_id: Uuid) {
        let requests = server.received_requests().await.unwrap();
        let create = requests
            .iter()
            .find(|request| {
                request.method == "POST" && request.url.path() == "/app/projects/acme/notations/new"
            })
            .expect("the notation was created");
        assert!(url::form_urlencoded::parse(&create.body)
            .any(|(key, value)| key == "delivery" && value == "emailed"));
        // LAW-372: the checkout's published Draft rides along, so the
        // server opens it rather than the shared template of the same code.
        let form: Vec<(String, String)> = url::form_urlencoded::parse(&create.body)
            .into_owned()
            .collect();
        assert!(form.contains(&("source".into(), "# Letter\n".into())));
        assert!(form.contains(&("commit_sha".into(), "0123abcd".into())));
        let posted: Vec<String> = requests
            .iter()
            .filter(|request| {
                request.method == "POST"
                    && request.url.path() == format!("/app/lawyer/notations/{notation_id}/step")
            })
            .map(|request| String::from_utf8(request.body.clone()).unwrap())
            .collect();
        assert_eq!(
            posted,
            vec!["value=Libra+Example&_nav_question_code=client_full_name".to_string()]
        );
    }

    /// A malformed answers file stops the prefill with a failure exit — a
    /// partial prefill would leave the notation half-answered while looking
    /// complete.
    #[tokio::test(flavor = "current_thread")]
    async fn a_malformed_answers_file_fails_the_prefill_before_answering_anything() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let uri = server.uri();
        let host = Some(uri.as_str());
        let _env = CredentialsEnv::new(&uri);
        let notation = Uuid::new_v4();

        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/new"))
            .respond_with(
                ResponseTemplate::new(303)
                    .append_header("location", format!("/app/lawyer/notations/{notation}/step")),
            )
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let malformed = dir.path().join("answers.yaml");
        std::fs::write(&malformed, "just a string, not a map\n").unwrap();

        assert_ne!(
            notation_create(
                host,
                "onboarding__letter",
                "libra@example.com",
                "acme",
                Some(&malformed),
                None,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
        // Nothing was answered: the file failed before the walk began.
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// LAW-465: a fill whose answers are all filed resumes the notation's
    /// workflow, then reads the state back. A notation still at BEGIN
    /// afterwards fails the fill by saying so.
    #[tokio::test(flavor = "current_thread")]
    async fn fill_of_a_completed_questionnaire_resumes_and_reports_the_state() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        for (state, succeeds) in [("lawyer_review", true), ("BEGIN", false)] {
            let server = MockServer::start().await;
            let uri = server.uri();
            let _env = CredentialsEnv::new(&uri);
            let notation = Uuid::new_v4();
            Mock::given(method("GET"))
                .and(path(format!("/app/lawyer/notations/{notation}/step")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "complete": true,
                    "question": null
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(format!("/app/lawyer/notations/{notation}/step")))
                .respond_with(ResponseTemplate::new(303))
                .expect(1)
                .mount(&server)
                .await;
            mount_review_state(&server, notation, state).await;
            let dir = tempfile::tempdir().unwrap();
            let answers = dir.path().join("answers.yaml");
            std::fs::write(&answers, "{}\n").unwrap();
            let outcome = super::notation_prefill(Some(uri.as_str()), notation, &answers).await;
            if succeeds {
                outcome.unwrap();
            } else {
                let error = outcome.unwrap_err().to_string();
                assert!(error.contains("still at BEGIN"), "{error}");
            }
            let requests = server.received_requests().await.unwrap();
            let resume = requests
                .iter()
                .find(|request| request.method == "POST")
                .expect("the fill resumed the completed questionnaire");
            assert_eq!(resume.body, b"_nav_action=resume");
        }
    }

    /// A prefill refuses a question the answers file does not answer, and a
    /// question the server keeps asking after its saved answer was posted.
    #[tokio::test(flavor = "current_thread")]
    async fn prefill_refuses_an_unanswered_or_unaccepted_question() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        for (answers, expected) in [
            (
                "other__question: kept\n",
                "has no answer for question `client__label`",
            ),
            (
                "client__label: Sample Client\n",
                "did not accept the saved answer for `client__label`",
            ),
        ] {
            let server = MockServer::start().await;
            let uri = server.uri();
            let _env = CredentialsEnv::new(&uri);
            let notation = Uuid::new_v4();
            Mock::given(method("GET"))
                .and(path(format!("/app/lawyer/notations/{notation}/step")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "complete": false,
                    "question": {
                        "code": "client__label",
                        "prompt": "What should the client be called?",
                        "answer_type": "string"
                    }
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(format!("/app/lawyer/notations/{notation}/step")))
                .respond_with(ResponseTemplate::new(303))
                .mount(&server)
                .await;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("answers.yaml");
            std::fs::write(&file, answers).unwrap();
            let error = super::notation_prefill(Some(uri.as_str()), notation, &file)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn step_json_deserializes_picker_candidates() {
        let mexico = Uuid::now_v7();
        let france = Uuid::now_v7();
        let step: StepResponse = serde_json::from_value(serde_json::json!({
            "question": {
                "code": "country__of_birth",
                "prompt": "Where were you born?",
                "answer_type": "country",
                "choices": [],
                "candidates": [
                    {"id": mexico, "name": "Mexico"},
                    {"id": france, "name": "France"}
                ]
            }
        }))
        .unwrap();
        let question = step.question.unwrap();
        assert_eq!(question.candidates.len(), 2);
        assert_eq!(question.candidates[0].id, mexico);
    }

    #[test]
    fn picker_selection_accepts_list_number_or_id() {
        let mexico = Uuid::now_v7();
        let france = Uuid::now_v7();
        let step: StepResponse = serde_json::from_value(serde_json::json!({
            "question": {
                "code": "country__of_birth",
                "prompt": "Where were you born?",
                "answer_type": "country",
                "candidates": [
                    {"id": mexico, "name": "Mexico"},
                    {"id": france, "name": "France"}
                ]
            }
        }))
        .unwrap();
        let question = step.question.unwrap();

        assert_eq!(select_candidate(&question, "2").unwrap().id, france);
        assert_eq!(
            select_candidate(&question, &mexico.to_string()).unwrap().id,
            mexico
        );
        assert!(select_candidate(&question, "3").is_err());
        assert!(select_candidate(&question, "France").is_err());
        let unanswered = picker_selection_fields(&question, "  ").unwrap_err();
        assert!(unanswered.to_string().contains("needs a picker selection"));
    }

    #[test]
    fn picker_selection_posts_the_selected_id_field() {
        let picked = Uuid::now_v7();
        let step: StepResponse = serde_json::from_value(serde_json::json!({
            "question": {
                "code": "entity__company",
                "prompt": "Which entity?",
                "answer_type": "entity",
                "candidates": [
                    {"id": picked, "name": "Bright Star Ventures LLC"}
                ]
            }
        }))
        .unwrap();
        let question = step.question.unwrap();

        assert_eq!(
            picker_selection_fields(&question, "1").unwrap(),
            vec![("id".to_string(), picked.to_string())]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn remote_commands_call_lawyer_routes() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let host = Some(server_uri.as_str());
        let ids = LawyerRouteIds {
            notation: Uuid::now_v7(),
            project: Uuid::now_v7(),
        };
        mount_project_routes(&server, ids).await;
        mount_notation_routes(&server, ids).await;
        mount_notation_read_routes(&server, ids).await;

        exercise_project_commands(host).await;
        exercise_notation_commands(host, &server_uri, ids).await;
    }

    /// The council's "no opaque 500" rule lives in `server_error`: when a
    /// route answers with the `{error, reason}` shape, both halves reach the
    /// terminal, because the reason is the part that tells someone what to do
    /// next.
    #[test]
    fn a_json_error_body_renders_the_error_and_its_reason() {
        assert_eq!(
            server_error(
                reqwest::StatusCode::CONFLICT,
                r#"{"error":"already approved","reason":"the notation left review"}"#,
            ),
            "409 Conflict: already approved — the notation left review"
        );
    }

    #[test]
    fn adoption_refusal_includes_the_failed_check() {
        assert_eq!(
            server_error(
                reqwest::StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"error":"envelope_adoption","message":"The Project's client DRI is not an envelope signer"}"#,
            ),
            "422 Unprocessable Entity: envelope_adoption — The Project's client DRI is not an envelope signer"
        );
    }

    /// Either field alone still beats printing the raw body.
    #[test]
    fn a_json_error_body_carrying_one_field_renders_that_field() {
        assert_eq!(
            server_error(
                reqwest::StatusCode::FORBIDDEN,
                r#"{"reason":"you do not participate on this matter"}"#,
            ),
            "403 Forbidden: you do not participate on this matter"
        );
        assert_eq!(
            server_error(
                reqwest::StatusCode::BAD_REQUEST,
                r#"{"error":"unknown step"}"#
            ),
            "400 Bad Request: unknown step"
        );
    }

    /// A body that parses as JSON but carries neither field is not a
    /// recognized error shape, so it takes the plain-text path rather than
    /// silently reporting the status with no detail at all.
    #[test]
    fn a_json_body_with_neither_field_falls_back_to_the_body_text() {
        assert_eq!(
            server_error(reqwest::StatusCode::NOT_FOUND, r#"{"detail":"nope"}"#),
            r#"404 Not Found: {"detail":"nope"}"#
        );
    }

    /// An HTML error page must not reach the terminal whole — a proxy 502
    /// answers with a document, not a sentence.
    #[test]
    fn a_non_json_error_body_is_reduced_to_its_first_real_line() {
        assert_eq!(
            server_error(
                reqwest::StatusCode::BAD_GATEWAY,
                "\n\n  <html><head><title>502 Bad Gateway</title></head>\n<body>more markup</body>\n",
            ),
            "502 Bad Gateway: <html><head><title>502 Bad Gateway</title></head>"
        );
    }

    /// LAW-157: a request the CLI abandons is named as a timeout with its
    /// limit, since reqwest's own message does not say so.
    #[tokio::test]
    async fn an_abandoned_integrity_request_is_named_as_a_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(2)))
            .mount(&server)
            .await;
        let limit = std::time::Duration::from_millis(50);
        let error = reqwest::Client::new()
            .get(server.uri())
            .timeout(limit)
            .send()
            .await
            .unwrap_err();
        assert!(error.is_timeout());

        let failure = integrity_failure(Err(&error), limit);

        assert!(failure.contains("timed out after 0s"), "{failure}");
    }

    #[test]
    fn a_gateway_html_body_is_not_echoed_in_an_integrity_failure() {
        let limit = std::time::Duration::from_secs(100);
        for status in [
            reqwest::StatusCode::BAD_GATEWAY,
            reqwest::StatusCode::GATEWAY_TIMEOUT,
        ] {
            let failure = integrity_failure(Ok((status, "<html><head><title>x</title>")), limit);
            assert!(failure.starts_with(&status.to_string()), "{failure}");
            assert!(failure.contains("timed out"), "{failure}");
            assert!(!failure.contains('<'), "{failure}");
        }
        assert_eq!(
            integrity_failure(
                Ok((reqwest::StatusCode::BAD_GATEWAY, "upstream connect error")),
                limit
            ),
            "502 Bad Gateway: upstream connect error"
        );
        assert_eq!(
            integrity_failure(Ok((reqwest::StatusCode::NOT_FOUND, "not found")), limit),
            "404 Not Found: not found"
        );
    }

    #[test]
    fn trimmed_body_drops_markup_and_collapses_whitespace() {
        assert_eq!(
            trimmed_body(
                "<html><head><title>502 Bad Gateway</title></head>\n<body>\n  upstream  down\n</body></html>"
            ),
            "502 Bad Gateway upstream down"
        );
        assert_eq!(trimmed_body("  \n"), "(empty response)");
        assert_eq!(trimmed_body(&"x".repeat(500)).len(), 200);
    }

    async fn lookup(server: &MockServer) -> anyhow::Result<String> {
        fetch_project_list_with(
            &reqwest::Client::new(),
            &server.uri(),
            "t",
            3,
            std::time::Duration::ZERO,
        )
        .await
    }

    #[tokio::test]
    async fn project_lookup_retries_502_and_503_then_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(502).set_body_string("<html><head>"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;
        assert_eq!(lookup(&server).await.expect("third try succeeds"), "[]");
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn project_lookup_gives_up_at_the_cap_with_status_and_trimmed_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(502)
                    .set_body_string("<html><body><h1>502 Bad Gateway</h1></body></html>"),
            )
            .mount(&server)
            .await;
        let error = format!("{:#}", lookup(&server).await.unwrap_err());
        assert!(
            error.contains("502 Bad Gateway: 502 Bad Gateway"),
            "{error}"
        );
        assert!(error.contains("attempt 3 of 3"), "{error}");
        assert!(!error.contains('<'), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn project_lookup_does_not_retry_401_or_404() {
        for status in [401u16, 404] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
            let error = lookup(&server).await.unwrap_err();
            if status == 401 {
                assert!(error.downcast_ref::<UploadSessionExpired>().is_some());
            } else {
                assert!(format!("{error:#}").contains("serves no Navigator workspace"));
            }
            let lookups = server.received_requests().await.unwrap();
            assert_eq!(
                lookups
                    .iter()
                    .filter(|request| request.url.path() == "/app/api/projects")
                    .count(),
                1
            );
        }
    }

    /// A Brand host's 404 names the canonical host its deployment reports
    /// instead of printing its HTML 404 page.
    #[tokio::test]
    async fn a_brand_hosts_404_names_the_canonical_host() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(404).set_body_string("<html><h1>Not found</h1></html>"),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/version"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"canonical_host": "www.firm.example.test"})),
            )
            .mount(&server)
            .await;
        let error = format!("{:#}", lookup(&server).await.unwrap_err());
        assert!(
            error.contains("pass --host www.firm.example.test"),
            "{error}"
        );
        assert!(!error.contains("Not found"), "{error}");
    }

    #[tokio::test]
    async fn people_lookup_retries_a_gateway_failure_before_resolving_the_person() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "client@example.com"))
            .respond_with(ResponseTemplate::new(502))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "client@example.com"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "id": Uuid::now_v7(),
                    "email": "client@example.com",
                    "name": "Client Example",
                    "role": "client"
                }])),
            )
            .mount(&server)
            .await;

        let person = find_visible_person(
            &reqwest::Client::new(),
            &server.uri(),
            "test-token",
            "client@example.com",
        )
        .await
        .expect("the retry succeeds")
        .expect("the matching Person is returned");

        assert_eq!(person.email, "client@example.com");
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[test]
    fn project_lookup_retries_only_gateway_statuses() {
        assert!(super::retryable_lookup_status(
            reqwest::StatusCode::BAD_GATEWAY
        ));
        assert!(super::retryable_lookup_status(
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        ));
        assert!(super::retryable_lookup_status(
            reqwest::StatusCode::GATEWAY_TIMEOUT
        ));
        assert!(!super::retryable_lookup_status(
            reqwest::StatusCode::UNAUTHORIZED
        ));
        assert!(!super::retryable_lookup_status(
            reqwest::StatusCode::NOT_FOUND
        ));
    }

    #[test]
    fn first_line_skips_leading_blank_lines_and_trims() {
        assert_eq!(
            first_line("\n\n   the real line  \nsecond\n"),
            "the real line"
        );
    }

    /// A body with nothing printable in it is named rather than rendered as
    /// an empty string, so the error does not read as a blank.
    #[test]
    fn an_empty_body_is_named() {
        assert_eq!(first_line(""), "(empty response)");
        assert_eq!(first_line("\n   \n\t\n"), "(empty response)");
    }

    /// The 200-character cap is what stops a whole minified page from
    /// scrolling the terminal, and it counts characters rather than bytes so
    /// a multi-byte body cannot be cut mid-character.
    #[test]
    fn a_long_first_line_is_capped_at_two_hundred_characters() {
        assert_eq!(first_line(&"x".repeat(500)).chars().count(), 200);

        let wide = first_line(&"é".repeat(500));
        assert_eq!(wide.chars().count(), 200);
        assert_eq!(wide, "é".repeat(200));
    }

    #[test]
    fn a_case_only_rooted_rename_changes_the_directory_entries() {
        let dir = tempfile::tempdir().unwrap();
        let source = "Docket Filings/DKT 0004 - Notice.pdf";
        let target = "Docket Filings/DKT 0004 - NOTICE.pdf";
        let pointer = serde_json::json!({
            "kind": "pleading", "visibility": "internal",
            "current_version": {
                "version": 1, "asset_id": uuid::Uuid::max(), "created_at": "2026-01-01T00:00:00Z",
                "sha256": "a".repeat(64), "size_bytes": 15,
            },
        });
        let yaml = serde_yaml::to_string(&pointer).unwrap();
        for (relative, bytes) in [
            (format!("blobs/{source}.yaml"), yaml.as_str()),
            (format!("documents/{source}"), "synthetic bytes"),
        ] {
            let path = dir.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        super::validate_local_pointer_move(dir.path(), source, target).unwrap();
        let moved = move_local_pointer(dir.path(), source, target)
            .unwrap()
            .unwrap();
        assert_eq!(moved.pointer, format!("blobs/{target}.yaml"));
        assert_eq!(
            moved.bytes.as_deref(),
            Some(format!("documents/{target}").as_str())
        );
        for (parent, name) in [
            ("blobs/Docket Filings", "DKT 0004 - NOTICE.pdf.yaml"),
            ("documents/Docket Filings", "DKT 0004 - NOTICE.pdf"),
        ] {
            let entries: Vec<_> = std::fs::read_dir(dir.path().join(parent))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(entries, [std::ffi::OsString::from(name)]);
        }
    }

    #[test]
    fn a_local_pointer_follows_a_moved_slug_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("blobs/notes/a.pdf.yaml");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "pointer").unwrap();

        let moved = move_local_pointer(dir.path(), "notes/a.pdf", "filed/forms/a.pdf").unwrap();
        assert_eq!(
            moved.as_ref().map(|moved| moved.pointer.as_str()),
            Some("blobs/filed/forms/a.pdf.yaml")
        );
        assert_eq!(moved.and_then(|moved| moved.bytes), None);
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("blobs/filed/forms/a.pdf.yaml")).unwrap(),
            "pointer"
        );
        assert_eq!(
            move_local_pointer(dir.path(), "notes/a.pdf", "x/a.pdf").unwrap(),
            None,
            "no pointer for the previous slug is not an error"
        );

        std::fs::create_dir_all(dir.path().join("documents/pre-filed/forms")).unwrap();

        std::fs::create_dir_all(dir.path().join("blobs/pre-filed/forms")).unwrap();
        std::fs::write(dir.path().join("blobs/pre-filed/forms/a.pdf.yaml"), "other").unwrap();
        assert!(
            move_local_pointer(dir.path(), "filed/forms/a.pdf", "pre-filed/forms/a.pdf").is_err()
        );
        assert!(dir.path().join("blobs/filed/forms/a.pdf.yaml").exists());
    }

    #[test]
    fn a_legacy_bare_slug_pointer_is_found_by_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs")).unwrap();
        std::fs::write(dir.path().join("blobs/summons.pdf.yaml"), "pointer").unwrap();
        let moved = move_local_pointer(dir.path(), "summons", "filed/summons.pdf").unwrap();
        assert_eq!(
            moved.as_ref().map(|moved| moved.pointer.as_str()),
            Some("blobs/filed/summons.pdf.yaml")
        );
    }

    #[test]
    fn a_local_pointer_and_its_bytes_move_together() {
        let dir = tempfile::tempdir().unwrap();
        let old_pointer = dir.path().join("blobs/notes/a.pdf.yaml");
        let old_bytes = dir.path().join("documents/notes/a.pdf");
        std::fs::create_dir_all(old_pointer.parent().unwrap()).unwrap();
        std::fs::create_dir_all(old_bytes.parent().unwrap()).unwrap();
        std::fs::write(&old_pointer, "pointer").unwrap();
        std::fs::write(&old_bytes, "pdf-bytes").unwrap();

        let moved = move_local_pointer(dir.path(), "notes/a.pdf", "filed/forms/a.pdf").unwrap();
        let moved = moved.expect("the pointer and bytes both move");
        assert_eq!(moved.pointer, "blobs/filed/forms/a.pdf.yaml");
        assert_eq!(moved.bytes.as_deref(), Some("documents/filed/forms/a.pdf"));
        assert!(!old_pointer.exists());
        assert!(!old_bytes.exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("blobs/filed/forms/a.pdf.yaml")).unwrap(),
            "pointer"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("documents/filed/forms/a.pdf")).unwrap(),
            "pdf-bytes"
        );
    }

    #[test]
    fn a_move_refuses_target_bytes_and_leaves_the_source_pair() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("documents/filed/forms")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/filed/forms")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "pdf-bytes").unwrap();
        std::fs::write(dir.path().join("documents/filed/forms/a.pdf"), "other").unwrap();

        assert!(move_local_pointer(dir.path(), "notes/a.pdf", "filed/forms/a.pdf").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("blobs/notes/a.pdf.yaml")).unwrap(),
            "pointer"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("documents/notes/a.pdf")).unwrap(),
            "pdf-bytes"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("documents/filed/forms/a.pdf")).unwrap(),
            "other"
        );
        assert!(!dir.path().join("blobs/filed/forms/a.pdf.yaml").exists());
    }

    #[test]
    fn a_move_refuses_an_occupied_pointer_and_leaves_source_bytes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("documents/filed/forms")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/filed/forms")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "pdf-bytes").unwrap();
        std::fs::write(dir.path().join("blobs/filed/forms/a.pdf.yaml"), "other").unwrap();

        assert!(move_local_pointer(dir.path(), "notes/a.pdf", "filed/forms/a.pdf").is_err());
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("documents/notes/a.pdf")).unwrap(),
            "pdf-bytes"
        );
    }

    #[tokio::test]
    async fn reslug_checks_local_collisions_before_changing_the_live_identity() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("documents/filed/forms")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/filed/forms")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "bytes").unwrap();
        std::fs::write(dir.path().join("documents/filed/forms/a.pdf"), "collision").unwrap();
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}"
            )))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": true
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
            })))
            .expect(2)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        std::fs::remove_file(dir.path().join("documents/filed/forms/a.pdf")).unwrap();
        std::fs::write(
            dir.path().join("blobs/filed/forms/a.pdf.yaml"),
            "pointer collision",
        )
        .unwrap();
        let error = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        assert_eq!(
            std::fs::read(dir.path().join("documents/notes/a.pdf")).unwrap(),
            b"bytes"
        );
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
    }

    #[tokio::test]
    async fn put_pages_sends_the_manifest_block_and_reports_the_stored_count() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let manifest = crate::projects::manifest::parse(
            "pages:\n  - slug: timeline\n    kind: docket_deadline_board\n    title: Timeline\n    \
             lenses:\n      lawyer: [deadline_board, boundary_note, provenance_statement]\n",
        )
        .unwrap();
        let body = serde_json::json!({ "pages": [{
            "slug": "timeline",
            "kind": "docket_deadline_board",
            "title": "Timeline",
            "lenses": { "lawyer": ["deadline_board", "boundary_note", "provenance_statement"] }
        }]});
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project_id}/pages")))
            .and(body_json(body.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        assert_eq!(client.put_pages(&manifest.pages).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn put_matter_sends_the_manifest_block_or_null_to_clear() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let matter = word::matter::Matter {
            case_number: "00CV000000".into(),
            ..word::matter::Matter::default()
        };
        let sent = serde_json::json!({ "matter": serde_json::to_value(&matter).unwrap() });
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project_id}/matter")))
            .and(body_json(sent.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent))
            .expect(1)
            .mount(&server)
            .await;
        let cleared = serde_json::json!({ "matter": null });
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project_id}/matter")))
            .and(body_json(cleared.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(cleared))
            .expect(1)
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        assert!(client.put_matter(Some(&matter)).await.unwrap());
        assert!(!client.put_matter(None).await.unwrap());
    }

    #[tokio::test]
    async fn a_refused_pages_set_names_the_server_finding() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project_id}/pages")))
            .respond_with(ResponseTemplate::new(400).set_body_string("D003: missing boundary_note"))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = client.put_pages(&[]).await.unwrap_err();
        assert!(error.to_string().contains("D003"), "{error:#}");
    }

    #[tokio::test]
    async fn a_refused_live_reslug_leaves_the_local_pair_in_place() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "bytes").unwrap();
        let endpoint = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        Mock::given(method("PATCH"))
            .and(path(endpoint.clone()))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": true
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
            })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(endpoint))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": false
            })))
            .respond_with(ResponseTemplate::new(409).set_body_string("slug taken"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": asset_id, "byte_size": 5, "sha256_hex": "a", "filename": "a.pdf",
                 "kind": "memo", "visibility": "internal", "slug": "notes/a.pdf",
                 "inserted_at": "2026-10-01T00:00:00Z"}
            ])))
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        assert!(
            reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
                .await
                .is_err()
        );

        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
        assert_eq!(
            std::fs::read(dir.path().join("documents/notes/a.pdf")).unwrap(),
            b"bytes"
        );
        assert!(!dir.path().join("documents/filed/forms/a.pdf").exists());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn reslug_moves_a_document_and_pointer_into_the_targets_folder() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let previous_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let previous = "Drafts/note.pdf";
        let target = "Filed Records/archive/note.pdf";
        let bytes = b"synthetic document bytes";
        let pointer = serde_json::json!({
            "kind": "memo", "visibility": "internal", "folder": "Drafts",
            "previous_version": previous_id,
            "current_version": {
                "version": 2, "asset_id": asset_id, "created_at": "2026-01-01T00:00:00Z",
                "sha256": model::documents::sha256_hex(bytes), "size_bytes": bytes.len(),
            },
        });
        std::fs::create_dir_all(root.join("documents/Drafts")).unwrap();
        std::fs::create_dir_all(root.join("blobs/Drafts")).unwrap();
        let old_pointer = root.join(format!("blobs/{previous}.yaml"));
        let old_bytes = root.join(format!("documents/{previous}"));
        std::fs::write(&old_pointer, serde_yaml::to_string(&pointer).unwrap()).unwrap();
        std::fs::write(&old_bytes, bytes).unwrap();

        std::fs::write(root.join(".gitignore"), "/documents/\n").unwrap();
        for args in [
            &["init", "--quiet"][..],
            &["add", "blobs", ".gitignore"],
            &["commit", "--quiet", "-m", "add synthetic pointer"],
        ] {
            assert!(std::process::Command::new("git")
                .current_dir(root)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.test"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let documents = format!("/app/api/projects/{project_id}/documents");
        let endpoint = format!("{documents}/{previous_id}");
        for dry_run in [true, false] {
            Mock::given(method("PATCH"))
                .and(path(endpoint.clone()))
                .and(body_json(serde_json::json!({
                    "slug": target, "reslug": true, "dry_run": dry_run,
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "slug": target, "previous_slug": previous, "dry_run": dry_run,
                })))
                .expect(if dry_run { 3 } else { 1 })
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .and(query_param("slug", target))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "memo",
                "revisions": [{
                    "version": 2, "asset_id": asset_id, "filename": "note.pdf", "operative": true,
                    "created_at": "2026-01-01T00:00:00Z", "size_bytes": bytes.len(),
                    "sha256": model::documents::sha256_hex(bytes),
                }],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let folder_patch = || {
            Mock::given(method("PATCH"))
                .and(path(format!("{documents}/{asset_id}")))
                .and(body_json(serde_json::json!({"folder": "Filed Records"})))
        };
        folder_patch()
            .respond_with(ResponseTemplate::new(503).set_body_string("folder unavailable"))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let new_bytes = root.join(format!("documents/{target}"));
        std::fs::create_dir_all(new_bytes.parent().unwrap()).unwrap();
        std::fs::write(&new_bytes, b"occupied").unwrap();
        let error = reslug_with_local(&client, previous_id, target, root, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert!(old_pointer.is_file() && old_bytes.is_file());
        assert_eq!(std::fs::read(&new_bytes).unwrap(), b"occupied");
        std::fs::remove_file(&new_bytes).unwrap();

        reslug_with_local(&client, previous_id, target, root, true)
            .await
            .unwrap();
        assert!(old_pointer.is_file() && old_bytes.is_file());

        let error = reslug_with_local(&client, previous_id, target, root, false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("run navigator project sync"),
            "{error:#}"
        );

        folder_patch()
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let live = |id, inserted_at| {
            serde_json::json!({
                "id": id, "kind": "memo", "visibility": "internal", "folder": "Drafts",
                "slug": target, "filename": "note.pdf", "inserted_at": inserted_at,
                "byte_size": bytes.len(), "sha256_hex": model::documents::sha256_hex(bytes),
            })
        };
        Mock::given(method("GET"))
            .and(path(documents))
            .respond_with(ResponseTemplate::new(200).set_body_json([
                live(asset_id, "2026-01-01T00:00:00Z"),
                live(previous_id, "2025-12-31T00:00:00Z"),
            ]))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/service")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        crate::document_sync::reconcile_project(
            root,
            &client,
            crate::document_sync::SyncMode {
                dry_run: false,
                approval: crate::document_reconcile::Approval::Yes,
                yes_delete: false,
                scope: crate::document_sync::DocumentScope::all(),
                pull: false,
                force_open: false,
            },
        )
        .await
        .unwrap();

        let moved = crate::document_sync::read_pointer(&root.join(format!("blobs/{target}.yaml")))
            .unwrap()
            .unwrap();
        assert_eq!(moved.matter_folder().as_str(), "Filed Records");
        let mut expected = pointer;
        expected["folder"] = serde_json::json!("Filed Records");
        assert_eq!(serde_json::to_value(&moved).unwrap(), expected);
        assert_eq!(std::fs::read(new_bytes).unwrap(), bytes);
        assert!(!old_pointer.exists() && !old_bytes.exists());
        assert!(!root.join("documents/Drafts/Filed Records").exists());
    }

    #[tokio::test]
    async fn a_live_reslug_leaves_a_signed_pointer_move_in_the_checkout() {
        use crate::projects::lifecycle::{git, git_text};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = tempfile::tempdir().unwrap();
        let key = key.path().join("test-signing-key");
        assert!(std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status()
            .unwrap()
            .success());
        git_text(root, &["init", "-q", "-b", "main"]).unwrap();
        for (setting, value) in [
            ("user.name", "Synthetic Author"),
            ("user.email", "synthetic@example.com"),
            ("gpg.format", "ssh"),
            ("user.signingkey", key.to_str().unwrap()),
            ("commit.gpgsign", "false"),
        ] {
            git_text(root, &["config", setting, value]).unwrap();
        }
        let server = MockServer::start().await;
        let project = Uuid::from_u128(1);
        let asset = Uuid::from_u128(2);
        std::fs::create_dir(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/old.pdf.yaml"), format!(
            "kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {asset}\n  created_at: '2026-12-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 18\n",
            "a".repeat(64)
        )).unwrap();
        git_text(root, &["add", "blobs"]).unwrap();
        git_text(root, &["commit", "-m", "File synthetic Pointer"]).unwrap();
        for dry_run in [true, false] {
            Mock::given(method("PATCH"))
                .and(path(format!(
                    "/app/api/projects/{project}/documents/{asset}"
                )))
                .and(body_json(
                    serde_json::json!({"slug": "new.pdf", "reslug": true, "dry_run": dry_run}),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "previous_slug": "old.pdf", "slug": "new.pdf",
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        let client = DocumentClient::for_check_tests(server.uri(), project);
        super::reslug_with_local(&client, asset, "new.pdf", root, false)
            .await
            .unwrap();
        crate::projects::push::commit_document_edit(root, "Move Project document Pointer").unwrap();
        let pointer = git_text(root, &["show", "HEAD:blobs/new.pdf.yaml"]).unwrap();
        assert_eq!(
            model::document_pointers::DocumentPointer::from_yaml(&pointer)
                .unwrap()
                .current_version
                .asset_id,
            asset
        );
        assert!(!git(root, &["cat-file", "-e", "HEAD:blobs/old.pdf.yaml"])
            .unwrap()
            .status
            .success());
    }

    #[tokio::test]
    async fn an_interrupted_reslug_response_is_resolved_from_the_live_inventory() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "bytes").unwrap();
        let endpoint = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        Mock::given(method("PATCH"))
            .and(path(endpoint.clone()))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": true
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
            })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(endpoint))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": false
            })))
            .respond_with(ResponseTemplate::new(503).set_body_string("response lost"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": asset_id, "byte_size": 5, "sha256_hex": "a", "filename": "a.pdf",
                 "kind": "memo", "visibility": "internal", "slug": "filed/forms/a.pdf",
                 "inserted_at": "2026-10-01T00:00:00Z"}
            ])))
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let response = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap();

        assert_eq!(response["recovered_after_interruption"], true);
        assert!(!dir.path().join("blobs/notes/a.pdf.yaml").exists());
        assert_eq!(
            std::fs::read(dir.path().join("documents/filed/forms/a.pdf")).unwrap(),
            b"bytes"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_local_move_failure_compensates_the_live_identity() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "bytes").unwrap();
        let blocker = dir.path().join("documents/filed");
        let arriving_blocker = blocker.clone();
        let endpoint = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        Mock::given(method("PATCH"))
            .and(path(endpoint.clone()))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": true
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(endpoint.clone()))
            .and(body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": false
            })))
            .respond_with(move |_: &wiremock::Request| {
                // The obstruction arrives after local preflight, as the live move succeeds.
                std::fs::write(&arriving_blocker, "blocks target directory").unwrap();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": false
                }))
            })
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(endpoint))
            .and(body_json(serde_json::json!({
                "slug": "notes/a.pdf", "reslug": true, "dry_run": false
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "notes/a.pdf", "previous_slug": "filed/forms/a.pdf", "dry_run": false
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap_err();

        assert!(
            format!("{error:#}").contains("live identity was restored"),
            "{error:#}"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
        assert_eq!(
            std::fs::read(dir.path().join("documents/notes/a.pdf")).unwrap(),
            b"bytes"
        );
        assert_eq!(std::fs::read(blocker).unwrap(), b"blocks target directory");
        assert!(!dir.path().join("blobs/filed/forms/a.pdf.yaml").exists());
    }

    /// A live move that answers a different pair than the preview leaves the
    /// checkout alone, and a local failure whose live restore is refused
    /// names both failures.
    #[tokio::test]
    async fn a_reslug_that_changed_underneath_or_cannot_be_restored_is_named() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/notes")).unwrap();
        std::fs::write(dir.path().join("blobs/notes/a.pdf.yaml"), "pointer").unwrap();
        std::fs::write(dir.path().join("documents/notes/a.pdf"), "bytes").unwrap();
        let endpoint = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        let wants = |dry_run: bool| {
            Mock::given(method("PATCH"))
                .and(path(endpoint.clone()))
                .and(body_json(serde_json::json!({
                    "slug": "filed/forms/a.pdf", "reslug": true, "dry_run": dry_run
                })))
        };
        wants(true)
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
            })))
            .mount(&server)
            .await;
        let elsewhere = wants(false)
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "filed/forms/a.pdf", "previous_slug": "drafts/a.pdf", "dry_run": false
            })))
            .mount_as_scoped(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("changed concurrently"),
            "{error:#}"
        );
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
        drop(elsewhere);

        let blocker = dir.path().join("documents/filed");
        wants(false)
            .respond_with(move |_: &wiremock::Request| {
                std::fs::write(&blocker, "blocks target directory").unwrap();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "slug": "filed/forms/a.pdf", "previous_slug": "notes/a.pdf", "dry_run": false
                }))
            })
            .mount(&server)
            .await;
        let error = reslug_with_local(&client, asset_id, "filed/forms/a.pdf", dir.path(), false)
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("could not be restored"), "{error}");
        assert!(dir.path().join("blobs/notes/a.pdf.yaml").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retention_commands_print_the_site_answer_for_the_named_project() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _env = CredentialsEnv::new(&base);
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": asset_id, "byte_size": 5, "sha256_hex": "a", "filename": "note.txt",
                 "kind": "memo", "visibility": "internal", "slug": "notes/note.txt",
                 "inserted_at": "2026-10-01T00:00:00Z"}
            ])))
            .mount(&server)
            .await;
        let door =
            |verb: &str| format!("/app/api/projects/{project_id}/documents/{asset_id}/{verb}");
        for (verb, answer) in [
            (
                "delete",
                serde_json::json!({"slug": "notes/note.txt", "changed": true}),
            ),
            (
                "restore",
                serde_json::json!({"restored": 1, "changed": true}),
            ),
            ("hold", serde_json::json!({"held": true})),
            (
                "storage",
                serde_json::json!({"repaired": false, "dry_run": true}),
            ),
        ] {
            Mock::given(method("POST"))
                .and(path(door(verb)))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&server)
                .await;
        }
        // A legacy kind on the answer is warned about, not refused.
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "notes/note.txt", "kind": "legacy_kind", "visibility": "internal"
            })))
            .mount(&server)
            .await;
        let host = Some(base.as_str());
        assert_eq!(
            super::document_slug(host, "acme", asset_id, "notes/note.txt", None, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_kind(host, "acme", asset_id, "memo", true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_visibility(host, "acme", asset_id, "internal").await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_retire(host, "acme", asset_id, true, false, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_retire(host, "acme", asset_id, false, true, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_restore(host, "acme", asset_id).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_hold(host, "acme", asset_id, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_repair(host, "acme", asset_id, true).await,
            ExitCode::SUCCESS
        );
        // An asset the matter does not hold is refused before any write.
        assert_eq!(
            super::document_retire(host, "acme", Uuid::now_v7(), false, true, true).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn retirement_requires_confirmation_and_sends_a_manual_delete() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let previous_id = Uuid::now_v7();
        let rows = serde_json::json!([
            {"id": asset_id, "byte_size": 5, "sha256_hex": "a", "filename": "note.txt",
             "kind": "memo", "visibility": "internal", "slug": "notes/note.txt",
             "inserted_at": "2026-10-01T00:00:00Z"},
            {"id": previous_id, "byte_size": 4, "sha256_hex": "b", "filename": "note.txt",
             "kind": "memo", "visibility": "internal", "slug": "notes/note.txt",
             "inserted_at": "2026-09-30T00:00:00Z"}
        ]);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}/delete"
            )))
            .and(body_json(serde_json::json!({ "manual": true })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "notes/note.txt", "revisions": 2, "changed": true
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let preview = retire_document(&client, asset_id, true, false, None)
            .await
            .unwrap();
        assert_eq!(preview["slug"], "notes/note.txt");
        assert_eq!(preview["revisions"], 2);
        assert!(retire_document(&client, asset_id, false, false, None)
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);

        let retired = retire_document(&client, asset_id, false, true, None)
            .await
            .unwrap();
        assert_eq!(retired["changed"], true);
        let requests = server.received_requests().await.unwrap();
        let deletion = requests
            .iter()
            .find(|request| request.method == "POST")
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&deletion.body).unwrap(),
            serde_json::json!({ "manual": true })
        );
    }

    // ---- LAW-102: `document upload` files a revision of the chain whose
    // sibling pointer sits beside `--file`, never a stray new chain. ----

    const SIBLING_POINTER: &str = "kind: unclassified\n\
        visibility: internal\n\
        current_version:\n  version: 1\n  asset_id: 0190a0a0-0000-7000-8000-000000000001\n  \
        created_at: '2026-09-05T12:00:00Z'\n  \
        sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
        size_bytes: 5\n";

    /// What one `document upload` did against a mock server: its exit code,
    /// the `slug` of every document POST (`None` when the body had none), and
    /// the checkout so a test can read the pointers it left.
    struct UploadProbe {
        exit: ExitCode,
        posted_slugs: Vec<Option<String>>,
        dir: tempfile::TempDir,
    }

    /// Lay `files` (path, contents) into a checkout for project `acme`, then
    /// upload `file` with `root` (relative to the checkout) as the working
    /// directory the command ran from.
    async fn probe_upload(
        files: &[(&str, &str)],
        root: &str,
        file: &str,
        slug: Option<&str>,
    ) -> UploadProbe {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "unclassified",
                "visibility": "internal",
                "current_version": {
                    "version": 2,
                    "asset_id": Uuid::now_v7(),
                    "created_at": "2026-09-06T12:00:00Z",
                    "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
                    "size_bytes": 5
                },
                "previous_version": "0190a0a0-0000-7000-8000-000000000001"
            })))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.com\n  name: acme\n",
        )
        .unwrap();
        for (relative, contents) in files {
            let target = dir.path().join(relative);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, contents).unwrap();
        }
        // `ABS:` names a path below the checkout as an absolute `--file`.
        let file = dir.path().join(file.strip_prefix("ABS:").unwrap());
        let exit = document_upload_from(
            &dir.path().join(root),
            Some(server_uri.as_str()),
            "acme",
            &file,
            "unclassified",
            None,
            None,
            Some("text/markdown"),
            slug,
            None,
            &DocumentExecution::default(),
            None,
            false,
        )
        .await;
        let posted_slugs = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| {
                serde_json::from_slice::<serde_json::Value>(&request.body).unwrap()["slug"]
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        UploadProbe {
            exit,
            posted_slugs,
            dir,
        }
    }

    async fn batch_probe(
        statuses: Vec<u16>,
        expired: bool,
        login_ok: bool,
    ) -> (ExitCode, usize, Vec<String>, bool) {
        batch_probe_files(
            statuses,
            expired,
            login_ok,
            &[("a.pdf", "a"), ("b.pdf", "a"), ("c.PNG", "c")],
            "documents/exhibits",
        )
        .await
    }

    #[allow(clippy::too_many_lines)]
    async fn batch_probe_files(
        statuses: Vec<u16>,
        expired: bool,
        login_ok: bool,
        files: &[(&str, &str)],
        directory: &str,
    ) -> (ExitCode, usize, Vec<String>, bool) {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _env = CredentialsEnv::new(&base);
        if expired {
            let path = credentials::default_credentials_path();
            let mut creds = credentials::load(&path).unwrap();
            creds.hosts.get_mut(&base).unwrap().expires_at = 0;
            credentials::save(&path, &creds).unwrap();
        }
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let index = count.fetch_add(1, Ordering::SeqCst);
                if expired || (index > 0 && statuses.get(index - 1) == Some(&401)) {
                    assert_eq!(request.headers.get("authorization").unwrap(), "Bearer renewed-token");
                }
                let status = statuses.get(index).copied().unwrap_or(201);
                if status == 202 { return ResponseTemplate::new(201).set_body_string("invalid pointer"); }
                ResponseTemplate::new(status).set_body_json(serde_json::json!({
                    "kind": "exhibit", "visibility": "internal",
                    "current_version": {"version": 1, "asset_id": Uuid::now_v7(),
                        "created_at": "2026-09-06T12:00:00Z",
                        "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
                        "size_bytes": 1}
                }))
            }).mount(&server).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.com\n  name: acme\n",
        )
        .unwrap();
        let uploads = dir.path().join(directory);
        std::fs::create_dir_all(&uploads).unwrap();
        for (name, bytes) in files {
            std::fs::write(uploads.join(name), bytes).unwrap();
        }
        let logins = Arc::new(AtomicUsize::new(0));
        let login_count = logins.clone();
        let exit = super::document_upload_directory_from(
            dir.path(),
            Some(&base),
            "acme",
            &uploads,
            "exhibit",
            Some("internal"),
            None,
            None,
            None,
            &DocumentExecution::default(),
            None,
            &move |base| {
                login_count.fetch_add(1, Ordering::SeqCst);
                async move {
                    if !login_ok {
                        return Err(anyhow::anyhow!("login cancelled"));
                    }
                    let path = credentials::default_credentials_path();
                    let mut creds = credentials::load(&path)?;
                    let credential = creds.hosts.get_mut(&base).unwrap();
                    credential.token = "renewed-token".into();
                    credential.expires_at = super::now_secs() + 3600;
                    credentials::save(&path, &creds)
                }
                .boxed()
            },
        )
        .await;
        let posted = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| {
                serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["slug"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        (
            exit,
            logins.load(Ordering::SeqCst),
            posted,
            dir.path().join("blobs/exhibits/a.pdf.yaml").exists(),
        )
    }

    #[tokio::test]
    async fn batch_upload_refuses_colliding_slugs_instead_of_filing_a_second_revision() {
        let (exit, logins, posted, _) = batch_probe_files(
            vec![],
            false,
            true,
            &[(" a.pdf", "first"), ("a.pdf", "different")],
            "incoming",
        )
        .await;
        assert_ne!(exit, ExitCode::SUCCESS);
        assert_eq!(logins, 0);
        assert_eq!(posted, ["a.pdf"]);
    }

    #[tokio::test]
    async fn batch_upload_skips_identical_bytes_and_preserves_extensions_and_pointers() {
        let (exit, logins, posted, pointer) = batch_probe(vec![], false, true).await;
        assert_eq!(exit, ExitCode::SUCCESS);
        assert_eq!(logins, 0);
        assert_eq!(posted, ["exhibits/a.pdf", "exhibits/c.PNG"]);
        assert!(pointer);
    }

    #[tokio::test]
    async fn batch_upload_does_not_resend_failed_duplicate_bytes_or_reauthenticate_forbidden() {
        for status in [202, 403, 500] {
            let (exit, logins, posted, pointer) = batch_probe(vec![status, 201], false, true).await;
            assert_ne!(exit, ExitCode::SUCCESS);
            assert_eq!(logins, 0);
            assert_eq!(posted, ["exhibits/a.pdf", "exhibits/c.PNG"]);
            assert!(!pointer);
        }
    }

    #[tokio::test]
    async fn batch_upload_recovers_expiry_before_or_during_batch_once() {
        for (statuses, expired, expected) in [
            (vec![], true, vec!["exhibits/a.pdf", "exhibits/c.PNG"]),
            (
                vec![201, 401, 201],
                false,
                vec!["exhibits/a.pdf", "exhibits/c.PNG", "exhibits/c.PNG"],
            ),
        ] {
            let (exit, logins, posted, pointer) = batch_probe(statuses, expired, true).await;
            assert_eq!(exit, ExitCode::SUCCESS);
            assert_eq!(logins, 1);
            assert_eq!(posted, expected);
            assert!(pointer);
        }
    }

    #[tokio::test]
    async fn batch_upload_preserves_progress_and_fails_on_unfiled_files_without_retrying_ambiguous_success(
    ) {
        for statuses in [vec![201, 500], vec![201, 202], vec![201, 401, 401]] {
            let (exit, logins, posted, pointer) = batch_probe(statuses.clone(), false, true).await;
            assert_ne!(exit, ExitCode::SUCCESS);
            assert_eq!(logins, usize::from(statuses.contains(&401)));
            assert_eq!(posted.len(), statuses.len());
            assert!(pointer);
        }
        let (exit, logins, posted, _) = batch_probe(vec![], true, false).await;
        assert_ne!(exit, ExitCode::SUCCESS);
        assert_eq!(logins, 1);
        assert!(posted.is_empty());
    }

    const DRAFTS_CHECKOUT: [(&str, &str); 2] = [
        ("documents/drafts/n.md", "draft"),
        ("blobs/drafts/n.md.yaml", SIBLING_POINTER),
    ];

    fn assert_files_a_revision_of(probe: &UploadProbe, slug: &str) {
        assert_eq!(probe.exit, ExitCode::SUCCESS);
        assert_eq!(probe.posted_slugs, vec![Some(slug.to_string())]);
    }

    fn assert_refused_before_any_upload(probe: &UploadProbe) {
        assert_ne!(probe.exit, ExitCode::SUCCESS);
        assert!(
            probe.posted_slugs.is_empty(),
            "a refused upload must not file anything, posted {:?}",
            probe.posted_slugs
        );
    }

    /// Nick's exact repro: the pointer is `documents/drafts/<n>.md.yaml`, the
    /// upload names `documents/drafts/<n>.md` and no `--slug`.
    #[tokio::test(flavor = "current_thread")]
    async fn upload_beside_a_pointer_files_a_revision_of_its_chain() {
        let probe = probe_upload(&DRAFTS_CHECKOUT, "", "ABS:documents/drafts/n.md", None).await;
        assert_files_a_revision_of(&probe, "drafts/n.md");
        assert!(
            !probe.dir.path().join("blobs/n.md.yaml").exists(),
            "no stray root pointer"
        );
        let pointer =
            std::fs::read_to_string(probe.dir.path().join("blobs/drafts/n.md.yaml")).unwrap();
        assert!(pointer.contains("version: 2"), "{pointer}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_from_a_subfolder_still_uses_the_pointers_slug() {
        let probe = probe_upload(
            &DRAFTS_CHECKOUT,
            "documents/drafts",
            "ABS:documents/drafts/n.md",
            None,
        )
        .await;
        assert_files_a_revision_of(&probe, "drafts/n.md");
        assert!(!probe.dir.path().join("documents/drafts/documents").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_from_an_unrelated_folder_still_uses_the_pointers_slug() {
        let mut files = DRAFTS_CHECKOUT.to_vec();
        files.push(("scratch/keep", ""));
        let probe = probe_upload(&files, "scratch", "ABS:documents/drafts/n.md", None).await;
        assert_files_a_revision_of(&probe, "drafts/n.md");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_through_dot_dot_still_uses_the_pointers_slug() {
        let mut files = DRAFTS_CHECKOUT.to_vec();
        files.push(("documents/other/keep", ""));
        let probe = probe_upload(&files, "", "ABS:documents/other/../drafts/n.md", None).await;
        assert_files_a_revision_of(&probe, "drafts/n.md");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_of_a_documents_root_file_names_its_pointers_slug() {
        let files = [
            ("documents/summons.pdf", "draft"),
            ("blobs/summons.pdf.yaml", SIBLING_POINTER),
        ];
        let probe = probe_upload(&files, "", "ABS:documents/summons.pdf", None).await;
        assert_files_a_revision_of(&probe, "summons.pdf");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_beside_a_retired_yml_pointer_is_refused_before_filing() {
        let files = [
            ("documents/drafts/n.md", "draft"),
            ("blobs/drafts/n.md.yml", SIBLING_POINTER),
        ];
        let probe = probe_upload(&files, "", "ABS:documents/drafts/n.md", None).await;
        assert_refused_before_any_upload(&probe);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_beside_both_pointer_spellings_is_refused() {
        let files = [
            ("documents/drafts/n.md", "draft"),
            ("blobs/drafts/n.md.yaml", SIBLING_POINTER),
            ("blobs/drafts/n.md.yml", SIBLING_POINTER),
        ];
        let probe = probe_upload(&files, "", "ABS:documents/drafts/n.md", None).await;
        assert_refused_before_any_upload(&probe);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_with_the_pointers_own_slug_is_accepted() {
        let probe = probe_upload(
            &DRAFTS_CHECKOUT,
            "",
            "ABS:documents/drafts/n.md",
            Some("drafts/n.md"),
        )
        .await;
        assert_files_a_revision_of(&probe, "drafts/n.md");
    }

    /// The bug: a `--slug` that differs from the sibling pointer's silently
    /// started a second chain. It must be refused, naming both slugs.
    #[tokio::test(flavor = "current_thread")]
    async fn upload_with_a_different_slug_than_the_pointer_is_refused() {
        let probe = probe_upload(
            &DRAFTS_CHECKOUT,
            "",
            "ABS:documents/drafts/n.md",
            Some("n.md"),
        )
        .await;
        assert_refused_before_any_upload(&probe);
        assert!(!probe.dir.path().join("blobs/n.md.yaml").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_beside_a_malformed_pointer_is_refused_not_a_new_chain() {
        let files = [
            ("documents/drafts/n.md", "draft"),
            (
                "blobs/drafts/n.md.yaml",
                "kind: [unterminated
",
            ),
        ];
        let probe = probe_upload(&files, "", "ABS:documents/drafts/n.md", None).await;
        assert_refused_before_any_upload(&probe);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_beside_a_pointer_that_is_a_directory_is_refused() {
        let files = [
            ("documents/drafts/n.md", "draft"),
            ("blobs/drafts/n.md.yaml/keep", ""),
        ];
        let probe = probe_upload(&files, "", "ABS:documents/drafts/n.md", None).await;
        assert_refused_before_any_upload(&probe);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_with_no_sibling_pointer_keeps_the_folder_slug() {
        let files = [("documents/drafts/new.md", "draft")];
        let probe = probe_upload(&files, "", "ABS:documents/drafts/new.md", None).await;
        assert_files_a_revision_of(&probe, "drafts/new.md");
    }

    /// The checkout is the nearest matching manifest above `--file`, so a
    /// first upload typed from elsewhere stages its pointer in that checkout.
    #[tokio::test(flavor = "current_thread")]
    async fn upload_with_no_pointer_from_elsewhere_stages_in_the_files_checkout() {
        let files = [("documents/drafts/new.md", "draft"), ("scratch/keep", "")];
        let probe = probe_upload(&files, "scratch", "ABS:documents/drafts/new.md", None).await;
        assert_files_a_revision_of(&probe, "drafts/new.md");
        assert!(probe.dir.path().join("blobs/drafts/new.md.yaml").is_file());
        assert!(!probe.dir.path().join("scratch/documents").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upload_outside_documents_ignores_a_neighbouring_yaml() {
        let files = [
            ("scratch/x.md", "draft"),
            (
                "scratch/x.md.yaml",
                "not: a pointer
",
            ),
        ];
        let probe = probe_upload(&files, "", "ABS:scratch/x.md", None).await;
        assert_eq!(probe.exit, ExitCode::SUCCESS);
        assert_eq!(probe.posted_slugs, vec![None]);
    }

    /// `CodeQL` treats every value read from the parsed CLI enum as a secret, so
    /// the merge report line must never interpolate `keep` or `drop`.
    #[test]
    fn merge_report_line_never_echoes_parsed_arguments() {
        let source = include_str!("remote.rs");
        let start = source
            .find("pub async fn merge_people")
            .expect("merge_people");
        let end = source[start..].find("\n}\n").expect("end of merge_people") + start;
        let body = &source[start..end];
        for line in body.lines().filter(|line| line.contains("println!")) {
            assert!(
                !line.contains("{keep}")
                    && !line.contains("{drop}")
                    && !line.contains("keep,")
                    && !line.contains("drop,"),
                "merge output must not echo parsed arguments: {line}"
            );
        }
    }

    /// Lane routing is inclusive at the per-kind cap: everything that fits
    /// the buffered door today stays there, and only the sizes the buffered
    /// door rejects move to the streaming lane.
    #[test]
    fn upload_lane_routes_at_the_per_kind_cap() {
        for kind in ["unclassified", "transcript"] {
            let cap = store::documents::max_document_upload_bytes(kind);
            assert_eq!(
                super::upload_lane_for(cap, kind),
                super::UploadLane::Buffered,
                "{kind} at its cap rides the buffered door"
            );
            assert_eq!(
                super::upload_lane_for(cap + 1, kind),
                super::UploadLane::Streaming,
                "{kind} one byte over its cap moves to the streaming lane"
            );
            assert_eq!(
                super::upload_lane_for(store::documents::MAX_STREAMING_UPLOAD_BYTES, kind),
                super::UploadLane::Streaming,
                "{kind} at the asset ceiling still has a lane"
            );
        }
    }

    #[tokio::test]
    async fn document_client_refuses_remote_plaintext_before_request() {
        let error = DocumentClient::with_credential(
            "http://upload.example.test".into(),
            "synthetic-token".into(),
            "acme",
        )
        .await
        .expect_err("a remote plaintext origin must be refused");
        assert!(
            error
                .to_string()
                .contains("authenticated transfers require HTTPS"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn document_client_does_not_follow_deployment_redirects() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/redirected", server.uri())),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/redirected"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::now_v7(), "code": "acme"}
            ])))
            .expect(0)
            .mount(&server)
            .await;
        assert!(
            DocumentClient::with_credential(server.uri(), "synthetic-token".into(), "acme")
                .await
                .is_err()
        );
    }

    async fn streaming_client_fixture(bytes: &[u8]) -> (MockServer, DocumentClient, Uuid, Uuid) {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        // `with_credential` resolves the project code before anything else,
        // so the mock deployment must answer the projects list first.
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        let client =
            DocumentClient::with_credential(server.uri(), "test-token".to_string(), "acme")
                .await
                .expect("a client against the mock deployment");

        let session_body = serde_json::json!({
            "id": session_id,
            "chunk_size": 4,
            "received_bytes": 0
        });
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session"
            )))
            .respond_with(ResponseTemplate::new(201).set_body_json(session_body))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/complete"
            )))
            .and(body_json(serde_json::json!({ "session_id": session_id })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "transcript",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": Uuid::now_v7(),
                    "created_at": "2026-10-30T12:00:00Z",
                    "sha256": store::documents::sha256_hex(bytes),
                    "size_bytes": bytes.len()
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        (server, client, project_id, session_id)
    }

    /// The streaming client end to end against a mock deployment: open, two
    /// chunks, a 409 from a replayed chunk after a lost acknowledgement, the
    /// status-door re-sync, completion, and the same pointer the buffered
    /// door files. Four bytes per chunk makes the choreography explicit.
    #[tokio::test(flavor = "current_thread")]
    async fn document_upload_streams_in_chunks_and_resumes_after_a_conflict() {
        let bytes = b"eight bytes here".to_vec();
        let (server, client, project_id, session_id) = streaming_client_fixture(&bytes).await;
        let encode = |chunk: &[u8]| -> String {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(chunk)
        };
        let chunk_url = format!("/app/api/projects/{project_id}/documents/upload-session/chunk");
        // 16 bytes at a 4-byte chunk size stream as four chunks. The first
        // append of chunk one is refused with a conflict — the lost
        // acknowledgement case — so the client re-syncs from the status door
        // and re-sends chunk one at the server's offset. wiremock matches
        // equal-priority mocks in registration order, so the one-shot 409 is
        // registered before the acknowledging 200.
        Mock::given(method("POST"))
            .and(path(&chunk_url))
            .and(body_json(serde_json::json!({
                "session_id": session_id,
                "offset": 0,
                "content_base64": encode(&bytes[..4])
            })))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": "chunk_offset_mismatch",
                "expected_offset": 0
            })))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&chunk_url))
            .and(body_json(serde_json::json!({
                "session_id": session_id,
                "offset": 0,
                "content_base64": encode(&bytes[..4])
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": session_id,
                "chunk_size": 4,
                "received_bytes": 4
            })))
            .expect(1)
            .mount(&server)
            .await;
        // The re-sync reads the acknowledged offset from the status door; the
        // server stands at zero because the refused chunk was never applied.
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/status"
            )))
            .and(body_json(serde_json::json!({ "session_id": session_id })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": session_id,
                "chunk_size": 4,
                "received_bytes": 0
            })))
            .expect(1)
            .mount(&server)
            .await;

        // The remaining chunks each land exactly once at their declared offset.
        for (index, chunk) in bytes.chunks(4).enumerate().skip(1) {
            Mock::given(method("POST"))
                .and(path(&chunk_url))
                .and(body_json(serde_json::json!({
                    "session_id": session_id,
                    "offset": index * 4,
                    "content_base64": encode(chunk)
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": session_id,
                    "chunk_size": 4,
                    "received_bytes": (index + 1) * 4
                })))
                .expect(1)
                .mount(&server)
                .await;
        }

        let pointer = client
            .upload_bytes_streaming(
                "hearing.mp3",
                &bytes,
                "transcript",
                None,
                None,
                Some("audio/mpeg"),
                None,
                None,
                None,
                Some("machine"),
                &DocumentExecution::default(),
                None,
            )
            .await
            .expect("the streaming upload completes");
        assert_eq!(pointer.current_version.size_bytes, 16);
        assert_eq!(
            pointer.current_version.sha256,
            store::documents::sha256_hex(&bytes)
        );
    }

    /// A pointer body as the document doors answer it.
    fn pointer_json(bytes: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "kind": "unclassified",
            "visibility": "internal",
            "current_version": {
                "version": 1,
                "asset_id": Uuid::now_v7(),
                "created_at": "2026-10-30T12:00:00Z",
                "sha256": store::documents::sha256_hex(bytes),
                "size_bytes": bytes.len()
            }
        })
    }

    #[tokio::test]
    async fn reviewed_text_is_filed_as_proofread_with_the_exact_source_revision() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let source: RevisionSummary = serde_json::from_value(serde_json::json!({
            "asset_id": asset_id, "version": 3, "sha256": "a".repeat(64),
            "created_at": "2026-10-30T12:00:00Z", "size_bytes": 12,
            "filename": "order.pdf", "operative": true
        }))
        .unwrap();
        let text = "Reviewed transcription.";
        let route = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("POST"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(201).set_body_json(pointer_json(text.as_bytes())))
            .expect(1)
            .mount(&server)
            .await;

        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let file = |slug: &'static str| {
            super::upload_transcript(
                &client,
                slug,
                &source,
                text,
                "proofread",
                "Reviewed against the source scan.",
            )
        };
        let unnamed = file("filings/..").await.unwrap_err();
        assert!(
            unnamed.to_string().contains("no filename stem"),
            "{unnamed}"
        );
        file("filings/order.pdf").await.unwrap();

        let request = only_body(&server, &route).await;
        assert_eq!(request["kind"], "transcript");
        assert_eq!(request["visibility"], "internal");
        assert_eq!(request["slug"], "transcripts/order.transcript.md");
        assert_eq!(request["transcript_quality"], "proofread");
        assert_eq!(request["derived_from"]["document_id"], asset_id.to_string());
        assert_eq!(request["derived_from"]["version"], 3);
        assert_eq!(request["derived_from"]["sha256"], "a".repeat(64));
    }

    fn session_json(session_id: Uuid, chunk_size: u64, received: u64) -> serde_json::Value {
        serde_json::json!({
            "id": session_id,
            "chunk_size": chunk_size,
            "received_bytes": received
        })
    }

    /// The JSON body of the only request the server saw on `route`.
    async fn only_body(server: &MockServer, route: &str) -> serde_json::Value {
        let requests = server.received_requests().await.unwrap();
        let matching: Vec<_> = requests
            .iter()
            .filter(|request| request.url.path() == route)
            .collect();
        assert_eq!(matching.len(), 1, "one request to {route}");
        serde_json::from_slice(&matching[0].body).unwrap()
    }

    #[tokio::test]
    async fn retention_commands_post_their_verb_and_body_and_name_a_refusal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let door =
            |verb: &str| format!("/app/api/projects/{project_id}/documents/{asset_id}/{verb}");

        Mock::given(method("POST"))
            .and(path(door("delete")))
            .and(body_json(serde_json::json!({ "commit_sha": "abc123" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "deleted": 3 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door("delete")))
            .and(body_json(serde_json::json!({ "manual": true })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "deleted": 1 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door("restore")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "restored": 2 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door("hold")))
            .and(body_json(serde_json::json!({ "held": true })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "held": true })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door("hold")))
            .and(body_json(serde_json::json!({ "held": false })))
            .respond_with(ResponseTemplate::new(409).set_body_string("\n  chain is not held\n"))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            client.soft_delete(asset_id, "abc123").await.unwrap()["deleted"],
            3
        );
        assert_eq!(client.retire(asset_id).await.unwrap()["deleted"], 1);
        assert_eq!(client.restore(asset_id).await.unwrap()["restored"], 2);
        assert_eq!(
            client.set_legal_hold(asset_id, true).await.unwrap()["held"],
            true
        );
        let refusal = client
            .set_legal_hold(asset_id, false)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            refusal,
            "document hold failed: 409 Conflict: chain is not held"
        );
        // A body-less write must still advertise its size to the ingress.
        let requests = server.received_requests().await.unwrap();
        let restore = requests
            .iter()
            .find(|request| request.url.path() == door("restore"))
            .unwrap();
        assert!(restore.body.is_empty());
        assert_eq!(restore.headers.get("content-length").unwrap(), "0");
    }

    #[tokio::test]
    async fn bodyless_document_writes_declare_zero_length() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let route = format!("/app/api/projects/{project_id}/empty-write");
        for verb in [
            reqwest::Method::POST,
            reqwest::Method::PATCH,
            reqwest::Method::PUT,
            reqwest::Method::DELETE,
        ] {
            Mock::given(method(verb.as_str()))
                .and(path(&route))
                .and(wiremock::matchers::header("content-length", "0"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            Mock::given(method(verb.as_str()))
                .and(path(&route))
                .respond_with(ResponseTemplate::new(411))
                .mount(&server)
                .await;
            client
                .door(verb, "empty-write", None, "fixture write")
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_retention_answer_that_is_not_json_is_a_parse_error() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/{asset_id}/restore"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        let error = DocumentClient::for_check_tests(server.uri(), project_id)
            .restore(asset_id)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("parse document restore response"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn document_reads_return_their_bodies_and_name_each_refusal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let missing = Uuid::now_v7();
        let authority_id = Uuid::now_v7();
        let refused_authority = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);

        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", "gone.pdf"))
            .respond_with(ResponseTemplate::new(404).set_body_string("no such chain"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(500).set_body_string(""))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/service")))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden\nmore"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/acme/documents/{asset_id}/download"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"revision bytes".to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/acme/documents/{missing}/download"
            )))
            .respond_with(ResponseTemplate::new(404).set_body_string("not visible"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/authorities/{authority_id}/archive")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"archived".to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/authorities/{refused_authority}/archive"
            )))
            .respond_with(ResponseTemplate::new(403).set_body_string("not yours"))
            .mount(&server)
            .await;

        assert_eq!(
            client
                .list_revisions("gone.pdf")
                .await
                .unwrap_err()
                .to_string(),
            "no revision of `gone.pdf` is visible on this matter: 404 Not Found: no such chain"
        );
        assert_eq!(
            client.list_documents().await.unwrap_err().to_string(),
            "list documents failed: 500 Internal Server Error: (empty response)"
        );
        assert_eq!(
            client.list_service().await.unwrap_err().to_string(),
            "list service failed: 403 Forbidden: forbidden"
        );
        assert_eq!(
            client.download_revision(asset_id).await.unwrap(),
            b"revision bytes"
        );
        assert_eq!(
            client
                .download_revision(missing)
                .await
                .unwrap_err()
                .to_string(),
            format!("download of revision {missing} failed: 404 Not Found: not visible")
        );
        assert_eq!(
            client
                .download_authority_archive(authority_id)
                .await
                .unwrap(),
            b"archived"
        );
        assert_eq!(
            client
                .download_authority_archive(refused_authority)
                .await
                .unwrap_err()
                .to_string(),
            format!("download of authority {refused_authority} failed: 403 Forbidden: not yours")
        );
    }

    #[tokio::test]
    async fn document_reads_parse_a_successful_inventory_and_service_list() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/service")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/revisions"
            )))
            .and(query_param("slug", "letter.pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;

        assert!(client.list_documents().await.unwrap().is_empty());
        assert!(client.list_service().await.unwrap().is_empty());
        let error = client.list_revisions("letter.pdf").await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("parse document revisions response"),
            "{error:#}"
        );
        assert_eq!(client.project_id(), project_id);
        assert_eq!(client.base(), server.uri());
        assert_eq!(client.token(), "test-token");
    }

    #[tokio::test]
    async fn document_patch_doors_send_their_fields_and_name_each_refusal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let row = format!("/app/api/projects/{project_id}/documents/{asset_id}");

        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(serde_json::json!({ "visibility": "client" })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(serde_json::json!({ "visibility": "secret" })))
            .respond_with(ResponseTemplate::new(422).set_body_string("unknown visibility"))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(serde_json::json!({
                "slug": "letter.pdf",
                "dry_run": false,
                "kind": "correspondence"
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "slug": "letter.pdf" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(
                serde_json::json!({ "slug": "taken.pdf", "dry_run": true }),
            ))
            .respond_with(ResponseTemplate::new(409).set_body_string("slug taken"))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(
                serde_json::json!({ "kind": "unclassified", "dry_run": true }),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "would_change": 2 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(
                serde_json::json!({ "kind": "bogus", "dry_run": false }),
            ))
            .respond_with(ResponseTemplate::new(422).set_body_string("unknown kind"))
            .mount(&server)
            .await;

        client.set_visibility(asset_id, "client").await.unwrap();
        assert_eq!(
            client
                .set_visibility(asset_id, "secret")
                .await
                .unwrap_err()
                .to_string(),
            "document visibility failed: 422 Unprocessable Entity: unknown visibility"
        );
        assert_eq!(
            client
                .assign_slug(asset_id, "letter.pdf", Some("correspondence"), false)
                .await
                .unwrap()["slug"],
            "letter.pdf"
        );
        assert_eq!(
            client
                .assign_slug(asset_id, "taken.pdf", None, true)
                .await
                .unwrap_err()
                .to_string(),
            "document slug failed: 409 Conflict: slug taken"
        );
        assert_eq!(
            client
                .reclassify_kind(asset_id, "unclassified", true)
                .await
                .unwrap()["would_change"],
            2
        );
        assert_eq!(
            client
                .reclassify_kind(asset_id, "bogus", false)
                .await
                .unwrap_err()
                .to_string(),
            "document kind failed: 422 Unprocessable Entity: unknown kind"
        );
    }

    #[tokio::test]
    async fn chain_moving_doors_name_each_refusal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let asset_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let row = format!("/app/api/projects/{project_id}/documents/{asset_id}");
        Mock::given(method("PATCH"))
            .and(path(&row))
            .and(body_json(serde_json::json!({
                "slug": "moved.pdf",
                "reslug": true,
                "dry_run": false
            })))
            .respond_with(ResponseTemplate::new(409).set_body_string("chain is held"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{row}/reclassify")))
            .respond_with(ResponseTemplate::new(403).set_body_string("lawyer only"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{row}/storage")))
            .and(body_json(serde_json::json!({ "dry_run": false })))
            .respond_with(ResponseTemplate::new(404).set_body_string("no same-hash sibling"))
            .mount(&server)
            .await;

        assert_eq!(
            client
                .reslug(asset_id, "moved.pdf", false)
                .await
                .unwrap_err()
                .to_string(),
            "document reslug failed: 409 Conflict: chain is held"
        );
        assert_eq!(
            client
                .reclassify_accepted_kind(asset_id, "correspondence", false)
                .await
                .unwrap_err()
                .to_string(),
            "document reclassify failed: 403 Forbidden: lawyer only"
        );
        assert_eq!(
            client
                .repair_storage(asset_id, false)
                .await
                .unwrap_err()
                .to_string(),
            "document repair failed: 404 Not Found: no same-hash sibling"
        );
    }

    #[tokio::test]
    async fn file_mail_posts_the_message_and_reports_a_refusal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let message_id = Uuid::now_v7();
        let refused = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let door = format!("/app/api/projects/{project_id}/mail/file");
        Mock::given(method("POST"))
            .and(path(&door))
            .and(body_json(serde_json::json!({
                "message_id": message_id,
                "kind": "correspondence",
                "visibility": "client",
                "dry_run": false
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "dry_run": false,
                "attachments": [
                    {"filename": "a.pdf", "content_type": "application/pdf", "size_bytes": 3}
                ],
                "filed": [pointer_json(b"abc")]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&door))
            .and(body_json(serde_json::json!({
                "message_id": refused,
                "kind": "correspondence",
                "visibility": "client",
                "dry_run": true
            })))
            .respond_with(ResponseTemplate::new(404).set_body_string("no such message"))
            .mount(&server)
            .await;

        let filed = client
            .file_mail(message_id, "correspondence", "client", false)
            .await
            .unwrap();
        assert_eq!(filed.attachments[0].filename, "a.pdf");
        assert_eq!(filed.attachments[0].content_type, "application/pdf");
        assert_eq!(filed.attachments[0].size_bytes, 3);
        assert_eq!(filed.filed.len(), 1);
        assert_eq!(
            client
                .file_mail(refused, "correspondence", "client", true)
                .await
                .unwrap_err()
                .to_string(),
            format!("filing message {refused} failed: 404 Not Found: no such message")
        );
    }

    #[tokio::test]
    async fn receipt_upload_carries_expense_metadata_and_defaults_to_internal() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let door = format!("/app/api/projects/{project_id}/documents");
        let receipt = serde_json::json!({
            "amount_cents": 2750,
            "currency": "USD",
            "payee": "sample filing service",
            "category": "e_filing_service_fee",
            "transaction_id": "sample-transaction"
        });
        let mut response = pointer_json(b"receipt");
        response["kind"] = "receipt".into();
        response["receipt"] = receipt.clone();
        Mock::given(method("POST"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(201).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;

        let pointer = client
            .upload_bytes_with_details(
                "receipt.pdf",
                b"receipt",
                "receipt",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                &DocumentExecution {
                    receipt: Some(serde_json::from_value(receipt.clone()).unwrap()),
                    ..Default::default()
                },
                None,
            )
            .await
            .unwrap();
        let body = only_body(&server, &door).await;
        assert_eq!(body["metadata"]["receipt"], receipt);
        assert_eq!(body["visibility"], "internal");
        assert_eq!(pointer.matter_folder().as_str(), "Costs");
        assert_eq!(
            serde_json::to_value(pointer.receipt.unwrap()).unwrap(),
            receipt
        );
    }

    #[tokio::test]
    async fn a_buffered_upload_sends_every_optional_field_and_the_execution_record() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let door = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("POST"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(201).set_body_json(pointer_json(b"signed")))
            .expect(1)
            .mount(&server)
            .await;
        let signing = store::documents::Signing {
            method: store::documents::SigningMethod::WetInk,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
        };
        let notarization = store::documents::Notarization {
            method: store::documents::NotarizationMethod::InPerson,
            acknowledged_on: chrono::NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
            state: "NV".into(),
            county: "Clark".into(),
            commission_expires: chrono::NaiveDate::from_ymd_opt(2029, 1, 1).unwrap(),
        };
        let execution = DocumentExecution {
            folder: None,
            envelope_id: None,
            receipt: None,
            signing: Some(signing),
            notarization: vec![notarization.clone()],
            evidence: None,
            ..Default::default()
        };

        let pointer = client
            .upload_bytes_with_details(
                "deed.pdf",
                b"signed",
                "unclassified",
                Some("client"),
                Some("  the recorded deed  "),
                Some("application/pdf"),
                Some(" deed.pdf "),
                Some(serde_json::json!({ "commit": "abc" })),
                Some(serde_json::json!({ "asset_id": "source" })),
                Some("machine"),
                &execution,
                None,
            )
            .await
            .unwrap();
        assert_eq!(pointer.current_version.size_bytes, 6);

        let body = only_body(&server, &door).await;
        assert_eq!(body["filename"], "deed.pdf");
        assert_eq!(body["content_base64"], "c2lnbmVk");
        assert_eq!(body["content_type"], "application/pdf");
        assert_eq!(body["visibility"], "client");
        assert_eq!(body["description"], "the recorded deed");
        assert_eq!(body["slug"], "deed.pdf");
        assert_eq!(body["metadata"]["commit"], "abc");
        assert_eq!(body["derived_from"]["asset_id"], "source");
        assert_eq!(body["transcript_quality"], "machine");
        assert_eq!(body["signing"], serde_json::to_value(signing).unwrap());
        assert_eq!(
            body["notarization"],
            serde_json::to_value(vec![notarization]).unwrap()
        );
        assert!(body.get("evidence").is_none());
    }

    #[tokio::test]
    async fn a_buffered_upload_maps_401_to_an_expired_session_and_names_other_refusals() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let door = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("POST"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(401))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(413).set_body_string("too large"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(200).set_body_string("filed?"))
            .mount(&server)
            .await;

        let upload = || {
            client.upload_bytes(
                "a.txt",
                b"abc",
                "unclassified",
                None,
                Some("   "),
                None,
                None,
                None,
            )
        };
        let expired = upload().await.unwrap_err();
        assert!(expired.downcast_ref::<UploadSessionExpired>().is_some());
        assert_eq!(
            upload().await.unwrap_err().to_string(),
            "document upload failed: 413 Payload Too Large: too large"
        );
        let unparsed = upload().await.unwrap_err();
        assert!(
            unparsed
                .to_string()
                .contains("parse document pointer response"),
            "{unparsed:#}"
        );
        // Defaults apply when no visibility or real description is given; the
        // content type follows the extension (ENG-1450).
        let requests = server.received_requests().await.unwrap();
        // The conditional-upload pre-read (a best-effort head read) precedes the
        // buffered door POST, so assert on the first door body, not index 0.
        let door_post = requests
            .iter()
            .find(|r| r.url.path() == door.as_str())
            .expect("the buffered door POST is recorded")
            .body
            .clone();
        let first: serde_json::Value = serde_json::from_slice(&door_post).unwrap();
        assert_eq!(first["content_type"], "text/plain");
        assert_eq!(first["visibility"], "internal");
        assert!(first.get("description").is_none());
        assert!(first.get("slug").is_none());
    }

    /// Mount the session-open door answering `status` with `body`.
    async fn mount_session_open(
        server: &MockServer,
        project_id: Uuid,
        status: u16,
        body: serde_json::Value,
    ) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session"
            )))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn stream(client: &DocumentClient, bytes: &[u8]) -> anyhow::Result<()> {
        client
            .upload_bytes_streaming(
                "hearing.mp3",
                bytes,
                "transcript",
                Some("client"),
                Some("hearing audio"),
                Some("audio/mpeg"),
                Some("hearing.mp3"),
                Some(serde_json::json!({ "source": "court" })),
                Some(serde_json::json!({ "asset_id": "x" })),
                Some("machine"),
                &DocumentExecution::default(),
                None,
            )
            .await
            .map(|_| ())
    }

    #[tokio::test]
    async fn a_streaming_session_open_refusal_is_named_and_401_is_an_expired_session() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        mount_session_open(&server, project_id, 503, serde_json::json!("busy")).await;
        let error = stream(&client, b"abcd").await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("streaming upload failed to open a session: 503"),
            "{error:#}"
        );
        // The open request declares the size and digest and every optional field.
        let body = only_body(
            &server,
            &format!("/app/api/projects/{project_id}/documents/upload-session"),
        )
        .await;
        assert_eq!(body["declared_size"], 4);
        assert_eq!(
            body["declared_sha256"],
            store::documents::sha256_hex(b"abcd")
        );
        assert_eq!(body["description"], "hearing audio");
        assert_eq!(body["slug"], "hearing.mp3");
        assert_eq!(body["metadata"]["source"], "court");
        assert_eq!(body["derived_from"]["asset_id"], "x");
        assert_eq!(body["transcript_quality"], "machine");
        assert_eq!(body["visibility"], "client");

        let server = MockServer::start().await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        mount_session_open(&server, project_id, 401, serde_json::json!({})).await;
        assert!(stream(&client, b"abcd")
            .await
            .unwrap_err()
            .downcast_ref::<UploadSessionExpired>()
            .is_some());
    }

    #[tokio::test]
    async fn a_streaming_chunk_refusal_names_the_offset_or_the_expired_session() {
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        for (status, expected) in [
            (410, "the upload session expired mid-upload"),
            (
                500,
                "chunk at offset 0 failed: 500 Internal Server Error: boom",
            ),
        ] {
            let server = MockServer::start().await;
            let client = DocumentClient::for_check_tests(server.uri(), project_id);
            mount_session_open(&server, project_id, 201, session_json(session_id, 4, 0)).await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/upload-session/chunk"
                )))
                .respond_with(ResponseTemplate::new(status).set_body_string("boom"))
                .mount(&server)
                .await;
            let error = stream(&client, b"abcdefgh").await.unwrap_err().to_string();
            assert!(error.starts_with(expected), "{status}: {error}");
        }

        let server = MockServer::start().await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        mount_session_open(&server, project_id, 201, session_json(session_id, 4, 0)).await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/chunk"
            )))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        assert!(stream(&client, b"abcdefgh")
            .await
            .unwrap_err()
            .downcast_ref::<UploadSessionExpired>()
            .is_some());
    }

    #[tokio::test]
    async fn repeated_chunk_conflicts_stop_after_four_resyncs() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        mount_session_open(&server, project_id, 201, session_json(session_id, 4, 0)).await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/chunk"
            )))
            .respond_with(ResponseTemplate::new(409))
            .expect(5)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/status"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(session_json(session_id, 4, 0)))
            .expect(4)
            .mount(&server)
            .await;
        let error = stream(&client, b"abcdefgh").await.unwrap_err().to_string();
        assert!(
            error.starts_with("the server refused the chunk at offset 0 repeatedly"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_resync_against_a_gone_or_refusing_status_door_is_named() {
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        for (status, expected) in [
            (404, "the streaming upload session is gone"),
            (
                500,
                "upload session status failed: 500 Internal Server Error: down",
            ),
            (401, "the session for"),
        ] {
            let server = MockServer::start().await;
            let client = DocumentClient::for_check_tests(server.uri(), project_id);
            mount_session_open(&server, project_id, 201, session_json(session_id, 4, 0)).await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/upload-session/chunk"
                )))
                .respond_with(ResponseTemplate::new(409))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/upload-session/status"
                )))
                .respond_with(ResponseTemplate::new(status).set_body_string("down"))
                .mount(&server)
                .await;
            let error = stream(&client, b"abcdefgh").await.unwrap_err().to_string();
            assert!(error.starts_with(expected), "{status}: {error}");
        }
    }

    #[tokio::test]
    async fn an_acknowledgement_that_does_not_advance_stops_the_upload() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        mount_session_open(&server, project_id, 201, session_json(session_id, 4, 0)).await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/documents/upload-session/chunk"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(session_json(session_id, 4, 0)))
            .expect(1)
            .mount(&server)
            .await;
        let error = stream(&client, b"abcdefgh").await.unwrap_err().to_string();
        assert_eq!(
            error,
            "the server acknowledged 0 bytes after the chunk at offset 0; re-run the command to resume"
        );
    }

    #[tokio::test]
    async fn a_resumed_session_sends_only_the_unacknowledged_tail_then_names_a_completion_refusal()
    {
        let project_id = Uuid::now_v7();
        let session_id = Uuid::now_v7();
        for (status, expired) in [(500, false), (401, true)] {
            let server = MockServer::start().await;
            let client = DocumentClient::for_check_tests(server.uri(), project_id);
            // The session already holds the first four bytes.
            mount_session_open(&server, project_id, 200, session_json(session_id, 4, 4)).await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/upload-session/chunk"
                )))
                .and(body_json(serde_json::json!({
                    "session_id": session_id,
                    "offset": 4,
                    "content_base64": "ZWZnaA=="
                })))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(session_json(session_id, 4, 8)),
                )
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/app/api/projects/{project_id}/documents/upload-session/complete"
                )))
                .respond_with(ResponseTemplate::new(status).set_body_string("not assembled"))
                .expect(1)
                .mount(&server)
                .await;
            let error = stream(&client, b"abcdefgh").await.unwrap_err();
            if expired {
                assert!(error.downcast_ref::<UploadSessionExpired>().is_some());
            } else {
                assert!(
                    error.to_string().starts_with(
                        "streaming upload completion failed: 500 Internal Server Error: not assembled"
                    ),
                    "{error:#}"
                );
            }
        }
    }

    #[tokio::test]
    async fn integration_door_parses_its_report_and_names_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/slack/ensure"))
            .and(body_json(serde_json::json!({ "project_code": "acme" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{"project_code": "acme", "outcome": "created"}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/notion/ensure"))
            .respond_with(ResponseTemplate::new(403).set_body_string("not an admin"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/surface/ensure"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;

        let report = super::post_integration_door(
            &server.uri(),
            "t",
            "/app/api/integrations/slack/ensure",
            serde_json::json!({ "project_code": "acme" }),
        )
        .await
        .unwrap();
        assert_eq!(report.results.len(), 1);
        assert_eq!(report.results[0].outcome, "created");
        assert_eq!(
            super::post_integration_door(
                &server.uri(),
                "t",
                "/app/api/integrations/notion/ensure",
                serde_json::json!({}),
            )
            .await
            .unwrap_err()
            .to_string(),
            "integration door failed: 403 Forbidden: not an admin"
        );
        assert!(super::post_integration_door(
            &server.uri(),
            "t",
            "/app/api/integrations/surface/ensure",
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string()
        .starts_with("parse POST"));
    }

    #[tokio::test]
    async fn a_ci_scoped_dry_run_names_the_project_and_is_never_rechecked() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
            .expect(1)
            .mount(&server)
            .await;
        let session = (server.uri(), "t".to_string());
        let failure = super::send_chunk(
            &session,
            "person",
            "lookup_fields: [email]\nrecords: []\n",
            0,
            SeedOptions {
                overwrite: false,
                dry_run: true,
                as_ci_project: Some("acme"),
                project: None,
            },
        )
        .await
        .expect_err("a 502 dry run fails");
        assert_eq!(
            failure.into_error(0).to_string(),
            "seed person failed: 502 Bad Gateway: bad gateway"
        );
        let body = only_body(&server, "/app/api/seed").await;
        assert_eq!(body["as_ci"], true);
        assert_eq!(body["project"], "acme");
        assert_eq!(body["dry_run"], true);
        assert_eq!(body["overwrite"], false);
    }

    #[tokio::test]
    async fn a_seed_with_no_answer_reports_the_request_failure() {
        // A listener that is bound and then dropped leaves a port nothing answers on.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let session = (format!("http://127.0.0.1:{port}"), "t".to_string());
        let failure = super::send_chunk(
            &session,
            "person",
            "records: []\n",
            0,
            SeedOptions::default(),
        )
        .await
        .expect_err("no answer is a failure");
        let error = failure.into_error(0);
        assert!(
            error.to_string().starts_with("POST /app/api/seed:"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn a_small_seed_document_is_posted_whole_and_counts_its_records() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "created": 2 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let session = (server.uri(), "t".to_string());
        let yaml = "lookup_fields: [email]\nrecords:\n  - email: a@example.com\n  - email: b@example.com\n";
        let committed = super::post_seed(&session, "person", yaml, SeedOptions::default())
            .await
            .ok();
        assert_eq!(committed, Some(2));
        assert_eq!(only_body(&server, "/app/api/seed").await["yaml"], yaml);
    }

    #[test]
    fn seed_helpers_read_counts_records_and_partial_commits() {
        assert_eq!(
            super::parse_seed_counts(r#"{"created":1,"updated":2}"#),
            super::SeedCounts {
                created: 1,
                updated: 2,
                unchanged: 0
            }
        );
        assert_eq!(
            super::parse_seed_counts("<html>"),
            super::SeedCounts::default()
        );
        let mut total = super::SeedCounts {
            created: 1,
            updated: 1,
            unchanged: 1,
        };
        total.add(super::SeedCounts {
            created: 2,
            updated: 3,
            unchanged: 4,
        });
        assert_eq!(
            total,
            super::SeedCounts {
                created: 3,
                updated: 4,
                unchanged: 5
            }
        );

        assert!(super::seed_records("not: [a seed").is_none());
        assert!(super::seed_records("records: []\n").is_none());
        let (lookup, records) =
            super::seed_records("lookup_fields: [email]\nrecords: [{email: a}]\n").unwrap();
        assert_eq!((lookup.len(), records.len()), (1, 1));
        let document = super::seed_document(&["email"], &[serde_json::json!({"email": "a"})]);
        assert_eq!(super::seed_records(&document).unwrap().1.len(), 1);

        let untouched = super::SeedFailure {
            committed: 0,
            error: anyhow::anyhow!("refused"),
        }
        .into_error(0);
        assert!(untouched.downcast_ref::<super::PartialImport>().is_none());
        assert_eq!(exit_code_for(&untouched), ExitCode::from(2));
        let partial = super::SeedFailure {
            committed: 50,
            error: anyhow::anyhow!("refused"),
        }
        .into_error(100);
        assert_eq!(
            partial
                .downcast_ref::<super::PartialImport>()
                .unwrap()
                .committed,
            150
        );
        assert_eq!(
            format!("{partial}"),
            "150 record(s) were committed before the import stopped"
        );
        assert_eq!(exit_code_for(&partial), ExitCode::from(4));

        let refused = |status: Option<u16>| super::SeedRefused {
            status: status.map(|code| reqwest::StatusCode::from_u16(code).unwrap()),
            message: String::new(),
            record: None,
        };
        assert!(refused(None).may_have_committed());
        assert!(refused(Some(503)).may_have_committed());
        assert!(!refused(Some(422)).may_have_committed());
    }

    /// A scope refusal names the record that failed, counted from the whole
    /// document even when it arrived in a later chunk.
    #[test]
    fn a_seed_scope_refusal_names_the_record_that_failed() {
        let body = r#"{"error":"scope_violation","message":"record is linked to a different project than this session's scope","record":{"position":2,"key":"second@example.com"}}"#;
        let mut refused =
            super::SeedRefused::answered("person", reqwest::StatusCode::FORBIDDEN, body);
        assert_eq!(
            refused.to_string(),
            "seed person failed: 403 Forbidden: record 2 (second@example.com): record is linked \
             to a different project than this session's scope"
        );
        refused.count_from(50);
        assert!(
            refused
                .to_string()
                .contains("record 52 (second@example.com)"),
            "{refused}"
        );

        let plain = super::SeedRefused::answered(
            "person",
            reqwest::StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"error":"invalid_seed","message":"bad"}"#,
        );
        assert_eq!(
            plain.to_string(),
            r#"seed person failed: 422 Unprocessable Entity: {"error":"invalid_seed","message":"bad"}"#
        );
    }

    #[test]
    fn a_mint_refusal_message_prefers_the_doors_own_message() {
        assert_eq!(
            super::mint_refusal_message(r#"{"error":"forbidden","message":"repo not linked"}"#),
            "repo not linked"
        );
        assert_eq!(
            super::mint_refusal_message("\n<html>proxy timeout</html>\n"),
            "<html>proxy timeout</html>"
        );
        assert_eq!(super::mint_refusal_message(""), "(empty response)");
        assert_eq!(super::MintRefusal.to_string(), "CI token mint was refused");
    }

    #[test]
    fn authenticated_transfers_need_https_unless_the_deployment_is_loopback() {
        for allowed in [
            "https://navigator.example.com",
            "http://localhost:8080",
            "http://127.0.0.1:3000",
            "http://[::1]:3000",
        ] {
            assert!(
                super::authenticated_client_builder(allowed).is_ok(),
                "{allowed} is allowed"
            );
        }
        for refused in ["http://navigator.example.com", "ftp://127.0.0.1"] {
            assert_eq!(
                super::authenticated_client_builder(refused)
                    .unwrap_err()
                    .to_string(),
                "authenticated transfers require HTTPS except for a loopback deployment",
                "{refused}"
            );
        }
        assert_eq!(
            super::authenticated_client_builder("not a url")
                .unwrap_err()
                .to_string(),
            "parse authenticated deployment URL"
        );
    }

    #[tokio::test]
    async fn step_and_status_reads_name_a_missing_notation_and_a_server_failure() {
        let server = MockServer::start().await;
        let missing = Uuid::now_v7();
        let broken = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{missing}/step")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{broken}/step")))
            .respond_with(
                ResponseTemplate::new(500)
                    .set_body_json(serde_json::json!({ "error": "walker crashed" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{missing}/review")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/lawyer/notations/{broken}/review")))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let uri = server.uri();

        assert_eq!(
            fetch_step(&client, &uri, "t", missing)
                .await
                .unwrap_err()
                .to_string(),
            format!("no notation {missing} on {uri}")
        );
        let step_failure = fetch_step(&client, &uri, "t", broken)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            step_failure.starts_with("step failed:") && step_failure.contains("walker crashed"),
            "{step_failure}"
        );
        assert_eq!(
            fetch_status(&uri, "t", missing)
                .await
                .unwrap_err()
                .to_string(),
            format!("no notation {missing} on {uri}")
        );
        assert_eq!(
            fetch_status(&uri, "t", broken)
                .await
                .unwrap_err()
                .to_string(),
            "notation status failed: 503 Service Unavailable"
        );
    }

    #[test]
    fn local_pointer_keys_follow_the_new_slugs_extension() {
        assert_eq!(
            super::pointer_candidates("engagement", "engagement-letter.pdf"),
            vec!["engagement".to_string(), "engagement.pdf".to_string()]
        );
        assert_eq!(
            super::pointer_candidates("letter.pdf", "moved.pdf"),
            vec!["letter.pdf".to_string()]
        );
        assert_eq!(
            super::pointer_candidates("letter", "moved"),
            vec!["letter".to_string()]
        );
        assert_eq!(
            super::blob_relative("onboarding/letter.pdf"),
            format!(
                "{}/onboarding/letter.pdf.yaml",
                crate::document_sync::POINTER_DIRECTORY
            )
        );
        assert_eq!(
            super::bytes_relative("letter.pdf"),
            format!("{}/letter.pdf", crate::document_sync::DOCUMENT_DIRECTORY)
        );
        // An unreadable pointer lays the bytes out at the key itself.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            super::checkout_move_placement(dir.path(), "letter.pdf", "moved.pdf")
                .unwrap()
                .source,
            super::bytes_relative("letter.pdf")
        );
        // With no local pointer there is nothing to refuse.
        super::validate_local_pointer_move(dir.path(), "letter.pdf", "moved.pdf").unwrap();
    }

    #[test]
    fn asset_kinds_and_upload_sizes_are_checked_before_any_request() {
        assert!(super::is_asset_kind("unclassified"));
        assert!(!super::is_asset_kind("not-a-kind"));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("small.txt");
        std::fs::write(&file, b"abc").unwrap();
        super::validate_document_upload_size("unclassified", &file).unwrap();
        assert!(
            super::validate_document_upload_size("unclassified", &dir.path().join("absent"))
                .unwrap_err()
                .to_string()
                .starts_with("read metadata for")
        );
        let cap = store::documents::max_document_upload_bytes("unclassified");
        assert_eq!(
            super::validate_document_upload_size_in_bytes("unclassified", cap + 1)
                .unwrap_err()
                .to_string(),
            store::documents::document_upload_size_message_for_kind("unclassified", cap + 1)
        );
    }

    #[test]
    fn a_step_question_reports_whether_it_offers_candidates() {
        let step: StepResponse = serde_json::from_value(serde_json::json!({
            "question": {"code": "q", "prompt": "Pick", "answer_type": "text"}
        }))
        .unwrap();
        assert!(!step.question.unwrap().has_candidates());
        let step: StepResponse = serde_json::from_value(serde_json::json!({
            "question": {
                "code": "q",
                "prompt": "Pick",
                "answer_type": "entity",
                "candidates": [{"id": Uuid::now_v7(), "name": "Acme"}]
            }
        }))
        .unwrap();
        assert!(step.question.unwrap().has_candidates());
        let done: StepResponse = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(done.question.is_none());
    }

    /// LAW-270: `notation envelope send` stamps the returned envelope id
    /// on the checkout pointer the notation's signed copy files under —
    /// the template code's leading segment names the folder — and the
    /// stamped pointer round-trips the UUID the schema requires.
    #[tokio::test(flavor = "current_thread")]
    async fn notation_envelope_send_stamps_the_envelope_id_on_the_pointer() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let notation_id = Uuid::now_v7();
        let envelope_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/notations/{notation_id}/signature")))
            .and(body_json(serde_json::json!({ "prepare": false })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation_id,
                "state": "sent_for_signature__pending",
                "signature_request_id": envelope_id.to_string(),
            })))
            .expect(1)
            .mount(&server)
            .await;
        // The stamp resolves the notation's template off the board.
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/notation-inventory"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {
                    "template_code": "onboarding__letter",
                    "notation_id": notation_id.to_string(),
                    "workflow_states": [],
                    "state_entered_at": {}
                }
            ])))
            .expect(1)
            .mount(&server)
            .await;

        // A Project checkout with one unstamped onboarding pointer.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/onboarding")).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {server_uri}\n  name: acme\n"),
        )
        .unwrap();
        // The pointer for `documents/onboarding/retainer_signed.pdf` is
        // named `<slug>.yaml` in a real checkout.
        let pointer_path = dir.path().join("blobs/onboarding/retainer_signed.pdf.yaml");
        std::fs::write(
            &pointer_path,
            format!(
                "kind: agreement\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: \"2026-09-05T12:00:00Z\"\n  sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  size_bytes: 42\n",
                Uuid::now_v7()
            ),
        )
        .unwrap();

        let exit = super::notation_envelope_in(dir.path(), None, notation_id, false, false).await;
        assert_eq!(exit, ExitCode::SUCCESS);

        // The envelope id landed on the pointer the signed copy files
        // under, and the YAML re-parses with the UUID the schema wants.
        let stamped = model::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(&pointer_path).unwrap(),
        )
        .unwrap();
        assert_eq!(stamped.docusign_envelope_id, Some(envelope_id));
    }

    #[test]
    fn prepared_envelope_links_to_the_lawyer_sender_view() {
        let notation_id = Uuid::now_v7();
        assert_eq!(
            super::sender_view_url("https://navigator.example", notation_id),
            format!("https://navigator.example/app/lawyer/notations/{notation_id}/sender-view")
        );
    }

    /// LAW-270: a prepare holds a draft and never stamps a pointer — the
    /// document has not been dispatched, so there is no envelope to file.
    #[tokio::test(flavor = "current_thread")]
    async fn notation_envelope_prepare_creates_no_pointer_stamp() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let notation_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/notations/{notation_id}/signature")))
            .and(body_json(serde_json::json!({ "prepare": true })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation_id,
                "state": "lawyer_review__done",
                "signature_request_id": Uuid::now_v7().to_string(),
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("blobs/onboarding")).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {server_uri}\n  name: acme\n"),
        )
        .unwrap();
        let pointer_path = dir.path().join("blobs/onboarding/retainer_signed.pdf.yaml");
        std::fs::write(
            &pointer_path,
            format!(
                "kind: agreement\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: \"2026-09-05T12:00:00Z\"\n  sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  size_bytes: 42\n",
                Uuid::now_v7()
            ),
        )
        .unwrap();

        let exit = super::notation_envelope_in(dir.path(), None, notation_id, true, false).await;
        assert_eq!(exit, ExitCode::SUCCESS);

        let unstamped = model::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(&pointer_path).unwrap(),
        )
        .unwrap();
        assert_eq!(unstamped.docusign_envelope_id, None);
    }

    #[tokio::test]
    async fn signing_placements_follow_the_pdf_redirect_without_forwarding_the_site_token() {
        let site = MockServer::start().await;
        let notation_id = Uuid::new_v4();
        let pdf = pdf::render(concat!(
            "nlsig-client-signature-1 nlsig-client-date-1",
            "#pagebreak()",
            "nlsig-firm-signature-1 nlsig-firm-date-1",
        ))
        .unwrap();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/lawyer/notations/{notation_id}/documents/document"
            )))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(307).insert_header("location", "/signed-pdf"))
            .expect(1)
            .mount(&site)
            .await;
        Mock::given(method("GET"))
            .and(path("/signed-pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(pdf.clone()))
            .expect(1)
            .mount(&site)
            .await;

        let base = site.uri();
        let client = super::authenticated_client_builder(&base)
            .unwrap()
            .build()
            .unwrap();
        let downloaded = super::fetch_notation_document(&client, &base, "test-token", notation_id)
            .await
            .unwrap();
        let report = super::signature_placements(&downloaded).unwrap();
        assert_eq!(report.pdf_sha256, model::documents::sha256_hex(&pdf));
        assert_eq!(report.measured.fields.len(), 4);
        let requests = site.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].headers.get("authorization").is_none());
    }

    /// LAW-326: `notation envelope status` reads the REST status door —
    /// the durable signature record the prepare/send flow maintains and
    /// the webhook stamps — and exits successfully both when an envelope
    /// is out and when there is none yet. A status read never creates
    /// anything, so only the GET is expected.
    #[tokio::test(flavor = "current_thread")]
    async fn notation_envelope_status_reads_the_rest_door() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let notation_id = Uuid::now_v7();
        let envelope_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{notation_id}/signature")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation_id,
                "signature_request_id": envelope_id.to_string(),
                "provider": "docusign",
                "state": "requested",
                "signers": [
                    {"role": "client", "signed": true},
                    {"role": "firm", "signed": false}
                ],
                "sender_view_href": format!("/app/lawyer/notations/{notation_id}/sender-view"),
            })))
            .expect(2)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {server_uri}\n  name: acme\n"),
        )
        .unwrap();

        let exit = super::notation_envelope_status_in(dir.path(), None, notation_id).await;
        assert_eq!(exit, ExitCode::SUCCESS);
        let empty = tempfile::tempdir().unwrap();
        let exit =
            super::notation_envelope_status_in(empty.path(), Some(&server_uri), notation_id).await;
        assert_eq!(exit, ExitCode::SUCCESS);
    }

    /// LAW-326: a notation that has never prepared or sent reports its
    /// emptiness and still succeeds — a status read is informational,
    /// never an error and never a create.
    #[tokio::test(flavor = "current_thread")]
    async fn notation_envelope_status_says_so_when_no_envelope_exists() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::new(&server_uri);
        let project_id = Uuid::now_v7();
        let notation_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{notation_id}/signature")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation_id
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {server_uri}\n  name: acme\n"),
        )
        .unwrap();

        let exit = super::notation_envelope_status_in(dir.path(), None, notation_id).await;
        assert_eq!(exit, ExitCode::SUCCESS);
    }

    #[test]
    fn notation_status_names_the_render_letterhead_and_a_stale_reason() {
        let render: super::RenderProvenance = serde_json::from_value(serde_json::json!({
            "source_revision": "abc1234",
            "brand_key": "daybridge",
            "letterhead_revision": "rev-1",
            "rendered_at": "2026-12-10T01:00:00+00:00",
        }))
        .unwrap();
        assert_eq!(
            super::render_line(&render),
            "rendered 2026-12-10T01:00:00+00:00 from source abc1234 on the daybridge letterhead \
             (revision rev-1)"
        );
        let stale = super::RenderProvenance {
            stale: Some("rendered on neon, not daybridge".into()),
            ..render
        };
        assert!(super::render_line(&stale)
            .ends_with("— stale: rendered on neon, not daybridge; supersede it and re-render"));
    }

    async fn mount_acme_project(server: &MockServer) -> Uuid {
        let project = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": "acme"}
            ])))
            .mount(server)
            .await;
        project
    }

    /// The placements report reads the stored PDF and names every way the
    /// provider's draft disagrees with it, in both JSON and text.
    #[tokio::test]
    async fn envelope_placements_compare_the_stored_pdf_with_the_provider_draft() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let notation_id = Uuid::now_v7();
        let pdf =
            pdf::render("nlsig-client-signature-1 nlsig-client-date-1 nlsig-firm-signature-1")
                .unwrap();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/lawyer/notations/{notation_id}/documents/document"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(pdf))
            .mount(&server)
            .await;
        let field = |role: Option<&str>, field: &str, anchor: Option<&str>| {
            serde_json::json!({
                "role": role, "field": field, "anchor": anchor,
                "document_id": "1", "page": 1, "x": 80, "y": 180
            })
        };
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{notation_id}/signature")))
            .and(query_param("placements", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": notation_id,
                "provider_placements": {
                    "envelope_id": "synthetic-envelope",
                    "fields": [
                        field(Some("firm"), "signature", Some("nlsig-client-signature-1")),
                        field(Some("client"), "date", Some("nlsig-client-date-1")),
                        field(Some("client"), "date", Some("nlsig-client-date-1")),
                        field(Some("client"), "initials", Some("nlsig-extra-1")),
                        field(None, "note", None),
                    ]
                }
            })))
            .mount(&server)
            .await;

        for json in [true, false] {
            assert_eq!(
                super::notation_envelope_placements(Some(&base), notation_id, json).await,
                ExitCode::SUCCESS
            );
        }
    }

    #[tokio::test]
    async fn envelope_void_refuses_a_notation_without_an_envelope_and_voids_one_with() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let (unsent, sent, refused) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let envelope = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{unsent}/signature")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "notation_id": unsent })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{sent}/signature")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "notation_id": sent, "signature_request_id": envelope.to_string()
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/notations/{refused}/signature")))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/void")))
            .and(body_json(
                serde_json::json!({ "reason": "client withdrew" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelope_id": envelope, "state": "voided"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let void = |id| super::notation_envelope_void(Some(&base), id, "client withdrew");
        assert_eq!(void(unsent).await, ExitCode::FAILURE);
        assert_eq!(void(refused).await, ExitCode::FAILURE);
        assert_eq!(void(sent).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn supersede_requires_the_site_to_confirm_the_supersession() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let (confirmed, unconfirmed, refused) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        for (id, response) in [
            (
                confirmed,
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "notation_id": confirmed.to_string(),
                    "superseded_at": "2026-12-01T00:00:00Z"
                })),
            ),
            (
                unconfirmed,
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "notation_id": unconfirmed.to_string()
                })),
            ),
            (
                refused,
                ResponseTemplate::new(409).set_body_string("already superseded"),
            ),
        ] {
            Mock::given(method("POST"))
                .and(path(format!("/app/api/notations/{id}/supersession")))
                .respond_with(response)
                .mount(&server)
                .await;
        }
        let supersede = |id| super::notation_supersede(Some(&base), id);
        assert_eq!(supersede(confirmed).await, ExitCode::SUCCESS);
        assert_eq!(supersede(unconfirmed).await, ExitCode::from(2));
        assert_eq!(supersede(refused).await, ExitCode::from(2));
    }

    #[tokio::test]
    async fn onboarding_agreements_list_each_reference_in_json_and_text() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        Mock::given(method("GET"))
            .and(path("/app/api/onboarding-agreements"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"project": "acme", "title": "Engagement", "state": "sent",
                 "notation_id": Uuid::now_v7(), "document_id": null, "envelope_id": null},
                {"project": "acme", "title": "Retainer", "state": "signed",
                 "notation_id": null, "document_id": Uuid::now_v7(), "envelope_id": null},
                {"project": "acme", "title": "Waiver", "state": "draft",
                 "notation_id": null, "document_id": null, "envelope_id": null}
            ])))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/onboarding-agreements"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        for json in [true, false, false] {
            assert_eq!(
                super::onboarding_agreements(Some(&base), json).await,
                ExitCode::SUCCESS
            );
        }
    }

    /// The pre-flight fails on never-started work, a stale review state, or
    /// a stale template, and passes a board with none of them.
    #[tokio::test]
    async fn project_notations_preflight_fails_only_on_stale_or_unstarted_work() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let project = mount_acme_project(&server).await;
        let fresh = chrono::Utc::now().to_rfc3339();
        let row = |state: &str, at: Option<&str>| super::ProjectNotationRow {
            template_code: "retainer".into(),
            notation_id: Some(Uuid::now_v7().to_string()),
            current_state: Some(state.into()),
            workflow_states: vec!["lawyer_review".into(), "signed".into()],
            state_entered_at: [("lawyer_review".to_string(), "2026-12-01".to_string())]
                .into_iter()
                .collect(),
            last_transition_at: at.map(str::to_owned),
            ..Default::default()
        };
        let boards = [
            (vec![row("signed", Some(&fresh))], ExitCode::SUCCESS),
            (vec![row("lawyer_review", Some(&fresh))], ExitCode::SUCCESS),
            (
                vec![row("lawyer_review", Some("2020-01-01T00:00:00Z"))],
                ExitCode::from(2),
            ),
            (vec![row("reask__client_1", None)], ExitCode::from(2)),
            (
                vec![super::ProjectNotationRow {
                    template_code: "letter".into(),
                    workflow_states: vec!["lawyer_review".into()],
                    ..Default::default()
                }],
                ExitCode::from(2),
            ),
        ];
        let stale_after = chrono::Duration::days(7);
        for (rows, expected) in boards {
            let mounted = Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/projects/{project}/notation-inventory"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_json(&rows))
                .mount_as_scoped(&server)
                .await;
            for json in [false, true] {
                assert_eq!(
                    super::project_notations(Some(&base), "acme", stale_after, json).await,
                    expected
                );
            }
            drop(mounted);
        }
    }

    #[tokio::test]
    async fn a_local_draft_review_opens_a_counsel_only_run_or_reports_the_refusal() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let dir = tempfile::tempdir().unwrap();
        let draft = dir.path().join("engagement_letter.md");
        std::fs::write(&draft, "# Engagement letter\n").unwrap();
        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/draft"))
            .and(body_json(serde_json::json!({
                "slug": "engagement-letter", "code": "engagement_letter",
                "source": "# Engagement letter\n", "counsel_only": true
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": Uuid::now_v7(), "path": "/app/lawyer/drafts/preview", "notation_id": null
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/draft"))
            .respond_with(
                ResponseTemplate::new(422).set_body_string("missing title\nunknown field"),
            )
            .mount(&server)
            .await;
        let review = || super::review_local_notation_draft(&draft, Some("acme"), Some(&base));
        assert_eq!(review().await, ExitCode::SUCCESS);
        assert_eq!(review().await, ExitCode::from(2));
        assert_eq!(
            super::review_local_notation_draft(&draft, Some("Not A Code"), Some(&base)).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn dropbox_sign_verification_sends_the_pdf_digest_and_refuses_a_non_pdf() {
        #[derive(clap::Parser)]
        struct Review {
            #[command(flatten)]
            review: crate::matter_site::DropboxSignReview,
        }
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let project = mount_acme_project(&server).await;
        let asset = Uuid::now_v7();
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("signed.pdf");
        std::fs::write(&pdf, b"%PDF-1.7 synthetic").unwrap();
        let text = dir.path().join("signed.txt");
        std::fs::write(&text, b"not a pdf").unwrap();
        let Review { review } = clap::Parser::parse_from([
            "review",
            "--request-id",
            "synthetic-request",
            "--account-email",
            "firm@example.com",
            "--client-email",
            "client@example.com",
            "--signed-on",
            "2026-12-01",
        ]);
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/{asset}/verify-dropbox-sign"
            )))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "request_id": "synthetic-request",
                "sha256": model::documents::sha256_hex(b"%PDF-1.7 synthetic"),
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"verified": false})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let verify =
            |file| super::document_verify_dropbox_sign(Some(&base), "acme", asset, file, &review);
        assert_eq!(verify(&text).await, ExitCode::from(2));
        assert_eq!(verify(&pdf).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn import_records_sums_the_counts_of_every_chunk() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "created": 1, "unchanged": 1
            })))
            .mount(&server)
            .await;
        let records = [
            serde_json::json!({"name": "Example One"}),
            serde_json::json!({"name": "Example Two"}),
        ];
        let counts = super::import_records(Some(&base), "Person", &["name"], &records)
            .await
            .unwrap();
        assert_eq!((counts.created, counts.unchanged), (1, 1));
    }

    #[tokio::test]
    async fn matter_delete_dry_run_previews_without_deleting() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let project = mount_acme_project(&server).await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/pitch-deletion")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "acme", "closed_at": "2026-12-01T00:00:00Z", "deadlines": 0, "tasks": 1
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        assert_eq!(
            super::matter_delete(Some(&base), "acme", true).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn service_and_jurisdiction_use_the_project_doors() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/service")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project}/jurisdiction")))
            .and(body_json(serde_json::json!({ "code": "us-nv" })))
            .respond_with(ResponseTemplate::new(204))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/projects/{project}/jurisdiction")))
            .respond_with(ResponseTemplate::new(422))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        assert!(client.list_service().await.unwrap().is_empty());
        client.put_jurisdiction("us-nv").await.unwrap();
        assert!(client.put_jurisdiction("us-nv").await.is_err());
    }

    #[tokio::test]
    async fn firm_inventory_and_handoff_preview_read_their_project_doors() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let recipient = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .and(query_param("firm_inventory", "true"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "documents": [] })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/handoffs")))
            .and(query_param("recipient_person_id", recipient.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "documents": 2 })),
            )
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        assert!(client.list_firm_documents().await.unwrap().is_empty());
        assert_eq!(
            client.handoff_preview(recipient).await.unwrap()["documents"],
            2
        );
    }

    /// A refused create or merge exits non-zero with the server's message.
    #[tokio::test]
    async fn person_create_and_merge_refusals_exit_nonzero() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _credentials = CredentialsEnv::new(&base);
        let firm = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                { "id": firm, "name": "Example Practice" }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{firm}/people")))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "message": "a Person already uses that email"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/people/merge"))
            .respond_with(ResponseTemplate::new(422).set_body_string("not mergeable"))
            .mount(&server)
            .await;
        let created = super::create_person(
            Some(base.clone()),
            "Example Practice",
            "Example Person",
            "person@example.com",
            "lawyer",
        )
        .await;
        assert_eq!(created, ExitCode::from(2));
        let merged = super::merge_people(Some(base), "keep@example.com", "drop@example.com").await;
        assert_eq!(merged, ExitCode::from(2));
    }

    #[test]
    fn archiving_outside_a_repository_names_the_git_failure() {
        let dir = tempfile::tempdir().unwrap();
        let error = super::git_head_commit_sha(dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("git rev-parse HEAD failed"), "{error}");
        let error = super::git_archive_zip(dir.path(), "0000000")
            .unwrap_err()
            .to_string();
        assert!(error.contains("git archive failed"), "{error}");
    }

    #[tokio::test]
    async fn a_directory_upload_of_a_missing_folder_files_nothing() {
        let server = MockServer::start().await;
        let missing = tempfile::tempdir().unwrap().path().join("missing");
        let exit = super::document_upload_directory(
            Some(&server.uri()),
            "acme",
            &missing,
            "letter",
            None,
            None,
            None,
            None,
            &DocumentExecution::default(),
            None,
        )
        .await;
        assert_eq!(exit, ExitCode::from(2));
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn seed_documents_skip_folders_and_other_files_and_sort_by_model_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Person.yaml")).unwrap();
        std::fs::write(dir.path().join("README"), "notes").unwrap();
        std::fs::write(dir.path().join("Entity.txt"), "ignored").unwrap();
        std::fs::write(dir.path().join("Entity.yml"), "[]").unwrap();
        std::fs::write(dir.path().join("Person.yaml.yaml"), "[]").unwrap();
        let error = super::seed_documents_in(dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not a supported"), "{error}");
        std::fs::remove_file(dir.path().join("Person.yaml.yaml")).unwrap();
        std::fs::write(dir.path().join("Address.yaml"), "[]").unwrap();
        let found: Vec<_> = super::seed_documents_in(dir.path())
            .unwrap()
            .into_iter()
            .map(|(model, path)| (model, path.file_name().unwrap().to_owned()))
            .collect();
        assert_eq!(
            found,
            [
                (model::seed::SeedModel::Entity, "Entity.yml".into()),
                (model::seed::SeedModel::Address, "Address.yaml".into()),
            ]
        );
        assert!(super::seed_documents_in(&dir.path().join("absent")).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn the_people_lookup_names_a_refusal_and_an_unreachable_host() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(403).set_body_string("not yours\nmore"))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let error = find_visible_person(&client, &server.uri(), "t", "c@example.com")
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "list people failed: 403 Forbidden: not yours"
        );
        assert!(
            find_visible_person(&client, "http://127.0.0.1:1", "t", "c@example.com")
                .await
                .is_err()
        );
    }

    fn head_conflict(sha: char) -> serde_json::Value {
        serde_json::json!({
            "error": "head_conflict",
            "current": {"asset_id": Uuid::from_u128(5), "version": 2, "sha256": sha.to_string().repeat(64)}
        })
    }

    async fn upload_note(
        client: &DocumentClient,
    ) -> anyhow::Result<model::document_pointers::DocumentPointer> {
        client
            .upload_bytes("note.txt", b"note", "memo", None, None, None, None, None)
            .await
    }

    #[tokio::test]
    async fn an_upload_restarts_once_on_a_head_conflict_and_then_stops() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let documents = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .respond_with(ResponseTemplate::new(404).set_body_string("no chain"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&documents))
            .respond_with(ResponseTemplate::new(409).set_body_json(head_conflict('b')))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&documents))
            .respond_with(ResponseTemplate::new(201).set_body_json(pointer_json(b"note")))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let pointer = upload_note(&client).await.unwrap();
        assert_eq!(pointer.current_version.version, 1);
        let posts: Vec<serde_json::Value> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method == "POST")
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert!(posts[0].get("expected_head").is_none());
        assert_eq!(posts[1]["expected_head"]["version"], 2);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&documents))
            .respond_with(ResponseTemplate::new(409).set_body_json(head_conflict('c')))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = upload_note(&client).await.unwrap_err().to_string();
        assert!(error.contains("conflicted again"), "{error}");
        assert!(error.contains(&format!(
            "{} v2 sha256:{}",
            Uuid::from_u128(5),
            "c".repeat(64)
        )));
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&documents))
            .respond_with(
                ResponseTemplate::new(409)
                    .set_body_json(serde_json::json!({"error": "head_conflict"})),
            )
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        let error = upload_note(&client).await.unwrap_err().to_string();
        assert!(
            error.contains("expected no head, the server's current head is no head"),
            "{error}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slugless_repair_and_reslug_commands_connect_to_the_named_matter() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _env = CredentialsEnv::new(&base);
        let project_id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project_id}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        assert_eq!(
            super::document_slugless(Some(&base), "acme", true, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::document_slugless(Some(&base), "acme", false, true).await,
            ExitCode::SUCCESS
        );
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(
            super::document_reslug(
                Some(&base),
                "acme",
                Uuid::now_v7(),
                "notes/a.txt",
                dir.path(),
                true,
                false,
            )
            .await,
            ExitCode::SUCCESS
        );
        let client = DocumentClient::for_validation(base.clone(), "test-token".into(), "acme")
            .await
            .unwrap();
        assert_eq!(client.base(), base);
        assert!(
            DocumentClient::for_validation(base, "test-token".into(), "other")
                .await
                .is_err()
        );
    }

    /// Without a checkout a reslug still sets the folder its new slug names;
    /// with one, a local move that cannot finish puts the live slug back.
    #[tokio::test]
    async fn a_reslug_settles_the_live_folder_or_restores_the_live_slug() {
        use crate::projects::test_forge;
        let server = MockServer::start().await;
        let project = Uuid::from_u128(1);
        let asset = Uuid::from_u128(2);
        test_forge::document(&server, project, asset, "Discovery/a.pdf", b"synthetic").await;
        let route = format!("/app/api/projects/{project}/documents/{asset}");
        let patched = |status: u16| {
            Mock::given(method("PATCH"))
                .and(path(route.clone()))
                .respond_with(ResponseTemplate::new(status).set_body_json(
                serde_json::json!({"slug": "a.pdf", "previous_slug": "b.pdf", "dry_run": false}),
            ))
        };
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let settle = |target: &'static str, dir: Option<std::path::PathBuf>| {
            let client = &client;
            async move {
                super::complete_reslug_checkout(client, asset, "a.pdf", target, dir.as_deref())
                    .await
            }
        };
        let bodies = || async {
            let requests = server.received_requests().await.unwrap();
            requests
                .iter()
                .filter(|request| request.method.as_str() == "PATCH")
                .map(|request| request.body_json().unwrap())
                .collect::<Vec<serde_json::Value>>()
        };
        settle("b.pdf", None).await.unwrap();
        assert!(bodies().await.is_empty());
        let restored = patched(200).mount_as_scoped(&server).await;
        settle("Discovery/a.pdf", None).await.unwrap();
        assert_eq!(bodies().await, [serde_json::json!({"folder": "Discovery"})]);

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("blobs")).unwrap();
        for name in ["a", "b"] {
            let pointer = dir.path().join(format!("blobs/{name}.pdf.yaml"));
            std::fs::write(pointer, "pointer").unwrap();
        }
        let checkout = || Some(dir.path().to_path_buf());
        let error = settle("b.pdf", checkout()).await.unwrap_err();
        assert!(error.to_string().contains("live identity was restored"));
        assert_eq!(bodies().await[1]["slug"], "a.pdf");
        drop(restored);
        patched(500).mount(&server).await;
        let error = settle("b.pdf", checkout()).await.unwrap_err();
        assert!(error.to_string().contains("could not be restored"));
        assert!(dir.path().join("blobs/a.pdf.yaml").is_file());
    }

    /// `--no-checkout` moves the live identity alone, from any folder.
    #[tokio::test]
    async fn a_reslug_without_a_checkout_moves_only_the_live_identity() {
        use crate::projects::{test_forge, test_login};
        let project = Uuid::from_u128(1);
        let asset = Uuid::from_u128(2);
        let (site, _login) =
            test_login::site(serde_json::json!([{"id": project, "code": "sample"}])).await;
        test_forge::document(&site, project, asset, "old.pdf", b"synthetic").await;
        let route = format!("/app/api/projects/{project}/documents/{asset}");
        let moved = serde_json::json!({
            "slug": "new.pdf", "previous_slug": "old.pdf", "dry_run": false
        });
        test_login::answer(&site, "PATCH", &route, 200, moved).await;
        let dir = tempfile::tempdir().unwrap();
        let host = site.uri();
        for dry_run in [false, true] {
            let exit = super::document_reslug(
                Some(&host),
                "sample",
                asset,
                "new.pdf",
                dir.path(),
                dry_run,
                true,
            )
            .await;
            assert_eq!(exit, ExitCode::SUCCESS);
        }
        let requests = site.received_requests().await.unwrap();
        let patch = requests.iter().find(|r| r.method.as_str() == "PATCH");
        let body: serde_json::Value = patch.unwrap().body_json().unwrap();
        assert_eq!(body["slug"], "new.pdf");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// A live reslug, and then a retirement, each land the matching Pointer
    /// change through a review of the Project checkout they ran in.
    #[tokio::test]
    async fn a_live_document_edit_lands_its_pointer_change_from_the_checkout() {
        use crate::projects::{test_forge, test_login};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_live_document_edit_lands_its_pointer_change_from_the_checkout"
        )) {
            return;
        }
        let forge = test_forge::TestForge::start("firm/sample").await;
        let project = Uuid::from_u128(1);
        let asset = Uuid::from_u128(2);
        let (site, _login) =
            test_login::site(serde_json::json!([{"id": project, "code": "sample"}])).await;
        test_forge::bind(&site, project, "sample", &forge.remote()).await;
        let live = test_forge::document(&site, project, asset, "old.pdf", b"synthetic").await;
        let document = format!("/app/api/projects/{project}/documents/{asset}");
        let moved = live.clone();
        Mock::given(method("PATCH"))
            .and(path(document.clone()))
            .respond_with(move |request: &wiremock::Request| {
                let body: serde_json::Value = request.body_json().unwrap();
                let slug = body["slug"].as_str().unwrap();
                if body["dry_run"] == false {
                    slug.clone_into(&mut moved.lock().unwrap());
                }
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "slug": slug, "previous_slug": "old.pdf", "dry_run": body["dry_run"]
                }))
            })
            .mount(&site)
            .await;
        let retired = live.clone();
        Mock::given(method("POST"))
            .and(path(format!("{document}/delete")))
            .respond_with(move |_: &wiremock::Request| {
                retired.lock().unwrap().clear();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"changed": true}))
            })
            .mount(&site)
            .await;
        let manifest = format!(
            "version: \"{}\"\nproject:\n  host: {}\n  name: sample\n",
            env!("CARGO_PKG_VERSION"),
            site.uri()
        );
        let root = forge.checkout("sample", &[("navigator.yaml", &manifest)]);
        crate::projects::document_check::run(&root, false, false)
            .await
            .unwrap();
        for args in [
            vec!["add", "-A"],
            vec!["commit", "--quiet", "-m", "File"],
            vec!["push", "--quiet", "origin", "main"],
        ] {
            crate::projects::lifecycle::git_text(&root, &args).unwrap();
        }
        let base = site.uri();
        let host = Some(base.as_str());
        let on_main = |path: &str| test_forge::holds(&forge.bare, &forge.main(), path);
        let reslug = |code: &'static str| {
            super::document_reslug(host, code, asset, "new.pdf", &root, false, false)
        };
        assert_eq!(reslug("sample").await, ExitCode::SUCCESS);
        assert!(on_main("blobs/new.pdf.yaml") && !on_main("blobs/old.pdf.yaml"));
        assert_eq!(forge.titles(), ["Move Project document Pointer"]);

        // The Pointer branch is not current main, so a second edit waits.
        assert_ne!(reslug("sample").await, ExitCode::SUCCESS);
        for args in [
            vec!["checkout", "--quiet", "main"],
            vec!["pull", "--quiet", "--ff-only", "origin", "main"],
        ] {
            crate::projects::lifecycle::git_text(&root, &args).unwrap();
        }
        std::env::set_current_dir(&root).unwrap();
        let retire = || super::document_retire(host, "sample", asset, false, true, false);
        assert_eq!(retire().await, ExitCode::SUCCESS);
        assert!(!on_main("blobs/new.pdf.yaml"));
        assert_eq!(forge.titles()[1], "Remove retired Project document Pointer");
    }

    #[tokio::test]
    async fn an_interrupted_reslug_is_checked_against_the_live_inventory() {
        let asset_id = Uuid::from_u128(11);
        let row = |slug: &str| {
            serde_json::json!([{"id": asset_id, "byte_size": 5, "sha256_hex": "a",
                "filename": "a.pdf", "kind": "memo", "visibility": "internal",
                "slug": slug, "inserted_at": "2026-10-01T00:00:00Z"}])
        };
        let outcome = |inventory: Option<serde_json::Value>| async move {
            let server = MockServer::start().await;
            let project_id = Uuid::now_v7();
            let document = format!("/app/api/projects/{project_id}/documents/{asset_id}");
            Mock::given(method("PATCH"))
                .and(path(&document))
                .and(body_json(serde_json::json!({
                    "slug": "notes/b.pdf", "reslug": true, "dry_run": true
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "slug": "notes/b.pdf", "previous_slug": "notes/a.pdf", "dry_run": true
                })))
                .mount(&server)
                .await;
            Mock::given(method("PATCH"))
                .and(path(&document))
                .respond_with(ResponseTemplate::new(502).set_body_string("gateway"))
                .mount(&server)
                .await;
            let listing = match inventory {
                Some(rows) => ResponseTemplate::new(200).set_body_json(rows),
                None => ResponseTemplate::new(500),
            };
            Mock::given(method("GET"))
                .and(path(format!("/app/api/projects/{project_id}/documents")))
                .respond_with(listing)
                .mount(&server)
                .await;
            let dir = tempfile::tempdir().unwrap();
            let client = DocumentClient::for_check_tests(server.uri(), project_id);
            reslug_with_local(&client, asset_id, "notes/b.pdf", dir.path(), false).await
        };
        let recovered = outcome(Some(row("notes/b.pdf"))).await.unwrap();
        assert_eq!(recovered["recovered_after_interruption"], true);
        let error = outcome(Some(row("notes/a.pdf")))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("document reslug failed: 502"), "{error}");
        let error = outcome(Some(row("notes/c.pdf")))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("neither at the old nor target slug"),
            "{error}"
        );
        let error = outcome(None).await.unwrap_err().to_string();
        assert!(error.contains("could not be checked"), "{error}");
    }

    #[tokio::test]
    async fn firm_resolution_refuses_a_shared_name_and_a_brandless_firm() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": Uuid::from_u128(1), "name": "Twin Practice"},
                {"id": Uuid::from_u128(2), "name": "twin practice"},
                {"id": Uuid::from_u128(3), "name": "Bare Practice"}
            ])))
            .mount(&server)
            .await;
        let error = super::resolve_firm(&server.uri(), "t", "Twin Practice", None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("more than one"), "{error}");
        let error = super::resolve_firm(&server.uri(), "t", "Bare Practice", Some("sample"))
            .await
            .unwrap_err();
        assert!(error.to_string().ends_with("wears: no brand"), "{error}");
        assert_eq!(
            super::resolve_firm(&server.uri(), "t", "Bare Practice", None)
                .await
                .unwrap(),
            Uuid::from_u128(3)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_live_project_patch_returns_the_drive_check_or_the_refusal() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _env = CredentialsEnv::new(&base);
        let accepted = Uuid::from_u128(21);
        let refused = Uuid::from_u128(22);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": accepted, "code": "acme"}, {"id": refused, "code": "beta"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{accepted}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(model::project_surfaces::DRIVE_FOLDER_CHECK_HEADER, "shared"),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{refused}")))
            .respond_with(ResponseTemplate::new(422).set_body_string("bad timezone\ndetail"))
            .mount(&server)
            .await;
        let mut fields = serde_json::Map::new();
        fields.insert("timezone".into(), "America/Los_Angeles".into());
        assert_eq!(
            super::patch_project_fields(&base, "acme", &fields)
                .await
                .unwrap()
                .as_deref(),
            Some("shared")
        );
        let error = super::patch_project_fields(&base, "beta", &fields)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "update live Project failed: 422 Unprocessable Entity: bad timezone"
        );
    }

    #[test]
    fn saved_answers_map_people_rows_picker_ids_and_plain_values() {
        use super::{saved_step_fields, StepCandidate, StepQuestion};

        let question = |answer_type: &str, candidates: Vec<StepCandidate>| StepQuestion {
            code: "q".into(),
            prompt: "Q?".into(),
            answer_type: answer_type.into(),
            candidates,
        };
        let yaml = |text: &str| serde_yaml::from_str::<serde_yaml::Value>(text).unwrap();
        let people = question("people_list", Vec::new());
        assert_eq!(
            saved_step_fields(&people, &yaml(r#"'[{"name": "Avery Example"}]'"#)).unwrap(),
            [("p0_name".to_string(), "Avery Example".to_string())]
        );
        let error = saved_step_fields(&people, &yaml("[{nickname: Ave}]")).unwrap_err();
        assert!(
            error.to_string().contains("unknown People row field"),
            "{error}"
        );

        let first = Uuid::from_u128(31);
        let second = Uuid::from_u128(32);
        let candidates = || {
            vec![
                StepCandidate {
                    id: first,
                    name: "First".into(),
                    email: String::new(),
                },
                StepCandidate {
                    id: second,
                    name: "Second".into(),
                    email: String::new(),
                },
            ]
        };
        let picker = question("entity", candidates());
        assert_eq!(
            saved_step_fields(&picker, &yaml("2")).unwrap(),
            [("id".to_string(), second.to_string())]
        );
        assert_eq!(
            saved_step_fields(&picker, &yaml(&format!("{{id: {first}}}"))).unwrap(),
            [("id".to_string(), first.to_string())]
        );
        assert_eq!(
            saved_step_fields(&picker, &yaml("plain words")).unwrap(),
            [("value".to_string(), "plain words".to_string())]
        );
        let person = question("person", candidates());
        assert_eq!(
            saved_step_fields(&person, &yaml("not an identifier")).unwrap(),
            [("value".to_string(), "not an identifier".to_string())]
        );
        let error = saved_step_fields(&person, &yaml("[1, 2]")).unwrap_err();
        assert!(error.to_string().contains("takes a scalar"), "{error}");
    }

    #[test]
    fn an_envelope_target_comes_from_the_host_or_a_complete_checkout_manifest() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            super::envelope_target(dir.path(), Some("https://site.example")),
            Some(("https://site.example".into(), None))
        );
        assert_eq!(super::envelope_target(dir.path(), None), None);
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: acme\n",
        )
        .unwrap();
        assert_eq!(super::envelope_target(dir.path(), None), None);
        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").unwrap();
        assert_eq!(super::envelope_target(dir.path(), None), None);
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: https://site.example\n  name: acme\n",
        )
        .unwrap();
        assert_eq!(
            super::envelope_target(dir.path(), None),
            Some(("https://site.example".into(), Some("acme".into())))
        );
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: https://site.example\n",
        )
        .unwrap();
        assert_eq!(super::envelope_target(dir.path(), None), None);
    }

    #[test]
    fn a_batch_resumes_only_after_a_completed_sign_in() {
        super::resumes_after(ExitCode::SUCCESS).unwrap();
        let stopped = super::resumes_after(ExitCode::from(2)).unwrap_err();
        assert!(stopped.to_string().contains("remaining files are unfiled"));
    }

    /// A host that serves no sign-in stops the batch before a browser opens.
    #[tokio::test]
    async fn a_batch_whose_sign_in_fails_leaves_the_rest_unfiled() {
        let server = MockServer::start().await;
        let stopped = super::pause_for_sign_in(server.uri()).await.unwrap_err();
        assert!(stopped.to_string().contains("sign-in did not complete"));
        let asked = server.received_requests().await.unwrap();
        assert_eq!(asked[0].url.path(), "/auth/cli/whoami");
    }

    #[test]
    fn a_confirmation_is_one_line_of_readable_text() {
        let mut typed = &b"delete sample\nnext line\n"[..];
        assert_eq!(super::read_answer(&mut typed).unwrap(), "delete sample\n");
        assert!(super::read_answer(&mut &[0xff_u8, b'\n'][..]).is_err());
    }

    /// Without git on the path a Project snapshot names the step it could not
    /// run.
    #[test]
    fn a_snapshot_without_git_names_the_failed_step() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_snapshot_without_git_names_the_failed_step"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", dir.path());
        let head = super::git_head_commit_sha(dir.path()).unwrap_err();
        assert!(head.to_string().starts_with("run git rev-parse HEAD in "));
        let archive = super::git_archive_zip(dir.path(), "HEAD").unwrap_err();
        assert!(archive.to_string().starts_with("run git archive "));
    }

    #[test]
    fn an_empty_draft_refusal_reports_nothing_invented() {
        let refusal =
            |body: &str| super::draft_push_refusal(reqwest::StatusCode::UNPROCESSABLE_ENTITY, body);
        assert!(!refusal(" \n\n").contains('\n'));
        assert!(refusal("line one\n\nline two\n").contains("line two"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_envelope_stamp_is_skipped_with_a_notice_when_it_cannot_be_placed() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let base = server.uri();
        let _env = CredentialsEnv::new(&base);
        let project_id = Uuid::from_u128(41);
        let listed = Uuid::from_u128(42);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project_id}/notation-inventory"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "template_code": "onboarding__letter", "notation_id": listed.to_string(),
                    "current_state": "SENT", "workflow_states": [], "state_entered_at": {},
                    "respondent_email": null, "signature_request_id": null,
                    "last_transition_at": null
                }])),
            )
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let envelope = |notation_id: Uuid, id: &str| super::NotationEnvelope {
            notation_id,
            state: "sent".into(),
            signature_request_id: id.into(),
        };
        let uuid = Uuid::from_u128(43).to_string();
        for (host, project, sent) in [
            (base.as_str(), "acme", envelope(listed, "fake-envelope-1")),
            (base.as_str(), "acme", envelope(Uuid::from_u128(44), &uuid)),
            (base.as_str(), "acme", envelope(listed, &uuid)),
            (base.as_str(), "absent", envelope(listed, &uuid)),
        ] {
            super::stamp_envelope_on_pointer(dir.path(), host, project, &sent).await;
        }
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        let broken = dir.path().join("blobs/onboarding/letter.pdf.yaml");
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(&broken, "not: [a pointer").unwrap();
        super::stamp_envelope_on_pointer(dir.path(), &base, "acme", &envelope(listed, &uuid)).await;
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "not: [a pointer");
    }

    /// A Draft published unchanged on origin/main is adopted with its exact
    /// source and commit; the deployment's answer is what the command prints.
    #[tokio::test]
    async fn envelope_adoption_posts_the_published_draft_and_its_commit() {
        let git = |dir: &std::path::Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.email=fixture@example.test",
                    "-c",
                    "user.name=Fixture",
                ])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "-q", "-b", "main"]);
        std::fs::create_dir(origin.path().join("drafts")).unwrap();
        let draft = "drafts/onboarding__letter.md";
        std::fs::write(origin.path().join(draft), "Synthetic engagement letter.\n").unwrap();
        git(origin.path(), &["add", "--", draft]);
        git(origin.path(), &["commit", "-qm", "Publish the Draft"]);
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().join("acme");
        git(
            checkout.path(),
            &["clone", "-q", origin.path().to_str().unwrap(), "acme"],
        );
        std::fs::write(root.join("navigator.yaml"), "project: acme\n").unwrap();
        let commit = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();

        let project_id = Uuid::from_u128(61);
        let envelope = Uuid::from_u128(62);
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project_id, "code": "acme"}
        ]))
        .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/envelope-adoptions"
            )))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "envelope_id": envelope,
                "template_code": "onboarding__letter",
                "source": "Synthetic engagement letter.\n",
                "commit_sha": commit.trim(),
            })))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(serde_json::json!({"adopted": true})),
            )
            .expect(1)
            .mount(&server)
            .await;
        super::adopt_envelope_in(&root, Some(&server.uri()), "acme", draft, envelope)
            .await
            .unwrap();

        std::fs::write(root.join(draft), "Edited locally.\n").unwrap();
        let error = super::adopt_envelope_in(&root, Some(&server.uri()), "acme", draft, envelope)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("differs from"), "{error}");
    }

    #[tokio::test]
    async fn envelope_adoption_requires_the_named_checkout_and_a_draft_path() {
        let dir = tempfile::tempdir().unwrap();
        let envelope = Uuid::from_u128(51);
        let adopt = |project: &'static str, draft: &'static str| {
            let root = dir.path().to_path_buf();
            async move { super::adopt_envelope_in(&root, None, project, draft, envelope).await }
        };
        assert!(adopt("acme", "drafts/letter.md").await.is_err());
        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").unwrap();
        let error = adopt("other", "drafts/letter.md").await.unwrap_err();
        assert!(
            error.to_string().contains("requested Project checkout"),
            "{error}"
        );
        for draft in [
            "letter.md",
            "drafts/.md",
            "drafts/a b.md",
            "drafts/letter.txt",
        ] {
            let root = dir.path().to_path_buf();
            let error = super::adopt_envelope_in(&root, None, "acme", draft, envelope)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("expected a Draft path"),
                "{draft}: {error}"
            );
        }
        assert!(adopt("acme", "drafts/onboarding__letter.md").await.is_err());
        assert_eq!(
            super::notation_request_changes(None, envelope, &[], None).await,
            ExitCode::from(2)
        );
        assert_eq!(
            super::notation_update(None, envelope, &[]).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::too_many_lines)]
    async fn machine_transcription_refuses_downloaded_bytes_that_differ_from_the_pointer() {
        let _lock = CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let host = server.uri();
        let _env = CredentialsEnv::new(&host);
        let project = Uuid::from_u128(61);
        let source_id = Uuid::from_u128(62);
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::write(
            root.join("navigator.yaml"),
            format!("project:\n  name: acme\n  host: {host}\n"),
        )
        .unwrap();
        let version = serde_json::json!({
            "version": 1, "asset_id": source_id, "created_at": "2026-12-01T00:00:00Z",
            "sha256": "a".repeat(64), "size_bytes": 4
        });
        let pointer = root.join("blobs/order.pdf.yaml");
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        std::fs::write(
            &pointer,
            serde_yaml::to_string(&serde_json::json!({
                "kind": "filing", "visibility": "internal", "current_version": version
            }))
            .unwrap(),
        )
        .unwrap();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"id": project, "code": "acme"}])),
            )
            .mount(&server)
            .await;
        let mut revision = version.clone();
        revision["filename"] = "order.pdf".into();
        revision["operative"] = true.into();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/revisions"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"kind": "filing", "revisions": [revision]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/acme/documents/{source_id}/download"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"other".to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            document_transcribe_from(root, &pointer, None).await,
            ExitCode::from(2)
        );

        // A reviewed transcript of the scan is filed without reading it again.
        let text = root.join("review.md");
        std::fs::write(&text, "Reviewed order text.").unwrap();
        let collection = format!("/app/api/projects/{project}/documents");
        Mock::given(method("POST"))
            .and(path(&collection))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "kind": "transcript",
                "transcript_quality": "proofread",
                "description": "Reviewed against the source scan."
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "transcript", "visibility": "internal", "current_version": version
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            document_transcribe_from(root, &pointer, Some(&text)).await,
            ExitCode::SUCCESS
        );
        // Without a host there is no deployment to file the text with.
        let bare = tempfile::tempdir().unwrap();
        std::fs::write(
            bare.path().join("navigator.yaml"),
            "project:\n  name: sample\n",
        )
        .unwrap();
        assert_eq!(
            document_transcribe_from(bare.path(), &pointer, Some(&text)).await,
            ExitCode::from(2)
        );
        std::fs::write(bare.path().join("navigator.yaml"), "project: sample\n").unwrap();
        assert_eq!(
            document_transcribe_from(bare.path(), &pointer, Some(&text)).await,
            ExitCode::from(2)
        );
        // A recording is never machine-read here.
        let recording = root.join("blobs/call.wav.yaml");
        std::fs::copy(&pointer, &recording).unwrap();
        assert_eq!(
            document_transcribe_from(root, &recording, None).await,
            ExitCode::from(2)
        );
        let other = root.join("blobs/notes.txt.yaml");
        std::fs::copy(&pointer, &other).unwrap();
        assert_eq!(
            document_transcribe_from(root, &other, None).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn uploads_refuse_lock_files_and_stray_envelope_ids_before_connecting() {
        let stray = DocumentExecution {
            envelope_id: Some(Uuid::from_u128(71)),
            ..DocumentExecution::default()
        };
        let upload = |file: &'static str, execution: DocumentExecution| async move {
            document_upload(
                Some("http://127.0.0.1:1"),
                "acme",
                std::path::Path::new(file),
                "memo",
                None,
                None,
                None,
                None,
                None,
                &execution,
                None,
            )
            .await
        };
        assert_eq!(
            upload("documents/~$memo.docx", DocumentExecution::default()).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            upload("documents/memo.pdf", stray.clone()).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            super::document_upload_directory(
                Some("http://127.0.0.1:1"),
                "acme",
                std::path::Path::new("documents"),
                "memo",
                None,
                None,
                None,
                None,
                &stray,
                None,
            )
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_directory_upload_reports_a_file_it_cannot_prepare() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("incoming")).unwrap();
        std::fs::write(root.path().join("incoming/ spaced.txt"), "x").unwrap();
        let exit = super::document_upload_directory_from(
            root.path(),
            Some("http://127.0.0.1:1"),
            "acme",
            std::path::Path::new("incoming"),
            "memo",
            None,
            None,
            None,
            None,
            &DocumentExecution::default(),
            None,
            &super::pause_for_sign_in,
        )
        .await;
        assert_ne!(exit, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn an_upload_over_a_deleted_head_carries_no_expected_head() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let documents = format!("/app/api/projects/{project_id}/documents");
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "memo",
                "revisions": [{"version": 1, "asset_id": Uuid::now_v7(),
                    "created_at": "2026-10-30T12:00:00Z", "sha256": "a".repeat(64),
                    "size_bytes": 4, "filename": "note.txt", "operative": false}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&documents))
            .respond_with(ResponseTemplate::new(201).set_body_json(pointer_json(b"note")))
            .expect(1)
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project_id);
        upload_note(&client).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let post = requests
            .iter()
            .find(|request| request.method == "POST")
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&post.body).unwrap();
        assert!(body.get("expected_head").is_none());
    }

    #[tokio::test]
    async fn an_upload_refuses_a_misplaced_quality_and_a_landing_outside_its_checkout() {
        let upload = |root: std::path::PathBuf,
                      kind: &'static str,
                      quality: Option<&'static str>,
                      land: bool| async move {
            document_upload_from(
                &root,
                Some("https://navigator.example.com"),
                "acme",
                std::path::Path::new("documents/note.md"),
                kind,
                None,
                None,
                Some("text/markdown"),
                None,
                quality,
                &DocumentExecution::default(),
                None,
                land,
            )
            .await
        };
        let plain = tempfile::tempdir().unwrap();
        assert_ne!(
            upload(
                plain.path().to_path_buf(),
                "unclassified",
                Some("verified"),
                false
            )
            .await,
            std::process::ExitCode::SUCCESS
        );
        assert_ne!(
            upload(plain.path().to_path_buf(), "unclassified", None, true).await,
            std::process::ExitCode::SUCCESS
        );

        let checkout = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(checkout.path())
            .status()
            .unwrap()
            .success());
        let manifest = checkout.path().join("navigator.yaml");
        std::fs::write(&manifest, "project: another\nhost: navigator.example.com\n").unwrap();
        assert_ne!(
            upload(checkout.path().to_path_buf(), "unclassified", None, true).await,
            std::process::ExitCode::SUCCESS
        );
        std::fs::write(&manifest, "project: acme\nhost: other.example.com\n").unwrap();
        assert_ne!(
            upload(checkout.path().to_path_buf(), "unclassified", None, true).await,
            std::process::ExitCode::SUCCESS
        );
    }

    /// The failure and empty answers of each verb, one mock site per flow.
    mod outcomes {
        use super::super::*;
        use super::{
            git_fixture, head_conflict, pointer_json, session_json, CredentialsEnv, SIBLING_POINTER,
        };
        use crate::test_paths::run_in_subprocess;
        use serde_json::{json, Value};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        /// A loopback base that refuses every connection.
        const CLOSED: &str = "http://127.0.0.1:1";

        async fn answer(server: &MockServer, verb: &str, at: &str, status: u16, body: Value) {
            Mock::given(method(verb))
                .and(path(at))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(server)
                .await;
        }

        /// A mock site with a stored login and one visible Project, `acme`.
        async fn site() -> (MockServer, CredentialsEnv, Uuid) {
            let server = MockServer::start().await;
            let login = CredentialsEnv::new(&server.uri());
            let project = Uuid::now_v7();
            let projects = json!([{ "id": project, "code": "acme" }]);
            answer(&server, "GET", "/app/api/projects", 200, projects).await;
            (server, login, project)
        }

        /// A base that answers each of `bodies` in turn and then drops the
        /// next request without a response.
        async fn hangs_up_after(bodies: Vec<Value>) -> String {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                for body in bodies.iter().map(Some).chain([None]) {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    // Every request here is a small JSON object.
                    while !request.ends_with(b"}") {
                        let count = socket.read_buf(&mut request).await.unwrap();
                        assert!(count > 0, "the request ended early");
                    }
                    if let Some(body) = body.map(Value::to_string) {
                        let head = "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length:";
                        let response = format!("{head} {}\r\n\r\n{body}", body.len());
                        socket.write_all(response.as_bytes()).await.unwrap();
                    }
                    socket.shutdown().await.unwrap();
                }
            });
            base
        }

        fn expected_head() -> ExpectedHead {
            ExpectedHead {
                asset_id: Uuid::from_u128(4),
                version: 1,
                sha256: "a".repeat(64),
            }
        }

        async fn stream_note(client: &DocumentClient, expected: Option<&ExpectedHead>) -> String {
            let execution = DocumentExecution::default();
            let upload = client.upload_bytes_streaming(
                "note.txt", b"note", "memo", None, None, None, None, None, None, None, &execution,
                expected,
            );
            format!("{:#}", upload.await.unwrap_err())
        }

        #[tokio::test]
        async fn a_lost_document_request_names_the_address_and_what_is_unknown() {
            let project = Uuid::now_v7();
            let client = DocumentClient::for_check_tests(CLOSED, project);
            let asset = Uuid::now_v7();
            let revision = client.download_revision(asset).await.unwrap_err();
            assert!(revision.to_string().starts_with("GET http://127.0.0.1:1/"));
            let archive = client.download_authority_archive(asset).await.unwrap_err();
            assert!(archive.to_string().starts_with("GET http://127.0.0.1:1/"));
            let listed = client.list_documents().await.unwrap_err();
            assert!(listed.to_string().starts_with("GET http://127.0.0.1:1/"));
            let session = client.upload_session_status(asset).await.err().unwrap();
            assert!(session.to_string().starts_with("POST "), "{session:#}");
            let note = client.upload_bytes("n.txt", b"n", "memo", None, None, None, None, None);
            let buffered = note.await.unwrap_err();
            assert!(buffered.to_string().contains("upload outcome unknown"));
            let opened = stream_note(&client, None).await;
            assert!(opened.contains("session open outcome unknown"), "{opened}");
            let new = Some(&ReviewHead::NewDocument);
            assert!(client.expected_head_for_upload("n.txt", new).await.is_err());

            let session = Uuid::now_v7();
            let base = hangs_up_after(vec![session_json(session, 4, 0)]).await;
            let client = DocumentClient::for_check_tests(base, project);
            let chunk = stream_note(&client, None).await;
            assert!(chunk.contains("chunk 0 outcome unknown"), "{chunk}");
            let base = hangs_up_after(vec![session_json(session, 4, 4)]).await;
            let client = DocumentClient::for_check_tests(base, project);
            let complete = stream_note(&client, None).await;
            assert!(
                complete.contains("completion outcome unknown"),
                "{complete}"
            );
        }

        #[tokio::test]
        async fn a_streamed_revision_completes_only_against_the_head_it_expects() {
            let (server, _login, project) = site().await;
            let documents = format!("/app/api/projects/{project}/documents");
            let session = session_json(Uuid::now_v7(), 4, 4);
            let open = format!("{documents}/upload-session");
            answer(&server, "POST", &open, 201, session).await;
            let complete = format!("{open}/complete");
            answer(&server, "POST", &complete, 409, head_conflict('b')).await;
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let conflict = stream_note(&client, Some(&expected_head())).await;
            assert_eq!(conflict, "expected-head conflict on `note.txt`");
            let sent = super::only_body(&server, &complete).await;
            assert_eq!(sent["expected_head"]["sha256"], "a".repeat(64));

            answer(
                &server,
                "POST",
                &documents,
                409,
                json!({ "error": "deleted" }),
            )
            .await;
            let revisions = format!("{documents}/revisions");
            answer(&server, "GET", &revisions, 404, json!("no chain")).await;
            let refused = super::upload_note(&client).await.unwrap_err();
            assert!(refused.to_string().contains("document upload failed: 409"));
        }

        #[tokio::test]
        async fn a_seed_directory_without_documents_posts_nothing() {
            let (server, _login, _) = site().await;
            let dir = tempfile::tempdir().unwrap();
            let import = || {
                let host = Some(server.uri());
                seed_directory(
                    SeedCredential::Stored { host },
                    dir.path(),
                    SeedOptions::default(),
                )
            };
            assert_eq!(import().await, ExitCode::SUCCESS);
            assert!(server.received_requests().await.unwrap().is_empty());
            let file = dir.path().join("Person.yaml");
            std::fs::write(&file, [0xff, 0xfe]).unwrap();
            assert_eq!(import().await, ExitCode::from(2));
            assert!(server.received_requests().await.unwrap().is_empty());

            std::fs::write(&file, super::people_yaml(1)).unwrap();
            std::fs::copy(&file, dir.path().join("Person.yml")).unwrap();
            let documents = seed_documents_in(dir.path()).unwrap();
            let names: Vec<_> = documents.iter().map(|(_, path)| path.file_name()).collect();
            assert_eq!(names.first(), names.iter().min(), "{names:?}");
            answer(&server, "POST", "/app/api/seed", 422, json!({})).await;
            assert_ne!(import().await, ExitCode::SUCCESS);
        }

        #[tokio::test]
        async fn a_project_seed_names_its_project_and_a_refusal_stops_the_import() {
            let (server, _login, _) = site().await;
            answer(
                &server,
                "POST",
                "/app/api/seed",
                422,
                json!({ "error": "no" }),
            )
            .await;
            let options = SeedOptions {
                project: Some("acme"),
                ..SeedOptions::default()
            };
            let session = (server.uri(), "test-token".to_owned());
            let yaml = super::people_yaml(1);
            assert!(post_seed(&session, "person", &yaml, options).await.is_err());
            let sent = super::only_body(&server, "/app/api/seed").await;
            assert_eq!(sent["project"], "acme");

            let body = json!({ "message": "two logins" });
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(409).set_body_json(body))
                .mount(&server)
                .await;
            let host = Some(server.uri());
            let merged = merge_people(host, "a@example.test", "b@example.test").await;
            assert_eq!(merged, ExitCode::from(2));
        }

        #[test]
        fn a_receipt_needs_object_metadata_and_a_dns_probe_needs_a_host() {
            let receipt = json!({
                "amount_cents": 2750, "currency": "USD", "payee": "sample filing service",
                "category": "e_filing_service_fee", "transaction_id": "sample-transaction"
            });
            let execution = DocumentExecution {
                receipt: serde_json::from_value(receipt).ok(),
                ..DocumentExecution::default()
            };
            let mut body = json!({ "kind": "receipt", "metadata": "text" });
            let error = execution.add_to(&mut body).unwrap_err();
            assert!(error.to_string().contains("metadata must be an object"));
            assert!(preflight_dns("not a url", "/mint").is_ok());
            assert!(!is_case_alias(
                Path::new("absent.pdf"),
                Path::new("Absent.pdf")
            ));
        }

        /// A case-insensitive filesystem gives one file under both spellings.
        /// Elsewhere a hard link does, and its link count shows two names.
        #[test]
        fn a_new_spelling_of_the_same_file_moves_through_a_scratch_name() {
            let dir = tempfile::tempdir().unwrap();
            let [first, second] = ["notice.pdf", "Notice.pdf"].map(|name| dir.path().join(name));
            std::fs::write(&first, "bytes").unwrap();
            let linked = std::fs::hard_link(&first, &second).is_ok();
            assert_eq!(is_case_alias(&first, &second), !linked);

            let renamed = dir.path().join("renamed.pdf");
            rename_local_file(&first, &renamed, true).unwrap();
            assert!(!first.exists());
            assert_eq!(std::fs::read(&renamed).unwrap(), b"bytes");
        }

        /// A checkout for `acme` whose note.txt can be uploaded.
        fn checkout(host: &str) -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            let manifest = format!("project:\n  host: {host}\n  name: acme\n");
            std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
            std::fs::write(dir.path().join("note.txt"), "note").unwrap();
            dir
        }

        #[tokio::test]
        async fn a_landing_upload_takes_its_host_from_the_checkout() {
            let (server, _login, project) = site().await;
            let documents = format!("/app/api/projects/{project}/documents");
            answer(&server, "POST", &documents, 201, pointer_json(b"note")).await;
            let dir = checkout(&server.uri());
            let init = crate::projects::lifecycle::git(dir.path(), &["init", "--quiet"]).unwrap();
            assert!(init.status.success());
            let execution = DocumentExecution::default();
            let upload =
                |host: Option<String>, file: &'static str, quality: Option<&'static str>| {
                    let (root, execution) = (dir.path(), &execution);
                    async move {
                        document_upload_from(
                            root,
                            host.as_deref(),
                            "acme",
                            Path::new(file),
                            "unclassified",
                            None,
                            None,
                            None,
                            None,
                            quality,
                            execution,
                            None,
                            true,
                        )
                        .await
                    }
                };
            // The pointer is staged; without an origin the landing then fails.
            assert_eq!(upload(None, "note.txt", None).await, ExitCode::from(2));
            let host = Some(server.uri());
            assert_eq!(upload(host, "note.txt", None).await, ExitCode::from(2));
            let posts = server.received_requests().await.unwrap();
            let posts = posts.iter().filter(|sent| sent.method.as_str() == "POST");
            assert_eq!(posts.count(), 2);
            assert!(dir.path().join("blobs").is_dir());
            assert_eq!(
                upload(None, "note.txt", Some("machine")).await,
                ExitCode::from(2)
            );
        }

        #[tokio::test]
        async fn a_directory_upload_files_the_rest_when_one_pointer_slug_is_unusable() {
            let (server, _login, project) = site().await;
            let documents = format!("/app/api/projects/{project}/documents");
            answer(&server, "POST", &documents, 201, pointer_json(b"note")).await;
            let dir = checkout(&server.uri());
            let folder = dir.path().join("documents/exhibits");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("a.pdf"), "a").unwrap();
            std::fs::write(folder.join("b.pdf "), "b").unwrap();
            let blobs = dir.path().join("blobs/exhibits");
            std::fs::create_dir_all(&blobs).unwrap();
            std::fs::write(blobs.join("b.pdf .yaml"), SIBLING_POINTER).unwrap();
            let host = server.uri();
            let exit = document_upload_directory_from(
                dir.path(),
                Some(&host),
                "acme",
                Path::new("documents/exhibits"),
                "unclassified",
                None,
                None,
                None,
                None,
                &DocumentExecution::default(),
                None,
                &pause_for_sign_in,
            )
            .await;
            assert_eq!(exit, ExitCode::from(2));
        }

        #[tokio::test]
        async fn a_document_without_an_identity_is_neither_retired_nor_moved() {
            let (server, _login, project) = site().await;
            let documents = format!("/app/api/projects/{project}/documents");
            let (bare, archive) = (Uuid::now_v7(), Uuid::now_v7());
            let listed = json!([
                { "id": bare, "visibility": "internal", "byte_size": 4, "sha256_hex": "", "inserted_at": "2026-01-01T00:00:00Z" },
                {
                    "id": archive, "byte_size": 4, "sha256_hex": "", "inserted_at": "2026-01-01T00:00:00Z", "visibility": "internal",
                    "slug": "archive.zip", "kind": "closed_repository"
                }
            ]);
            answer(&server, "GET", &documents, 200, listed).await;
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let error = retire_document(&client, bare, true, false, None)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("no Document Identity to retire"),
                "{error:#}"
            );
            let error = retire_document(&client, archive, true, false, None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("archives cannot be retired"));

            let dir = tempfile::tempdir().unwrap();
            for (body, omitted) in [
                (json!({}), "omitted previous_slug"),
                (json!({ "previous_slug": "note.pdf" }), "omitted slug"),
            ] {
                let site = MockServer::start().await;
                Mock::given(method("PATCH"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&site)
                    .await;
                let client = DocumentClient::for_check_tests(site.uri(), project);
                let moved = reslug_with_local(&client, bare, "b.pdf", dir.path(), true).await;
                let error = moved.unwrap_err().to_string();
                assert!(error.contains(omitted), "{error}");
            }
        }

        #[test]
        fn a_local_move_that_cannot_finish_names_the_path_and_keeps_the_source() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            assert!(move_local_pointer(root, "a.pdf", "a.pdf")
                .unwrap()
                .is_none());
            std::fs::create_dir_all(root.join("blobs")).unwrap();
            std::fs::create_dir_all(root.join("documents")).unwrap();
            let pointer = root.join("blobs/a.pdf.yaml");
            std::fs::write(&pointer, "not a pointer").unwrap();
            std::fs::write(root.join("documents/a.pdf"), "a").unwrap();
            // A dangling link stands where each target folder has to be.
            for folder in ["blobs/filed", "documents/moved"] {
                std::os::unix::fs::symlink("absent", root.join(folder)).unwrap();
            }
            for target in ["filed/a.pdf", "moved/a.pdf"] {
                let error = move_local_pointer(root, "a.pdf", target).unwrap_err();
                assert!(error.to_string().starts_with("create "), "{error:#}");
                assert!(pointer.is_file() && root.join("documents/a.pdf").is_file());
            }

            let gone = tempfile::NamedTempFile::new_in(root).unwrap();
            std::fs::remove_file(gone.path()).unwrap();
            let target = root.join("blobs/b.pdf.yaml");
            assert!(rename_checkout_pointer(&pointer, &target, Some(gone)).is_err());
            assert!(pointer.is_file() && !target.exists());
        }

        /// A preview inside the checkout reads it without requiring a current
        /// main, and a Pointer that records another row is not the match.
        #[tokio::test]
        async fn a_previewed_edit_reads_the_checkout_it_would_change() {
            let (server, _login, project) = site().await;
            let dir = checkout(&server.uri());
            let init = crate::projects::lifecycle::git(dir.path(), &["init", "--quiet"]).unwrap();
            assert!(init.status.success());
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let root = document_edit_checkout(dir.path(), "acme", &client, true, false)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(root, dir.path().canonicalize().unwrap());

            std::fs::create_dir(root.join("blobs")).unwrap();
            std::fs::write(root.join("blobs/a.pdf.yaml"), SIBLING_POINTER).unwrap();
            let row: LiveDocumentSummary = serde_json::from_value(json!({
                "id": Uuid::now_v7(), "visibility": "internal", "byte_size": 4,
                "sha256_hex": "", "inserted_at": "2026-01-01T00:00:00Z", "slug": "a.pdf"
            }))
            .unwrap();
            let found = retirement_pointer(&root, &row, std::slice::from_ref(&row)).unwrap();
            assert_eq!(found, None);
        }

        #[test]
        fn a_nested_document_moves_to_a_root_level_slug_without_a_folder() {
            let dir = tempfile::tempdir().unwrap();
            let blobs = dir.path().join("blobs");
            std::fs::create_dir_all(&blobs).unwrap();
            std::fs::write(blobs.join("a.pdf.yaml"), SIBLING_POINTER).unwrap();
            let moved = checkout_move_placement(dir.path(), "a.pdf", "mail/a.eml").unwrap();
            assert!(moved.pointer_update.is_none());
            assert!(moved.target.starts_with("mail/"), "{}", moved.target);
            let error = checkout_move_placement(dir.path(), "a.pdf", "Case Timeline/a.pdf");
            let error = error
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(error.contains("does not name a matter folder"), "{error}");
        }

        #[tokio::test]
        async fn a_pitch_that_is_not_visible_is_not_previewed() {
            let (server, _login, _) = site().await;
            let host = server.uri();
            let error = delete_pitch(Some(&host), "absent", true, &mut std::io::empty())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("no visible matter"), "{error}");
        }

        #[tokio::test]
        async fn client_records_that_do_not_exist_are_named() {
            let (server, _login, _) = site().await;
            let base = server.uri();
            let client = reqwest::Client::new();
            let unread = resolve_existing_entity(&client, CLOSED, "t", "Widget Works").await;
            assert!(unread
                .unwrap_err()
                .to_string()
                .contains("/app/api/entities"));
            answer(&server, "GET", "/app/api/entities", 200, json!([])).await;
            answer(&server, "GET", "/app/api/entity-types", 200, json!([])).await;
            let entity = resolve_existing_entity(&client, &base, "t", "Widget Works").await;
            let entity = entity.unwrap_err().to_string();
            assert!(
                entity.contains("no entity named `Widget Works`"),
                "{entity}"
            );
            let human = human_entity_selection(&client, &base, "t", "Nevada").await;
            let human = human.unwrap_err().to_string();
            assert!(human.contains("no `Human` entity type"), "{human}");

            let garbled = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
                .mount(&garbled)
                .await;
            let error = resolve_existing_entity(&client, &garbled.uri(), "t", "Widget Works").await;
            assert_eq!(
                error.unwrap_err().to_string(),
                "parse GET /app/api/entities"
            );
        }

        /// The create door's redirect for `notation`, already existing or new.
        async fn redirect(server: &MockServer, notation: Uuid, existing: bool) {
            let step = format!("/app/lawyer/notations/{notation}/step");
            let mut response = ResponseTemplate::new(303)
                .insert_header("location", step.as_str())
                .insert_header(
                    "x-navigator-client-signature-warning",
                    "Verify the client contact before signature.",
                );
            if existing {
                response = response.insert_header("x-navigator-notation-existing", "1");
            }
            Mock::given(method("POST"))
                .and(path("/app/projects/acme/notations/new"))
                .respond_with(response)
                .mount(server)
                .await;
        }

        #[tokio::test]
        async fn a_checkout_draft_opens_its_notation_from_the_published_source() {
            if run_in_subprocess(concat!(
                module_path!(),
                "::a_checkout_draft_opens_its_notation_from_the_published_source"
            )) {
                return;
            }
            let (server, _login, project) = site().await;
            let host = server.uri();
            let (repo, _) = git_fixture();
            let git = |arguments: &[&str]| {
                crate::projects::lifecycle::git_text(repo.path(), arguments).unwrap()
            };
            let manifest = format!("project:\n  host: {host}\n  name: acme\n");
            std::fs::write(repo.path().join("navigator.yaml"), manifest).unwrap();
            std::fs::create_dir(repo.path().join("drafts")).unwrap();
            let draft = repo.path().join("drafts/retainer.md");
            std::fs::write(&draft, "First.\n").unwrap();
            git(&["add", "."]);
            git(&["commit", "--quiet", "-m", "first"]);
            let first = git(&["rev-parse", "HEAD"]);
            std::fs::write(&draft, "Second.\n").unwrap();
            git(&["commit", "--quiet", "-am", "second"]);
            git(&["branch", "-M", "main"]);
            git(&["remote", "add", "origin", repo.path().to_str().unwrap()]);
            std::env::set_current_dir(repo.path()).unwrap();

            let notation = Uuid::now_v7();
            redirect(&server, notation, true).await;
            let client = "prine@example.test";
            let create = |code: &'static str| {
                notation_create_on_project(Some(&host), code, client, "acme", None)
            };
            assert_eq!(create("retainer").await, ExitCode::SUCCESS);
            let sent = server.received_requests().await.unwrap();
            let form = String::from_utf8_lossy(&sent.last().unwrap().body).into_owned();
            assert!(form.contains("source=Second."), "{form}");
            assert_eq!(create("not a code").await, ExitCode::FAILURE);
            assert_eq!(server.received_requests().await.unwrap().len(), sent.len());

            let door = format!("/app/api/projects/{project}/notations");
            answer(
                &server,
                "POST",
                &door,
                422,
                json!({ "error": "no template" }),
            )
            .await;
            assert_eq!(create("catalog__letter").await, ExitCode::from(2));

            let mut rows = [ProjectNotationRow {
                template_code: "retainer".into(),
                template_source_commit_sha: Some(first),
                ..ProjectNotationRow::default()
            }];
            mark_checkout_stale_runs(repo.path(), "acme", &mut rows);
            assert!(rows[0].template_stale);
            println!("{}", notation_board(&rows));

            // The review verb reads the Project and host from the same checkout.
            let review = "/app/projects/acme/notations/draft";
            answer(&server, "POST", review, 422, json!("")).await;
            assert_eq!(
                review_local_notation_draft(&draft, None, None).await,
                ExitCode::from(2)
            );
            assert_eq!(
                super::only_body(&server, review).await["source"],
                "Second.\n"
            );
        }

        #[tokio::test]
        async fn an_unreachable_site_fails_each_notation_verb() {
            let _login = CredentialsEnv::new(CLOSED);
            let host = Some(CLOSED);
            let notation = Uuid::now_v7();
            let client = "prine@example.test";
            let created = notation_create(host, "retainer", client, "acme", None, None, None).await;
            assert_eq!(created, ExitCode::from(2));
            let voided = notation_envelope_void(host, notation, "duplicate").await;
            assert_eq!(voided, ExitCode::FAILURE);
            let request = reqwest::Client::new().get(CLOSED);
            let error = send_as(request, "t", "GET the test route")
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "GET the test route");
        }

        /// A prepared envelope opens its sender view; a site named outright
        /// sends without a Project Pointer to stamp.
        #[test]
        fn a_prepared_envelope_opens_for_review_and_a_named_site_stamps_nothing() {
            use std::os::unix::fs::PermissionsExt as _;
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_prepared_envelope_opens_for_review_and_a_named_site_stamps_nothing"
            )) {
                return;
            }
            let tools = tempfile::tempdir().unwrap();
            let opened = tools.path().join("opened");
            for opener in ["open", "xdg-open"] {
                let path = tools.path().join(opener);
                let script = format!("#!/bin/sh\necho \"$1\" > {}\n", opened.display());
                std::fs::write(&path, script).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::env::set_var("PATH", tools.path());
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                let (server, _login, _) = site().await;
                let notation = Uuid::now_v7();
                let envelope = json!({
                    "notation_id": notation, "signature_request_id": "synthetic", "state": "sent"
                });
                let signature = format!("/app/api/notations/{notation}/signature");
                answer(&server, "POST", &signature, 200, envelope).await;
                let host = server.uri();
                let dir = tempfile::tempdir().unwrap();
                for prepare in [true, false] {
                    let exit =
                        notation_envelope_in(dir.path(), Some(&host), notation, prepare, true);
                    assert_eq!(exit.await, ExitCode::SUCCESS);
                }
                let url = std::fs::read_to_string(&opened).unwrap();
                assert_eq!(url.trim(), sender_view_url(&host, notation));
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            });
        }

        #[tokio::test]
        async fn envelope_answers_that_do_not_parse_or_match_fail_their_verb() {
            let (server, _login, _) = site().await;
            let host = server.uri();
            let notation = Uuid::now_v7();
            let signature = format!("/app/api/notations/{notation}/signature");
            Mock::given(path(signature.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
                .up_to_n_times(3)
                .mount(&server)
                .await;
            Mock::given(path(format!("/app/api/notations/{notation}/envelope")))
                .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
                .mount(&server)
                .await;
            let host = Some(host.as_str());
            let dir = tempfile::tempdir().unwrap();
            let status = || notation_envelope_status_in(dir.path(), host, notation);
            assert_eq!(status().await, ExitCode::from(2));
            let voided = notation_envelope_void(host, notation, "duplicate").await;
            assert_eq!(voided, ExitCode::FAILURE);
            let sent = notation_envelope_in(dir.path(), host, notation, false, false).await;
            assert_eq!(sent, ExitCode::from(2));
            let nameless = dir.path().join("navigator.yaml");
            std::fs::write(&nameless, "project:\n  host: navigator.example.com\n").unwrap();
            assert_eq!(envelope_target(dir.path(), None), None);
            std::fs::remove_file(&nameless).unwrap();

            server.reset().await;
            let envelope = json!({
                "notation_id": notation, "signature_request_id": "synthetic", "state": "created",
                "signers": [{
                    "role": "client", "signed": false, "name": "Prine",
                    "email": "prine@example.test"
                }]
            });
            answer(&server, "GET", &signature, 200, envelope).await;
            assert_eq!(status().await, ExitCode::SUCCESS);

            let manifest = dir.path().join("navigator.yaml");
            std::fs::write(manifest, "project:\n  name: acme\n").unwrap();
            assert!(envelope_target(dir.path(), None).is_none());
        }

        #[tokio::test]
        async fn placement_reports_name_repeated_and_absent_anchors() {
            let (server, _login, _) = site().await;
            let notation = Uuid::now_v7();
            let repeated = pdf::render("nlsig-client-signature-2 nlsig-client-signature-2");
            Mock::given(path(format!(
                "/app/lawyer/notations/{notation}/documents/document"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(repeated.unwrap()))
            .mount(&server)
            .await;
            let signature = format!("/app/api/notations/{notation}/signature");
            answer(
                &server,
                "GET",
                &signature,
                200,
                json!({ "notation_id": notation }),
            )
            .await;
            let host = server.uri();
            let exit = notation_envelope_placements(Some(&host), notation, false).await;
            assert_eq!(exit, ExitCode::SUCCESS);
            let out = tempfile::tempdir().unwrap();
            let written = notation_document(Some(&host), notation, out.path()).await;
            assert_eq!(
                written,
                ExitCode::from(2),
                "a directory is not an output file"
            );
        }

        #[tokio::test]
        async fn notation_reads_print_reviewers_renders_and_unauthored_answers() {
            let (server, _login, _) = site().await;
            let host = server.uri();
            let notation = Uuid::now_v7();
            let review = format!("/app/lawyer/notations/{notation}/review");
            let body = json!({
                "state": "lawyer_review", "signature_request_id": "synthetic",
                "reviewer": { "name": "Counsel", "email": "counsel@example.test" },
                "render": { "source_revision": "abc" }
            });
            Mock::given(method("GET"))
                .and(path(review))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
            let status = notation_status(Some(&host), notation, false).await;
            assert_eq!(status, ExitCode::SUCCESS);

            let answers = format!("/app/api/notations/{notation}/answers");
            Mock::given(path(answers.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let row = json!([{
                "id": Uuid::now_v7(), "question_id": Uuid::now_v7(), "state_name": null,
                "value": "x", "source": "import", "authored_by_person_id": null
            }]);
            answer(&server, "GET", &answers, 200, row).await;
            for _ in 0..2 {
                let read = notation_answers(Some(&host), notation, false, None).await;
                assert_eq!(read, ExitCode::SUCCESS);
            }
        }

        #[test]
        fn a_picker_refuses_a_row_it_did_not_list() {
            let only = Uuid::now_v7();
            let question: StepQuestion = serde_json::from_value(json!({
                "code": "person__client", "prompt": "Who?", "answer_type": "person",
                "candidates": [{ "id": only }]
            }))
            .unwrap();
            let far = select_candidate(&question, "2").unwrap_err().to_string();
            assert!(far.ends_with("(1 option)"), "{far}");
            let other = select_candidate(&question, &Uuid::nil().to_string());
            let other = other.unwrap_err().to_string();
            assert!(other.contains("is not listed"), "{other}");
        }

        #[tokio::test]
        async fn a_filled_questionnaire_that_cannot_resume_names_the_refusal() {
            let (server, _login, _) = site().await;
            let notation = Uuid::now_v7();
            let step = format!("/app/lawyer/notations/{notation}/step");
            answer(
                &server,
                "POST",
                &step,
                500,
                json!({ "error": "worker down" }),
            )
            .await;
            let done = json!({ "state": "BEGIN", "question": null, "complete": true });
            answer(&server, "GET", &step, 200, done).await;
            let client = reqwest::Client::new();
            let saved = crate::answers_file::SavedAnswers::new();
            let base = server.uri();
            let resumed = prefill_from_saved_answers(&client, &base, "t", notation, &saved);
            let error = resumed.await.unwrap_err().to_string();
            assert!(error.contains("did not reach lawyer review"), "{error}");
        }

        /// A `409` that names no live head, and a completion the server
        /// refuses for another reason, each report the server's words.
        #[tokio::test]
        async fn a_completion_conflict_without_a_head_reports_the_refusal() {
            let server = MockServer::start().await;
            let project = Uuid::now_v7();
            let door = format!("/app/api/projects/{project}/documents/upload-session");
            let whole = session_json(Uuid::now_v7(), 4, 4);
            answer(&server, "POST", &door, 201, whole).await;
            let refusal = json!({ "error": "incomplete" });
            answer(&server, "POST", &format!("{door}/complete"), 409, refusal).await;
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let error = stream_note(&client, Some(&expected_head())).await;
            assert!(error.contains("completion failed: 409 Conflict"), "{error}");
        }

        /// A record the site refuses stops the import where it is.
        #[tokio::test]
        async fn a_refused_import_reports_what_was_committed() {
            let (server, _login, _) = site().await;
            let refusal = json!({ "error": "unknown field" });
            answer(&server, "POST", "/app/api/seed", 422, refusal).await;
            let host = server.uri();
            let records = [json!({ "name": "Sample" })];
            let error = import_records(Some(&host), "Person", &["name"], &records)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains("unknown field"), "{error:#}");
            let session = (host, "t".to_owned());
            let email = "client@example.test";
            let error = import_person_phone(&session, email, "+17025550100", "mobile", false)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains("unknown field"), "{error:#}");
        }

        #[test]
        fn a_refused_session_shows_the_detail_it_has() {
            let refused = |detail: &str| {
                SessionRefused {
                    detail: detail.into(),
                }
                .to_string()
            };
            let bare = "the deployment refused the session (401 Unauthorized)";
            assert_eq!(refused(""), bare);
            assert_eq!(refused("expired"), format!("{bare}: expired"));
        }

        /// A file the batch cannot read, or a quality its kind does not take,
        /// leaves the file unfiled and the batch unsuccessful.
        #[tokio::test]
        async fn a_directory_upload_files_nothing_it_cannot_prepare() {
            let (server, _login, project) = site().await;
            let host = server.uri();
            let dir = checkout(&host);
            std::fs::create_dir(dir.path().join("incoming")).unwrap();
            let file = dir.path().join("incoming/a.txt");
            std::fs::write(&file, "a").unwrap();
            let quality = |quality| {
                let (root, host) = (dir.path(), host.as_str());
                async move {
                    document_upload_directory_from(
                        root,
                        Some(host),
                        "acme",
                        Path::new("incoming"),
                        "memo",
                        None,
                        None,
                        None,
                        quality,
                        &DocumentExecution::default(),
                        None,
                        &pause_for_sign_in,
                    )
                    .await
                }
            };
            assert_eq!(quality(Some("proofread")).await, ExitCode::from(2));
            crate::files::chmod(&file, 0o000);
            assert_eq!(quality(None).await, ExitCode::from(2));
            let documents = format!("/app/api/projects/{project}/documents");
            let requests = server.received_requests().await.unwrap();
            assert!(requests
                .iter()
                .all(|request| request.url.path() != documents));
        }

        /// A document the site filed at another visibility than the one asked
        /// for is still filed.
        #[tokio::test]
        async fn an_upload_filed_at_another_visibility_succeeds() {
            let (server, _login, project) = site().await;
            let documents = format!("/app/api/projects/{project}/documents");
            answer(&server, "POST", &documents, 201, pointer_json(b"note")).await;
            let host = server.uri();
            let dir = checkout(&host);
            let exit = document_upload_from(
                dir.path(),
                Some(&host),
                "acme",
                &dir.path().join("note.txt"),
                "memo",
                Some("client"),
                None,
                None,
                None,
                None,
                &DocumentExecution::default(),
                None,
                false,
            )
            .await;
            assert_eq!(exit, ExitCode::SUCCESS);
            assert!(dir.path().join("blobs/note.txt.yaml").is_file());
        }

        /// A transcript needs the site its Project names, and a scan a reader
        /// can open.
        #[tokio::test]
        async fn a_scan_that_cannot_be_read_files_no_transcript() {
            let (server, _login, project) = site().await;
            let dir = checkout(&server.uri());
            let pointer = dir.path().join("blobs/order.pdf.yaml");
            std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
            let mut body = pointer_json(b"not a PDF");
            std::fs::write(&pointer, serde_yaml::to_string(&body).unwrap()).unwrap();
            let version = &mut body["current_version"];
            version["filename"] = "order.pdf".into();
            version["operative"] = true.into();
            let asset = version["asset_id"].as_str().unwrap().to_owned();
            let documents = format!("/app/api/projects/{project}/documents");
            let revisions = json!({ "kind": "filing", "revisions": [version] });
            answer(
                &server,
                "GET",
                &format!("{documents}/revisions"),
                200,
                revisions,
            )
            .await;
            let download = format!("/app/projects/acme/documents/{asset}/download");
            Mock::given(method("GET"))
                .and(path(&download))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"not a PDF".to_vec()))
                .expect(1)
                .mount(&server)
                .await;
            let transcribe = || document_transcribe_from(dir.path(), &pointer, None);
            assert_eq!(transcribe().await, ExitCode::from(2));
            let manifest = dir.path().join("navigator.yaml");
            std::fs::write(manifest, "project:\n  name: acme\n").unwrap();
            assert_eq!(transcribe().await, ExitCode::from(2));
            let requests = server.received_requests().await.unwrap();
            assert!(requests.iter().all(|request| request.method == "GET"));
        }

        /// A live reslug needs the Pointer it starts from.
        #[tokio::test]
        async fn a_reslug_without_its_source_pointer_is_refused_locally() {
            let client = DocumentClient::for_check_tests(CLOSED, Uuid::now_v7());
            let dir = tempfile::tempdir().unwrap();
            let error = verify_reslug_source(dir.path(), &client, "a.pdf", "b.pdf")
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("land the source Pointer"),
                "{error}"
            );
        }

        /// The live chain is already retired, so the error names the Pointer
        /// that still has to go.
        #[tokio::test]
        async fn a_retired_document_names_the_pointer_it_could_not_remove() {
            let (server, _login, project) = site().await;
            let dir = checkout(&server.uri());
            let pointer = dir.path().join("blobs/a.pdf.yaml");
            std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
            std::fs::write(&pointer, SIBLING_POINTER).unwrap();
            let asset = "0190a0a0-0000-7000-8000-000000000001";
            let documents = format!("/app/api/projects/{project}/documents");
            let row = json!({
                "id": asset, "slug": "a.pdf", "kind": "memo", "visibility": "internal",
                "byte_size": 5, "sha256_hex": "", "inserted_at": "2026-01-01T00:00:00Z"
            });
            answer(&server, "GET", &documents, 200, json!([row])).await;
            let retired = json!({ "changed": true });
            answer(
                &server,
                "POST",
                &format!("{documents}/{asset}/delete"),
                200,
                retired,
            )
            .await;
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let blobs = dir.path().join("blobs");
            crate::files::chmod(&blobs, 0o500);
            let id = asset.parse().unwrap();
            let error = retire_document(&client, id, false, true, Some(dir.path()))
                .await
                .unwrap_err();
            crate::files::chmod(&blobs, 0o700);
            assert_eq!(
                error.to_string(),
                format!(
                    "live chain retired; remove the Pointer at {}",
                    pointer.display()
                )
            );
        }

        /// Either half of a local move that fails leaves both files where the
        /// Pointer still finds them.
        #[test]
        fn a_local_move_into_a_locked_folder_restores_the_pair() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for folder in ["blobs", "documents"] {
                std::fs::create_dir(root.join(folder)).unwrap();
            }
            let pointer = root.join("blobs/a.pdf.yaml");
            std::fs::write(&pointer, "not a pointer").unwrap();
            let bytes = root.join("documents/a.pdf");
            std::fs::write(&bytes, "a").unwrap();
            for (locked, moving) in [
                ("documents", "move documents/a.pdf to documents/b.pdf"),
                ("blobs", "move blobs/a.pdf.yaml to blobs/b.pdf.yaml"),
            ] {
                crate::files::chmod(&root.join(locked), 0o500);
                let error = move_local_pointer(root, "a.pdf", "b.pdf").unwrap_err();
                crate::files::chmod(&root.join(locked), 0o700);
                assert_eq!(error.to_string(), moving);
                assert!(pointer.is_file() && bytes.is_file());
            }
            // A Pointer without local bytes has nothing else to put back.
            std::fs::remove_file(&bytes).unwrap();
            crate::files::chmod(&root.join("blobs"), 0o500);
            let error = move_local_pointer(root, "a.pdf", "b.pdf").unwrap_err();
            crate::files::chmod(&root.join("blobs"), 0o700);
            assert!(error.to_string().starts_with("move blobs/a.pdf.yaml"));
            let cause = anyhow!("no space left");
            let error = put_back(&root.join("absent"), &bytes, &cause).unwrap_err();
            let error = error.to_string();
            assert!(error.contains("documents/a.pdf after"), "{error}");
            assert!(error.ends_with("could not move: no space left"), "{error}");
        }

        /// A respelled file that cannot take its new name goes back to its
        /// old one, or is kept where the error says.
        #[test]
        fn a_respelled_file_is_never_lost() {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("Note.pdf");
            let absent = dir.path().join("absent/note.pdf");
            let staged = || {
                let scratch = tempfile::tempdir_in(dir.path()).unwrap();
                std::fs::write(scratch.path().join("move"), "note").unwrap();
                scratch
            };
            assert!(publish_staged(staged(), &absent, &source).is_err());
            assert_eq!(std::fs::read(&source).unwrap(), b"note");
            let scratch = staged();
            let retained = scratch.path().join("move");
            let error = publish_staged(scratch, &absent, &absent).unwrap_err();
            assert!(
                error
                    .to_string()
                    .ends_with(&format!("retained {}", retained.display())),
                "{error}"
            );
            assert_eq!(std::fs::read(&retained).unwrap(), b"note");
            let renamed = dir.path().join("note.txt");
            publish_staged(staged(), &renamed, &absent).unwrap();
            assert_eq!(std::fs::read(&renamed).unwrap(), b"note");
        }

        /// An envelope verb without `--host` needs the checkout to name both
        /// its site and its Project.
        #[tokio::test]
        async fn an_envelope_verb_needs_a_site() {
            let dir = tempfile::tempdir().unwrap();
            assert!(envelope_target(dir.path(), None).is_none());
            let manifest = dir.path().join("navigator.yaml");
            std::fs::write(&manifest, "project:\n  name: acme\n").unwrap();
            assert!(envelope_target(dir.path(), None).is_none());
            std::fs::write(&manifest, "project:\n  name: acme\n  host: a.example\n").unwrap();
            assert_eq!(
                envelope_target(dir.path(), None),
                Some(("a.example".into(), Some("acme".into())))
            );
            assert_eq!(
                notation_envelope_placements(None, Uuid::nil(), false).await,
                ExitCode::from(2)
            );
        }

        #[tokio::test]
        async fn a_draft_the_site_never_received_names_the_request() {
            let _login = CredentialsEnv::new(CLOSED);
            let error = create_notation_draft(Some(CLOSED), "acme", "letter", "letter", "Text.")
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("POST {CLOSED}/app/projects/acme/notations/draft")
            );
        }

        /// A state the workflow never enters shows a dash, not an empty dot.
        #[test]
        fn a_board_marks_a_state_the_workflow_does_not_have() {
            let row = |template: &str, state: &str| ProjectNotationRow {
                template_code: template.into(),
                notation_id: Some(Uuid::nil().to_string()),
                workflow_states: vec![state.into()],
                current_state: Some(state.into()),
                ..ProjectNotationRow::default()
            };
            let board = notation_board(&[row("letter", "drafted"), row("deed", "recorded")]);
            let cells: Vec<Vec<String>> = board
                .row_iter()
                .map(|row| {
                    let cells = row.cell_iter().take(2);
                    cells.map(|cell| cell.content().trim().to_owned()).collect()
                })
                .collect();
            assert_eq!(cells, [["●", "—"], ["—", "●"]]);
        }

        /// An answer the workflow wrote itself has no author.
        #[tokio::test]
        async fn an_answer_without_an_author_prints() {
            let (server, _login, _) = site().await;
            let notation = Uuid::now_v7();
            let answers = json!([{
                "id": Uuid::now_v7(), "question_id": Uuid::now_v7(), "state_name": null,
                "value": "Nevada", "source": "workflow", "authored_by_person_id": null
            }, {
                "id": Uuid::now_v7(), "question_id": Uuid::now_v7(), "state_name": null,
                "value": "Reno", "source": "lawyer", "authored_by_person_id": Uuid::now_v7()
            }]);
            let at = format!("/app/api/notations/{notation}/answers");
            answer(&server, "GET", &at, 200, answers).await;
            let host = server.uri();
            assert_eq!(
                notation_answers(Some(&host), notation, false, None).await,
                ExitCode::SUCCESS
            );
        }

        /// A Notation whose questionnaire the saved answers complete is
        /// created and carried on.
        #[tokio::test]
        async fn saved_answers_that_complete_the_questionnaire_finish_the_create() {
            let (server, _login, project) = site().await;
            let notation = Uuid::now_v7();
            let door = format!("/app/api/projects/{project}/notations");
            let created = json!({ "notation_id": notation });
            answer(&server, "POST", &door, 201, created).await;
            let step = format!("/app/lawyer/notations/{notation}/step");
            let complete = json!({ "state": "lawyer_review", "complete": true });
            answer(&server, "GET", &step, 200, complete).await;
            answer(&server, "POST", &step, 200, json!({})).await;
            let review = format!("/app/lawyer/notations/{notation}/review");
            let body = json!({
                "state": "lawyer_review", "signature_request_id": null,
                "reviewer": null, "render": { "source_revision": "abc" }
            });
            answer(&server, "GET", &review, 200, body).await;
            let dir = tempfile::tempdir().unwrap();
            let answers = dir.path().join("answers.yaml");
            std::fs::write(&answers, "state__venue: NV\n").unwrap();
            let exit = notation_create_on_project(
                Some(&server.uri()),
                "catalog__letter",
                "client@example.test",
                "acme",
                Some(&answers),
            )
            .await;
            assert_eq!(exit, ExitCode::SUCCESS);
            let requests = server.received_requests().await.unwrap();
            let steps = |requests: &[wiremock::Request]| {
                let step = |sent: &&wiremock::Request| sent.url.path() == step;
                requests.iter().filter(step).count()
            };
            assert!(steps(&requests) > 1);
            // With no saved answers the Notation is left at its first question.
            let exit = notation_create_on_project(
                Some(&server.uri()),
                "catalog__letter",
                "client@example.test",
                "acme",
                None,
            )
            .await;
            assert_eq!(exit, ExitCode::SUCCESS);
            let after = server.received_requests().await.unwrap();
            assert_eq!(steps(&after), steps(&requests));
        }

        /// A saved answer the question cannot take stops the prefill, and the
        /// Notation it opened stays to be resumed.
        #[tokio::test]
        async fn a_saved_answer_of_the_wrong_shape_stops_the_prefill() {
            let (server, _login, project) = site().await;
            let notation = Uuid::now_v7();
            let door = format!("/app/api/projects/{project}/notations");
            answer(
                &server,
                "POST",
                &door,
                201,
                json!({ "notation_id": notation }),
            )
            .await;
            let step = format!("/app/lawyer/notations/{notation}/step");
            let question = json!({ "state": "intake", "complete": false, "question": {
                "code": "people__heirs", "prompt": "Who?", "answer_type": "people_list"
            }});
            answer(&server, "GET", &step, 200, question).await;
            let dir = tempfile::tempdir().unwrap();
            let answers = dir.path().join("answers.yaml");
            std::fs::write(&answers, "people__heirs: 7\n").unwrap();
            let host = server.uri();
            let saved = crate::answers_file::load_answers_file(&answers).unwrap();
            let client = reqwest::Client::new();
            let error = prefill_from_saved_answers(&client, &host, "t", notation, &saved)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "read saved answer for `people__heirs`");
            let exit = notation_create_on_project(
                Some(&host),
                "catalog__letter",
                "client@example.test",
                "acme",
                Some(&answers),
            )
            .await;
            assert_eq!(exit, ExitCode::from(2));
            let requests = server.received_requests().await.unwrap();
            assert!(requests
                .iter()
                .all(|request| request.method == "GET" || request.url.path() == door));
        }

        /// Finishing the setup of a code that is taken points at the command
        /// that finishes an existing Project.
        #[tokio::test]
        async fn opening_a_project_under_a_taken_code_creates_nothing() {
            let (server, _login, _) = site().await;
            let host = server.uri();
            let exit = projects_create_with_checkout(
                Some(&host),
                "Acme",
                "acme",
                "Sample",
                "client@example.test",
                Some("Acme LLC"),
                None,
                None,
                true,
                None,
                None,
                None,
                crate::projects::setup::WorkspaceMode::Finish,
            )
            .await;
            assert_eq!(exit, ExitCode::from(2));
            let requests = server.received_requests().await.unwrap();
            assert!(requests.iter().all(|request| request.method == "GET"));
        }

        #[tokio::test]
        async fn two_contacts_with_one_email_leave_the_pdf_default_blank() {
            let (server, _login, project) = site().await;
            let at = format!("/app/api/projects/{project}");
            answer(&server, "GET", &at, 200, json!({ "id": project })).await;
            let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));
            let rows = json!([
                { "person_id": first, "is_client_dri": true },
                { "person_id": second, "is_client_dri": true }
            ]);
            answer(&server, "GET", &format!("{at}/participants"), 200, rows).await;
            for id in [first, second] {
                let person = json!({ "name": "Prine", "email": "prine@example.test" });
                answer(
                    &server,
                    "GET",
                    &format!("/app/api/people/{id}"),
                    200,
                    person,
                )
                .await;
            }
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let dir = tempfile::tempdir().unwrap();
            let manifest = "project:\n  name: acme\n  host: navigator.example.com\n  client_dri: prine@example.test\n";
            std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
            let manifest = crate::projects::manifest::read(dir.path()).unwrap();
            let placeholders = ["person__buyer"].into_iter().collect();
            let fields = client.pdf_store_defaults(&at, &manifest, &placeholders);
            assert_eq!(fields.await.unwrap(), std::collections::BTreeMap::new());

            // A pinned client contact settles which of the two is meant.
            server.reset().await;
            let pinned = json!({ "id": project, "client_dri_person_id": second });
            answer(&server, "GET", &at, 200, pinned).await;
            let rows = json!([
                { "person_id": first, "is_client_dri": true },
                { "person_id": second, "is_client_dri": true }
            ]);
            answer(&server, "GET", &format!("{at}/participants"), 200, rows).await;
            let person = json!({ "name": "Prine", "email": "prine@example.test" });
            let route = format!("/app/api/people/{second}");
            answer(&server, "GET", &route, 200, person).await;
            let fields = client.pdf_store_defaults(&at, &manifest, &placeholders);
            fields.await.unwrap();
            let asked = server.received_requests().await.unwrap();
            let first = format!("/app/api/people/{first}");
            assert!(asked.iter().any(|sent| sent.url.path() == route));
            assert!(asked.iter().all(|sent| sent.url.path() != first));
        }
    }
}
