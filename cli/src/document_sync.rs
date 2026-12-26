//! Project document staging: upload bytes, retain only source-safe pointers.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use model::document_pointers::{MatterFolder, ENGAGEMENT_KINDS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::document_deletion::{
    deletion_prompt, record_actioned, short_commit, RemovedPointers, RETENTION_DAYS,
};
use crate::document_reconcile::{
    decide, Approval, Asker, Decision, Facts, LiveFact, PointerFact, Resolution, TerminalPrompter,
};
use crate::remote::DocumentClient;

/// The committed root of a Project repository's document pointers.
///
/// `blobs/<slug>.yaml` is the [Blob](../../docs/glossary/blob.md): YAML only,
/// tracked in Git, naming the live revision of the document at
/// `documents/<slug>`. The two roots mirror each other path for path.
pub const POINTER_DIRECTORY: &str = "blobs";

/// The wholly Git-ignored root a Project repository's document bytes are
/// staged into and pulled down to. The root `.gitignore` ignores all of it,
/// so no byte below it can be committed and no pointer is ever written here.
pub const DOCUMENT_DIRECTORY: &str = "documents";

/// The pointer `blobs/<slug>.yaml` for the bytes at `documents/<slug>`.
#[must_use]
pub fn pointer_path_for_slug(root: &Path, slug: &Path) -> PathBuf {
    let mut path = root.join(POINTER_DIRECTORY).join(slug).into_os_string();
    path.push(format!(".{POINTER_EXTENSION}"));
    PathBuf::from(path)
}

/// Resolve a local copy to an existing identity, or to the slug and folder
/// its path names: a standard matter folder or the Project's own.
pub fn slug_of_document_bytes(
    root: &Path,
    relative: &Path,
) -> Result<(PathBuf, Option<model::document_pointers::Folder>)> {
    let folder = crate::document_layout::folder_of(relative);
    if let Some(committed) = committed_slug_of_document_bytes(root, relative)? {
        return Ok(committed);
    }
    if model::document_pointers::is_legacy_rooted_slug(relative) {
        return Ok((relative.to_path_buf(), folder));
    }
    Ok(crate::document_layout::slug_of_bytes(relative))
}

/// One pointer a checkout has on disk: its path below the root, the slug that
/// path names, and what it records.
pub(crate) struct CommittedPointer {
    pub(crate) relative: PathBuf,
    pub(crate) slug: PathBuf,
    pub(crate) pointer: model::document_pointers::DocumentPointer,
}

/// Read every pointer below `blobs/` whose slug is `wanted`.
pub(crate) fn committed_pointers(
    root: &Path,
    wanted: impl Fn(&Path) -> bool,
) -> Result<Vec<CommittedPointer>> {
    let mut found = Vec::new();
    for relative in crate::document_read::discover_pointers(root)? {
        if let Some(slug) = slug_for_pointer(&relative).filter(|slug| wanted(slug)) {
            let pointer = read_pointer(&root.join(&relative))?;
            found.extend(pointer.map(|pointer| CommittedPointer {
                relative,
                slug,
                pointer,
            }));
        }
    }
    Ok(found)
}

type LocatedDocument = (PathBuf, Option<model::document_pointers::Folder>);

/// Resolve an existing Blob by the path where it actually keeps the bytes.
pub(crate) fn committed_slug_of_document_bytes(
    root: &Path,
    relative: &Path,
) -> Result<Option<LocatedDocument>> {
    let mut found = None;
    let target = crate::document_layout::bytes_path(root, relative);
    for CommittedPointer { slug, pointer, .. } in committed_pointers(root, |_| true)? {
        let folder = pointer
            .checkout_path
            .is_none()
            .then(|| pointer.matter_folder());
        if crate::document_layout::document_path(root, &slug, &pointer) == target
            && found.replace((slug, folder)).is_some()
        {
            return Err(anyhow!(
                "multiple identities use provider checkout placement or legacy document path"
            ));
        }
    }
    Ok(found)
}

/// The bytes `documents/<slug>` a pointer `blobs/<slug>.yaml` names.
#[must_use]
pub fn document_path_for_slug(root: &Path, slug: &Path) -> PathBuf {
    root.join(DOCUMENT_DIRECTORY).join(slug)
}

/// The slug a pointer path below `blobs/` names, its pointer extension
/// stripped, or `None` when `relative` (root-relative) is not a pointer there.
pub fn slug_for_pointer(relative: &Path) -> Option<PathBuf> {
    let below = relative.strip_prefix(POINTER_DIRECTORY).ok()?;
    below
        .to_str()
        .and_then(strip_pointer_extension)
        .map(PathBuf::from)
}

/// The extension Navigator writes a document pointer with.
///
/// `.yaml`, matching every other YAML file Navigator owns in a Project
/// repository — `navigator.yaml`, `seeds/*.yaml`, `.sops.yaml`. Pointers were
/// the one exception (LAW-25), and the extension is in the CLI's own help
/// text, so it taught itself to every next repository.
///
/// `.github/workflows/*.yml` is GitHub's own convention and is not ours to
/// change.
pub const POINTER_EXTENSION: &str = "yaml";

/// Every extension a document pointer may be *read* at.
///
/// Writing one spelling while reading both is what lets a fleet-wide rename
/// happen after the release rather than atomically with it. The retired
/// `.yml` stays readable until no repository carries one.
///
/// This must be the only place the set is spelled. The walkers match on
/// extension, so a repository that renames ahead of the CLI reports
/// `0 pointer(s)` and passes — indistinguishable from having no documents at
/// all. That silent-pass failure is why the contract is central and not
/// per-command.
pub const POINTER_READ_EXTENSIONS: &[&str] = &[POINTER_EXTENSION, "yml"];

/// Whether `path` names a committed document pointer, in either spelling.
///
/// An [`AUTHORITY_SIDECAR_EXTENSION`] path is excluded even though its own
/// last extension is also `yaml`: a sidecar is pre-upload input a lawyer
/// wrote by hand, not a pointer `project sync` committed, and the two must never be
/// confused — `discover` sweeps the wrong one into the wrong list otherwise.
#[must_use]
pub fn is_pointer_path(path: &Path) -> bool {
    if is_authority_sidecar_path(path) {
        return false;
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| POINTER_READ_EXTENSIONS.contains(&extension))
}

/// The reserved sidecar extension for a staged `documents/cases/**` or
/// `documents/rules/**` capture: `<capture-filename>.authority.yaml`,
/// alongside the capture itself. Extends the same `<source>.<extension>`
/// naming [`is_pointer_path`] already reads pointers under, rather than
/// inventing a second scheme — the trailing `.yaml` is why [`is_pointer_path`]
/// must exclude it by name.
pub const AUTHORITY_SIDECAR_EXTENSION: &str = "authority.yaml";

/// Whether `path` names an Authority capture's sidecar.
#[must_use]
pub fn is_authority_sidecar_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(&format!(".{AUTHORITY_SIDECAR_EXTENSION}")))
}

/// The sidecar path for a staged Authority capture at `path`, following the
/// same `<source>.<extension>` convention [`pointer_path_for_source`] writes
/// a pointer at.
fn authority_sidecar_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.{AUTHORITY_SIDECAR_EXTENSION}", path.display()))
}

/// The Authority folder `relative` (a staged path below `documents/`) is
/// captured under, or `None` when it names an ordinary Project document.
///
/// `documents/cases/**` and `documents/rules/**` are Authorities — global
/// reference data with no `project_id` (see the glossary's Authority entry)
/// — routed through `navigator site authorities create` rather than filed as a Project
/// document. The two folders split [`rules::citation::AuthorityClass`]:
/// `cases/` holds case law, `rules/` holds everything else (statutes,
/// regulations, administrative proceedings, and secondary sources) —
/// [`authority_class_belongs_in_folder`] enforces the split against the
/// sidecar's own declared `class`.
pub(crate) fn authority_capture_folder(relative: &Path) -> Option<&'static str> {
    match top_folder(relative) {
        Some("cases") => Some("cases"),
        Some("rules") => Some("rules"),
        _ => None,
    }
}

/// Whether `class` (an [`AuthorityClass`](rules::citation::AuthorityClass)
/// wire value) belongs under `folder` — `"cases"` for `case_law` alone,
/// `"rules"` for every other class. A mismatch (a statute staged under
/// `cases/`, or case law staged under `rules/`) is refused by
/// [`read_authority_sidecar`] before either the network or
/// `documents/.gitignore` is touched, the same preflight discipline
/// [`validate_invoice_filename`] uses for `documents/invoices/`.
fn authority_class_belongs_in_folder(class: &str, folder: &str) -> bool {
    match folder {
        "cases" => class == "case_law",
        "rules" => class != "case_law",
        _ => false,
    }
}

/// Whether `relative` is a `documents/invoices/**` staged file.
#[must_use]
pub fn is_invoice_capture(relative: &Path) -> bool {
    top_folder(relative) == Some("invoices")
}

/// The first component of `relative`, the folder convention every
/// path-below-`documents/` rule reads.
fn top_folder(relative: &Path) -> Option<&str> {
    relative
        .components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
}

/// The synthetic invoice-number filename shape this workspace's fixtures use:
/// `INV-` followed by one or more ASCII digits, then any extension (the
/// issue's own `INV-n.pdf` example). Real billing-system invoice numbering
/// is firm-confidential and not modeled here — this is a simple, documented
/// placeholder a synthetic fixture can satisfy, not an attempt to reproduce
/// a real numbering scheme.
#[must_use]
pub fn is_invoice_filename(filename: &str) -> bool {
    let Some((stem, _extension)) = filename.rsplit_once('.') else {
        return false;
    };
    stem.strip_prefix("INV-").is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Refuse a `documents/invoices/**` file whose name does not match
/// [`is_invoice_filename`], per the issue's optional (but in-scope) folder
/// rule.
pub fn validate_invoice_filename(path: &Path) -> Result<()> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("{} has no filename", path.display()))?;
    if is_invoice_filename(filename) {
        Ok(())
    } else {
        Err(anyhow!(
            "{} does not match the invoice filename pattern `INV-<digits>.<ext>` (e.g. INV-1.pdf)",
            path.display()
        ))
    }
}

/// Stamp `envelope_id` on the checkout pointer the notation's signed copy
/// files under (LAW-270). The link between a notation and its document is
/// the template code's leading segment — `onboarding__letter` files under
/// `blobs/Engagement/` with `kind: onboarding`, or under an earlier
/// `blobs/onboarding/` — so the candidates are the unstamped pointers of that
/// kind there and any under `blobs/<template_kind>/`, preferring a
/// `_signed.pdf` name. For an engagement letter that name is not a preference but
/// the gate's requirement (ENG-859: the id and the name imply each other),
/// so only those candidates qualify. Returns the pointer path that was
/// stamped, or `None` when no candidate matches — never a fabricated
/// pointer.
///
/// # Errors
///
/// Returns an error when the checkout tree cannot be walked or a pointer
/// file cannot be read or re-serialized.
pub fn link_envelope_to_pointer(
    root: &Path,
    template_kind: &str,
    envelope_id: uuid::Uuid,
) -> Result<Option<PathBuf>> {
    let blobs = root.join(POINTER_DIRECTORY);
    if !blobs.is_dir() {
        return Ok(None);
    }
    let is_engagement = ENGAGEMENT_KINDS.contains(&template_kind);
    let mut candidates = Vec::new();
    for entry in crate::files::walk(&blobs)? {
        if !entry.file_type().is_file() || !is_pointer_path(entry.path()) {
            continue;
        }
        let relative = crate::files::below(entry.path(), &blobs)?;
        // A folder-scoped pointer has at least `blobs/<folder>/<name>.yaml`.
        if relative.components().count() < 2 {
            continue;
        }
        let folder = top_folder(relative);
        let in_engagement = is_engagement && folder == Some(MatterFolder::Engagement.as_str());
        if folder != Some(template_kind) && !in_engagement {
            continue;
        }
        let Some(pointer) = read_pointer(entry.path())?.filter(|pointer| {
            pointer.docusign_envelope_id.is_none()
                && (!in_engagement || pointer.kind == template_kind)
        }) else {
            continue;
        };
        let filename = entry
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        // The gate names the *source* document (`retainer_signed.pdf`), not
        // the pointer (`retainer_signed.pdf.yaml`) — strip the pointer
        // extension the way `validate_folder_pointer_keys` reads the slug.
        let source_name = strip_pointer_extension(filename).unwrap_or(filename);
        if is_engagement && !is_signed_pdf_filename(source_name) {
            continue;
        }
        candidates.push((entry.into_path(), pointer));
    }
    // Prefer the signed-copy name, then the lexicographically first — a
    // stable, explainable choice a lawyer can reproduce.
    candidates.sort_by_key(|(path, _)| !path.to_string_lossy().contains("_signed.pdf"));
    let Some((path, pointer)) = candidates.into_iter().next() else {
        return Ok(None);
    };
    let stamped = model::document_pointers::DocumentPointer {
        docusign_envelope_id: Some(envelope_id),
        ..pointer
    };
    crate::files::write(&path, stamped.to_yaml()?)?;
    Ok(Some(path))
}

/// Whether `relative` (a path relative to `documents/`) is staged under one
/// of [`ENGAGEMENT_KINDS`].
fn is_signed_engagement_folder(relative: &Path) -> bool {
    top_folder(relative).is_some_and(|folder| ENGAGEMENT_KINDS.contains(&folder))
}

/// Whether `filename` carries the signed-copy suffix: `_signed.pdf` with a
/// non-empty name before it.
fn is_signed_pdf_filename(filename: &str) -> bool {
    filename
        .strip_suffix("_signed.pdf")
        .is_some_and(|stem| !stem.is_empty())
}

/// Enforce the `onboarding/`/`offboarding/`/`invoices/` pointer-key rules
/// (ENG-859). `relative` is the *source* document's path relative to
/// `documents/` — e.g. `onboarding/retainer_signed.pdf` — never its `.yaml`
/// pointer path.
///
/// An envelope-linked engagement pointer names the executed PDF or its
/// internal Certificate of Completion. The executed copy requires its
/// envelope ID. Under `invoices/`, every
/// pointer names its invoice record (LAW-507): a `stripe_invoice_id`, or the
/// `source` and `external_id` of money collected outside Stripe.
///
/// Only checks the ids' *shape* (`DocumentPointer::validate` enforces it);
/// resolving an envelope against `DocuSign` is `project gate --check`'s
/// separate live-check pass (ENG-863), not this offline rule.
pub fn validate_folder_pointer_keys(
    relative: &Path,
    pointer: &model::document_pointers::DocumentPointer,
) -> Result<()> {
    if is_signed_engagement_folder(relative) {
        let filename = relative
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let is_signed_name = is_signed_pdf_filename(filename);
        let has_envelope_id = pointer.docusign_envelope_id.is_some();
        let is_certificate = filename.ends_with("_certificate.pdf")
            && rules::c004::is_conventional_filename(filename);
        if is_certificate && has_envelope_id {
            anyhow::ensure!(
                pointer.visibility == "internal" && pointer.signing.is_none(),
                "{} must be an internal certificate with no signing method",
                relative.display()
            );
        }
        if has_envelope_id && !is_signed_name && !is_certificate {
            return Err(anyhow!(
                "{} carries docusign_envelope_id but is not named `<name>_signed.pdf` or a dated completion certificate",
                relative.display()
            ));
        }
        if is_signed_name && !has_envelope_id {
            return Err(anyhow!(
                "{} is named `_signed.pdf` but its pointer has no docusign_envelope_id",
                relative.display()
            ));
        }
    }
    if is_invoice_capture(relative) && !pointer.names_invoice_record() {
        return Err(anyhow!(
            "{} is under invoices/ but its pointer names no stripe_invoice_id, or source and external_id",
            relative.display()
        ));
    }
    Ok(())
}

/// `slug` without its pointer extension, in either spelling, or `None` when
/// it names no pointer at all.
#[must_use]
pub fn strip_pointer_extension(slug: &str) -> Option<&str> {
    POINTER_READ_EXTENSIONS
        .iter()
        .find_map(|extension| slug.strip_suffix(&format!(".{extension}")))
}

/// The text of `<root>/navigator.yaml` and what it declares.
pub(crate) fn load_manifest(root: &Path) -> Result<(String, crate::projects::manifest::Manifest)> {
    let contents = crate::files::read_to_string(&root.join(crate::projects::manifest::FILE))?;
    let manifest = crate::projects::manifest::parse(&contents).map_err(|error| anyhow!(error))?;
    Ok((contents, manifest))
}

/// Read and validate `<root>/navigator.yaml` — the one manifest every
/// document command (`project sync`, and the read verbs under `navigator site document`)
/// resolves its Project and login host from. Returns `(project, host)`.
///
/// Routes through [`crate::projects::manifest::parse`], the one reader that
/// accepts both the current `project: {host, name}` shape and the deprecated
/// flat `project:`/`host:` shape, so a v2 manifest never fails with a
/// `serde_yaml` type-mismatch instead of this command's own error.
pub fn read_manifest(root: &Path) -> Result<(String, Option<String>)> {
    let (_, manifest) = load_manifest(root)?;
    let project = manifest
        .project
        .filter(|project| !project.trim().is_empty())
        .ok_or_else(|| anyhow!("navigator.yaml must name a Project"))?;
    Ok((project, manifest.host))
}

/// Resolve the pointer for one staged binary: the Authority route for
/// `documents/cases/**` and `documents/rules/**`, or the ordinary per-Project
/// document upload for everything else. `local_only_documents` already
/// reported any invoice filename that breaks the rule, so the ordinary route
/// never sees a rejected one.
#[allow(clippy::too_many_arguments)]
async fn resolve_pointer_for_binary(
    client: &DocumentClient,
    host: Option<&str>,
    path: &Path,
    bytes: &[u8],
    relative: &Path,
    slug: &str,
    existing_pointer: Option<&model::document_pointers::DocumentPointer>,
    dropped_into: Option<model::document_pointers::Folder>,
    review_head: Option<crate::remote::ReviewHead>,
) -> Result<model::document_pointers::DocumentPointer> {
    if let Some(folder) = authority_capture_folder(relative) {
        return sync_authority_capture(host, path, bytes, existing_pointer, folder).await;
    }
    // A new file takes the kind its slug names, else its matter folder's.
    let kind = existing_pointer.map_or_else(
        || match (inferred_kind(Path::new(slug)), dropped_into.as_ref()) {
            ("unclassified", Some(folder))
                if *folder == MatterFolder::Engagement && names_closing_letter(relative) =>
            {
                "offboarding"
            }
            ("unclassified", Some(folder)) => folder.default_kind(),
            (kind, _) => kind,
        },
        |pointer| pointer.kind.as_str(),
    );
    if existing_pointer.is_none() {
        if let Some(note) = receipt_outside_costs(relative, kind) {
            eprintln!("{note}");
        }
    }
    let desired_visibility = existing_pointer.map_or_else(
        || "internal".to_string(),
        |pointer| pointer.visibility.clone(),
    );
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| anyhow!("file path has no filename"))?;
    let metadata = existing_pointer
        .and_then(|pointer| pointer.receipt.as_ref())
        .map(|receipt| serde_json::json!({ "receipt": receipt }));
    let execution = crate::remote::DocumentExecution {
        folder: dropped_into
            .filter(|folder| !folder.is(model::document_pointers::MatterFolder::for_kind(kind))),
        review_head,
        ..Default::default()
    };
    let uploaded_pointer = client
        .upload_bytes_with_details(
            filename,
            bytes,
            kind,
            Some(&desired_visibility),
            None,
            Some(content_type(path)),
            Some(slug),
            metadata,
            None,
            None,
            &execution,
            None,
        )
        .await?;
    validate_upload_receipt(&uploaded_pointer, bytes)?;
    Ok(uploaded_pointer)
}

/// Write one resolved pointer for `path`, restoring the previous pointer if
/// the source changed underneath the upload. The bytes stay where they are.
fn commit_pointer_for_source(
    root: &Path,
    path: &Path,
    pointer_path: &Path,
    pointer: &model::document_pointers::DocumentPointer,
    bytes: &[u8],
    existing_pointer_raw: Option<&str>,
    has_existing_pointer: bool,
) -> Result<()> {
    ensure_source_is_unchanged(path, bytes)?;
    let pointer_yaml = pointer.to_yaml()?;
    prepare_pointer_parent(root, pointer_path)?;
    ensure_document_path_is_safe(root, pointer_path, !has_existing_pointer, false)?;
    write_pointer_atomically(pointer_path, &pointer_yaml)?;
    if let Err(error) = ensure_source_is_unchanged(path, bytes) {
        restore_pointer_after_source_change(
            pointer_path,
            existing_pointer_raw,
            has_existing_pointer,
        )
        .map_err(|restore| anyhow!("{error:#}; restore pointer: {restore:#}"))?;
        return Err(error);
    }
    Ok(())
}

/// The Authority metadata a staged `documents/cases/**` or
/// `documents/rules/**` capture must supply via its sidecar
/// (`<capture>.authority.yaml`) — exactly the fields `navigator site
/// authorities create` needs and cannot reliably scrape from arbitrary HTML
/// `<meta>` tags.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthoritySidecar {
    class: String,
    citation: String,
    title: String,
    #[serde(default)]
    short_cite: Option<String>,
    #[serde(default)]
    publisher: Option<String>,
    #[serde(default)]
    issued_on: Option<String>,
    #[serde(default)]
    canonical_url: Option<String>,
    #[serde(default)]
    checked_on: Option<String>,
}

/// Read and parse one staged Authority capture's sidecar
/// (`<capture>.authority.yaml`), and enforce that its declared `class`
/// belongs under `folder` ([`authority_class_belongs_in_folder`]) — shared by
/// [`local_only_documents`], which reports a missing, malformed, or misfiled
/// sidecar instead of filing the capture, and by [`sync_authority_capture`],
/// which reads the same fields it validated.
fn read_authority_sidecar(path: &Path, folder: &str) -> Result<AuthoritySidecar> {
    let sidecar_path = authority_sidecar_path(path);
    let sidecar_raw = std::fs::read_to_string(&sidecar_path).with_context(|| {
        format!(
            "read {} (a documents/{folder}/ capture needs a sidecar carrying citation/class/title)",
            sidecar_path.display()
        )
    })?;
    let sidecar: AuthoritySidecar = serde_yaml::from_str(&sidecar_raw)
        .with_context(|| format!("parse {}", sidecar_path.display()))?;
    if !authority_class_belongs_in_folder(&sidecar.class, folder) {
        let other = if folder == "cases" { "rules" } else { "cases" };
        return Err(anyhow!(
            "{} declares class `{}`, which belongs under documents/{other}/, not documents/{folder}/",
            sidecar_path.display(),
            sidecar.class
        ));
    }
    Ok(sidecar)
}

/// Route one staged `documents/cases/**` or `documents/rules/**` capture
/// through `navigator site authorities create` instead of the ordinary per-Project
/// document upload — Authorities are global reference data with no
/// `project_id` (see the glossary's Authority entry), so filing one as a
/// Project document is the misclassification this routing exists to avoid.
///
/// Reads the capture's sidecar, archives the bytes through the same
/// authenticated door `navigator site authorities create` uses, and returns
/// a [`model::document_pointers::DocumentPointer`] carrying the resulting
/// `authority_id` alongside `sha256`/`canonical_url`/`checked_on`/`created_at`
/// — reusing the existing pointer struct rather than a parallel shape.
/// `kind` is empty (LAW-82): the capture is archived under a global
/// Authority, never filed on this Project as a document, so no asset-lane
/// kind describes it and `project sync`/`gate --check` must not treat it as one.
async fn sync_authority_capture(
    host: Option<&str>,
    path: &Path,
    bytes: &[u8],
    existing_pointer: Option<&model::document_pointers::DocumentPointer>,
    folder: &str,
) -> Result<model::document_pointers::DocumentPointer> {
    let sidecar = read_authority_sidecar(path, folder)?;
    let authority = crate::authorities::create_authority(
        host,
        &crate::authorities::NewAuthorityArgs {
            class: &sidecar.class,
            citation: &sidecar.citation,
            title: &sidecar.title,
            short_cite: sidecar.short_cite.as_deref(),
            publisher: sidecar.publisher.as_deref(),
            issued_on: sidecar.issued_on.as_deref(),
            canonical_url: sidecar.canonical_url.as_deref(),
            checked_on: sidecar.checked_on.as_deref(),
            file: path,
            content_type: Some(content_type(path)),
        },
    )
    .await
    .with_context(|| format!("archive {} as an Authority", path.display()))?;
    let asset_id = authority
        .archived_asset_id
        .ok_or_else(|| anyhow!("authority create archived no asset for {}", path.display()))?;
    let version = existing_pointer.map_or(1, |pointer| pointer.current_version.version + 1);
    let previous_version = existing_pointer.map(|pointer| pointer.current_version.asset_id);
    let pointer = model::document_pointers::DocumentPointer {
        receipt: None,
        checkout_path: None,
        kind: String::new(),
        visibility: "internal".to_string(),
        folder: None,
        current_version: model::document_pointers::PointerVersion {
            version,
            asset_id,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            sha256: model::documents::sha256_hex(bytes),
            size_bytes: i64::try_from(bytes.len())
                .context("authority capture byte count does not fit in pointer")?,
            canonical_url: sidecar.canonical_url,
            checked_on: sidecar.checked_on,
        },
        previous_version,
        authority_id: Some(authority.id),
        // An Authority capture is never a signed engagement letter or an
        // invoice — those two keys are always absent here.
        docusign_envelope_id: None,
        retainer: None,
        stripe_invoice_id: None,
        source: None,
        external_id: None,
        signing: None,
        notarization: Vec::new(),
        // An Authority capture resolves the Authority keys, not exhibit
        // provenance — the evidence block is always absent here.
        evidence: None,
        service: Vec::new(),
    };
    pointer
        .validate()
        .map_err(|error| anyhow!("invalid authority pointer: {error}"))?;
    Ok(pointer)
}

/// Reconcile the complete caller-visible live document inventory into the
/// current Project checkout, including documents whose pointer has never
/// existed locally.
/// What `navigator project sync` was asked to do.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // each flag is its own command-line switch
pub struct SyncRequest {
    pub dry_run: bool,
    pub yes: bool,
    pub yes_delete: bool,
    /// `--pull`: download newer live revisions only.
    pub pull: bool,
    /// `--force-open`: overwrite a document an editor holds open.
    pub force_open: bool,
}

pub async fn run_project_sync(root: &Path, request: SyncRequest, only: Option<&Path>) -> ExitCode {
    match project_sync(root, request, only).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

/// One slug path or directory below `documents/` (or its Blob below
/// `blobs/`). Component matching keeps
/// `cases` distinct from `cases-old` and never widens an explicit scope.
#[derive(Debug, Clone, Default)]
pub struct DocumentScope(Option<PathBuf>);

impl DocumentScope {
    #[cfg(test)]
    #[must_use]
    pub fn all() -> Self {
        Self(None)
    }
    fn parse(root: &Path, only: Option<&Path>) -> Result<Self> {
        let Some(path) = only else {
            return Ok(Self(None));
        };
        if path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(anyhow!(
                "--only must name a path below documents/, mail/, or blobs/ without traversal"
            ));
        }
        let relative = path
            .strip_prefix(DOCUMENT_DIRECTORY)
            .or_else(|_| path.strip_prefix(POINTER_DIRECTORY))
            .or_else(|error| {
                path.starts_with(crate::document_layout::MAIL_DIRECTORY)
                    .then_some(path)
                    .ok_or(error)
            })
            .map_err(|_| anyhow!("--only must name a path below documents/, mail/, or blobs/"))?;
        if relative.as_os_str().is_empty() {
            return Ok(Self(None));
        }
        let mut current = root.to_path_buf();
        for component in path.components() {
            current.push(component);
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) if metadata_is_symlink(&metadata) => {
                    return Err(anyhow!(
                        "refusing to scope through symlink {}",
                        current.display()
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => {
                    return Err(error).with_context(|| format!("inspect {}", current.display()));
                }
            }
        }
        let source = match relative.to_str().and_then(strip_pointer_extension) {
            Some(slug) => PathBuf::from(slug),
            None if path.starts_with(DOCUMENT_DIRECTORY) => {
                slug_of_document_bytes(root, relative)?.0
            }
            None => relative.to_path_buf(),
        };
        if source.as_os_str().is_empty() {
            return Err(anyhow!(
                "--only must name a document or folder below a matter folder, not the whole folder"
            ));
        }
        Ok(Self(Some(source)))
    }

    pub(crate) fn includes(&self, relative: &Path) -> bool {
        self.0
            .as_ref()
            .is_none_or(|selected| relative.starts_with(selected))
    }
}

/// The local bytes of one document, as the sync saw them.
#[derive(Debug)]
struct LocalCopy {
    sha256: String,
    size: usize,
}

/// One live document set against its local bytes and its committed pointer.
#[derive(Debug)]
struct ProjectSyncPlan {
    label: String,
    /// The document identity, `None` for a live row that has no slug (and so
    /// cannot take a new revision).
    slug: Option<String>,
    /// The pointer the live row describes.
    pointer: model::document_pointers::DocumentPointer,
    /// The pointer committed in the checkout, if any.
    committed: Option<model::document_pointers::DocumentPointer>,
    pointer_target: PathBuf,
    document_target: PathBuf,
    previous_document_target: Option<PathBuf>,
    pointer_changed: bool,
    local: Option<LocalCopy>,
    /// The newest live revision's number (the chain length) and size.
    live_revision: usize,
    live_size: i64,
    /// The folder the live row sits in (LAW-241); `None` is the kind's
    /// default placement.
    live_folder: Option<String>,
    decision: Decision,
    /// The commit that removed this document's pointer, when it did.
    removed_in: Option<String>,
    /// Keys the committed pointer records that the live revision does not
    /// carry: the live row names new bytes, so the pointer is rewritten
    /// without them. Reported, never dropped silently.
    dropped_keys: Vec<&'static str>,
}

/// The execution and external-id keys a pointer records by hand or from an
/// integration, which the live inventory does not model.
fn recorded_external_keys(
    pointer: &model::document_pointers::DocumentPointer,
) -> Vec<&'static str> {
    let mut keys = Vec::new();
    if pointer.docusign_envelope_id.is_some() {
        keys.push("docusign_envelope_id");
    }
    if pointer.stripe_invoice_id.is_some() {
        keys.push("stripe_invoice_id");
    }
    if pointer.external_id.is_some() {
        keys.push("source");
        keys.push("external_id");
    }
    if pointer.signing.is_some() {
        keys.push("signing");
    }
    if !pointer.notarization.is_empty() {
        keys.push("notarization");
    }
    if !pointer.service.is_empty() {
        keys.push("service");
    }
    keys
}

