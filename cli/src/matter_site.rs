//! The matter-work `site` verbs: a Project's documents, the attachments an
//! inbound email filed, and a notation's workflow on a live site. They live
//! in this library so the `navigator` binary carries them; `hudson` keeps a
//! deprecated alias for one release.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;

use crate::commands::{
    parse_asset_kind, parse_calendar_date, parse_document_visibility, parse_evidence_confidence,
    parse_matter_folder, parse_notarization, parse_signing_method, parse_transcript_quality,
    HostOpt, DOCUMENT_TRANSCRIBE_HELP, DOCUMENT_UPLOAD_KIND_HELP,
};
use crate::{document_read, projects, remote};

/// Execution metadata recorded by `site document upload`.
/// Signed onboarding through `DocuSign` requires its envelope UUID.
#[derive(clap::Args)]
pub struct ExecutionArgs {
    /// A YAML file with the expense amount, currency, payee, category, and source ID.
    #[arg(long, value_parser = read_receipt_metadata, requires = "file")]
    receipt: Option<model::documents::ReceiptMetadata>,
    /// How the executed document was signed: `wet_ink`, `docusign`, or `dropbox_sign`.
    /// Optional; given together with `--signed-on`.
    #[arg(long, value_parser = parse_signing_method, requires = "signed_on")]
    signing_method: Option<model::documents::SigningMethod>,
    /// The date it was signed, `YYYY-MM-DD`. Given together with
    /// `--signing-method`.
    #[arg(long, value_parser = parse_calendar_date, requires = "signing_method")]
    signed_on: Option<chrono::NaiveDate>,
    /// Completed `DocuSign` envelope UUID for a signed onboarding upload.
    #[arg(
        long,
        requires = "signing_method",
        required_if_eq_all([("kind", "onboarding"), ("signing_method", "docusign")])
    )]
    envelope_id: Option<uuid::Uuid>,
    /// One notarial acknowledgment, repeatable for a packet with several:
    /// `method=in_person|remote_online,acknowledged_on=YYYY-MM-DD,state=NV,county=Clark,commission_expires=YYYY-MM-DD`.
    /// Never the notary's name or commission number.
    #[arg(long, value_parser = parse_notarization)]
    notarization: Vec<model::documents::Notarization>,
    /// The exhibit metadata the matter's evidence index reads (LAW-185).
    #[command(flatten)]
    evidence: EvidenceArgs,
}

/// The exhibit metadata `site document upload` records for the evidence
/// index. Every flag is optional; the block is recorded only when at least
/// one is given.
#[derive(clap::Args)]
pub struct EvidenceArgs {
    /// The date the exhibit itself bears, `YYYY-MM-DD` — a letter's own
    /// date, a photograph's capture date — not the filing date.
    #[arg(long = "evidence-dated-at", value_parser = parse_calendar_date)]
    dated_at: Option<chrono::NaiveDate>,
    /// Where the exhibit came from, one line — a person, an agency, a URL.
    #[arg(long = "evidence-source")]
    source: Option<String>,
    /// How confidently the exhibit is tied to what it supports:
    /// `exact`, `inferred`, or `unknown`.
    #[arg(long = "evidence-confidence", value_parser = parse_evidence_confidence)]
    confidence: Option<model::documents::EvidenceConfidence>,
    /// A claim reference the exhibit bears on, repeatable — exactly the
    /// reference the reader should follow, `¶ 12` or
    /// `Count II — Conversion`, not prose.
    #[arg(long = "evidence-supports")]
    supports: Vec<String>,
}

impl EvidenceArgs {
    fn record(self) -> Option<model::documents::Evidence> {
        let any = self.dated_at.is_some()
            || self.source.is_some()
            || self.confidence.is_some()
            || !self.supports.is_empty();
        any.then_some(model::documents::Evidence {
            dated_at: self.dated_at,
            source: self.source,
            attachment: None,
            confidence: self.confidence,
            supports: self.supports,
        })
    }
}

pub(crate) fn read_receipt_metadata(
    path: &str,
) -> Result<model::documents::ReceiptMetadata, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read receipt metadata: {error}"))?;
    let receipt: model::documents::ReceiptMetadata =
        serde_yaml::from_slice(&bytes).map_err(|_| "invalid receipt metadata YAML".to_string())?;
    receipt
        .validate("receipt")
        .map_err(|error| error.to_string())?;
    Ok(receipt)
}

impl ExecutionArgs {
    fn record(self) -> remote::DocumentExecution {
        remote::DocumentExecution {
            folder: None,
            receipt: self.receipt,
            envelope_id: self.envelope_id,
            signing: self
                .signing_method
                .zip(self.signed_on)
                .map(|(method, signed_on)| model::documents::Signing { method, signed_on }),
            notarization: self.notarization,
            evidence: self.evidence.record(),
            ..Default::default()
        }
    }
}

#[derive(clap::Args, serde::Serialize)]
pub struct DropboxSignReview {
    /// Dropbox Sign document ID on the completed audit trail.
    #[arg(long)]
    request_id: String,
    /// The requesting Firm account email on the audit trail.
    #[arg(long)]
    account_email: String,
    /// The Project client's signer email on the audit trail.
    #[arg(long)]
    client_email: String,
    /// Completion date on the audit trail, YYYY-MM-DD.
    #[arg(long, value_parser = parse_calendar_date)]
    signed_on: chrono::NaiveDate,
    /// Record the lawyer's verification of the account, retainer and required signatures.
    /// With this flag omitted Navigator checks the import without recording verification.
    #[arg(long)]
    apply: bool,
}

