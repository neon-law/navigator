//! `navigator downloads` — the legal files sitting in the lawyer's Downloads
//! folder.
//!
//! Mail that came through `navigator mail` is already filed; the files that
//! never came through mail sit in Downloads, unclassified and unfiled. This
//! verb family scans that folder, proposes a matter, kind, and conventional
//! `YYYY.MM.DD_name` slug for each candidate (LAW-196), files one candidate
//! through the same document door the browser uses, and reports what is
//! already on its matter. Filing refuses rather than guessing: a credential
//! is pointed at the keychain, a missing login or matter stops the upload,
//! and the original moves to the Trash only after the filed record's sha256
//! matches the local bytes.

use std::fmt::Write as _;
use std::fs::{File, Metadata};
use std::io::{Read, Seek};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use serde::Serialize;
use sha2::Digest;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum DownloadsCmd {
    /// List the files in a Downloads directory with their intake facts.
    Scan {
        /// Directory to sweep. Defaults to the platform's Downloads directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Only files modified on or after this ISO date, YYYY-MM-DD.
        #[arg(long)]
        since: Option<String>,
        /// Print one JSON array instead of tab-separated rows.
        #[arg(long)]
        json: bool,
    },
    /// Propose the matter, kind, and conventional slug for each candidate.
    Propose {
        /// Directory to sweep. Defaults to the platform's Downloads directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Only files modified on or after this ISO date, YYYY-MM-DD.
        #[arg(long)]
        since: Option<String>,
        /// Print one JSON array instead of prose blocks.
        #[arg(long)]
        json: bool,
        /// Navigator host. Defaults to the host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// File one local file onto a matter, verify the digest round-trips,
    /// then move the original to the Trash.
    File {
        /// The file to file.
        path: PathBuf,
        /// The Project code to file it onto.
        #[arg(long)]
        project: String,
        /// The document kind to file it as.
        #[arg(long)]
        kind: String,
        /// Keep the verified original at its current path for a packet or index that references it.
        #[arg(long)]
        keep_original: bool,
        /// The pointer slug. Defaults to the file's own name.
        #[arg(long)]
        slug: Option<String>,
        /// Navigator host. Defaults to the host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// Check which Downloads files match a filed document.
    Clean {
        /// Select files whose bytes match a filed document.
        #[arg(long)]
        already_filed: bool,
        /// Move verified matches to the Trash.
        #[arg(long, requires = "already_filed")]
        confirm: bool,
        /// Directory to sweep. Defaults to the platform's Downloads directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Restrict the check to one Project code.
        #[arg(long)]
        project: Option<String>,
        /// Navigator host. Defaults to the host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
}

/// One candidate's intake facts, as `scan` reports them.
#[derive(Debug, Serialize)]
struct Candidate {
    path: String,
    filename: String,
    sha256: String,
    content_type: &'static str,
    size_bytes: u64,
    modified_at: String,
    age_days: i64,
    /// The macOS provenance (`kMDItemWhereFroms`), or `null` when unknown —
    /// off macOS, or when the file carries no download record.
    where_froms: Option<Vec<String>>,
    /// The triage verdict the propose cascade reaches for this candidate.
    class: &'static str,
    #[serde(skip)]
    file_id: (u64, u64),
}

/// The triage verdict for one candidate: one ordered pass, first match wins,
/// each verdict carrying the evidence that produced it, the way the inbox's
/// classification carries its reason.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// A keychain-shaped file: a certificate, a key, an exported profile.
    /// Never filed onto a matter.
    Credential {
        reason: String,
    },
    /// A payment receipt: filed, but the fee evidence, not client production.
    Receipt {
        reason: String,
    },
    OfficeLock,
    /// Everything the cascade cannot name confidently.
    Unfiled {
        reason: String,
    },
}

impl Verdict {
    fn action(&self, matter: Option<&str>) -> &'static str {
        match self {
            Self::Credential { .. } => "Keep outside matter files",
            Self::OfficeLock => "Leave with the open document",
            Self::Receipt { .. } => "Review fee evidence",
            Self::Unfiled { .. } if matter.is_none() => "Identify the matter",
            Self::Unfiled { .. } => "Review for filing",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Credential { .. } => "credential",
            Self::Receipt { .. } => "receipt",
            Self::OfficeLock => "office_lock",
            Self::Unfiled { reason: _ } => "unfiled",
        }
    }

    fn reason(&self) -> &str {
        match self {
            Self::OfficeLock => "an editor lock or system file; leave it with the open document",
            Self::Credential { reason } | Self::Receipt { reason } | Self::Unfiled { reason } => {
                reason
            }
        }
    }
}

/// The file extensions whose bytes are credentials, not matter documents.
const CREDENTIAL_EXTENSIONS: &[&str] = &[
    "pem",
    "key",
    "p12",
    "pfx",
    "crt",
    "cer",
    "csr",
    "der",
    "mobileconfig",
    "kdbx",
    "ovpn",
];

/// The filename fragments that name a credential no matter its extension.
const CREDENTIAL_FRAGMENTS: &[&str] = &["password", "credential", "secret", "private key", ".env"];

/// The image extensions the matter surface files as exhibits.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "heic", "heif", "gif", "webp", "tif", "tiff", "bmp",
];

/// The triage cascade, applied to one candidate's filename: a credential
/// first (filing one would leak a secret into a matter), then a receipt,
/// then the unfiled pass-through every cascade ends on.
fn classify(filename: &str) -> Verdict {
    let extension = extension_of(filename);
    if CREDENTIAL_EXTENSIONS.contains(&extension.as_str()) {
        return Verdict::Credential {
            reason: format!("the `.{extension}` extension marks credentials"),
        };
    }
    let lowered = filename.to_ascii_lowercase();
    if let Some(fragment) = CREDENTIAL_FRAGMENTS
        .iter()
        .find(|fragment| lowered.contains(*fragment))
    {
        return Verdict::Credential {
            reason: format!("the filename names credentials (`{fragment}`)"),
        };
    }
    if model::editor_files::is_editor_artifact(filename) {
        return Verdict::OfficeLock;
    }
    if lowered.contains("receipt") {
        return Verdict::Receipt {
            reason: "the filename says receipt".to_owned(),
        };
    }
    Verdict::Unfiled {
        reason: "nothing in the name marks it a credential or a receipt".to_owned(),
    }
}

/// The kind the cascade proposes for a candidate: a receipt is the fee
/// evidence, an image is an exhibit, and everything the cascade cannot name
/// stays unclassified — filing guesses no further.
fn proposed_kind(verdict: &Verdict, filename: &str) -> &'static str {
    match verdict {
        Verdict::Credential { .. } | Verdict::Unfiled { reason: _ } => {
            if is_image(filename) {
                "exhibit"
            } else {
                "unclassified"
            }
        }
        Verdict::Receipt { .. } => "invoice",
        Verdict::OfficeLock => "unclassified",
    }
}

/// The lowercased extension `filename` carries, empty when it has none.
fn extension_of(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// True when `filename` carries an image extension.
fn is_image(filename: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&extension_of(filename).as_str())
}

/// The content type an extension names, as the upload door receives it.
/// The map is the one the browser's own accept lists spell; an unknown
/// extension stays `application/octet-stream`.
fn content_type_of(filename: &str) -> &'static str {
    match extension_of(filename).as_str() {
        "pdf" => "application/pdf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "eml" => "message/rfc822",
        "msg" => "application/vnd.ms-outlook",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}