/// Carry what a committed pointer records by hand or from an integration onto
/// the pointer an upload just produced: the server models none of the two ids,
/// and a signing or notarization block stays unless the live row now has one.
fn carry_recorded_keys(
    pointer: &mut model::document_pointers::DocumentPointer,
    from: &model::document_pointers::DocumentPointer,
) {
    pointer.folder.clone_from(&from.folder);
    pointer.docusign_envelope_id = from.docusign_envelope_id;
    pointer
        .stripe_invoice_id
        .clone_from(&from.stripe_invoice_id);
    pointer.source = from.source;
    pointer.external_id.clone_from(&from.external_id);
    pointer.signing = pointer.signing.or(from.signing);
    if pointer.notarization.is_empty() {
        pointer.notarization.clone_from(&from.notarization);
    }
    if pointer.evidence.is_none() {
        pointer.evidence.clone_from(&from.evidence);
    }
    if pointer.receipt.is_none() && pointer.kind == "receipt" {
        pointer.receipt.clone_from(&from.receipt);
    }
    if pointer.service.is_empty() {
        pointer.service.clone_from(&from.service);
    }
}

fn dropped_keys_note(plan: &ProjectSyncPlan) -> String {
    format!(
        "{}: the new live revision does not carry {}; the rewritten pointer omits {}",
        plan.label,
        plan.dropped_keys.join(", "),
        if plan.dropped_keys.len() == 1 {
            "it"
        } else {
            "them"
        }
    )
}

/// The folder reconciliation `project sync` carries out for one document
/// (LAW-241): the committed pointer's `folder:` key is the lawyer's stated
/// intent, and the live row is moved to agree with it.
#[derive(Debug, PartialEq, Eq)]
enum FolderChange {
    /// File the document in this folder.
    Set(String),
    /// File the document where its kind's default placement puts it.
    Clear,
}

/// What sync must change so the live row sits where the committed pointer
/// says (LAW-241). `None` — nothing to do — when the document is being
/// deleted, cannot be reconciled at all, the committed pointer records
/// nothing about the row it does not govern (its `asset_id` names a
/// different revision), or the live row already agrees with the pointer.
fn folder_reconcile(plan: &ProjectSyncPlan) -> Option<FolderChange> {
    if plan.removed_in.is_some() || matches!(plan.decision, Decision::CouldNotReconcile(_)) {
        return None;
    }
    let committed = plan.committed.as_ref()?;
    if committed.current_version.asset_id != plan.pointer.current_version.asset_id
        || committed.current_version.sha256 != plan.pointer.current_version.sha256
    {
        return None;
    }
    let target = committed
        .folder
        .as_ref()
        .map(model::document_pointers::Folder::as_str);
    if target == plan.live_folder.as_deref() {
        return None;
    }
    Some(match target {
        Some(folder) => FolderChange::Set(folder.to_string()),
        None => FolderChange::Clear,
    })
}

/// Where the live row files a document, for a message.
fn live_folder_note(plan: &ProjectSyncPlan) -> String {
    plan.live_folder.as_deref().map_or_else(
        || "its kind's default placement".to_string(),
        str::to_string,
    )
}

/// Keep each committed pointer's `folder:` in step with a live move.
///
/// A `folder:` edit the checkout has not committed is the lawyer's stated
/// intent, and sync files the live row there (LAW-241). A committed pointer
/// that no edit touched and whose live row now sits elsewhere is stale: a
/// colleague moved the document. Its `folder:` takes the live Matter Folder,
/// so the next sync does not move the document back and the committed
/// pointers agree with the live record. A checkout that is not a Git
/// repository cannot tell the two apart and keeps the LAW-241 behavior.
/// Returns the pointers rewritten, or that a dry run would rewrite.
fn adopt_live_folders(
    root: &Path,
    plans: &[ProjectSyncPlan],
    dry_run: bool,
) -> Result<BTreeSet<PathBuf>> {
    let moved: Vec<_> = plans
        .iter()
        .filter(|plan| folder_reconcile(plan).is_some())
        .filter_map(|plan| Some((plan, plan.committed.clone()?)))
        .collect();
    if moved.is_empty() {
        return Ok(BTreeSet::new());
    }
    let Some(edited) = crate::document_deletion::edited_pointers(root) else {
        return Ok(BTreeSet::new());
    };
    let mut adopted = BTreeSet::new();
    for (plan, mut pointer) in moved {
        let relative = plan
            .pointer_target
            .strip_prefix(root)
            .ok()
            .and_then(|relative| slash_path(relative).ok());
        if relative.is_none_or(|relative| edited.contains(&relative)) {
            continue;
        }
        pointer.folder =
            model::document_pointers::Folder::parse_optional(plan.live_folder.as_deref())?;
        let note = live_folder_note(plan);
        if dry_run {
            println!(
                "would keep {} in {note}, where a live move filed it",
                plan.label
            );
        } else {
            write_pointer_atomically(&plan.pointer_target, &pointer.to_yaml()?)?;
            println!(
                "kept {} in {note}, where a live move filed it; commit the pointer",
                plan.label
            );
        }
        adopted.insert(plan.pointer_target.clone());
    }
    Ok(adopted)
}

/// The dry-run line for a folder change (LAW-241), pure so tests can pin
/// the wording without capturing stdout.
fn folder_dry_run_note(plan: &ProjectSyncPlan) -> Option<String> {
    match folder_reconcile(plan) {
        Some(FolderChange::Set(folder)) => Some(format!("would refile {} in {folder}", plan.label)),
        Some(FolderChange::Clear) => Some(format!(
            "would refile {} where its kind's default placement puts it",
            plan.label
        )),
        None => None,
    }
}

/// The local file at `path`, hashed, or `None` when it does not exist.
fn read_local_copy(path: &Path) -> Result<Option<LocalCopy>> {
    Ok(read_if_present(path)?.map(|bytes| LocalCopy {
        sha256: model::documents::sha256_hex(&bytes),
        size: bytes.len(),
    }))
}

/// The bytes at `path`, or `None` when no file is there.
fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

fn inventory_filename(document: &crate::remote::LiveDocumentSummary) -> Result<String> {
    let filename = document
        .filename
        .as_deref()
        .filter(|name| {
            let path = Path::new(name);
            path.components().count() == 1 && path.file_name().is_some()
        })
        .ok_or_else(|| anyhow!("document {} has no safe filename", document.id))?;
    Ok(filename.to_string())
}

fn inventory_relative_path(document: &crate::remote::LiveDocumentSummary) -> Result<PathBuf> {
    if let Some(slug) = document.slug.as_deref() {
        let relative = PathBuf::from(slug);
        if !is_safe_slug(&relative) {
            return Err(anyhow!("document {} has unsafe slug `{slug}`", document.id));
        }
        return Ok(relative);
    }
    Ok(PathBuf::from("unclassified")
        .join(document.id.to_string())
        .join(inventory_filename(document)?))
}

/// Whether `relative` is a slug that stays below the root it is joined to:
/// non-empty, relative, and made only of ordinary components.
fn is_safe_slug(relative: &Path) -> bool {
    relative.file_name().is_some()
        && relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn pointer_target_for_document(root: &Path, relative: &Path) -> Result<PathBuf> {
    let target = pointer_path_for_slug(root, relative);
    let retired = target.with_extension("yml");
    if retired.exists() {
        return Err(anyhow!(
            "{} uses a retired pointer suffix; rename it to {} before syncing",
            retired.display(),
            target.display()
        ));
    }
    Ok(target)
}

/// The conventional slug (C004) proposed for a document staged as `slug`,
/// dated by the checkout's `matter:` block: folder components survive and
/// only the file name is renamed — `Work Product/complaint-2026-10-14.pdf`
/// proposes `Work Product/2026.10.14_complaint.pdf`. `None` keeps the name
/// as given: no readable manifest or `filed_on` (a manifest's own problems
/// are the gate's to report), or a name already conventional.
#[must_use]
pub fn propose_conventional_slug(root: &Path, slug: &str) -> Option<String> {
    let path = Path::new(slug);
    let name = path.file_name()?.to_str()?;
    if rules::c004::is_conventional_filename(name) {
        return None;
    }
    let document: serde_yaml::Value = serde_yaml::from_str(
        &std::fs::read_to_string(root.join(crate::projects::manifest::FILE)).ok()?,
    )
    .ok()?;
    let filed_on = document
        .get(crate::projects::matter::KEY)?
        .get("filed_on")?
        .as_str()?;
    let proposed = rules::c004::proposed_filename(filed_on, name)?;
    Some(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(proposed).display().to_string()
        }
        _ => proposed,
    })
}

pub fn write_uploaded_pointer(
    root: &Path,
    slug: &str,
    pointer: &model::document_pointers::DocumentPointer,
) -> Result<PathBuf> {
    let relative = PathBuf::from(slug);
    if !is_safe_slug(&relative) {
        return Err(anyhow!("document has unsafe slug `{slug}`"));
    }
    let blobs = root.join(POINTER_DIRECTORY);
    ensure_documents_tree_is_safe(&blobs)?;
    let path = pointer_target_for_document(root, &relative)?;
    crate::files::create_parent(&path)?;
    ensure_documents_tree_is_safe(&blobs)?;
    ensure_document_path_is_safe(root, &path, true, true)?;
    let mut pointer = pointer.clone();
    let recorded_evidence = read_pointer(&path)?
        .filter(|existing| {
            existing.current_version.asset_id == pointer.current_version.asset_id
                && existing.current_version.sha256 == pointer.current_version.sha256
        })
        .and_then(|existing| existing.evidence);
    if let Some(local) = recorded_evidence {
        let evidence = pointer.evidence.get_or_insert_with(Default::default);
        evidence.dated_at = evidence.dated_at.or(local.dated_at);
        evidence.source = evidence.source.take().or(local.source);
        evidence.confidence = evidence.confidence.or(local.confidence);
        if evidence.supports.is_empty() {
            evidence.supports = local.supports;
        }
    }
    write_pointer_atomically(&path, &pointer.to_yaml()?)?;
    Ok(path)
}

pub fn raw_document_is_git_ignored(root: &Path, target: &Path) -> Result<()> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| anyhow!("{} is outside {}", target.display(), root.display()))?;
    let status = std::process::Command::new("git")
        .args(["check-ignore", "--quiet", "--"])
        .arg(relative)
        .current_dir(root)
        .status()
        .with_context(|| format!("verify Git ignores {}", relative.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(anyhow!(
            "refusing to download {} because Git does not ignore it",
            relative.display()
        ))
    }
}

/// A raw copy `target` below `root/documents` may be (re)written only when no
/// component is a symlink and Git ignores it.
pub fn ensure_managed_copy_target(root: &Path, target: &Path) -> Result<()> {
    ensure_document_path_is_safe(root, target, true, false)?;
    raw_document_is_git_ignored(root, target)
}

/// The path of every committed pointer, by the asset id its current revision
/// names. Read only when a pointer looks removed, to tell a move from a
/// deletion.
fn local_pointer_assets(root: &Path) -> Result<BTreeMap<Uuid, String>> {
    let mut homes = BTreeMap::new();
    for relative in crate::document_read::discover_pointers(root)? {
        if let Some(pointer) = read_pointer(&root.join(&relative))? {
            homes.insert(
                pointer.current_version.asset_id,
                display_relative(root, &root.join(&relative)),
            );
        }
    }
    Ok(homes)
}

/// The live Service records of a Project, by the served asset id.
pub type LiveService = BTreeMap<Uuid, Vec<model::project_service::ServiceRecord>>;

#[allow(clippy::too_many_lines)]
fn project_sync_plans_scoped(
    root: &Path,
    documents: Vec<crate::remote::LiveDocumentSummary>,
    removed: &RemovedPointers,
    scope: &DocumentScope,
    live_service: &LiveService,
) -> Result<Vec<ProjectSyncPlan>> {
    let mut pointer_homes: Option<BTreeMap<Uuid, String>> = None;
    let mut grouped: BTreeMap<String, Vec<crate::remote::LiveDocumentSummary>> = BTreeMap::new();
    for document in documents {
        let key = document
            .slug
            .clone()
            .unwrap_or_else(|| format!("@{}", document.id));
        grouped.entry(key).or_default().push(document);
    }
    let mut plans = Vec::with_capacity(grouped.len());
    for (_, revisions) in grouped {
        let current = revisions
            .first()
            .expect("invariant: a group opens with its first document");
        let relative = inventory_relative_path(current)?;
        if !scope.includes(&relative) {
            continue;
        }
        let pointer_target = pointer_target_for_document(root, &relative)?;
        let kind = current
            .kind
            .clone()
            .unwrap_or_else(|| "unclassified".to_string());
        // The live inventory carries neither external-id key, so they come
        // from the committed pointer — but only while it still names this
        // revision; a new revision has not been signed or invoiced yet.
        let committed = read_pointer(&pointer_target)?;
        // The same bytes under a new revision id (a re-upload, a re-slug) are
        // still the signed or invoiced instrument; different bytes are not.
        let local = committed.clone().filter(|local| {
            local.current_version.asset_id == current.id
                || local.current_version.sha256 == current.sha256_hex
        });
        let dropped_keys = match (&committed, &local) {
            (Some(committed), None) => recorded_external_keys(committed),
            _ => Vec::new(),
        };
        let folder = match &committed {
            Some(pointer) => pointer.folder.clone(),
            None => model::document_pointers::Folder::parse_optional(current.folder.as_deref())?
                .or_else(|| {
                    // Bytes already at `documents/<slug>` in one of the
                    // Project's own folders are where the owner keeps this
                    // document: its pointer takes that folder, and nothing
                    // moves them under a kind's default folder.
                    crate::document_layout::folder_of(&relative)
                        .filter(crate::document_layout::is_own_folder)
                        .filter(|_| root.join(DOCUMENT_DIRECTORY).join(&relative).is_file())
                }),
        };
        let pointer = model::document_pointers::DocumentPointer {
            receipt: model::documents::ReceiptMetadata::from_asset_metadata(
                &kind,
                current.metadata.as_ref().filter(|_| kind == "receipt"),
            )?,
            checkout_path: current
                .metadata
                .as_ref()
                .and_then(|m| m.get("drive_checkout_path"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            kind,
            visibility: current.visibility.clone(),
            folder,
            current_version: model::document_pointers::PointerVersion {
                version: revisions.len(),
                asset_id: current.id,
                created_at: normalize_created_at(&current.inserted_at),
                sha256: current.sha256_hex.clone(),
                size_bytes: current.byte_size,
                canonical_url: None,
                checked_on: None,
            },
            previous_version: revisions.get(1).map(|revision| revision.id),
            authority_id: None,
            // LAW-344: the live asset's metadata names the DocuSign
            // envelope the webhook's file-back stamped, so a synced
            // checkout's pointer carries the same envelope id the live
            // door reports. The committed pointer wins — sync never
            // rewrites an id a checkout already recorded.
            docusign_envelope_id: local
                .as_ref()
                .and_then(|local| local.docusign_envelope_id)
                .or_else(|| {
                    model::document_pointers::envelope_id_from_asset_metadata(
                        current.metadata.as_ref(),
                    )
                }),
            retainer: local
                .as_ref()
                .and_then(|local| local.retainer.clone())
                .or_else(|| {
                    model::document_pointers::retainer_from_asset_metadata(
                        current.metadata.as_ref(),
                    )
                }),
            stripe_invoice_id: local
                .as_ref()
                .and_then(|local| local.stripe_invoice_id.clone()),
            source: local.as_ref().and_then(|local| local.source),
            external_id: local.as_ref().and_then(|local| local.external_id.clone()),
            // The live record wins; a block recorded by hand on the committed
            // pointer is kept while the live row has none.
            signing: current
                .signing
                .or_else(|| local.as_ref().and_then(|local| local.signing)),
            // The live inventory carries no exhibit provenance; the
            // committed pointer's evidence block is kept.
            evidence: local.as_ref().and_then(|local| local.evidence.clone()),
            notarization: if current.notarization.is_empty() {
                local
                    .as_ref()
                    .map(|local| local.notarization.clone())
                    .unwrap_or_default()
            } else {
                current.notarization.clone()
            },
            // Every record on any revision of the chain: a served copy stays
            // served when the document takes a new revision. A hand-recorded
            // list is kept while the live Project has none.
            service: {
                let mut live: Vec<model::project_service::ServiceRecord> = revisions
                    .iter()
                    .filter_map(|revision| live_service.get(&revision.id))
                    .flatten()
                    .cloned()
                    .collect();
                live.sort_by(|a, b| (a.served_on, &a.recipient).cmp(&(b.served_on, &b.recipient)));
                if live.is_empty() {
                    local
                        .as_ref()
                        .map(|local| local.service.clone())
                        .unwrap_or_default()
                } else {
                    live
                }
            },
        };
        pointer
            .validate()
            .map_err(|error| anyhow!("invalid live pointer for {}: {error}", relative.display()))?;
        let pointer_changed = committed.as_ref() != Some(&pointer);
        let document_target = crate::document_layout::document_path(root, &relative, &pointer);
        let mut previous_document_target = committed
            .as_ref()
            .map(|prior| crate::document_layout::document_path(root, &relative, prior))
            .filter(|prior| prior != &document_target && prior.exists());
        if let Some(prior) = &committed {
            if previous_document_target.is_none()
                && revisions
                    .iter()
                    .any(|revision| revision.id == prior.current_version.asset_id)
                && prior.checkout_path.is_none()
                && pointer.checkout_path.is_none()
                && !crate::document_layout::is_sibling(&relative)
            {
                // A pulled Pointer may already name the new folder even when another checkout
                // reconciled the live row first. Find this identity's ignored local bytes.
                for folder in model::document_pointers::MatterFolder::ALL {
                    let candidate =
                        crate::document_layout::bytes_relative(&relative, &folder.into());
                    let path = crate::document_layout::bytes_path(root, &candidate);
                    if path == document_target || !path.try_exists()? {
                        continue;
                    }
                    if committed_slug_of_document_bytes(root, &candidate)?
                        .is_some_and(|(slug, _)| slug != relative)
                    {
                        continue;
                    }
                    if previous_document_target.replace(path).is_some() {
                        return Err(anyhow!("multiple local copies of {}", relative.display()));
                    }
                }
            }
        }
        // Only a committed pointer names a previous placement.
        if let (Some(previous), Some(prior)) = (&previous_document_target, &committed) {
            ensure_document_path_is_safe(root, previous, false, true)?;
            if !matches_digest(previous, &prior.current_version.sha256)? {
                return Err(anyhow!(
                    "document placement changed but local bytes were edited: {}",
                    previous.display()
                ));
            }
            if document_target.exists() {
                return Err(anyhow!(
                    "document placement destination is occupied: {}",
                    document_target.display()
                ));
            }
        }
        let local_copy = read_local_copy(
            previous_document_target
                .as_deref()
                .unwrap_or(&document_target),
        )?;
        let chain: Vec<Uuid> = revisions.iter().map(|revision| revision.id).collect();
        // A repository that removed this document's pointer is asking to
        // delete it. A closed_repository archive is never deleted by sync, and
        // a pointer that merely moved (an asset id another pointer still
        // names) is not a removal. A chain with no pointer history is not a
        // sync deletion; retire that mistaken chain with `site document retire`.
        let removed_in = match (&committed, current.slug.as_deref()) {
            (None, Some(slug)) if current.kind.as_deref() != Some("closed_repository") => {
                removed.pending_removal(slug).map(str::to_string)
            }
            _ => None,
        };
        let moved_to = if removed_in.is_some() {
            let homes = match &mut pointer_homes {
                Some(homes) => homes,
                slot => slot.insert(local_pointer_assets(root)?),
            };
            chain.iter().find_map(|id| homes.get(id).cloned())
        } else {
            None
        };
        let mut decision = decide(&Facts {
            removed_in: removed_in.as_deref().filter(|_| moved_to.is_none()),
            local: local_copy.as_ref().map(|copy| copy.sha256.as_str()),
            pointer: committed.as_ref().map(|committed| PointerFact {
                asset_id: committed.current_version.asset_id,
                sha256: &committed.current_version.sha256,
            }),
            live: Some(LiveFact {
                operative: current.id,
                sha256: &current.sha256_hex,
                chain: &chain,
            }),
        });
        if decision == Decision::Nothing && (pointer_changed || previous_document_target.is_some())
        {
            decision = Decision::RewritePointer;
        }
        if moved_to.is_some() {
            decision = Decision::CouldNotReconcile(
                "its pointer moved to another path; use `navigator site document reslug` to move the live document too",
            );
        }
        // A live row with no slug has no identity a new revision could join.
        if current.slug.is_none() && decision == Decision::Upload {
            decision = Decision::CouldNotReconcile(
                "the live row has no slug, so local edits cannot be uploaded as a revision",
            );
        }
        plans.push(ProjectSyncPlan {
            label: slash_path(&crate::document_layout::bytes_path(
                Path::new(""),
                &relative,
            ))?,
            slug: current.slug.clone(),
            pointer,
            committed,
            pointer_target,
            document_target,
            previous_document_target,
            pointer_changed,
            local: local_copy,
            live_revision: revisions.len(),
            live_size: current.byte_size,
            live_folder: current.folder.clone(),
            decision,
            removed_in,
            dropped_keys,
        });
    }
    Ok(plans)
}

#[cfg(test)]
fn project_sync_plans(
    root: &Path,
    documents: Vec<crate::remote::LiveDocumentSummary>,
    removed: &RemovedPointers,
) -> Result<Vec<ProjectSyncPlan>> {
    project_sync_plans_scoped(
        root,
        documents,
        removed,
        &DocumentScope(None),
        &LiveService::new(),
    )
}

/// One Authority capture's raw copy: a committed pointer under
/// `documents/cases` or `documents/rules` carrying an `authority_id`, whose
/// bytes live only in the Authority archive.
struct AuthorityCopy {
    label: String,
    authority_id: Uuid,
    target: PathBuf,
    sha256: String,
    size_bytes: i64,
    missing: bool,
}

/// The Authority copies a checkout's committed pointers name. Authority
/// pointers are not Project documents, so the inventory never lists them.
fn authority_copies(root: &Path, scope: &DocumentScope) -> Result<Vec<AuthorityCopy>> {
    let mut copies = Vec::new();
    for CommittedPointer {
        relative, pointer, ..
    } in committed_pointers(root, |slug| {
        scope.includes(slug) && authority_capture_folder(slug).is_some()
    })? {
        let Some(authority_id) = pointer.authority_id else {
            continue;
        };
        let target = pull_target(root, &relative)?;
        let missing = !matches_digest(&target, &pointer.current_version.sha256)?;
        copies.push(AuthorityCopy {
            label: display_relative(root, &target),
            authority_id,
            target,
            sha256: pointer.current_version.sha256,
            size_bytes: pointer.current_version.size_bytes,
            missing,
        });
    }
    Ok(copies)
}

/// How one plan resolved once its question, if it had one, was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Nothing,
    /// Write the pointer; the bytes already match.
    Pointer,
    /// Write the pointer and download the live revision.
    Fetch,
    /// Upload the local bytes as a new revision.
    Upload,
    /// Soft-delete the live document: its pointer was removed.
    Delete,
    Declined,
    /// No terminal and no `--yes`: the item was left as it was.
    Refused,
    /// Reported only; neither side is touched.
    Unreconciled,
    /// Held back, with the reason: an open document, or a write `--pull`
    /// never makes.
    Held(&'static str),
}

/// Why `plan` is held back in this mode; see [`crate::document_pull::held`].
fn held_back(plan: &ProjectSyncPlan, pull: bool, force_open: bool) -> Option<&'static str> {
    crate::document_pull::held(
        plan.decision,
        &plan.document_target,
        plan.local.is_some(),
        pull,
        force_open,
    )
}

/// The step a pull takes, unasked: it fetches, and writes pointers, only.
fn pull_step(plan: &ProjectSyncPlan) -> Step {
    match plan.decision {
        Decision::Download | Decision::ReplaceLocal => Step::Fetch,
        Decision::RewritePointer => Step::Pointer,
        Decision::CouldNotReconcile(_) => Step::Unreconciled,
        Decision::Nothing
        | Decision::UploadNew
        | Decision::Upload
        | Decision::Conflict
        | Decision::SoftDelete => Step::Nothing,
    }
}

fn short(sha256: &str) -> &str {
    &sha256[..sha256.len().min(8)]
}

/// The facts a person needs to answer about one document: its slug, both
/// sha256 prefixes, the sizes, and the revision numbers.
fn evidence(plan: &ProjectSyncPlan) -> String {
    let mut lines = vec![plan.label.clone()];
    lines.push(plan.local.as_ref().map_or_else(
        || "  local    absent".to_string(),
        |local| {
            format!(
                "  local    sha256 {}  {} bytes",
                short(&local.sha256),
                local.size
            )
        },
    ));
    if let Some(committed) = &plan.committed {
        lines.push(format!(
            "  pointer  revision {}  sha256 {}  {} bytes",
            committed.current_version.version,
            short(&committed.current_version.sha256),
            committed.current_version.size_bytes
        ));
    }
    lines.push(format!(
        "  live     revision {}  sha256 {}  {} bytes",
        plan.live_revision,
        short(&plan.pointer.current_version.sha256),
        plan.live_size
    ));
    if !plan.dropped_keys.is_empty() {
        lines.push(format!("  {}", dropped_keys_note(plan)));
    }
    lines.join("\n")
}

fn replace_prompt(plan: &ProjectSyncPlan) -> String {
    format!(
        "{}\nOverwrite the local copy with live revision {}?",
        evidence(plan),
        plan.live_revision
    )
}

fn upload_prompt(plan: &ProjectSyncPlan) -> String {
    format!(
        "{}\nUpload the local bytes as a new revision of `{}`?",
        evidence(plan),
        plan.slug.as_deref().unwrap_or(&plan.label)
    )
}

fn conflict_prompt(plan: &ProjectSyncPlan) -> String {
    format!(
        "{}\nConflict: the local bytes were edited and live revision {} is newer. Local wins uploads them as \
         revision {}; live wins overwrites your local edits. Nothing is merged.",
        evidence(plan),
        plan.live_revision,
        plan.live_revision + 1
    )
}

fn answered(resolution: Resolution, applied: Step) -> Step {
    match resolution {
        Resolution::Apply | Resolution::ApplyLocal => applied,
        Resolution::Decline => Step::Declined,
        Resolution::Refused => Step::Refused,
    }
}

fn resolve_plan(plan: &ProjectSyncPlan, asker: &mut Asker, yes_delete: bool) -> Result<Step> {
    Ok(match plan.decision {
        // A live row is never a new file; `local_only_documents` owns those.
        Decision::Nothing | Decision::UploadNew => Step::Nothing,
        Decision::RewritePointer => Step::Pointer,
        Decision::Download => Step::Fetch,
        Decision::ReplaceLocal => answered(asker.confirm(&replace_prompt(plan))?, Step::Fetch),
        Decision::Upload => answered(asker.confirm(&upload_prompt(plan))?, Step::Upload),
        Decision::Conflict => {
            match asker.choose_side(&conflict_prompt(plan), plan.slug.is_some())? {
                Resolution::ApplyLocal => Step::Upload,
                other => answered(other, Step::Fetch),
            }
        }
        Decision::SoftDelete => answered(
            asker.confirm_deletion(&delete_prompt(plan), yes_delete)?,
            Step::Delete,
        ),
        Decision::CouldNotReconcile(_) => Step::Unreconciled,
    })
}

/// The date a soft deletion made today stops being restorable.
fn purge_date() -> chrono::NaiveDate {
    (chrono::Utc::now() + chrono::Duration::days(RETENTION_DAYS)).date_naive()
}

fn delete_prompt(plan: &ProjectSyncPlan) -> String {
    deletion_prompt(
        &plan.label,
        plan.slug.as_deref().unwrap_or(&plan.label),
        &plan.pointer.kind,
        &plan.pointer.visibility,
        plan.live_revision,
        plan.removed_in.as_deref().unwrap_or_default(),
        purge_date(),
    )
}

/// The line a dry run prints for one plan.
fn dry_run_line(plan: &ProjectSyncPlan) -> String {
    let slug = plan.slug.as_deref().unwrap_or(&plan.label);
    match plan.decision {
        Decision::Nothing | Decision::UploadNew => format!("skip {}", plan.label),
        Decision::RewritePointer => match &plan.previous_document_target {
            Some(source) => format!("would move {} to {}", source.display(), plan.document_target.display()),
            None => format!("would rewrite pointer {}", plan.label),
        },
        Decision::Download if !plan.pointer_target.exists() => {
            format!("would add {}", plan.label)
        }
        Decision::Download => format!("would download {}", plan.label),
        Decision::ReplaceLocal => format!(
            "would ask to overwrite the local copy with live revision {}: {}",
            plan.live_revision, plan.label
        ),
        Decision::Upload => format!(
            "would ask to upload local edits as a new revision of {slug}: {}",
            plan.label
        ),
        Decision::Conflict => format!(
            "conflict {}: would ask which side wins (local edits are overwritten if live wins)",
            plan.label
        ),
        Decision::SoftDelete => format!(
            "would ask to soft-delete {} (its pointer was removed in {}; recoverable for {RETENTION_DAYS} days)",
            plan.label,
            short_commit(plan.removed_in.as_deref().unwrap_or_default())
        ),
        Decision::CouldNotReconcile(reason) => format!("cannot reconcile {}: {reason}", plan.label),
    }
}

/// A file under `documents/` that the live Project has no document for.
struct NewFile {
    path: PathBuf,
    label: String,
}

/// What lives only in the checkout: new files, and pointers whose document
/// the live Project does not list.
#[derive(Default)]
struct LocalOnly {
    new_files: Vec<NewFile>,
    orphan_pointers: Vec<String>,
    notices: Vec<String>,
}

fn local_only_documents(
    root: &Path,
    plans: &[ProjectSyncPlan],
    removed: &RemovedPointers,
    scope: &DocumentScope,
) -> Result<LocalOnly> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let binaries = discover(&documents)?;
    let live_paths: std::collections::BTreeSet<_> = plans
        .iter()
        .flat_map(|plan| {
            [
                Some(&plan.document_target),
                plan.previous_document_target.as_ref(),
            ]
        })
        .flatten()
        .collect();
    let live: std::collections::BTreeSet<_> = plans
        .iter()
        .map(|plan| plan.label.strip_prefix("documents/").unwrap_or(&plan.label))
        .collect();
    let mut local = LocalOnly::default();
    for path in binaries {
        ensure_document_path_is_safe(root, &path, false, true)?;
        let relative = crate::files::below(&path, &documents)?;
        // Bytes left under `documents/mail/` are the relocation's report, not
        // new documents: every `mail/…` slug keeps its bytes in the root `mail/`.
        if relative.starts_with(crate::document_layout::MAIL_DIRECTORY) {
            continue;
        }
        let (slug_path, _) = slug_of_document_bytes(root, relative)?;
        if !scope.includes(&slug_path) {
            continue;
        }
        let slug = slash_path(&slug_path)?;
        if live_paths.contains(&path) || pointer_path_for_source(root, &path)?.1 {
            continue;
        }
        // An Authority capture needs its sidecar; without one it is reported,
        // never filed as a Project document.
        if let Some(folder) = authority_capture_folder(relative) {
            if let Err(error) = read_authority_sidecar(&path, folder) {
                local.notices.push(format!("documents/{slug}: {error:#}"));
                continue;
            }
        }
        // Bytes left behind by a deleted pointer are not a new document.
        if let Some(commit) = removed.last_removal(&slug) {
            local.notices.push(format!(
                "documents/{slug}: its pointer was removed in {}; delete the local copy, or restore the pointer to keep the document",
                short_commit(commit)
            ));
            continue;
        }
        if is_invoice_capture(relative) {
            if let Err(error) = validate_invoice_filename(&path) {
                local.notices.push(format!("{error:#}"));
                continue;
            }
        }
        let label = format!("documents/{}", slash_path(relative)?);
        // An unscoped run never files a second copy of bytes already live:
        // a stale local copy under an old name would otherwise become a
        // duplicate document. `--only` uploads it on purpose.
        if scope.0.is_none() {
            if let Some(live) = read_local_copy(&path)?.and_then(|copy| {
                plans
                    .iter()
                    .find(|plan| plan.pointer.current_version.sha256 == copy.sha256)
            }) {
                local.notices.push(format!(
                    "{label}: its bytes are already live as {}; not uploaded as a second document. \
                     Delete the stale copy, or upload it on purpose with `--only {label}`",
                    live.label
                ));
                continue;
            }
        }
        local.new_files.push(NewFile { path, label });
    }
    let pointers = crate::document_read::discover_pointers(root)?;
    for (pointer, slug) in pointers
        .iter()
        .filter_map(|pointer| Some((pointer, slug_for_pointer(pointer)?)))
    {
        if !scope.includes(&slug) || authority_capture_folder(&slug).is_some() {
            continue;
        }
        let slug = slash_path(&slug)?;
        if !live.contains(slug.as_str()) {
            local.orphan_pointers.push(slash_path(pointer)?);
        }
    }
    Ok(local)
}