/// A matter document is only ever reached through a Project on a site, so
/// every verb here is either a write against a named `--project` on a
/// `--host` brand deployment (`upload`), or a read that resolves both from
/// the checkout's own `navigator.yaml` — a pointer path below `blobs/` (the
/// committed `.yaml`), or the bytes below `documents/` it names, is enough for
/// a lawyer to name a file rather than an id or a host.
// The `upload` variant flattens every flag clap cannot box, so it is far
// larger than the read variants; the enum is built once per process run.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
pub enum DocumentAction {
    /// File a local document into a matter (`POST /app/api/projects/{id}/documents`).
    ///
    /// Writes the returned `blobs/<slug>.yaml` pointer when the file belongs
    /// to a checkout for this Project. `navigator project gate --check`
    /// reconciles the other pointers this login can see.
    /// Files larger than 25 MiB (100 MiB for transcripts) use the resumable
    /// upload lane.
    #[command(after_long_help = DOCUMENT_UPLOAD_KIND_HELP)]
    Upload {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing) to file into. Resolved against the
        /// matters this login can see.
        #[arg(long)]
        project: String,
        /// Path to the file to upload.
        #[arg(long, required_unless_present = "dir", conflicts_with = "dir")]
        file: Option<PathBuf>,
        /// Upload regular files in this directory, sorted by name, without recursing.
        #[arg(long, required_unless_present = "file", conflicts_with_all = ["file", "slug"])]
        dir: Option<PathBuf>,
        /// Required asset-lane kind. An invalid value prints the accepted enum.
        #[arg(long, value_parser = parse_asset_kind)]
        kind: String,
        /// `client` makes the document client-visible; default is `internal`.
        #[arg(long, value_parser = parse_document_visibility, default_value = "internal")]
        visibility: String,
        /// Optional description stored with the document.
        #[arg(long)]
        description: Option<String>,
        /// MIME type. Defaults to the one the file extension names.
        #[arg(long)]
        content_type: Option<String>,
        /// Stable document identity: a path relative to `documents/`, mirrored
        /// under `blobs/` where the pointer lands (`--slug memos/x.md` writes
        /// `blobs/memos/x.md.yaml`; a bare `x.md` writes it at the root).
        /// It must keep the source file's extension (`--slug motion.pdf` for
        /// `motion.pdf`). When omitted, a file in a folder below
        /// `documents/` defaults to its own path there, so the pointer
        /// mirrors the source; any other file defaults to its filename. A
        /// pointer already in `blobs/` for `--file` names the slug, and a
        /// different `--slug` is refused. A matter folder is not part of the
        /// slug: `documents/Discovery/set-one/rogs.pdf` is `set-one/rogs.pdf`.
        #[arg(long)]
        slug: Option<String>,
        /// The folder `navigator project sync` downloads the bytes into: a
        /// standard matter folder such as `Docket Filings` or `Work Product`,
        /// or any folder the Project lays out for itself. When omitted, the
        /// folder `--file` sits in, else the one `--kind` maps to.
        #[arg(long, value_parser = parse_matter_folder)]
        folder: Option<model::document_pointers::Folder>,
        /// Transcript quality marker. Only accepted when `--kind transcript`.
        #[arg(long, value_parser = parse_transcript_quality)]
        quality: Option<String>,
        /// Land the generated Pointer through the Project's protected review lane.
        #[arg(long, conflicts_with = "dir")]
        land: bool,
        #[command(flatten)]
        execution: ExecutionArgs,
    },
    /// Check whether a filing packet still names the reviewed Document revisions.
    FilingPacketCheck {
        #[command(flatten)]
        host: HostOpt,
        #[arg(long)]
        project: String,
        /// Local YAML manifest whose item order is the filing order.
        #[arg(long)]
        manifest: PathBuf,
    },
    /// Show the exact Document revisions selected for a matter handoff.
    ExportPreview {
        #[command(flatten)]
        host: HostOpt,
        #[arg(long)]
        project: String,
        /// Person UUID of the participating handoff recipient.
        #[arg(long)]
        recipient: uuid::Uuid,
    },
    /// Rewrite a PDF locally as rendered pages for review before service.
    Sanitize {
        /// Project code matching the current checkout.
        #[arg(long)]
        project: String,
        /// Source PDF to leave intact.
        #[arg(long)]
        file: PathBuf,
        /// New PDF path for the distribution copy.
        #[arg(long)]
        out: PathBuf,
        /// Approved current letterhead PDF for the Project Brand.
        #[arg(long)]
        letterhead: PathBuf,
        /// Private JSON with the exact PDF's `source_sha256` and an array of `regions`.
        ///
        /// Each region has a one-based `page` and `left`, `top`, `right` and `bottom` edges.
        /// Measure from the top-left corner of the displayed page crop. Use 0 for its origin
        /// and 10000 for its full width or height. Keep regions clear of first-page letterhead.
        #[arg(long, conflicts_with = "record")]
        regions: Option<PathBuf>,
        /// Record a separate internal Document after local checks pass.
        #[arg(long)]
        record: bool,
    },
    /// Create a timecoded, unverified recording transcript locally with Whisper.
    TranscribeMedia {
        /// Local audio or video recording.
        #[arg(long)]
        file: PathBuf,
        /// Already installed whisper.cpp model file.
        #[arg(long)]
        model: PathBuf,
        /// New Markdown path for the unverified transcript.
        #[arg(long)]
        out: PathBuf,
    },
    /// OCR a PDF revision locally or file a reviewed PDF or recording transcript.
    #[command(after_long_help = DOCUMENT_TRANSCRIBE_HELP)]
    Transcribe {
        /// Source document pointer under `blobs/`, or its bytes under `documents/`.
        pointer: PathBuf,
        /// File a UTF-8 transcript reviewed against this exact source revision.
        #[arg(long)]
        text_file: Option<PathBuf>,
    },
    /// Set `slug` on a live row that has none
    /// (`PATCH /app/api/projects/{id}/documents/{asset_id}`).
    ///
    /// Optionally sets `kind` in the same write. Refuses a row that already
    /// has a slug, and a slug that already names a revision chain. After it
    /// succeeds, `navigator project gate --check` can write the pointer.
    #[command(after_long_help = DOCUMENT_UPLOAD_KIND_HELP)]
    Slug {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of the slugless row.
        asset_id: uuid::Uuid,
        /// Document identity. Must carry the stored filename's extension.
        #[arg(long)]
        slug: String,
        /// Asset-lane kind. Omit to leave the stored kind unchanged; pass it
        /// whenever the stored kind is not an accepted one, because a slugged
        /// row's kind otherwise needs `navigator site document kind`.
        #[arg(long, value_parser = parse_asset_kind)]
        kind: Option<String>,
        /// Validate and print the result. The row is left unchanged.
        #[arg(long)]
        dry_run: bool,
    },
    /// Replace a legacy `kind` the asset lane rejects on a live row and its
    /// slug chain (`PATCH /app/api/projects/{id}/documents/{asset_id}`).
    ///
    /// Refuses a row whose kind is already accepted, so it never changes one
    /// valid classification into another. `sha256`, the storage key, and the
    /// slug stay unchanged. After it succeeds, `navigator project gate
    /// --check` can rewrite the pointer.
    #[command(after_long_help = DOCUMENT_UPLOAD_KIND_HELP)]
    Kind {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of the row whose kind the asset lane rejects.
        asset_id: uuid::Uuid,
        /// Asset-lane kind to write.
        #[arg(long, value_parser = parse_asset_kind)]
        kind: String,
        /// Validate and print the result. The row is left unchanged.
        #[arg(long)]
        dry_run: bool,
    },
    /// Change a document chain from one accepted kind to another
    /// (`POST /app/api/projects/{id}/documents/{asset_id}/reclassify`).
    ///
    /// The correction for a document filed under the wrong valid kind. Every
    /// revision of the slug chain moves together; `sha256`, the storage key,
    /// byte size, and the slug stay unchanged. Refuses a row whose kind is not
    /// accepted (use `navigator site document kind`) and a target equal to the
    /// current kind. After it succeeds, `navigator project gate --check` can
    /// rewrite the pointer.
    #[command(after_long_help = DOCUMENT_UPLOAD_KIND_HELP)]
    Reclassify {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of any revision in the chain to correct.
        asset_id: uuid::Uuid,
        /// Accepted asset-lane kind the chain moves to.
        #[arg(long, value_parser = parse_asset_kind)]
        kind: String,
        /// Validate and print the result. The row is left unchanged.
        #[arg(long)]
        dry_run: bool,
    },
    /// Verify a manually exported Dropbox Sign retainer against a filed Onboarding PDF.
    VerifyDropboxSign {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code.
        #[arg(long)]
        project: String,
        /// Asset ID of the current revision filed as Onboarding.
        asset_id: uuid::Uuid,
        /// Original signed PDF export, including its Dropbox Sign audit trail.
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        review: DropboxSignReview,
    },
    /// Change a filed document's visibility
    /// (`PATCH /app/api/projects/{id}/documents/{asset_id}`).
    ///
    /// Re-uploading the same bytes returns the existing revision unchanged, so
    /// this is the way to move a filed document between `internal` and
    /// `client`. No new revision is written; the slug, `sha256`, and storage
    /// key stay as they were. After it succeeds, `navigator project gate
    /// --check` rewrites the committed pointer's `visibility`.
    Visibility {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of the revision whose visibility changes.
        asset_id: uuid::Uuid,
        /// `client` shows the document to the client; `internal` hides it.
        #[arg(long, value_parser = parse_document_visibility)]
        visibility: String,
    },
    /// Move a document identity to another slug valid for its filename, such
    /// as `notes/a.pdf` to `filed/forms/a.pdf`
    /// (`PATCH /app/api/projects/{id}/documents/{asset_id}`).
    ///
    /// Refuses a target equal to the current slug and a target that already
    /// names a chain on this matter. The whole revision chain moves together;
    /// `sha256`, the storage key, and `kind` stay unchanged. After a real
    /// move, the Pointer and any downloaded copy follow the slug. The
    /// command lands the Pointer through the Project review lane.
    Reslug {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of any revision of the document identity to move.
        asset_id: uuid::Uuid,
        /// Target slug. Must carry the stored filename's extension and must
        /// not already name a chain on this matter.
        #[arg(long)]
        slug: String,
        /// Project checkout whose `blobs/` pointer and `documents/` copy follow the move.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Validate and print the result. The row and the checkout are left unchanged.
        #[arg(long)]
        dry_run: bool,
        /// Acknowledge that the Pointer move must be landed separately outside a checkout.
        #[arg(long)]
        no_checkout: bool,
    },
    /// Retire a mistaken document chain and land its Pointer removal
    /// (`POST /app/api/projects/{id}/documents/{asset_id}/delete`).
    ///
    /// This keeps the chain recoverable for 180 days. It requires an explicit
    /// `--yes-retire`. The checkout lands the Pointer removal through Project review.
    Retire {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of any revision of the mistaken document chain.
        asset_id: uuid::Uuid,
        /// Validate the target and report the chain without changing it.
        #[arg(long)]
        dry_run: bool,
        /// Confirm soft-deletion of the entire revision chain for 180 days.
        #[arg(long)]
        yes_retire: bool,
        /// Acknowledge that the Pointer removal must be landed separately outside a checkout.
        #[arg(long)]
        no_checkout: bool,
    },
    /// Slug or retire the live rows an inbound email thread filed without a
    /// slug, which `project gate --check` fails a Project on.
    ///
    /// Signature logos, inline images, and rows whose bytes another live row
    /// already holds are retired (soft-deleted, recoverable for 180 days);
    /// every other emailed row is slugged `mail/<asset id>/<YYYY.MM.DD>_<name>-0.<ext>`.
    /// Rows from other channels are listed and left alone. Run `--dry-run`
    /// first: it validates every slug against the server and writes nothing.
    Slugless {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Report the plan and validate each slug without changing anything.
        #[arg(long)]
        dry_run: bool,
        /// Confirm the slugs and soft-deletions the dry run reported.
        #[arg(long)]
        yes: bool,
    },
    /// Restore a soft-deleted document with its whole revision history
    /// (`POST /app/api/projects/{id}/documents/{asset_id}/restore`).
    ///
    /// Deleting a document's pointer and running `navigator project sync`
    /// soft-deletes it for 180 days; this undoes that within the window. Find
    /// the asset id with `navigator site document log <pointer>`. The next
    /// `project sync` writes the pointer again.
    Restore {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of any revision of the soft-deleted document.
        asset_id: uuid::Uuid,
    },
    /// Place or release a Legal Hold on a document
    /// (`POST /app/api/projects/{id}/documents/{asset_id}/hold`).
    ///
    /// A held document is never purged after its 180-day soft-deletion window.
    Hold {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id of any revision of the document.
        asset_id: uuid::Uuid,
        /// Release the hold instead of placing it.
        #[arg(long)]
        release: bool,
    },
    /// Restore a missing storage object from a same-hash sibling in the matter
    /// (`POST /app/api/projects/{id}/documents/{asset_id}/storage`).
    ///
    /// Admin only. Copies the sibling's bytes onto the content-addressed key,
    /// or re-points the row at that key, then the server verifies the sha256.
    /// No sibling changes nothing.
    Repair {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing). Resolved against the matters this login can see.
        #[arg(long)]
        project: String,
        /// Asset id whose storage object is missing.
        asset_id: uuid::Uuid,
        /// Report the repair. Storage and the row are left unchanged.
        #[arg(long)]
        dry_run: bool,
    },
    /// The revision chain, newest first, marking the operative row.
    Log {
        /// Pointer below `blobs/`, such as `blobs/pleadings/motion.pdf.yaml`,
        /// or its bytes below `documents/`. The retired `.yml` spelling is
        /// still read.
        pointer: PathBuf,
    },
    /// Fetch one revision to a local path, verified by `sha256` and size
    /// before success is reported. Refuses a destination inside `documents/`
    /// except the pointer's own sync-managed copy, which it refreshes with the
    /// pointer's current revision.
    Get {
        pointer: PathBuf,
        /// Revision number to fetch. Defaults to the operative revision under
        /// your lens.
        #[arg(long)]
        version: Option<usize>,
        /// Where to write the fetched bytes. Outside `documents/`, or the
        /// pointer's own copy (`documents/<name>` for `blobs/<name>.yaml`).
        #[arg(long)]
        out: PathBuf,
    },
    /// A text redline between two revision numbers. PDF and plain text only;
    /// any other type is reported unsupported rather than diffed as bytes.
    Diff {
        pointer: PathBuf,
        a: usize,
        b: usize,
    },
}