/// The macOS provenance of one file, as Spotlight recorded it at download
/// time. Runs `mdls` only on macOS; anywhere else the provenance is unknown,
/// and the caller says so rather than inventing one.
#[cfg(not(target_os = "macos"))]
fn where_froms(_path: &Path) -> Option<Vec<String>> {
    None
}

/// The macOS provenance of one file, read through `mdls`.
#[cfg(target_os = "macos")]
fn where_froms(path: &Path) -> Option<Vec<String>> {
    let output = std::process::Command::new("mdls")
        .arg("-raw")
        .arg("-name")
        .arg("kMDItemWhereFroms")
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_where_froms(&String::from_utf8_lossy(&output.stdout))
}

/// The download URLs `mdls -raw -name kMDItemWhereFroms` prints for a file —
/// a plist array like `("https://court.example/notice.pdf", …)` — as the
/// ordered list it carries. `None` when the attribute is absent (`(null)`)
/// or names nothing.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // exercised by the tests everywhere
fn parse_where_froms(raw: &str) -> Option<Vec<String>> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "(null)" || raw == "missing value" {
        return None;
    }
    let inner = raw.strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.is_empty() {
        return None;
    }
    let entries: Vec<String> = inner
        .split("\", \"")
        .map(|entry| entry.trim_matches('"').trim().to_owned())
        .filter(|entry| !entry.is_empty())
        .collect();
    (!entries.is_empty()).then_some(entries)
}

/// The sha256 of a file, read in bounded chunks so a large attachment never
/// sits whole in memory.
pub(crate) fn file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("read {}", path.display()))?;
    sha256_reader(file)
}

pub(crate) fn sha256_reader(mut reader: impl Read) -> Result<String> {
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    // `sha2`'s digest is a byte array, not a `LowerHex` formatter — write
    // the lowercase hex by hand, as the pointer records it.
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Every candidate in `dir`: the regular files, oldest-modified last, each
/// with the facts intake needs. The folder is swept, not recursed — a
/// lawyer's Downloads is flat.
fn scan_dir(dir: &Path, since: Option<chrono::NaiveDate>) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    let paths = crate::files::list(dir).with_context(|| format!("sweep {}", dir.display()))?;
    for path in paths {
        let metadata = match path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            // A vanished download, a symlink, a socket: nothing to
            // intake. The next sweep sees what remains.
            _ => continue,
        };
        let modified = metadata
            .modified()
            .context("read a file's modification time")?;
        let modified: chrono::DateTime<chrono::Utc> = modified.into();
        if let Some(since) = since {
            if modified.date_naive() < since {
                continue;
            }
        }
        let filename = crate::files::name(&path)?.to_owned();
        let now = chrono::Utc::now();
        candidates.push(Candidate {
            path: path.display().to_string(),
            filename: filename.clone(),
            sha256: file_sha256(&path)?,
            content_type: content_type_of(&filename),
            size_bytes: metadata.len(),
            modified_at: modified.to_rfc3339(),
            age_days: (now - modified).num_days().max(0),
            where_froms: where_froms(&path),
            class: classify(&filename).label(),
            file_id: (metadata.dev(), metadata.ino()),
        });
    }
    candidates.sort_by(|a, b| a.filename.cmp(&b.filename));
    Ok(candidates)
}

/// The conventional filename a candidate proposes under LAW-196, dated by
/// its own modification date — or by a dotted `YYYY.MM.DD` the filename
/// already carries, which is the file's own date: the proposal keeps that
/// prefix instead of slugifying it into the name and dating by
/// modification time. The proposal carries the source extension — a
/// document name must, to be representable as a Pointer. Markdown work
/// product is exempt from the convention (`rules::c004`), so no slug is
/// proposed for it.
fn proposed_slug(filename: &str, modified_on: &str) -> Option<String> {
    if rules::c004::is_markdown_work_product(filename) {
        return None;
    }
    let dotted = filename
        .get(..10)
        .and_then(|head| chrono::NaiveDate::parse_from_str(head, "%Y.%m.%d").ok())
        .map(|date| format!("{}{}", date.format("%Y-%m-%d"), &filename[10..]));
    rules::c004::proposed_filename(modified_on, dotted.as_deref().unwrap_or(filename))
}

/// True when `haystack` names `token` whole — delimited on both sides by
/// something that cannot extend an identifier — so a matter code matches its
/// own mentions and never a longer word around it.
fn names_token(haystack: &str, token: &str) -> bool {
    let boundary = |character: Option<char>| character.is_none_or(|c| !c.is_ascii_alphanumeric());
    let hay = haystack.to_lowercase();
    let needle = token.to_lowercase();
    let mut start = 0;
    while let Some(offset) = hay[start..].find(&needle) {
        let at = start + offset;
        let end = at + needle.len();
        if boundary(hay[..at].chars().next_back()) && boundary(hay[end..].chars().next()) {
            return true;
        }
        start = end;
    }
    false
}

/// One candidate's proposal, as `propose` reports it.
#[derive(Debug, Serialize)]
struct Proposal {
    path: String,
    action: &'static str,
    filename: String,
    class: &'static str,
    reason: String,
    /// The Project code the evidence names, or `null` when none does.
    project: Option<String>,
    kind: &'static str,
    /// The LAW-196 slug, or `null` when no date or no surviving name
    /// supports one — the caller passes `--slug` when filing.
    slug: Option<String>,
    evidence: Vec<String>,
}

/// Propose the matter, kind, and slug for every candidate, oldest first.
/// The matter proposal reads the visible matters the login can see and
/// names one only when the filename or the provenance carries its code as
/// evidence; without a login the local proposals still stand, and the
/// evidence says what is missing.
async fn propose(
    dir: &Path,
    since: Option<chrono::NaiveDate>,
    host: Option<&str>,
) -> Result<Vec<Proposal>> {
    let candidates = scan_dir(dir, since)?;
    let mut proposals = Vec::new();
    let mut login_error: Option<String> = None;
    let projects = match crate::remote::visible_projects(host).await {
        Ok(projects) => projects,
        Err(error) => {
            login_error = Some(format!("{error:#}"));
            Vec::new()
        }
    };
    for candidate in candidates {
        let verdict = classify(&candidate.filename);
        let mut evidence = vec![format!(
            "classified {class}: {reason}",
            class = verdict.label(),
            reason = verdict.reason()
        )];
        if verdict == Verdict::OfficeLock {
            proposals.push(Proposal {
                action: verdict.action(None),
                path: candidate.path,
                filename: candidate.filename,
                class: verdict.label(),
                reason: verdict.reason().into(),
                project: None,
                kind: "unclassified",
                slug: None,
                evidence,
            });
            continue;
        }
        let project = match_project(&candidate, &projects, &mut evidence);
        if let Some(error) = &login_error {
            evidence.push(format!("no matter proposals without a login: {error}"));
        }
        let kind = proposed_kind(&verdict, &candidate.filename);
        if kind == "exhibit" {
            evidence.push("an image files as an exhibit".to_owned());
        }
        let modified_on = candidate.modified_at.get(..10).unwrap_or_default();
        let slug = proposed_slug(&candidate.filename, modified_on);
        match &slug {
            Some(slug) => evidence.push(format!("the LAW-196 slug is `{slug}`")),
            None if rules::c004::is_markdown_work_product(&candidate.filename) => {
                evidence.push(
                    "markdown work product — the filename convention does not govern it".to_owned(),
                );
            }
            None => evidence.push("no date names this file — pass --slug when filing".to_owned()),
        }
        proposals.push(Proposal {
            action: verdict.action(project.as_deref()),
            path: candidate.path,
            filename: candidate.filename,
            class: verdict.label(),
            reason: verdict.reason().to_owned(),
            project,
            kind,
            slug,
            evidence,
        });
    }
    Ok(proposals)
}