async fn stage_project_sync(
    items: &[(&ProjectSyncPlan, bool)],
    authorities: &[AuthorityCopy],
    client: &DocumentClient,
    staging: &tempfile::TempDir,
) -> Result<(Vec<StagedPull>, Vec<String>)> {
    let downloads = staging.path().join("downloads");
    std::fs::create_dir_all(&downloads).context("create project sync downloads")?;
    let mut staged = Vec::new();
    let mut unreadable = Vec::new();
    for (plan, fetch) in items {
        let mut bytes_path = None;
        if !*fetch {
            if let Some(previous) = &plan.previous_document_target {
                let staged_path = downloads.join(format!("placement-{}", staged.len()));
                std::fs::copy(previous, &staged_path)?;
                if !matches_digest(&staged_path, &plan.pointer.current_version.sha256)? {
                    return Err(anyhow!("document placement source changed while staging"));
                }
                bytes_path = Some(staged_path);
            }
        }
        if *fetch {
            // A 401, a 403, or any other refusal is "could not read", never
            // "absent": the item is skipped and nothing is written over it.
            match client
                .download_revision(plan.pointer.current_version.asset_id)
                .await
            {
                Ok(bytes)
                    if model::documents::sha256_hex(&bytes)
                        == plan.pointer.current_version.sha256 =>
                {
                    let staged_path = downloads.join(staged.len().to_string());
                    std::fs::write(&staged_path, bytes)?;
                    bytes_path = Some(staged_path);
                }
                Ok(bytes) => {
                    unreadable.push(format!(
                        "{}: could not read: sha256 mismatch (expected {}, received {})",
                        plan.label,
                        plan.pointer.current_version.sha256,
                        model::documents::sha256_hex(&bytes)
                    ));
                    continue;
                }
                Err(error) => {
                    unreadable.push(format!("{}: could not read: {error:#}", plan.label));
                    continue;
                }
            }
        }
        if plan.pointer_changed {
            let staged_path = downloads.join(format!("pointer-{}", staged.len()));
            std::fs::write(&staged_path, plan.pointer.to_yaml()?)?;
            staged.push(StagedPull {
                require_absent: false,
                delete_sha256: None,
                target: plan.pointer_target.clone(),
                staged: staged_path,
            });
        }
        if let Some(staged_path) = bytes_path {
            staged.push(StagedPull {
                require_absent: plan.previous_document_target.is_some(),
                delete_sha256: None,
                target: plan.document_target.clone(),
                staged: staged_path,
            });
        }
        staged.extend(previous_placement_deletion(plan));
    }
    for copy in authorities.iter().filter(|copy| copy.missing) {
        match client.download_authority_archive(copy.authority_id).await {
            Ok(bytes) => {
                let actual = model::documents::sha256_hex(&bytes);
                if actual != copy.sha256 {
                    unreadable.push(format!(
                        "{}: could not read: sha256 mismatch (expected {}, received {actual})",
                        copy.label, copy.sha256
                    ));
                } else if i64::try_from(bytes.len()).unwrap_or(i64::MAX) != copy.size_bytes {
                    unreadable.push(format!(
                        "{}: could not read: size mismatch (expected {} bytes, received {})",
                        copy.label,
                        copy.size_bytes,
                        bytes.len()
                    ));
                } else {
                    let staged_path = downloads.join(staged.len().to_string());
                    std::fs::write(&staged_path, bytes)?;
                    staged.push(StagedPull {
                        require_absent: false,
                        delete_sha256: None,
                        target: copy.target.clone(),
                        staged: staged_path,
                    });
                }
            }
            Err(error) => unreadable.push(format!("{}: could not read: {error:#}", copy.label)),
        }
    }
    Ok((staged, unreadable))
}

/// Remove the copy a committed pointer still places somewhere else.
fn previous_placement_deletion(plan: &ProjectSyncPlan) -> Option<StagedPull> {
    let previous = plan.previous_document_target.as_ref()?;
    Some(StagedPull {
        target: previous.clone(),
        staged: previous.clone(),
        require_absent: false,
        delete_sha256: Some(plan.committed.as_ref()?.current_version.sha256.clone()),
    })
}

/// Upload one local file as a new revision of its slug (or as a new
/// document), write the resulting pointer, and keep the local bytes: the
/// matching sha256 is what makes the next run a no-op.
async fn upload_local_revision(
    client: &DocumentClient,
    root: &Path,
    path: &Path,
    base: Option<&model::document_pointers::DocumentPointer>,
    carry: Option<&model::document_pointers::DocumentPointer>,
    review_head: Option<crate::remote::ReviewHead>,
) -> Result<()> {
    ensure_document_path_is_safe(root, path, false, true)?;
    let bytes = crate::files::read(path)?;
    let relative = crate::document_layout::relative_of_bytes(root, path)
        .ok_or_else(|| anyhow!("{} is outside documents/ and mail/", path.display()))?;
    let (slug_path, dropped_into) = slug_of_document_bytes(root, relative)?;
    let slug = slash_path(&slug_path)?;
    let (pointer_path, has_existing_pointer) = pointer_path_for_source(root, path)?;
    prepare_pointer_parent(root, &pointer_path)?;
    ensure_document_path_is_safe(root, &pointer_path, true, false)?;
    let existing_pointer_raw = has_existing_pointer
        .then(|| crate::files::read_to_string(&pointer_path))
        .transpose()?;
    let mut pointer = resolve_pointer_for_binary(
        client,
        Some(client.base()),
        path,
        &bytes,
        relative,
        &slug,
        base,
        dropped_into.clone(),
        review_head,
    )
    .await?;
    if let Some(carry) = carry {
        carry_recorded_keys(&mut pointer, carry);
    }
    if pointer.authority_id.is_none() && !crate::document_layout::is_sibling(&slug_path) {
        let folder = dropped_into
            .or_else(|| carry.and_then(|carry| carry.folder.clone()))
            .unwrap_or_else(|| pointer.matter_folder());
        pointer.folder = crate::document_layout::recorded_folder(&pointer.kind, folder);
    }
    commit_pointer_for_source(
        root,
        path,
        &pointer_path,
        &pointer,
        &bytes,
        existing_pointer_raw.as_deref(),
        has_existing_pointer,
    )
}

async fn selected_review_plan(
    client: &DocumentClient,
    root: &Path,
    relative: &Path,
    scope: &DocumentScope,
    removed: &RemovedPointers,
) -> Result<Option<ProjectSyncPlan>> {
    let mut documents = client.list_documents().await?;
    let (folder_named_slug, _) = crate::document_layout::slug_of_bytes(relative);
    // The mounted path of a filing can include its default Matter Folder
    // even when the Pointer had not yet been written and its live slug
    // omits that folder.
    let placements = documents
        .iter()
        .filter(|document| {
            document.slug.as_deref().is_some_and(|slug| {
                scope.includes(Path::new(slug)) || Path::new(slug) == folder_named_slug
            })
        })
        .filter_map(|document| document.slug.clone())
        .collect::<std::collections::BTreeSet<_>>();
    anyhow::ensure!(
        placements.len() <= 1,
        "the selected path matches multiple live documents"
    );
    Ok((if let Some(slug) = placements.first() {
        documents.retain(|document| document.slug.as_ref() == Some(slug));
        project_sync_plans_scoped(
            root,
            documents,
            removed,
            &DocumentScope(Some(PathBuf::from(slug))),
            &LiveService::new(),
        )?
    } else {
        Vec::new()
    })
    .pop())
}

/// Prepare only the raw file selected for delivery. Reuse the sync planner's
/// revision decisions without letting a push relocate, download, or delete
/// files elsewhere in the checkout.
pub(crate) async fn file_selected_for_review(
    root: &Path,
    client: &DocumentClient,
    selected: &Path,
) -> Result<()> {
    let path = root.join(selected);
    let relative = crate::document_layout::relative_of_bytes(root, &path)
        .context("the selected file is outside documents/ and mail/")?;
    if is_invoice_capture(relative) {
        validate_invoice_filename(&path)?;
    }
    let (legacy, guard) = legacy_layout(root)?;
    if !legacy.is_empty() || guard.is_some() {
        return Err(legacy_layout_refusal(legacy.len(), guard.is_some()));
    }
    let scope = DocumentScope::parse(root, Some(selected))?;
    let removed = RemovedPointers::scan(root);
    let Some(plan) = selected_review_plan(client, root, relative, &scope, &removed).await? else {
        let local = local_only_documents(root, &[], &removed, &scope)?;
        anyhow::ensure!(
            local.new_files.len() == 1 && local.new_files[0].path == path,
            "{} is not a new file eligible for a Project Pointer; reconcile it with `navigator project sync`",
            selected.display()
        );
        return upload_local_revision(
            client,
            root,
            &path,
            None,
            None,
            Some(crate::remote::ReviewHead::NewDocument),
        )
        .await;
    };
    anyhow::ensure!(
        plan.document_target == path && plan.previous_document_target.is_none(),
        "the selected bytes and live document placement differ; reconcile them with `navigator project sync`"
    );
    let committed = plan.committed.as_ref();
    anyhow::ensure!(
        committed.is_none_or(|local| local.visibility == plan.pointer.visibility),
        "the selected Pointer's visibility differs from the live revision"
    );
    match plan.decision {
        Decision::Nothing => Ok(()),
        Decision::Upload => {
            let base = committed.context("the selected revision needs an existing Pointer")?;
            let current = &base.current_version;
            let expected = crate::remote::ExpectedHead {
                asset_id: current.asset_id,
                version: u32::try_from(current.version)?,
                sha256: current.sha256.clone(),
            };
            upload_local_revision(
                client,
                root,
                &path,
                Some(base),
                Some(base),
                Some(crate::remote::ReviewHead::Existing(expected)),
            )
            .await
        }
        Decision::RewritePointer
            if plan
                .local
                .as_ref()
                .is_some_and(|copy| copy.sha256 == plan.pointer.current_version.sha256) =>
        {
            let bytes = std::fs::read(&path)?;
            anyhow::ensure!(
                model::documents::sha256_hex(&bytes) == plan.pointer.current_version.sha256,
                "the selected bytes changed while checking the live Pointer"
            );
            let existing = committed
                .as_ref()
                .map(|_| std::fs::read_to_string(&plan.pointer_target))
                .transpose()?;
            commit_pointer_for_source(
                root,
                &path,
                &plan.pointer_target,
                &plan.pointer,
                &bytes,
                existing.as_deref(),
                committed.is_some(),
            )
        }
        _ => Err(anyhow!(
            "{} needs document reconciliation before pushing: {}",
            selected.display(),
            evidence(&plan)
        )),
    }
}

/// How `project sync` is run: `--dry-run`, and who may say yes.
#[allow(clippy::struct_excessive_bools)] // each flag is its own command-line switch
pub struct SyncMode {
    pub dry_run: bool,
    pub approval: Approval,
    /// `--yes-delete`: the only flag that answers a deletion. `--yes` does not.
    pub yes_delete: bool,
    pub scope: DocumentScope,
    /// `--pull`: download newer live revisions only; see [`crate::document_pull`].
    pub pull: bool,
    /// `--force-open`: replace a document even while an editor holds it open.
    pub force_open: bool,
}

async fn project_sync(root: &Path, request: SyncRequest, only: Option<&Path>) -> Result<()> {
    let SyncRequest {
        dry_run,
        yes,
        yes_delete,
        pull,
        force_open,
    } = request;
    let root = root.canonicalize().context("resolve checkout")?;
    let scope = DocumentScope::parse(&root, only)?;
    recover_interrupted_pull_scoped(&root, &scope)?;
    let (project, host) = read_manifest(&root)?;
    let client = DocumentClient::connect(host.as_deref(), &project).await?;
    let approval = if yes {
        Approval::Yes
    } else if std::io::stdin().is_terminal() {
        Approval::Ask(Box::new(TerminalPrompter::new(
            std::io::BufReader::new(std::io::stdin()),
            std::io::stderr(),
        )))
    } else {
        Approval::Refuse
    };
    let scoped = only.is_some();
    let mut removals = Vec::new();
    let reconciled = reconcile_project_with_removals(
        &root,
        &client,
        SyncMode {
            dry_run,
            approval,
            yes_delete,
            scope,
            pull,
            force_open,
        },
        Some(&mut removals),
    )
    .await;
    crate::projects::pointer_land::land_removals(&root, &client, &removals)
        .await
        .context("live chains were soft-deleted; finish landing the Pointer removals")?;
    reconciled?;
    // A run scoped to one document path, and a pull, leave the Project's
    // pages and caption alone.
    if scoped || pull {
        return Ok(());
    }
    let (_, manifest) = load_manifest(&root)?;
    if let Some(code) = manifest.jurisdiction {
        if dry_run {
            println!("would sync governing jurisdiction {code}");
        } else {
            client.put_jurisdiction(&code).await?;
        }
    }
    sync_pages(&root, &client, dry_run).await?;
    sync_matter(&root, &client, dry_run).await?;
    sync_case_timeline(&root, &client, &project, dry_run, yes_delete).await
}

/// Reconcile the checkout's Case Timeline records with the live docket:
/// every Docket Entry renders its `DKT NNNN - <title>.yaml` record, a
/// missing or stale record is rewritten from its entry, and a record no
/// entry names any more is removed. A removal asks first — `--yes-delete`
/// answers it — because a record is a file in the lawyer's checkout even
/// though the store owns its truth.
async fn sync_case_timeline(
    root: &Path,
    client: &DocumentClient,
    project: &str,
    dry_run: bool,
    yes_delete: bool,
) -> Result<()> {
    if !crate::projects::docket::timeline_write::has_folder(root) {
        return Ok(());
    }
    let coordinates = crate::projects::docket::entries::Coordinates {
        base: client.base().to_string(),
        token: client.token().to_string(),
        project_id: client.project_id(),
        project_code: project.to_string(),
    };
    // A refused docket read keeps every existing record rather than
    // failing the whole sync — the same grace `list_service` gets.
    let rows = match crate::projects::docket::entries::list_rows(&coordinates).await {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!(
                "could not read the live docket entries; Case Timeline records are kept: {error:#}"
            );
            return Ok(());
        }
    };
    let timeline = crate::projects::docket::timeline_write::plan(root, &rows)?;
    for write in &timeline.writes {
        if dry_run {
            println!("would write {}", write.relative);
        } else {
            write_pointer_atomically(&root.join(&write.relative), &write.yaml)
                .with_context(|| format!("write {}", write.relative))?;
            println!("wrote {}", write.relative);
        }
    }
    if timeline.removals.is_empty() {
        return Ok(());
    }
    if dry_run {
        for relative in &timeline.removals {
            println!("would remove {relative}");
        }
    } else if yes_delete {
        for relative in &timeline.removals {
            std::fs::remove_file(root.join(relative))
                .with_context(|| format!("remove {relative}"))?;
            println!("removed {relative}");
        }
    } else {
        for relative in &timeline.removals {
            println!(
                "cannot remove {relative}: no Docket Entry names it any more; rerun with --yes-delete"
            );
        }
    }
    Ok(())
}

/// Store the manifest's `pages:` with the Project, so the matter page renders
/// from Navigator rather than reading git at request time. The stored set
/// becomes exactly the declared block: a page removed from it is removed
/// there, and `pages: []` clears them all. A manifest with no `pages:` key
/// declares nothing about pages, so the run leaves the stored set alone.
async fn sync_pages(root: &Path, client: &DocumentClient, dry_run: bool) -> Result<()> {
    let (contents, manifest) = load_manifest(root)?;
    if top_level(&contents, rules::pages::KEY).is_none() {
        return Ok(());
    }
    let count = manifest.pages.len();
    if dry_run {
        println!("would store {count} matter page(s)");
        return Ok(());
    }
    let stored = client.put_pages(&manifest.pages).await?;
    println!("{stored} matter page(s) stored");
    Ok(())
}

/// Store the manifest's `matter:` with the Project as its Matter Caption, so
/// the matter page's caption and party roster render from Navigator rather
/// than reading git at request time. The stored caption becomes exactly the
/// declared block, and an explicit empty block (`matter: {}` or `matter:`
/// with no value) removes it. A manifest with no `matter:` key declares
/// nothing about the caption, so the run leaves the stored one alone.
async fn sync_matter(root: &Path, client: &DocumentClient, dry_run: bool) -> Result<()> {
    let path = root.join(crate::projects::manifest::FILE);
    let contents = crate::files::read_to_string(&path)?;
    let matter = match declared_matter(&contents)? {
        MatterBlock::Absent => return Ok(()),
        MatterBlock::Empty => None,
        MatterBlock::Declared(matter) => Some(*matter),
    };
    if dry_run {
        println!(
            "{}",
            if matter.is_some() {
                "would store the matter caption"
            } else {
                "would clear the matter caption"
            }
        );
        return Ok(());
    }
    if client.put_matter(matter.as_ref()).await? {
        println!("matter caption stored");
    } else {
        println!("matter caption cleared");
    }
    Ok(())
}

/// What a manifest records under its top-level `key`, or `None` when it
/// carries no such key.
fn top_level(contents: &str, key: &str) -> Option<serde_yaml::Value> {
    serde_yaml::from_str::<serde_yaml::Value>(contents)
        .ok()?
        .as_mapping()?
        .get(key)
        .cloned()
}

/// What a manifest says about its `matter:` block.
#[derive(Debug, PartialEq, Eq)]
enum MatterBlock {
    /// No `matter:` key: the stored caption is left alone.
    Absent,
    /// `matter: {}` or `matter:` with no value: the stored caption is cleared.
    Empty,
    Declared(Box<word::matter::Matter>),
}

/// The manifest's `matter:` block.
fn declared_matter(contents: &str) -> Result<MatterBlock> {
    let key = crate::projects::matter::KEY;
    let Some(block) = top_level(contents, key) else {
        return Ok(MatterBlock::Absent);
    };
    if block.is_null() {
        return Ok(MatterBlock::Empty);
    }
    let matter: word::matter::Matter = serde_yaml::from_value(block).with_context(|| {
        format!(
            "`{key}:` in {} is malformed",
            crate::projects::manifest::FILE
        )
    })?;
    Ok(if matter.is_empty() {
        MatterBlock::Empty
    } else {
        MatterBlock::Declared(Box::new(matter))
    })
}

/// Create `documents/` and make sure Git ignores it. A checkout with no root
/// `.gitignore` gets the canonical one; one that does not ignore `documents/`
/// is refused rather than rewritten, and `project gate` names the fix.
pub fn ensure_documents_ignored(root: &Path) -> Result<()> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    check_documents_ignored(root)?;
    crate::files::create_dir_all(&documents)
}

fn check_documents_ignored(root: &Path) -> Result<()> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    ensure_documents_tree_is_safe(&documents)?;
    let ignore = ensure_root_gitignore(root)?;
    raw_document_is_git_ignored(root, &documents.join(".navigator-ignore-probe")).map_err(|_| {
        anyhow!(
            "{} does not ignore {DOCUMENT_DIRECTORY}/; run `navigator project gate` to restore the canonical root .gitignore",
            ignore.display()
        )
    })
}

/// Give a checkout with no root `.gitignore` the canonical one, and return
/// its path; one the checkout already has is never rewritten.
pub(crate) fn ensure_root_gitignore(root: &Path) -> Result<PathBuf> {
    let ignore = root.join(".gitignore");
    if !ignore.exists() {
        crate::files::write(&ignore, crate::projects::repository::ROOT_GITIGNORE)?;
    }
    Ok(ignore)
}

/// A pointer the pre-`blobs/` layout committed beside its bytes, and the
/// [Blob](../../docs/glossary/blob.md) path it moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyPointer {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// The slug a pointer in the legacy layout, below `documents/`, names.
fn legacy_slug(relative: &Path) -> Result<&str> {
    relative
        .to_str()
        .and_then(strip_pointer_extension)
        .ok_or_else(|| anyhow!("{} is not a pointer path", relative.display()))
}

/// The legacy layout a checkout still carries: every
/// `documents/<slug>.{yaml,yml}` that parses as a pointer, and the retired
/// `documents/.gitignore` guard. A YAML document that is not a pointer is a
/// client's own file and stays where it is.
pub fn legacy_layout(root: &Path) -> Result<(Vec<LegacyPointer>, Option<PathBuf>)> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let guard = documents.join(".gitignore");
    let guard = guard.is_file().then_some(guard);
    if !documents.is_dir() {
        return Ok((Vec::new(), guard));
    }
    ensure_documents_tree_is_safe(&documents)?;
    let mut pointers = Vec::new();
    for entry in crate::files::walk(&documents)? {
        if !entry.file_type().is_file() || !is_pointer_path(entry.path()) {
            continue;
        }
        if read_pointer(entry.path()).is_err() {
            continue;
        }
        let from = entry.into_path();
        let slug = legacy_slug(crate::files::below(&from, &documents)?)?;
        let to = pointer_path_for_slug(root, Path::new(slug));
        pointers.push(LegacyPointer { from, to });
    }
    pointers.sort_by(|a, b| a.from.cmp(&b.from));
    Ok((pointers, guard))
}

/// Move every legacy pointer from `documents/` to `blobs/`, normalizing the
/// retired `.yml` spelling to `.yaml`, and remove the retired
/// `documents/.gitignore`. Returns how many pointers moved. A Blob already at
/// the target with different bytes is a conflict and stops the move before
/// anything is touched; the same bytes mean the legacy copy is a leftover.
pub fn migrate_legacy_layout(root: &Path) -> Result<usize> {
    let (pointers, guard) = legacy_layout(root)?;
    for pointer in &pointers {
        if let Ok(existing) = std::fs::read(&pointer.to) {
            let legacy = crate::files::read(&pointer.from)?;
            if existing != legacy {
                return Err(anyhow!(
                    "{} and {} both name this document with different contents; keep one and delete the other",
                    display_relative(root, &pointer.from),
                    display_relative(root, &pointer.to)
                ));
            }
        }
    }
    let blobs = root.join(POINTER_DIRECTORY);
    for pointer in &pointers {
        ensure_document_path_is_safe(root, &pointer.from, false, true)?;
        crate::files::create_parent(&pointer.to)?;
        ensure_documents_tree_is_safe(&blobs)?;
        ensure_document_path_is_safe(root, &pointer.to, true, false)?;
        if pointer.to.exists() {
            crate::files::remove_file(&pointer.from)?;
        } else {
            std::fs::rename(&pointer.from, &pointer.to).with_context(|| {
                format!(
                    "move {} to {}",
                    pointer.from.display(),
                    pointer.to.display()
                )
            })?;
        }
    }
    // The retired guard is the only thing ignoring `documents/` until the
    // root `.gitignore` does. The gate never rewrites that file (LAW-181), so
    // the guard stays until `navigator project repository sync-skills` adds
    // the line.
    if let Some(guard) = guard {
        ensure_root_gitignore(root)?;
        if root_ignores_documents(root) {
            crate::files::remove_file(&guard)?;
        } else {
            println!(
                "kept {}: the root .gitignore does not ignore /{DOCUMENT_DIRECTORY}/ yet; run `navigator project repository sync-skills`",
                display_relative(root, &guard)
            );
        }
    }
    Ok(pointers.len())
}

/// Whether the root `.gitignore` names `documents/` itself, the line that
/// keeps every byte below it out of Git once the retired guard is gone.
#[must_use]
pub fn root_ignores_documents(root: &Path) -> bool {
    std::fs::read_to_string(root.join(".gitignore")).is_ok_and(|contents| {
        contents.lines().map(str::trim).any(|line| {
            matches!(
                line,
                "/documents/" | "documents/" | "/documents" | "documents"
            )
        })
    })
}

/// Refuse a checkout still on the legacy layout, for a command that reads
/// the committed pointers but does not own moving them.
pub fn refuse_legacy_layout(root: &Path) -> Result<()> {
    let (legacy, guard) = legacy_layout(root)?;
    if legacy.is_empty() && guard.is_none() {
        return Ok(());
    }
    Err(legacy_layout_refusal(legacy.len(), guard.is_some()))
}

/// What a legacy layout still carries, in one phrase: `3 pointer(s) and the
/// retired documents/.gitignore`.
#[must_use]
pub fn describe_legacy_layout(pointers: usize, guard: bool) -> String {
    match (pointers, guard) {
        (0, _) => format!("the retired {DOCUMENT_DIRECTORY}/.gitignore"),
        (count, false) => format!("{count} pointer(s)"),
        (count, true) => {
            format!("{count} pointer(s) and the retired {DOCUMENT_DIRECTORY}/.gitignore")
        }
    }
}

/// Report a legacy layout in one line, for a run that may not move it.
fn legacy_layout_refusal(pointers: usize, guard: bool) -> anyhow::Error {
    anyhow!(
        "{} still sit under {DOCUMENT_DIRECTORY}/; run `navigator project gate` or \
         `navigator project sync` without --dry-run to move to the {POINTER_DIRECTORY}/ layout",
        describe_legacy_layout(pointers, guard)
    )
}

/// Print what a dry run would do, never touching the network again or the
/// checkout.
fn report_dry_run_plans(
    plans: &[ProjectSyncPlan],
    authorities: &[AuthorityCopy],
    local: &LocalOnly,
    adopted: &BTreeSet<PathBuf>,
    mode: &SyncMode,
) {
    let (mut added, mut updated, mut skipped) = (0usize, 0usize, 0usize);
    for plan in plans {
        if let Some(reason) = held_back(plan, mode.pull, mode.force_open) {
            println!("hold {}: {reason}", plan.label);
            skipped += 1;
            continue;
        }
        if mode.pull && plan.decision == Decision::ReplaceLocal {
            println!(
                "would replace {} with live revision {}; the local copy moves to {DOCUMENT_DIRECTORY}/{}/",
                plan.label,
                plan.live_revision,
                crate::document_pull::REPLACED_DIRECTORY
            );
            updated += 1;
            continue;
        }
        println!("{}", dry_run_line(plan));
        if !plan.dropped_keys.is_empty() {
            println!("  {}", dropped_keys_note(plan));
        }
        if let Some(note) = folder_dry_run_note(plan)
            .filter(|_| !mode.pull && !adopted.contains(&plan.pointer_target))
        {
            println!("{note}");
        }
        match plan.decision {
            Decision::Nothing | Decision::UploadNew => skipped += 1,
            Decision::Download if !plan.pointer_target.exists() => added += 1,
            _ => updated += 1,
        }
    }
    for copy in authorities.iter().filter(|copy| copy.missing) {
        println!("would fetch {}", copy.label);
    }
    if mode.pull && !local.new_files.is_empty() {
        println!(
            "{} new local document(s) stay unuploaded; --pull never uploads",
            local.new_files.len()
        );
    } else if !local.new_files.is_empty() {
        println!(
            "would ask once to upload {} new document(s):",
            local.new_files.len()
        );
        for file in &local.new_files {
            println!("  {}", file.label);
        }
    }
    local.report_unreconciled();
    println!("{added} added, {updated} updated, {skipped} skipped");
}