#[derive(Subcommand)]
pub enum SiteMailAction {
    /// File one inbound message's attachments into a matter, without the
    /// bytes ever touching this checkout.
    #[command(after_long_help = DOCUMENT_UPLOAD_KIND_HELP)]
    File {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code (human-facing) to file into.
        #[arg(long)]
        project: String,
        /// `email_conversation_message` row id naming the inbound hop.
        #[arg(long)]
        message: uuid::Uuid,
        /// Required asset-lane kind, applied to every attachment.
        #[arg(long, value_parser = parse_asset_kind)]
        kind: String,
        /// `client` makes every filed attachment client-visible; default `internal`.
        #[arg(long, value_parser = parse_document_visibility, default_value = "internal")]
        visibility: String,
        /// List what would be filed, with size and content type; write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum NotationAction {
    /// List bundled Drafts with their template codes, titles, and kinds.
    Catalog,
    /// Show a bundled Draft's questions, answer shapes, and signer roles.
    Inspect {
        /// Template code from `navigator site notation catalog`.
        template_code: String,
    },
    /// List the private notation inventory for one matter. The output includes
    /// the template code, workflow state, and respondent so an author can
    /// check for an existing instrument before opening another one.
    List {
        #[command(flatten)]
        host: HostOpt,
        /// Matter code whose notation inventory to inspect.
        #[arg(long)]
        project: String,
        /// Emit the raw JSON inventory.
        #[arg(long)]
        json: bool,
    },
    /// Create a questionnaire-driven notation on an existing matter and
    /// leave its questionnaire ready or fill it from an answers file.
    ///
    /// Every notation hangs on an already-existing Project, so `--project`
    /// (the matter code) is required — open the matter first with
    /// `navigator project create`. The template is read from that
    /// Project's git repo when authored there, else from the bundled firm
    /// catalog; the notation opens pinned to it
    /// (`POST /app/api/projects/<id>/notations`).
    #[command(after_help = "Find bundled Draft codes with navigator site notation catalog.")]
    Create {
        /// Template code, e.g. `onboarding__letter`,
        /// `offboarding__letter`, or `nv__llc_formation`.
        template_code: String,
        #[command(flatten)]
        host: HostOpt,
        /// Existing Project client to bind the Notation to. Signer identities
        /// may be collected separately by the template.
        #[arg(long)]
        client_email: String,
        /// Matter **code** (human-facing, from `project create`) to open the
        /// notation inside. Resolved to the Project id against the matters
        /// you can see. Required — the matter must already exist.
        #[arg(long)]
        project: String,
        /// A saved answers file (as `site notation answers --save-answers`
        /// writes) to prefill the new notation from: every question the
        /// template asks is answered from the file's `state: value` map, so
        /// the notation's interpolated fields match the notation the file
        /// was saved from. A question the file does not answer fails the
        /// create — prefill is whole, never partial.
        #[arg(long = "answers-from", alias = "answers-file")]
        answers_from: Option<PathBuf>,
    },
    /// Register an envelope sent from the Firm's `DocuSign` account.
    AdoptEnvelope {
        #[command(flatten)]
        host: HostOpt,
        #[arg(long)]
        project: String,
        /// Published Draft path in this Project checkout.
        #[arg(long)]
        draft: String,
        #[arg(long)]
        envelope: uuid::Uuid,
    },
    /// Retire an unrendered intake draft, keeping its identity and history.
    Retire {
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Supersede a rendered Notation with no envelope out, so `project onboard`
    /// or `site notation create` opens a new one from the published Draft.
    Supersede {
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Resume filling a Notation's questionnaire from a saved answers file.
    #[command(after_long_help = crate::answers_file::ANSWERS_FILE_HELP)]
    Fill {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
        /// Saved answers file to apply. See the answers-file shape below.
        #[arg(long)]
        answers_from: PathBuf,
    },
    /// Print a notation's workflow state + signature request id
    /// (`GET …/review?format=json`).
    Status {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
        /// Emit the raw JSON status body.
        #[arg(long)]
        json: bool,
    },
    /// Read Notation Answers and their provenance on a Project.
    #[command(after_long_help = crate::answers_file::ANSWERS_FILE_HELP)]
    Answers {
        /// Read the filed-answer transcript for this Notation UUID.
        #[arg(required_unless_present = "project", conflicts_with = "project")]
        notation_id: Option<uuid::Uuid>,
        /// Show the Project's Notation Answers together.
        #[arg(long)]
        project: Option<String>,
        /// Narrow the Project table to one Notation UUID.
        #[arg(long, requires = "project")]
        notation: Option<uuid::Uuid>,
        #[command(flatten)]
        host: HostOpt,
        /// Emit the raw JSON answers.
        #[arg(long)]
        json: bool,
        /// Save the filed answers to this path as YAML for a later prefill.
        #[arg(long, requires = "notation_id")]
        save_answers: Option<PathBuf>,
    },
    /// Render + park a notation's document for review (`POST
    /// …/approve-send`) — fills the bound packet (a formation's official
    /// Secretary-of-State form, or a retainer PDF). Idempotent once
    /// rendered. Approve sends no signing link, even with `emailed`
    /// delivery: `notation envelope send` sends it.
    Approve {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Send a notation parked at `lawyer_review` back for changes: flag the
    /// wrong answers so they get re-collected, then return to review
    /// (`POST …/request-changes`). A rejected review re-collects the wrong
    /// answers instead of dead-ending; declining the matter is separate.
    RequestChanges {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
        /// A question code to flag for re-collection, e.g. `person__client`.
        /// Repeatable — one per answer to re-collect.
        #[arg(long = "question")]
        questions: Vec<String>,
        /// An optional note to the re-collector — what to fix.
        #[arg(long)]
        note: Option<String>,
    },
    /// Re-collect the flagged answers on a notation parked at
    /// `reask__client` (lawyer on the client's behalf) and resubmit for
    /// review (`POST …/reask`). Only the flagged answers are re-collected;
    /// every other answer stays as it was — answers and questions are
    /// decoupled, so a correction never re-walks the questionnaire.
    Update {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
        /// A corrected answer as `code=value`, e.g.
        /// `person__client=Libra Jones`. Repeatable; each code must have
        /// been flagged by the review.
        #[arg(long = "answer")]
        answers: Vec<String>,
    },
    /// Download a notation's rendered document (the filled packet) to a
    /// local file (`GET …/documents/document`).
    Document {
        /// Notation UUID.
        notation_id: uuid::Uuid,
        /// Path to write the PDF to.
        #[arg(long)]
        out: PathBuf,
        #[command(flatten)]
        host: HostOpt,
    },
}

fn bundled_drafts(code: Option<&str>) -> ExitCode {
    match describe_bundled_drafts(code) {
        Ok(description) => {
            print!("{description}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn describe_bundled_drafts(requested: Option<&str>) -> anyhow::Result<String> {
    use std::fmt::Write as _;

    let mut drafts: Vec<_> = rules::template_catalog::SEEDED_TEMPLATES
        .iter()
        .filter_map(|template| {
            let code = Path::new(template.label).file_stem()?.to_str()?;
            requested
                .is_none_or(|requested| code == requested)
                .then_some((code, template.markdown))
        })
        .collect();
    anyhow::ensure!(
        !drafts.is_empty(),
        "unknown bundled Draft; see navigator site notation catalog"
    );
    drafts.sort_unstable_by_key(|(code, _)| *code);
    let mut output = String::new();
    for (code, markdown) in drafts {
        let frontmatter = rules::frontmatter::extract(markdown)
            .expect("invariant: every bundled Draft carries frontmatter");
        let title = rules::frontmatter::field(frontmatter, "title").unwrap_or_default();
        let kind = rules::frontmatter::field(frontmatter, "kind").unwrap_or_default();
        writeln!(output, "{code}  {title}  {kind}")?;
        if requested.is_some() {
            describe_bundled_questions(&mut output, frontmatter)?;
            let signers = rules::f107::signer_set(markdown).map_err(anyhow::Error::msg)?;
            writeln!(output, "Signer roles: {}", signers.joined())?;
        }
    }
    Ok(output)
}

fn describe_bundled_questions(output: &mut String, frontmatter: &str) -> anyhow::Result<()> {
    use model::question_registry::{Cardinality, QuestionType};
    use std::fmt::Write as _;

    let document: serde_yaml::Value =
        rules::questionnaire::deserialize_frontmatter(frontmatter).map_err(anyhow::Error::msg)?;
    let Some(states) = document["questionnaire"].as_mapping() else {
        return Ok(());
    };
    writeln!(output, "Questions:")?;
    for state in states.keys().filter_map(serde_yaml::Value::as_str) {
        let Some(kind) = QuestionType::from_state_name(state) else {
            continue;
        };
        write!(output, "  {state}  {}", kind.as_str())?;
        if !kind.row_parts().is_empty() {
            let parts = kind.row_parts().join(", ");
            write!(output, " (list of rows with {parts})")?;
        } else if kind.cardinality() == Cardinality::Aggregate {
            write!(output, " (list)")?;
        } else if kind == QuestionType::Person {
            write!(output, " (Person id, email, or map with name and email)")?;
        }
        let role = state.split_once("__").map_or(state, |(_, role)| role);
        if let Some(prompt) = document["prompts"][state]
            .as_str()
            .or_else(|| document["prompts"][role].as_str())
        {
            write!(output, "  {prompt}")?;
        }
        writeln!(output)?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub async fn run_notation(action: NotationAction) -> ExitCode {
    match action {
        NotationAction::Catalog => bundled_drafts(None),
        NotationAction::Inspect { template_code } => bundled_drafts(Some(&template_code)),
        NotationAction::List {
            host,
            project,
            json,
        } => remote::notation_list(host.host.as_deref(), &project, json).await,
        NotationAction::Create {
            template_code,
            host,
            client_email,
            project,
            answers_from,
        } => match template_code.as_str() {
            "onboarding" | "onboarding__letter" => {
                projects::lifecycle::onboard(
                    host.host.as_deref(),
                    Path::new("."),
                    answers_from.as_deref(),
                    None,
                )
                .await
            }
            "offboarding" | "offboarding__letter" => {
                if answers_from.is_some() {
                    eprintln!("navigator site notation create: offboarding takes no answers file");
                    return ExitCode::FAILURE;
                }
                projects::lifecycle::offboard(
                    host.host.as_deref(),
                    Path::new("."),
                    None,
                    &projects::lifecycle::Disengagement::default(),
                    &projects::lifecycle::OffboardOptions::default(),
                )
                .await
            }
            _ => {
                remote::notation_create_on_project(
                    host.host.as_deref(),
                    &template_code,
                    &client_email,
                    &project,
                    answers_from.as_deref(),
                )
                .await
            }
        },
        NotationAction::AdoptEnvelope {
            host,
            project,
            draft,
            envelope,
        } => {
            remote::notation_adopt_envelope(host.host.as_deref(), &project, &draft, envelope).await
        }
        NotationAction::Retire { notation_id, host } => {
            remote::notation_retire(host.host.as_deref(), notation_id).await
        }
        NotationAction::Supersede { notation_id, host } => {
            remote::notation_supersede(host.host.as_deref(), notation_id).await
        }
        NotationAction::Fill {
            notation_id,
            host,
            answers_from,
        } => remote::notation_fill(host.host.as_deref(), notation_id, &answers_from).await,
        NotationAction::Status {
            notation_id,
            host,
            json,
        } => remote::notation_status(host.host.as_deref(), notation_id, json).await,
        NotationAction::Answers {
            notation_id,
            project,
            notation,
            host,
            json,
            save_answers,
        } => match (project, notation_id) {
            (Some(project), _) => {
                remote::project_notation_answers(host.host.as_deref(), &project, notation, json)
                    .await
            }
            (None, Some(notation_id)) => {
                remote::notation_answers(
                    host.host.as_deref(),
                    notation_id,
                    json,
                    save_answers.as_deref(),
                )
                .await
            }
            (None, None) => ExitCode::from(2),
        },
        NotationAction::Approve { notation_id, host } => {
            remote::notation_approve(host.host.as_deref(), notation_id).await
        }
        NotationAction::RequestChanges {
            notation_id,
            host,
            questions,
            note,
        } => {
            remote::notation_request_changes(
                host.host.as_deref(),
                notation_id,
                &questions,
                note.as_deref(),
            )
            .await
        }
        NotationAction::Update {
            notation_id,
            host,
            answers,
        } => remote::notation_update(host.host.as_deref(), notation_id, &answers).await,
        NotationAction::Document {
            notation_id,
            out,
            host,
        } => remote::notation_document(host.host.as_deref(), notation_id, &out).await,
    }
}

#[allow(clippy::too_many_lines)] // one flat dispatch match; splitting it hurts readability
pub async fn run_document(action: DocumentAction) -> ExitCode {
    match action {
        DocumentAction::Upload {
            host,
            project,
            file,
            dir,
            kind,
            visibility,
            description,
            content_type,
            slug,
            folder,
            quality,
            execution,
            land,
        } => {
            if let Some(dir) = dir {
                return remote::document_upload_directory(
                    host.host.as_deref(),
                    &project,
                    &dir,
                    &kind,
                    Some(&visibility),
                    description.as_deref(),
                    content_type.as_deref(),
                    quality.as_deref(),
                    &execution.record(),
                    folder,
                )
                .await;
            }
            let Some(file) = file else {
                return ExitCode::from(2);
            };
            remote::document_upload_landing(
                host.host.as_deref(),
                &project,
                &file,
                &kind,
                Some(&visibility),
                description.as_deref(),
                content_type.as_deref(),
                slug.as_deref(),
                quality.as_deref(),
                &execution.record(),
                folder,
                land,
            )
            .await
        }
        DocumentAction::FilingPacketCheck {
            host,
            project,
            manifest,
        } => {
            crate::document_packets::check_filing_packet(host.host.as_deref(), &project, &manifest)
                .await
        }
        DocumentAction::ExportPreview {
            host,
            project,
            recipient,
        } => {
            crate::document_packets::export_preview(host.host.as_deref(), &project, recipient).await
        }
        DocumentAction::Sanitize {
            project,
            file,
            out,
            letterhead,
            regions,
            record,
        } => crate::document_sanitize::run(project, file, out, letterhead, regions, record).await,
        DocumentAction::TranscribeMedia { file, model, out } => {
            crate::media_transcribe::run(file, model, out).await
        }
        DocumentAction::Transcribe { pointer, text_file } => {
            remote::document_transcribe(&pointer, text_file.as_deref()).await
        }
        DocumentAction::Slug {
            host,
            project,
            asset_id,
            slug,
            kind,
            dry_run,
        } => {
            remote::document_slug(
                host.host.as_deref(),
                &project,
                asset_id,
                &slug,
                kind.as_deref(),
                dry_run,
            )
            .await
        }
        DocumentAction::Kind {
            host,
            project,
            asset_id,
            kind,
            dry_run,
        } => remote::document_kind(host.host.as_deref(), &project, asset_id, &kind, dry_run).await,
        DocumentAction::Reclassify {
            host,
            project,
            asset_id,
            kind,
            dry_run,
        } => {
            remote::document_reclassify(host.host.as_deref(), &project, asset_id, &kind, dry_run)
                .await
        }
        DocumentAction::VerifyDropboxSign {
            host,
            project,
            asset_id,
            file,
            review,
        } => {
            remote::document_verify_dropbox_sign(
                host.host.as_deref(),
                &project,
                asset_id,
                &file,
                &review,
            )
            .await
        }
        DocumentAction::Visibility {
            host,
            project,
            asset_id,
            visibility,
        } => {
            remote::document_visibility(host.host.as_deref(), &project, asset_id, &visibility).await
        }
        DocumentAction::Reslug {
            host,
            project,
            asset_id,
            slug,
            dir,
            dry_run,
            no_checkout,
        } => {
            remote::document_reslug(
                host.host.as_deref(),
                &project,
                asset_id,
                &slug,
                &dir,
                dry_run,
                no_checkout,
            )
            .await
        }
        DocumentAction::Retire {
            host,
            project,
            asset_id,
            dry_run,
            yes_retire,
            no_checkout,
        } => {
            remote::document_retire(
                host.host.as_deref(),
                &project,
                asset_id,
                dry_run,
                yes_retire,
                no_checkout,
            )
            .await
        }
        DocumentAction::Slugless {
            host,
            project,
            dry_run,
            yes,
        } => remote::document_slugless(host.host.as_deref(), &project, dry_run, yes).await,
        DocumentAction::Restore {
            host,
            project,
            asset_id,
        } => remote::document_restore(host.host.as_deref(), &project, asset_id).await,
        DocumentAction::Hold {
            host,
            project,
            asset_id,
            release,
        } => remote::document_hold(host.host.as_deref(), &project, asset_id, !release).await,
        DocumentAction::Repair {
            host,
            project,
            asset_id,
            dry_run,
        } => remote::document_repair(host.host.as_deref(), &project, asset_id, dry_run).await,
        DocumentAction::Log { pointer } => document_read::log(&pointer).await,
        DocumentAction::Get {
            pointer,
            version,
            out,
        } => document_read::get(&pointer, version, &out).await,
        DocumentAction::Diff { pointer, a, b } => document_read::diff(&pointer, a, b).await,
    }
}

/// File one inbound message's attachments (`site mail file`).
pub async fn run_mail(action: SiteMailAction) -> ExitCode {
    match action {
        SiteMailAction::File {
            host,
            project,
            message,
            kind,
            visibility,
            dry_run,
        } => {
            remote::mail_file(
                Path::new("."),
                host.host.as_deref(),
                &project,
                message,
                &kind,
                &visibility,
                dry_run,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use super::*;
    use crate::commands::HostOpt;

    fn evidence(source: Option<&str>) -> EvidenceArgs {
        EvidenceArgs {
            dated_at: source.map(|_| chrono::NaiveDate::from_ymd_opt(2026, 3, 4).unwrap()),
            source: source.map(str::to_owned),
            confidence: source.map(|_| model::documents::EvidenceConfidence::Exact),
            supports: source.map(|_| vec!["¶ 12".into()]).unwrap_or_default(),
        }
    }

    fn execution(
        receipt: Option<model::documents::ReceiptMetadata>,
        signed: bool,
    ) -> ExecutionArgs {
        ExecutionArgs {
            receipt,
            signing_method: signed.then_some(model::documents::SigningMethod::WetInk),
            signed_on: signed.then_some(chrono::NaiveDate::from_ymd_opt(2026, 3, 4).unwrap()),
            envelope_id: None,
            notarization: Vec::new(),
            evidence: evidence(None),
        }
    }

    #[test]
    fn receipt_and_exhibit_metadata_are_recorded_only_when_they_parse() {
        let missing = read_receipt_metadata("/tmp/navigator-no-such-receipt.yaml").unwrap_err();
        assert!(missing.contains("read receipt metadata"), "{missing}");
        let dir = tempfile::tempdir().unwrap();
        let invalid = dir.path().join("receipt.yaml");
        std::fs::write(&invalid, ":").unwrap();
        assert_eq!(
            read_receipt_metadata(invalid.to_str().unwrap()).unwrap_err(),
            "invalid receipt metadata YAML"
        );
        let unpaid = dir.path().join("unpaid.yaml");
        std::fs::write(
            &unpaid,
            "amount_cents: 0\ncurrency: USD\npayee: Clerk\ncategory: court_filing_fee\ntransaction_id: txn-1\n",
        )
        .unwrap();
        let unpaid = read_receipt_metadata(unpaid.to_str().unwrap()).unwrap_err();
        assert!(
            unpaid.contains("positive amount and a three-letter uppercase currency"),
            "{unpaid}"
        );
        let valid = dir.path().join("valid.yaml");
        std::fs::write(
            &valid,
            "amount_cents: 2500\ncurrency: USD\npayee: Clerk\ncategory: court_filing_fee\ntransaction_id: txn-1\n",
        )
        .unwrap();
        let receipt = read_receipt_metadata(valid.to_str().unwrap()).unwrap();
        assert_eq!(receipt.amount_cents, 2500);
        assert_eq!(receipt.payee, "Clerk");

        assert!(evidence(None).record().is_none());
        let recorded = evidence(Some("the client")).record().unwrap();
        assert_eq!(recorded.source.as_deref(), Some("the client"));
        assert_eq!(recorded.supports, vec!["¶ 12".to_owned()]);
        assert_eq!(
            recorded.confidence,
            Some(model::documents::EvidenceConfidence::Exact)
        );

        let unsigned = execution(None, false).record();
        assert!(unsigned.receipt.is_none());
        assert!(unsigned.signing.is_none());
        assert!(unsigned.evidence.is_none());
        let signed = execution(Some(receipt), true).record();
        assert_eq!(
            signed.receipt.unwrap().transaction_id.as_deref(),
            Some("txn-1")
        );
        assert_eq!(
            signed.signing.unwrap().method,
            model::documents::SigningMethod::WetInk
        );
    }

    #[tokio::test]
    async fn offboarding_refuses_an_answers_file_before_opening_a_notation() {
        for template in ["offboarding", "offboarding__letter"] {
            let code = run_notation(NotationAction::Create {
                template_code: template.into(),
                host: HostOpt { host: None },
                client_email: "client@example.test".into(),
                project: "sample-matter".into(),
                answers_from: Some(PathBuf::from("answers.json")),
            })
            .await;
            assert_eq!(code, ExitCode::FAILURE, "{template}");
        }
    }

    #[tokio::test]
    async fn an_upload_without_a_file_or_directory_stops() {
        let code = run_document(DocumentAction::Upload {
            land: false,
            host: HostOpt { host: None },
            project: "sample-matter".into(),
            file: None,
            dir: None,
            kind: "memo".into(),
            visibility: "internal".into(),
            description: None,
            content_type: None,
            slug: None,
            folder: None,
            quality: None,
            execution: execution(None, false),
        })
        .await;
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn answers_help_prints_the_full_single_choice_shape() {
        let mut command = crate::concise_help(crate::navigator_command());
        let help = command
            .find_subcommand_mut("site")
            .and_then(|site| site.find_subcommand_mut("notation"))
            .and_then(|notation| notation.find_subcommand_mut("answers"))
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(
            help.contains("custom_single_choice__governing_law: nevada"),
            "{help}"
        );
        assert!(
            !help.contains("as a `state."),
            "the answers-file shape is cut off: {help}"
        );
        let fill = command
            .find_subcommand_mut("site")
            .and_then(|site| site.find_subcommand_mut("notation"))
            .and_then(|notation| notation.find_subcommand_mut("fill"))
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(
            fill.contains("custom_single_choice__governing_law: nevada"),
            "{fill}"
        );
    }

    #[test]
    fn the_bundled_catalog_lists_every_draft_and_inspect_describes_one() {
        let catalog = describe_bundled_drafts(None).unwrap();
        let first = catalog.lines().next().unwrap();
        let code = first.split_whitespace().next().unwrap();
        assert!(catalog.lines().count() > 1, "{catalog}");
        let inspected = describe_bundled_drafts(Some(code)).unwrap();
        assert!(inspected.starts_with(first), "{inspected}");
        assert!(inspected.contains("Signer roles:"), "{inspected}");
        assert!(describe_bundled_drafts(Some("no_such_draft"))
            .unwrap_err()
            .to_string()
            .contains("unknown bundled Draft"));
        assert_eq!(bundled_drafts(Some("no_such_draft")), ExitCode::FAILURE);
        assert_eq!(bundled_drafts(Some(code)), ExitCode::SUCCESS);
    }

    #[test]
    fn inspected_questions_name_their_shape_and_prompt() {
        let mut output = String::new();
        describe_bundled_questions(
            &mut output,
            "questionnaire:\n  person__client: {}\n  not_a_state: {}\nprompts:\n  client: Who is the client?\n",
        )
        .unwrap();
        assert!(output.starts_with("Questions:\n"), "{output}");
        assert!(output.contains("person__client"), "{output}");
        assert!(
            output.contains("(Person id, email, or map with name and email)"),
            "{output}"
        );
        assert!(output.contains("Who is the client?"), "{output}");
        assert!(!output.contains("not_a_state"), "{output}");
        let mut lists = String::new();
        describe_bundled_questions(
            &mut lists,
            "questionnaire:\n  entities__parties: {}\n  people__witnesses: {}\n",
        )
        .unwrap();
        assert!(lists.contains(" (list)\n"), "{lists}");
        assert!(lists.contains(" (list of rows with "), "{lists}");
        let mut none = String::new();
        describe_bundled_questions(&mut none, "title: x\n").unwrap();
        assert!(none.is_empty());
    }

    /// Every site verb reaches the deployment it names and reports the
    /// refusal as a failure exit rather than a success.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one table of verbs; splitting it scatters the cases
    async fn site_verbs_report_a_refusing_deployment_as_failure() {
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(
                ResponseTemplate::new(404).set_body_json(serde_json::json!({"error":"not found"})),
            )
            .mount(&server)
            .await;
        let base = server.uri();
        let _login = crate::projects::test_login::signed_in(&base).await;
        let dir = tempfile::tempdir().unwrap();
        let host = || HostOpt {
            host: Some(base.clone()),
        };
        let id = uuid::Uuid::nil();
        let project = || "sample-matter".to_string();
        let missing = dir.path().join("missing.yaml");

        for action in [
            NotationAction::List {
                host: host(),
                project: project(),
                json: true,
            },
            NotationAction::Create {
                template_code: "nv__llc_formation".into(),
                host: host(),
                client_email: "client@example.com".into(),
                project: project(),
                answers_from: None,
            },
            NotationAction::Create {
                template_code: "onboarding".into(),
                host: host(),
                client_email: "client@example.com".into(),
                project: project(),
                answers_from: None,
            },
            NotationAction::Create {
                template_code: "offboarding".into(),
                host: host(),
                client_email: "client@example.com".into(),
                project: project(),
                answers_from: None,
            },
            NotationAction::Inspect {
                template_code: "no_such_draft".into(),
            },
            NotationAction::AdoptEnvelope {
                host: host(),
                project: project(),
                draft: "x".into(),
                envelope: id,
            },
            NotationAction::Retire {
                notation_id: id,
                host: host(),
            },
            NotationAction::Supersede {
                notation_id: id,
                host: host(),
            },
            NotationAction::Fill {
                notation_id: id,
                host: host(),
                answers_from: missing.clone(),
            },
            NotationAction::Status {
                notation_id: id,
                host: host(),
                json: false,
            },
            NotationAction::Answers {
                notation_id: Some(id),
                project: None,
                notation: None,
                host: host(),
                json: true,
                save_answers: None,
            },
            NotationAction::Answers {
                notation_id: None,
                project: Some(project()),
                notation: None,
                host: host(),
                json: true,
                save_answers: None,
            },
            NotationAction::Answers {
                notation_id: None,
                project: None,
                notation: None,
                host: host(),
                json: true,
                save_answers: None,
            },
            NotationAction::Approve {
                notation_id: id,
                host: host(),
            },
            NotationAction::RequestChanges {
                notation_id: id,
                host: host(),
                questions: vec!["person__client".into()],
                note: Some("Please confirm.".into()),
            },
            NotationAction::Update {
                notation_id: id,
                host: host(),
                answers: vec!["a=b".into()],
            },
            NotationAction::Document {
                notation_id: id,
                out: dir.path().join("out.pdf"),
                host: host(),
            },
        ] {
            assert_ne!(run_notation(action).await, ExitCode::SUCCESS);
        }
        assert_eq!(
            run_notation(NotationAction::Catalog).await,
            ExitCode::SUCCESS
        );

        for action in [
            DocumentAction::Upload {
                land: false,
                host: host(),
                project: project(),
                file: None,
                dir: Some(dir.path().join("missing-dir")),
                kind: "memo".into(),
                visibility: "internal".into(),
                description: None,
                content_type: None,
                slug: None,
                folder: None,
                quality: None,
                execution: execution(None, false),
            },
            DocumentAction::Upload {
                land: false,
                host: host(),
                project: project(),
                file: Some(dir.path().join("missing.pdf")),
                dir: None,
                kind: "memo".into(),
                visibility: "internal".into(),
                description: None,
                content_type: None,
                slug: None,
                folder: None,
                quality: None,
                execution: execution(None, false),
            },
            DocumentAction::FilingPacketCheck {
                host: host(),
                project: project(),
                manifest: missing.clone(),
            },
            DocumentAction::ExportPreview {
                host: host(),
                project: project(),
                recipient: id,
            },
            DocumentAction::Sanitize {
                project: project(),
                file: missing.clone(),
                out: missing.clone(),
                letterhead: missing.clone(),
                regions: None,
                record: false,
            },
            DocumentAction::TranscribeMedia {
                file: missing.clone(),
                model: missing.clone(),
                out: missing.clone(),
            },
            DocumentAction::Transcribe {
                pointer: missing.clone(),
                text_file: None,
            },
            DocumentAction::Slug {
                host: host(),
                project: project(),
                asset_id: id,
                slug: "letter".into(),
                kind: None,
                dry_run: true,
            },
            DocumentAction::Kind {
                host: host(),
                project: project(),
                asset_id: id,
                kind: "memo".into(),
                dry_run: true,
            },
            DocumentAction::Reclassify {
                host: host(),
                project: project(),
                asset_id: id,
                kind: "memo".into(),
                dry_run: true,
            },
            DocumentAction::VerifyDropboxSign {
                host: host(),
                project: project(),
                asset_id: id,
                file: missing.clone(),
                review: DropboxSignReview {
                    request_id: "req".into(),
                    account_email: "firm@example.com".into(),
                    client_email: "client@example.com".into(),
                    signed_on: chrono::NaiveDate::from_ymd_opt(2026, 3, 4).unwrap(),
                    apply: false,
                },
            },
            DocumentAction::Visibility {
                host: host(),
                project: project(),
                asset_id: id,
                visibility: "internal".into(),
            },
            DocumentAction::Reslug {
                host: host(),
                project: project(),
                asset_id: id,
                slug: "letter".into(),
                dir: dir.path().to_path_buf(),
                dry_run: true,
                no_checkout: false,
            },
            DocumentAction::Retire {
                host: host(),
                project: project(),
                asset_id: id,
                dry_run: true,
                yes_retire: false,
                no_checkout: false,
            },
            DocumentAction::Slugless {
                host: host(),
                project: project(),
                dry_run: true,
                yes: false,
            },
            DocumentAction::Restore {
                host: host(),
                project: project(),
                asset_id: id,
            },
            DocumentAction::Hold {
                host: host(),
                project: project(),
                asset_id: id,
                release: false,
            },
            DocumentAction::Repair {
                host: host(),
                project: project(),
                asset_id: id,
                dry_run: true,
            },
            DocumentAction::Log {
                pointer: missing.clone(),
            },
            DocumentAction::Get {
                pointer: missing.clone(),
                version: None,
                out: dir.path().join("got.pdf"),
            },
            DocumentAction::Diff {
                pointer: missing.clone(),
                a: 1,
                b: 2,
            },
        ] {
            assert_ne!(run_document(action).await, ExitCode::SUCCESS);
        }

        assert_ne!(
            run_mail(SiteMailAction::File {
                host: host(),
                project: project(),
                message: id,
                kind: "memo".into(),
                visibility: "internal".into(),
                dry_run: true,
            })
            .await,
            ExitCode::SUCCESS
        );
    }
}