/// The first visible matter whose code the candidate's evidence names, with
/// the evidence recorded. First match wins, in the order the deployment
/// lists the matters — the same shape the inbox's classification follows.
fn match_project(
    candidate: &Candidate,
    projects: &[(Uuid, String)],
    evidence: &mut Vec<String>,
) -> Option<String> {
    for (_, code) in projects {
        if names_token(&candidate.filename, code) {
            evidence.push(format!("the filename names matter code `{code}`"));
            return Some(code.clone());
        }
        let provenance = candidate.where_froms.as_deref().unwrap_or_default();
        if names_token(&provenance.join(" "), code) {
            evidence.push(format!("the provenance names matter code `{code}`"));
            return Some(code.clone());
        }
    }
    if projects.is_empty() {
        evidence.push("no visible matter names a code in this candidate".to_owned());
    } else {
        evidence.push("no visible matter's code appears in the filename or provenance".to_owned());
    }
    None
}

pub async fn run(action: DownloadsCmd) -> ExitCode {
    match run_inner(action).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator downloads: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// The Downloads directory: the caller's `--dir`, else the platform's own.
fn resolve_dir(dir: Option<&Path>) -> Result<PathBuf> {
    match dir {
        Some(dir) => Ok(dir.to_path_buf()),
        None => crate::lsp_download::default_downloads_dir(std::env::var("HOME").ok()),
    }
}

/// An ISO date flag, parsed where the verb reads it.
fn parse_since(since: Option<&str>) -> Result<Option<chrono::NaiveDate>> {
    since
        .map(|value| {
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map_err(|error| anyhow!("--since must be an ISO date, YYYY-MM-DD: {error}"))
        })
        .transpose()
}

async fn run_inner(action: DownloadsCmd) -> Result<()> {
    match action {
        DownloadsCmd::Scan { dir, since, json } => {
            let candidates = scan_dir(
                &resolve_dir(dir.as_deref())?,
                parse_since(since.as_deref())?,
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&candidates)?);
            } else {
                print_candidates(&candidates);
            }
            Ok(())
        }
        DownloadsCmd::Propose {
            dir,
            since,
            json,
            host,
        } => {
            let proposals = propose(
                &resolve_dir(dir.as_deref())?,
                parse_since(since.as_deref())?,
                host.as_deref(),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&proposals)?);
            } else {
                let mut groups = std::collections::BTreeMap::new();
                for proposal in &proposals {
                    groups
                        .entry(proposal.action)
                        .or_insert_with(Vec::new)
                        .push(proposal);
                }
                for (action, items) in groups {
                    println!("{action} ({})", items.len());
                    for item in items {
                        print_proposal(item);
                    }
                }
            }
            Ok(())
        }
        DownloadsCmd::File {
            path,
            project,
            kind,
            slug,
            host,
            keep_original,
        } => {
            file_file(
                &path,
                &project,
                &kind,
                slug.as_deref(),
                host.as_deref(),
                keep_original,
            )
            .await
        }
        DownloadsCmd::Clean {
            already_filed,
            confirm,
            dir,
            project,
            host,
        } => {
            anyhow::ensure!(
                already_filed,
                "pass --already-filed — the only mode `downloads clean` has today"
            );
            let dir = resolve_dir(dir.as_deref())?;
            let (base, token) = crate::remote::resolve(host.as_deref())?;
            clean_already_filed(&dir, project.as_deref(), confirm, &base, &token, None).await
        }
    }
}

fn print_candidates(candidates: &[Candidate]) {
    if candidates.is_empty() {
        println!("The Downloads folder holds no candidates.");
        return;
    }
    for candidate in candidates {
        println!("{}", candidate_row(candidate));
    }
}

fn candidate_row(candidate: &Candidate) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}",
        candidate.filename,
        candidate.sha256,
        candidate.content_type,
        candidate.size_bytes,
        candidate.age_days,
        candidate.class,
        candidate
            .where_froms
            .as_ref()
            .map_or_else(|| "-".to_owned(), |urls| urls.join(" "))
    )
}

fn print_proposal(proposal: &Proposal) {
    println!("Path         {}", proposal.path);
    println!("Class        {} ({})", proposal.class, proposal.reason);
    println!(
        "Matter       {}",
        proposal.project.as_deref().unwrap_or("-")
    );
    println!("Kind         {}", proposal.kind);
    println!("Slug         {}", proposal.slug.as_deref().unwrap_or("-"));
    println!("Because      {}", proposal.evidence.join("; "));
    println!();
}

// ─────────────── file and clean ───────────────

/// What filing one candidate produced: the name it was filed under, the
/// digest the filed pointer recorded, and where the original now sits.
#[derive(Debug, PartialEq, Eq)]
struct FileOutcome {
    upload_name: String,
    recorded_sha256: String,
    original_now_at: PathBuf,
}

/// The offline half of `downloads file`: every refusal that needs no
/// connection — an existing regular file, a non-credential verdict, a
/// resolvable slug. Returns the conventional upload name (the LAW-196
/// name the document files under), the document kind, and the pointer
/// slug.
fn file_preamble(
    file: &Path,
    kind: &str,
    slug_argument: Option<&str>,
) -> Result<(String, String, String)> {
    let metadata = std::fs::metadata(file)
        .with_context(|| format!("cannot file {}: no such file", file.display()))?;
    anyhow::ensure!(
        metadata.is_file(),
        "cannot file {}: not a regular file",
        file.display()
    );
    let filename = crate::files::name(file)?;
    let verdict = classify(filename);
    anyhow::ensure!(verdict != Verdict::OfficeLock, "{}", verdict.reason());
    if let Verdict::Credential { reason } = &verdict {
        bail!(
            "refusing to file `{filename}`: {reason}. A credential belongs in the keychain, never on a matter"
        );
    }
    anyhow::ensure!(!kind.trim().is_empty(), "no document kind — pass --kind");
    let modified_on = file_modified_on(file)?;
    let slug = slug_argument
        .map(str::to_owned)
        .or_else(|| proposed_slug(filename, &modified_on))
        .ok_or_else(|| anyhow!("no date names `{filename}` — pass --slug when filing"))?;
    let upload_name = slug.clone();
    Ok((upload_name, kind.to_owned(), slug))
}

/// The date half of the file's own modification time, `YYYY-MM-DD` — the
/// same source the scan facts report, so `file` proposes from what `scan`
/// showed.
fn file_modified_on(file: &Path) -> Result<String> {
    let modified: chrono::DateTime<chrono::Utc> = std::fs::metadata(file)
        .with_context(|| format!("inspect {}", file.display()))?
        .modified()
        .context("read a file's modification time")?
        .into();
    Ok(modified.format("%Y-%m-%d").to_string())
}