impl LocalOnly {
    /// Name what stays as it is: each orphan pointer and each skipped file.
    fn report_unreconciled(&self) {
        for orphan in &self.orphan_pointers {
            println!(
                "cannot reconcile {orphan}: the pointer names a document the live Project does not list"
            );
        }
        for notice in &self.notices {
            println!("skip {notice}");
        }
    }
}

/// What `project sync` did, for the closing report.
#[derive(Default)]
struct Tally {
    added: usize,
    updated: usize,
    skipped: usize,
    uploaded: usize,
    deleted: usize,
    /// Documents `project sync` refiled in their pointer's matter folder
    /// (LAW-241).
    refiled: usize,
    declined: usize,
    refused: Vec<String>,
    failures: Vec<String>,
}

pub async fn reconcile_project(root: &Path, client: &DocumentClient, mode: SyncMode) -> Result<()> {
    reconcile_project_with_removals(root, client, mode, None).await
}

#[allow(clippy::too_many_lines)]
async fn reconcile_project_with_removals(
    root: &Path,
    client: &DocumentClient,
    mode: SyncMode,
    mut removals: Option<&mut Vec<String>>,
) -> Result<()> {
    // A refused inventory is never an empty one: nothing is uploaded over what
    // could not be read.
    let inventory = client
        .list_documents()
        .await
        .context("could not read the live inventory; nothing was changed")?;
    // A checkout still on the legacy layout has its pointers moved to
    // `blobs/` before anything is planned, so no pointer under `documents/`
    // is ever mistaken for new bytes to upload. A dry run touches nothing.
    let (legacy, guard) = legacy_layout(root)?;
    if !legacy.is_empty() || guard.is_some() {
        if mode.dry_run {
            return Err(legacy_layout_refusal(legacy.len(), guard.is_some()));
        }
        let moved = migrate_legacy_layout(root)?;
        println!(
            "moved {moved} pointer(s) from {DOCUMENT_DIRECTORY}/ to {POINTER_DIRECTORY}/; commit the move"
        );
    }
    let removed = RemovedPointers::scan(root);
    // LAW-189: bytes still at `documents/<slug>` move into the matter folder
    // their pointer, or for a live document with no pointer yet its live
    // kind, names. A dry run reports what would move.
    let relocation = crate::document_layout::relocate_bytes(root, mode.dry_run)?;
    relocation.report(mode.dry_run);
    if !mode.dry_run {
        let live: Vec<(PathBuf, String)> = inventory
            .iter()
            .filter_map(|document| {
                Some((
                    inventory_relative_path(document).ok()?,
                    document.kind.clone().unwrap_or_default(),
                ))
            })
            .collect();
        for movement in crate::document_layout::relocate_unpointed(root, &live, &|slug| {
            removed.last_removal(slug).is_some()
        })? {
            println!("moved {} -> {}", movement.from, movement.to);
        }
    }
    // The live Service records, grouped by served revision, so each pointer
    // carries its `service:` list. A refused read keeps every hand-recorded
    // list rather than dropping it.
    let live_service = match client.list_service().await {
        Ok(rows) => {
            let mut grouped = LiveService::new();
            for row in rows {
                grouped
                    .entry(row.document_id)
                    .or_default()
                    .push(row.record());
            }
            grouped
        }
        Err(error) => {
            eprintln!(
                "could not read the live service records; committed lists are kept: {error:#}"
            );
            LiveService::new()
        }
    };
    let mut plans = project_sync_plans_scoped(
        root,
        inventory.clone(),
        &removed,
        &mode.scope,
        &live_service,
    )?;
    let adopted = adopt_live_folders(root, &plans, mode.dry_run)?;
    if !adopted.is_empty() && !mode.dry_run {
        plans = project_sync_plans_scoped(root, inventory, &removed, &mode.scope, &live_service)?;
    }
    let authorities = authority_copies(root, &mode.scope)?;
    // A document the owner moved or renamed in the checkout is followed,
    // never put back (Waleed, 2026-12-11): see `document_moves`.
    let local_moves = if mode.pull {
        Vec::new()
    } else {
        crate::document_moves::local_moves(root, &removed, &mode.scope)?
    };
    let mut local = local_only_documents(root, &plans, &removed, &mode.scope)?;
    if mode.dry_run {
        for (planned, old) in &local_moves {
            println!(
                "would follow the move of {}: the live document and its pointer move to match",
                planned.describe(root, old)
            );
        }
        report_dry_run_plans(&plans, &authorities, &local, &adopted, &mode);
        return Ok(());
    }

    check_documents_ignored(root)?;
    crate::document_layout::ensure_tree(root)?;
    for plan in &plans {
        raw_document_is_git_ignored(root, &plan.document_target)?;
        if let Some(previous) = &plan.previous_document_target {
            raw_document_is_git_ignored(root, previous)?;
        }
    }
    for copy in &authorities {
        raw_document_is_git_ignored(root, &copy.target)?;
    }

    let (pull, force_open) = (mode.pull, mode.force_open);
    let mut asker = Asker::new(mode.approval);
    let mut followed = false;
    for (planned, old) in &local_moves {
        let label = planned.describe(root, old);
        match asker.confirm(&format!(
            "Follow the move of {label}, moving the live document and its pointer to match?"
        ))? {
            crate::document_reconcile::Resolution::Apply
            | crate::document_reconcile::Resolution::ApplyLocal => {
                match crate::document_moves::follow(root, client, planned).await {
                    Ok(pointer) => {
                        followed = true;
                        println!(
                            "followed the move of {label}; commit {}",
                            pointer
                                .strip_prefix(root)
                                .unwrap_or(&pointer)
                                .display()
                        );
                    }
                    Err(error) => eprintln!("could not follow the move of {label}: {error:#}"),
                }
            }
            crate::document_reconcile::Resolution::Refused => eprintln!(
                "{label}: moved in the checkout; run sync with --yes, or at a terminal, to move the live document to match"
            ),
            crate::document_reconcile::Resolution::Decline => {}
        }
    }
    if followed {
        let inventory = client
            .list_documents()
            .await
            .context("could not re-read the live inventory after following a move")?;
        plans = project_sync_plans_scoped(root, inventory, &removed, &mode.scope, &live_service)?;
        local = local_only_documents(root, &plans, &removed, &mode.scope)?;
        for plan in &plans {
            raw_document_is_git_ignored(root, &plan.document_target)?;
        }
    }
    let mut tally = Tally::default();
    let mut steps = Vec::with_capacity(plans.len());
    for plan in &plans {
        let step = if let Some(reason) = held_back(plan, pull, force_open) {
            Step::Held(reason)
        } else if pull {
            pull_step(plan)
        } else {
            resolve_plan(plan, &mut asker, mode.yes_delete)?
        };
        steps.push((plan, step));
    }
    let upload_new = if local.new_files.is_empty() {
        Resolution::Decline
    } else if pull {
        println!(
            "{} new local document(s) stay unuploaded; --pull never uploads",
            local.new_files.len()
        );
        Resolution::Decline
    } else {
        let listing = local
            .new_files
            .iter()
            .map(|file| format!("  {}", file.label))
            .collect::<Vec<_>>()
            .join("\n");
        asker.confirm(&format!(
            "{} new document(s) have no live copy:\n{listing}\nUpload them as new documents?",
            local.new_files.len()
        ))?
    };

    for (plan, step) in &steps {
        match (step, &plan.decision) {
            (Step::Nothing, _) => tally.skipped += 1,
            (Step::Held(reason), _) => {
                println!("hold {}: {reason}", plan.label);
                tally.skipped += 1;
            }
            (Step::Fetch, _) if !plan.pointer_target.exists() => tally.added += 1,
            (Step::Pointer | Step::Fetch, _) => tally.updated += 1,
            (Step::Declined, _) => tally.declined += 1,
            (Step::Refused, decision) => tally.refused.push(refusal(plan, *decision)),
            (Step::Unreconciled, Decision::CouldNotReconcile(reason)) => {
                println!("cannot reconcile {}: {reason}", plan.label);
            }
            (Step::Upload | Step::Delete | Step::Unreconciled, _) => {}
        }
    }
    if upload_new == Resolution::Refused {
        tally.refused.push(format!(
            "{} new document(s): upload needs approval; run in a terminal or rerun with --yes",
            local.new_files.len()
        ));
    } else if upload_new == Resolution::Decline && !local.new_files.is_empty() && !pull {
        tally.declined += local.new_files.len();
    }
    local.report_unreconciled();
    for (plan, _) in steps
        .iter()
        .filter(|(plan, step)| matches!(step, Step::Fetch) && !plan.dropped_keys.is_empty())
    {
        println!("{}", dropped_keys_note(plan));
    }

    // A matching pointer authorizes the Folder change even when the optional
    // local copy cannot be retrieved. Finish the metadata write before staging
    // any copies so a slow download does not hold up the refile.
    for (plan, step) in &steps {
        // A pull writes nothing to the site, a refile included.
        if pull
            || matches!(
                step,
                Step::Delete | Step::Unreconciled | Step::Refused | Step::Declined | Step::Held(_)
            )
        {
            continue;
        }
        let (target, note) = match folder_reconcile(plan) {
            Some(FolderChange::Set(folder)) => (Some(folder.clone()), folder),
            Some(FolderChange::Clear) => (
                None,
                "where its kind's default placement puts it".to_string(),
            ),
            None => {
                if mode.scope.0.is_some()
                    && plan.committed.as_ref().is_some_and(|committed| {
                        committed.current_version.asset_id == plan.pointer.current_version.asset_id
                            && committed.current_version.sha256
                                == plan.pointer.current_version.sha256
                            && committed
                                .folder
                                .as_ref()
                                .map(model::document_pointers::Folder::as_str)
                                == plan.live_folder.as_deref()
                    })
                {
                    println!("{}: Folder already reconciled", plan.label);
                }
                continue;
            }
        };
        match client
            .set_folder(plan.pointer.current_version.asset_id, target.as_deref())
            .await
        {
            Ok(()) => {
                tally.refiled += 1;
                println!("filed {} in {note}", plan.label);
            }
            Err(error) => tally
                .failures
                .push(format!("{}: could not refile: {error:#}", plan.label)),
        }
    }

    let fetches: Vec<(&ProjectSyncPlan, bool)> = steps
        .iter()
        .filter_map(|(plan, step)| match step {
            Step::Fetch => Some((*plan, true)),
            Step::Pointer => Some((*plan, false)),
            _ => None,
        })
        .collect();
    let staging = tempfile::tempdir().context("create project sync staging area")?;
    let (staged, unreadable) = stage_project_sync(&fetches, &authorities, client, &staging).await?;
    tally.failures.extend(unreadable);
    // A pull keeps each local copy it replaces, so the lawyer can compare.
    let mut set_aside = Vec::new();
    if pull {
        let stamp = crate::document_pull::stamp_now();
        for (plan, fetch) in &fetches {
            let replaced = staged
                .iter()
                .any(|pull| pull.target == plan.document_target);
            if *fetch && replaced && plan.local.is_some() && plan.document_target.is_file() {
                let aside = crate::document_pull::set_aside(root, &plan.document_target, &stamp)?;
                set_aside.push((plan.label.clone(), aside, plan.document_target.clone()));
            }
        }
    }
    if !staged.is_empty() {
        let mut transaction = begin_pull_transaction(root, staging, staged)?;
        publish_or_roll_back(root, &mut transaction)?;
    }
    if !set_aside.is_empty() {
        println!("replaced {} local cop(ies):", set_aside.len());
        for (label, previous, current) in &set_aside {
            println!(
                "{}",
                crate::document_pull::diff_summary(label, previous, current)
            );
        }
    }

    for (plan, step) in &steps {
        if *step != Step::Upload {
            continue;
        }
        let base = plan.committed.as_ref().or(Some(&plan.pointer));
        match upload_local_revision(
            client,
            root,
            &plan.document_target,
            base,
            plan.committed.as_ref(),
            None,
        )
        .await
        {
            Ok(()) => tally.uploaded += 1,
            Err(error) => tally
                .failures
                .push(format!("{}: could not write: {error:#}", plan.label)),
        }
    }
    if upload_new == Resolution::Apply {
        for file in &local.new_files {
            match upload_local_revision(client, root, &file.path, None, None, None).await {
                Ok(()) => tally.uploaded += 1,
                Err(error) => tally
                    .failures
                    .push(format!("{}: could not write: {error:#}", file.label)),
            }
        }
    }

    if removals.is_some() && steps.iter().any(|(_, step)| *step == Step::Delete) {
        crate::projects::pointer_land::prepare_removals(root).await?;
    }
    for (plan, step) in &steps {
        if *step != Step::Delete {
            continue;
        }
        let commit = plan.removed_in.as_deref().unwrap_or_default();
        match client
            .soft_delete(plan.pointer.current_version.asset_id, commit)
            .await
        {
            Ok(_) => {
                tally.deleted += 1;
                // Remember the deletion was carried out, so restoring the
                // document brings its pointer back instead of asking again.
                let slug = plan.slug.as_deref();
                let slug = slug.expect("invariant: only a slug has a pointer to remove");
                if let Some(removals) = removals.as_deref_mut() {
                    removals.push(slug.to_owned());
                }
                if let Err(error) = record_actioned(root, slug, commit) {
                    eprintln!("{}: could not record the deletion: {error}", plan.label);
                }
            }
            Err(error) => tally
                .failures
                .push(format!("{}: could not write: {error:#}", plan.label)),
        }
    }

    let to_fetch = authorities.iter().filter(|copy| copy.missing).count();
    println!(
        "{} added, {} updated, {} skipped",
        tally.added, tally.updated, tally.skipped
    );
    if to_fetch > 0 {
        println!("{to_fetch} authority cop(ies) fetched");
    }
    if tally.uploaded > 0 {
        println!("{} uploaded", tally.uploaded);
    }
    if tally.refiled > 0 {
        println!("{} refiled", tally.refiled);
    }
    if tally.deleted > 0 {
        println!(
            "{} soft-deleted; restore with `navigator site document restore` within {RETENTION_DAYS} days",
            tally.deleted
        );
    }
    if tally.declined > 0 {
        println!("{} declined; the next run asks again", tally.declined);
    }
    for failure in tally.failures.iter().chain(&tally.refused) {
        eprintln!("{failure}");
    }
    cleanup_filed_sidecars(root, &mode.scope)?;
    // A new file dropped outside every matter folder now has a pointer; its
    // bytes follow it into the folder that pointer names.
    crate::document_layout::relocate_bytes(root, false)?.report(false);
    if tally.failures.is_empty() && tally.refused.is_empty() {
        return Ok(());
    }
    Err(anyhow!(
        "{} document(s) could not be reconciled; nothing was overwritten without approval",
        tally.failures.len() + tally.refused.len()
    ))
}

fn refusal(plan: &ProjectSyncPlan, decision: Decision) -> String {
    let action = match decision {
        Decision::SoftDelete => {
            "deleting needs a yes at a terminal, or --yes-delete (--yes does not cover a deletion)"
        }
        Decision::Conflict => {
            "a conflict needs you to choose a side; run in a terminal (--yes cannot choose one)"
        }
        Decision::Upload => {
            "uploading local edits needs approval; run in a terminal or rerun with --yes"
        }
        _ => "overwriting the local copy needs approval; run in a terminal or rerun with --yes",
    };
    format!("{}: {action}", plan.label)
}

/// The local path a Blob's own bytes belong at — `blobs/<slug>.yaml` maps to
/// `documents/<slug>`, and `blobs/mail/<…>.yaml` to the root `mail/<…>`.
/// Refuses to resolve outside that folder, the same lexical guard
/// `document get` uses in the other direction
/// (`document_read::refuse_destination_in_documents`).
pub fn pull_target(root: &Path, pointer_relative: &Path) -> Result<PathBuf> {
    let slug = slug_for_pointer(pointer_relative).ok_or_else(|| {
        anyhow!(
            "{} does not name a pointer under {POINTER_DIRECTORY}/ (expected one of: {})",
            pointer_relative.display(),
            POINTER_READ_EXTENSIONS
                .iter()
                .map(|extension| format!(".{extension}"))
                .collect::<Vec<_>>()
                .join(", "),
        )
    })?;
    let folder = if slug.starts_with(crate::document_layout::MAIL_DIRECTORY) {
        crate::document_layout::MAIL_DIRECTORY
    } else {
        DOCUMENT_DIRECTORY
    };
    let documents_dir = crate::document_read::lexical(root, Path::new(folder));
    let resolved = crate::document_read::lexical(
        root,
        &crate::document_layout::bytes_path(Path::new(""), &slug),
    );
    if !resolved.starts_with(&documents_dir) {
        return Err(anyhow!(
            "refusing to write {} outside {}",
            resolved.display(),
            documents_dir.display()
        ));
    }
    Ok(resolved)
}

/// Whether the file at `path` already carries `expected_sha256` — a missing
/// file never matches, so a fresh clone always pulls.
fn matches_digest(path: &Path, expected_sha256: &str) -> Result<bool> {
    Ok(read_if_present(path)?
        .is_some_and(|bytes| model::documents::sha256_hex(&bytes) == expected_sha256))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
enum PullTransactionPhase {
    Staging,
    Prepared,
    Publishing,
    Committed,
}

#[derive(Debug, Deserialize, Serialize)]
struct PullTransactionState {
    phase: PullTransactionPhase,
    targets: Vec<PullTransactionTarget>,
}

#[derive(Debug, Deserialize, Serialize)]
struct PullTransactionTarget {
    target: PathBuf,
    backup: PathBuf,
    existed: bool,
}

struct StagedPull {
    require_absent: bool,
    delete_sha256: Option<String>,
    target: PathBuf,
    staged: PathBuf,
}

struct PullTransaction {
    path: PathBuf,
    state: PullTransactionState,
    staged: Vec<StagedPull>,
}

enum PublicationFailure {
    BeforeCommit(anyhow::Error),
    AfterCommit(anyhow::Error),
}

fn pull_transaction_path(root: &Path) -> PathBuf {
    let root_key = model::documents::sha256_hex(root.to_string_lossy().as_bytes());
    std::env::temp_dir().join("navigator-pull").join(root_key)
}

fn pull_transaction_state_path(transaction: &Path) -> PathBuf {
    transaction.join("state.json")
}

fn write_pull_transaction_state(transaction: &Path, state: &PullTransactionState) -> Result<()> {
    let path = pull_transaction_state_path(transaction);
    let temporary = transaction.join(format!("state.tmp-{}", uuid::Uuid::now_v7()));
    let result = (|| {
        let bytes = serde_json::to_vec(state).context("serialize pull transaction state")?;
        let file = std::fs::File::create(&temporary)
            .with_context(|| format!("create {}", temporary.display()))?;
        crate::files::write_durable(&file, &temporary, &bytes)?;
        std::fs::rename(&temporary, &path)
            .with_context(|| format!("publish {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// A pull publishes a document's bytes under `documents/` (or, for a `mail/…`
/// slug, the root `mail/`) and its Blob under `blobs/` together; nothing else
/// in the checkout is ever a pull target.
fn ensure_pull_target_parent_is_safe(root: &Path, target: &Path) -> Result<()> {
    let documents = crate::document_read::lexical(root, Path::new(DOCUMENT_DIRECTORY));
    let blobs = crate::document_read::lexical(root, Path::new(POINTER_DIRECTORY));
    let mail =
        crate::document_read::lexical(root, Path::new(crate::document_layout::MAIL_DIRECTORY));
    if ![&documents, &blobs, &mail]
        .iter()
        .any(|folder| target.starts_with(folder))
    {
        return Err(anyhow!(
            "refusing to write {} outside {}, {}, and {}",
            target.display(),
            documents.display(),
            mail.display(),
            blobs.display()
        ));
    }
    let relative = crate::files::below(target, root)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        if current == target {
            break;
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata_is_symlink(&metadata) => {
                return Err(anyhow!(
                    "refusing to write through symlink {}",
                    current.display()
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(anyhow!("{} is not a directory", current.display()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| format!("inspect {}", current.display()));
            }
        }
    }
    Ok(())
}

pub fn ensure_pull_target_is_safe(root: &Path, target: &Path) -> Result<()> {
    ensure_pull_target_parent_is_safe(root, target)?;
    match std::fs::symlink_metadata(target) {
        Ok(metadata) if metadata_is_symlink(&metadata) => Err(anyhow!(
            "refusing to write through symlink {}",
            target.display()
        )),
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(anyhow!("{} is not a regular file", target.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("inspect {}", target.display())),
    }
}

fn remove_pull_target(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => {
            std::fs::remove_dir(path).with_context(|| format!("remove {}", path.display()))?;
        }
        Ok(_) => {
            crate::files::remove_file(path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    }
    Ok(())
}

fn rollback_pull_transaction(
    root: &Path,
    transaction: &Path,
    state: &PullTransactionState,
) -> Result<()> {
    for entry in state.targets.iter().rev() {
        let target = crate::document_read::lexical(root, &entry.target);
        ensure_pull_target_parent_is_safe(root, &target)?;
        remove_pull_target(&target)?;
        if entry.existed {
            let backup = transaction.join(&entry.backup);
            crate::files::create_parent(&target)?;
            std::fs::copy(&backup, &target)
                .with_context(|| format!("restore {}", target.display()))?;
        }
    }
    std::fs::remove_dir_all(transaction)
        .with_context(|| format!("remove pull transaction {}", transaction.display()))?;
    Ok(())
}

fn recover_interrupted_pull(root: &Path) -> Result<()> {
    let transaction = pull_transaction_path(root);
    if !transaction.exists() {
        return Ok(());
    }
    if !transaction.is_dir() {
        return Err(anyhow!(
            "pull recovery path {} is not a directory",
            transaction.display()
        ));
    }
    let state_path = pull_transaction_state_path(&transaction);
    let state = match std::fs::read(&state_path) {
        Ok(bytes) => serde_json::from_slice::<PullTransactionState>(&bytes)
            .with_context(|| format!("read {}", state_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::files::remove_dir_all(&transaction)?;
            return Ok(());
        }
        Err(error) => return Err(error).with_context(|| format!("read {}", state_path.display())),
    };
    match state.phase {
        PullTransactionPhase::Staging | PullTransactionPhase::Committed => {
            crate::files::remove_dir_all(&transaction)?;
        }
        PullTransactionPhase::Prepared | PullTransactionPhase::Publishing => {
            rollback_pull_transaction(root, &transaction, &state)?;
        }
    }
    Ok(())
}

fn recover_interrupted_pull_scoped(root: &Path, scope: &DocumentScope) -> Result<()> {
    if scope.0.is_some() {
        let state_path = pull_transaction_state_path(&pull_transaction_path(root));
        if state_path.exists() {
            let bytes = std::fs::read(&state_path)?;
            let state: PullTransactionState = serde_json::from_slice(&bytes)?;
            for target in &state.targets {
                let slug = target
                    .target
                    .strip_prefix(DOCUMENT_DIRECTORY)
                    .ok()
                    .map(Path::to_path_buf)
                    .or_else(|| slug_for_pointer(&target.target))
                    .or_else(|| {
                        target
                            .target
                            .starts_with(crate::document_layout::MAIL_DIRECTORY)
                            .then(|| target.target.clone())
                    })
                    .ok_or_else(|| {
                        anyhow!(
                            "interrupted publication has a target outside documents/ and blobs/"
                        )
                    })?;
                if !scope.includes(&slug) {
                    return Err(anyhow!(
                        "interrupted publication includes an out-of-scope target; run unscoped project sync to recover it"
                    ));
                }
            }
        }
    }
    recover_interrupted_pull(root)
}

fn cleanup_filed_sidecars(root: &Path, scope: &DocumentScope) -> Result<()> {
    for CommittedPointer {
        relative, pointer, ..
    } in committed_pointers(root, |slug| {
        scope.includes(slug) && authority_capture_folder(slug).is_some()
    })? {
        if pointer.authority_id.is_none() {
            continue;
        }
        let source = pull_target(root, &relative)?;
        if source.exists() && !matches_digest(&source, &pointer.current_version.sha256)? {
            continue;
        }
        let sidecar = authority_sidecar_path(&source);
        match std::fs::symlink_metadata(&sidecar) {
            Ok(_) => {
                ensure_document_path_is_safe(root, &sidecar, false, true)?;
                crate::files::remove_file(&sidecar)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("inspect {}", sidecar.display()));
            }
        }
    }
    Ok(())
}

/// Hold one directory, named by its device and inode, to one spelling.
fn reserve_spelling(
    directories: &mut std::collections::BTreeMap<(u64, u64), PathBuf>,
    native: (u64, u64),
    spelling: &Path,
) -> Result<()> {
    let first = directories
        .entry(native)
        .or_insert_with(|| spelling.to_path_buf());
    anyhow::ensure!(
        first == spelling,
        "pull destinations use aliasing directory spellings; reconcile provider placement"
    );
    Ok(())
}

/// Ask the checkout's own filesystem whether planned paths are distinct.
/// A fresh private probe tree preserves its native case/Unicode rules without
/// guessing a portable normalization. Final `create_new` refuses aliasing files;
/// native directory identities refuse two spellings of the same directory.
fn ensure_pull_batch_targets_are_distinct(root: &Path, staged: &[StagedPull]) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let probe = tempfile::Builder::new()
        .prefix(".navigator-pull-reserve-")
        .tempdir_in(root)
        .context("reserve native checkout destinations")?;
    let mut directories = std::collections::BTreeMap::<(u64, u64), PathBuf>::new();
    for item in staged {
        ensure_pull_target_is_safe(root, &item.target)?;
        let relative = item
            .target
            .strip_prefix(root)
            .context("pull destination outside checkout")?;
        let components = relative.components().collect::<Vec<_>>();
        let Some((file_name, folders)) = components.split_last().filter(|_| {
            components
                .iter()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        }) else {
            return Err(anyhow!("pull destination is not a safe relative path"));
        };
        let mut parent = probe.path().to_path_buf();
        let mut spelling = PathBuf::new();
        for component in folders {
            parent.push(component.as_os_str());
            spelling.push(component.as_os_str());
            match std::fs::create_dir(&parent) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error).context("reserve checkout directory"),
            }
            let metadata = std::fs::symlink_metadata(&parent)?;
            if !metadata.is_dir() {
                return Err(anyhow!("pull destination collides with a planned file"));
            }
            let identity = (metadata.dev(), metadata.ino());
            reserve_spelling(&mut directories, identity, &spelling)?;
        }
        let file = parent.join(file_name.as_os_str());
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(file)
            .context(
                "pull destinations collide on this filesystem; reconcile provider placement",
            )?;
    }
    Ok(())
}

fn begin_pull_transaction(
    root: &Path,
    staging: tempfile::TempDir,
    staged: Vec<StagedPull>,
) -> Result<PullTransaction> {
    // Refuse every same-batch alias before keeping staging or creating recovery state.
    ensure_pull_batch_targets_are_distinct(root, &staged)?;
    let transaction = pull_transaction_path(root);
    crate::files::create_parent(&transaction)?;
    let staging_path = staging.keep();
    if let Err(error) = std::fs::rename(&staging_path, &transaction) {
        let _ = std::fs::remove_dir_all(&staging_path);
        return Err(error)
            .with_context(|| format!("move pull staging area {}", transaction.display()));
    }

    let state = PullTransactionState {
        phase: PullTransactionPhase::Staging,
        targets: Vec::new(),
    };
    if let Err(error) = write_pull_transaction_state(&transaction, &state) {
        let _ = std::fs::remove_dir_all(&transaction);
        return Err(error);
    }

    let backups = transaction.join("backups");
    if let Err(error) = std::fs::create_dir_all(&backups) {
        let _ = std::fs::remove_dir_all(&transaction);
        return Err(error).with_context(|| format!("create {}", backups.display()));
    }

    let mut prepared = state;
    for (index, item) in staged.iter().enumerate() {
        ensure_pull_target_is_safe(root, &item.target)?;
        let target = crate::files::below(&item.target, root)?.to_path_buf();
        // The check above leaves only a regular file or an absent one.
        let existed = item.target.try_exists().context("inspect pull target")?;
        let backup = PathBuf::from(format!("backups/{index}"));
        if existed {
            std::fs::copy(&item.target, transaction.join(&backup))
                .with_context(|| format!("backup {}", item.target.display()))?;
        }
        prepared.targets.push(PullTransactionTarget {
            target,
            backup,
            existed,
        });
    }
    prepared.phase = PullTransactionPhase::Prepared;
    write_pull_transaction_state(&transaction, &prepared)?;

    let staged = staged
        .into_iter()
        .map(|item| {
            let file_name = item
                .staged
                .file_name()
                .ok_or_else(|| anyhow!("staged pull has no file name"))?;
            Ok(StagedPull {
                require_absent: item.require_absent,
                delete_sha256: item.delete_sha256,
                staged: transaction.join("downloads").join(file_name),
                target: item.target,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(PullTransaction {
        path: transaction,
        state: prepared,
        staged,
    })
}

/// Publish the transaction. One that fails before its commit is undone; one
/// that fails after it keeps what it published and reports the leftover.
fn publish_or_roll_back(root: &Path, transaction: &mut PullTransaction) -> Result<()> {
    match publish_pull_transaction(root, transaction) {
        Ok(_) => Ok(()),
        Err(PublicationFailure::BeforeCommit(error)) => {
            rollback_pull_transaction(root, &transaction.path, &transaction.state)?;
            Err(error)
        }
        Err(PublicationFailure::AfterCommit(error)) => Err(error),
    }
}

fn publish_pull_transaction(
    root: &Path,
    transaction: &mut PullTransaction,
) -> std::result::Result<usize, PublicationFailure> {
    publish_staged_targets(root, transaction).map_err(PublicationFailure::BeforeCommit)?;
    if let Err(error) = std::fs::remove_dir_all(&transaction.path) {
        return Err(PublicationFailure::AfterCommit(anyhow!(
            "remove completed pull transaction {}: {error}",
            transaction.path.display()
        )));
    }
    Ok(transaction.staged.len())
}

/// Write every staged target and record the commit.
fn publish_staged_targets(root: &Path, transaction: &mut PullTransaction) -> Result<()> {
    transaction.state.phase = PullTransactionPhase::Publishing;
    write_pull_transaction_state(&transaction.path, &transaction.state)?;

    for (index, item) in transaction.staged.iter().enumerate() {
        ensure_pull_target_is_safe(root, &item.target)?;
        if let Some(expected) = &item.delete_sha256 {
            if !matches_digest(&item.target, expected)? {
                transaction.state.targets.truncate(index);
                write_pull_transaction_state(&transaction.path, &transaction.state)?;
                return Err(anyhow!("placement source changed during pull"));
            }
            std::fs::remove_file(&item.target)?;
            continue;
        }
        crate::files::create_parent(&item.target)?;
        if item.require_absent {
            // Keep a destination created by another writer after planning.
            let mut file = match std::fs::File::create_new(&item.target) {
                Ok(file) => file,
                Err(error) => {
                    transaction.state.targets.truncate(index);
                    write_pull_transaction_state(&transaction.path, &transaction.state)?;
                    return Err(error.into());
                }
            };
            let mut source = std::fs::File::open(&item.staged)?;
            std::io::copy(&mut source, &mut file)?;
            continue;
        }
        std::fs::copy(&item.staged, &item.target)
            .with_context(|| format!("publish {}", item.target.display()))?;
    }

    transaction.state.phase = PullTransactionPhase::Committed;
    write_pull_transaction_state(&transaction.path, &transaction.state)
}

fn metadata_is_symlink(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

pub fn ensure_documents_tree_is_safe(documents: &Path) -> Result<()> {
    match std::fs::symlink_metadata(documents) {
        Ok(metadata) if metadata_is_symlink(&metadata) => {
            return Err(anyhow!(
                "refusing to use symlinked documents root {}",
                documents.display()
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(anyhow!("{} is not a directory", documents.display()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("inspect {}", documents.display()));
        }
    }
    for entry in crate::files::walk(documents)? {
        let kind = entry.file_type();
        if kind.is_symlink() {
            return Err(anyhow!(
                "refusing to use symlink in documents tree: {}",
                entry.path().display()
            ));
        }
        if !kind.is_file() && !kind.is_dir() {
            return Err(anyhow!(
                "refusing unsupported documents tree entry {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

pub fn ensure_document_path_is_safe(
    root: &Path,
    path: &Path,
    leaf_may_be_missing: bool,
    leaf_must_be_file: bool,
) -> Result<()> {
    let relative = crate::files::below(path, root)?;
    let components = relative.components().collect::<Vec<_>>();
    let mut current = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        current.push(component);
        let leaf = index + 1 == components.len();
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata_is_symlink(&metadata) => {
                return Err(anyhow!(
                    "refusing to use symlink path {}",
                    current.display()
                ));
            }
            Ok(metadata) if !leaf && !metadata.is_dir() => {
                return Err(anyhow!("{} is not a directory", current.display()));
            }
            Ok(metadata) if leaf && leaf_must_be_file && !metadata.is_file() => {
                return Err(anyhow!("{} is not a regular file", current.display()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && leaf => {
                if leaf_may_be_missing {
                    return Ok(());
                }
                return Err(error).with_context(|| format!("inspect {}", current.display()));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("inspect {}", current.display()));
            }
        }
    }
    Ok(())
}

/// Create the folders a Blob at `pointer_path` sits in, mirroring its
/// document's folders under `documents/`, once `blobs/` itself is known to be
/// a real directory tree with no symlink to write through.
fn prepare_pointer_parent(root: &Path, pointer_path: &Path) -> Result<()> {
    let blobs = root.join(POINTER_DIRECTORY);
    ensure_documents_tree_is_safe(&blobs)?;
    crate::files::create_parent(pointer_path)?;
    ensure_documents_tree_is_safe(&blobs)
}

/// The Blob for the bytes at `path` below `documents/` — whichever spelling
/// is on disk, and whether it exists yet.
fn pointer_path_for_source(root: &Path, path: &Path) -> Result<(PathBuf, bool)> {
    let below = crate::document_layout::relative_of_bytes(root, path)
        .ok_or_else(|| anyhow!("{} is outside documents/ and mail/", path.display()))?;
    // Bytes in a matter folder name the slug below it (LAW-189).
    let (slug, _) = slug_of_document_bytes(root, below)?;
    let slug = slug.as_path();
    let stem = root.join(POINTER_DIRECTORY).join(slug);
    for extension in POINTER_READ_EXTENSIONS {
        let candidate = PathBuf::from(format!("{}.{extension}", stem.display()));
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata_is_symlink(&metadata) => {
                return Err(anyhow!(
                    "refusing to use symlink pointer path {}",
                    candidate.display()
                ));
            }
            Ok(metadata) if !metadata.is_file() => {
                return Err(anyhow!("{} is not a regular file", candidate.display()));
            }
            Ok(_) => return Ok((candidate, true)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("inspect {}", candidate.display()));
            }
        }
    }
    Ok((pointer_path_for_slug(root, slug), false))
}

pub fn validate_upload_receipt(
    pointer: &model::document_pointers::DocumentPointer,
    bytes: &[u8],
) -> Result<()> {
    pointer
        .validate()
        .map_err(|error| anyhow!("invalid upload pointer: {error}"))?;
    let expected_sha256 = model::documents::sha256_hex(bytes);
    if pointer.current_version.sha256 != expected_sha256 {
        return Err(anyhow!(
            "upload pointer sha256 mismatch: expected {expected_sha256}, received {}",
            pointer.current_version.sha256
        ));
    }
    let expected_size =
        i64::try_from(bytes.len()).context("uploaded byte count does not fit in pointer")?;
    if pointer.current_version.size_bytes != expected_size {
        return Err(anyhow!(
            "upload pointer byte count mismatch: expected {expected_size}, received {}",
            pointer.current_version.size_bytes
        ));
    }
    Ok(())
}

fn ensure_source_is_unchanged(path: &Path, expected: &[u8]) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("inspect source {}", path.display()))?;
    if metadata_is_symlink(&metadata) {
        return Err(anyhow!(
            "source changed during upload: {} is now a symlink",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(anyhow!(
            "source changed during upload: {} is not a regular file",
            path.display()
        ));
    }
    let actual = crate::files::read(path)?;
    if actual != expected {
        return Err(anyhow!("source changed during upload: {}", path.display()));
    }
    Ok(())
}

fn restore_pointer_after_source_change(
    path: &Path,
    previous: Option<&str>,
    had_previous: bool,
) -> Result<()> {
    if had_previous {
        write_pointer_atomically(
            path,
            previous.ok_or_else(|| anyhow!("previous pointer bytes are missing"))?,
        )
    } else {
        crate::files::remove_file(path)
    }
}

/// Every staged or pulled-down file below `documents/`. Pointers live under
/// `blobs/`, so nothing here is one; [`legacy_layout`] moves any left over
/// from the old layout before this runs.
pub(crate) fn discover(documents: &Path) -> Result<Vec<PathBuf>> {
    ensure_documents_tree_is_safe(documents)?;
    if !documents.is_dir() {
        return Ok(Vec::new());
    }
    let mut binaries = Vec::new();
    for entry in crate::files::walk(documents)? {
        // An editor's lock or temporary file (Word's `~$` owner file), the
        // `.DS_Store` a Finder window leaves, and anything below a hidden
        // folder such as `.replaced/` are never documents: they are not
        // planned, counted, uploaded, or given a pointer.
        if !entry.file_type().is_file()
            || entry.path().strip_prefix(documents).is_ok_and(|relative| {
                model::editor_files::path_has_editor_artifact(relative)
                    || crate::projects::court_paper::is_packet_file(relative)
            })
        {
            continue;
        }
        // An Authority sidecar is metadata consulted by its known derived
        // path when the capture it describes is processed — never a pointer
        // to reconcile and never a binary to upload in its own right.
        if is_authority_sidecar_path(entry.path()) {
            continue;
        }
        // A Case Timeline record is the rendering of a Docket Entry that
        // sync itself writes, never a document to upload.
        if entry
            .path()
            .strip_prefix(documents)
            .is_ok_and(crate::document_layout::is_case_timeline)
        {
            continue;
        }
        binaries.push(entry.into_path());
    }
    binaries.sort();
    Ok(binaries)
}

/// Costs is the complete accounting of a matter's receipts (Waleed, 2026-12-05): a new file named as a receipt but
/// filed elsewhere earns a note saying where it belongs. Saved email stays in its mail folder, and a copy goes in Costs.
fn receipt_outside_costs(relative: &Path, kind: &str) -> Option<String> {
    use model::document_pointers::MatterFolder;
    if kind == "receipt" {
        return None;
    }
    let name = relative.file_name()?.to_str()?.to_ascii_lowercase();
    if !name.contains("receipt") {
        return None;
    }
    let path = relative.to_string_lossy();
    let in_mail = [
        MatterFolder::Emails.as_str(),
        MatterFolder::MailCorrespondence.as_str(),
        "mail/",
    ]
    .iter()
    .any(|folder| path.contains(folder));
    let eml = std::path::Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"));
    Some(if in_mail || eml {
        format!(
            "note: {path} looks like a receipt. Keep the email where it is and file a copy in documents/Costs/ as a receipt."
        )
    } else {
        format!("note: {path} looks like a receipt. Receipts belong in documents/Costs/; move it there before syncing.")
    })
}

/// Whether a file dropped into `Engagement/` is named as the letter that
/// closes the engagement rather than the one that opens it.
fn names_closing_letter(relative: &Path) -> bool {
    let name = relative
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-");
    ["closing-letter", "offboarding", "disengagement"]
        .iter()
        .any(|word| name.contains(word))
}

fn inferred_kind(relative: &Path) -> &'static str {
    match top_folder(relative) {
        Some("pleadings") => "filing",
        Some("exhibits") => "exhibit",
        Some("agreements") => "agreement",
        Some("invoices") => "invoice",
        // ENG-859: the same folder-infers-kind convention `invoices/`
        // already had, extended to the letter that opens (`onboarding/`)
        // and closes (`offboarding/`) a matter.
        Some("onboarding") => "onboarding",
        Some("offboarding") => "offboarding",
        // LAW-60: a case-assessment memo or a scan transcript staged under
        // `documents/` had no folder that filed it as anything but
        // `unclassified`.
        Some("memos") => "memo",
        Some("transcripts") => "transcript",
        // `documents/cases/**` and `documents/rules/**` never reach this
        // default: `project sync` routes them through `sync_authority_capture` before
        // `inferred_kind` is ever called for those folders, and the Authority
        // pointer it writes back hard-codes `kind: exhibit` rather than
        // asking this function.
        _ => "unclassified",
    }
}

fn content_type(path: &Path) -> &'static str {
    model::documents::content_type_for(&path.to_string_lossy())
}

pub fn slash_path(path: &Path) -> Result<String> {
    let parts = path
        .components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .ok_or_else(|| anyhow!("document path is not valid UTF-8"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(parts.join("/"))
}

/// Reformat an RFC3339 timestamp to whole-second precision — the one
/// serialization every pointer-writing path shares (LAW-86), so `project
/// sync` and `project gate --check` cannot disagree on `created_at` and
/// alternate a pointer between the two on every run. A timestamp that fails
/// to parse is returned unchanged; `DocumentPointer::validate` is the seam
/// that rejects a genuinely malformed one.
#[must_use]
pub fn normalize_created_at(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw).map_or_else(
        |_| raw.to_string(),
        |parsed| parsed.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    )
}

fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .ok()
        .and_then(|relative| slash_path(relative).ok())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn write_pointer_atomically(path: &Path, yaml: &str) -> Result<()> {
    crate::files::create_parent(path)?;
    let temp = PathBuf::from(format!("{}.tmp-{}", path.display(), uuid::Uuid::now_v7()));
    crate::files::write(&temp, yaml)?;
    std::fs::rename(&temp, path).with_context(|| format!("publish {}", path.display()))
}

pub fn read_pointer(path: &Path) -> Result<Option<model::document_pointers::DocumentPointer>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => model::document_pointers::DocumentPointer::from_yaml(&raw)
            .with_context(|| format!("validate {}", path.display()))
            .map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

#[cfg(test)]
#[path = "document_sync_interactive_tests.rs"]
mod interactive_tests;

#[cfg(test)]
mod tests {
    use super::{
        authority_capture_folder, authority_class_belongs_in_folder, discover, folder_dry_run_note,
        folder_reconcile, inferred_kind, is_authority_sidecar_path, is_invoice_capture,
        is_invoice_filename, is_pointer_path, is_signed_pdf_filename, legacy_layout,
        matches_digest, migrate_legacy_layout, normalize_created_at, pointer_path_for_slug,
        project_sync_plans, pull_target, pull_transaction_path, read_manifest,
        recover_interrupted_pull, slug_for_pointer, strip_pointer_extension,
        validate_folder_pointer_keys, write_pull_transaction_state, write_uploaded_pointer,
        FolderChange, ProjectSyncPlan, PullTransactionPhase, PullTransactionState,
        PullTransactionTarget, AUTHORITY_SIDECAR_EXTENSION, POINTER_EXTENSION,
        POINTER_READ_EXTENSIONS,
    };
    use crate::document_deletion::RemovedPointers;
    use crate::document_reconcile::Decision;
    use std::path::Path;
    use uuid::Uuid;

    /// A missing Authority copy is staged only when the archive the
    /// deployment returns has the recorded digest and size; a mismatch or a
    /// refused download is reported and nothing is staged for it.
    #[tokio::test]
    async fn an_authority_copy_is_staged_only_when_its_archive_matches() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let body: &[u8] = b"authority archive";
        let root = tempfile::tempdir().unwrap();
        let copy = |label: &str, sha256: String, size_bytes: i64| super::AuthorityCopy {
            label: label.into(),
            authority_id: Uuid::now_v7(),
            target: root.path().join("documents/Authorities").join(label),
            sha256,
            size_bytes,
            missing: true,
        };
        let digest = model::documents::sha256_hex(body);
        let length = i64::try_from(body.len()).unwrap();
        let copies = [
            copy("matching.pdf", digest.clone(), length),
            copy("altered.pdf", "0".repeat(64), length),
            copy("truncated.pdf", digest, length + 1),
            copy("refused.pdf", "0".repeat(64), length),
        ];
        for served in &copies[..3] {
            Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/authorities/{}/archive",
                    served.authority_id
                )))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
                .mount(&server)
                .await;
        }
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), Uuid::now_v7());
        let staging = tempfile::tempdir().unwrap();
        let (staged, unreadable) = super::stage_project_sync(&[], &copies, &client, &staging)
            .await
            .unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].target, copies[0].target);
        assert_eq!(std::fs::read(&staged[0].staged).unwrap(), body);
        assert_eq!(unreadable.len(), 3, "{unreadable:?}");
        assert!(unreadable[0].contains("sha256 mismatch"), "{unreadable:?}");
        assert!(unreadable[1].contains("size mismatch"), "{unreadable:?}");
        assert!(unreadable[2].starts_with("refused.pdf: could not read"));
    }

    /// The documents tree must be a real directory of regular files and
    /// folders: a file in its place, a symlink, or a FIFO is refused.
    #[test]
    fn the_documents_tree_refuses_a_file_root_a_symlink_or_a_fifo() {
        let root = tempfile::tempdir().unwrap();
        let documents = root.path().join("documents");
        std::fs::write(&documents, b"not a folder").unwrap();
        let error = super::ensure_documents_tree_is_safe(&documents).unwrap_err();
        assert!(error.to_string().contains("is not a directory"), "{error}");
        std::fs::remove_file(&documents).unwrap();

        std::fs::create_dir(&documents).unwrap();
        std::os::unix::fs::symlink(root.path(), documents.join("loop")).unwrap();
        let error = discover(&documents).unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
        std::fs::remove_file(documents.join("loop")).unwrap();

        let fifo = documents.join("pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let error = super::ensure_documents_tree_is_safe(&documents).unwrap_err();
        assert!(error.to_string().contains("unsupported"), "{error}");
    }

    fn onboarding_pointer(
        docusign_envelope_id: Option<Uuid>,
    ) -> store::document_pointers::DocumentPointer {
        store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "onboarding".into(),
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
            docusign_envelope_id,
            retainer: None,
            stripe_invoice_id: None,
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        }
    }

    #[test]
    fn a_recovered_completion_certificate_keeps_its_exact_envelope_and_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let envelope = Uuid::now_v7();
        let mut pointer = onboarding_pointer(Some(envelope));
        pointer.visibility = "internal".into();
        let filename = "2026.12.04_engagement-letter_certificate.pdf";
        let slug = format!("onboarding/{filename}");
        assert!(rules::c004::is_conventional_filename(filename));

        let path = write_uploaded_pointer(dir.path(), &slug, &pointer).unwrap();
        let saved = super::read_pointer(&path).unwrap().unwrap();
        assert_eq!(
            saved.current_version.asset_id,
            pointer.current_version.asset_id
        );
        assert_eq!(saved.current_version.sha256, pointer.current_version.sha256);
        assert_eq!(saved.docusign_envelope_id, Some(envelope));
        assert_eq!(saved.visibility, "internal");
        assert!(validate_folder_pointer_keys(Path::new(&slug), &saved).is_ok());

        pointer.visibility = "client".into();
        assert!(validate_folder_pointer_keys(Path::new(&slug), &pointer).is_err());
        assert!(validate_folder_pointer_keys(
            Path::new("onboarding/2026.12.04_engagement_letter_certificate.pdf"),
            &saved,
        )
        .is_err());
    }

    fn invoice_pointer(
        stripe_invoice_id: Option<&str>,
    ) -> store::document_pointers::DocumentPointer {
        store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "invoice".into(),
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
            stripe_invoice_id: stripe_invoice_id.map(str::to_owned),
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        }
    }

    /// LAW-86: whatever precision a server endpoint hands back, every
    /// pointer-writing path must agree on one — otherwise `project sync` and
    /// `project gate --check` alternate a pointer's `created_at` forever.
    #[test]
    fn normalize_created_at_truncates_fractional_seconds() {
        assert_eq!(
            normalize_created_at("2026-09-23T20:53:07.132412551Z"),
            "2026-09-23T20:53:07Z"
        );
        assert_eq!(
            normalize_created_at("2026-09-23T20:53:07Z"),
            "2026-09-23T20:53:07Z"
        );
        assert_eq!(
            normalize_created_at("not-a-timestamp"),
            "not-a-timestamp",
            "an unparsable value is left alone; validate() is the seam that rejects it"
        );
    }

    #[test]
    fn uploaded_document_pointers_are_written_under_documents() {
        let root = tempfile::tempdir().unwrap();
        let pointer = onboarding_pointer(Some(Uuid::now_v7()));

        let path = write_uploaded_pointer(root.path(), "client/retainer.pdf", &pointer).unwrap();

        assert_eq!(path, root.path().join("blobs/client/retainer.pdf.yaml"));
        let written = store::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(path).unwrap(),
        )
        .unwrap();
        assert_eq!(written.kind, pointer.kind);
        assert_eq!(written.docusign_envelope_id, pointer.docusign_envelope_id);
    }

    #[test]
    fn uploaded_document_pointers_reject_unsafe_slugs() {
        let root = tempfile::tempdir().unwrap();
        let pointer = onboarding_pointer(None);

        for slug in ["", "/absolute.pdf", "../outside.pdf", "a/../outside.pdf"] {
            assert!(
                write_uploaded_pointer(root.path(), slug, &pointer).is_err(),
                "expected unsafe slug to fail: {slug:?}"
            );
        }
        assert!(!root.path().join("outside.pdf.yaml").exists());
    }

    /// `project sync` builds its pointer from `GET …/documents`, which
    /// serializes `inserted_at` at its stored, sub-second precision. The
    /// pointer it writes must still land on whole-second precision, the same
    /// convention `project gate --check` uses.
    #[test]
    fn project_sync_plans_normalizes_a_fractional_second_timestamp() {
        let document = crate::remote::LiveDocumentSummary {
            metadata: None,
            id: Uuid::now_v7(),
            byte_size: 18,
            sha256_hex: "0".repeat(64),
            filename: Some("motion.pdf".into()),
            kind: Some("filing".into()),
            visibility: "internal".into(),
            slug: Some("pleadings/motion.pdf".into()),
            inserted_at: "2026-09-23T20:53:07.132412551Z".into(),
            source: None,
            signing: None,
            notarization: Vec::new(),
            folder: None,
        };
        let root = tempfile::tempdir().unwrap();
        let plans =
            project_sync_plans(root.path(), vec![document], &RemovedPointers::default()).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(
            plans[0].pointer.current_version.created_at,
            "2026-09-23T20:53:07Z"
        );
    }

    fn live_signed_letter(id: Uuid) -> crate::remote::LiveDocumentSummary {
        live_signed_letter_with_sha(id, &"0".repeat(64))
    }

    fn live_signed_letter_with_sha(id: Uuid, sha256: &str) -> crate::remote::LiveDocumentSummary {
        crate::remote::LiveDocumentSummary {
            metadata: None,
            id,
            byte_size: 18,
            sha256_hex: sha256.to_string(),
            filename: Some("letter_signed.pdf".into()),
            kind: Some("filing".into()),
            visibility: "internal".into(),
            slug: Some("onboarding/letter_signed.pdf".into()),
            inserted_at: "2026-09-23T20:53:07Z".into(),
            source: None,
            signing: None,
            notarization: Vec::new(),
            folder: None,
        }
    }

    fn write_local_pointer(
        root: &Path,
        asset_id: Uuid,
        envelope: Option<Uuid>,
        invoice: Option<&str>,
    ) {
        let mut pointer = project_sync_plans(
            root,
            vec![live_signed_letter(asset_id)],
            &RemovedPointers::default(),
        )
        .unwrap()
        .remove(0)
        .pointer;
        pointer.docusign_envelope_id = envelope;
        pointer.stripe_invoice_id = invoice.map(str::to_owned);
        let target = root.join("blobs/onboarding/letter_signed.pdf.yaml");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, pointer.to_yaml().unwrap()).unwrap();
    }

    /// ENG-861: the live inventory never carries the external-id keys, so a
    /// sync must keep the ones the committed pointer already records for the
    /// same revision rather than rewrite the pointer without them.
    #[test]
    fn project_sync_plans_keeps_external_ids_for_an_unchanged_revision() {
        let asset_id = Uuid::now_v7();
        let envelope = Uuid::now_v7();
        let invoice = "in_1Synthetic";
        let root = tempfile::tempdir().unwrap();
        write_local_pointer(root.path(), asset_id, Some(envelope), Some(invoice));

        let plans = project_sync_plans(
            root.path(),
            vec![live_signed_letter(asset_id)],
            &RemovedPointers::default(),
        )
        .unwrap();

        assert_eq!(plans[0].pointer.docusign_envelope_id, Some(envelope));
        assert_eq!(plans[0].pointer.stripe_invoice_id.as_deref(), Some(invoice));
        assert!(
            !plans[0].pointer_changed,
            "an unchanged revision must not rewrite its pointer"
        );
    }

    #[test]
    fn project_sync_plans_drops_external_ids_when_the_revision_changed() {
        let envelope = Uuid::now_v7();
        let root = tempfile::tempdir().unwrap();
        write_local_pointer(root.path(), Uuid::now_v7(), Some(envelope), None);

        let plans = project_sync_plans(
            root.path(),
            vec![live_signed_letter_with_sha(Uuid::now_v7(), &"1".repeat(64))],
            &RemovedPointers::default(),
        )
        .unwrap();

        assert_eq!(plans[0].pointer.docusign_envelope_id, None);
        assert!(plans[0].pointer_changed);
        assert_eq!(
            plans[0].dropped_keys,
            vec!["docusign_envelope_id"],
            "the dropped key is named, not lost silently"
        );
    }

    /// The same bytes filed again under a new revision id are still the
    /// signed instrument, so the pointer keeps the envelope that signed them.
    #[test]
    fn project_sync_plans_keeps_external_ids_when_a_new_revision_has_the_same_bytes() {
        let envelope = Uuid::now_v7();
        let root = tempfile::tempdir().unwrap();
        write_local_pointer(root.path(), Uuid::now_v7(), Some(envelope), None);

        let plans = project_sync_plans(
            root.path(),
            vec![live_signed_letter(Uuid::now_v7())],
            &RemovedPointers::default(),
        )
        .unwrap();

        assert_eq!(plans[0].pointer.docusign_envelope_id, Some(envelope));
        assert!(plans[0].dropped_keys.is_empty());
    }

    /// The live signing record lands on the pointer; a block recorded by hand
    /// on the committed pointer survives a sync while the live row has none.
    #[test]
    fn project_sync_plans_carries_the_signing_record() {
        let asset_id = Uuid::now_v7();
        let wet_ink = store::documents::Signing {
            method: store::documents::SigningMethod::WetInk,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
        };
        let root = tempfile::tempdir().unwrap();
        let mut live = live_signed_letter(asset_id);
        live.signing = Some(wet_ink);
        let plans =
            project_sync_plans(root.path(), vec![live], &RemovedPointers::default()).unwrap();
        assert_eq!(plans[0].pointer.signing, Some(wet_ink));

        let mut hand_recorded = project_sync_plans(
            root.path(),
            vec![live_signed_letter(asset_id)],
            &RemovedPointers::default(),
        )
        .unwrap()
        .remove(0)
        .pointer;
        hand_recorded.signing = Some(wet_ink);
        hand_recorded.notarization = vec![store::documents::Notarization {
            method: store::documents::NotarizationMethod::RemoteOnline,
            acknowledged_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
            state: "NV".into(),
            county: "Clark".into(),
            commission_expires: chrono::NaiveDate::from_ymd_opt(2029, 1, 31).unwrap(),
        }];
        let target = root.path().join("blobs/onboarding/letter_signed.pdf.yaml");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, hand_recorded.to_yaml().unwrap()).unwrap();

        let plans = project_sync_plans(
            root.path(),
            vec![live_signed_letter(asset_id)],
            &RemovedPointers::default(),
        )
        .unwrap();
        assert_eq!(plans[0].pointer.signing, Some(wet_ink));
        assert!(!plans[0].pointer_changed);
    }

    /// The live row's own notarization and service records win over the local
    /// pointer's, and a row with no kind stays unclassified.
    #[test]
    fn live_notarization_service_and_kind_fill_the_synced_pointer() {
        let root = tempfile::tempdir().unwrap();
        let mut live = live_signed_letter(Uuid::now_v7());
        live.kind = None;
        live.notarization = vec![store::documents::Notarization {
            method: store::documents::NotarizationMethod::RemoteOnline,
            acknowledged_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
            state: "NV".into(),
            county: "Clark".into(),
            commission_expires: chrono::NaiveDate::from_ymd_opt(2029, 1, 31).unwrap(),
        }];
        let served = |recipient: &str, on: &str| -> model::project_service::ServiceRecord {
            serde_json::from_value(serde_json::json!({
                "recipient": recipient, "method": "mail", "served_on": on,
                "address": "100 Example Way", "declarant": "Sample Declarant"
            }))
            .unwrap()
        };
        let service = super::LiveService::from([(
            live.id,
            vec![
                served("Second Recipient", "2026-10-02"),
                served("First Recipient", "2026-10-01"),
            ],
        )]);
        let notarization = live.notarization.clone();
        let plans = super::project_sync_plans_scoped(
            root.path(),
            vec![live],
            &RemovedPointers::default(),
            &super::DocumentScope(None),
            &service,
        )
        .unwrap();
        let pointer = &plans[0].pointer;
        assert_eq!(pointer.kind, "unclassified");
        assert_eq!(pointer.notarization, notarization);
        let recipients: Vec<_> = pointer.service.iter().map(|s| &s.recipient).collect();
        assert_eq!(recipients, ["First Recipient", "Second Recipient"]);
    }

    /// A pointer's `folder:` key is the lawyer's stated intent, and sync
    /// moves the live row to agree (LAW-241). These tests pin the
    /// reconciliation decisions from committed pointer + live row pairs.
    fn plans_with_folder(
        root: &Path,
        asset_id: Uuid,
        folder: Option<store::document_pointers::MatterFolder>,
        live: crate::remote::LiveDocumentSummary,
    ) -> Vec<ProjectSyncPlan> {
        let mut pointer = project_sync_plans(
            root,
            vec![live_signed_letter(asset_id)],
            &RemovedPointers::default(),
        )
        .unwrap()
        .remove(0)
        .pointer;
        pointer.folder = folder.map(Into::into);
        let target = root.join("blobs/onboarding/letter_signed.pdf.yaml");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, pointer.to_yaml().unwrap()).unwrap();
        project_sync_plans(root, vec![live], &RemovedPointers::default()).unwrap()
    }

    #[tokio::test]
    async fn pulling_a_folder_move_relocates_ignored_bytes_after_other_checkouts_have_synced() {
        use model::document_pointers::MatterFolder;
        let root = tempfile::tempdir().unwrap();
        let bytes = "synthetic document";
        let mut live = live_signed_letter_with_sha(
            Uuid::now_v7(),
            &model::documents::sha256_hex(bytes.as_bytes()),
        );
        live.kind = Some("memo".into());
        live.slug = Some("memo.pdf".into());
        live.filename = live.slug.clone();
        live.folder = Some(MatterFolder::Engagement.as_str().into());
        let plan =
            || project_sync_plans(root.path(), vec![live.clone()], &RemovedPointers::default());
        let pointer = plan().unwrap().remove(0).pointer;
        assert_eq!(pointer.folder, Some(MatterFolder::Engagement.into()));
        write_under(
            root.path(),
            "blobs/memo.pdf.yaml",
            &pointer.to_yaml().unwrap(),
        );
        let old = write_under(root.path(), "documents/Work Product/memo.pdf", "local edit");
        assert!(plan()
            .err()
            .unwrap()
            .to_string()
            .contains("local bytes were edited"));
        std::fs::write(&old, bytes).unwrap();
        let mut newer = live.clone();
        newer.id = Uuid::now_v7();
        newer.sha256_hex = model::documents::sha256_hex(b"updated body");
        let advanced = project_sync_plans(
            root.path(),
            vec![newer, live.clone()],
            &RemovedPointers::default(),
        )
        .unwrap();
        assert_eq!(
            advanced[0].previous_document_target.as_deref(),
            Some(old.as_path())
        );
        assert_eq!(advanced[0].decision, super::Decision::ReplaceLocal);
        let plans = plan().unwrap();
        assert_eq!(
            plans[0].previous_document_target.as_deref(),
            Some(old.as_path())
        );
        let preview = super::dry_run_line(&plans[0]);
        assert!(preview.contains("would move") && preview.contains("Engagement/memo.pdf"));
        let client = crate::remote::DocumentClient::for_check_tests("http://127.0.0.1:1", live.id);
        let staging = tempfile::tempdir().unwrap();
        let (files, errors) =
            super::stage_project_sync(&[(&plans[0], false)], &[], &client, &staging)
                .await
                .unwrap();
        assert!(errors.is_empty());
        let mut tx = super::begin_pull_transaction(root.path(), staging, files).unwrap();
        let new = root.path().join("documents/Engagement/memo.pdf");
        write_under(root.path(), "documents/Engagement/memo.pdf", "occupied");
        assert!(super::publish_pull_transaction(root.path(), &mut tx).is_err());
        super::recover_interrupted_pull(root.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "occupied");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), bytes);
        std::fs::remove_file(&new).unwrap();
        let staging = tempfile::tempdir().unwrap();
        let (files, _) = super::stage_project_sync(&[(&plans[0], false)], &[], &client, &staging)
            .await
            .unwrap();
        let mut tx = super::begin_pull_transaction(root.path(), staging, files).unwrap();
        assert!(super::publish_pull_transaction(root.path(), &mut tx).is_ok());
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(&new).unwrap(), bytes);
        let repeated = plan().unwrap();
        assert!(repeated[0].previous_document_target.is_none());
        assert_eq!(repeated[0].decision, super::Decision::Nothing);
    }

    #[test]
    fn folder_reconcile_refiles_to_the_pointers_folder() {
        let root = tempfile::tempdir().unwrap();
        let asset_id = Uuid::now_v7();
        let mut live = live_signed_letter(asset_id);
        live.folder = Some("Work Product".to_string());

        let plans = plans_with_folder(
            root.path(),
            asset_id,
            Some(store::document_pointers::MatterFolder::Discovery),
            live,
        );
        assert_eq!(
            folder_reconcile(&plans[0]),
            Some(FolderChange::Set("Discovery".to_string())),
            "the committed pointer's folder wins over the live row's"
        );
        assert_eq!(
            folder_dry_run_note(&plans[0]).as_deref(),
            Some("would refile documents/onboarding/letter_signed.pdf in Discovery"),
        );
    }

    #[test]
    fn folder_reconcile_clears_to_the_default_placement() {
        let root = tempfile::tempdir().unwrap();
        let asset_id = Uuid::now_v7();
        let mut live = live_signed_letter(asset_id);
        live.folder = Some("Discovery".to_string());

        let plans = plans_with_folder(root.path(), asset_id, None, live);
        assert_eq!(folder_reconcile(&plans[0]), Some(FolderChange::Clear));
        assert_eq!(
            folder_dry_run_note(&plans[0]).as_deref(),
            Some(format!(
                "would refile {} where its kind's default placement puts it",
                plans[0].label
            ))
            .as_deref(),
        );
    }

    #[test]
    fn folder_reconcile_skips_a_row_that_already_agrees() {
        let root = tempfile::tempdir().unwrap();
        let asset_id = Uuid::now_v7();
        let mut live = live_signed_letter(asset_id);
        live.folder = Some("Discovery".to_string());

        let plans = plans_with_folder(
            root.path(),
            asset_id,
            Some(store::document_pointers::MatterFolder::Discovery),
            live,
        );
        assert_eq!(folder_reconcile(&plans[0]), None);
        assert_eq!(folder_dry_run_note(&plans[0]), None);
    }

    #[test]
    fn folder_reconcile_ignores_a_deleted_or_unreconciled_document() {
        let root = tempfile::tempdir().unwrap();
        let asset_id = Uuid::now_v7();
        let live = live_signed_letter(asset_id);
        let mut plans = plans_with_folder(
            root.path(),
            asset_id,
            Some(store::document_pointers::MatterFolder::Discovery),
            live,
        );

        plans[0].removed_in = Some("abc1234".to_string());
        assert_eq!(folder_reconcile(&plans[0]), None);

        plans[0].removed_in = None;
        plans[0].decision = Decision::CouldNotReconcile("the bytes diverged");
        assert_eq!(folder_reconcile(&plans[0]), None);
    }

    /// A pointer records nothing about a row it does not govern: when its
    /// `asset_id` names a different revision, sync refiles nothing.
    #[test]
    fn folder_reconcile_ignores_a_pointer_that_records_a_different_row() {
        let root = tempfile::tempdir().unwrap();
        let committed_row = Uuid::now_v7();
        let mut live = live_signed_letter(Uuid::now_v7());
        live.folder = Some("Work Product".to_string());

        let plans = plans_with_folder(
            root.path(),
            committed_row,
            Some(store::document_pointers::MatterFolder::Discovery),
            live,
        );
        assert_eq!(folder_reconcile(&plans[0]), None);
    }

    /// LAW-401: the Case Timeline records sync renders are never
    /// documents to upload.
    #[test]
    fn discover_skips_the_case_timeline_records() {
        let dir = tempfile::tempdir().unwrap();
        let documents = dir.path().join("documents");
        std::fs::create_dir_all(documents.join("Case Timeline")).unwrap();
        std::fs::create_dir_all(documents.join("Work Product")).unwrap();
        std::fs::write(
            documents.join("Case Timeline/DKT 0004 - Notice.yaml"),
            "number: '4'\n",
        )
        .unwrap();
        std::fs::write(documents.join("Work Product/2026.10.12_memo.md"), "memo\n").unwrap();
        std::fs::create_dir(documents.join("cases")).unwrap();
        std::fs::write(documents.join("cases/roe.html.authority.yaml"), "").unwrap();
        assert_eq!(
            discover(&documents).unwrap(),
            vec![documents.join("Work Product/2026.10.12_memo.md")]
        );
    }

    #[test]
    fn is_pointer_path_excludes_the_authority_sidecar_extension() {
        assert_eq!(AUTHORITY_SIDECAR_EXTENSION, "authority.yaml");
        assert!(is_pointer_path(Path::new("blobs/cases/roe.html.yaml")));
        assert!(!is_pointer_path(Path::new(
            "documents/cases/roe.html.authority.yaml"
        )));
        assert!(is_authority_sidecar_path(Path::new(
            "documents/cases/roe.html.authority.yaml"
        )));
        assert!(!is_authority_sidecar_path(Path::new(
            "blobs/cases/roe.html.yaml"
        )));
    }

    #[test]
    fn authority_and_invoice_captures_are_recognized_by_their_top_folder() {
        assert_eq!(
            authority_capture_folder(Path::new("cases/roe.html")),
            Some("cases")
        );
        assert_eq!(
            authority_capture_folder(Path::new("rules/nrs-86-201.html")),
            Some("rules")
        );
        assert_eq!(
            authority_capture_folder(Path::new("pleadings/motion.pdf")),
            None
        );
        assert!(is_invoice_capture(Path::new("invoices/INV-1.pdf")));
        assert!(!is_invoice_capture(Path::new("exhibits/photo.png")));
    }

    #[test]
    fn authority_class_must_belong_in_its_folder() {
        assert!(authority_class_belongs_in_folder("case_law", "cases"));
        assert!(!authority_class_belongs_in_folder("statute", "cases"));
        assert!(authority_class_belongs_in_folder("statute", "rules"));
        assert!(authority_class_belongs_in_folder("court_rule", "rules"));
        assert!(authority_class_belongs_in_folder("regulation", "rules"));
        assert!(authority_class_belongs_in_folder("administrative", "rules"));
        assert!(authority_class_belongs_in_folder("secondary", "rules"));
        assert!(!authority_class_belongs_in_folder("case_law", "rules"));
    }

    #[test]
    fn a_receipt_filed_outside_costs_earns_a_note() {
        use super::receipt_outside_costs;
        let note =
            receipt_outside_costs(Path::new("Work Product/court-receipt.pdf"), "unclassified")
                .unwrap();
        assert!(note.contains("move it there"), "{note}");
        let mail = receipt_outside_costs(Path::new("mail/2026.09.27_court-receipt.eml"), "letter")
            .unwrap();
        assert!(mail.contains("Keep the email where it is"), "{mail}");
        assert!(receipt_outside_costs(Path::new("Costs/receipt.pdf"), "receipt").is_none());
        assert!(receipt_outside_costs(Path::new("Work Product/memo.pdf"), "memo").is_none());
    }

    #[test]
    fn a_closing_letter_dropped_into_engagement_is_told_from_an_opening_one() {
        for name in [
            "2026.12.04_closing-letter_signed.pdf",
            "2026.12.04_Closing Letter.pdf",
            "offboarding_signed.pdf",
            "disengagement-letter.pdf",
        ] {
            assert!(super::names_closing_letter(
                &Path::new("Engagement").join(name)
            ));
        }
        assert!(!super::names_closing_letter(Path::new(
            "Engagement/2026.12.04_engagement-letter_signed.pdf"
        )));
    }

    #[test]
    fn inferred_kind_maps_every_folder_convention() {
        assert_eq!(inferred_kind(Path::new("pleadings/motion.pdf")), "filing");
        assert_eq!(inferred_kind(Path::new("exhibits/photo.png")), "exhibit");
        assert_eq!(inferred_kind(Path::new("agreements/nda.pdf")), "agreement");
        assert_eq!(inferred_kind(Path::new("invoices/INV-1.pdf")), "invoice");
        // ENG-859: `onboarding/` and `offboarding/` are recognized folders,
        // the same way `invoices/` already is.
        assert_eq!(
            inferred_kind(Path::new("onboarding/retainer_signed.pdf")),
            "onboarding"
        );
        assert_eq!(
            inferred_kind(Path::new("offboarding/closing_signed.pdf")),
            "offboarding"
        );
        // LAW-60: a case-assessment memo or a scan transcript staged under
        // `documents/memos/` or `documents/transcripts/` now files as its
        // own kind rather than falling into `unclassified`.
        assert_eq!(inferred_kind(Path::new("memos/case-assessment.md")), "memo");
        assert_eq!(
            inferred_kind(Path::new("transcripts/deposition.md")),
            "transcript"
        );
        assert_eq!(inferred_kind(Path::new("misc/note.txt")), "unclassified");
    }

    #[test]
    fn invoice_filenames_must_match_the_synthetic_pattern() {
        assert!(is_invoice_filename("INV-1.pdf"));
        assert!(is_invoice_filename("INV-042.pdf"));
        assert!(!is_invoice_filename("invoice-1.pdf"));
        assert!(!is_invoice_filename("INV-.pdf"));
        assert!(!is_invoice_filename("INV-1a.pdf"));
        assert!(!is_invoice_filename("INV-1"));
    }

    #[test]
    fn signed_pdf_filenames_require_a_non_empty_stem() {
        assert!(is_signed_pdf_filename("retainer_signed.pdf"));
        assert!(!is_signed_pdf_filename("retainer.pdf"));
        assert!(!is_signed_pdf_filename("_signed.pdf"));
        assert!(!is_signed_pdf_filename("retainer_signed.PDF"));
    }

    #[test]
    fn a_signed_onboarding_pointer_needs_a_matching_name_and_envelope_id() {
        // Matching name, envelope id present: valid.
        assert!(validate_folder_pointer_keys(
            Path::new("onboarding/retainer_signed.pdf"),
            &onboarding_pointer(Some(Uuid::now_v7())),
        )
        .is_ok());
        // `_signed.pdf` name, no envelope id: rejected.
        assert!(validate_folder_pointer_keys(
            Path::new("onboarding/retainer_signed.pdf"),
            &onboarding_pointer(None),
        )
        .is_err());
        // Envelope id present, name does not end `_signed.pdf`: rejected.
        assert!(validate_folder_pointer_keys(
            Path::new("onboarding/retainer.pdf"),
            &onboarding_pointer(Some(Uuid::now_v7())),
        )
        .is_err());
        // An unsigned draft beside the signed copy: no envelope id required.
        assert!(validate_folder_pointer_keys(
            Path::new("onboarding/retainer.pdf"),
            &onboarding_pointer(None),
        )
        .is_ok());
        // The same rule applies to offboarding.
        assert!(validate_folder_pointer_keys(
            Path::new("offboarding/closing_signed.pdf"),
            &onboarding_pointer(None),
        )
        .is_err());
    }

    #[test]
    fn every_invoice_pointer_names_its_invoice_record() {
        assert!(validate_folder_pointer_keys(
            Path::new("invoices/INV-1.pdf"),
            &invoice_pointer(Some("in_1Synthetic")),
        )
        .is_ok());
        let mut check = invoice_pointer(None);
        check.source = Some(model::document_pointers::CollectionSource::Check);
        check.external_id = Some("1001".into());
        assert!(validate_folder_pointer_keys(Path::new("invoices/INV-2.pdf"), &check).is_ok());
        assert!(validate_folder_pointer_keys(
            Path::new("invoices/INV-1.pdf"),
            &invoice_pointer(None),
        )
        .is_err());
    }

    #[test]
    fn only_a_manifest_with_a_pages_key_syncs_pages() {
        let pages = |contents| super::top_level(contents, rules::pages::KEY);
        assert_eq!(pages("version: 26.10.6\nproject:\n  name: acme\n"), None);
        assert!(pages("pages: []\n").is_some());
        assert_eq!(pages("not: [valid"), None);
    }

    #[test]
    fn an_absent_matter_key_leaves_the_caption_and_an_empty_one_clears_it() {
        use super::MatterBlock;
        assert_eq!(
            super::declared_matter("project:\n  name: acme\n").unwrap(),
            MatterBlock::Absent
        );
        assert_eq!(
            super::declared_matter("matter: {}\n").unwrap(),
            MatterBlock::Empty
        );
        assert_eq!(
            super::declared_matter("matter:\n").unwrap(),
            MatterBlock::Empty
        );
        let block = super::declared_matter(
            "matter:\n  case_number: 00CV000000\n  parties:\n    - name: A CORP\n      \
             role: Plaintiff\n",
        )
        .unwrap();
        assert!(
            matches!(&block, MatterBlock::Declared(matter)
                if matter.case_number == "00CV000000" && matter.parties[0].name == "A CORP"),
            "{block:?}"
        );
        let error = super::declared_matter("matter:\n  docket: 1\n").unwrap_err();
        assert!(format!("{error:#}").contains("malformed"), "{error:#}");
    }

    #[test]
    fn read_manifest_yields_project_and_host_from_a_v2_manifest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "version: \"1.0.0\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
        )
        .unwrap();

        let (project, host) = read_manifest(dir.path()).unwrap();

        assert_eq!(project, "acme");
        assert_eq!(host, Some("www.neonlaw.com".to_string()));
    }

    #[test]
    fn read_manifest_still_yields_project_and_host_from_the_deprecated_flat_form() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project: acme\nhost: www.neonlaw.com\n",
        )
        .unwrap();

        let (project, host) = read_manifest(dir.path()).unwrap();

        assert_eq!(project, "acme");
        assert_eq!(host, Some("www.neonlaw.com".to_string()));
    }

    #[test]
    fn read_manifest_reports_one_error_against_navigator_yaml_for_a_malformed_project_map() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: acme\n",
        )
        .unwrap();

        let error = read_manifest(dir.path()).unwrap_err();

        let message = error.to_string();
        assert!(message.contains("navigator.yaml"), "{message}");
        assert_eq!(message.matches("navigator.yaml").count(), 1, "{message}");
    }

    #[test]
    fn pull_target_strips_either_pointer_extension_and_stays_below_documents() {
        let root = Path::new("/repo");
        // Both spellings resolve to the same staging path. `.yml` is the
        // retired one and stays readable so a fleet-wide rename does not have
        // to be atomic with the release (LAW-25).
        for pointer in [
            "blobs/pleadings/motion.pdf.yaml",
            "blobs/pleadings/motion.pdf.yml",
        ] {
            assert_eq!(
                pull_target(root, Path::new(pointer)).unwrap(),
                Path::new("/repo/documents/pleadings/motion.pdf"),
                "{pointer} must resolve to the document beside it"
            );
        }
    }

    #[test]
    fn pull_target_refuses_a_path_that_names_no_pointer_and_says_what_it_wanted() {
        let root = Path::new("/repo");
        let error = pull_target(root, Path::new("documents/pleadings/motion.pdf")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains(".yaml"), "{message}");
        assert!(message.contains(".yml"), "{message}");
    }

    #[test]
    fn the_pointer_extension_contract_writes_yaml_and_reads_both() {
        assert_eq!(
            POINTER_EXTENSION, "yaml",
            "pointers are written at the extension every other Navigator YAML file uses"
        );
        assert_eq!(
            POINTER_READ_EXTENSIONS,
            &["yaml", "yml"],
            "the retired spelling stays readable through the rename"
        );
        assert!(is_pointer_path(Path::new("blobs/a.pdf.yaml")));
        assert!(is_pointer_path(Path::new("blobs/a.pdf.yml")));
        assert!(!is_pointer_path(Path::new("documents/a.pdf")));
        assert_eq!(strip_pointer_extension("a.pdf.yaml"), Some("a.pdf"));
        assert_eq!(strip_pointer_extension("a.pdf.yml"), Some("a.pdf"));
        assert_eq!(strip_pointer_extension("a.pdf"), None);
    }

    /// The gitignore admits only the written spelling. The retired `.yml`
    /// spelling stays *readable* via [`POINTER_READ_EXTENSIONS`] for pointers
    /// committed before the rename; this only keeps a fresh one from being
    /// swept into Git by an unqualified `git add`.
    #[test]
    fn the_root_gitignore_ignores_the_whole_documents_folder() {
        let ignore = crate::projects::repository::ROOT_GITIGNORE;
        assert!(
            ignore.lines().any(|line| line == "/documents/"),
            "the root .gitignore must ignore documents/ outright, got {ignore:?}"
        );
        assert!(
            ignore
                .lines()
                .filter(|line| !line.starts_with('#'))
                .all(|line| !line.contains("blobs")),
            "blobs/ is committed and must never be ignored, got {ignore:?}"
        );
    }

    #[test]
    fn a_blob_mirrors_its_document_path_for_path() {
        let root = Path::new("/repo");
        let pointer = pointer_path_for_slug(root, Path::new("pleadings/motion.pdf"));
        assert_eq!(pointer, Path::new("/repo/blobs/pleadings/motion.pdf.yaml"));
        assert_eq!(
            slug_for_pointer(Path::new("blobs/pleadings/motion.pdf.yaml")).unwrap(),
            Path::new("pleadings/motion.pdf")
        );
        assert!(slug_for_pointer(Path::new("documents/pleadings/motion.pdf.yaml")).is_none());
    }

    fn legacy_pointer_yaml() -> String {
        invoice_pointer(None).to_yaml().unwrap()
    }

    #[test]
    fn legacy_pointers_move_to_blobs_and_leave_the_bytes_and_other_yaml_alone() {
        let root = tempfile::tempdir().unwrap();
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("pleadings")).unwrap();
        std::fs::write(
            documents.join(".gitignore"),
            "*\n!*/\n!*.yaml\n!.gitignore\n",
        )
        .unwrap();
        std::fs::write(documents.join("pleadings/motion.pdf"), b"%PDF").unwrap();
        std::fs::write(
            documents.join("pleadings/motion.pdf.yaml"),
            legacy_pointer_yaml(),
        )
        .unwrap();
        std::fs::write(documents.join("old.pdf.yml"), legacy_pointer_yaml()).unwrap();
        // A client's own YAML file is a document, not a pointer.
        std::fs::write(documents.join("config.yaml"), "name: client\n").unwrap();
        std::fs::write(
            root.path().join(".gitignore"),
            crate::projects::repository::ROOT_GITIGNORE,
        )
        .unwrap();

        let (legacy, guard) = legacy_layout(root.path()).unwrap();
        assert_eq!(legacy.len(), 2);
        assert!(guard.is_some());

        assert_eq!(migrate_legacy_layout(root.path()).unwrap(), 2);
        assert!(root
            .path()
            .join("blobs/pleadings/motion.pdf.yaml")
            .is_file());
        assert!(
            root.path().join("blobs/old.pdf.yaml").is_file(),
            "the retired .yml spelling is normalized as it moves"
        );
        assert!(!documents.join("pleadings/motion.pdf.yaml").exists());
        assert!(!documents.join(".gitignore").exists());
        assert!(documents.join("pleadings/motion.pdf").is_file());
        assert!(documents.join("config.yaml").is_file());
        assert_eq!(legacy_layout(root.path()).unwrap(), (Vec::new(), None));
    }

    /// LAW-181: the gate never rewrites the root `.gitignore`, so the retired
    /// guard is the only thing ignoring `documents/` until that file names
    /// it. The move keeps the guard rather than expose the bytes.
    #[test]
    fn the_retired_guard_stays_until_the_root_gitignore_ignores_documents() {
        let root = tempfile::tempdir().unwrap();
        let documents = root.path().join("documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(
            documents.join(".gitignore"),
            "*\n!*/\n!*.yaml\n!.gitignore\n",
        )
        .unwrap();
        std::fs::write(documents.join("motion.pdf.yaml"), legacy_pointer_yaml()).unwrap();
        std::fs::write(root.path().join(".gitignore"), "notes/\n").unwrap();

        assert_eq!(migrate_legacy_layout(root.path()).unwrap(), 1);
        assert!(root.path().join("blobs/motion.pdf.yaml").is_file());
        assert!(documents.join(".gitignore").is_file(), "the guard is kept");

        std::fs::write(root.path().join(".gitignore"), "notes/\n/documents/\n").unwrap();
        migrate_legacy_layout(root.path()).unwrap();
        assert!(!documents.join(".gitignore").exists());
    }

    #[test]
    fn a_legacy_pointer_that_disagrees_with_its_blob_moves_nothing() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("documents")).unwrap();
        std::fs::create_dir_all(root.path().join("blobs")).unwrap();
        std::fs::create_dir_all(root.path().join("blobs")).unwrap();
        std::fs::write(
            root.path().join("documents/a.pdf.yaml"),
            legacy_pointer_yaml(),
        )
        .unwrap();
        std::fs::write(
            root.path().join("documents/b.pdf.yaml"),
            legacy_pointer_yaml(),
        )
        .unwrap();
        let other = invoice_pointer(Some("in_1Other")).to_yaml().unwrap();
        std::fs::write(root.path().join("blobs/b.pdf.yaml"), &other).unwrap();

        let error = migrate_legacy_layout(root.path()).unwrap_err();
        assert!(error.to_string().contains("different contents"), "{error}");
        assert!(root.path().join("documents/a.pdf.yaml").is_file());
        assert_eq!(
            std::fs::read_to_string(root.path().join("blobs/b.pdf.yaml")).unwrap(),
            other
        );
    }

    #[test]
    fn pull_target_refuses_a_pointer_that_would_escape_the_checkout() {
        let root = Path::new("/repo");
        let error = pull_target(root, Path::new("blobs/../../etc/passwd.yml")).unwrap_err();
        assert!(error.to_string().contains("outside"), "{error}");
    }

    #[test]
    fn matches_digest_is_false_for_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!matches_digest(&dir.path().join("absent.pdf"), &"a".repeat(64)).unwrap());
    }

    #[test]
    fn matches_digest_compares_the_actual_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("present.pdf");
        std::fs::write(&path, b"hello").unwrap();
        let sha256 = store::documents::sha256_hex(b"hello");
        assert!(matches_digest(&path, &sha256).unwrap());
        assert!(!matches_digest(&path, &"0".repeat(64)).unwrap());
    }

    #[test]
    fn recovery_restores_the_before_state_after_an_interrupted_publication() {
        let root = tempfile::tempdir().unwrap();
        let transaction = pull_transaction_path(root.path());
        let backups = transaction.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let first_target = root.path().join("documents/pleadings/a.pdf");
        let second_target = root.path().join("documents/pleadings/b.pdf");
        std::fs::create_dir_all(first_target.parent().unwrap()).unwrap();
        std::fs::write(&first_target, b"before first").unwrap();
        std::fs::write(&second_target, b"before second").unwrap();
        std::fs::copy(&first_target, backups.join("0")).unwrap();
        std::fs::copy(&second_target, backups.join("1")).unwrap();
        let state = PullTransactionState {
            phase: PullTransactionPhase::Publishing,
            targets: vec![
                PullTransactionTarget {
                    target: Path::new("documents/pleadings/a.pdf").to_path_buf(),
                    backup: Path::new("backups/0").to_path_buf(),
                    existed: true,
                },
                PullTransactionTarget {
                    target: Path::new("documents/pleadings/b.pdf").to_path_buf(),
                    backup: Path::new("backups/1").to_path_buf(),
                    existed: true,
                },
            ],
        };
        write_pull_transaction_state(&transaction, &state).unwrap();
        std::fs::write(&first_target, b"after first").unwrap();

        recover_interrupted_pull(root.path()).unwrap();

        assert_eq!(std::fs::read(&first_target).unwrap(), b"before first");
        assert_eq!(std::fs::read(&second_target).unwrap(), b"before second");
        assert!(!transaction.exists());
    }

    /// A committed pointer of an ordinary document, optionally stamped.
    fn memo_yaml(envelope: Option<Uuid>) -> String {
        let stamp = envelope.map_or_else(String::new, |id| format!("docusign_envelope_id: {id}\n"));
        format!(
            "kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: 00000000-0000-0000-0000-000000000001\n  \
             created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n{stamp}",
            "a".repeat(64)
        )
    }

    fn write_under(root: &Path, relative: &str, contents: &str) -> std::path::PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// LAW-270: the envelope id lands on the unstamped signed copy under the
    /// notation's own folder, and on nothing when no pointer qualifies.
    #[test]
    fn an_envelope_is_stamped_on_the_signed_copy_in_its_notations_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let envelope = Uuid::now_v7();
        let link = |kind: &str| super::link_envelope_to_pointer(root, kind, envelope).unwrap();
        assert_eq!(link("onboarding"), None, "a checkout with no blobs/");

        write_under(root, "blobs/onboarding/letter.pdf.yaml", &memo_yaml(None));
        write_under(root, "blobs/top_signed.pdf.yaml", &memo_yaml(None));
        write_under(
            root,
            "blobs/offboarding/closing_signed.pdf.yaml",
            &memo_yaml(None),
        );
        write_under(
            root,
            "blobs/onboarding/earlier_signed.pdf.yaml",
            &memo_yaml(Some(Uuid::now_v7())),
        );
        assert_eq!(
            link("onboarding"),
            None,
            "an engagement folder takes only an unstamped `_signed.pdf` pointer"
        );

        let signed = write_under(
            root,
            "blobs/onboarding/letter_signed.pdf.yml",
            &memo_yaml(None),
        );
        assert_eq!(link("onboarding"), Some(signed.clone()));
        let stamped = super::read_pointer(&signed).unwrap().unwrap();
        assert_eq!(stamped.docusign_envelope_id, Some(envelope));
        assert_eq!(
            link("onboarding"),
            None,
            "a stamped pointer is not restamped"
        );

        // A letter filed under `Engagement/` is matched by its kind.
        write_under(
            root,
            "blobs/Engagement/closing_signed.pdf.yaml",
            &memo_yaml(None).replace("kind: memo", "kind: offboarding"),
        );
        assert_eq!(link("onboarding"), None);
        let opening = write_under(
            root,
            "blobs/Engagement/letter_signed.pdf.yaml",
            &memo_yaml(None).replace("kind: memo", "kind: onboarding"),
        );
        assert_eq!(link("onboarding"), Some(opening));

        write_under(root, "blobs/agreements/a.pdf.yaml", &memo_yaml(None));
        let preferred = write_under(root, "blobs/agreements/z_signed.pdf.yaml", &memo_yaml(None));
        assert_eq!(link("agreements"), Some(preferred), "the signed name wins");
    }

    #[test]
    fn only_scopes_to_one_document_or_folder_below_documents_or_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let parse = |only: &str| super::DocumentScope::parse(dir.path(), Some(Path::new(only)));
        for (only, reason) in [
            ("/documents/a.pdf", "without traversal"),
            (
                "templates/a.md",
                "must name a path below documents/, mail/, or blobs/",
            ),
            ("documents/Work Product", "not the whole folder"),
        ] {
            let error = parse(only).unwrap_err().to_string();
            assert!(error.contains(reason), "{only}: {error}");
        }
        let everything = parse("blobs").unwrap();
        assert!(everything.includes(Path::new("cases/roe.html")));
        assert!(parse("mail/message")
            .unwrap()
            .includes(Path::new("mail/message/notice.pdf")));
        for only in [
            "blobs/cases/roe.html.yaml",
            "blobs/cases",
            "documents/cases",
        ] {
            let scope = parse(only).unwrap();
            assert!(scope.includes(Path::new("cases/roe.html")), "{only}");
            assert!(!scope.includes(Path::new("cases-old/roe.html")), "{only}");
        }
        let filed = parse("documents/Work Product/memo.pdf").unwrap();
        assert!(filed.includes(Path::new("Work Product/memo.pdf")));
        assert!(!filed.includes(Path::new("memo.pdf")));
        write_under(
            dir.path(),
            "blobs/memo.pdf.yaml",
            &format!("folder: Work Product\n{}", memo_yaml(None)),
        );
        let existing = parse("documents/Work Product/memo.pdf").unwrap();
        assert!(existing.includes(Path::new("memo.pdf")));
        assert!(!existing.includes(Path::new("Work Product/memo.pdf")));
    }

    #[test]
    fn a_live_row_names_its_checkout_path_by_slug_or_by_its_own_id() {
        let mut row = live_signed_letter(Uuid::now_v7());
        row.slug = None;
        assert_eq!(
            super::inventory_relative_path(&row).unwrap(),
            Path::new("unclassified")
                .join(row.id.to_string())
                .join("letter_signed.pdf")
        );
        row.filename = Some("../letter.pdf".into());
        let error = super::inventory_relative_path(&row).unwrap_err();
        assert!(
            error.to_string().contains("has no safe filename"),
            "{error}"
        );
        row.slug = Some("../escape.pdf".into());
        let error = super::inventory_relative_path(&row).unwrap_err();
        assert!(error.to_string().contains("has unsafe slug"), "{error}");

        let dir = tempfile::tempdir().unwrap();
        write_under(dir.path(), "blobs/memo.pdf.yml", &memo_yaml(None));
        let error =
            super::pointer_target_for_document(dir.path(), Path::new("memo.pdf")).unwrap_err();
        assert!(
            error.to_string().contains("uses a retired pointer suffix"),
            "{error}"
        );
    }

    #[test]
    fn an_upload_receipt_must_describe_the_bytes_that_were_sent() {
        let mut pointer =
            store::document_pointers::DocumentPointer::from_yaml(&memo_yaml(None)).unwrap();
        pointer.current_version.sha256 = store::documents::sha256_hex(b"sent");
        pointer.current_version.size_bytes = 4;
        super::validate_upload_receipt(&pointer, b"sent").unwrap();

        let error = super::validate_upload_receipt(&pointer, b"other").unwrap_err();
        assert!(error.to_string().contains("sha256 mismatch"), "{error}");
        pointer.current_version.size_bytes = 5;
        let error = super::validate_upload_receipt(&pointer, b"sent").unwrap_err();
        assert!(error.to_string().contains("byte count mismatch"), "{error}");
        pointer.visibility = "everyone".into();
        pointer.current_version.sha256 = "not-a-digest".into();
        let error = super::validate_upload_receipt(&pointer, b"sent").unwrap_err();
        assert!(
            error.to_string().contains("invalid upload pointer"),
            "{error}"
        );
    }

    /// The source is re-read around the pointer write: bytes that changed, or
    /// a path that stopped being a regular file, take the pointer back to
    /// what it was.
    #[test]
    fn a_source_that_changed_during_upload_restores_the_previous_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_under(dir.path(), "documents/memo.pdf", "sent");
        super::ensure_source_is_unchanged(&source, b"sent").unwrap();
        let cases: [(&Path, &str); 3] = [
            (&source, "source changed during upload"),
            (dir.path(), "is not a regular file"),
            (&dir.path().join("absent.pdf"), "inspect source"),
        ];
        for (path, reason) in cases {
            let error = super::ensure_source_is_unchanged(path, b"edited").unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
        let link = dir.path().join("documents/link.pdf");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        let error = super::ensure_source_is_unchanged(&link, b"sent").unwrap_err();
        assert!(error.to_string().contains("is now a symlink"), "{error}");

        let pointer = write_under(dir.path(), "blobs/memo.pdf.yaml", "new");
        super::restore_pointer_after_source_change(&pointer, Some("previous"), true).unwrap();
        assert_eq!(std::fs::read_to_string(&pointer).unwrap(), "previous");
        assert!(super::restore_pointer_after_source_change(&pointer, None, true).is_err());
        super::restore_pointer_after_source_change(&pointer, None, false).unwrap();
        assert!(!pointer.exists());
    }

    fn bare_plan(decision: Decision) -> ProjectSyncPlan {
        ProjectSyncPlan {
            label: "memos/note.pdf".into(),
            slug: Some("memos/note.pdf".into()),
            pointer: onboarding_pointer(None),
            committed: Some(onboarding_pointer(Some(Uuid::now_v7()))),
            pointer_target: std::path::PathBuf::from("missing.yaml"),
            document_target: std::path::PathBuf::from("documents/memos/note.pdf"),
            previous_document_target: None,
            pointer_changed: true,
            local: Some(super::LocalCopy {
                sha256: "a".repeat(64),
                size: 4,
            }),
            live_revision: 2,
            live_size: 4,
            live_folder: None,
            decision,
            removed_in: Some("abcdef1234567890".into()),
            dropped_keys: vec!["signing"],
        }
    }

    /// An unscoped sync reports, and does not upload, a new file whose
    /// bytes are already live under another slug; `--only` uploads it.
    #[test]
    fn an_unscoped_sync_does_not_file_live_bytes_twice() {
        let root = tempfile::tempdir().unwrap();
        write_under(
            root.path(),
            "documents/Work Product/2026.12.01_old-copy.pdf",
            "same",
        );
        write_under(root.path(), "documents/Work Product/~$memo.docx", "lock");
        let mut plan = bare_plan(Decision::Nothing);
        plan.pointer.current_version.sha256 = model::documents::sha256_hex(b"same");
        let removed = crate::document_deletion::RemovedPointers::default();
        let local = super::local_only_documents(
            root.path(),
            std::slice::from_ref(&plan),
            &removed,
            &super::DocumentScope::all(),
        )
        .unwrap();
        assert!(local.new_files.is_empty());
        assert_eq!(local.notices.len(), 1);
        assert!(
            local.notices[0].contains("already live as memos/note.pdf"),
            "{:?}",
            local.notices
        );
        let scope = super::DocumentScope(Some(std::path::PathBuf::from("Work Product")));
        let local = super::local_only_documents(root.path(), &[plan], &removed, &scope).unwrap();
        assert_eq!(local.new_files.len(), 1);
    }

    /// A committed pointer a colleague's live move left behind takes the
    /// live folder; an uncommitted `folder:` edit is kept for sync to file.
    #[test]
    fn a_live_move_updates_an_unedited_committed_pointer() {
        let git = |root: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "--quiet"]);
        let mut plan = bare_plan(Decision::Nothing);
        plan.removed_in = None;
        plan.committed = Some(plan.pointer.clone());
        plan.live_folder = Some("Work Product".into());
        plan.pointer_target = root.path().join("blobs/memos/note.pdf.yaml");
        let yaml = plan.pointer.to_yaml().unwrap();
        write_under(root.path(), "blobs/memos/note.pdf.yaml", &yaml);
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "--quiet", "-m", "pointer"]);

        let dry =
            super::adopt_live_folders(root.path(), std::slice::from_ref(&plan), true).unwrap();
        assert_eq!(dry.len(), 1);
        assert_eq!(std::fs::read_to_string(&plan.pointer_target).unwrap(), yaml);

        let adopted =
            super::adopt_live_folders(root.path(), std::slice::from_ref(&plan), false).unwrap();
        assert!(adopted.contains(&plan.pointer_target));
        let rewritten = super::read_pointer(&plan.pointer_target).unwrap().unwrap();
        assert_eq!(
            rewritten.folder,
            Some(model::document_pointers::MatterFolder::WorkProduct.into())
        );

        // Now the rewrite is itself an uncommitted edit: intent, left alone.
        plan.live_folder = Some("Engagement".into());
        assert!(super::adopt_live_folders(root.path(), &[plan], false)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn dry_run_lines_prompts_and_refusals_name_each_decision() {
        let mut plan = bare_plan(Decision::Nothing);
        assert_eq!(super::dry_run_line(&plan), "skip memos/note.pdf");
        plan.decision = Decision::UploadNew;
        assert!(super::dry_run_line(&plan).starts_with("skip "));
        plan.decision = Decision::RewritePointer;
        assert!(super::dry_run_line(&plan).contains("would rewrite pointer"));
        plan.decision = Decision::Download;
        assert!(super::dry_run_line(&plan).contains("would add"));
        plan.pointer_target = std::env::temp_dir();
        assert!(super::dry_run_line(&plan).contains("would download"));
        plan.decision = Decision::ReplaceLocal;
        assert!(super::dry_run_line(&plan).contains("overwrite the local copy"));
        plan.decision = Decision::Upload;
        assert!(super::dry_run_line(&plan).contains("upload local edits"));
        plan.slug = None;
        plan.decision = Decision::Conflict;
        assert!(super::dry_run_line(&plan).contains("which side wins"));
        plan.decision = Decision::SoftDelete;
        assert!(super::dry_run_line(&plan).contains("soft-delete"));
        plan.decision = Decision::CouldNotReconcile("the live row is gone");
        assert!(super::dry_run_line(&plan).contains("cannot reconcile"));
        assert!(super::dropped_keys_note(&plan).contains("omits it"));
        plan.dropped_keys = vec!["signing", "service"];
        assert!(super::dropped_keys_note(&plan).contains("omits them"));
        let evidence = super::evidence(&plan);
        assert!(evidence.contains("local    sha256"));
        assert!(evidence.contains("pointer  revision"));
        plan.local = None;
        plan.committed = None;
        plan.dropped_keys.clear();
        assert!(super::evidence(&plan).contains("local    absent"));
        for (decision, needle) in [
            (Decision::SoftDelete, "yes at a terminal"),
            (Decision::Conflict, "choose a side"),
            (Decision::Upload, "uploading local edits"),
            (Decision::ReplaceLocal, "overwriting the local copy"),
        ] {
            plan.decision = decision;
            assert!(super::refusal(&plan, decision).contains(needle), "{needle}");
        }
        let mut asker =
            crate::document_reconcile::Asker::new(crate::document_reconcile::Approval::Yes);
        let mut step = |decision, yes_delete| {
            plan.decision = decision;
            super::resolve_plan(&plan, &mut asker, yes_delete).expect("resolve")
        };
        assert!(matches!(
            step(Decision::Nothing, false),
            super::Step::Nothing
        ));
        assert!(matches!(
            step(Decision::UploadNew, false),
            super::Step::Nothing
        ));
        assert!(matches!(
            step(Decision::RewritePointer, false),
            super::Step::Pointer
        ));
        assert!(matches!(
            step(Decision::Download, false),
            super::Step::Fetch
        ));
        assert!(matches!(
            step(Decision::ReplaceLocal, false),
            super::Step::Fetch
        ));
        assert!(matches!(step(Decision::Upload, false), super::Step::Upload));
        assert!(matches!(
            step(Decision::Conflict, false),
            super::Step::Refused
        ));
        assert!(matches!(
            step(Decision::SoftDelete, false),
            super::Step::Refused
        ));
        assert!(matches!(
            step(Decision::SoftDelete, true),
            super::Step::Delete
        ));
        assert!(matches!(
            step(Decision::CouldNotReconcile("gone"), false),
            super::Step::Unreconciled
        ));
    }

    #[test]
    fn paths_slugs_and_authority_sidecars_report_their_edge_cases() {
        let root = tempfile::tempdir().expect("temp");
        assert_eq!(
            super::document_path_for_slug(root.path(), Path::new("memos/note.pdf")),
            root.path().join("documents/memos/note.pdf")
        );
        assert_eq!(
            super::slash_path(Path::new("memos/note.pdf")).expect("slash"),
            "memos/note.pdf"
        );
        assert!(
            super::propose_conventional_slug(root.path(), "2026.10.14_complaint.pdf").is_none()
        );
        assert!(super::propose_conventional_slug(root.path(), "complaint.pdf").is_none());
        std::fs::write(
            root.path().join("navigator.yaml"),
            "matter:\n  filed_on: 2026-10-14\n",
        )
        .expect("matter");
        let proposed = super::propose_conventional_slug(root.path(), "Work Product/complaint.pdf")
            .expect("proposal");
        assert!(proposed.ends_with("2026.10.14_complaint.pdf"), "{proposed}");
        assert!(super::validate_invoice_filename(Path::new("INV-7.pdf")).is_ok());
        let error = super::validate_invoice_filename(Path::new("invoice.pdf")).unwrap_err();
        assert!(error.to_string().contains("INV-<digits>"));
        let error = super::validate_invoice_filename(Path::new("")).unwrap_err();
        assert!(error.to_string().contains("has no filename"));
        assert!(!authority_class_belongs_in_folder("case_law", "invoices"));
        let capture = root.path().join("documents/cases/roe.html");
        std::fs::create_dir_all(capture.parent().expect("parent")).expect("cases");
        let error = super::read_authority_sidecar(&capture, "cases").unwrap_err();
        assert!(format!("{error:#}").contains("needs a sidecar"));
        std::fs::write(
            format!("{}.authority.yaml", capture.display()),
            "class: [\n",
        )
        .expect("bad");
        let error = super::read_authority_sidecar(&capture, "cases").unwrap_err();
        assert!(format!("{error:#}").contains("parse"));
        std::fs::write(
            format!("{}.authority.yaml", capture.display()),
            "class: statute\ncitation: RCW 1\ntitle: A statute\n",
        )
        .expect("statute");
        let error = super::read_authority_sidecar(&capture, "cases").unwrap_err();
        assert!(error.to_string().contains("belongs under documents/rules/"));
        super::read_authority_sidecar(&capture, "rules").expect("rules");
        let pointer = root.path().join("blobs/note.pdf.yaml");
        super::write_pointer_atomically(&pointer, "kind: memo\n").expect("write");
        assert_eq!(
            std::fs::read_to_string(&pointer).expect("bytes"),
            "kind: memo\n"
        );
        assert!(super::read_pointer(&root.path().join("blobs/absent.yaml"))
            .expect("missing")
            .is_none());
        let error = super::read_pointer(root.path()).unwrap_err();
        assert!(format!("{error:#}").contains("read"));
        assert_eq!(
            super::describe_legacy_layout(0, true),
            "the retired documents/.gitignore"
        );
        assert_eq!(super::describe_legacy_layout(2, false), "2 pointer(s)");
        assert!(super::describe_legacy_layout(1, true).contains("and the retired"));
        super::refuse_legacy_layout(root.path()).expect("no legacy layout");
        std::fs::create_dir_all(root.path().join("documents")).expect("documents");
        std::fs::write(root.path().join("documents/.gitignore"), "*\n").expect("guard");
        let error = super::refuse_legacy_layout(root.path()).unwrap_err();
        assert!(error.to_string().contains("retired documents/.gitignore"));
        for line in ["/documents/", "documents/", "/documents", "documents"] {
            std::fs::write(root.path().join(".gitignore"), format!("{line}\n")).expect("ignore");
            assert!(super::root_ignores_documents(root.path()), "{line}");
        }
        std::fs::write(root.path().join(".gitignore"), "*.pdf\n").expect("other");
        assert!(!super::root_ignores_documents(root.path()));
    }

    #[test]
    fn provider_placement_inventory_and_recorded_keys_have_explicit_edges() {
        let root = tempfile::tempdir().expect("temp");
        let placed = |path: &str| format!("checkout_path: \"{path}\"\n{}", memo_yaml(None));
        write_under(
            root.path(),
            "blobs/a/one.pdf.yaml",
            &placed("provider/note.pdf"),
        );
        write_under(
            root.path(),
            "blobs/b/two.pdf.yaml",
            &placed("provider/note.pdf"),
        );
        let error =
            super::slug_of_document_bytes(root.path(), Path::new("provider/note.pdf")).unwrap_err();
        assert!(error.to_string().contains("multiple identities"));
        std::fs::remove_file(root.path().join("blobs/b/two.pdf.yaml")).expect("one identity");
        let (slug, folder) =
            super::slug_of_document_bytes(root.path(), Path::new("provider/note.pdf"))
                .expect("one");
        assert_eq!(slug, Path::new("a/one.pdf"));
        assert!(folder.is_none());
        let (slug, _) = super::slug_of_document_bytes(root.path(), Path::new("notes/plain.pdf"))
            .expect("bytes");
        assert_eq!(slug, Path::new("notes/plain.pdf"));
        let id = Uuid::now_v7();
        let mut document = live_signed_letter(id);
        document.slug = None;
        document.filename = None;
        let error = super::inventory_relative_path(&document).unwrap_err();
        assert!(error.to_string().contains("no safe filename"));
        document.filename = Some("../note.pdf".into());
        assert!(super::inventory_filename(&document).is_err());
        document.slug = Some("../outside.pdf".into());
        let error = super::inventory_relative_path(&document).unwrap_err();
        assert!(error.to_string().contains("unsafe slug"));
        assert!(super::read_local_copy(&root.path().join("absent.pdf"))
            .expect("missing copy")
            .is_none());
        std::fs::write(root.path().join("note.pdf"), b"bytes").expect("bytes");
        let copy = super::read_local_copy(&root.path().join("note.pdf"))
            .expect("copy")
            .expect("present");
        assert_eq!(copy.size, 5);
        let error = super::read_local_copy(root.path()).unwrap_err();
        assert!(format!("{error:#}").contains("read"));
        let mut fresh = onboarding_pointer(None);
        fresh.kind = "receipt".into();
        let mut recorded = onboarding_pointer(Some(Uuid::now_v7()));
        recorded.external_id = Some("100".into());
        recorded.stripe_invoice_id = Some("in_synthetic".into());
        recorded.kind = "receipt".into();
        super::carry_recorded_keys(&mut fresh, &recorded);
        assert_eq!(fresh.external_id.as_deref(), Some("100"));
        assert_eq!(fresh.docusign_envelope_id, recorded.docusign_envelope_id);
        let keys = super::recorded_external_keys(&recorded);
        assert!(keys.contains(&"docusign_envelope_id"));
        assert!(keys.contains(&"stripe_invoice_id"));
        assert!(keys.contains(&"external_id"));
        let retired = root.path().join("blobs/memos/note.pdf.yml");
        std::fs::create_dir_all(retired.parent().expect("parent")).expect("memos");
        std::fs::write(&retired, "retired\n").expect("yml");
        let error =
            write_uploaded_pointer(root.path(), "memos/note.pdf", &onboarding_pointer(None))
                .unwrap_err();
        assert!(error.to_string().contains("retired pointer suffix"));
    }

    /// A legacy pointer whose bytes already sit in `blobs/` is a leftover: it is
    /// removed and the Blob stays as it was.
    #[test]
    fn a_leftover_legacy_pointer_is_removed_when_its_blob_agrees() {
        let root = tempfile::tempdir().unwrap();
        let pointer = legacy_pointer_yaml();
        for relative in ["documents/a.pdf.yaml", "blobs/a.pdf.yaml"] {
            write_under(root.path(), relative, &pointer);
        }
        assert_eq!(migrate_legacy_layout(root.path()).unwrap(), 1);
        assert!(!root.path().join("documents/a.pdf.yaml").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("blobs/a.pdf.yaml")).unwrap(),
            pointer
        );
    }

    /// The note names the live folder, or says the kind decides.
    #[test]
    fn a_live_folder_note_names_the_folder_or_the_kinds_default() {
        let mut plan = bare_plan(Decision::Nothing);
        assert_eq!(
            super::live_folder_note(&plan),
            "its kind's default placement"
        );
        plan.live_folder = Some("Licenses and Renewals".into());
        assert_eq!(super::live_folder_note(&plan), "Licenses and Renewals");
    }

    /// An opted-in checkout takes a record from each live Docket Entry; a dry
    /// run writes nothing.
    #[tokio::test]
    async fn live_docket_entries_become_timeline_records() {
        let server = wiremock::MockServer::start().await;
        let project = Uuid::now_v7();
        crate::projects::test_login::answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/docket"),
            200,
            serde_json::json!({"entries": [{
                "id": Uuid::now_v7(), "entry_number": "4", "kind": "hearing",
                "title": "Notice of Hearing", "party": "Court",
                "filed_or_served_on": "2026-03-05",
                "scheduled_on": "2026-04-01T16:00:00Z",
                "supersedes": null, "document_asset_id": null
            }]}),
        )
        .await;
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), project);
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("documents/Case Timeline");
        std::fs::create_dir_all(&folder).unwrap();
        let records = || std::fs::read_dir(&folder).unwrap().count();
        for (dry_run, expected) in [(true, 0), (false, 1)] {
            super::sync_case_timeline(root.path(), &client, "sample", dry_run, false)
                .await
                .unwrap();
            assert_eq!(records(), expected);
        }
    }

    /// A live receipt carries its own details and checkout placement into the
    /// pointer, and one that breaks the receipt rules is refused.
    #[test]
    fn live_receipt_metadata_is_checked_and_kept() {
        let root = tempfile::tempdir().unwrap();
        let plan = |amount: i64| {
            let mut live = live_signed_letter(Uuid::now_v7());
            live.kind = Some("receipt".into());
            live.slug = Some("fees.pdf".into());
            live.filename = live.slug.clone();
            live.metadata = Some(serde_json::json!({"receipt": {
                "amount_cents": amount, "currency": "USD",
                "payee": "Sample Court", "category": "court_filing_fee"
            }}));
            project_sync_plans(root.path(), vec![live], &RemovedPointers::default())
        };
        let plans = plan(1250).unwrap();
        let receipt = plans[0].pointer.receipt.as_ref().unwrap();
        assert_eq!(receipt.amount_cents, 1250);
        assert!(plan(0).is_err());
    }

    #[test]
    fn a_numbered_invoice_capture_is_a_new_document() {
        let root = tempfile::tempdir().unwrap();
        write_under(root.path(), "documents/invoices/INV-1.pdf", "synthetic");
        let local = super::local_only_documents(
            root.path(),
            &[],
            &RemovedPointers::default(),
            &super::DocumentScope(None),
        )
        .unwrap();
        assert!(local.notices.is_empty());
        assert_eq!(local.new_files.len(), 1);
    }
}