/// The core of `downloads file`: the filed pointer's sha256 has to match
/// the local file's before the original moves to the Trash — the upload
/// says where the bytes landed, the digest says whether they landed whole.
fn file_document(
    original: &Path,
    upload_name: &str,
    local_sha256: &str,
    recorded_sha256: &str,
    keep_original: bool,
    trash_root: Option<&Path>,
) -> Result<FileOutcome> {
    anyhow::ensure!(
        recorded_sha256 == local_sha256,
        "the filed record's sha256 ({recorded_sha256}) does not match the local file's \
         ({local_sha256}) — the original was NOT moved to the Trash"
    );
    let original_now_at = if keep_original {
        original.to_owned()
    } else {
        move_to_trash(original, trash_root)?
    };
    Ok(FileOutcome {
        upload_name: upload_name.to_owned(),
        recorded_sha256: recorded_sha256.to_owned(),
        original_now_at,
    })
}

/// `downloads file`: the offline refusals, the upload through the same
/// document door the browser uses, the pointer's receipt check, and only
/// then the Trash move.
async fn file_file(
    path: &Path,
    project: &str,
    kind: &str,
    slug: Option<&str>,
    host: Option<&str>,
    keep_original: bool,
) -> Result<()> {
    let (upload_name, kind, slug) = file_preamble(path, kind, slug)?;
    let bytes = crate::files::read(path)?;
    let local_sha256 = model::documents::sha256_hex(&bytes);
    let client = crate::remote::DocumentClient::connect(host, project).await?;
    let description = provenance_note(where_froms(path).as_deref());
    let content_type = content_type_of(&upload_name);
    let pointer = client
        .upload_bytes(
            &upload_name,
            &bytes,
            &kind,
            Some("internal"),
            description.as_deref(),
            Some(content_type),
            Some(&slug),
            None,
        )
        .await?;
    crate::document_sync::validate_upload_receipt(&pointer, &bytes).context(
        "the filed pointer failed its receipt check — the original was NOT moved to the Trash",
    )?;
    let outcome = file_document(
        path,
        &upload_name,
        &local_sha256,
        &pointer.current_version.sha256,
        keep_original,
        None,
    )?;
    println!(
        "Filed `{}` onto {project} as kind `{kind}`, slug `{slug}`.\n\
         sha256 verified: {}\n\
         Original path: {}",
        path.display(),
        outcome.recorded_sha256,
        outcome.original_now_at.display()
    );
    Ok(())
}

/// What the filed row says of where the browser fetched the bytes.
fn provenance_note(where_froms: Option<&[String]>) -> Option<String> {
    let url = where_froms?.last()?;
    Some(format!("filed from Downloads; downloaded from {url}"))
}

/// One matter-side document record, as `clean` sees it: the digest is the
/// join key between a local candidate and the filed bytes.
#[derive(Debug, Clone)]
struct FiledDocument {
    project_code: String,
    sha256: String,
    filename: Option<String>,
    kind: Option<String>,
}

/// Cleanup requires one filed match with an unambiguous destination.
#[derive(Debug)]
enum CleanupProof<'a> {
    Filed(&'a FiledDocument),
    Ambiguous,
    Excluded,
    Unfiled,
}

fn cleanup_proof<'a>(candidate: &Candidate, filed: &'a [FiledDocument]) -> CleanupProof<'a> {
    if matches!(candidate.class, "credential" | "office_lock") {
        return CleanupProof::Excluded;
    }
    let mut matches = filed
        .iter()
        .filter(|document| document.sha256 == candidate.sha256);
    match (matches.next(), matches.next()) {
        (Some(document), None) => CleanupProof::Filed(document),
        (Some(_), Some(_)) => CleanupProof::Ambiguous,
        _ => CleanupProof::Unfiled,
    }
}

fn clean_row(candidate: &Candidate, proof: &CleanupProof<'_>, inventory_complete: bool) -> String {
    let path = &candidate.path;
    match proof {
        CleanupProof::Filed(document) => match (&document.filename, &document.kind) {
            (Some(filename), Some(kind)) => format!(
                "  `{path}` — already filed on {} as `{filename}` (kind `{kind}`)",
                document.project_code
            ),
            (Some(filename), None) => format!(
                "  `{path}` — already filed on {} as `{filename}`",
                document.project_code
            ),
            (None, kind) => format!(
                "  `{path}` — already filed on {} (digest matches, kind {})",
                document.project_code,
                kind.as_deref().unwrap_or("unknown")
            ),
        },
        CleanupProof::Ambiguous => format!("  `{path}` — multiple filed matches"),
        CleanupProof::Excluded => format!("  `{path}` — skipped {}", candidate.class),
        CleanupProof::Unfiled if inventory_complete => {
            format!("  `{path}` — not filed on any visible matter")
        }
        CleanupProof::Unfiled => format!("  `{path}` — no visible filed match"),
    }
}

/// Compare the Downloads snapshot with the current authenticated document inventory.
async fn clean_already_filed(
    dir: &Path,
    project: Option<&str>,
    confirm: bool,
    base: &str,
    token: &str,
    trash_root: Option<&Path>,
) -> Result<()> {
    let candidates = scan_dir(dir, None)?;
    let projects = crate::remote::visible_projects_on(base, token).await?;
    if let Some(code) = project.filter(|_| confirm) {
        anyhow::ensure!(
            projects
                .iter()
                .filter(|(_, visible)| visible == code)
                .count()
                == 1,
            "select one visible matter with code `{code}`"
        );
    }
    let mut filed = Vec::new();
    let mut failures = 0;
    for (id, code) in projects {
        if project.is_some_and(|wanted| code != wanted) {
            continue;
        }
        let listed = async {
            let client =
                crate::remote::DocumentClient::with_credential(base.into(), token.into(), &code)
                    .await?;
            anyhow::ensure!(
                client.project_id() == id,
                "matter identity is ambiguous or changed"
            );
            client.list_documents().await
        }
        .await;
        match listed {
            Ok(documents) => filed.extend(documents.into_iter().map(|document| FiledDocument {
                project_code: code.clone(),
                sha256: document.sha256_hex,
                filename: document.filename,
                kind: document.kind,
            })),
            Err(error) => {
                failures += 1;
                eprintln!("could not read matter {code}: {error:#}");
            }
        }
    }
    let matches: Vec<_> = candidates
        .iter()
        .filter(|candidate| {
            let proof = cleanup_proof(candidate, &filed);
            println!("{}", clean_row(candidate, &proof, failures == 0));
            matches!(proof, CleanupProof::Filed(_))
        })
        .collect();
    println!(
        "Scanned {}: {} candidates, {} already filed on a visible matter.",
        dir.display(),
        candidates.len(),
        matches.len()
    );
    if !confirm {
        return Ok(());
    }
    anyhow::ensure!(
        failures == 0,
        "the filed inventory is incomplete; cleanup moved no files"
    );
    clean_confirmed(dir, &matches, trash_root)
}

/// Keep processing independent files after a local failure, reporting a partial result as a failure.
fn clean_confirmed(dir: &Path, matches: &[&Candidate], trash_root: Option<&Path>) -> Result<()> {
    let mut failed = 0;
    for candidate in matches {
        let path = dir.join(&candidate.filename);
        let to_trash = |path: &Path| move_to_trash(path, trash_root);
        match checked_cleanup_move(&path, candidate, &to_trash) {
            Ok(destination) => println!(
                "  moved `{}` to `{}`",
                path.display(),
                destination.display()
            ),
            Err(error) => {
                failed += 1;
                eprintln!("  `{}`: {error:#}", path.display());
            }
        }
    }
    anyhow::ensure!(
        failed == 0,
        "{failed} confirmed matches could not be moved to the Trash"
    );
    Ok(())
}