#[cfg(test)]
mod drive_placement_tests {
    use super::*;
    fn pointer(path: &str) -> store::document_pointers::DocumentPointer {
        let raw=format!("kind: unclassified\nvisibility: client\ncheckout_path: '{path}'\ncurrent_version:\n  version: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n", "a".repeat(64));
        store::document_pointers::DocumentPointer::from_yaml(&raw).unwrap()
    }
    #[test]
    fn mutable_placement_round_trips_to_stable_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let slug = Path::new("drive/provider-123.pdf");
        let relative = Path::new("Client Production/nested/notice.pdf");
        let ptr = pointer(relative.to_str().unwrap());
        let target = pointer_path_for_slug(root, slug);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, ptr.to_yaml().unwrap()).unwrap();
        assert_eq!(
            crate::document_layout::document_path(root, slug, &ptr),
            root.join(DOCUMENT_DIRECTORY).join(relative)
        );
        assert_eq!(
            slug_of_document_bytes(root, relative).unwrap(),
            (slug.to_path_buf(), None)
        );
        assert_eq!(
            crate::document_read::slug_from_pointer(
                root,
                &root.join(DOCUMENT_DIRECTORY).join(relative)
            )
            .unwrap(),
            "drive/provider-123.pdf"
        );
        assert!(store::document_pointers::DocumentPointer::from_yaml(
            &ptr.to_yaml()
                .unwrap()
                .replace("Client Production/nested/notice.pdf", "../escape.pdf")
        )
        .is_err());
    }
    #[test]
    fn placement_publication_removes_old_bytes_and_keeps_one_new_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = root.join("documents/old.pdf");
        let new = root.join("documents/Client Production/nested/new.pdf");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"original").unwrap();
        let staging = tempfile::tempdir().unwrap();
        let downloads = staging.path().join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        let fresh = downloads.join("new-bytes");
        std::fs::write(&fresh, b"original").unwrap();
        let mut transaction = begin_pull_transaction(
            root,
            staging,
            vec![
                StagedPull {
                    target: new.clone(),
                    staged: fresh,
                    require_absent: false,
                    delete_sha256: None,
                },
                StagedPull {
                    target: old.clone(),
                    staged: old.clone(),
                    require_absent: false,
                    delete_sha256: Some(store::documents::sha256_hex(b"original")),
                },
            ],
        )
        .unwrap();
        assert!(publish_pull_transaction(root, &mut transaction).is_ok());
        assert!(!old.exists());
        assert_eq!(std::fs::read(new).unwrap(), b"original");
    }
    #[test]
    fn placement_deletion_rolls_back_with_existing_pull_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = root.join("documents/old.pdf");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"original").unwrap();
        let staging = tempfile::tempdir().unwrap();
        std::fs::create_dir(staging.path().join("downloads")).unwrap();
        let mut transaction = begin_pull_transaction(
            root,
            staging,
            vec![StagedPull {
                target: old.clone(),
                staged: old.clone(),
                require_absent: false,
                delete_sha256: Some(store::documents::sha256_hex(b"original")),
            }],
        )
        .unwrap();
        transaction.state.phase = PullTransactionPhase::Publishing;
        write_pull_transaction_state(&transaction.path, &transaction.state).unwrap();
        std::fs::remove_file(&old).unwrap();
        recover_interrupted_pull(root).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"original");
    }
    fn staged_target(root: &Path, relative: &str) -> StagedPull {
        StagedPull {
            require_absent: false,
            delete_sha256: None,
            target: root.join(relative),
            staged: PathBuf::from("unused"),
        }
    }
    fn filesystem_aliases(root: &Path, a: &str, b: &str) -> bool {
        let probe = tempfile::tempdir_in(root).unwrap();
        std::fs::write(probe.path().join(a), b"probe").unwrap();
        probe.path().join(b).exists()
    }
    #[test]
    fn batch_reservation_refuses_duplicate_files_and_keeps_distinct_siblings() {
        let root = tempfile::tempdir().unwrap();
        assert!(ensure_pull_batch_targets_are_distinct(
            root.path(),
            &[
                staged_target(root.path(), "documents/Client Production/a.pdf"),
                staged_target(root.path(), "documents/Client Production/a.pdf"),
            ]
        )
        .is_err());
        assert!(ensure_pull_batch_targets_are_distinct(
            root.path(),
            &[
                staged_target(root.path(), "documents/Client Production/a.pdf"),
                staged_target(root.path(), "documents/Client Production/b.pdf"),
            ]
        )
        .is_ok());
        let unnameable = format!("documents/{}/a.pdf", "n".repeat(300));
        let error = ensure_pull_batch_targets_are_distinct(
            root.path(),
            &[staged_target(root.path(), &unnameable)],
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "reserve checkout directory");
        assert_eq!(
            std::fs::read_dir(root.path()).unwrap().count(),
            0,
            "probe cleans itself on every exit"
        );
    }
    #[test]
    fn batch_reservation_obeys_native_case_and_unicode_file_aliases_before_publication() {
        let root = tempfile::tempdir().unwrap();
        for (a, b) in [("Doc.pdf", "doc.pdf"), ("\u{e9}.pdf", "e\u{301}.pdf")] {
            let aliases = filesystem_aliases(root.path(), a, b);
            let result = ensure_pull_batch_targets_are_distinct(
                root.path(),
                &[
                    staged_target(root.path(), &format!("documents/Client Production/{a}")),
                    staged_target(root.path(), &format!("documents/Client Production/{b}")),
                ],
            );
            assert_eq!(
                result.is_err(),
                aliases,
                "native alias detection for {a:?}/{b:?}"
            );
        }
        assert!(!root.path().join("documents").exists());
    }
    /// A case-sensitive filesystem never reports two spellings of one
    /// directory, so the rule is also checked without one.
    #[test]
    fn one_directory_keeps_the_spelling_that_reserved_it() {
        let mut directories = std::collections::BTreeMap::new();
        let mut reserve =
            |inode, spelling| reserve_spelling(&mut directories, (1, inode), Path::new(spelling));
        assert!(reserve(7, "Filings").is_ok());
        assert!(reserve(7, "Filings").is_ok());
        assert!(reserve(8, "filings").is_ok());
        let error = reserve(7, "filings").unwrap_err();
        assert!(
            error.to_string().contains("aliasing directory spellings"),
            "{error}"
        );
    }
    #[test]
    fn batch_reservation_refuses_native_directory_aliases_even_for_different_leaf_names() {
        let root = tempfile::tempdir().unwrap();
        for (a, b) in [("CaseFolder", "casefolder"), ("\u{e9}", "e\u{301}")] {
            let aliases = filesystem_aliases(root.path(), a, b);
            let result = ensure_pull_batch_targets_are_distinct(
                root.path(),
                &[
                    staged_target(
                        root.path(),
                        &format!("documents/Client Production/{a}/first.pdf"),
                    ),
                    staged_target(
                        root.path(),
                        &format!("documents/Client Production/{b}/second.pdf"),
                    ),
                ],
            );
            assert_eq!(
                result.is_err(),
                aliases,
                "directory identity must preserve native names"
            );
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
    #[test]
    fn batch_preflight_rejects_existing_nested_symlink_before_staging_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("documents/Client Production")).unwrap();
        std::os::unix::fs::symlink(
            outside.path(),
            root.path().join("documents/Client Production/nested"),
        )
        .unwrap();
        let staging = tempfile::tempdir().unwrap();
        let staging_path = staging.path().to_path_buf();
        assert!(begin_pull_transaction(
            root.path(),
            staging,
            vec![staged_target(
                root.path(),
                "documents/Client Production/nested/new.pdf"
            )]
        )
        .is_err());
        assert!(
            !staging_path.exists(),
            "refused staging was not leaked by keep"
        );
        assert!(!pull_transaction_path(root.path()).exists());
        assert_eq!(
            std::fs::read_dir(outside.path()).unwrap().count(),
            0,
            "no external write"
        );
    }
    #[test]
    fn duplicate_new_destinations_refuse_before_any_transaction_or_checkout_publication() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("original"), b"untouched").unwrap();
        let staging = tempfile::tempdir().unwrap();
        let staging_path = staging.path().to_path_buf();
        let target = "documents/Client Production/new.pdf";
        assert!(begin_pull_transaction(
            root.path(),
            staging,
            vec![
                staged_target(root.path(), target),
                staged_target(root.path(), target),
            ]
        )
        .is_err());
        assert!(!root.path().join(target).exists());
        assert_eq!(
            std::fs::read(root.path().join("original")).unwrap(),
            b"untouched"
        );
        assert!(!staging_path.exists());
        assert!(!pull_transaction_path(root.path()).exists());
    }
    #[test]
    fn missing_staged_download_rolls_back_partial_checkout_publication() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("documents/first.pdf");
        let second = root.path().join("documents/nested/second.pdf");
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, b"before").unwrap();
        let staging = tempfile::tempdir().unwrap();
        let downloads = staging.path().join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        std::fs::write(downloads.join("first"), b"replacement").unwrap();
        let mut tx = begin_pull_transaction(
            root.path(),
            staging,
            vec![
                StagedPull {
                    target: first.clone(),
                    staged: downloads.join("first"),
                    require_absent: false,
                    delete_sha256: None,
                },
                StagedPull {
                    target: second.clone(),
                    staged: downloads.join("missing"),
                    require_absent: false,
                    delete_sha256: None,
                },
            ],
        )
        .unwrap();
        assert!(matches!(
            publish_pull_transaction(root.path(), &mut tx),
            Err(PublicationFailure::BeforeCommit(_))
        ));
        assert_eq!(std::fs::read(&first).unwrap(), b"replacement");
        recover_interrupted_pull(root.path()).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"before");
        assert!(!second.exists());
        assert!(!tx.path.exists());
    }

    #[test]
    fn placement_delete_refuses_changed_source_before_removing_bytes() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("documents/source.pdf");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"initial").unwrap();
        let staging = tempfile::tempdir().unwrap();
        std::fs::create_dir(staging.path().join("downloads")).unwrap();
        let mut tx = begin_pull_transaction(
            root.path(),
            staging,
            vec![StagedPull {
                target: original.clone(),
                staged: original.clone(),
                require_absent: false,
                delete_sha256: Some(store::documents::sha256_hex(b"initial")),
            }],
        )
        .unwrap();
        std::fs::write(&original, b"edited during pull").unwrap();
        assert!(matches!(
            publish_pull_transaction(root.path(), &mut tx),
            Err(PublicationFailure::BeforeCommit(_))
        ));
        assert_eq!(std::fs::read(&original).unwrap(), b"edited during pull");
        recover_interrupted_pull(root.path()).unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"edited during pull");
    }

    #[test]
    fn scoped_recovery_refuses_another_document_then_unscoped_restores_it() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("documents/foreign.pdf");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"before").unwrap();
        let staging = tempfile::tempdir().unwrap();
        let downloads = staging.path().join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        std::fs::write(downloads.join("replacement"), b"after").unwrap();
        let tx = begin_pull_transaction(
            root.path(),
            staging,
            vec![StagedPull {
                target: target.clone(),
                staged: downloads.join("replacement"),
                require_absent: false,
                delete_sha256: None,
            }],
        )
        .unwrap();
        std::fs::write(&target, b"partially published").unwrap();
        let scope = super::DocumentScope(Some(PathBuf::from("allowed.pdf")));
        assert!(recover_interrupted_pull_scoped(root.path(), &scope)
            .unwrap_err()
            .to_string()
            .contains("out-of-scope"));
        assert_eq!(std::fs::read(&target).unwrap(), b"partially published");
        assert!(tx.path.exists());
        recover_interrupted_pull_scoped(root.path(), &super::DocumentScope::all()).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"before");
    }

    #[test]
    fn scoped_recovery_names_a_mail_target_by_its_path_and_refuses_one_outside_the_trees() {
        let root = tempfile::tempdir().unwrap();
        let transaction = pull_transaction_path(root.path());
        std::fs::create_dir_all(&transaction).unwrap();
        let interrupted = |target: &str| PullTransactionState {
            phase: PullTransactionPhase::Staging,
            targets: vec![PullTransactionTarget {
                target: PathBuf::from(target),
                backup: PathBuf::from("backups/0"),
                existed: false,
            }],
        };
        let scope = super::DocumentScope(Some(PathBuf::from("mail")));
        write_pull_transaction_state(&transaction, &interrupted("notes/stray.pdf")).unwrap();
        let error = recover_interrupted_pull_scoped(root.path(), &scope).unwrap_err();
        assert!(error.to_string().contains("outside documents/"), "{error}");
        assert!(transaction.exists());
        write_pull_transaction_state(&transaction, &interrupted("mail/2026.01.02_note.eml"))
            .unwrap();
        recover_interrupted_pull_scoped(root.path(), &scope).unwrap();
        assert!(!transaction.exists());
    }

    #[test]
    fn recovery_cleans_only_abandoned_or_committed_staging_and_keeps_corrupt_evidence() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("documents/committed.pdf");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"committed bytes").unwrap();
        let transaction = pull_transaction_path(root.path());
        for phase in [
            None,
            Some(PullTransactionPhase::Staging),
            Some(PullTransactionPhase::Committed),
        ] {
            std::fs::create_dir_all(&transaction).unwrap();
            if let Some(phase) = phase {
                write_pull_transaction_state(
                    &transaction,
                    &PullTransactionState {
                        phase,
                        targets: Vec::new(),
                    },
                )
                .unwrap();
            }
            recover_interrupted_pull(root.path()).unwrap();
            assert!(!transaction.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"committed bytes");
        }
        std::fs::create_dir_all(&transaction).unwrap();
        std::fs::write(pull_transaction_state_path(&transaction), b"{bad json").unwrap();
        assert!(recover_interrupted_pull(root.path()).is_err());
        assert!(transaction.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"committed bytes");
        std::fs::remove_dir_all(&transaction).unwrap();
        std::fs::write(&transaction, b"not a directory").unwrap();
        assert!(recover_interrupted_pull(root.path())
            .unwrap_err()
            .to_string()
            .contains("not a directory"));
        std::fs::remove_file(transaction).unwrap();
    }

    #[test]
    fn native_checkout_guards_refuse_leaf_and_parent_symlinks_and_file_parents() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("documents")).unwrap();
        std::fs::write(outside.path().join("private"), b"outside bytes").unwrap();
        let alias = root.path().join("documents/alias");
        symlink(outside.path(), &alias).unwrap();
        assert!(ensure_pull_target_is_safe(root.path(), &alias.join("private")).is_err());
        assert!(ensure_documents_tree_is_safe(&root.path().join("documents")).is_err());
        std::fs::remove_file(&alias).unwrap();
        symlink(outside.path().join("private"), &alias).unwrap();
        assert!(ensure_pull_target_is_safe(root.path(), &alias).is_err());
        std::fs::remove_file(&alias).unwrap();
        std::fs::write(&alias, b"file parent").unwrap();
        assert!(ensure_pull_target_is_safe(root.path(), &alias.join("nested")).is_err());
        assert!(ensure_pull_target_is_safe(root.path(), root.path()).is_err());
        assert_eq!(
            std::fs::read(outside.path().join("private")).unwrap(),
            b"outside bytes"
        );
    }

    fn downloads() -> (tempfile::TempDir, PathBuf) {
        let staging = tempfile::tempdir().unwrap();
        let downloads = staging.path().join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        (staging, downloads)
    }

    /// A pull that cannot set up its recovery state leaves nothing behind
    /// and touches no document.
    #[test]
    fn a_transaction_that_cannot_be_prepared_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let transaction = pull_transaction_path(root);
        let begin = |staging: tempfile::TempDir, staged: Vec<StagedPull>| {
            let error = begin_pull_transaction(root, staging, staged).err().unwrap();
            format!("{error:#}")
        };

        std::fs::create_dir_all(transaction.join("occupied")).unwrap();
        let error = begin(downloads().0, Vec::new());
        assert!(error.contains("move pull staging area"), "{error}");
        std::fs::remove_dir_all(&transaction).unwrap();

        let (staging, _) = downloads();
        std::fs::create_dir_all(staging.path().join("state.json/occupied")).unwrap();
        let error = begin(staging, Vec::new());
        assert!(error.contains("publish"), "{error}");
        assert!(!transaction.exists());

        let (staging, _) = downloads();
        std::fs::write(staging.path().join("backups"), b"a file").unwrap();
        let error = begin(staging, Vec::new());
        assert!(error.contains("backups"), "{error}");
        assert!(!transaction.exists());

        let mut unnamed = staged_target(root, "documents/x.pdf");
        unnamed.staged = PathBuf::from("/");
        let error = begin(downloads().0, vec![unnamed]);
        assert!(error.contains("no file name"), "{error}");
        std::fs::remove_dir_all(&transaction).unwrap();

        let copy = root.join("documents/x.pdf");
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, "local").unwrap();
        let locked = crate::files::Locked::with_mode(&copy, 0o000);
        let error = begin(downloads().0, vec![staged_target(root, "documents/x.pdf")]);
        assert!(error.contains("backup "), "{error}");
        drop(locked);
        assert_eq!(std::fs::read(&copy).unwrap(), b"local");
        std::fs::remove_dir_all(&transaction).unwrap();

        let state = PullTransactionState {
            phase: PullTransactionPhase::Staging,
            targets: Vec::new(),
        };
        let error = write_pull_transaction_state(&transaction, &state).unwrap_err();
        assert!(format!("{error:#}").contains("create"), "{error:#}");
    }

    /// A replacement whose staged bytes are gone or unreadable fails before
    /// the commit, and rollback refuses to finish when it cannot restore.
    #[test]
    fn unreadable_staged_bytes_fail_before_the_commit() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        for as_directory in [false, true] {
            let (staging, downloads) = downloads();
            if as_directory {
                std::fs::create_dir(downloads.join("bytes")).unwrap();
            }
            let mut moved = staged_target(root, "documents/x.pdf");
            moved.require_absent = true;
            moved.staged = downloads.join("bytes");
            let mut tx = begin_pull_transaction(root, staging, vec![moved]).unwrap();
            assert!(matches!(
                publish_pull_transaction(root, &mut tx),
                Err(PublicationFailure::BeforeCommit(_))
            ));
            recover_interrupted_pull(root).unwrap();
            assert!(!root.join("documents/x.pdf").exists());
        }

        let transaction = pull_transaction_path(root);
        let state = PullTransactionState {
            phase: PullTransactionPhase::Publishing,
            targets: vec![PullTransactionTarget {
                target: PathBuf::from("documents/x.pdf"),
                backup: PathBuf::from("backups/0"),
                existed: true,
            }],
        };
        let error = rollback_pull_transaction(root, &transaction, &state).unwrap_err();
        assert!(format!("{error:#}").contains("restore"), "{error:#}");
        let empty = PullTransactionState {
            phase: PullTransactionPhase::Publishing,
            targets: Vec::new(),
        };
        let error = rollback_pull_transaction(root, &transaction, &empty).unwrap_err();
        assert!(
            format!("{error:#}").contains("remove pull transaction"),
            "{error:#}"
        );
        std::fs::create_dir_all(pull_transaction_state_path(&transaction)).unwrap();
        let error = recover_interrupted_pull(root).unwrap_err();
        assert!(format!("{error:#}").contains("state.json"), "{error:#}");
        std::fs::remove_dir_all(&transaction).unwrap();
    }

    #[test]
    fn a_batch_refuses_a_file_planned_under_another_file() {
        let root = tempfile::tempdir().unwrap();
        let staged = ["documents/a", "documents/a/b.pdf"]
            .map(|relative| staged_target(root.path(), relative));
        let error = ensure_pull_batch_targets_are_distinct(root.path(), &staged).unwrap_err();
        assert!(error.to_string().contains("planned file"), "{error}");
        let traversal = [staged_target(root.path(), "documents/../documents/a")];
        let error = ensure_pull_batch_targets_are_distinct(root.path(), &traversal).unwrap_err();
        assert!(error.to_string().contains("safe relative path"), "{error}");
    }
}

/// Tests for the folder-keyed pointer rules (ENG-859): which staged paths
/// count as signed-engagement or invoice captures, and what each rule
/// demands of the pointer beside them.
#[cfg(test)]
mod folder_pointer_rule_tests {
    use super::*;

    /// Only the two onboarding/offboarding folders get the signed-copy rule,
    /// at any depth beneath them.
    #[test]
    fn signed_engagement_folders_are_onboarding_and_offboarding_at_any_depth() {
        assert!(is_signed_engagement_folder(std::path::Path::new(
            "onboarding/retainer.pdf"
        )));
        assert!(is_signed_engagement_folder(std::path::Path::new(
            "offboarding/nested/closing.pdf"
        )));
        assert!(!is_signed_engagement_folder(std::path::Path::new(
            "documents/retainer.pdf"
        )));
        assert!(!is_signed_engagement_folder(std::path::Path::new(
            "invoices/INV-1.pdf"
        )));
        // The rule keys on the first path component: the bare folder name
        // matches, though the pass only ever hands it staged file paths.
        assert!(is_signed_engagement_folder(std::path::Path::new(
            "onboarding"
        )));
    }

    /// The signed-copy suffix demands a name before it: `_signed.pdf` alone
    /// is not a signed copy.
    #[test]
    fn signed_pdf_filenames_require_a_stem() {
        assert!(is_signed_pdf_filename("retainer_signed.pdf"));
        assert!(!is_signed_pdf_filename("_signed.pdf"));
        assert!(!is_signed_pdf_filename("retainer.pdf"));
        assert!(!is_signed_pdf_filename("retainer_signed.docx"));
        assert!(!is_signed_pdf_filename("retainer_signed.pdf.exe"));
    }