fn checked_cleanup_move(
    path: &Path,
    candidate: &Candidate,
    to_trash: &dyn Fn(&Path) -> Result<PathBuf>,
) -> Result<PathBuf> {
    use rustix::fs::{open, Mode, OFlags};

    let mut file = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .context("open the current download without following links")?,
    );
    verify_cleanup_file(&mut file, path, candidate)?;
    let destination = to_trash(path)?;
    if let Err(error) = verify_cleanup_file(&mut file, &destination, candidate) {
        let restored = rename_no_replace(&destination, path);
        return match restored {
            Ok(()) => Err(error.context("restored the download at its original path")),
            Err(restore_error) => Err(error.context(format!(
                "could not restore the download ({restore_error}); check {}",
                destination.display()
            ))),
        };
    }
    Ok(destination)
}

fn verify_cleanup_file(file: &mut File, path: &Path, candidate: &Candidate) -> Result<()> {
    let before = file.metadata()?;
    anyhow::ensure!(
        before.is_file() && (before.dev(), before.ino()) == candidate.file_id,
        "download identity changed since the scan"
    );
    file.rewind()?;
    let digest = sha256_reader(&mut *file)?;
    let after = std::fs::symlink_metadata(path)?;
    anyhow::ensure!(
        digest == candidate.sha256
            && after.is_file()
            && (after.dev(), after.ino()) == candidate.file_id
            && unchanged_during_verification(&before, &after),
        "download changed during digest verification"
    );
    Ok(())
}

fn unchanged_during_verification(before: &Metadata, after: &Metadata) -> bool {
    (
        before.len(),
        before.mtime(),
        before.mtime_nsec(),
        before.ctime(),
        before.ctime_nsec(),
    ) == (
        after.len(),
        after.mtime(),
        after.mtime_nsec(),
        after.ctime(),
        after.ctime_nsec(),
    )
}

/// Move one file into the Trash, without overwriting whatever may already
/// sit there, and return the destination it landed at.
fn move_to_trash(path: &Path, trash_root: Option<&Path>) -> Result<PathBuf> {
    let root = match trash_root {
        Some(root) => root.to_path_buf(),
        None => trash_root_for(
            std::env::var("HOME").ok().as_deref(),
            cfg!(target_os = "macos"),
        )?,
    };
    std::fs::create_dir_all(&root)
        .with_context(|| format!("prepare the Trash at {}", root.display()))?;
    let filename = crate::files::name(path)?;
    let mut destination = root.join(filename);
    let mut attempt = 1u64;
    loop {
        match rename_no_replace(path, &destination) {
            Ok(()) => return Ok(destination),
            Err(rustix::io::Errno::EXIST) => {
                destination = root.join(format!("{filename}-{attempt}"));
                attempt = attempt.checked_add(1).context("no available Trash name")?;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("move {} to the Trash", path.display()))
            }
        }
    }
}

fn rename_no_replace(source: &Path, destination: &Path) -> rustix::io::Result<()> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        source,
        rustix::fs::CWD,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )
}