    /// The folder rule ties the signed filename to the `DocuSign` envelope
    /// both ways: one without the other is refused, naming the file.
    #[test]
    fn folder_pointer_rules_tie_signed_names_to_envelope_ids() {
        let pointer = |envelope: Option<Uuid>| store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "engagement_letter".into(),
            visibility: "internal".into(),
            folder: None,
            current_version: store::document_pointers::PointerVersion {
                version: 1,
                asset_id: Uuid::now_v7(),
                created_at: "2026-01-15T00:00:00Z".into(),
                sha256: "a".repeat(64),
                size_bytes: 1,
                canonical_url: None,
                checked_on: None,
            },
            previous_version: None,
            authority_id: None,
            docusign_envelope_id: envelope,
            retainer: None,
            stripe_invoice_id: None,
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        };

        let signed = std::path::Path::new("onboarding/retainer_signed.pdf");
        let unsigned = std::path::Path::new("onboarding/retainer.pdf");

        // A signed name without an envelope id is refused.
        let error = validate_folder_pointer_keys(signed, &pointer(None)).unwrap_err();
        assert!(
            error.to_string().contains("no docusign_envelope_id"),
            "{error}"
        );
        // An envelope id on an unsigned name is refused too.
        let error =
            validate_folder_pointer_keys(unsigned, &pointer(Some(Uuid::now_v7()))).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("is not named `<name>_signed.pdf`"),
            "{error}"
        );
        // Both together pass.
        assert!(validate_folder_pointer_keys(signed, &pointer(Some(Uuid::now_v7()))).is_ok());
        // An unsigned, envelope-less file in the folder carries no rule.
        assert!(validate_folder_pointer_keys(unsigned, &pointer(None)).is_ok());
        // The rule does not reach files outside the signed folders.
        assert!(validate_folder_pointer_keys(
            std::path::Path::new("exhibits/retainer_signed.pdf"),
            &pointer(None)
        )
        .is_ok());
    }

    /// Every staged invoice capture must name its invoice record.
    #[test]
    fn invoice_captures_demand_their_invoice_record() {
        let pointer = store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "invoice".into(),
            visibility: "internal".into(),
            folder: None,
            current_version: store::document_pointers::PointerVersion {
                version: 1,
                asset_id: Uuid::now_v7(),
                created_at: "2026-01-15T00:00:00Z".into(),
                sha256: "a".repeat(64),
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
        let invoice = std::path::Path::new("invoices/INV-1.pdf");
        let error = validate_folder_pointer_keys(invoice, &pointer).unwrap_err();
        assert!(
            error.to_string().contains("names no stripe_invoice_id"),
            "{error}"
        );
        // The same pointer outside invoices/ is nobody's invoice capture.
        assert!(
            validate_folder_pointer_keys(std::path::Path::new("exhibits/INV-1.pdf"), &pointer)
                .is_ok()
        );
    }
}

#[cfg(test)]
mod authority_capture_tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};

    fn authority(archived: Option<Uuid>) -> serde_json::Value {
        serde_json::json!({
            "id": Uuid::from_u128(7), "class": "case_law", "citation": "1 Example 2",
            "short_cite": null, "title": "Example v. Sample", "publisher": null,
            "issued_on": null, "canonical_url": "https://courts.example.test/roe",
            "checked_on": "2026-12-01", "archived_asset_id": archived,
            "inserted_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
        })
    }

    fn capture(root: &Path, class: &str) -> PathBuf {
        let capture = root.join("documents/cases/roe.html");
        std::fs::create_dir_all(capture.parent().unwrap()).unwrap();
        std::fs::write(&capture, b"<html>synthetic opinion</html>").unwrap();
        std::fs::write(
            authority_sidecar_path(&capture),
            format!(
                "class: {class}\ncitation: 1 Example 2\ntitle: Example v. Sample\n\
                 canonical_url: https://courts.example.test/roe\nchecked_on: '2026-12-01'\n"
            ),
        )
        .unwrap();
        capture
    }

    #[tokio::test]
    async fn a_case_capture_files_as_an_authority_and_versions_its_pointer() {
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([])).await;
        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .and(body_partial_json(serde_json::json!({
                "class": "case_law", "citation": "1 Example 2", "content_type": "text/html"
            })))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(authority(Some(Uuid::from_u128(9)))),
            )
            .mount(&server)
            .await;
        let fixture = tempfile::tempdir().unwrap();
        let capture = capture(fixture.path(), "case_law");
        let bytes = std::fs::read(&capture).unwrap();
        let first = sync_authority_capture(Some(&server.uri()), &capture, &bytes, None, "cases")
            .await
            .unwrap();
        assert_eq!(first.authority_id, Some(Uuid::from_u128(7)));
        assert_eq!(first.current_version.asset_id, Uuid::from_u128(9));
        assert_eq!(first.current_version.version, 1);
        assert!(first.kind.is_empty());
        assert_eq!(
            first.current_version.sha256,
            model::documents::sha256_hex(&bytes)
        );
        let second =
            sync_authority_capture(Some(&server.uri()), &capture, &bytes, Some(&first), "cases")
                .await
                .unwrap();
        assert_eq!(second.current_version.version, 2);
        assert_eq!(second.previous_version, Some(Uuid::from_u128(9)));

        let error = sync_authority_capture(Some(&server.uri()), &capture, &bytes, None, "rules")
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("belongs under documents/cases/"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_authority_without_an_archived_asset_is_refused() {
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([])).await;
        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .respond_with(ResponseTemplate::new(201).set_body_json(authority(None)))
            .mount(&server)
            .await;
        let fixture = tempfile::tempdir().unwrap();
        let capture = capture(fixture.path(), "case_law");
        let error = sync_authority_capture(Some(&server.uri()), &capture, b"x", None, "cases")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("archived no asset"), "{error}");
    }

    /// A refused archive names the capture, and an archive of no bytes makes
    /// no pointer.
    #[tokio::test]
    async fn a_capture_that_cannot_be_archived_writes_no_pointer() {
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([])).await;
        let fixture = tempfile::tempdir().unwrap();
        let capture = capture(fixture.path(), "case_law");
        let host = server.uri();
        let error = sync_authority_capture(Some(&host), &capture, b"x", None, "cases")
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("archive {} as an Authority", capture.display())
        );
        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(authority(Some(Uuid::from_u128(9)))),
            )
            .mount(&server)
            .await;
        let error = sync_authority_capture(Some(&host), &capture, b"", None, "cases")
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("invalid authority pointer"),
            "{error}"
        );
    }
}

#[cfg(test)]
mod path_safety_tests {
    use super::*;

    fn git_checkout() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(status.success());
        root
    }

    #[test]
    fn documents_are_created_only_where_git_ignores_them() {
        let canonical = git_checkout();
        ensure_documents_ignored(canonical.path()).unwrap();
        assert!(canonical.path().join(DOCUMENT_DIRECTORY).is_dir());
        assert!(canonical.path().join(".gitignore").is_file());
        let target = canonical.path().join("documents/notice.pdf");
        ensure_managed_copy_target(canonical.path(), &target).unwrap();

        let custom = git_checkout();
        std::fs::write(custom.path().join(".gitignore"), "/target/\n").unwrap();
        let error = ensure_documents_ignored(custom.path()).unwrap_err();
        assert!(
            error.to_string().contains("does not ignore documents/"),
            "{error}"
        );
        assert!(!custom.path().join(DOCUMENT_DIRECTORY).exists());
        std::fs::create_dir(custom.path().join(DOCUMENT_DIRECTORY)).unwrap();
        let error =
            ensure_managed_copy_target(custom.path(), &custom.path().join("documents/notice.pdf"))
                .unwrap_err();
        assert!(error.to_string().contains("Git does not ignore"), "{error}");
        let error = raw_document_is_git_ignored(custom.path(), Path::new("/elsewhere/notice.pdf"))
            .unwrap_err();
        assert!(error.to_string().contains("is outside"), "{error}");
    }

    #[test]
    fn document_paths_refuse_symlinks_files_as_folders_and_missing_leaves() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::create_dir_all(root.join("documents/folder")).unwrap();
        std::fs::write(root.join("documents/notice.pdf"), b"synthetic").unwrap();
        std::os::unix::fs::symlink(root.join("documents/folder"), root.join("documents/linked"))
            .unwrap();
        let refused = |path: &str, may_be_missing: bool, must_be_file: bool| {
            ensure_document_path_is_safe(root, &root.join(path), may_be_missing, must_be_file)
                .unwrap_err()
                .to_string()
        };
        assert!(refused("documents/linked/x.pdf", true, false).contains("symlink path"));
        assert!(refused("documents/notice.pdf/x.pdf", true, false).contains("not a directory"));
        assert!(refused("documents/folder", false, true).contains("not a regular file"));
        assert!(refused("documents/missing.pdf", false, true).contains("inspect"));
        assert!(refused("documents/gone/missing.pdf", true, false).contains("inspect"));
        ensure_document_path_is_safe(root, &root.join("documents/missing.pdf"), true, true)
            .unwrap();
        let error =
            ensure_document_path_is_safe(root, Path::new("/elsewhere"), true, false).unwrap_err();
        assert!(error.to_string().contains("is outside"), "{error}");

        let error = ensure_documents_tree_is_safe(&root.join("documents")).unwrap_err();
        assert!(
            error.to_string().contains("symlink in documents tree"),
            "{error}"
        );
        let error = ensure_documents_tree_is_safe(&root.join("documents/notice.pdf")).unwrap_err();
        assert!(error.to_string().contains("is not a directory"), "{error}");
        let error = ensure_documents_tree_is_safe(&root.join("documents/linked")).unwrap_err();
        assert!(
            error.to_string().contains("symlinked documents root"),
            "{error}"
        );
        ensure_documents_tree_is_safe(&root.join("absent")).unwrap();
    }

    #[test]
    fn a_source_blob_must_be_a_regular_file_when_present() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::create_dir_all(root.join("documents")).unwrap();
        let source = root.join("documents/notice.pdf");
        std::fs::write(&source, b"synthetic").unwrap();
        let (blob, exists) = pointer_path_for_source(root, &source).unwrap();
        assert_eq!(blob, pointer_path_for_slug(root, Path::new("notice.pdf")));
        assert!(!exists);
        let error = pointer_path_for_source(root, &root.join("elsewhere/notice.pdf")).unwrap_err();
        assert!(error.to_string().contains("outside documents/"), "{error}");
        std::fs::create_dir_all(&blob).unwrap();
        let error = pointer_path_for_source(root, &source).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
        std::fs::remove_dir(&blob).unwrap();
        std::os::unix::fs::symlink(&source, &blob).unwrap();
        assert!(pointer_path_for_source(root, &source).is_err());
    }

    /// A regular file standing where a folder belongs, or a name longer than
    /// the filesystem takes, is an error naming that path, never "absent".
    #[test]
    fn every_path_guard_names_a_path_it_cannot_inspect() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::create_dir_all(root.join("documents/folder")).unwrap();
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        std::fs::write(root.join("documents/notice.pdf"), b"synthetic").unwrap();
        std::fs::write(root.join("blobs/taken"), b"synthetic").unwrap();
        std::os::unix::fs::symlink(root.join("documents/folder"), root.join("documents/linked"))
            .unwrap();
        let long = "n".repeat(300);
        let below_file = root.join("documents/notice.pdf/x.pdf");

        let named = |error: anyhow::Error, needle: &str| {
            let text = format!("{error:#}");
            assert!(text.contains(needle), "{needle}: {text}");
        };
        let scope = |only: &str| DocumentScope::parse(root, Some(Path::new(only))).unwrap_err();
        named(scope("documents/linked/x.pdf"), "scope through symlink");
        named(scope("documents/notice.pdf/x.pdf"), "inspect");

        let pull = |relative: &str| ensure_pull_target_is_safe(root, &root.join(relative));
        named(pull("documents/folder").unwrap_err(), "not a regular file");
        named(pull(&format!("documents/{long}")).unwrap_err(), "inspect");
        named(pull(&format!("documents/{long}/x")).unwrap_err(), "inspect");
        named(
            ensure_documents_tree_is_safe(&below_file).unwrap_err(),
            "inspect",
        );
        named(
            pointer_path_for_source(root, &root.join("documents/taken/x.pdf")).unwrap_err(),
            "blobs/taken/x.pdf.yaml",
        );

        named(
            write_pointer_atomically(&below_file.join("x.yaml"), "x").unwrap_err(),
            "create",
        );
        named(
            write_pointer_atomically(&root.join("n".repeat(250)), "x").unwrap_err(),
            "write",
        );
        named(
            write_pointer_atomically(&root.join("documents"), "x").unwrap_err(),
            "publish",
        );
        named(
            prepare_pointer_parent(root, &below_file).unwrap_err(),
            "create",
        );
        named(
            restore_pointer_after_source_change(&root.join("blobs/gone.yaml"), None, false)
                .unwrap_err(),
            "remove",
        );
        named(
            remove_pull_target(&root.join("documents")).unwrap_err(),
            "remove",
        );
        named(remove_pull_target(&below_file).unwrap_err(), "inspect");

        let absent = root.join("absent");
        named(ensure_root_gitignore(&absent).unwrap_err(), "write");
        named(
            raw_document_is_git_ignored(&absent, &absent.join("documents/x.pdf")).unwrap_err(),
            "verify Git ignores documents/x.pdf",
        );
    }

    /// A pointer written over its own source is a source that changed: the
    /// earlier bytes come back, or the error says they could not.
    #[test]
    fn a_pointer_that_overwrites_its_source_is_taken_back() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        let path = root.join("blobs/note.pdf.yaml");
        std::fs::write(&path, b"source bytes").unwrap();
        let yaml = format!(
            "kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n",
            "a".repeat(64)
        );
        let pointer = model::document_pointers::DocumentPointer::from_yaml(&yaml).unwrap();
        let commit = |previous: Option<&str>| {
            commit_pointer_for_source(
                root,
                &path,
                &path,
                &pointer,
                b"source bytes",
                previous,
                true,
            )
            .unwrap_err()
            .to_string()
        };
        let error = commit(Some("source bytes"));
        assert!(error.contains("source changed during upload"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"source bytes");
        let error = commit(None);
        assert!(error.contains("restore pointer: previous"), "{error}");
    }

    #[test]
    fn paths_display_and_manifests_report_what_they_cannot_name() {
        use std::os::unix::ffi::OsStrExt as _;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let undecodable = Path::new(std::ffi::OsStr::from_bytes(b"memos/\xff.pdf"));
        assert!(slash_path(undecodable)
            .unwrap_err()
            .to_string()
            .contains("not valid UTF-8"));
        assert_eq!(
            display_relative(root, Path::new("/elsewhere/x.pdf")),
            "/elsewhere/x.pdf"
        );
        assert_eq!(
            pull_target(root, Path::new("blobs/mail/2026.01.02_note.eml.yaml")).unwrap(),
            root.join("mail/2026.01.02_note.eml")
        );
        for unnamed in [Path::new("a.txt"), undecodable] {
            let error = legacy_slug(unnamed).unwrap_err().to_string();
            assert!(error.ends_with("is not a pointer path"), "{error}");
        }
        std::fs::write(root.join("navigator.yaml"), "host: navigator.example.com\n").unwrap();
        assert!(read_manifest(root)
            .unwrap_err()
            .to_string()
            .contains("must name a Project"));
    }

    /// Filed sidecars are cleaned up only beside a copy that matches its
    /// Authority pointer; an edited copy keeps its sidecar, and a sidecar
    /// path that cannot be read is an error.
    #[test]
    fn a_sidecar_stays_beside_an_authority_copy_that_does_not_match() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let pointer = |authority: &str| {
            format!(
                "kind: ''\nvisibility: internal\n{authority}current_version:\n  version: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n",
                "a".repeat(64)
            )
        };
        let authority = "authority_id: 00000000-0000-0000-0000-000000000002\n";
        std::fs::create_dir_all(root.join("blobs/cases/nested")).unwrap();
        std::fs::create_dir_all(root.join("documents/cases")).unwrap();
        std::fs::write(root.join("blobs/cases/roe.html.yaml"), pointer(authority)).unwrap();
        std::fs::write(root.join("documents/cases/roe.html"), "edited").unwrap();
        let sidecar = root.join("documents/cases/roe.html.authority.yaml");
        std::fs::write(&sidecar, "class: case_law\n").unwrap();
        cleanup_filed_sidecars(root, &DocumentScope::all()).unwrap();
        assert!(sidecar.exists());
        let copies = authority_copies(root, &DocumentScope::all()).unwrap();
        assert_eq!(copies.len(), 1);
        assert!(copies[0].missing);

        let matching =
            pointer(authority).replace(&"a".repeat(64), &model::documents::sha256_hex(b"edited"));
        std::fs::write(root.join("blobs/cases/roe.html.yaml"), matching).unwrap();
        cleanup_filed_sidecars(root, &DocumentScope::all()).unwrap();
        assert!(!sidecar.exists());
        assert_eq!(
            std::fs::read(root.join("documents/cases/roe.html")).unwrap(),
            b"edited"
        );

        let broken = root.join("blobs/cases/broken.html.yaml");
        std::fs::write(&broken, "kind: [\n").unwrap();
        assert!(cleanup_filed_sidecars(root, &DocumentScope::all()).is_err());
        assert!(authority_copies(root, &DocumentScope::all()).is_err());
        std::fs::remove_file(&broken).unwrap();

        std::fs::write(
            root.join("blobs/cases/nested/doe.html.yaml"),
            pointer(authority),
        )
        .unwrap();
        std::fs::write(root.join("documents/cases/nested"), "a file").unwrap();
        let error = cleanup_filed_sidecars(root, &DocumentScope::all()).unwrap_err();
        assert!(
            format!("{error:#}").contains("nested/doe.html"),
            "{error:#}"
        );
    }
}