/// The Trash directory for a given `$HOME` value: `~/.Trash` on macOS, the
/// `FreeDesktop` trash `files` directory everywhere else the CLI ships. Pure,
/// so the tests never mutate process-global env (which races under parallel
/// tests).
fn trash_root_for(home: Option<&str>, macos: bool) -> Result<PathBuf> {
    let Some(home) = home.filter(|value| !value.is_empty()) else {
        bail!("cannot resolve a home directory ($HOME is unset) to move the original to the Trash");
    };
    let below = if macos {
        ".Trash"
    } else {
        ".local/share/Trash/files"
    };
    Ok(Path::new(home).join(below))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        classify, clean_confirmed, content_type_of, file_document, file_preamble, match_project,
        move_to_trash, names_token, parse_where_froms, proposed_slug, scan_dir, trash_root_for,
        Candidate, Verdict,
    };
    use uuid::Uuid;

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn the_cascade_refuses_a_credential_first() {
        assert_eq!(
            classify("firm-api.pem"),
            Verdict::Credential {
                reason: "the `.pem` extension marks credentials".to_owned()
            }
        );
        assert_eq!(
            classify("2026.10.12_passwords.txt"),
            Verdict::Credential {
                reason: "the filename names credentials (`password`)".to_owned()
            }
        );
        // A receipt that would also match nothing else stays a receipt; the
        // cascade's credential arm never reorders.
        assert_eq!(
            classify("2026.10.12_filing-receipt.pdf"),
            Verdict::Receipt {
                reason: "the filename says receipt".to_owned()
            }
        );
        assert_eq!(
            classify("2026.10.12_complaint-annulment.pdf"),
            Verdict::Unfiled {
                reason: "nothing in the name marks it a credential or a receipt".to_owned()
            }
        );
    }

    #[test]
    fn office_lock_files_are_identified_and_left_in_place() {
        assert_eq!(
            classify("~$index.docx").action(None),
            "Leave with the open document"
        );
        assert_eq!(classify("receipt.pdf").action(None), "Review fee evidence");
        assert_eq!(
            classify("packet.pdf").action(Some("sample")),
            "Review for filing"
        );
        let dir = tempfile::tempdir().unwrap();
        for filename in ["~$receipt.docx", ".~lock.receipt.odt#"] {
            let path = write_file(dir.path(), filename, b"synthetic lock");
            assert_eq!(classify(filename).label(), "office_lock");
            assert!(file_preamble(&path, "filing", Some("synthetic.docx")).is_err());
            assert!(path.is_file());
        }
        assert_eq!(classify("receipt.docx").label(), "receipt");
    }

    #[test]
    fn the_kind_fits_the_verdict_and_the_extension() {
        assert_eq!(
            super::proposed_kind(
                &classify("2026.10.12_filing-receipt.pdf"),
                "2026.10.12_filing-receipt.pdf"
            ),
            "invoice"
        );
        assert_eq!(
            super::proposed_kind(
                &classify("2026.10.12_client-screenshot.png"),
                "2026.10.12_client-screenshot.png"
            ),
            "exhibit"
        );
        assert_eq!(
            super::proposed_kind(&classify("2026.10.12_notes.txt"), "2026.10.12_notes.txt"),
            "unclassified"
        );
        assert_eq!(
            super::proposed_kind(&classify("firm-api.pem"), "firm-api.pem"),
            "unclassified"
        );
    }

    #[test]
    fn content_types_follow_the_extension() {
        assert_eq!(content_type_of("notice.pdf"), "application/pdf");
        assert_eq!(content_type_of("IMG_0001.HEIC"), "image/heic");
        assert_eq!(content_type_of("no-extension"), "application/octet-stream");
    }

    #[test]
    fn where_froms_parse_the_mdls_plist_array() {
        let raw =
            "(\"https://ecf.nvd.uscourts.gov/doc1/notice.pdf\", \"https://ecf.nvd.uscourts.gov/\")";
        assert_eq!(
            parse_where_froms(raw),
            Some(vec![
                "https://ecf.nvd.uscourts.gov/doc1/notice.pdf".to_owned(),
                "https://ecf.nvd.uscourts.gov/".to_owned()
            ])
        );
        assert_eq!(parse_where_froms("(null)"), None);
        assert_eq!(parse_where_froms(""), None);
        assert_eq!(parse_where_froms("()"), None);
    }

    #[test]
    fn the_slug_follows_the_law_196_convention() {
        assert_eq!(
            proposed_slug("complaint-annulment-2026-10-12.pdf", "2026-10-12").as_deref(),
            Some("2026.10.12_complaint-annulment.pdf")
        );
        assert_eq!(
            proposed_slug("Client Screenshot IMG-2645.png", "2026-10-12").as_deref(),
            Some("2026.10.12_client-screenshot-img-2645.png")
        );
        // A dotted date the filename already carries is the file's own —
        // it survives as the prefix instead of being slugified into the
        // name and dated by modification time.
        assert_eq!(
            proposed_slug("2026.10.12_complaint-annulment_acme.pdf", "2026-11-07").as_deref(),
            Some("2026.10.12_complaint-annulment-acme.pdf")
        );
        // Markdown work product stays outside the convention.
        assert_eq!(proposed_slug("memo.md", "2026-10-12"), None);
        // A file no date names proposes nothing.
        assert_eq!(proposed_slug("!!!.pdf", "2026-10-12"), None);
    }

    #[test]
    fn a_token_matches_whole_and_not_inside_a_longer_word() {
        assert!(names_token("acme-001-intake-notes.pdf", "acme-001"));
        assert!(names_token("notice from acme-001.pdf", "acme-001"));
        assert!(!names_token("acme-0012-intake.pdf", "acme-001"));
        assert!(!names_token("2026.10.12_notes.pdf", "acme"));
    }

    #[test]
    fn a_moved_original_lands_in_the_trash_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let path = write_file(dir.path(), "2026.10.12_notice.pdf", b"bytes");
        let destination = move_to_trash(&path, Some(trash.path())).unwrap();
        assert!(!path.exists());
        assert_eq!(destination, trash.path().join("2026.10.12_notice.pdf"));

        let path = write_file(dir.path(), "2026.10.12_notice.pdf", b"bytes");
        let destination = move_to_trash(&path, Some(trash.path())).unwrap();
        assert!(!path.exists());
        assert_eq!(
            destination,
            trash.path().join("2026.10.12_notice.pdf-1"),
            "a second filing never overwrites what the Trash already holds"
        );
    }

    #[test]
    fn a_trash_move_preserves_an_existing_dangling_link() {
        let downloads = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let original = write_file(downloads.path(), "notice.pdf", b"filed");
        let occupied = trash.path().join("notice.pdf");
        std::os::unix::fs::symlink(trash.path().join("absent"), &occupied).unwrap();

        let destination = move_to_trash(&original, Some(trash.path())).unwrap();
        assert_eq!(destination, trash.path().join("notice.pdf-1"));
        assert_eq!(std::fs::read(destination).unwrap(), b"filed");
        assert!(std::fs::symlink_metadata(occupied).unwrap().is_symlink());
    }

    #[test]
    fn the_default_trash_root_sits_under_home() {
        for (macos, expected) in [
            (true, "/home/sample/.Trash"),
            (false, "/home/sample/.local/share/Trash/files"),
        ] {
            let root = trash_root_for(Some("/home/sample"), macos).unwrap();
            assert_eq!(root, Path::new(expected));
        }
        assert!(
            trash_root_for(None, true).is_err(),
            "no $HOME, no Trash move"
        );
    }

    #[test]
    fn the_preamble_refuses_what_it_cannot_file() {
        let dir = tempfile::tempdir().unwrap();
        // No such file.
        let missing = dir.path().join("2026.10.12_complaint.pdf");
        let missing = file_preamble(&missing, "filing", None)
            .err()
            .unwrap()
            .to_string();
        assert!(missing.contains("no such file"), "{missing}");
        // A credential-shaped file refuses with the keychain message.
        let credential = write_file(dir.path(), "firm-api.pem", b"secret");
        let refused = file_preamble(&credential, "filing", None)
            .err()
            .unwrap()
            .to_string();
        assert!(refused.contains("refusing to file"), "{refused}");
        assert!(refused.contains("keychain"), "{refused}");
        // An extensionless file with no --slug refuses rather than guessing
        // — a proposed document name must carry the source extension.
        let undated = write_file(dir.path(), "complaint", b"complaint bytes");
        let refused = file_preamble(&undated, "filing", None)
            .err()
            .unwrap()
            .to_string();
        assert!(refused.contains("pass --slug when filing"), "{refused}");
    }

    #[test]
    fn the_preamble_names_the_conventional_upload() {
        let dir = tempfile::tempdir().unwrap();
        let dated = write_file(dir.path(), "2026.10.12_complaint-annulment.pdf", b"pdf");
        let (upload_name, kind, slug) = file_preamble(&dated, "pleading", None).unwrap();
        assert_eq!(upload_name, "2026.10.12_complaint-annulment.pdf");
        assert_eq!(kind, "pleading");
        assert_eq!(slug, "2026.10.12_complaint-annulment.pdf");
        // An explicit --slug replaces the derived one.
        let (_, _, slug) = file_preamble(&dated, "pleading", Some("2026.10.12_motion")).unwrap();
        assert_eq!(slug, "2026.10.12_motion");
    }

    #[test]
    fn filing_moves_the_original_only_after_the_digest_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let original = write_file(
            dir.path(),
            "2026.10.12_complaint-annulment.pdf",
            b"complaint",
        );
        let local_sha = model::documents::sha256_hex(b"complaint");
        let kept = file_document(
            &original,
            "packet.pdf",
            &local_sha,
            &local_sha,
            true,
            Some(trash.path()),
        )
        .unwrap();
        assert_eq!(std::fs::read(&kept.original_now_at).unwrap(), b"complaint");
        assert_eq!(kept.original_now_at, original);
        let outcome = file_document(
            &original,
            "2026.10.12_complaint-annulment.pdf",
            &local_sha,
            &local_sha,
            false,
            Some(trash.path()),
        )
        .unwrap();
        assert_eq!(outcome.recorded_sha256, local_sha);
        assert!(
            !original.exists(),
            "a verified file's original moves to the Trash"
        );
        let in_trash =
            std::fs::read(trash.path().join("2026.10.12_complaint-annulment.pdf")).unwrap();
        assert_eq!(in_trash, b"complaint");
    }

    #[test]
    fn a_digest_mismatch_leaves_the_original_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let original = write_file(
            dir.path(),
            "2026.10.12_complaint-annulment.pdf",
            b"complaint",
        );
        let local_sha = model::documents::sha256_hex(b"complaint");
        let refused = file_document(
            &original,
            "2026.10.12_complaint-annulment.pdf",
            &local_sha,
            // The server recorded different bytes than the file carried.
            &"f".repeat(64),
            false,
            Some(trash.path()),
        );
        let refused = refused.err().unwrap().to_string();
        assert!(refused.contains("was NOT moved to the Trash"), "{refused}");
        assert!(original.exists(), "the original stays put");
        assert!(std::fs::read_dir(trash.path()).unwrap().next().is_none());
    }

    #[test]
    fn clean_accepts_explicit_confirmation() {
        use clap::Parser;

        #[derive(Parser)]
        struct Downloads {
            #[command(subcommand)]
            action: super::DownloadsCmd,
        }

        assert!(
            Downloads::try_parse_from(["downloads", "clean", "--already-filed", "--confirm"])
                .is_ok()
        );
        assert!(Downloads::try_parse_from(["downloads", "clean", "--confirm"]).is_err());
    }

    #[tokio::test]
    async fn confirmed_cleanup_moves_only_unambiguous_live_digest_matches() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let downloads = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let filed = write_file(downloads.path(), "renamed-copy.pdf", b"filed");
        let ambiguous = write_file(downloads.path(), "duplicate.pdf", b"ambiguous");
        let loose = write_file(downloads.path(), "unfiled.pdf", b"unfiled");
        let credential = write_file(downloads.path(), "synthetic-credential.pem", b"synthetic");
        let symlink = downloads.path().join("symlink.pdf");
        std::os::unix::fs::symlink(&filed, &symlink).unwrap();

        let server = MockServer::start().await;
        let project = uuid::Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", "Bearer synthetic"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": "example"}
            ])))
            .mount(&server)
            .await;
        let document = |filename: &str, bytes: &[u8]| {
            serde_json::json!({
                "id": uuid::Uuid::new_v4(), "filename": filename, "kind": "filing",
                "sha256_hex": model::documents::sha256_hex(bytes),
                "byte_size": bytes.len(), "visibility": "internal", "slug": filename,
                "inserted_at": "2026-10-12T12:00:00Z"
            })
        };
        let inventory = [
            document("original.pdf", b"filed"),
            document("one.pdf", b"ambiguous"),
            document("two.pdf", b"ambiguous"),
            document("synthetic-credential.pem", b"synthetic"),
            document("unfiled.pdf", b"other bytes"),
        ];
        let blocked = Arc::new(AtomicBool::new(false));
        let refuse = Arc::clone(&blocked);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .and(header("authorization", "Bearer synthetic"))
            .respond_with(move |_: &Request| {
                if refuse.load(Ordering::Relaxed) {
                    ResponseTemplate::new(403)
                } else {
                    ResponseTemplate::new(200).set_body_json(&inventory)
                }
            })
            .mount(&server)
            .await;
        let host = server.uri();
        let clean = |confirm| {
            super::clean_already_filed(
                downloads.path(),
                Some("example"),
                confirm,
                &host,
                "synthetic",
                Some(trash.path()),
            )
        };

        clean(false).await.unwrap();
        assert!(filed.exists());
        blocked.store(true, Ordering::Relaxed);
        assert!(clean(true).await.is_err());
        assert!(filed.exists());
        assert!(std::fs::read_dir(trash.path()).unwrap().next().is_none());

        blocked.store(false, Ordering::Relaxed);
        clean(true).await.unwrap();
        assert!(!filed.exists());
        assert_eq!(
            std::fs::read(trash.path().join("renamed-copy.pdf")).unwrap(),
            b"filed"
        );
        assert!(ambiguous.exists() && loose.exists() && credential.exists());
        assert!(std::fs::symlink_metadata(&symlink).unwrap().is_symlink());
        clean(true).await.unwrap();
        assert_eq!(std::fs::read_dir(trash.path()).unwrap().count(), 1);
    }

    #[test]
    fn cleanup_refuses_replaced_files_and_changed_bytes() {
        let downloads = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let original = write_file(downloads.path(), "filed.pdf", b"filed");
        let mut scanned = super::scan_dir(downloads.path(), None).unwrap();
        let candidate = scanned.pop().unwrap();
        let to_trash = |path: &Path| super::move_to_trash(path, Some(trash.path()));
        std::fs::write(&original, b"changed").unwrap();
        assert!(super::checked_cleanup_move(&original, &candidate, &to_trash).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"changed");

        let replacement = write_file(downloads.path(), "replacement.pdf", b"filed");
        std::fs::rename(replacement, &original).unwrap();
        assert!(super::checked_cleanup_move(&original, &candidate, &to_trash).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"filed");
        assert!(std::fs::read_dir(trash.path()).unwrap().next().is_none());

        // The replacement moves once a sweep has read it.
        let rescanned = super::scan_dir(downloads.path(), None).unwrap();
        super::checked_cleanup_move(&original, &rescanned[0], &to_trash).unwrap();
        assert!(!original.exists() && trash.path().join("filed.pdf").is_file());
    }

    #[tokio::test]
    async fn proposals_leave_editor_locks_and_name_the_matter_a_filename_carries() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": uuid::Uuid::from_u128(5), "code": "acme"}
            ])))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "~$letter.docx", b"lock");
        write_file(dir.path(), "acme-memo.pdf", b"%PDF-1.4");
        write_file(dir.path(), "unrelated-notes.pdf", b"%PDF-1.4");
        let proposals = super::propose(dir.path(), None, Some(&base)).await.unwrap();
        let unrelated = proposals
            .iter()
            .find(|proposal| proposal.filename == "unrelated-notes.pdf")
            .unwrap();
        assert_eq!(unrelated.project, None);
        assert!(unrelated
            .evidence
            .iter()
            .any(|line| line.starts_with("no visible matter's code")));
        let lock = proposals
            .iter()
            .find(|proposal| proposal.filename == "~$letter.docx")
            .unwrap();
        assert_eq!(lock.class, "office_lock");
        assert_eq!(lock.project, None);
        let memo = proposals
            .iter()
            .find(|proposal| proposal.filename == "acme-memo.pdf")
            .unwrap();
        assert_eq!(memo.project.as_deref(), Some("acme"));
        assert!(memo
            .evidence
            .iter()
            .any(|line| line == "the filename names matter code `acme`"));
    }

    #[tokio::test]
    async fn proposals_without_a_login_still_classify_and_say_what_is_missing() {
        let _login = crate::test_paths::stored_login("http://127.0.0.1:1");
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "site-photo.png", b"image");
        write_file(dir.path(), "memo.md", b"# Memo");
        write_file(dir.path(), "!!!.pdf", b"%PDF-1.4");
        let host = Some("http://127.0.0.1:9");
        let proposals = super::propose(dir.path(), None, host).await.unwrap();
        let evidence = |name: &str| {
            let proposal = proposals.iter().find(|proposal| proposal.filename == name);
            proposal.unwrap().evidence.join("\n")
        };
        let photo = evidence("site-photo.png");
        assert!(photo.contains("no matter proposals without a login"));
        assert!(photo.contains("an image files as an exhibit"), "{photo}");
        assert!(photo.contains("_site-photo.png`"), "{photo}");
        assert!(evidence("memo.md").contains("markdown work product"));
        assert!(evidence("!!!.pdf").contains("pass --slug when filing"));
        assert!(proposals.iter().all(|proposal| proposal.project.is_none()));
    }

    fn scanned(dir: &Path, name: &str) -> Candidate {
        std::fs::write(dir.join(name), b"synthetic download").unwrap();
        scan_dir(dir, None)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.filename == name)
            .unwrap()
    }

    /// One line per file, whatever the sweep knows of it.
    #[test]
    fn each_row_says_what_the_sweep_knows() {
        use super::{candidate_row, clean_row, provenance_note, CleanupProof, FiledDocument};
        let dir = tempfile::tempdir().unwrap();
        let mut candidate = scanned(dir.path(), "statement.pdf");
        candidate.where_froms = None;
        assert!(candidate_row(&candidate).ends_with("\t-"));
        let urls = ["https://a.example.test/1", "https://a.example.test/2"].map(String::from);
        candidate.where_froms = Some(urls.to_vec());
        assert!(candidate_row(&candidate).ends_with("/1 https://a.example.test/2"));
        assert_eq!(
            provenance_note(Some(&urls)).as_deref(),
            Some("filed from Downloads; downloaded from https://a.example.test/2")
        );
        assert_eq!(provenance_note(None), None);

        let filed = |filename: Option<&str>, kind: Option<&str>| FiledDocument {
            project_code: "sample-matter".into(),
            sha256: "a".repeat(64),
            filename: filename.map(Into::into),
            kind: kind.map(Into::into),
        };
        let both = filed(Some("s.pdf"), Some("exhibit"));
        let named = filed(Some("s.pdf"), None);
        let unnamed = filed(None, None);
        for (proof, complete, expected) in [
            (
                CleanupProof::Filed(&both),
                true,
                "as `s.pdf` (kind `exhibit`)",
            ),
            (
                CleanupProof::Filed(&named),
                true,
                "on sample-matter as `s.pdf`",
            ),
            (CleanupProof::Filed(&unnamed), true, "kind unknown)"),
            (CleanupProof::Ambiguous, true, "multiple filed matches"),
            (CleanupProof::Excluded, true, "skipped "),
            (
                CleanupProof::Unfiled,
                true,
                "not filed on any visible matter",
            ),
            (CleanupProof::Unfiled, false, "no visible filed match"),
        ] {
            let row = clean_row(&candidate, &proof, complete);
            assert!(row.contains(expected), "{expected}: {row}");
        }
    }

    /// Without a Trash named by the caller, a file goes to the one below
    /// `$HOME`, and a folder that is not there cannot be swept.
    #[tokio::test]
    async fn the_default_trash_and_a_missing_folder() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_default_trash_and_a_missing_folder"
        )) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        let original = home.path().join("statement.pdf");
        std::fs::write(&original, b"synthetic").unwrap();
        let moved = move_to_trash(&original, None).unwrap();
        assert!(moved.starts_with(home.path()) && moved.ends_with("statement.pdf"));
        assert_eq!(std::fs::read(moved).unwrap(), b"synthetic");
        let code = super::run(super::DownloadsCmd::Scan {
            dir: Some(home.path().join("absent")),
            since: None,
            json: false,
        })
        .await;
        assert_eq!(code, std::process::ExitCode::FAILURE);

        // Without a home there is no Trash, and the original stays.
        std::env::remove_var("HOME");
        let original = home.path().join("notice.pdf");
        std::fs::write(&original, b"synthetic").unwrap();
        let error = move_to_trash(&original, None).unwrap_err();
        assert!(error.to_string().contains("$HOME is unset"), "{error}");
        assert!(original.is_file());
    }

    #[test]
    fn a_download_names_its_matter_through_its_provenance() {
        let dir = tempfile::tempdir().unwrap();
        let mut candidate = scanned(dir.path(), "statement.pdf");
        candidate.where_froms = Some(vec!["https://portal.example.test/acme/statement".into()]);
        let mut evidence = Vec::new();
        let projects = [(Uuid::nil(), "acme".to_owned())];
        assert_eq!(
            match_project(&candidate, &projects, &mut evidence).as_deref(),
            Some("acme")
        );
        assert_eq!(
            evidence,
            ["the provenance names matter code `acme`".to_owned()]
        );
    }

    /// A confirmed match that has vanished is reported and fails the run,
    /// while the others still move.
    #[test]
    fn a_vanished_confirmed_match_fails_the_clean() {
        let dir = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let gone = scanned(dir.path(), "gone.pdf");
        std::fs::remove_file(dir.path().join("gone.pdf")).unwrap();
        let error = clean_confirmed(dir.path(), &[&gone], Some(trash.path())).unwrap_err();
        assert!(error.to_string().contains("1 confirmed matches"), "{error}");
    }

    #[test]
    fn a_verdict_that_never_files_names_what_to_do_instead() {
        let credential = classify("firm-api.pem");
        assert_eq!(credential.action(None), "Keep outside matter files");
        let lock = "~$index.docx";
        assert_eq!(super::proposed_kind(&classify(lock), lock), "unclassified");
    }

    #[test]
    fn a_path_that_cannot_be_read_filed_or_moved_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone.pdf");
        for error in [
            super::file_sha256(&gone).unwrap_err(),
            super::file_modified_on(&gone).unwrap_err(),
            move_to_trash(&gone, Some(&dir.path().join("trash"))).unwrap_err(),
        ] {
            assert!(format!("{error:#}").contains("gone.pdf"), "{error:#}");
        }
        assert_eq!(super::where_froms(&gone), None);
        let folder = file_preamble(dir.path(), "filing", None).err().unwrap();
        assert!(
            folder.to_string().contains("not a regular file"),
            "{folder}"
        );
        let notice = write_file(dir.path(), "notice.pdf", b"notice");
        let blocked = move_to_trash(&notice, Some(&notice)).unwrap_err();
        assert!(blocked.to_string().starts_with("prepare the Trash at"));
        assert!(notice.is_file());
    }

    #[test]
    fn a_sweep_from_a_date_keeps_only_what_changed_since() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "old.pdf", b"old");
        let past = std::time::UNIX_EPOCH + std::time::Duration::from_hours(24);
        let old = std::fs::File::options()
            .write(true)
            .open(dir.path().join("old.pdf"));
        old.unwrap().set_modified(past).unwrap();
        write_file(dir.path(), "new.pdf", b"new");
        let swept = scan_dir(dir.path(), chrono::NaiveDate::from_ymd_opt(2026, 1, 1)).unwrap();
        let names: Vec<_> = swept.iter().map(|row| row.filename.as_str()).collect();
        assert_eq!(names, ["new.pdf"]);
    }

    #[tokio::test]
    async fn a_clean_reads_only_the_named_matter() {
        use crate::projects::test_login::{answer, site};
        let (named, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (server, _login) = site(serde_json::json!([
            {"id": named, "code": "example"}, {"id": other, "code": "other"}
        ]))
        .await;
        let documents = format!("/app/api/projects/{named}/documents");
        answer(&server, "GET", &documents, 200, serde_json::json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "loose.pdf", b"loose");
        let base = server.uri();
        let project = Some("example");
        super::clean_already_filed(dir.path(), project, false, &base, "synthetic", None)
            .await
            .unwrap();
        let asked = server.received_requests().await.unwrap();
        let other = other.to_string();
        assert!(!asked
            .iter()
            .any(|request| request.url.path().contains(&other)));
        assert!(dir.path().join("loose.pdf").is_file());
    }

    /// Bytes that change while they move are put back, and when the original
    /// path was taken meanwhile the error names where the download is.
    #[test]
    fn a_download_that_changes_in_transit_is_restored_or_located() {
        let downloads = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let original = write_file(downloads.path(), "filed.pdf", b"filed");
        let candidate = scanned(downloads.path(), "filed.pdf");
        let changed_in_transit = |path: &Path| {
            let destination = super::move_to_trash(path, Some(trash.path()))?;
            std::fs::write(&destination, b"later")?;
            Ok(destination)
        };
        let error =
            super::checked_cleanup_move(&original, &candidate, &changed_in_transit).unwrap_err();
        assert!(error.to_string().contains("restored the download"));
        assert_eq!(std::fs::read(&original).unwrap(), b"later");
        assert!(std::fs::read_dir(trash.path()).unwrap().next().is_none());

        std::fs::remove_file(&original).unwrap();
        write_file(downloads.path(), "filed.pdf", b"filed");
        let candidate = scanned(downloads.path(), "filed.pdf");
        let path_taken = |path: &Path| {
            let destination = changed_in_transit(path)?;
            std::fs::write(path, b"newer download")?;
            Ok(destination)
        };
        let error = super::checked_cleanup_move(&original, &candidate, &path_taken).unwrap_err();
        assert!(error.to_string().contains("could not restore the download"));
        assert_eq!(std::fs::read(&original).unwrap(), b"newer download");
        assert_eq!(
            std::fs::read(trash.path().join("filed.pdf")).unwrap(),
            b"later"
        );
    }
}
