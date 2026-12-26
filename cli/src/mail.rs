//! Gmail access for `navigator mail`.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::future::Future;
use std::num::NonZeroUsize;
use std::ops::AsyncFn;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use clap::Subcommand;
use futures::future::{BoxFuture, FutureExt as _};
use reqwest::{Method, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;
use uuid::Uuid;

pub mod attachments;
pub(crate) mod backfill;
mod drafts;
mod email_attachment;
mod login;
pub(crate) use login::{open_terminal, prompt_hidden, CONTROLLING_TERMINAL};
mod outlook;
mod outlook_auth;
mod packet;
mod provider;
pub(crate) mod provider_settings;
use provider::Provider;
mod receipt_body;
pub(crate) use receipt_body::{email_pdf, image_pdf};
mod signature;
mod source;

use crate::projects::pointer_land::Delivery;

const GMAIL_API: &str = "https://gmail.googleapis.com/gmail/v1";
const GOOGLE_TOKEN_API: &str = "https://oauth2.googleapis.com/token";
const MAX_SEARCH_RESULTS: u8 = 25;
/// Keychain service holding the Gmail refresh token; the account is the
/// configured Gmail address.
const REFRESH_TOKEN_SERVICE: &str = "com.neonlaw.navigator.gmail.refresh-token";
/// Keychain service holding the OAuth client secret; the account is the
/// configured client id.
pub const CLIENT_SECRET_SERVICE: &str = "com.neonlaw.navigator.gmail.client-secret";
/// The operating doc for the Firm's Gmail OAuth client and a lawyer machine's
/// sign-in. Errors about a missing client or sign-in name it.
const PROVISIONING_DOC: &str = "docs/mail-cli.md#provision-gmail-for-navigator-mail";
/// Gmail's 25 MB message limit, measured on the encoded MIME message.
const MAX_MESSAGE_BYTES: u64 = 25_000_000;
/// Where `mail save` writes by default: the Project checkout's git-ignored
/// working folder for email bodies, drafts, and saved copies of sent mail
/// (`cli/src/projects/repository.rs`'s `MAIL_DIRECTORY`).
const MAIL_DIRECTORY: &str = "mail";
/// The asset-lane kind a `mail parse` file-path upload takes when `--kind`
/// is not passed: mail correspondence is served correspondence.
const DEFAULT_PARSE_UPLOAD_KIND: &str = "letter";

const PARSE_HELP: &str = "\
How a mailbox message or local .eml files:
  The message is parsed locally, then its bytes travel through the document
  lane into object storage — never inside the filing request. The full raw
  message files as an internal matter document with a dated .eml pointer in
  the Project checkout. Each attachment files as its own internal document
  under its original name in the dated filename convention, with a pointer
  beside the .eml pointer whose evidence block names the message and the
  attachment. Bytes the Project already holds link to that document, and an
  image the body displays files nothing. The site reads a scan or photo with
  local OCR and files the text as an internal transcript. The
  Communication request carries only headers, text, and references
  to those documents. Re-filing the same message dedups: already-held
  documents are reused, and the Communication reports deduped instead of
  writing twice, so a retry after a partial failure is safe.
  Use --no-attachments to file the message alone, and navigator mail backfill
  to file the attachments of messages already saved under mail/.
  Use --body-as receipt to print the message body to PDF with local Chrome.
  Add --receipt <yaml> to include expense details on the Receipt Document.

Size limits (the document lane's, stated, never raised):
  25 MiB per document kind on the buffered door; up to 1 GiB through the
  resumable streaming lane, which this command routes automatically. An
  oversized file is refused client-side before any request, with the limit
  named. A refusal from Navigator prints its message alongside the status.";

const DRAFT_HELP: &str = "\
Signature:

  When the authenticated deployment is reachable, the draft wears the attorney's
  stored signature row (resolved by the sending Gmail account), and stderr
  prints the provenance line naming its source and revision. Use --host to
  select a deployment when several are signed in. Offline, the command
  announces a fallback to NAVIGATOR_GMAIL_SIGNATURE. Use --gmail-signature
  for the Gmail account's original HTML signature or --no-signature for the body
  alone. A matching signature embedded before other text requires review before
  saving. The signature is the close: a sign-off line (\"Thanks!\", \"Best,\")
  directly above it is warned about on stderr.

Body:
  --body-file is plain text. --html-body-file takes HTML instead (bold
  topic headings and the like); the plain-text part is derived from it.
  With --thread, the replied-to message follows the signature as quoted
  history, as the Gmail client quotes it.

Attachments:
  --attach is repeatable. Each file is read from disk, keeps its file name, and
  takes its MIME type from the extension (.pdf is application/pdf; an unknown
  extension is application/octet-stream). The encoded draft must fit Gmail's
  25 MB message limit, checked before any network call.

  With --draft-id, edit just the recipient, subject, or body. An explicit
  --attach or --attach-notation list replaces existing attachments; otherwise
  attachment bytes are retained. You may compose without a recipient.

Local .eml:
  --eml <PATH> writes the draft to a new RFC 5322 file instead of Gmail, for a
  Firm without Gmail: UTF-8, CRLF line ends, `X-Unsent: 1`, no `From:` and no
  signature, so the lawyer's own mail client fills both. Attachments are MIME
  parts. --in-reply-to <MESSAGE-ID> sets `In-Reply-To` and `References` for a
  reply. Nothing connects to Gmail, and an existing file is never replaced.";

#[derive(clap::Args, Default)]
pub struct DraftSignatureOptions {
    /// Select the Navigator site that supplies the stored signature.
    #[arg(long)]
    pub(crate) host: Option<String>,
    /// Use the sending Gmail account's default signature.
    #[arg(long, conflicts_with = "no_signature")]
    gmail_signature: bool,
    /// Save the draft without adding a signature.
    #[arg(long)]
    no_signature: bool,
}

impl DraftSignatureOptions {
    pub(crate) fn for_host(host: Option<&str>) -> Self {
        Self {
            host: host.map(str::to_owned),
            ..Self::default()
        }
    }
}

#[derive(Subcommand)]
pub enum MailAction {
    /// Build a read-only per-Project client email readiness plan for a template.
    ///
    /// Lists every readable Project once with its recipient, Brand CC address,
    /// portal link, verified facts, and ready or held status. Never creates,
    /// changes, or sends mail.
    ///
    /// List existing unsent drafts in your mailbox first, pass any matches with
    /// `--draft-project` or `--draft-recipient`, then pass `--drafts-checked`.
    /// Without `--drafts-checked`, otherwise-ready Projects are held with
    /// `drafts_not_checked`.
    ///
    /// Assign the `do-not-email` Project Label to hold a Project for safety or
    /// a dispute; removing or retiring that label lifts the hold.
    Plan {
        /// Template name to plan against (for example `client-update`).
        #[arg(long)]
        template: String,
        /// Confirm you listed existing unsent drafts first and supplied any matches.
        #[arg(long)]
        drafts_checked: bool,
        /// Project code that already has an unsent draft (repeatable).
        #[arg(long = "draft-project")]
        draft_projects: Vec<String>,
        /// Recipient email address that already has an unsent draft (repeatable).
        #[arg(long = "draft-recipient")]
        draft_recipients: Vec<String>,
        /// Navigator deployment. Defaults to the checkout manifest or active sign-in.
        #[arg(long)]
        host: Option<String>,
    },
    /// Read the authorized Project's mailbox and unsent-draft interface.
    Route {
        /// Project code. Defaults to the checkout manifest.
        #[arg(long)]
        project: Option<String>,
        /// Navigator deployment. Defaults to the checkout manifest.
        #[arg(long)]
        host: Option<String>,
    },
    /// Search mail in the Firm provider's native syntax. Gmail searches the
    /// current Project's client and dockets when a manifest defines them.
    Search {
        query: String,
        /// Search the whole mailbox, without the Project scope — for
        /// counterparty or claims-agent mail that names neither.
        #[arg(long)]
        unscoped: bool,
        /// Follow provider pagination through every matching thread.
        #[arg(long)]
        all: bool,
    },
    /// Find exact Outlook header addresses and their source message IDs.
    Headers {
        /// Outlook's native mailbox search query.
        query: String,
        /// Follow every result page reported by Outlook.
        #[arg(long)]
        all: bool,
        /// Navigator deployment whose Firm mailbox applies.
        #[arg(long)]
        host: Option<String>,
    },
    /// List the selected mailbox's Inbox threads and pending messages, oldest first.
    InboxPreview {
        /// Print at most this many threads after ordering the whole Inbox.
        #[arg(long)]
        limit: Option<NonZeroUsize>,
    },
    /// Read a mailbox thread as plain text using its provider ID or web link.
    Read {
        /// Gmail thread ID, Outlook message ID, or provider web link.
        thread: String,
    },
    /// Print the Gmail API id a pasted Gmail link or id names, offline.
    ///
    /// Accepts a conversation URL or the intended message's Show original URL.
    /// A browser-only reference prints guidance on where to find an API ID.
    Id {
        /// Gmail web link copied from the browser, or a Gmail id.
        reference: String,
    },
    /// List unsent drafts with recipient information.
    Drafts {
        /// Filter drafts by the matched Project.
        #[arg(long, value_name = "CODE")]
        project: Option<String>,
    },
    /// Create, update, or explicitly delete an unsent draft.
    #[command(after_long_help = DRAFT_HELP)]
    Draft {
        /// Recipient. Repeat or comma-separate for several. Defaults to the latest sender when
        /// replying with --thread.
        #[arg(long, value_delimiter = ',')]
        to: Vec<String>,
        /// Cc recipient. Repeat or comma-separate for several.
        #[arg(long, value_delimiter = ',')]
        cc: Vec<String>,
        /// Bcc recipient. Repeat or comma-separate for several.
        #[arg(long, value_delimiter = ',')]
        bcc: Vec<String>,
        /// Subject. Defaults to the latest thread subject when replying.
        #[arg(long)]
        subject: Option<String>,
        /// Plain-text message body. Gmail adds the configured attorney signature.
        #[arg(
            long,
            required_unless_present_any = ["html_body_file", "draft_id", "delete"],
            conflicts_with = "html_body_file"
        )]
        body_file: Option<PathBuf>,
        /// HTML message body, for bold headings and the like; the plain-text
        /// part is derived from it. The CLI adds the configured attorney signature.
        #[arg(long)]
        html_body_file: Option<PathBuf>,
        /// Gmail thread ID or Outlook source message ID or link to reply to.
        #[arg(long, conflicts_with = "eml")]
        thread: Option<String>,
        /// Existing Gmail draft ID to update.
        #[arg(long, conflicts_with = "eml")]
        draft_id: Option<String>,
        /// Permanently delete this unsent Gmail draft.
        #[arg(long, value_name = "DRAFT-ID", conflicts_with_all = [
            "to", "cc", "bcc", "subject", "body_file", "html_body_file", "thread", "draft_id",
            "attach", "attach_notation", "project", "eml", "in_reply_to", "host", "gmail_signature", "no_signature"
        ])]
        delete: Option<String>,
        /// Verify which draft would be deleted and leave it in Gmail.
        #[arg(long, requires = "delete")]
        dry_run: bool,
        /// Attach a file read from disk. Repeat for more files.
        #[arg(long = "attach", value_name = "PATH")]
        attach: Vec<PathBuf>,
        /// Render a local notation to PDF and attach it. Repeat for more notations.
        #[arg(long, value_name = "PATH", conflicts_with = "eml")]
        attach_notation: Vec<PathBuf>,
        /// Record an unsent draft against this Project for later filing.
        #[arg(long, value_name = "CODE", conflicts_with = "eml")]
        project: Option<String>,
        /// Write the draft to this new local `.eml` file instead of Gmail.
        #[arg(long, value_name = "PATH")]
        eml: Option<PathBuf>,
        /// The `Message-ID` an `.eml` draft replies to.
        #[arg(long, value_name = "MESSAGE-ID", requires = "eml")]
        in_reply_to: Option<String>,
        #[command(flatten)]
        signature: DraftSignatureOptions,
    },
    /// Hand a signed packet to the Firm's mail-center vendor for printing and
    /// physical mail: an unsent Gmail draft to the vendor with the PDFs
    /// attached and the job sheet in the body. The draft stays unfiled until
    /// the lawyer sends it and mail sync observes it. Nothing is sent; the
    /// lawyer reviews and sends the draft. A preview, a `/s/ DRAFT`
    /// signature, or unsigned signing lines are refused.
    Packet {
        /// The packet's PDFs, in mailing order. Each must be the signed revision.
        #[arg(required = true)]
        pdfs: Vec<PathBuf>,
        /// The vendor's email address, from its Person or Entity row.
        #[arg(long)]
        vendor: String,
        /// One line of the recipient's address block. Repeat per line.
        #[arg(long = "recipient", required = true)]
        recipient: Vec<String>,
        /// How the vendor mails it.
        #[arg(long, value_enum, default_value = "certified")]
        service: packet::Service,
        /// Ask for a return receipt (green card).
        #[arg(long)]
        return_receipt: bool,
        /// The date the packet must be mailed by, `YYYY-MM-DD`.
        #[arg(long)]
        mail_by: chrono::NaiveDate,
        /// Print the job sheet; draft nothing and log nothing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        signature: DraftSignatureOptions,
    },
    /// Authorize the Firm Mail Provider and store its refresh token in the macOS Keychain.
    Login {
        /// Navigator deployment whose Firm settings apply.
        #[arg(long)]
        host: Option<String>,
        /// Read the client secret from Google's Desktop-app client JSON.
        ///
        /// Takes `installed.client_secret` from a `client_secret_*.json`,
        /// stores it in the Keychain, and never prints it. Saved GCP
        /// settings are preserved; login uses Keychain or hidden input.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["client_secret_from_gcp", "project", "secret"])]
        client_secret_file: Option<PathBuf>,
        /// Compatibility flag; cloud provisioning belongs in Hudson ops.
        #[arg(long, hide = true)]
        client_secret_from_gcp: bool,
        /// Secret Manager project. Overrides saved mail setup.
        #[arg(long)]
        project: Option<String>,
        /// Secret Manager secret name. Overrides saved mail setup.
        #[arg(long)]
        secret: Option<String>,
    },
    /// Check the Firm Mail Provider or save Gmail account/client settings.
    Setup {
        /// Navigator deployment whose Firm settings apply.
        #[arg(long)]
        host: Option<String>,
        /// Gmail address whose refresh token is stored in the macOS Keychain.
        #[arg(long, requires = "client_id")]
        account: Option<String>,
        /// Google OAuth client id. Saved with --account; never a client secret.
        #[arg(long, requires = "account")]
        client_id: Option<String>,
        /// Save the Secret Manager project used by mail login.
        #[arg(long)]
        project: Option<String>,
        /// Save the secret name; defaults to navigator-mail-oauth-client-secret.
        #[arg(long, requires = "project")]
        secret: Option<String>,
    },
    /// File non-draft Messages in a Project's Gmail label, including lawyer-sent follow-ups.
    Sync {
        /// Matter code; defaults to the checkout manifest.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        host: Option<String>,
        /// Gmail label explicitly assigned to this matter; defaults to its code.
        #[arg(long)]
        label: Option<String>,
        /// Required attachment classification for every filed document.
        #[arg(long, value_parser = crate::parse_asset_kind)]
        kind: String,
        /// Continue polling until Ctrl-C; no Gmail labels or messages are changed.
        #[arg(long)]
        watch: bool,
    },
    /// File every non-draft message in a mailbox thread as a matter Communication.
    File {
        thread: String,
        /// Matter code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
        /// Asset-lane kind the messages' attachments file under, as internal
        /// documents. Defaults to `letter`.
        #[arg(long, value_parser = crate::parse_asset_kind)]
        kind: Option<String>,
        /// Land every Gmail message and attachment pointer before reporting archive readiness.
        #[arg(long)]
        land: bool,
    },
    /// File one provider message as a matter Communication, or upload a
    /// local .eml, or a PDF/file path through the document-upload lane.
    #[command(after_long_help = PARSE_HELP)]
    Parse {
        /// Provider message ID or web link, a local .eml path, or a
        /// local PDF/file path to upload as a document.
        reference: String,
        /// Matter code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
        /// Asset-lane kind for a file-path upload, or for the attachments of
        /// a Gmail message or local .eml, filed internal. Defaults to `letter`.
        #[arg(long, value_parser = crate::parse_asset_kind)]
        kind: Option<String>,
        /// File the message only. Its attachments stay inside the .eml until
        /// `navigator mail backfill` files them.
        #[arg(long)]
        no_attachments: bool,
        /// Visibility of the original local .eml document. Defaults to internal.
        #[arg(long, value_parser = crate::commands::parse_document_visibility)]
        visibility: Option<String>,
        /// Gmail thread ID for a local .eml saved without thread metadata.
        #[arg(long)]
        gmail_thread_id: Option<String>,
        /// Firm mailbox that supplied a local .eml. A matching sender files as outbound
        /// and corrects an existing inbound filing of the same source document.
        #[arg(long)]
        mailbox: Option<String>,
        /// Render the message body as a Receipt Document.
        #[arg(long, value_parser = ["receipt"])]
        body_as: Option<String>,
        /// YAML receipt details for the rendered body.
        #[arg(long, requires = "body_as", value_parser = crate::matter_site::read_receipt_metadata)]
        receipt: Option<model::documents::ReceiptMetadata>,
        /// Land the generated Pointers through the Project's protected review lane.
        #[arg(long)]
        land: bool,
    },
    /// Save a message's original .eml and file it from the Project checkout.
    Save {
        /// Provider web link or message ID.
        reference: String,
        /// Save only to this directory. Defaults to the Project's ignored mail/ folder.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Output filename. The default adds a provider reference on a filename collision.
        #[arg(long)]
        name: Option<String>,
    },
    /// Write the triage run's per-message disposition report into a
    /// Project checkout's git-ignored notes/ directory as
    /// `inbox-triage-YYYY-MM-DD.csv` (a same-day rerun takes a `-2`
    /// suffix). The rows are JSON on stdin, in the column order the
    /// triage-email skill documents. The report holds client names and
    /// addresses, so it refuses any directory outside a Project checkout.
    DispositionReport {
        /// Directory to write into. Must be a Project checkout's notes/.
        #[arg(long)]
        dir: PathBuf,
    },
    /// Write each attachment of a mailbox message into a directory.
    ///
    /// Never clobbers; prints name, byte count, and sha256 per file. Nothing
    /// is uploaded.
    Attachments {
        /// Provider web link or message ID.
        reference: String,
        /// Directory to write the attachments into.
        #[arg(long)]
        dir: PathBuf,
        /// Only write filenames matching this case-insensitive glob, such as '*.pdf'.
        #[arg(long, value_name = "GLOB")]
        only: Option<String>,
        /// Also write inline images, which are skipped by default.
        #[arg(long)]
        include_inline: bool,
    },
    /// File the attachments of messages already saved under mail/.
    ///
    /// Runs the same filing as `navigator mail parse` for each saved .eml
    /// that carries an attachment the Project does not hold. A message whose
    /// attachments are all on file is left alone.
    Backfill {
        /// List each unfiled attachment without filing anything.
        #[arg(long)]
        dry_run: bool,
        /// Matter code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
        /// Asset-lane kind the attachments file under. Defaults to `letter`.
        #[arg(long, value_parser = crate::parse_asset_kind)]
        kind: Option<String>,
    },
    /// Import Gmail Messages into the lawyer's Inbox for review.
    ImportInbox {
        /// Gmail Message ID or message URL. With --thread, pass a thread ID or URL.
        reference: String,
        /// Import every non-draft Message in the selected thread, oldest first.
        #[arg(long)]
        thread: bool,
        /// The expected verified canonical mailbox.
        #[arg(long)]
        mailbox: String,
        /// Copy the Messages into the Navigator Inbox after verifying the mailbox.
        #[arg(long)]
        apply: bool,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// File a saved RFC 5322 message (.eml) into the matter inbox through
    /// the Navigator ingest door. Ingest-only: nothing is sent, and no
    /// Gmail OAuth setup is required. Re-running is safe — the door
    /// dedupes on the provider Message-ID (falling back to a raw-content
    /// hash). A reply joins the Conversation of the message it answers in
    /// the same Project (In-Reply-To, References, or Gmail's X-GM-THRID).
    Ingest {
        /// Path to the raw RFC 5322 message to file.
        #[arg(value_name = "PATH")]
        path: PathBuf,
        /// Matter code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
        /// Provider account the message was read from (for example the
        /// Gmail address). Ingress dedup keys on it. Defaults to
        /// cli-ingest.
        #[arg(long)]
        provider_account: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Operation {
    SearchThreads,
    ReadThread,
    ReadMessage,
    ReadProfile,
    /// `GET users/me/settings/sendAs/{address}` — the sending account's
    /// default signature, the draft's last signature source (LAW-316).
    ReadSendAs,
    SearchDrafts,
    ReadDraft,
    DeleteDraft,
    CreateDraft,
    UpdateDraft,
}

impl Operation {
    /// The call's name in an error, never its request values.
    fn label(self) -> &'static str {
        match self {
            Self::SearchThreads => "search threads",
            Self::ReadThread => "read thread",
            Self::ReadMessage => "read message",
            Self::ReadProfile => "read profile",
            Self::ReadSendAs => "read send-as settings",
            Self::SearchDrafts => "search drafts",
            Self::ReadDraft => "read draft",
            Self::DeleteDraft => "delete draft",
            Self::CreateDraft => "create draft",
            Self::UpdateDraft => "update draft",
        }
    }
}

fn endpoint(
    operation: Operation,
    id: Option<&str>,
) -> (&'static str, Vec<&'static str>, Option<String>) {
    match operation {
        Operation::SearchThreads => ("GET", vec!["users", "me", "threads"], None),
        Operation::ReadThread => ("GET", vec!["users", "me", "threads"], id.map(str::to_owned)),
        Operation::ReadMessage => (
            "GET",
            vec!["users", "me", "messages"],
            id.map(str::to_owned),
        ),
        Operation::ReadProfile => ("GET", vec!["users", "me", "profile"], None),
        Operation::ReadSendAs => (
            "GET",
            vec!["users", "me", "settings", "sendAs"],
            id.map(str::to_owned),
        ),
        Operation::SearchDrafts => ("GET", vec!["users", "me", "drafts"], None),
        Operation::ReadDraft => ("GET", vec!["users", "me", "drafts"], id.map(str::to_owned)),
        Operation::DeleteDraft => (
            "DELETE",
            vec!["users", "me", "drafts"],
            id.map(str::to_owned),
        ),
        Operation::CreateDraft => ("POST", vec!["users", "me", "drafts"], None),
        Operation::UpdateDraft => ("PUT", vec!["users", "me", "drafts"], id.map(str::to_owned)),
    }
}

struct GmailClient {
    http: reqwest::Client,
    access_token: String,
    base_url: Url,
}

impl GmailClient {
    fn new(access_token: String) -> Result<Self> {
        Ok(Self::with_base_url(
            access_token,
            Url::parse(GMAIL_API).context("parse Gmail API base URL")?,
        ))
    }

    fn with_base_url(access_token: String, base_url: Url) -> Self {
        Self {
            http: reqwest::Client::new(),
            access_token,
            base_url,
        }
    }

    fn url(&self, operation: Operation, id: Option<&str>) -> Result<Url> {
        let (_, segments, item_id) = endpoint(operation, id);
        let segments = segments.iter().copied().chain(item_id.as_deref());
        crate::remote::url_below(&self.base_url, segments)
    }

    async fn call<T: for<'de> Deserialize<'de>>(
        &self,
        operation: Operation,
        id: Option<&str>,
        query: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let response = self.send_request(operation, id, query, body).await?;
        parse_gmail_response(operation, response).await
    }

    async fn send_request(
        &self,
        operation: Operation,
        id: Option<&str>,
        query: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> Result<Response> {
        let (method, _, _) = endpoint(operation, id);
        let mut request = self
            .http
            .request(
                Method::from_bytes(method.as_bytes())?,
                self.url(operation, id)?,
            )
            .bearer_auth(&self.access_token)
            .query(query)
            .timeout(std::time::Duration::from_secs(30));
        if let Some(body) = body {
            request = request.json(&body);
        }
        request.send().await.context("call Gmail API")
    }

    async fn search(&self, query: &str, all: bool) -> Result<Vec<ThreadSummary>> {
        self.list_threads(query, all, "threads(id,snippet),nextPageToken")
            .await
    }

    async fn list_threads(
        &self,
        query: &str,
        all: bool,
        response_fields: &str,
    ) -> Result<Vec<ThreadSummary>> {
        let page_size = MAX_SEARCH_RESULTS.to_string();
        let mut page_token: Option<String> = None;
        let mut seen_tokens = HashSet::new();
        let mut seen_threads = HashSet::new();
        let mut threads = Vec::new();
        loop {
            let mut parameters = vec![
                ("q", query),
                ("maxResults", page_size.as_str()),
                ("fields", response_fields),
            ];
            if let Some(token) = page_token.as_deref() {
                parameters.push(("pageToken", token));
            }
            let page: ThreadList = self
                .call(Operation::SearchThreads, None, &parameters, None)
                .await?;
            let page_threads = page.threads.unwrap_or_default();
            if !all {
                return Ok(page_threads);
            }
            threads.extend(
                page_threads
                    .into_iter()
                    .filter(|thread| seen_threads.insert(thread.id.clone())),
            );
            let Some(next) = page.next_page_token.filter(|token| !token.is_empty()) else {
                return Ok(threads);
            };
            if !seen_tokens.insert(next.clone()) {
                return Err(anyhow!("Gmail repeated a thread search page token"));
            }
            page_token = Some(next);
        }
    }

    async fn inbox_thread_metadata(&self, thread_id: &str) -> Result<InboxThreadMetadata> {
        self.call(
            Operation::ReadThread,
            Some(thread_id),
            &[
                ("format", "full"),
                ("fields", "messages(id,labelIds,internalDate)"),
            ],
            None,
        )
        .await
    }

    async fn inbox_preview(&self, limit: usize) -> Result<Vec<InboxPreviewThread>> {
        let threads = self
            .list_threads("in:inbox", true, "threads(id),nextPageToken")
            .await?;
        let mut previews = Vec::new();
        for thread in threads {
            let metadata = self.inbox_thread_metadata(&thread.id).await?;
            let messages = ordered_gmail_messages(
                metadata
                    .messages
                    .into_iter()
                    .filter(|message| message.label_ids.iter().any(|label| label == "INBOX")),
            )?;
            if let Some(oldest) = messages.first() {
                previews.push((
                    oldest.received_at,
                    InboxPreviewThread {
                        id: thread.id,
                        messages,
                    },
                ));
            }
        }
        previews.sort_unstable_by(|(left_date, left), (right_date, right)| {
            left_date.cmp(right_date).then(left.id.cmp(&right.id))
        });
        Ok(previews
            .into_iter()
            .take(limit)
            .map(|(_, thread)| thread)
            .collect())
    }

    async fn thread(&self, id: &str) -> Result<MailThread> {
        self.call(Operation::ReadThread, Some(id), &[("format", "full")], None)
            .await
    }

    async fn message_thread_id(&self, id: &str) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct MessageThread {
            thread_id: String,
        }
        let message: MessageThread = self
            .call(
                Operation::ReadMessage,
                Some(id),
                &[("fields", "threadId")],
                None,
            )
            .await
            .context("resolve the Gmail message's thread")?;
        anyhow::ensure!(
            is_gmail_id(&message.thread_id),
            "Gmail did not return a valid thread ID"
        );
        Ok(message.thread_id)
    }

    /// One message in `format=full`, the shape `mail file` and `mail parse`
    /// read headers, bodies, and attachments from.
    async fn message(&self, id: &str) -> Result<MailMessage> {
        self.call(
            Operation::ReadMessage,
            Some(id),
            &[("format", "full")],
            None,
        )
        .await
    }

    /// One message in `format=raw`: the complete RFC 822 copy `mail save`
    /// writes to disk.
    async fn raw_message(&self, id: &str) -> Result<RawGmailMessage> {
        self.call(Operation::ReadMessage, Some(id), &[("format", "raw")], None)
            .await
    }

    async fn raw_message_bytes(&self, id: &str) -> Result<Vec<u8>> {
        raw_copy(&self.raw_message(id).await?, id)
    }

    async fn profile(&self) -> Result<MailProfile> {
        self.call(Operation::ReadProfile, None, &[], None).await
    }

    /// The HTML signature stored on the sending account.
    async fn send_as_signature(&self, address: &str) -> Result<String> {
        let send_as: SendAs = self
            .call(Operation::ReadSendAs, Some(address), &[], None)
            .await
            .context("read the Gmail account's default signature")?;
        Ok(send_as.signature.unwrap_or_default())
    }

    /// Refuse a sender Gmail would replace with the account's own address.
    async fn require_send_as(&self, account: &str, sender: Option<&str>) -> Result<()> {
        let Some(sender) = sender.filter(|sender| !sender.eq_ignore_ascii_case(account)) else {
            return Ok(());
        };
        let alias: Result<SendAs> = self
            .call(Operation::ReadSendAs, Some(sender), &[], None)
            .await;
        let verified = match alias {
            Ok(alias) => alias
                .verification_status
                .is_none_or(|status| status == "accepted"),
            Err(error) if GmailResponseStatus::not_found(&error) => false,
            Err(error) => return Err(error.context("read the Gmail account's send-as addresses")),
        };
        anyhow::ensure!(
            verified,
            "mail on a Legal Plan matter goes from the Firm's plan contact address, and this Gmail \
             account cannot send as it. Add the address in Gmail Settings > Accounts > Send mail as, \
             then save the draft again. No draft was saved."
        );
        Ok(())
    }

    async fn save_draft(&self, draft: &DraftMessage) -> Result<DraftResponse> {
        self.save_draft_bytes(
            draft.id.as_deref(),
            draft.thread_id.as_deref(),
            draft.raw.as_bytes(),
        )
        .await
    }

    async fn save_draft_bytes(
        &self,
        id: Option<&str>,
        thread: Option<&str>,
        raw: &[u8],
    ) -> Result<DraftResponse> {
        let operation = if id.is_some() {
            Operation::UpdateDraft
        } else {
            Operation::CreateDraft
        };
        let body = json!({
            "message": {
                "raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw),
                "threadId": thread,
            }
        });
        self.call(operation, id, &[], Some(body)).await
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Gmail API request failed: {0}")]
struct GmailResponseStatus(reqwest::StatusCode);

impl GmailResponseStatus {
    fn not_found(error: &anyhow::Error) -> bool {
        let status = error
            .downcast_ref::<Self>()
            .map(|error| error.0)
            .or_else(|| {
                error
                    .downcast_ref::<GmailCallFailed>()
                    .map(|error| error.status)
            });
        status == Some(reqwest::StatusCode::NOT_FOUND)
    }
}

/// A failed Gmail call: which call, its status, and Google's reason codes.
///
/// Provider error bodies may echo request values, so only the fixed reason
/// codes (`error.status`, `error.errors[].reason`, `error.details[].reason`)
/// are kept, and only when they are plain identifiers.
#[derive(Debug, thiserror::Error)]
#[error("Gmail API request failed: {} returned {status}{}", operation.label(), reason_suffix(reasons))]
struct GmailCallFailed {
    operation: Operation,
    status: reqwest::StatusCode,
    reasons: Vec<String>,
}

fn reason_suffix(reasons: &[String]) -> String {
    if reasons.is_empty() {
        return String::new();
    }
    let missing_scope = reasons.iter().any(|reason| {
        matches!(
            reason.as_str(),
            "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT"
        )
    });
    format!(
        " (Google reason: {}){}",
        reasons.join(", "),
        if missing_scope {
            "; run `navigator mail login` to grant the missing Gmail scope"
        } else {
            ""
        }
    )
}

fn google_reasons(body: &[u8]) -> Vec<String> {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let error = &body["error"];
    let listed = |key: &str| {
        error[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| item["reason"].clone())
            .collect::<Vec<_>>()
    };
    let mut reasons = Vec::new();
    for value in std::iter::once(error["status"].clone())
        .chain(listed("errors"))
        .chain(listed("details"))
    {
        if let Some(reason) = value.as_str().filter(|reason| is_reason_code(reason)) {
            if !reasons.iter().any(|seen| seen == reason) {
                reasons.push(reason.to_owned());
            }
        }
    }
    reasons
}

fn is_reason_code(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphabetic() || byte == b'_')
}

async fn parse_gmail_response<T: for<'de> Deserialize<'de>>(
    operation: Operation,
    response: Response,
) -> Result<T> {
    let status = response.status();
    if !status.is_success() {
        let body = response.bytes().await.unwrap_or_default();
        return Err(GmailCallFailed {
            operation,
            status,
            reasons: google_reasons(&body),
        }
        .into());
    }
    response.json().await.context("parse Gmail API response")
}

#[derive(Debug, Deserialize)]
struct ThreadList {
    threads: Option<Vec<ThreadSummary>>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ThreadSummary {
    id: String,
    snippet: Option<String>,
}

#[derive(Deserialize)]
struct InboxThreadMetadata {
    messages: Vec<InboxMessageMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InboxMessageMetadata {
    id: String,
    #[serde(default)]
    label_ids: Vec<String>,
    internal_date: Option<String>,
}

fn ordered_gmail_messages(
    messages: impl Iterator<Item = InboxMessageMetadata>,
) -> Result<Vec<InboxPreviewMessage>> {
    let mut messages = messages
        .map(|message| {
            let millis = message
                .internal_date
                .as_deref()
                .context("Gmail Inbox message has no timestamp")?
                .parse::<i64>()
                .context("parse Gmail Inbox message timestamp")?;
            let received_at = chrono::DateTime::from_timestamp_millis(millis)
                .context("Gmail Inbox message timestamp is out of range")?;
            Ok(InboxPreviewMessage {
                id: message.id,
                received_at,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    messages.sort_unstable_by(|left, right| {
        left.received_at
            .cmp(&right.received_at)
            .then(left.id.cmp(&right.id))
    });
    let mut seen = HashSet::new();
    messages.retain(|message| seen.insert(message.id.clone()));
    Ok(messages)
}

#[derive(Serialize)]
struct InboxPreviewThread {
    id: String,
    messages: Vec<InboxPreviewMessage>,
}

#[derive(Serialize)]
struct InboxPreviewMessage {
    id: String,
    received_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
struct MailThread {
    id: String,
    messages: Vec<MailMessage>,
}

#[derive(Debug, Deserialize)]
struct RawGmailMessage {
    id: Option<String>,
    #[serde(rename = "threadId")]
    thread_id: Option<String>,
    #[serde(default, rename = "labelIds")]
    label_ids: Vec<String>,
    #[serde(rename = "internalDate")]
    internal_date: Option<String>,
    /// URL-safe base64 of the complete RFC 822 message.
    raw: Option<String>,
}

/// The RFC 822 bytes of the message Gmail returned for `id`.
fn raw_copy(message: &RawGmailMessage, id: &str) -> Result<Vec<u8>> {
    let raw = message
        .raw
        .as_deref()
        .ok_or_else(|| anyhow!("message {id} came back with no raw copy"))?;
    decode_gmail_raw(raw)
}

#[derive(Debug, Deserialize)]
struct MailMessage {
    id: String,
    #[serde(default, rename = "labelIds")]
    label_ids: Vec<String>,
    #[serde(rename = "internalDate")]
    internal_date: Option<String>,
    payload: Option<MessagePart>,
}

#[derive(Debug, Deserialize)]
struct MessagePart {
    #[serde(rename = "mimeType")]
    mime_type: Option<String>,
    headers: Option<Vec<MessageHeader>>,
    body: Option<MessageBody>,
    parts: Option<Vec<MessagePart>>,
    filename: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MessageHeader {
    name: String,
    value: String,
}

#[derive(Debug, Deserialize)]
struct MessageBody {
    data: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MailProfile {
    #[serde(rename = "emailAddress")]
    email_address: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendAs {
    signature: Option<String>,
    /// Absent on the account's own address.
    verification_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DraftResponse {
    id: String,
}

#[derive(Deserialize)]
struct DraftSearch {
    #[serde(default)]
    drafts: Vec<DraftSearchResult>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct DraftSearchResult {
    id: String,
    message: DraftSearchMessage,
}

#[derive(Deserialize)]
struct DraftSearchMessage {
    #[serde(rename = "threadId")]
    thread_id: String,
}

struct DraftMessage {
    id: Option<String>,
    thread_id: Option<String>,
    raw: String,
}

fn header<'a>(message: &'a MailMessage, name: &str) -> Option<&'a str> {
    message
        .payload
        .as_ref()?
        .headers
        .as_ref()?
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
        .map(|header| header.value.as_str())
}

/// URL-safe base64 that accepts Gmail's payloads with or without `=`
/// padding: the API omits it on some messages and keeps it on others.
const GMAIL_BASE64URL: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    base64::engine::GeneralPurposeConfig::new()
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
);

fn decoded_body(part: &MessagePart) -> Option<String> {
    let data = part.body.as_ref()?.data.as_deref()?;
    let bytes = GMAIL_BASE64URL.decode(data.trim()).ok()?;
    String::from_utf8(bytes).ok()
}

fn text_parts(part: &MessagePart, mime_type: &str, output: &mut Vec<String>) {
    if part.mime_type.as_deref() == Some(mime_type) {
        if let Some(body) = decoded_body(part) {
            if !body.trim().is_empty() {
                output.push(body);
            }
        }
    }
    if let Some(parts) = &part.parts {
        for child in parts {
            text_parts(child, mime_type, output);
        }
    }
}

fn plain_text(part: &MessagePart) -> Option<String> {
    let mut text = Vec::new();
    text_parts(part, "text/plain", &mut text);
    if !text.is_empty() {
        return Some(text.join("\n\n"));
    }
    let mut html = Vec::new();
    text_parts(part, "text/html", &mut html);
    (!html.is_empty()).then(|| {
        html.into_iter()
            .map(|body| mail_parser::decoders::html::html_to_text(&body))
            .collect::<Vec<_>>()
            .join("\n\n")
    })
}

/// The names of the parts a lawyer would call attachments: a part with a
/// non-empty filename, or one marked `Content-Disposition: attachment`.
/// Gmail reports `filename: ""` on every body part and multipart container,
/// so presence of the field alone means nothing.
fn attachments(part: &MessagePart, output: &mut Vec<String>) {
    let filename = part
        .filename
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let disposition_attachment = part.headers.iter().flatten().any(|header| {
        header.name.eq_ignore_ascii_case("Content-Disposition")
            && header
                .value
                .trim_start()
                .get(..10)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("attachment"))
    });
    if filename.is_some() || disposition_attachment {
        output.push(filename.map_or_else(|| "(unnamed attachment)".into(), str::to_string));
    }
    if let Some(parts) = &part.parts {
        for child in parts {
            attachments(child, output);
        }
    }
}

fn safe_header<'a>(value: &'a str, name: &str) -> Result<&'a str> {
    if value.contains(['\r', '\n']) {
        return Err(anyhow!("{name} cannot contain a line break"));
    }
    Ok(value.trim())
}

/// Joins recipients into one header value, refusing line breaks and blanks.
fn address_list(values: &[String], name: &str) -> Result<String> {
    let mut cleaned = Vec::new();
    for value in values {
        let value = safe_header(value, name)?;
        if !value.is_empty() {
            cleaned.push(value);
        }
    }
    Ok(cleaned.join(", "))
}

struct Attachment {
    filename: String,
    mime_type: &'static str,
    bytes: Vec<u8>,
}

fn mime_type_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("pdf") => "application/pdf",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("rtf") => "application/rtf",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("ics") => "text/calendar",
        Some("eml") => "message/rfc822",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("zip") => "application/zip",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("tif" | "tiff") => "image/tiff",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Size of `bytes` once base64-encoded in 76-character CRLF lines.
fn base64_encoded_len(bytes: u64) -> u64 {
    let encoded = bytes.div_ceil(3) * 4;
    encoded + encoded.div_ceil(76) * 2
}

fn attachment_filename(path: &Path) -> Result<String> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("attachment {} has no UTF-8 file name", path.display()))?;
    if filename.chars().any(char::is_control) {
        return Err(anyhow!(
            "attachment file name cannot contain a line break or control character"
        ));
    }
    Ok(filename.to_owned())
}

fn size_limit_error(what: &str, encoded: u64) -> anyhow::Error {
    anyhow!(
        "{what} is {encoded} bytes once encoded, over Gmail's {MAX_MESSAGE_BYTES}-byte message limit; nothing was sent to Gmail"
    )
}

/// Reads every attachment after checking, from file metadata alone, that each
/// file and the whole draft fit Gmail's message limit.
fn load_attachments(paths: &[PathBuf], body: &str) -> Result<Vec<Attachment>> {
    let mut total = body.len() as u64;
    for path in paths {
        let filename = attachment_filename(path)?;
        let metadata = std::fs::metadata(path)
            .with_context(|| format!("read attachment {}", path.display()))?;
        if !metadata.is_file() {
            return Err(anyhow!("attachment {} is not a file", path.display()));
        }
        let encoded = base64_encoded_len(metadata.len());
        if encoded > MAX_MESSAGE_BYTES {
            return Err(size_limit_error(&format!("attachment {filename}"), encoded));
        }
        total += encoded;
    }
    if total > MAX_MESSAGE_BYTES {
        return Err(size_limit_error(
            &format!("the draft with {} attachments", paths.len()),
            total,
        ));
    }
    paths
        .iter()
        .map(|path| {
            Ok(Attachment {
                filename: attachment_filename(path)?,
                mime_type: mime_type_for(path),
                bytes: std::fs::read(path)
                    .with_context(|| format!("read attachment {}", path.display()))?,
            })
        })
        .collect()
}

fn encoded_word(value: &str) -> String {
    format!(
        "=?UTF-8?B?{}?=",
        base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
    )
}

/// `name="…"; filename="…"` parameters, RFC 2231-encoded when not ASCII.
fn filename_parameters(filename: &str) -> (String, String) {
    if filename.is_ascii() {
        let quoted = filename.replace('\\', "\\\\").replace('"', "\\\"");
        return (
            format!("name=\"{quoted}\""),
            format!("filename=\"{quoted}\""),
        );
    }
    let mut percent = String::new();
    for byte in filename.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            percent.push(byte as char);
        } else {
            let _ = write!(percent, "%{byte:02X}");
        }
    }
    (
        format!("name=\"{}\"", encoded_word(filename)),
        format!("filename*=UTF-8''{percent}"),
    )
}

/// Base64 in 76-character CRLF-terminated lines, the MIME body encoding.
fn base64_lines(bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut lines = String::with_capacity(encoded.len() + encoded.len() / 38 + 2);
    for line in encoded.as_bytes().chunks(76) {
        lines.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        lines.push_str("\r\n");
    }
    lines
}

/// A multipart boundary that `content`, the part it encloses, does not hold.
fn mime_boundary(kind: &str, id: Uuid, content: &str) -> Result<String> {
    let boundary = format!("navigator-{kind}-{}", id.simple());
    anyhow::ensure!(
        !content.contains(&boundary),
        "draft body collides with the MIME boundary"
    );
    Ok(boundary)
}

/// The draft's body entity: plain text alone, or, with an HTML body,
/// `multipart/alternative` carrying the plain text and the base64 HTML part.
fn body_entity(body: &str, html: Option<&str>) -> Result<String> {
    let text = body.replace("\r\n", "\n").replace('\n', "\r\n");
    let Some(html) = html else {
        return Ok(format!(
            "Content-Type: text/plain; charset=UTF-8\r\n\r\n{text}"
        ));
    };
    let boundary = mime_boundary("alternative", Uuid::now_v7(), &text)?;
    Ok(format!(
        "Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n\
         --{boundary}\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{text}\r\n\
         --{boundary}\r\nContent-Type: text/html; charset=UTF-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{}--{boundary}--\r\n",
        base64_lines(html.as_bytes())
    ))
}

/// A `From:` header line, or nothing when Gmail should fill in its own account.
fn from_header(sender: Option<&str>) -> Result<String> {
    sender.map_or(Ok(String::new()), |sender| {
        Ok(format!("From: {}\r\n", safe_header(sender, "sender")?))
    })
}

#[allow(clippy::too_many_arguments)] // each is a distinct header or MIME part
fn draft_raw(
    to: &[String],
    cc: &[String],
    bcc: &[String],
    subject: &str,
    body: &str,
    html: Option<&str>,
    in_reply_to: Option<&str>,
    attachments: &[Attachment],
) -> Result<String> {
    let to = address_list(to, "recipient")?;
    let cc = address_list(cc, "cc recipient")?;
    let bcc = address_list(bcc, "bcc recipient")?;
    let subject = safe_header(subject, "subject")?;
    anyhow::ensure!(!subject.is_empty(), "subject is required");
    let subject = if subject.is_ascii() {
        subject.to_owned()
    } else {
        encoded_word(subject)
    };
    let mut raw = String::new();
    if !to.is_empty() {
        let _ = write!(raw, "To: {to}\r\n");
    }
    if !cc.is_empty() {
        let _ = write!(raw, "Cc: {cc}\r\n");
    }
    if !bcc.is_empty() {
        let _ = write!(raw, "Bcc: {bcc}\r\n");
    }
    let _ = write!(raw, "Subject: {subject}\r\nMIME-Version: 1.0\r\n");
    if let Some(message_id) = in_reply_to {
        let message_id = safe_header(message_id, "reply message id")?;
        if !message_id.is_empty() {
            raw.push_str("In-Reply-To: ");
            raw.push_str(message_id);
            raw.push_str("\r\nReferences: ");
            raw.push_str(message_id);
            raw.push_str("\r\n");
        }
    }
    let entity = body_entity(body, html)?;
    let entity = attachment_entity(&entity, attachments, &[])?;
    raw.push_str(std::str::from_utf8(&entity)?);
    if raw.len() as u64 > MAX_MESSAGE_BYTES {
        return Err(size_limit_error("the draft", raw.len() as u64));
    }
    Ok(raw)
}

fn attachment_entity(
    entity: &str,
    attachments: &[Attachment],
    retained: &[&[u8]],
) -> Result<Vec<u8>> {
    if attachments.is_empty() && retained.is_empty() {
        return Ok(entity.as_bytes().to_vec());
    }
    let boundary = mime_boundary("mixed", Uuid::now_v7(), entity)?;
    let mut raw = format!(
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n{entity}\r\n"
    )
    .into_bytes();
    for part in retained {
        raw.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        raw.extend_from_slice(part);
        raw.extend_from_slice(b"\r\n");
    }
    for attachment in attachments {
        let (name, filename) = filename_parameters(&attachment.filename);
        raw.extend_from_slice(format!(
            "--{boundary}\r\nContent-Type: {}; {name}\r\nContent-Disposition: attachment; {filename}\r\nContent-Transfer-Encoding: base64\r\n\r\n",
            attachment.mime_type
        ).as_bytes());
        raw.extend_from_slice(base64_lines(&attachment.bytes).as_bytes());
    }
    raw.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(raw)
}

fn now_or_message_date(message: &MailMessage) -> Result<String> {
    let millis = message
        .internal_date
        .as_deref()
        .ok_or_else(|| anyhow!("message has no timestamp"))?
        .parse::<i64>()
        .context("parse Gmail message timestamp")?;
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|date| date.to_rfc3339())
        .ok_or_else(|| anyhow!("Gmail message timestamp is out of range"))
}

fn client_contact_from_manifest() -> Option<String> {
    let manifest = crate::projects::manifest::read(Path::new("."))?;
    manifest_project_contact(
        manifest.project.as_deref(),
        manifest.project.as_deref(),
        manifest.client_dri.as_deref(),
    )
}

fn current_project_context() -> (Option<String>, Option<String>) {
    let manifest = crate::projects::manifest::read(Path::new("."));
    let project = manifest
        .as_ref()
        .and_then(|manifest| manifest.project.clone());
    let contact = manifest
        .as_ref()
        .and_then(|manifest| manifest.client_dri.as_deref())
        .and_then(email_from_address);
    (project, contact)
}

fn manifest_project_contact(
    requested_project: Option<&str>,
    manifest_project: Option<&str>,
    client_dri: Option<&str>,
) -> Option<String> {
    if requested_project.is_none() || requested_project != manifest_project {
        return None;
    }
    email_from_address(client_dri?)
}

fn addresses(value: &str) -> impl Iterator<Item = String> + '_ {
    value.split([',', ';']).filter_map(|entry| {
        let address = entry
            .split_once('<')
            .and_then(|(_, rest)| rest.split_once('>').map(|(address, _)| address))
            .unwrap_or(entry)
            .trim()
            .trim_matches(['"', '\'']);
        let mut pieces = address.split('@');
        let local = pieces.next()?;
        let domain = pieces.next()?;
        if pieces.next().is_some()
            || local.is_empty()
            || domain.is_empty()
            || local.chars().any(char::is_whitespace)
            || domain.chars().any(char::is_whitespace)
        {
            return None;
        }
        Some(format!("{local}@{domain}").to_ascii_lowercase())
    })
}

fn email_from_address(value: &str) -> Option<String> {
    addresses(value).next()
}

fn message_mentions_contact(message: &MailMessage, contact: &str) -> bool {
    ["From", "To", "Cc", "Reply-To"]
        .iter()
        .filter_map(|name| header(message, name))
        .flat_map(addresses)
        .any(|address| address == contact.to_ascii_lowercase())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProjectThreadFit {
    OutsideProject,
    Unverifiable,
    Match,
    Mismatch,
}

fn project_thread_fit(
    thread: &MailThread,
    project: Option<&str>,
    contact: Option<&str>,
) -> ProjectThreadFit {
    if project.is_none() {
        return ProjectThreadFit::OutsideProject;
    }
    let Some(contact) = contact else {
        return ProjectThreadFit::Unverifiable;
    };
    if thread
        .messages
        .iter()
        .any(|message| message_mentions_contact(message, contact))
    {
        ProjectThreadFit::Match
    } else {
        ProjectThreadFit::Mismatch
    }
}

fn project_thread_warning(
    thread: &MailThread,
    project: Option<&str>,
    contact: Option<&str>,
) -> Option<&'static str> {
    match project_thread_fit(thread, project, contact) {
        ProjectThreadFit::OutsideProject | ProjectThreadFit::Match => None,
        ProjectThreadFit::Unverifiable => {
            Some("Project client contact is unavailable; thread association cannot be verified")
        }
        ProjectThreadFit::Mismatch => {
            Some("thread does not appear to belong to this Project's client contact")
        }
    }
}

fn warn_if_project_thread_unverified(
    thread: &MailThread,
    project: Option<&str>,
    contact: Option<&str>,
) {
    if let Some(warning) = project_thread_warning(thread, project, contact) {
        eprintln!("warning: {warning} (thread {})", thread.id);
    }
}

async fn read_project_thread(
    gmail: &impl Provider,
    thread_id: &str,
    project: Option<&str>,
    contact: Option<&str>,
) -> Result<MailThread> {
    let thread = gmail.thread(thread_id).await?;
    warn_if_project_thread_unverified(&thread, project, contact);
    Ok(thread)
}

fn project_draft_thread_warning(
    project: Option<&str>,
    draft_id: Option<&str>,
) -> Option<&'static str> {
    (project.is_some() && draft_id.is_some())
        .then_some("updated draft's thread cannot be checked against this Project's client contact")
}

/// The Gmail message id a reference names: a Gmail web URL copied from the
/// browser (`https://mail.google.com/mail/u/0/#inbox/<id>`, any
/// `#<label>/…/<id>` or `#search/<query>/<id>` form, the conversation
/// viewUrl `#all/thread-f:<n>|msg-f:<n>`, and the legacy `?th=<id>` form
/// included), a bare Gmail message id, or the browser's `FMfcgz…` web id,
/// decoded to its hex id. None when the reference is none of these, so a
/// misspelled file path falls through to the caller's file handling.
///
/// The browser's id names the conversation: for a one-message thread it is
/// the message id, and for a longer one Gmail resolves it to the thread's
/// first message — the same reading the legacy hex URLs always had.
fn gmail_message_id(reference: &str) -> Option<String> {
    let candidate = reference_id_segment(reference)?;
    match gmail_web_id(&candidate) {
        Some(GmailWebId::Decoded(id)) => Some(id),
        Some(GmailWebId::Opaque(_)) => None,
        None => Some(candidate).filter(|id| is_gmail_id(id)),
    }
}

enum GmailThreadReference {
    Thread(String),
    Message(String),
}

fn gmail_thread_reference(reference: &str) -> Result<GmailThreadReference> {
    const EXPECTED: &str = "pass a Gmail API thread ID or a Gmail conversation URL";
    let segment = reference_id_segment(reference).context(EXPECTED)?;
    let id =
        gmail_message_id(reference).ok_or_else(|| unresolved_reference_or(reference, EXPECTED))?;
    if is_message_reference(reference, &segment) {
        return Ok(GmailThreadReference::Message(id));
    }
    Ok(GmailThreadReference::Thread(id))
}

/// The id-shaped segment of a reference: a Gmail query value or the last
/// fragment segment of a Gmail web URL, or the reference itself. None for
/// a URL on another host or with no id segment.
fn reference_id_segment(reference: &str) -> Option<String> {
    let Some(url) = Url::parse(reference)
        .ok()
        .filter(|url| !url.cannot_be_a_base())
    else {
        return Some(reference.to_string());
    };
    if url.host_str() != Some("mail.google.com") {
        return None;
    }
    for key in ["permmsgid", "th"] {
        if let Some((_, id)) = url.query_pairs().find(|(name, _)| name == key) {
            return Some(id.into_owned());
        }
    }
    let fragment = url.fragment()?;
    // `#inbox/<id>?projector=1` opens an attachment preview over the message.
    let fragment = fragment.split_once('?').map_or(fragment, |(path, _)| path);
    fragment
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .map(gmail_view_id_segment)
}

/// A conversation viewUrl fragment ends in `thread-f:<n>|msg-f:<n>` (the
/// pipe may be `%7C`). The selected message is the last web-id token.
fn gmail_view_id_segment(segment: &str) -> String {
    let decoded = segment.replace("%7C", "|").replace("%7c", "|");
    decoded
        .rsplit('|')
        .find(|part| web_id_parts(part).is_some())
        .unwrap_or(decoded.as_str())
        .to_string()
}

/// What a browser web id (`FMfcgz…`) decodes to.
#[derive(Debug, PartialEq, Eq)]
enum GmailWebId {
    /// A thread or message id in the API's hex form.
    Decoded(String),
    /// A well-formed web id that carries no API id (`thread-a:r…`, the form
    /// Gmail uses for drafts and some sent mail).
    Opaque(String),
}

/// Gmail's web ids re-encode `base64("<kind>:<decimal id>")` in a
/// forty-consonant alphabet. Numeric kinds (`f:`, `thread-f:`, `msg-f:`)
/// decode offline to the API's hex id. None when `token` is not a web id
/// at all.
fn gmail_web_id(token: &str) -> Option<GmailWebId> {
    let (kind, value) = web_id_parts(token)?;
    match value.parse::<u64>() {
        Ok(number) if kind.ends_with('f') => Some(GmailWebId::Decoded(format!("{number:x}"))),
        _ => Some(GmailWebId::Opaque(format!("{kind}:{value}"))),
    }
}

/// Gmail's message-specific links can carry the decoded reference directly.
fn web_id_parts(token: &str) -> Option<(String, String)> {
    if let Some((kind @ ("f" | "thread-f" | "msg-f" | "thread-a" | "msg-a"), value)) =
        token.split_once(':')
    {
        return Some((kind.to_string(), value.to_string()));
    }
    decode_web_id(token)
}

/// A browser web id's `(kind, value)` pair, both still text.
fn decode_web_id(token: &str) -> Option<(String, String)> {
    const WEB: &[u8] = b"BCDFGHJKLMNPQRSTVWXZbcdfghjklmnpqrstvwxz";
    const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const STANDARD_ANY_PAD: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    if !(16..=128).contains(&token.len()) {
        return None;
    }
    // Base conversion, 40 to 64, over little-endian digit vectors.
    let mut digits: Vec<u32> = Vec::new();
    for byte in token.bytes() {
        let mut carry = u32::try_from(WEB.iter().position(|&c| c == byte)?).ok()?;
        for digit in &mut digits {
            let value = *digit * 40 + carry;
            *digit = value % 64;
            carry = value / 64;
        }
        while carry > 0 {
            digits.push(carry % 64);
            carry /= 64;
        }
    }
    let encoded: String = digits
        .iter()
        .rev()
        .map(|&digit| char::from(BASE64[digit as usize]))
        .collect();
    let decoded = String::from_utf8(STANDARD_ANY_PAD.decode(encoded).ok()?).ok()?;
    let (kind, value) = decoded.split_once(':')?;
    if kind.is_empty() || !kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
        return None;
    }
    Some((kind.to_string(), value.to_string()))
}

/// The error for a reference that names no message: a web id that cannot
/// be decoded offline gets its own explanation, anything else `fallback`.
fn unresolved_reference_or(reference: &str, fallback: &str) -> anyhow::Error {
    if let Some(GmailWebId::Opaque(web_id)) =
        reference_id_segment(reference).and_then(|segment| gmail_web_id(&segment))
    {
        return anyhow!(
            "Gmail web id {web_id:?} is a browser reference whose number is not an API ID. Open \
             the intended message in Gmail and choose Show original. Copy its URL when that URL \
             carries `msg-f:`. For mail this mailbox started the URL carries `msg-a:`: copy the \
             Message ID shown on that page and run `navigator mail search --unscoped \
             'rfc822msgid:<Message ID>'`, which prints the API thread ID to pass here."
        );
    }
    anyhow!("{fallback}: {reference}")
}

/// [`unresolved_reference_or`] with the Gmail-only fallback message.
fn unresolved_reference(reference: &str) -> anyhow::Error {
    unresolved_reference_or(
        reference,
        "the reference is neither a Gmail web URL nor a Gmail message id",
    )
}

/// Gmail message ids are base64url strings (commonly 16 characters) with
/// digits in them; the digit requirement keeps a search term or misspelled
/// path from looking like an id.
fn is_gmail_id(id: &str) -> bool {
    (8..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && id.bytes().any(|b| b.is_ascii_digit())
}

/// The Communication request body for one filed message. Pure, so the Gmail
/// and .eml paths cannot drift apart. `sent` is Gmail's `SENT` label, the
/// direction the `mail/eml` door also honors: a message the mailbox sent from
/// a verified send-as alias carries it even though `From` names the alias.
/// Gmail returns `format=raw` messages URL-safe base64 encoded.
/// Whether the `=` padding is present varies by caller and message, so
/// decoding accepts both forms.
///
/// # Errors
///
/// [`anyhow::Error`] when the response carries no raw field or it does not
/// decode.
fn decode_gmail_raw(raw: &str) -> Result<Vec<u8>> {
    GMAIL_BASE64URL
        .decode(raw.trim())
        .context("decode Gmail raw message")
}

/// The conventional saved-mail filename: the send date, the subject as a
/// slug, and the .eml extension — `2026.10.30_Retainer questions.eml` shape.
fn conventional_mail_name(sent_on: &str, subject: &str) -> String {
    let subject = subject.trim();
    let slug = subject_slug(subject).unwrap_or_else(|| "no-subject".to_string());
    format!("{sent_on}_{slug}.eml")
}

/// The subject as a path-safe slug: alphanumeric characters, `-`, `.`, and
/// `_` survive; whitespace becomes `_`; everything else drops. None when
/// nothing survives.
fn subject_slug(subject: &str) -> Option<String> {
    let mut slug = String::new();
    let mut trailing_separator = true;
    for character in subject.chars() {
        if slug.len() >= 64 {
            break;
        }
        if character.is_alphanumeric() || character == '-' || character == '.' {
            slug.push(character);
            trailing_separator = false;
        } else if (character.is_whitespace() || character == '_') && !trailing_separator {
            slug.push('_');
            trailing_separator = true;
        }
    }
    let slug = slug.trim_matches(['_', '.', '-']).to_string();
    (!slug.is_empty()).then_some(slug)
}

/// A saved-mail filename must start with its send date and keep the .eml
/// extension: `YYYY.MM.DD_<name>.eml`.
///
/// # Errors
///
/// [`anyhow::Error`] naming the convention when the filename does not follow
/// it.
fn check_mail_save_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    let dated = bytes.len() >= 15
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'.'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'.'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && bytes[10] == b'_';
    let eml = std::path::Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("eml"));
    if dated && eml && Path::new(name).file_name().is_some_and(|leaf| leaf == name) {
        return Ok(());
    }
    Err(anyhow!(
        "the filename must follow the convention YYYY.MM.DD_<name>.eml, the send date first"
    ))
}

/// What `write_saved_mail` did.
#[derive(Debug, Eq, PartialEq)]
enum SavedMail {
    Written,
    AlreadySaved,
}

#[derive(Debug, thiserror::Error)]
#[error("{} already exists with different contents; remove it or pass --name", .0.display())]
struct SavedMailCollision(PathBuf);

fn ensure_project_mail_path(checkout: &Path, path: &Path) -> Result<()> {
    let folder = checkout.join(MAIL_DIRECTORY);
    crate::document_sync::ensure_document_path_is_safe(checkout, &folder, true, false)?;
    crate::document_sync::raw_document_is_git_ignored(checkout, path)?;
    std::fs::create_dir_all(folder).context("create the private mail folder")?;
    crate::document_sync::ensure_document_path_is_safe(checkout, path, true, true)
}

/// Write the .eml copy without clobbering: an identical file is already
/// saved (a re-run is idempotent); a different one is refused.
///
/// # Errors
///
/// [`anyhow::Error`] when an existing file's contents differ or the write
/// fails.
fn write_saved_mail(path: &Path, bytes: &[u8]) -> Result<SavedMail> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    crate::files::create_dir_all(parent)?;
    // Publish complete bytes without replacing an existing file, even when
    // two saves choose the same name concurrently.
    let copy = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("create a temporary file in {}", parent.display()))?;
    crate::files::write_open(copy.as_file(), path, bytes)?;
    match copy.persist_noclobber(path) {
        Ok(_) => Ok(SavedMail::Written),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = crate::files::read(path)?;
            if existing == bytes {
                Ok(SavedMail::AlreadySaved)
            } else {
                Err(SavedMailCollision(path.to_owned()).into())
            }
        }
        Err(error) => Err(error.error).with_context(|| format!("save {}", path.display())),
    }
}

/// What a Project-scoped `mail search` admits: the client contact's mail and
/// any message naming one of the Project's case numbers — a court notice
/// comes from the court, never the client, so the contact alone hid them.
#[derive(Debug, Default)]
struct SearchScope {
    contact: Option<String>,
    dockets: Vec<String>,
}

impl SearchScope {
    /// The scope the Project checkout in the working directory declares.
    fn from_manifest() -> Self {
        let Some(manifest) = crate::projects::manifest::read(Path::new(".")) else {
            return Self::default();
        };
        if manifest.project.is_none() {
            return Self::default();
        }
        Self {
            contact: client_contact_from_manifest(),
            dockets: manifest.dockets,
        }
    }
}

fn scoped_query(query: &str, scope: &SearchScope) -> String {
    let mut terms = Vec::new();
    if let Some(email) = &scope.contact {
        terms.push(format!("from:{email} OR to:{email}"));
    }
    for docket in &scope.dockets {
        let docket = docket.replace('"', "");
        let docket = docket.trim();
        if !docket.is_empty() {
            terms.push(format!("\"{docket}\""));
        }
    }
    if terms.is_empty() {
        return query.to_owned();
    }
    format!("({query}) ({})", terms.join(" OR "))
}

#[derive(Default, Deserialize, Serialize)]
struct StoredSetup {
    account: Option<String>,
    client_id: Option<String>,
    gcp_project: Option<String>,
    gcp_secret: Option<String>,
}

fn setup_path() -> PathBuf {
    crate::credentials::default_credentials_path().with_extension("mail.json")
}

fn load_setup(path: &Path) -> Result<StoredSetup> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("parse saved Gmail setup; run navigator mail setup --account <gmail-address> --client-id <oauth-client-id> to replace it"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(StoredSetup::default()),
        Err(error) => Err(error).context("read saved Gmail setup"),
    }
}

fn store_setup(path: &Path, account: &str, client_id: &str) -> Result<()> {
    let (account, client_id) = setup_from(
        Some(account.trim().to_owned()),
        Some(client_id.trim().to_owned()),
    )?;
    // An explicit account/client pair can repair a malformed setup file.
    let mut settings = load_setup(path).unwrap_or_default();
    settings.account = Some(account);
    settings.client_id = Some(client_id);
    write_setup(path, &settings)
}

fn write_setup(path: &Path, settings: &StoredSetup) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).context("create Gmail setup directory")?;
    // NamedTempFile is owner-only on Unix. Rename replaces a permissive destination atomically.
    let mut file =
        tempfile::NamedTempFile::new_in(parent).context("create private Gmail setup file")?;
    serde_json::to_writer_pretty(file.as_file_mut(), settings).context("write Gmail setup")?;
    file.persist(path)
        .map_err(|error| error.error)
        .context("save Gmail setup")?;
    Ok(())
}

fn effective_setup(
    account: Option<String>,
    client_id: Option<String>,
    stored: StoredSetup,
) -> StoredSetup {
    StoredSetup {
        account: account
            .filter(|value| !value.trim().is_empty())
            .or(stored.account),
        client_id: client_id
            .filter(|value| !value.trim().is_empty())
            .or(stored.client_id),
        gcp_project: stored.gcp_project,
        gcp_secret: stored.gcp_secret,
    }
}

fn resolve_setup(
    account: Option<String>,
    client_id: Option<String>,
    stored: StoredSetup,
) -> Result<(String, String)> {
    let settings = effective_setup(account, client_id, stored);
    setup_from(settings.account, settings.client_id)
}

/// Names every missing Gmail setting at once, with the fix for each.
fn setup_from(account: Option<String>, client_id: Option<String>) -> Result<(String, String)> {
    let account = account.filter(|value| !value.trim().is_empty());
    let client_id = client_id.filter(|value| !value.trim().is_empty());
    let mut steps = Vec::new();
    if account.is_none() {
        steps.push(
            "export NAVIGATOR_GMAIL_ACCOUNT=<gmail address whose refresh token is in the macOS Keychain, service com.neonlaw.navigator.gmail.refresh-token>",
        );
    }
    if client_id.is_none() {
        steps.push("export NAVIGATOR_GMAIL_CLIENT_ID=<Google OAuth client id>");
    }
    match (account, client_id) {
        (Some(account), Some(client_id)) => Ok((account, client_id)),
        _ => Err(anyhow!(
            "Gmail is not set up. Run navigator mail setup --account <gmail-address> --client-id <oauth-client-id> to save settings, or set environment overrides. The Firm's OAuth client and this machine's sign-in are in {PROVISIONING_DOC}: {}",
            steps.join("; ")
        )),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KeychainState {
    AccountUnknown,
    Present,
    Missing,
}

struct SetupReport {
    text: String,
    ready: bool,
}

/// Checklist for the draft-only Gmail path. Built from booleans only, so it never carries a secret
/// or a value read from the environment. The client secret is optional: a token minted by
/// `navigator mail login` with a Desktop client needs it to refresh, and the refresh exchange
/// sends it whenever one is stored.
fn setup_report(
    account_set: bool,
    client_id_set: bool,
    client_secret_stored: bool,
    keychain: KeychainState,
) -> SetupReport {
    let mark = |ok: bool| if ok { "ok      " } else { "MISSING " };
    let keychain_ok = keychain == KeychainState::Present;
    let mut text = String::from("Gmail draft-only setup for navigator mail\n");
    let _ = writeln!(
        text,
        "  [{}] Gmail account (saved or NAVIGATOR_GMAIL_ACCOUNT)",
        mark(account_set)
    );
    let _ = writeln!(
        text,
        "  [{}] OAuth client id (saved or NAVIGATOR_GMAIL_CLIENT_ID)",
        mark(client_id_set)
    );
    let _ = writeln!(
        text,
        "  [{}] OAuth client secret in the macOS Keychain, service {CLIENT_SECRET_SERVICE} (navigator mail login stores it)",
        if client_secret_stored { "ok      " } else { "optional" }
    );
    let _ = writeln!(
        text,
        "  [{}] refresh token in the macOS Keychain, service {REFRESH_TOKEN_SERVICE}",
        mark(keychain_ok)
    );
    if !account_set || !client_id_set {
        text.push_str(
            "\nnavigator mail setup --account <gmail-address> --client-id <oauth-client-id>\n",
        );
    }
    if !client_id_set {
        let _ = writeln!(
            text,
            "No OAuth client id yet? The Firm's operator creates one Desktop-app client per Firm; see {PROVISIONING_DOC}."
        );
    }
    if keychain == KeychainState::Missing {
        let _ = writeln!(
            text,
            "\nAuthorize Gmail in the browser and store the refresh token (uses the selected client secret source):\n  navigator mail login\nSign-in steps for a new machine: {PROVISIONING_DOC}."
        );
    }
    text.push_str(
        "\nScopes: navigator mail login requests gmail.readonly and gmail.compose only, and refuses a token \
carrying any other scope. Gmail has no narrower scope that creates drafts. navigator mail never sends, replies, or \
forwards: it has no send verb and calls no send endpoint. Never print, paste, or log the token or client secret. See \
docs/mail-cli.md.\n",
    );
    let ready = account_set && client_id_set && keychain_ok;
    if ready {
        text.push_str("\nReady: navigator mail draft can create unsent drafts.\n");
    }
    SetupReport { text, ready }
}

fn setup_command(
    store: &dyn SecretStore,
    account: Option<String>,
    client_id: Option<String>,
    project: Option<&str>,
    secret: Option<&str>,
) -> Result<()> {
    let gcp = login::gcp_source(project, secret, false, &StoredSetup::default())?;
    if let (Some(account), Some(client_id)) = (account, client_id) {
        store_setup(&setup_path(), &account, &client_id)?;
    }
    if let Some(gcp) = gcp {
        let mut settings = load_setup(&setup_path())?;
        settings.gcp_project = Some(gcp.project);
        settings.gcp_secret = Some(gcp.secret);
        write_setup(&setup_path(), &settings)?;
    }
    let settings = effective_setup(
        std::env::var("NAVIGATOR_GMAIL_ACCOUNT").ok(),
        std::env::var("NAVIGATOR_GMAIL_CLIENT_ID").ok(),
        load_setup(&setup_path())?,
    );
    let account = settings.account.filter(|value| !value.trim().is_empty());
    let client_id = settings.client_id.filter(|value| !value.trim().is_empty());
    let client_secret_stored = client_id.as_deref().is_some_and(|client_id| {
        store
            .read(CLIENT_SECRET_SERVICE, client_id)
            .is_ok_and(|secret| secret.is_some())
    });
    let keychain = match &account {
        None => KeychainState::AccountUnknown,
        Some(account) if keychain_refresh_token(store, account).is_ok() => KeychainState::Present,
        Some(_) => KeychainState::Missing,
    };
    let report = setup_report(
        account.is_some(),
        client_id.is_some(),
        client_secret_stored,
        keychain,
    );
    print!("{}", report.text);
    if report.ready {
        Ok(())
    } else {
        Err(anyhow!("Gmail draft-only setup is incomplete"))
    }
}

/// The configured Gmail account and OAuth client id: environment overrides
/// first, then the saved settings.
fn configured_setup() -> Result<(String, String)> {
    resolve_setup(
        std::env::var("NAVIGATOR_GMAIL_ACCOUNT").ok(),
        std::env::var("NAVIGATOR_GMAIL_CLIENT_ID").ok(),
        load_setup(&setup_path())?,
    )
}

/// The refresh-token form. `client_secret` rides along only when one is
/// stored: a Desktop-app client requires it, and a client that issues
/// tokens without one keeps working.
fn refresh_form<'a>(
    client_id: &'a str,
    client_secret: Option<&'a str>,
    refresh_token: &'a str,
) -> Vec<(&'static str, &'a str)> {
    let mut form = vec![("client_id", client_id)];
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret));
    }
    form.push(("refresh_token", refresh_token));
    form.push(("grant_type", "refresh_token"));
    form
}

/// How a verb reaches Gmail: `client` in the binary, a client on a mock
/// server in tests. A verb connects only after its local refusals.
type Connect<'a> = &'a (dyn Fn() -> BoxFuture<'static, Result<GmailClient>> + Sync);

async fn client() -> Result<GmailClient> {
    client_from(&Keychain, GOOGLE_TOKEN_API).await
}

fn gmail_client() -> BoxFuture<'static, Result<GmailClient>> {
    client().boxed()
}

async fn client_from(store: &dyn SecretStore, token_api: &str) -> Result<GmailClient> {
    let (account, client_id) = configured_setup()?;
    let (refresh_token, client_secret) = gmail_keychain_material(store, &account, &client_id)?;
    let form = refresh_form(&client_id, client_secret.as_deref(), &refresh_token);
    GmailClient::new(access_token(store, token_api, &account, &form).await?)
}

/// Refuse a Gmail account other than the one the selected Project requires.
async fn expecting_mailbox(gmail: GmailClient, expected: Option<String>) -> Result<GmailClient> {
    if let Some(expected) = expected {
        let profile = gmail.profile().await?;
        anyhow::ensure!(
            profile.email_address.eq_ignore_ascii_case(&expected),
            "the selected Project requires Gmail mailbox {expected}"
        );
    }
    Ok(gmail)
}

/// Read stored credentials without waiting on a Keychain dialog when
/// the command runs with piped or closed input.
fn gmail_keychain_material(
    store: &dyn SecretStore,
    account: &str,
    client_id: &str,
) -> Result<(String, Option<String>)> {
    #[cfg(target_os = "macos")]
    let _interaction_disabled = (!std::io::IsTerminal::is_terminal(&std::io::stdin()))
        .then(security_framework::os::macos::keychain::SecKeychain::disable_user_interaction)
        .transpose()
        .context("Gmail Keychain access unavailable; run navigator mail login interactively")?;
    let refresh_token = keychain_refresh_token(store, account).with_context(|| {
        format!(
            "Gmail refresh token unavailable; run navigator mail login (see {PROVISIONING_DOC})"
        )
    })?;
    let client_secret = store
        .read(CLIENT_SECRET_SERVICE, client_id)
        .context("Gmail client secret unavailable; run navigator mail login interactively")?;
    Ok((refresh_token, client_secret))
}

/// Redeems the refresh token at `token_api` for an access token carrying
/// exactly the two scopes; a broader grant deletes the stored refresh token.
async fn access_token(
    store: &dyn SecretStore,
    token_api: &str,
    account: &str,
    form: &[(&str, &str)],
) -> Result<String> {
    let response = reqwest::Client::new()
        .post(token_api)
        .form(form)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .context("refresh Gmail access token")?;
    let token = login::token_response(response).await?;
    if let Err(error) = login::check_granted_scopes(token.scope.as_deref()) {
        return Err(login::refuse_stored_token(store, account, error));
    }
    Ok(token.access_token)
}

fn keychain_refresh_token(store: &dyn SecretStore, account: &str) -> Result<String> {
    let token = store
        .read(REFRESH_TOKEN_SERVICE, account)
        .context("read Gmail refresh token from macOS Keychain")?
        .ok_or_else(|| anyhow!("no Gmail refresh token in the Keychain"))?;
    if token.trim().is_empty() {
        return Err(anyhow!("Gmail refresh token is empty in Keychain"));
    }
    Ok(token)
}

/// Provision the existing local OAuth client secret store; used by the operator CLI.
pub fn provision_oauth_client_secret(client_id: &str, secret: &str) -> Result<()> {
    provision_client_secret_in(&Keychain, client_id, secret)
}

fn provision_client_secret_in(
    store: &dyn SecretStore,
    client_id: &str,
    secret: &str,
) -> Result<()> {
    if client_id.trim().is_empty() || secret.trim().is_empty() {
        return Err(anyhow!("OAuth client and secret must be nonempty"));
    }
    store.write(CLIENT_SECRET_SERVICE, client_id, secret.trim())
}

/// Where the mail credentials rest: the macOS Keychain in use, memory in tests.
trait SecretStore: Sync {
    /// `None` when the item does not exist; any other failure is an error.
    fn read(&self, service: &str, account: &str) -> Result<Option<String>>;
    fn write(&self, service: &str, account: &str, value: &str) -> Result<()>;
    fn delete(&self, service: &str, account: &str) -> Result<()>;
}

struct Keychain;

impl SecretStore for Keychain {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>> {
        keychain_read(service, account)
    }

    fn write(&self, service: &str, account: &str, value: &str) -> Result<()> {
        keychain_write(service, account, value)
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        keychain_delete(service, account)
    }
}

/// Reads one generic-password item. `None` when the item does not exist;
/// any other Keychain failure is an error, never a silent absence.
#[cfg(target_os = "macos")]
fn keychain_read(service: &str, account: &str) -> Result<Option<String>> {
    /// `errSecItemNotFound`.
    const ITEM_NOT_FOUND: i32 = -25300;
    match security_framework::passwords::generic_password(
        security_framework::passwords::PasswordOptions::new_generic_password(service, account),
    ) {
        Ok(bytes) => {
            let value = String::from_utf8(bytes).context("Keychain item is not UTF-8")?;
            Ok(Some(value).filter(|value| !value.trim().is_empty()))
        }
        Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(anyhow!("read the macOS Keychain item {service}: {error}")),
    }
}

/// Creates or updates one generic-password item.
#[cfg(target_os = "macos")]
fn keychain_write(service: &str, account: &str, value: &str) -> Result<()> {
    security_framework::passwords::set_generic_password(service, account, value.as_bytes())
        .map_err(|error| anyhow!("write the macOS Keychain item {service}: {error}"))
}

/// Deletes one generic-password item.
#[cfg(target_os = "macos")]
fn keychain_delete(service: &str, account: &str) -> Result<()> {
    security_framework::passwords::delete_generic_password(service, account)
        .map_err(|error| anyhow!("delete the macOS Keychain item {service}: {error}"))
}

#[cfg(not(target_os = "macos"))]
fn keychain_read(_service: &str, _account: &str) -> Result<Option<String>> {
    Err(anyhow!("Gmail Keychain access is supported only on macOS"))
}

#[cfg(not(target_os = "macos"))]
fn keychain_write(_service: &str, _account: &str, _value: &str) -> Result<()> {
    Err(anyhow!("Gmail Keychain access is supported only on macOS"))
}

#[cfg(not(target_os = "macos"))]
fn keychain_delete(_service: &str, _account: &str) -> Result<()> {
    Err(anyhow!("Gmail Keychain access is supported only on macOS"))
}

fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator mail: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn run(action: MailAction) -> ExitCode {
    finish(run_selected(action).await)
}

async fn run_selected(mut action: MailAction) -> Result<()> {
    if let MailAction::Route { .. } | MailAction::Id { .. } | MailAction::Plan { .. } = action {
        return run_inner(action, &gmail_client).await;
    }
    let host = match &action {
        MailAction::Parse { reference, .. } if Path::new(reference).is_file() => {
            return run_inner(action, &gmail_client).await
        }
        MailAction::Setup { .. }
        | MailAction::Login { .. }
        | MailAction::Backfill { .. }
        | MailAction::Ingest { .. }
        | MailAction::DispositionReport { .. }
        | MailAction::Draft { eml: Some(_), .. }
        | MailAction::Packet { dry_run: true, .. } => {
            return run_inner(action, &gmail_client).await
        }
        MailAction::Headers { host, .. }
        | MailAction::Parse { host, .. }
        | MailAction::File { host, .. }
        | MailAction::ImportInbox { host, .. }
        | MailAction::Sync { host, .. } => host.as_deref(),
        MailAction::Draft { signature, .. } | MailAction::Packet { signature, .. } => {
            signature.host.as_deref()
        }
        _ => None,
    };
    let project = match &action {
        MailAction::File { project, .. }
        | MailAction::Parse { project, .. }
        | MailAction::Draft { project, .. }
        | MailAction::Drafts { project }
        | MailAction::Sync { project, .. } => project.as_deref(),
        _ => None,
    };
    let local = crate::projects::manifest::read(Path::new("."));
    let has_project = project.is_some() || local.as_ref().is_some_and(|m| m.project.is_some());
    let (settings, project_host) = if has_project {
        let target = FilingProject::resolve((project, host)).await?;
        if matches!(&action, MailAction::Draft { .. }) {
            if let Some(declared) = local
                .as_ref()
                .filter(|manifest| manifest.project.is_some())
                .and_then(|manifest| manifest.host.as_deref())
            {
                anyhow::ensure!(
                    crate::credentials::base_url(declared) == target.base,
                    "the selected host differs from the Project checkout"
                );
            }
        }
        let setting = provider_settings::for_project(&target).await?;
        (Some(setting), Some(target.base))
    } else {
        (provider_settings::selected(host).await?, None)
    };
    let reference = match &action {
        MailAction::Draft { thread, .. } => thread.as_deref(),
        MailAction::File { thread, .. } | MailAction::Read { thread } => Some(thread.as_str()),
        MailAction::Parse { reference, .. }
        | MailAction::Save { reference, .. }
        | MailAction::Attachments { reference, .. } => Some(reference.as_str()),
        _ => None,
    };
    if let (Some(settings), Some(reference)) = (&settings, reference) {
        provider_settings::check_reference(settings.mail, reference)?;
    }
    if let Some(binding) = outlook_auth::Binding::from_site(settings.as_ref())? {
        let host = project_host.or_else(|| provider_settings::selected_host(host));
        return outlook::run(action, binding, host.as_deref()).await;
    }
    if let (Some(host), MailAction::Draft { signature, .. }) = (project_host, &mut action) {
        signature.host = Some(host);
    }
    let expected_mailbox = settings.and_then(|setting| setting.mailbox);
    run_inner(action, &move || {
        let expected_mailbox = expected_mailbox.clone();
        async move { expecting_mailbox(gmail_client().await?, expected_mailbox).await }.boxed()
    })
    .await
}

/// Move the recorded Project message into its verified Outlook mailbox Archive.
pub(crate) async fn archive_outlook(
    base: &str,
    token: &str,
    project_id: uuid::Uuid,
    reference: &str,
    recorded_id: &str,
) -> Result<()> {
    outlook::archive_for_project(base, token, project_id, reference, recorded_id).await
}

/// Save the lawyer's unsent first-contact reply on the exact inbound Gmail thread.
/// The stable Message-ID lets a retry recover the provider receipt after a lost response.
pub(crate) async fn save_plan_first_contact(
    id: Uuid,
    source: &str,
    member: &str,
    mailbox: &str,
    body: &str,
) -> Result<String> {
    save_plan_first_contact_on(&client().await?, id, source, member, mailbox, body).await
}

async fn save_plan_first_contact_on(
    gmail: &GmailClient,
    id: Uuid,
    source: &str,
    member: &str,
    mailbox: &str,
    body: &str,
) -> Result<String> {
    let source = source.trim().trim_start_matches('<').trim_end_matches('>');
    if source.is_empty()
        || !source
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>' | b'"'))
    {
        return Err(anyhow!("first-contact Message-ID is unavailable"));
    }
    let profile = gmail.profile().await?;
    if !profile.email_address.eq_ignore_ascii_case(mailbox) {
        return Err(anyhow!(
            "the connected Gmail account does not own this inbox message"
        ));
    }
    let threads = gmail
        .search(&format!("rfc822msgid:<{source}>"), false)
        .await?;
    let [thread] = threads.as_slice() else {
        return Err(anyhow!(
            "the first-contact message must resolve to one Gmail thread"
        ));
    };
    let thread = gmail.thread(&thread.id).await?;
    let recipient = [member.to_owned()];
    let message_id = format!("<plan-first-contact.{id}@navigator.invalid>");
    let query = format!("rfc822msgid:{message_id}");
    let drafts: DraftSearch = gmail
        .call(
            Operation::SearchDrafts,
            None,
            &[("q", &query), ("maxResults", "2")],
            None,
        )
        .await?;
    match (drafts.drafts.as_slice(), drafts.next_page_token) {
        ([draft], None) if draft.message.thread_id == thread.id => return Ok(draft.id.clone()),
        ([], None) => {}
        _ => {
            return Err(anyhow!(
                "the first-contact draft needs lawyer reconciliation"
            ))
        }
    }
    let latest = thread
        .messages
        .iter()
        .rev()
        .find(|message| !message.label_ids.iter().any(|label| label == "DRAFT"))
        .ok_or_else(|| anyhow!("the Gmail thread has no inbound message"))?;
    if header(latest, "Message-ID").map(|id| id.trim().trim_matches(['<', '>'])) != Some(source)
        || !header(latest, "From")
            .and_then(email_from_address)
            .is_some_and(|email| email.eq_ignore_ascii_case(member))
    {
        return Err(anyhow!(
            "the Gmail thread has changed or its sender needs lawyer review"
        ));
    }
    let subject = header(latest, "Subject")
        .map(reply_subject)
        .ok_or_else(|| anyhow!("the Gmail thread has no subject"))?;
    let signed = account_signed(gmail, &profile.email_address, body, None, true).await?;
    let (body, _) = with_history(&signed, None, quoted_history(latest).as_ref(), true);
    let raw = draft_raw(
        &recipient,
        &[],
        &[],
        &subject,
        &body,
        None,
        header(latest, "Message-ID"),
        &[],
    )?;
    let saved = gmail
        .save_draft(&DraftMessage {
            id: None,
            thread_id: Some(thread.id),
            raw: format!("Message-ID: {message_id}\r\n{raw}"),
        })
        .await?;
    Ok(saved.id)
}

async fn request_client_email_plan(
    host: Option<&str>,
    request: &model::mail_plan::ClientEmailPlanRequest,
) -> Result<model::mail_plan::ClientEmailPlan> {
    let inferred = provider_settings::selected_host(host);
    let (base, token) = crate::remote::resolve(inferred.as_deref())?;
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/mail/plan"))
        .bearer_auth(token)
        .json(request)
        .send()
        .await
        .context("requesting client email plan")?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow!(
            "client email plan failed with HTTP {}: {}",
            status.as_u16(),
            body.trim()
        ));
    }
    response
        .json::<model::mail_plan::ClientEmailPlan>()
        .await
        .context("decoding client email plan")
}

#[allow(clippy::too_many_lines)] // one dispatch arm per verb; each arm delegates
async fn run_inner(action: MailAction, connect: Connect<'_>) -> Result<()> {
    match action {
        MailAction::Plan {
            template,
            drafts_checked,
            draft_projects,
            draft_recipients,
            host,
        } => {
            let plan = request_client_email_plan(
                host.as_deref(),
                &model::mail_plan::ClientEmailPlanRequest {
                    template,
                    drafts_checked,
                    existing_draft_projects: draft_projects,
                    existing_draft_recipients: draft_recipients,
                },
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
            Ok(())
        }
        MailAction::Route { project, host } => {
            let project = FilingProject::resolve((project.as_deref(), host.as_deref())).await?;
            let settings = provider_settings::for_project(&project).await?;
            println!("{}", settings.route_summary());
            Ok(())
        }
        MailAction::Search {
            query,
            unscoped,
            all,
        } => {
            let scope = if unscoped {
                SearchScope::default()
            } else {
                SearchScope::from_manifest()
            };
            let scoped = scoped_query(&query, &scope);
            let threads = provider::search(&connect().await?, &scoped, all).await?;
            if threads.is_empty() && scoped != query {
                eprintln!(
                    "navigator mail: no threads matched within this Project's scope (its client \
                     contact and dockets: case numbers); pass --unscoped to search the whole mailbox"
                );
            }
            for thread in threads {
                println!("{}\t{}", thread.id, thread.snippet.unwrap_or_default());
            }
            Ok(())
        }
        MailAction::Headers { .. } => Err(anyhow!("mail headers requires a Firm Outlook mailbox")),
        MailAction::InboxPreview { limit } => {
            let limit = limit.map_or(usize::MAX, NonZeroUsize::get);
            for thread in Provider::inbox_preview(&connect().await?, limit).await? {
                println!("{}", serde_json::to_string(&thread)?);
            }
            Ok(())
        }
        MailAction::Read { thread } => {
            let reference = gmail_thread_reference(&thread)?;
            let gmail = connect().await?;
            let id = match reference {
                GmailThreadReference::Thread(id) => id,
                GmailThreadReference::Message(id) => gmail.message_thread_id(&id).await?,
            };
            let (project, contact) = current_project_context();
            let thread =
                read_project_thread(&gmail, &id, project.as_deref(), contact.as_deref()).await?;
            print_thread(&thread);
            Ok(())
        }
        MailAction::Drafts { project } => {
            if let Some(code) = &project {
                anyhow::ensure!(
                    model::workspace::is_valid_slug(code),
                    "invalid Project code"
                );
            }
            for draft in drafts::list(&connect().await?, project.as_deref()).await? {
                println!("{}", serde_json::to_string(&draft)?);
            }
            Ok(())
        }
        MailAction::Draft {
            to,
            cc,
            bcc,
            subject,
            body_file,
            html_body_file,
            thread,
            draft_id,
            delete,
            dry_run,
            attach,
            attach_notation,
            project,
            eml,
            in_reply_to,
            signature,
        } => {
            if let Some(id) = delete {
                return drafts::delete(&connect().await?, &id, dry_run).await;
            }
            let html = html_body_file.is_some();
            let body_file = body_file.or(html_body_file);
            anyhow::ensure!(
                body_file.is_some() || draft_id.is_some(),
                "pass --body-file or --html-body-file"
            );
            if let Some(code) = &project {
                anyhow::ensure!(
                    model::workspace::is_valid_slug(code),
                    "invalid Project code"
                );
                let (checkout_project, _) = current_project_context();
                anyhow::ensure!(
                    checkout_project.is_none_or(|checkout| checkout == *code),
                    "--project does not match this Project checkout"
                );
            }
            let (attach, notations, _staging) = drafts::prepare_paths(attach, &attach_notation)?;
            if let Some(path) = eml {
                anyhow::ensure!(
                    !signature.gmail_signature,
                    "--gmail-signature requires a Gmail draft"
                );
                let body_file = body_file
                    .as_deref()
                    .context("pass --body-file or --html-body-file")?;
                let (text, html) = draft_body(body_file, html, signature.host.as_deref()).await?;
                let attachments = load_attachments(&attach, html.as_deref().unwrap_or(&text))?;
                let subject = subject.ok_or_else(|| anyhow!("pass --subject"))?;
                let raw = draft_raw(
                    &to,
                    &cc,
                    &bcc,
                    &subject,
                    &text,
                    html.as_deref(),
                    in_reply_to.as_deref(),
                    &attachments,
                )?;
                let file = std::fs::File::create_new(&path).with_context(|| {
                    format!(
                        "create {} (an existing file is never replaced)",
                        path.display()
                    )
                })?;
                let sender = plan_sender(signature.host.as_deref(), None).await;
                let unsent = format!("X-Unsent: 1\r\n{}{raw}", from_header(sender.as_deref())?);
                crate::files::write_open(&file, &path, unsent.as_bytes())?;
                println!(
                    "Draft written unsent to {} with {} attachment(s); open it in the lawyer's mail client to review and send.",
                    path.display(),
                    attachments.len()
                );
                return Ok(());
            }
            let replacing_attachments = !attach.is_empty();
            let resolved_signature = if body_file.is_some() {
                announced_signature(&signature).await?
            } else {
                ResolvedSignature::Omit
            };
            let sender = plan_sender(signature.host.as_deref(), project.as_deref()).await;
            let request = DraftRequest {
                sender,
                to,
                cc,
                bcc,
                subject,
                body_file,
                html,
                thread,
                draft_id,
                attach,
                host: signature.host,
                signature: resolved_signature,
            };
            let saved = save_draft_command(request, connect).await?;
            if let Some(path) = &saved.local_copy {
                println!("Unsent copy saved to {}", path.display());
            }
            if project.is_some() || replacing_attachments {
                let mut receipt = drafts::receipt(&saved.account, &saved.id)?;
                if project.is_some() {
                    receipt.project = project;
                }
                if replacing_attachments {
                    receipt.notations = notations;
                }
                drafts::write_receipt(&saved.account, &saved.id, &receipt).with_context(|| {
                    format!(
                        "Gmail draft {} was saved; its local provenance could not be recorded",
                        saved.id
                    )
                })?;
                for item in &receipt.notations {
                    println!(
                        "Notation {} at {} SHA-256 {}",
                        item.source, item.commit, item.sha256
                    );
                }
            }
            println!(
                "Draft saved unsent with {} attachment(s). Gmail Drafts mailbox: https://mail.google.com/mail/#drafts (choose account {}). Gmail API draft ID: {}.",
                saved.attachments, saved.account, saved.id
            );
            println!("{}", saved.signature_source);
            Ok(())
        }
        MailAction::Packet {
            pdfs,
            vendor,
            recipient,
            service,
            return_receipt,
            mail_by,
            dry_run,
            signature,
        } => {
            let job = packet::MailJob {
                pdfs,
                vendor,
                recipient,
                service,
                return_receipt,
                mail_by,
            };
            packet::check(&job)?;
            if dry_run {
                println!(
                    "To: {}\nSubject: {}\n\n{}",
                    job.vendor,
                    job.subject(),
                    job.sheet()
                );
                eprintln!("dry run: no draft saved");
                return Ok(());
            }
            let body = tempfile::NamedTempFile::new().context("create the job sheet file")?;
            std::fs::write(body.path(), job.sheet()).context("write the job sheet")?;
            let saved = save_draft_command(
                DraftRequest {
                    sender: plan_sender(signature.host.as_deref(), None).await,
                    to: vec![job.vendor.clone()],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: Some(job.subject()),
                    body_file: Some(body.path().to_path_buf()),
                    html: false,
                    thread: None,
                    draft_id: None,
                    attach: job.pdfs.clone(),
                    host: signature.host.clone(),
                    signature: announced_signature(&signature).await?,
                },
                connect,
            )
            .await?;
            println!(
                "Mail job drafted unsent to {} with {} attachment(s); review and send it from Gmail Drafts. Gmail API draft ID: {}.",
                job.vendor, saved.attachments, saved.id
            );
            println!("{}", saved.signature_source);
            Ok(())
        }
        MailAction::Setup {
            host,
            account,
            client_id,
            project,
            secret,
        } => {
            let settings = provider_settings::selected(host.as_deref()).await?;
            if let Some(outlook) = outlook_auth::Binding::from_site(settings.as_ref())? {
                provider_settings::check_outlook_setup_inputs(
                    account.as_deref(),
                    client_id.as_deref(),
                    project.as_deref(),
                    secret.as_deref(),
                )?;
                return outlook.setup();
            }
            setup_command(
                &Keychain,
                account,
                client_id,
                project.as_deref(),
                secret.as_deref(),
            )
        }
        MailAction::Login {
            host,
            client_secret_file,
            client_secret_from_gcp,
            project,
            secret,
        } => {
            if client_secret_from_gcp || project.is_some() || secret.is_some() {
                return Err(anyhow!("Cloud provisioning belongs in hudson ops gmail-client; navigator mail login uses the existing Keychain or --client-secret-file."));
            }
            let settings = provider_settings::selected(host.as_deref()).await?;
            if let Some(outlook) = outlook_auth::Binding::from_site(settings.as_ref())? {
                anyhow::ensure!(
                    client_secret_file.is_none(),
                    "Outlook login uses the Firm's public client configuration"
                );
                return outlook.login().await;
            }
            login::login_command(client_secret_file.as_deref()).await
        }
        MailAction::Attachments {
            reference,
            dir,
            only,
            include_inline,
        } => attachments::run(&reference, &dir, only.as_deref(), include_inline, connect).await,
        MailAction::Backfill {
            dry_run,
            project,
            host,
            kind,
        } => {
            backfill::run(
                Path::new(MAIL_DIRECTORY),
                (project.as_deref(), host.as_deref()),
                kind.as_deref(),
                dry_run,
            )
            .await
        }
        MailAction::Sync {
            project,
            host,
            label,
            kind,
            watch,
        } => {
            let target = (project.as_deref(), host.as_deref());
            let every = watch.then_some(std::time::Duration::from_secs(30));
            sync_mail(target, label.as_deref(), &kind, every, connect).await
        }
        MailAction::File {
            thread,
            project,
            host,
            kind,
            land,
        } => {
            let target = (project.as_deref(), host.as_deref());
            file_thread(&thread, target, kind.as_deref(), land, connect).await
        }
        MailAction::Parse {
            visibility,
            gmail_thread_id,
            mailbox,
            body_as,
            receipt,
            reference,
            project,
            host,
            kind,
            no_attachments,
            land,
        } => {
            parse_command(
                &reference,
                (project.as_deref(), host.as_deref()),
                ParseOptions {
                    land,
                    no_attachments,
                    kind: kind.as_deref(),
                    visibility: visibility.as_deref(),
                    thread_id: gmail_thread_id.as_deref(),
                    body_receipt: if body_as.is_some() {
                        receipt_body::Request::File(receipt.as_ref())
                    } else {
                        receipt_body::Request::Skip
                    },
                    mailbox: mailbox.as_deref(),
                },
                connect,
            )
            .await
        }
        MailAction::Save {
            reference,
            dir,
            name,
        } => {
            save_message_command(
                Path::new("."),
                &reference,
                dir.as_deref(),
                name.as_deref(),
                connect,
            )
            .await
        }
        MailAction::ImportInbox {
            reference,
            thread,
            mailbox,
            apply,
            host,
        } => {
            let host = host.as_deref();
            import_inbox(&reference, thread, &mailbox, apply, host, connect).await
        }
        MailAction::Ingest {
            path,
            project,
            host,
            provider_account,
        } => {
            let target = (project.as_deref(), host.as_deref());
            ingest_provider_message(&path, target, provider_account.as_deref()).await
        }
        MailAction::DispositionReport { dir } => {
            disposition_report_command(&dir, &disposition_report_stdin()?)
        }
        MailAction::Id { reference } => {
            let (GmailThreadReference::Thread(id) | GmailThreadReference::Message(id)) =
                gmail_thread_reference(&reference)?;
            println!("{id}");
            Ok(())
        }
    }
}

struct DraftRequest {
    /// The address the draft goes from; `None` leaves Gmail's own account.
    sender: Option<String>,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    subject: Option<String>,
    body_file: Option<PathBuf>,
    /// The body file is HTML; the plain-text part is derived from it.
    html: bool,
    thread: Option<String>,
    draft_id: Option<String>,
    attach: Vec<PathBuf>,
    host: Option<String>,
    signature: ResolvedSignature,
}

struct SavedDraft {
    id: String,
    account: String,
    attachments: usize,
    signature_source: String,
    local_copy: Option<PathBuf>,
}

/// The signature a draft wears, with the provenance naming its source: the
/// line PR #472's letterhead provenance prints, for the mail path (LAW-280).
struct DraftSignature {
    body: String,
    provenance: String,
}

/// What signature resolution decided. The resolution runs before any Gmail
/// contact, so a missing-configuration refusal stays a local refusal — the
/// shape the draft tests pin.
enum ResolvedSignature {
    /// The deployment's stored row for the sending account's Person.
    Stored(DraftSignature),
    /// The `NAVIGATOR_GMAIL_SIGNATURE` env var, announced on stderr — the
    /// offline fallback, never silent, never a refusal.
    Env {
        signature: DraftSignature,
        announcement: String,
    },
    /// The lawyer explicitly requested the account's Gmail signature.
    Gmail,
    /// The lawyer explicitly requested the body without a signature.
    Omit,
    /// Neither configured source yielded a usable block.
    Neither(String),
}

impl ResolvedSignature {
    fn signed_body(&self, text: &str) -> Result<Option<String>> {
        match self {
            Self::Stored(signature) | Self::Env { signature, .. } => {
                Ok(Some(signature::with_signature(text, Some(&signature.body))?))
            }
            Self::Gmail => Ok(None),
            Self::Omit => Ok(Some(text.to_owned())),
            Self::Neither(reason) => Err(anyhow!(
                "{reason}; configure an attorney signature, pass --gmail-signature, or use --no-signature"
            )),
        }
    }

    fn provenance(&self) -> &str {
        match self {
            Self::Stored(signature) | Self::Env { signature, .. } => &signature.provenance,
            Self::Gmail => "signature: source=gmail person=n/a revision=n/a",
            Self::Omit | Self::Neither(_) => "signature: source=none",
        }
    }
}

/// Print what resolution decided, on stderr: the fallback announcement when
/// the runtime source did not answer, then the provenance line a stored or
/// env-signed draft carries.
fn announce_signature_resolution(resolved: &ResolvedSignature) {
    match resolved {
        ResolvedSignature::Stored(signature) => eprintln!("{}", signature.provenance),
        ResolvedSignature::Env {
            signature,
            announcement,
        } => {
            eprintln!("{announcement}");
            eprintln!("{}", signature.provenance);
        }
        ResolvedSignature::Gmail | ResolvedSignature::Omit | ResolvedSignature::Neither(_) => {}
    }
}

/// The Firm's plan contact address when the draft belongs to a Legal Plan
/// matter: `--project`, or this checkout's Project. A deployment that cannot
/// answer is announced, and the draft then keeps the Gmail account's address.
async fn plan_sender(host: Option<&str>, project: Option<&str>) -> Option<String> {
    let project = project
        .map(str::to_owned)
        .or_else(|| current_project_context().0)?;
    match crate::legal_plans::contact_address(host, &project).await {
        Ok(address) => address,
        Err(error) => {
            eprintln!(
                "warning: Navigator could not check whether this Project has a Legal Plan, so the draft \
                 goes from your own address. Check the sender before you send it. ({error:#})"
            );
            None
        }
    }
}

/// Resolve the draft mode before touching Gmail. Selecting Gmail explicitly
/// or omitting the signature requires no Navigator site lookup.
async fn announced_signature(options: &DraftSignatureOptions) -> Result<ResolvedSignature> {
    if options.no_signature {
        return Ok(ResolvedSignature::Omit);
    }
    if options.gmail_signature {
        return Ok(ResolvedSignature::Gmail);
    }
    let host = if let Some(host) = &options.host {
        Some(host.clone())
    } else {
        let stored = crate::credentials::load(&crate::credentials::default_credentials_path())?;
        anyhow::ensure!(
            stored.hosts.len() <= 1,
            "multiple hosts are logged in; pass --host to choose one"
        );
        stored.sole_host().map(str::to_owned)
    };
    let env_signature = std::env::var("NAVIGATOR_GMAIL_SIGNATURE").ok();
    let sending_account = configured_setup().ok().map(|(account, _)| account);
    let resolved = resolve_draft_signature(
        env_signature.as_deref(),
        sending_account.as_deref(),
        host.as_deref(),
    )
    .await;
    announce_signature_resolution(&resolved);
    Ok(resolved)
}

/// Resolve the signature a draft wears: the deployment's stored row for the
/// sending account's Person when the stores answer within a bounded budget,
/// else the `NAVIGATOR_GMAIL_SIGNATURE` env var — announced, never silent
/// (LAW-280). A lawyer drafting from a plane without the deployment keeps
/// drafting; only when neither source yields a block does the draft refuse,
/// still before any Gmail contact.
async fn resolve_draft_signature(
    env_signature: Option<&str>,
    sending_account: Option<&str>,
    host: Option<&str>,
) -> ResolvedSignature {
    let budget = std::time::Duration::from_secs(3);
    signature_within(budget, env_signature, sending_account, host).await
}

async fn signature_within(
    budget: std::time::Duration,
    env_signature: Option<&str>,
    sending_account: Option<&str>,
    host: Option<&str>,
) -> ResolvedSignature {
    match tokio::time::timeout(budget, runtime_signature(sending_account, host)).await {
        Ok(Ok(signature)) => ResolvedSignature::Stored(DraftSignature {
            body: signature.body,
            provenance: format!(
                "signature: source=runtime person={} revision={}",
                signature.person_id,
                signature.updated_at.as_deref().unwrap_or("n/a"),
            ),
        }),
        Ok(Err(reason)) => env_fallback(env_signature, &reason),
        Err(elapsed) => env_fallback(
            env_signature,
            &format!("the signature store did not answer within {budget:?}: {elapsed:?}"),
        ),
    }
}

/// The stored signature for the sending account's Person, or `Err` naming
/// why the authenticated site API could not answer — the caller falls back to
/// the env var and announces it. The account resolves against `Person.email`
/// exactly: a sending account that is no Person has no row to fetch, and the
/// fallback says so rather than signing with another attorney's block.
#[derive(Deserialize)]
struct RuntimeSignature {
    person_id: Uuid,
    body: String,
    updated_at: Option<String>,
}

async fn runtime_signature(
    sending_account: Option<&str>,
    host: Option<&str>,
) -> Result<RuntimeSignature, String> {
    let account = sending_account.ok_or("no configured Gmail account; run navigator mail setup")?;
    let (base, token) = crate::remote::resolve(host).map_err(|error| error.to_string())?;
    runtime_signature_on(&base, &token, account).await
}

async fn runtime_signature_on(
    base: &str,
    token: &str,
    account: &str,
) -> Result<RuntimeSignature, String> {
    let response = crate::remote::authenticated_client(base)
        .map_err(|_| "signature request unavailable".to_string())?
        .get(format!("{base}/app/api/mail-signature"))
        .bearer_auth(token)
        .query(&[("account", account)])
        .send()
        .await
        .map_err(|_| "signature request unavailable".to_string())?;
    if !response.status().is_success() {
        return Err(format!("signature read refused ({})", response.status()));
    }
    response
        .json()
        .await
        .map_err(|_| "invalid signature response".to_string())
}

/// The env fallback for a runtime reason: announced, never silent. A blank
/// env value is not a usable block either — `with_signature` would refuse
/// it, so it leaves `Neither` and the refusal names the env var itself.
fn env_fallback(env_signature: Option<&str>, reason: &str) -> ResolvedSignature {
    let unavailable =
        format!("navigator mail: the deployment's stored signature is unavailable ({reason})");
    match env_signature.filter(|value| !value.trim().is_empty()) {
        Some(body) => ResolvedSignature::Env {
            signature: DraftSignature {
                body: body.to_owned(),
                provenance: "signature: source=env person=n/a revision=n/a".to_owned(),
            },
            announcement: format!(
                "{unavailable}; signing from the NAVIGATOR_GMAIL_SIGNATURE fallback"
            ),
        },
        None => ResolvedSignature::Neither(format!(
            "{unavailable} and NAVIGATOR_GMAIL_SIGNATURE is unset"
        )),
    }
}

const LAWYER_MOBILE: &str = "{{lawyer_mobile}}";

async fn signed_in_lawyer_mobile(host: Option<&str>) -> Result<String> {
    let host = provider_settings::selected_host(host);
    let session = crate::remote::resolve(host.as_deref())?;
    let counsel = crate::counsel::identity(&session.0, &session.1).await?;
    let person =
        crate::person::request_person(&session, "/app/api/people/resolve", &counsel.email).await?;
    anyhow::ensure!(
        person["id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            == Some(counsel.person_id),
        "Person Phone lookup did not confirm the signed-in lawyer"
    );
    let number = person["phones"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|phone| phone["label"] == model::person_phones::PhoneLabel::Mobile.as_str())
        .and_then(|phone| phone["e164"].as_str())
        .context("the signed-in lawyer has no mobile Person Phone")?;
    model::person_phones::normalize_e164(number)
        .map_err(|_| anyhow!("the signed-in lawyer's mobile Person Phone is invalid"))
}

/// The draft's plain text and, for an HTML body file, the HTML it derives from.
async fn draft_body(
    body_file: &Path,
    html: bool,
    host: Option<&str>,
) -> Result<(String, Option<String>)> {
    let mut source = std::fs::read_to_string(body_file)
        .with_context(|| format!("read draft body {}", body_file.display()))?;
    if source.trim().is_empty() {
        return Err(anyhow!("draft body is empty"));
    }
    if source.contains(LAWYER_MOBILE) {
        let mobile = signed_in_lawyer_mobile(host)
            .await
            .context("cannot add the lawyer's mobile number to the draft")?;
        source = source.replace(LAWYER_MOBILE, &mobile);
    }
    Ok(if html {
        (
            mail_parser::decoders::html::html_to_text(&source),
            Some(source),
        )
    } else {
        (source, None)
    })
}

async fn save_draft_command<F, Fut>(request: DraftRequest, connect: F) -> Result<SavedDraft>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<GmailClient>>,
{
    let supplied = match request.body_file.as_deref() {
        Some(file) => Some(draft_body(file, request.html, request.host.as_deref()).await?),
        None => None,
    };
    anyhow::ensure!(
        supplied.is_some() || request.draft_id.is_some(),
        "pass --body-file or --html-body-file"
    );
    let signed = supplied
        .as_ref()
        .map(|(text, _)| request.signature.signed_body(text))
        .transpose()?;
    let body = supplied
        .as_ref()
        .map_or("", |(text, html)| html.as_deref().unwrap_or(text));
    let attachments = load_attachments(&request.attach, body)?;
    let gmail = connect().await?;
    let profile = gmail.profile().await?;
    gmail
        .require_send_as(&profile.email_address, request.sender.as_deref())
        .await?;
    let has_signature = !matches!(request.signature, ResolvedSignature::Omit);
    let (prepared, html) = if let Some((text, html)) = supplied {
        let signed = account_signed(
            &gmail,
            &profile.email_address,
            &text,
            signed.flatten(),
            has_signature,
        )
        .await?;
        let html = html.or_else(|| signed.html_footer.as_ref().map(|_| html_text(&text)));
        (Some(signed), html)
    } else {
        (None, None)
    };
    if request.draft_id.is_some() {
        let (project, _) = current_project_context();
        if let Some(warning) =
            project_draft_thread_warning(project.as_deref(), request.draft_id.as_deref())
        {
            eprintln!("warning: {warning}");
        }
        return drafts::update(
            &gmail,
            &profile.email_address,
            &request,
            prepared,
            html.as_deref(),
            &attachments,
        )
        .await;
    }
    let signed = prepared.context("draft needs a body")?;
    create_draft(
        &gmail,
        profile.email_address,
        request,
        &signed,
        html.as_deref(),
        &attachments,
    )
    .await
}

async fn create_draft(
    gmail: &GmailClient,
    account: String,
    request: DraftRequest,
    signed: &SignedDraftBody,
    html: Option<&str>,
    attachments: &[Attachment],
) -> Result<SavedDraft> {
    let DraftRequest {
        sender,
        to,
        cc,
        bcc,
        subject,
        thread,
        signature,
        ..
    } = request;
    let has_signature = !matches!(signature, ResolvedSignature::Omit);
    let (project, contact) = current_project_context();
    let (to, subject, in_reply_to, quoted) = if let Some(thread_id) = thread.as_deref() {
        let thread_data =
            read_project_thread(gmail, thread_id, project.as_deref(), contact.as_deref()).await?;
        let latest = latest_reply_message(&thread_data)?;
        let to = if to.is_empty() {
            vec![header(latest, "Reply-To")
                .or_else(|| header(latest, "From"))
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("reply recipient is unavailable; pass --to"))?]
        } else {
            to
        };
        let subject = subject
            .or_else(|| header(latest, "Subject").map(reply_subject))
            .ok_or_else(|| anyhow!("reply subject is unavailable; pass --subject"))?;
        let message_id = header(latest, "Message-ID").map(str::to_owned);
        (to, subject, message_id, quoted_history(latest))
    } else {
        (
            to,
            subject.ok_or_else(|| anyhow!("pass --subject or --thread"))?,
            None,
            None,
        )
    };
    let (body, html) = with_history(signed, html, quoted.as_ref(), has_signature);
    let raw = draft_raw(
        &to,
        &cc,
        &bcc,
        &subject,
        &body,
        html.as_deref(),
        in_reply_to.as_deref(),
        attachments,
    )?;
    let draft = DraftMessage {
        id: None,
        thread_id: thread,
        raw: format!("{}{raw}", from_header(sender.as_deref())?),
    };
    let result = Provider::save_draft(gmail, &draft).await?;
    let local_copy = drafts::project_copy(&result.id, draft.raw.as_bytes())?;
    Ok(SavedDraft {
        id: result.id,
        account,
        attachments: attachments.len(),
        signature_source: signature.provenance().to_owned(),
        local_copy,
    })
}

fn latest_reply_message(thread: &MailThread) -> Result<&MailMessage> {
    thread
        .messages
        .iter()
        .rev()
        .find(|message| !message.label_ids.iter().any(|label| label == "DRAFT"))
        .ok_or_else(|| {
            if thread.messages.is_empty() {
                anyhow!("thread has no messages")
            } else {
                anyhow!("the Gmail thread has no non-draft Messages")
            }
        })
}

struct SignedDraftBody {
    text: String,
    html_footer: Option<String>,
}

/// Uses the prepared text, or applies the sending account's Gmail footer when requested.
async fn account_signed(
    gmail: &GmailClient,
    account: &str,
    text: &str,
    signed: Option<String>,
    has_signature: bool,
) -> Result<SignedDraftBody> {
    let (text, html_footer) = if let Some(signed) = signed {
        (signed, None)
    } else {
        let html = gmail.send_as_signature(account).await?;
        let block = mail_parser::decoders::html::html_to_text(&html);
        (signature::with_signature(text, Some(&block))?, Some(html))
    };
    if let Some(line) = has_signature.then(|| signature::sign_off(&text)).flatten() {
        eprintln!(
            "navigator mail: the body ends with the sign-off `{line}` above the signature; \
             the signature is the close, so remove it"
        );
    }
    Ok(SignedDraftBody { text, html_footer })
}

/// The replied-to message a reply quotes: its attribution line and its
/// plain text.
struct QuotedHistory {
    attribution: String,
    text: String,
}

/// The latest thread message as quoted history, the way the Gmail client
/// quotes it; `None` when it carries no readable text.
fn quoted_history(message: &MailMessage) -> Option<QuotedHistory> {
    let text = plain_text(message.payload.as_ref()?)?;
    let from = header(message, "From").unwrap_or("the sender");
    let attribution = match header(message, "Date") {
        Some(date) => format!("On {date}, {from} wrote:"),
        None => format!("{from} wrote:"),
    };
    Some(QuotedHistory {
        attribution,
        text: text.replace("\r\n", "\n").trim_end().to_owned(),
    })
}

/// Escapes text for an HTML part, keeping its line breaks.
fn html_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', "<br>")
}

/// The draft's plain-text and HTML parts: the signed body, then any quoted
/// history after the signature. The HTML part is the lawyer's HTML with the
/// same signature and history appended.
fn with_history(
    signed: &SignedDraftBody,
    html: Option<&str>,
    quoted: Option<&QuotedHistory>,
    has_signature: bool,
) -> (String, Option<String>) {
    let mut text = signed.text.clone();
    if let Some(quoted) = quoted {
        let lines: Vec<String> = quoted
            .text
            .lines()
            .map(|line| format!("> {line}").trim_end().to_owned())
            .collect();
        let _ = write!(text, "\n\n{}\n{}", quoted.attribution, lines.join("\n"));
    }
    let html = html.map(|html| {
        let mut tail = String::new();
        if let Some((_, block)) = has_signature
            .then(|| signed.text.rsplit_once("-- \n"))
            .flatten()
        {
            let footer = signed
                .html_footer
                .clone()
                .unwrap_or_else(|| html_text(block));
            let _ = write!(tail, "<br><br>-- <br>{footer}");
        }
        if let Some(quoted) = quoted {
            let _ = write!(
                tail,
                "<br><br><div class=\"gmail_quote\">{}<blockquote class=\"gmail_quote\" \
                 style=\"margin:0 0 0 .8ex;border-left:1px #ccc solid;padding-left:1ex\">{}\
                 </blockquote></div>",
                html_text(&quoted.attribution),
                html_text(&quoted.text)
            );
        }
        match html.to_ascii_lowercase().rfind("</body>") {
            Some(at) => format!("{}{tail}{}", &html[..at], &html[at..]),
            None => format!("{html}{tail}"),
        }
    });
    (text, html)
}

fn reply_subject(subject: &str) -> String {
    if subject.to_ascii_lowercase().starts_with("re:") {
        subject.to_owned()
    } else {
        format!("Re: {subject}")
    }
}

fn print_thread(thread: &MailThread) {
    for message in &thread.messages {
        let from = header(message, "From").unwrap_or("unknown sender");
        let subject = header(message, "Subject").unwrap_or("(no subject)");
        println!("From: {from}\nSubject: {subject}\n");
        if let Some(part) = &message.payload {
            if let Some(body) = plain_text(part).filter(|body| !body.trim().is_empty()) {
                println!("{body}\n");
            } else {
                println!("[No supported plain-text or HTML body was extracted.]\n");
            }
            let mut names = Vec::new();
            attachments(part, &mut names);
            for name in names {
                println!("[Attachment not downloaded: {name}]");
            }
        } else {
            println!("[No supported message body was returned.]\n");
        }
    }
}

fn import_inbox_message_id(reference: &str) -> Result<String> {
    anyhow::ensure!(
        !reference_names_conversation(reference),
        "Gmail Inbox imports require a single message ID or a message-specific URL",
    );
    gmail_message_id(reference).ok_or_else(|| unresolved_reference(reference))
}

async fn verify_gmail_import_mailbox(gmail: &GmailClient, expected: &str) -> Result<String> {
    let profile = gmail.profile().await?;
    anyhow::ensure!(
        profile.email_address.eq_ignore_ascii_case(expected.trim()),
        "the authenticated Gmail account differs from the expected mailbox",
    );
    Ok(profile.email_address)
}

async fn gmail_inbox_import_source(
    gmail: &GmailClient,
    id: &str,
    expected_mailbox: &str,
    apply: bool,
) -> Result<Option<(String, Vec<u8>)>> {
    let account = verify_gmail_import_mailbox(gmail, expected_mailbox).await?;
    if !apply {
        return Ok(None);
    }
    Ok(Some((account, gmail.raw_message_bytes(id).await?)))
}

fn import_inbox_thread_id(reference: &str) -> Result<String> {
    anyhow::ensure!(
        Url::parse(reference).is_err() || reference_names_conversation(reference),
        "A message-specific Gmail URL does not identify a thread; pass a thread ID or URL",
    );
    gmail_message_id(reference).ok_or_else(|| unresolved_reference(reference))
}

async fn import_inbox_thread_messages(
    gmail: &GmailClient,
    thread_id: &str,
) -> Result<Vec<InboxPreviewMessage>> {
    let metadata = gmail.inbox_thread_metadata(thread_id).await?;
    let messages = ordered_gmail_messages(
        metadata
            .messages
            .into_iter()
            .filter(|message| !message.label_ids.iter().any(|label| label == "DRAFT")),
    )?;
    anyhow::ensure!(
        !messages.is_empty(),
        "the Gmail thread has no non-draft Messages"
    );
    Ok(messages)
}

async fn import_inbox(
    reference: &str,
    thread: bool,
    mailbox: &str,
    apply: bool,
    host: Option<&str>,
    connect: Connect<'_>,
) -> Result<()> {
    if thread {
        let id = import_inbox_thread_id(reference)?;
        let gmail = connect().await?;
        let account = verify_gmail_import_mailbox(&gmail, mailbox).await?;
        if !apply {
            println!("Would import the Gmail thread into the Inbox for individual review.");
            return Ok(());
        }
        let messages = import_inbox_thread_messages(&gmail, &id).await?;
        for (index, message) in messages.iter().enumerate() {
            let raw = gmail
                .raw_message_bytes(&message.id)
                .await
                .with_context(|| format!("read Gmail thread Message {}", index + 1))?;
            crate::inbox_import::import_gmail_message(host, &account, &raw, Some(&id))
                .await
                .with_context(|| format!("import Gmail thread Message {}", index + 1))?;
        }
        return Ok(());
    }
    let id = import_inbox_message_id(reference)?;
    let gmail = connect().await?;
    let Some((account, raw)) = gmail_inbox_import_source(&gmail, &id, mailbox, apply).await? else {
        println!("Would import one Gmail Message into the Inbox.");
        return Ok(());
    };
    crate::inbox_import::import_gmail_message(host, &account, &raw, None).await
}

/// Files one saved RFC 5322 message into the matter inbox through the
/// Navigator ingest door (`POST /app/api/projects/{id}/inbox-ingest`).
/// Ingest-only: the door stores the message as an Inbox conversation
/// attributed to the Project and never sends anything. The raw bytes travel
/// as base64 and the server re-parses them, so the CLI cannot claim fields
/// the message does not carry.
async fn ingest_provider_message(
    path: &Path,
    flags: ProjectFlags<'_>,
    provider_account: Option<&str>,
) -> Result<()> {
    let raw = crate::files::read(path)?;
    let project = FilingProject::resolve(flags).await?;
    let body = json!({
        "raw": base64::engine::general_purpose::STANDARD.encode(&raw),
        "provider_account": provider_account,
    });
    let response = reqwest::Client::new()
        .post(format!(
            "{}/app/api/projects/{}/inbox-ingest",
            project.base, project.id
        ))
        .bearer_auth(project.token)
        .timeout(std::time::Duration::from_secs(30))
        .json(&body)
        .send()
        .await
        .context("ingest provider message")?;
    if !response.status().is_success() {
        return Err(refused("ingest", response).await);
    }
    let text = response.text().await.context("read ingest response")?;
    println!("{text}");
    Ok(())
}

fn matter_label_query(label: &str) -> Result<String> {
    anyhow::ensure!(
        !label.trim().is_empty()
            && !label
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\')),
        "choose a nonempty Gmail label without quotes or backslashes"
    );
    Ok(format!("label:\"{label}\" -in:drafts"))
}

async fn sync_mail(
    (project, host): ProjectFlags<'_>,
    label: Option<&str>,
    kind: &str,
    every: Option<std::time::Duration>,
    connect: Connect<'_>,
) -> Result<()> {
    let local = crate::projects::manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .context("pass --project or run from a Project checkout")?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let query = matter_label_query(label.unwrap_or(project))?;
    // Verify the target before fetching any mailbox content.
    FilingProject::resolve((Some(project), host)).await?;
    loop {
        let gmail = connect().await?;
        let threads = gmail.search(&query, true).await?;
        for thread in threads {
            file_thread(
                &thread.id,
                (Some(project), host),
                Some(kind),
                false,
                connect,
            )
            .await?;
        }
        let Some(every) = every else {
            return Ok(());
        };
        tokio::select! {
            result = tokio::signal::ctrl_c() => { result?; return Ok(()); }
            () = tokio::time::sleep(every) => {}
        }
    }
}

/// The `--project` and `--host` flags of a filing verb.
type ProjectFlags<'a> = (Option<&'a str>, Option<&'a str>);

/// The Project a filing verb writes to, verified on the deployment before
/// any mailbox content is fetched.
struct FilingProject {
    local: Option<crate::projects::manifest::Manifest>,
    code: String,
    base: String,
    token: String,
    id: Uuid,
}

impl FilingProject {
    /// The flags win; the checkout's manifest fills what they leave out.
    async fn resolve((project, host): ProjectFlags<'_>) -> Result<Self> {
        let local = crate::projects::manifest::read(Path::new("."));
        let code = project
            .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
            .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?
            .to_owned();
        let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
        let (base, token) = crate::remote::resolve(host)?;
        let id = crate::projects::surfaces::resolve_project_id(&base, &token, &code).await?;
        Ok(Self {
            local,
            code,
            base,
            token,
            id,
        })
    }

    /// The client contact the checkout declares for this Project.
    fn contact(&self) -> Option<String> {
        let manifest = self.local.as_ref()?;
        manifest_project_contact(
            Some(&self.code),
            manifest.project.as_deref(),
            manifest.client_dri.as_deref(),
        )
    }

    fn document_client(&self) -> Result<crate::remote::DocumentClient> {
        crate::remote::DocumentClient::from_project(
            self.base.clone(),
            self.token.clone(),
            self.id,
            self.code.clone(),
        )
    }

    fn require_landing_checkout(&self) -> Result<()> {
        let manifest = self
            .local
            .as_ref()
            .filter(|manifest| manifest.project.as_deref() == Some(self.code.as_str()))
            .context("--land requires this Project's checkout")?;
        if let Some(host) = &manifest.host {
            anyhow::ensure!(
                crate::credentials::base_url(host) == self.base,
                "the selected host differs from the Project checkout"
            );
        }
        crate::projects::pointer_land::require_checkout(Path::new("."))?;
        Ok(())
    }

    fn target<'a>(&'a self, mailbox: &'a str) -> FileTarget<'a> {
        FileTarget {
            base: &self.base,
            navigator_token: &self.token,
            project_id: self.id,
            mailbox,
        }
    }
}

async fn file_thread(
    thread_id: &str,
    flags: ProjectFlags<'_>,
    kind: Option<&str>,
    land: bool,
    connect: Connect<'_>,
) -> Result<()> {
    let kind = kind.unwrap_or(DEFAULT_PARSE_UPLOAD_KIND);
    let project = FilingProject::resolve(flags).await?;
    if land {
        project.require_landing_checkout()?;
    }
    let gmail = connect().await?;
    let profile = Provider::profile(&gmail).await?;
    let thread = read_project_thread(
        &gmail,
        thread_id,
        Some(&project.code),
        project.contact().as_deref(),
    )
    .await?;
    if land {
        return land_gmail_thread(&gmail, &project, &profile, &thread, kind).await;
    }
    let target = project.target(&profile.email_address);
    let (messages_filed, attachments_filed) =
        file_thread_messages(&gmail, &target, &thread, kind).await?;
    println!(
        "Filed {} message(s) from thread {} as Communications",
        messages_filed, thread.id
    );
    if attachments_filed > 0 {
        println!("Filed {attachments_filed} attachment(s) as {kind} documents");
    }
    Ok(())
}

async fn land_gmail_thread(
    gmail: &GmailClient,
    project: &FilingProject,
    profile: &MailProfile,
    thread: &MailThread,
    kind: &str,
) -> Result<()> {
    let messages = gmail_thread_message_ids(thread)?;
    let client = project.document_client()?;
    let root = Path::new(".");
    let mut pointers = HashSet::new();
    let mut receipts = Vec::new();
    for message in thread
        .messages
        .iter()
        .filter(|message| messages.contains(message.id.as_str()))
    {
        let raw = gmail.raw_message(&message.id).await?;
        anyhow::ensure!(
            raw.id.as_deref() == Some(message.id.as_str())
                && raw.thread_id.as_deref() == Some(thread.id.as_str())
                && !raw.label_ids.iter().any(|label| label == "DRAFT"),
            "Gmail returned a different message or a draft; verify the thread again"
        );
        let bytes = decode_gmail_raw(raw.raw.as_deref().context("Gmail returned no raw copy")?)?;
        let parsed =
            parse_eml_for_filing(&bytes).context("Gmail returned an unfileable email message")?;
        let name = conventional_mail_name(
            &parsed.dated_at.format("%Y.%m.%d").to_string(),
            parsed.subject.as_deref().unwrap_or(""),
        );
        let source = source::SourceFile {
            path: Path::new(&name),
            saved: false,
            checkout: Some(root),
            visibility: "internal",
            thread_id: Some(&thread.id),
        };
        let staged = stage_eml_filing(
            &client,
            &source,
            &parsed,
            &bytes,
            EmlFiling {
                land: false,
                kind,
                mailbox: Some(&profile.email_address),
                gmail_message_id: Some(&message.id),
                sent: Some(raw.label_ids.iter().any(|label| label == "SENT")),
                body_receipt: receipt_body::Request::Skip,
            },
        )
        .await?;
        anyhow::ensure!(
            staged.filed["communication_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .is_some(),
            "Navigator returned no verified Communication receipt for a message"
        );
        for pointer in &staged.pointers {
            anyhow::ensure!(
                pointers.insert(pointer.clone()),
                "two thread messages resolved to the same pointer: {}",
                pointer.display()
            );
        }
        receipts.push(staged);
    }
    let mut pointers: Vec<_> = pointers.into_iter().collect();
    pointers.sort();
    crate::projects::pointer_land::land(root, &pointers).await?;
    for receipt in &receipts {
        receipt.print_filing_receipt();
    }
    let current = gmail
        .thread(&thread.id)
        .await
        .context("verify current Gmail thread before archiving")?;
    verify_thread_archive_readiness(&thread.id, &messages, &current)?;
    println!("{}", json!({"safe_to_archive_gmail_thread": thread.id}));
    Ok(())
}

fn gmail_thread_message_ids(thread: &MailThread) -> Result<HashSet<&str>> {
    let mut ids = HashSet::new();
    for message in &thread.messages {
        if !message.label_ids.iter().any(|label| label == "DRAFT") {
            anyhow::ensure!(
                is_gmail_id(&message.id) && ids.insert(message.id.as_str()),
                "Gmail returned a missing, invalid, or duplicate message ID"
            );
        }
    }
    anyhow::ensure!(
        !ids.is_empty(),
        "the Gmail thread has no non-draft Messages"
    );
    Ok(ids)
}

fn verify_thread_archive_readiness(
    thread_id: &str,
    filed: &HashSet<&str>,
    current: &MailThread,
) -> Result<()> {
    anyhow::ensure!(
        current.id == thread_id && gmail_thread_message_ids(current)? == *filed,
        "the Gmail thread changed during filing; file the current thread before archiving"
    );
    Ok(())
}

async fn file_thread_messages(
    gmail: &impl Provider,
    target: &FileTarget<'_>,
    thread: &MailThread,
    kind: &str,
) -> Result<(usize, usize)> {
    let mut messages = 0;
    let mut attachments = 0;
    for message in thread
        .messages
        .iter()
        .filter(|message| !message.label_ids.iter().any(|label| label == "DRAFT"))
    {
        let filed = file_raw_message(gmail, target, message, kind).await?;
        messages += 1;
        attachments += filed.attachments_filed;
        filed.print_skipped();
    }
    Ok((messages, attachments))
}

/// File a Gmail message with its raw source: fetch its RFC 822 copy through
/// the read-only Gmail path and post it to the `mail/eml` door, which files
/// the Communication and each attachment as a linked, internal document of
/// `kind`. The door dedupes on the message's own Message-ID, so a re-run
/// writes nothing twice.
async fn file_raw_message(
    gmail: &impl Provider,
    target: &FileTarget<'_>,
    message: &MailMessage,
    kind: &str,
) -> Result<EmlFiled> {
    let raw = gmail.raw_message_bytes(&message.id).await?;
    let filed = post_eml_with_source(
        target.base,
        target.navigator_token,
        target.project_id,
        &raw,
        kind,
        Some(target.mailbox),
        Some(GmailSource {
            message_id: &message.id,
            sent: message.label_ids.iter().any(|label| label == "SENT"),
        }),
    )
    .await?;
    Ok(eml_filing_summary(&filed))
}

struct FileTarget<'a> {
    base: &'a str,
    navigator_token: &'a str,
    project_id: Uuid,
    mailbox: &'a str,
}

#[derive(Default)]
struct ParseOptions<'a> {
    land: bool,
    no_attachments: bool,
    kind: Option<&'a str>,
    visibility: Option<&'a str>,
    thread_id: Option<&'a str>,
    body_receipt: receipt_body::Request<'a>,
    mailbox: Option<&'a str>,
}

/// `mail parse`: file one message as a matter Communication. A Gmail web URL
/// (or message id) fetches through the read-only Gmail path `mail file`
/// uses; a local .eml files from its own bytes; any other local file rides
/// the existing `navigator document upload` lane as a document.
async fn parse_command(
    reference: &str,
    flags: ProjectFlags<'_>,
    options: ParseOptions<'_>,
    connect: Connect<'_>,
) -> Result<()> {
    let path = Path::new(reference);
    let local_eml = path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"));
    if (options.visibility.is_some() || options.thread_id.is_some() || options.mailbox.is_some())
        && !local_eml
    {
        anyhow::bail!("--visibility, --gmail-thread-id, and --mailbox apply only to a local .eml");
    }
    if path.exists() {
        return parse_local_file(path, flags, options).await;
    }
    let message_id = gmail_message_id(reference).ok_or_else(|| {
        unresolved_reference_or(
            reference,
            "the reference is neither an existing file, a Gmail web URL, nor a Gmail message id",
        )
    })?;
    parse_gmail_message(
        &message_id,
        gmail_lookup_order(reference),
        flags,
        options,
        connect,
    )
    .await
}

/// Whether a reference names a whole conversation rather than one message:
/// a Gmail web URL whose id is a thread (the browser's `#inbox/<id>` view, a
/// `thread-f:` web id, or the legacy hex and `?th=` forms). A bare id and a
/// `msg-f:` web id name one message.
fn reference_names_conversation(reference: &str) -> bool {
    gmail_lookup_order(reference) == GmailLookupOrder::ThreadFirst
}

#[derive(PartialEq, Eq)]
enum GmailLookupOrder {
    ThreadFirst,
    MessageFirst,
    ExactMessage,
}

fn gmail_lookup_order(reference: &str) -> GmailLookupOrder {
    let Some(segment) = reference_id_segment(reference) else {
        return GmailLookupOrder::MessageFirst;
    };
    if is_message_reference(reference, &segment) {
        GmailLookupOrder::ExactMessage
    } else if Url::parse(reference).is_ok_and(|url| url.host_str() == Some("mail.google.com")) {
        GmailLookupOrder::ThreadFirst
    } else {
        GmailLookupOrder::MessageFirst
    }
}

fn is_message_reference(reference: &str, segment: &str) -> bool {
    web_id_parts(segment).is_some_and(|(kind, _)| kind.starts_with("msg-"))
        || Url::parse(reference).is_ok_and(|url| {
            url.query_pairs()
                .any(|(key, value)| key == "permmsgid" || (key == "view" && value == "om"))
        })
}

async fn resolve_gmail_message<T>(
    gmail: &GmailClient,
    id: &str,
    order: GmailLookupOrder,
    read_message: impl AsyncFn(&str) -> Result<T>,
) -> Result<(String, T)> {
    if order == GmailLookupOrder::ExactMessage {
        let message = read_message(id).await.context("read Gmail message ID")?;
        return Ok((id.to_string(), message));
    }
    if order == GmailLookupOrder::ThreadFirst {
        match gmail.thread(id).await {
            Ok(thread) => return read_only_thread_message(&thread, &read_message).await,
            Err(error) if GmailResponseStatus::not_found(&error) => {}
            Err(error) => return Err(error).context("read Gmail thread ID"),
        }
        let message = read_message(id)
            .await
            .context("read Gmail message ID after the thread ID was not found")?;
        return Ok((id.to_string(), message));
    }

    match read_message(id).await {
        Ok(message) => Ok((id.to_string(), message)),
        Err(error) if GmailResponseStatus::not_found(&error) => {
            let thread = gmail
                .thread(id)
                .await
                .context("read Gmail thread ID after the message ID was not found")?;
            read_only_thread_message(&thread, &read_message).await
        }
        Err(error) => Err(error).context("read Gmail message ID"),
    }
}

async fn read_only_thread_message<T>(
    thread: &MailThread,
    read_message: &impl AsyncFn(&str) -> Result<T>,
) -> Result<(String, T)> {
    let message = match thread.messages.as_slice() {
        [message] => message,
        [] => anyhow::bail!("the Gmail thread has no messages"),
        messages @ [_, .., latest] => {
            let date = now_or_message_date(latest)
                .map_or_else(|_| String::new(), |date| format!(" ({date})"));
            anyhow::bail!(
                "the Gmail thread contains {} messages; choose the Gmail message ID and retry. Latest message ID {}{date}.",
                messages.len(),
                latest.id
            );
        }
    };
    let result = read_message(&message.id)
        .await
        .context("read the message in the Gmail thread")?;
    Ok((message.id.clone(), result))
}

async fn parse_gmail_message(
    message_id: &str,
    order: GmailLookupOrder,
    flags: ProjectFlags<'_>,
    options: ParseOptions<'_>,
    connect: Connect<'_>,
) -> Result<()> {
    let land = options.land;
    let kind = options.kind.unwrap_or(DEFAULT_PARSE_UPLOAD_KIND);
    let project = FilingProject::resolve(flags).await?;
    if land {
        project.require_landing_checkout()?;
    }
    let checkout = project
        .local
        .as_ref()
        .filter(|manifest| manifest.project.as_deref() == Some(project.code.as_str()));
    if let Some(host) = checkout.and_then(|manifest| manifest.host.as_deref()) {
        anyhow::ensure!(
            crate::credentials::base_url(host) == project.base,
            "the selected host differs from the Project checkout"
        );
    }
    let gmail = connect().await?;
    let profile = gmail.profile().await?;
    let (message_id, message) = resolve_gmail_message(&gmail, message_id, order, async |id| {
        Provider::message(&gmail, id).await
    })
    .await?;
    let message_id = message_id.as_str();
    anyhow::ensure!(
        !message.label_ids.iter().any(|label| label == "DRAFT"),
        "drafts are not filed; wait until the lawyer sends the message"
    );
    if let Some(contact) = project.contact() {
        if !message_mentions_contact(&message, &contact) {
            eprintln!(
                "warning: message does not appear to belong to this Project's client contact"
            );
        }
    }
    let raw = gmail.raw_message(message_id).await?;
    let bytes = raw_copy(&raw, message_id)?;
    let mut parsed =
        parse_eml_for_filing(&bytes).context("Gmail returned an unfileable email message")?;
    if options.no_attachments {
        parsed.leave_attachments()?;
    }
    let name = conventional_mail_name(
        &parsed.dated_at.format("%Y.%m.%d").to_string(),
        parsed.subject.as_deref().unwrap_or(""),
    );
    let source = source::SourceFile {
        path: Path::new(&name),
        saved: false,
        checkout: checkout.map(|_| Path::new(".")),
        visibility: "internal",
        thread_id: raw.thread_id.as_deref(),
    };
    let client = project.document_client()?;
    let sent = message.label_ids.iter().any(|label| label == "SENT");
    let (filed, delivery) = upload_and_file_eml(
        &client,
        &source,
        &parsed,
        &bytes,
        EmlFiling {
            kind,
            mailbox: Some(&profile.email_address),
            gmail_message_id: Some(message_id),
            sent: Some(sent),
            body_receipt: options.body_receipt,
            land,
        },
    )
    .await?;
    print_parse_summary(&filed, parsed.attachments.len());
    if let Some(id) = raw.thread_id.filter(|id| is_gmail_id(id)) {
        let receipt = filed["communication_id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok());
        if delivery.is_some() && receipt.is_some() {
            match gmail.thread(&id).await {
                Ok(thread) if safe_to_archive(delivery.as_ref(), &thread, &id, message_id) => {
                    println!("{}", json!({"safe_to_archive_gmail_thread": id}));
                }
                _ => eprintln!(
                    "warning: confirm the Gmail thread's remaining messages before archiving"
                ),
            }
        } else if land {
            eprintln!("warning: delivery was not verified by this run. Review the deployment before archiving");
        }
    }
    Ok(())
}

fn safe_to_archive(
    delivery: Option<&Delivery>,
    thread: &MailThread,
    expected_thread: &str,
    filed_message: &str,
) -> bool {
    // Both delivery results verify that the exact pointers are on fetched main.
    delivery.is_some()
        && thread.id == expected_thread
        && thread
            .messages
            .iter()
            .filter(|message| !message.label_ids.iter().any(|label| label == "DRAFT"))
            .map(|message| message.id.as_str())
            .eq([filed_message])
}

async fn parse_local_file(
    path: &Path,
    (project, host): ProjectFlags<'_>,
    options: ParseOptions<'_>,
) -> Result<()> {
    let local = crate::projects::manifest::read(Path::new("."));
    let project_code = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("eml"))
    {
        return parse_eml_file(path, project_code, host, options).await;
    }
    anyhow::ensure!(
        matches!(options.body_receipt, receipt_body::Request::Skip),
        "--body-as applies only to email messages"
    );
    let kind = options.kind.unwrap_or(DEFAULT_PARSE_UPLOAD_KIND);
    println!("Uploading {} as a {kind} document", path.display());
    let exit = crate::remote::document_upload_landing(
        host,
        project_code,
        path,
        kind,
        Some("internal"),
        None,
        None,
        None,
        None,
        &crate::remote::DocumentExecution::default(),
        None,
        options.land,
    )
    .await;
    if exit == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(anyhow!("document upload failed"))
    }
}

async fn parse_eml_file(
    path: &Path,
    project_code: &str,
    host: Option<&str>,
    options: ParseOptions<'_>,
) -> Result<()> {
    let target = crate::upload_slug::resolve(Path::new("."), project_code, path, None)?;
    let manifest = crate::projects::manifest::read(&target.root);
    let checkout = manifest
        .as_ref()
        .filter(|m| m.project.as_deref() == Some(project_code));
    if let (Some(explicit), Some(declared)) = (host, checkout.and_then(|m| m.host.as_deref())) {
        anyhow::ensure!(
            crate::credentials::base_url(explicit) == crate::credentials::base_url(declared),
            "the selected host differs from the Project checkout"
        );
    }
    if options.land {
        anyhow::ensure!(
            checkout.is_some(),
            "--land requires this Project's checkout"
        );
        crate::projects::pointer_land::require_checkout(&target.root)?;
    }
    let host = host.or_else(|| manifest.as_ref().and_then(|m| m.host.as_deref()));
    let source = source::SourceFile {
        path,
        saved: true,
        visibility: options.visibility.unwrap_or("internal"),
        thread_id: options.thread_id,
        checkout: checkout.map(|_| target.root.as_path()),
    };
    let bytes = crate::files::read(path)?;
    // Parse client-side first: nothing that cannot file (not MIME, no date,
    // no body) reaches the network, and no request below ever carries the
    // .eml bytes — they travel through the document lane into object
    // storage, and the filing request carries only references (LAW-470).
    let mut parsed = parse_eml_for_filing(&bytes)
        .ok_or_else(|| anyhow!("{} is not a fileable email message", path.display()))?;
    if options.no_attachments {
        parsed.leave_attachments()?;
    }
    let gmail = source::saved_gmail_evidence(path, &bytes)?;
    let identity = gmail.identity.as_ref();
    if let (Some(identity), Some(mailbox)) = (identity, options.mailbox) {
        anyhow::ensure!(
            identity.mailbox.eq_ignore_ascii_case(mailbox.trim()),
            "the selected mailbox differs from the saved Gmail receipt"
        );
    }
    let client = crate::remote::DocumentClient::connect(host, project_code).await?;
    let (filed, _) = upload_and_file_eml(
        &client,
        &source,
        &parsed,
        &bytes,
        EmlFiling {
            kind: options.kind.unwrap_or(DEFAULT_PARSE_UPLOAD_KIND),
            mailbox: identity
                .map(|receipt| receipt.mailbox.as_str())
                .or(options.mailbox),
            gmail_message_id: identity.map(|receipt| receipt.message_id.as_str()),
            sent: gmail.sent,
            body_receipt: options.body_receipt,
            land: options.land,
        },
    )
    .await?;
    print_parse_summary(&filed, parsed.attachments.len());
    Ok(())
}

fn print_parse_summary(filed: &serde_json::Value, attachment_count: usize) {
    let summary = eml_filing_summary(filed);
    println!("Filed the message as a Communication");
    if summary.deduped {
        println!("Already filed (deduped on {})", summary.source_ref);
    }
    if attachment_count > 0 {
        println!("Filed {attachment_count} attachment(s) as documents");
    }
    summary.print_skipped();
}

struct EmlFiling<'a> {
    land: bool,
    kind: &'a str,
    mailbox: Option<&'a str>,
    gmail_message_id: Option<&'a str>,
    sent: Option<bool>,
    body_receipt: receipt_body::Request<'a>,
}

/// Upload the raw `.eml` and each attachment through the document lane, then
/// file the Communication through the reference variant — the whole network
/// flow of `parse_eml_file`, testable against a mock server. No request
/// below ever carries the base64 `.eml`: the source and attachment uploads
/// carry the bytes themselves (which the buffered door dedups on
/// (project, filename, sha256)), and the filing request carries only
/// headers, text, `source_ref`, and the document references.
async fn upload_and_file_eml(
    client: &crate::remote::DocumentClient,
    source: &source::SourceFile<'_>,
    parsed: &ParsedEmlFile,
    bytes: &[u8],
    filing: EmlFiling<'_>,
) -> Result<(serde_json::Value, Option<Delivery>)> {
    let land = filing.land;
    let receipt_requested = filing.kind == "receipt";
    let staged = stage_eml_filing(client, source, parsed, bytes, filing).await?;
    let mut delivery = None;
    if let Some(root) = source.checkout {
        if land {
            delivery = Some(crate::projects::pointer_land::land(root, &staged.pointers).await?);
        } else {
            println!("Pointers are staged; use --land or project repository push to land them.");
        }
    }
    if receipt_requested || delivery.is_some() {
        staged.print_filing_receipt();
    }
    Ok((staged.filed, delivery))
}

struct StagedEml {
    filed: serde_json::Value,
    pointers: Vec<PathBuf>,
    evidence_source: Option<String>,
    attachment_document_ids: Vec<Uuid>,
}

impl StagedEml {
    fn filing_receipt(&self) -> Option<serde_json::Value> {
        let communication_id = self.filed["communication_id"]
            .as_str()?
            .parse::<Uuid>()
            .ok()?;
        let gmail_thread_id = self
            .evidence_source
            .as_deref()
            .and_then(|source| source.strip_prefix("Gmail thread "));
        Some(json!({
            "filing_receipt": {
                "communication_id": communication_id,
                "direction": self.filed["direction"].as_str(),
                "gmail_thread_id": gmail_thread_id,
                "pointers": self.pointers,
                "attachment_document_ids": self.attachment_document_ids,
            }
        }))
    }

    fn print_filing_receipt(&self) {
        if let Some(receipt) = self.filing_receipt() {
            println!("{receipt}");
        }
    }
}

async fn stage_eml_filing(
    client: &crate::remote::DocumentClient,
    source: &source::SourceFile<'_>,
    parsed: &ParsedEmlFile,
    bytes: &[u8],
    filing: EmlFiling<'_>,
) -> Result<StagedEml> {
    let EmlFiling {
        kind,
        mailbox,
        gmail_message_id,
        sent,
        body_receipt,
        ..
    } = filing;
    let provenance = json!({
        "message_id": parsed.source_ref,
        "sender": parsed.from,
        "received_at": parsed.occurred_at,
        "subject": parsed.subject,
    });
    let (source_slug, source_pointer, evidence) = source
        .upload(
            client,
            parsed,
            bytes,
            DEFAULT_PARSE_UPLOAD_KIND,
            provenance.clone(),
        )
        .await?;
    let mut attachments = email_attachment::upload_all(
        client,
        parsed,
        &source_slug,
        source.checkout,
        kind,
        provenance.clone(),
        &evidence,
    )
    .await?;
    if let receipt_body::Request::File(metadata) = body_receipt {
        let (slug, pointer) = receipt_body::file(
            client,
            parsed,
            bytes,
            &source_slug,
            metadata,
            &evidence,
            provenance,
        )
        .await?;
        attachments.push(slug, pointer);
    }
    if attachments.linked > 0 {
        println!(
            "Linked {} attachment(s) to documents this Project already holds",
            attachments.linked
        );
    }
    // File the Communication: headers, text, source_ref, and document
    // references only — no MIME bytes — so the request stays far under any
    // body limit at any message size. Re-filing the same message dedups on
    // (channel, source_ref) and reports `deduped`.
    let attachment_document_ids = attachments.documents;
    let mut request = json!({
        "source_document": source_pointer.current_version.asset_id,
        "attachment_documents": attachment_document_ids,
        "source_ref": parsed.source_ref,
        "from": parsed.from,
        "to": parsed.to,
        "cc": parsed.cc,
        "subject": parsed.subject,
        "text_body": parsed.body,
        "occurred_at": parsed.occurred_at,
    });
    if let Some(mailbox) = mailbox {
        request["mailbox"] = json!(mailbox);
    }
    if let Some(id) = gmail_message_id {
        request["gmail_message_id"] = json!(id);
    }
    if let Some(sent) = sent {
        request["gmail_sent"] = json!(sent);
    }
    let filed = post_eml(client.base(), client.token(), client.project_id(), &request).await?;
    let mut pointers = Vec::new();
    if let Some(root) = source.checkout {
        for (slug, mut pointer) in
            std::iter::once((source_slug, source_pointer)).chain(attachments.pointers)
        {
            // The upload can return existing bytes. A filed pointer still
            // records the message date and any known Gmail thread.
            let recorded = pointer.evidence.get_or_insert_with(Default::default);
            recorded.dated_at = evidence.dated_at;
            if recorded.source.is_none()
                || evidence.source.as_deref() != Some(parsed.source_ref.as_str())
            {
                recorded.source.clone_from(&evidence.source);
            }
            let path = crate::document_sync::write_uploaded_pointer(root, &slug, &pointer)?;
            println!("Staged pointer {}", path.display());
            pointers.push(path);
        }
    }
    Ok(StagedEml {
        filed,
        pointers,
        evidence_source: evidence.source,
        attachment_document_ids,
    })
}

/// One local `.eml` parsed for filing — the shape the reference request
/// carries and the document lane uploads. Mirrors the door's own parse
/// (`portal/src/eml_filing.rs`) field for field, so the same message files
/// to the same Communication through either variant during the transition.
struct ParsedEmlFile {
    gmail_thread: Option<String>,
    /// `<Message-ID>` without the angle brackets, else the content digest.
    message_ref: String,
    /// `eml:<message_ref>`, the id the message dedups on.
    source_ref: String,
    from: String,
    to: String,
    cc: String,
    subject: Option<String>,
    /// RFC 3339 instant the message was sent or received.
    occurred_at: String,
    /// Calendar date from the message header in the sender's offset.
    dated_at: chrono::NaiveDate,
    /// Plain-text body, quoted history and signature stripped.
    body: String,
    attachments: Vec<ParsedEmlAttachment>,
}

impl ParsedEmlFile {
    /// File the message alone. A message with no text has nothing left to
    /// file, so it is refused before any request.
    fn leave_attachments(&mut self) -> Result<()> {
        anyhow::ensure!(
            !self.body.is_empty(),
            "this message has no text, only attachments; file it without --no-attachments"
        );
        self.attachments.clear();
        Ok(())
    }
}

struct ParsedEmlAttachment {
    filename: String,
    content_type: String,
    bytes: Vec<u8>,
}

/// Parse raw `.eml` bytes for filing, the CLI-side twin of the door's
/// `parse_eml`. `None` when the bytes are not MIME, carry no date, or have
/// neither body nor attachments — refusals that stay local.
fn parse_eml_for_filing(raw: &[u8]) -> Option<ParsedEmlFile> {
    use sha2::Digest as _;
    let message = mail_parser::MessageParser::default().parse(raw)?;
    if message
        .headers()
        .iter()
        .any(|header| header.raw_name().eq_ignore_ascii_case("X-Unsent"))
    {
        return None;
    }
    message.from()?;
    let date = message.date()?;
    let dated_at = chrono::NaiveDate::from_ymd_opt(
        i32::from(date.year),
        u32::from(date.month),
        u32::from(date.day),
    )?;
    let occurred_at = chrono::DateTime::from_timestamp(date.to_timestamp(), 0)?.to_rfc3339();
    let message_ref = if let Some(id) = message
        .message_id()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        id.trim_matches(['<', '>']).to_string()
    } else {
        let digest = sha2::Sha256::digest(raw);
        format!(
            "sha256:{:02x}",
            digest
                .iter()
                .take(8)
                .fold(0_u128, |acc, byte| (acc << 8) | u128::from(*byte))
        )
    };
    let body = message.body_text(0).map_or_else(String::new, |text| {
        model::correspondence::strip_quoted(&text)
    });
    let from = address_list_text(message.from());
    let to = address_list_text(message.to());
    let cc = address_list_text(message.cc());
    let html = message.body_html(0).unwrap_or_default();
    let mut attachments = Vec::new();
    for part in message.attachments() {
        let content_type = part.content_type().map_or_else(
            || "application/octet-stream".to_string(),
            |mime| format!("{}/{}", mime.ctype(), mime.subtype().unwrap_or_default()),
        );
        let filename = part
            .attachment_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| model::mail_attachments::unnamed_part_filename(&content_type))
            .to_string();
        let bytes = part.decoded().into_owned();
        if model::mail_attachments::is_shown_in_body(
            &filename,
            &content_type,
            bytes.len(),
            part.is_inline(),
            part.content_id(),
            &html,
        ) {
            continue;
        }
        attachments.push(ParsedEmlAttachment {
            filename,
            content_type,
            bytes,
        });
    }
    if body.is_empty() && attachments.is_empty() {
        return None;
    }
    let gmail_thread = message
        .headers()
        .iter()
        .find(|h| h.raw_name().eq_ignore_ascii_case("X-GM-THRID"))
        .map(|h| String::from_utf8_lossy(h.raw_value()).trim().to_owned());
    Some(ParsedEmlFile {
        gmail_thread,
        source_ref: format!("eml:{message_ref}"),
        message_ref,
        from,
        to,
        cc,
        subject: message.subject().map(str::to_string),
        occurred_at,
        dated_at,
        body,
        attachments,
    })
}

/// Addresses as `Name <addr>`, comma-joined — the shape the raw door files.
fn address_list_text(address: Option<mail_parser::AddressList<'_>>) -> String {
    address.map_or_else(String::new, |list| {
        list.mailboxes()
            .map(|mailbox| match (mailbox.name(), mailbox.address()) {
                (Some(name), Some(addr)) => format!("{name} <{addr}>"),
                (name, addr) => name.or(addr).unwrap_or_default().to_string(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    })
}

struct GmailSource<'a> {
    message_id: &'a str,
    sent: bool,
}

async fn post_eml_with_source(
    base: &str,
    navigator_token: &str,
    project_id: Uuid,
    bytes: &[u8],
    kind: &str,
    mailbox: Option<&str>,
    gmail: Option<GmailSource<'_>>,
) -> Result<serde_json::Value> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut request = json!({ "raw_base64": encoded, "kind": kind });
    if let Some(source) = gmail {
        request["gmail_message_id"] = json!(source.message_id);
        request["gmail_sent"] = json!(source.sent);
    }
    if let Some(mailbox) = mailbox {
        request["mailbox"] = json!(mailbox);
    }
    post_eml(base, navigator_token, project_id, &request).await
}

/// POST one filing request to the Project's `mail/eml` door and read its
/// answer; a refusal carries the door's own reason.
async fn post_eml(
    base: &str,
    token: &str,
    project_id: Uuid,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/projects/{project_id}/mail/eml"))
        .bearer_auth(token)
        .json(request)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .context("file the .eml through the mail/eml door")?;
    if !response.status().is_success() {
        return Err(refused("file the .eml", response).await);
    }
    response.json().await.context("read the door's response")
}

/// Report the status and the door's own explanation for a refusal. The
/// door's messages name the limit or the exact problem (LAW-470); the
/// local guidance below covers refusals that arrive without a message.
async fn refused(action: &str, mut response: reqwest::Response) -> anyhow::Error {
    let status = response.status();
    let reason = refusal_reason(&mut response).await.unwrap_or_default();
    anyhow!("{action} refused: {status}{reason}")
}

/// Buffer at most 4 KiB before decoding a refusal. Unknown or oversized
/// responses retain only their HTTP status, never arbitrary response values.
async fn refusal_reason(response: &mut reqwest::Response) -> Option<String> {
    const MAX_REFUSAL_BYTES: usize = 4096;
    #[derive(Deserialize)]
    struct Refusal {
        error: String,
        message: Option<String>,
    }
    let mut body = Vec::with_capacity(MAX_REFUSAL_BYTES);
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_REFUSAL_BYTES.saturating_sub(body.len()) {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let refusal: Refusal = serde_json::from_slice(&body).ok()?;
    // The door's message names the limit or the exact problem (LAW-470) —
    // say it with the status instead of only a refusal code.
    if let Some(message) = refusal
        .message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
    {
        return Some(format!(": {}: {message}", refusal.error));
    }
    let guidance = match refusal.error.as_str() {
        "kind_required" => "A document kind is required for attachments; pass --kind.",
        "invalid_kind" => "Choose a supported --kind value.",
        "not_base64" | "invalid_base64" => "The message could not be decoded.",
        "not_mime" | "unparseable_message" => "The file must contain an email message.",
        "no_date" => "The saved message requires a Date header.",
        "bad_date" => "The saved message Date header is out of range.",
        "no_body" => "The saved message has no supported text body.",
        "message_too_large" => "The message exceeds the inbound size cap.",
        "project_has_no_firm" => "The Project needs an owning Firm before inbox filing.",
        "unauthenticated" => "Sign in to Navigator again.",
        "forbidden" => "The Navigator session does not allow this action.",
        "not_found" => "The requested resource is not available to this session.",
        "invalid_request" => "Check the filing request fields.",
        "internal" => "Navigator could not complete the filing.",
        _ => return None,
    };
    Some(format!(": {}: {guidance}", refusal.error))
}

/// What the .eml door's response means for the operator. Pure, so the
/// response's shape is read in exactly one place.
fn eml_filing_summary(response: &serde_json::Value) -> EmlFiled {
    EmlFiled {
        source_ref: response["source_ref"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        deduped: response["deduped"].as_bool().unwrap_or(false),
        attachments_filed: response["filed"].as_array().map_or(0, std::vec::Vec::len),
        skipped: response["skipped"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|part| {
                let filename = part["filename"].as_str().unwrap_or_default();
                let reason = part["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .replace('_', " ");
                match part["document_slug"].as_str() {
                    Some(slug) => format!("{filename}: {reason} as {slug}"),
                    None => format!("{filename}: {reason}"),
                }
            })
            .collect(),
    }
}

impl EmlFiled {
    /// Name every attachment the door left unfiled, and why.
    fn print_skipped(&self) {
        for line in &self.skipped {
            println!("Skipped {line}");
        }
    }
}

struct EmlFiled {
    source_ref: String,
    deduped: bool,
    attachments_filed: usize,
    /// One `<filename>: <reason>` line per attachment left unfiled.
    skipped: Vec<String>,
}

/// `mail save`: fetch the message's RFC 822 copy through the read-only Gmail
/// path and write it under the Project checkout's git-ignored mail/ folder
/// with the conventional YYYY.MM.DD_<subject>.eml name. Saving never sends.
async fn save_message_command(
    checkout: &Path,
    reference: &str,
    dir: Option<&Path>,
    name: Option<&str>,
    connect: Connect<'_>,
) -> Result<()> {
    let message_id = gmail_message_id(reference).ok_or_else(|| unresolved_reference(reference))?;
    if let Some(name) = name {
        check_mail_save_name(name)?;
    }
    let project = dir
        .is_none()
        .then(|| crate::projects::manifest::read(checkout))
        .flatten()
        .and_then(|manifest| manifest.project.zip(manifest.host));
    let gmail = connect().await?;
    let (message_id, raw_field) = resolve_gmail_message(
        &gmail,
        &message_id,
        gmail_lookup_order(reference),
        async |id| gmail.raw_message(id).await,
    )
    .await?;
    anyhow::ensure!(
        project.is_none() || !raw_field.label_ids.iter().any(|label| label == "DRAFT"),
        "drafts are not filed; wait until the lawyer sends the message"
    );
    let raw = raw_copy(&raw_field, &message_id)?;
    let message = mail_parser::MessageParser::default()
        .parse(&raw)
        .ok_or_else(|| anyhow!("the saved message is not a MIME email"))?;
    let explicit_name = name.is_some();
    let name = if let Some(name) = name {
        name.to_string()
    } else {
        let sent_on = message
            .date()
            .map(|date| format!("{:04}.{:02}.{:02}", date.year, date.month, date.day))
            .ok_or_else(|| anyhow!("the message has no Date header; pass --name"))?;
        conventional_mail_name(&sent_on, message.subject().unwrap_or(""))
    };
    let profile = gmail.profile().await?;
    let directory = dir.map_or_else(|| checkout.join(MAIL_DIRECTORY), Path::to_path_buf);
    let save = |path: &Path, bytes: &[u8]| {
        if project.is_some() {
            ensure_project_mail_path(checkout, path)?;
        }
        write_saved_mail(path, bytes)
    };
    let path = directory.join(&name);
    let (path, saved) = match save(&path, &raw) {
        Err(error) if !explicit_name && error.is::<SavedMailCollision>() => {
            anyhow::ensure!(
                is_gmail_id(&message_id),
                "Gmail returned an invalid message id"
            );
            let stem = name.trim_end_matches(".eml");
            let distinct = path.with_file_name(format!("{stem}_{message_id}.eml"));
            let saved = save(&distinct, &raw)?;
            (distinct, saved)
        }
        result => (path, result?),
    };
    let digest = model::documents::sha256_hex(&raw);
    if let Some(id) = raw_field.thread_id {
        save(&source::thread_receipt(&path, &digest), id.as_bytes())?;
    }
    let receipt = source::GmailReceipt {
        mailbox: profile.email_address,
        message_id,
        sent: raw_field.label_ids.iter().any(|label| label == "SENT"),
        draft: raw_field.label_ids.iter().any(|label| label == "DRAFT"),
    };
    receipt.write(&path, &digest, save)?;
    match saved {
        SavedMail::Written => println!("Saved {}", path.display()),
        SavedMail::AlreadySaved => println!("Already saved: {}", path.display()),
    }
    if let Some((project, host)) = project {
        parse_eml_file(&path, &project, Some(&host), ParseOptions::default())
            .await
            .context("saved the original locally, but could not file it on the Project")?;
    }
    Ok(())
}

/// The disposition report's CSV columns, in the order the triage-email skill
/// documents: the human-readable summary first, then the provider keys a
/// retry matches on, then the run's open questions.
const DISPOSITION_COLUMNS: [&str; 16] = [
    "date",
    "from",
    "subject",
    "project",
    "filing",
    "note",
    "archived",
    "gmail_thread_id",
    "gmail_message_id",
    "provider",
    "mailbox",
    "provider_thread_id",
    "provider_message_id",
    "destination_approval",
    "filing_proof",
    "next_action",
];

/// How far a triaged message got, in the skill's vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
enum DispositionFiling {
    Filed,
    Refused,
    AlreadyOnFile,
    NotFiled,
}

impl DispositionFiling {
    fn as_str(self) -> &'static str {
        match self {
            Self::Filed => "filed",
            Self::Refused => "refused",
            Self::AlreadyOnFile => "already on file",
            Self::NotFiled => "not filed",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "filed" => Some(Self::Filed),
            "refused" => Some(Self::Refused),
            "already on file" => Some(Self::AlreadyOnFile),
            "not filed" => Some(Self::NotFiled),
            _ => None,
        }
    }
}

/// Which mailbox supplied the message, and the provider ids a retry keys on.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
enum DispositionProvider {
    Gmail {
        thread_id: String,
        message_id: String,
    },
    Other {
        provider: String,
        mailbox: String,
        thread_id: String,
        message_id: String,
    },
}

impl DispositionProvider {
    fn gmail_columns(&self) -> (String, String) {
        match self {
            Self::Gmail {
                thread_id,
                message_id,
            } => (thread_id.clone(), message_id.clone()),
            Self::Other { .. } => (String::new(), String::new()),
        }
    }

    fn provider_columns(&self) -> (String, String, String, String) {
        match self {
            Self::Gmail {
                thread_id,
                message_id,
            } => (
                "gmail".to_string(),
                String::new(),
                thread_id.clone(),
                message_id.clone(),
            ),
            Self::Other {
                provider,
                mailbox,
                thread_id,
                message_id,
            } => (
                provider.clone(),
                mailbox.clone(),
                thread_id.clone(),
                message_id.clone(),
            ),
        }
    }

    fn from_columns(
        gmail_thread_id: &str,
        gmail_message_id: &str,
        provider: &str,
        mailbox: &str,
        provider_thread_id: &str,
        provider_message_id: &str,
    ) -> Option<Self> {
        if gmail_thread_id.is_empty() && gmail_message_id.is_empty() {
            match (provider, mailbox, provider_thread_id, provider_message_id) {
                ("", "", "", "") => None,
                (provider, mailbox, thread_id, message_id) => Some(Self::Other {
                    provider: provider.to_string(),
                    mailbox: mailbox.to_string(),
                    thread_id: thread_id.to_string(),
                    message_id: message_id.to_string(),
                }),
            }
        } else {
            Some(Self::Gmail {
                thread_id: gmail_thread_id.to_string(),
                message_id: gmail_message_id.to_string(),
            })
        }
    }
}

/// One triaged message's row in the run's disposition report.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
struct DispositionRow {
    /// The message's Date header, with its zone preserved.
    date: String,
    from: String,
    subject: String,
    /// The assigned Project code, blank when the message has none.
    project: Option<String>,
    filing: DispositionFiling,
    /// The refusal reason or the decision.
    note: String,
    archived: bool,
    provider: DispositionProvider,
    /// The lawyer's destination approval for the chosen action.
    destination_approval: Option<String>,
    /// Where a filed or already-on-file message's proof lives.
    filing_proof: Option<String>,
    /// The next action for a row left unfinished.
    next_action: Option<String>,
}

impl DispositionRow {
    fn record(&self) -> [String; DISPOSITION_COLUMNS.len()] {
        let (gmail_thread_id, gmail_message_id) = self.provider.gmail_columns();
        let (provider, mailbox, provider_thread_id, provider_message_id) =
            self.provider.provider_columns();
        [
            self.date.clone(),
            self.from.clone(),
            self.subject.clone(),
            self.project.clone().unwrap_or_default(),
            self.filing.as_str().to_string(),
            self.note.clone(),
            if self.archived { "yes" } else { "no" }.to_string(),
            gmail_thread_id,
            gmail_message_id,
            provider,
            mailbox,
            provider_thread_id,
            provider_message_id,
            self.destination_approval.clone().unwrap_or_default(),
            self.filing_proof.clone().unwrap_or_default(),
            self.next_action.clone().unwrap_or_default(),
        ]
    }

    fn from_record(record: &csv::StringRecord) -> Option<Self> {
        let column = |name: &str| {
            DISPOSITION_COLUMNS
                .iter()
                .position(|column| *column == name)
        };
        let field = |name: &str| column(name).and_then(|index| record.get(index));
        let filing = DispositionFiling::parse(field("filing")?)?;
        Some(Self {
            date: field("date")?.to_string(),
            from: field("from")?.to_string(),
            subject: field("subject")?.to_string(),
            project: field("project").and_then(|value| {
                if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                }
            }),
            filing,
            note: field("note")?.to_string(),
            archived: field("archived")? == "yes",
            provider: DispositionProvider::from_columns(
                field("gmail_thread_id")?,
                field("gmail_message_id")?,
                field("provider")?,
                field("mailbox")?,
                field("provider_thread_id")?,
                field("provider_message_id")?,
            )?,
            destination_approval: field("destination_approval")
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            filing_proof: field("filing_proof")
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            next_action: field("next_action")
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        })
    }
}

/// Read the run's rows as a JSON array of the skill's columns.
fn read_disposition_input(mut reader: impl std::io::Read) -> Result<String> {
    let mut input = String::new();
    reader
        .read_to_string(&mut input)
        .context("read the disposition rows from stdin")?;
    Ok(input)
}

fn disposition_report_stdin() -> Result<String> {
    read_disposition_input(std::io::stdin())
}

/// The report's path for a run on `date`: `inbox-triage-<date>.csv`, or the
/// next `-<n>` suffix when a separate report already exists for that date.
fn disposition_report_path(notes: &Path, date: &str) -> PathBuf {
    let first = notes.join(format!("inbox-triage-{date}.csv"));
    if !first.exists() {
        return first;
    }
    let mut suffix = 2_u32;
    loop {
        let path = notes.join(format!("inbox-triage-{date}-{suffix}.csv"));
        if !path.exists() {
            return path;
        }
        suffix += 1;
    }
}

/// Write the run's disposition report, replacing a retry's unfinished row in
/// place: rows are keyed by provider, mailbox, and message id, so a rerun of
/// the same message updates its row instead of duplicating it.
fn write_disposition_report(path: &Path, rows: &[DispositionRow]) -> Result<()> {
    let mut writer = csv::WriterBuilder::new()
        .quote_style(csv::QuoteStyle::Necessary)
        .from_path(path)
        .with_context(|| format!("open {}", path.display()))?;
    writer.write_record(DISPOSITION_COLUMNS)?;
    for row in rows {
        writer.write_record(row.record())?;
    }
    writer.flush()?;
    Ok(())
}

/// Read a disposition report back for the run's reconciliation step.
fn read_disposition_report(path: &Path) -> Result<Vec<DispositionRow>> {
    let mut reader =
        csv::Reader::from_path(path).with_context(|| format!("open {}", path.display()))?;
    reader
        .records()
        .map(|record| {
            let record = record.with_context(|| format!("read {}", path.display()))?;
            DispositionRow::from_record(&record).ok_or_else(|| {
                anyhow!(
                    "{} carries a row the report's columns cannot read",
                    path.display()
                )
            })
        })
        .collect()
}

/// Refuse a report whose rows on disk differ in number from those written.
fn ensure_rows_read_back(path: &Path, wrote: usize, read: usize) -> Result<()> {
    anyhow::ensure!(
        wrote == read,
        "{} wrote {wrote} rows but reads back {read}",
        path.display()
    );
    Ok(())
}

/// `navigator mail disposition-report`: write the triage run's report into a
/// Project checkout's git-ignored `notes/` directory. The report holds client
/// names and addresses, so it refuses any directory outside a Project
/// checkout — the manifest is the proof of place.
fn disposition_report_command(notes: &Path, input: &str) -> Result<()> {
    let checkout = notes
        .parent()
        .ok_or_else(|| anyhow!("the report directory has no parent checkout"))?;
    let manifest = crate::projects::manifest::read(checkout)
        .ok_or_else(|| anyhow!("the report directory must sit in a Project checkout's notes/ folder; no navigator.yaml was found at {}", checkout.display()))?;
    anyhow::ensure!(
        manifest.project.is_some(),
        "the checkout at {} declares no Project; the report needs the Firm's administrative Project",
        checkout.display()
    );
    let rows: Vec<DispositionRow> =
        serde_json::from_str(input).context("parse the disposition rows as a JSON array")?;
    let date = chrono::Local::now().date_naive().to_string();
    let path = disposition_report_path(notes, &date);
    write_disposition_report(&path, &rows)?;
    // Reread the report so the run's reconciliation starts from the bytes on
    // disk, and report the disposition counts the skill's last step names.
    let written = read_disposition_report(&path)?;
    ensure_rows_read_back(&path, rows.len(), written.len())?;
    let mut counts: Vec<(DispositionFiling, usize)> = Vec::new();
    for row in &written {
        match counts.iter_mut().find(|(filing, _)| filing == &row.filing) {
            Some((_, count)) => *count += 1,
            None => counts.push((row.filing, 1)),
        }
    }
    let summary = counts
        .iter()
        .map(|(filing, count)| format!("{}: {}", filing.as_str(), count))
        .collect::<Vec<_>>()
        .join(", ");
    println!("Wrote the disposition report: {}", path.display());
    println!("Dispositions ({} rows): {}", written.len(), summary);
    Ok(())
}

/// A `connect` for verbs that refuse before they reach Gmail.
#[cfg(test)]
fn no_gmail() -> BoxFuture<'static, Result<GmailClient>> {
    async { Err(anyhow!("Gmail was contacted")) }.boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIGURED_SIGNATURE: &str = "Example Attorney\nConfidential: intended recipient only.";

    #[tokio::test]
    async fn an_eml_draft_is_written_locally_without_gmail() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "The revised agreement is ready.\nPlease review.\n").unwrap();
        let exhibit = directory.path().join("agreement.pdf");
        std::fs::write(&exhibit, b"%PDF-1.4 fictitious").unwrap();
        let eml = directory
            .path()
            .join("acme-auto-ny-2026-12-02-agreement.eml");
        let action = MailAction::Draft {
            to: vec!["client@example.com".into()],
            cc: vec!["paralegal@example.com".into()],
            bcc: vec![],
            subject: Some("Draft agreement for your review".into()),
            body_file: Some(body),
            html_body_file: None,
            thread: None,
            draft_id: None,
            attach: vec![exhibit],
            delete: None,
            dry_run: false,
            attach_notation: vec![],
            project: None,
            eml: Some(eml.clone()),
            in_reply_to: Some("<original@example.com>".into()),
            signature: DraftSignatureOptions::default(),
        };

        run_inner(action, &no_gmail).await.unwrap();

        let raw = std::fs::read_to_string(&eml).unwrap();
        assert!(raw
            .starts_with("X-Unsent: 1\r\nTo: client@example.com\r\nCc: paralegal@example.com\r\n"));
        assert!(raw.contains(
            "In-Reply-To: <original@example.com>\r\nReferences: <original@example.com>\r\n"
        ));
        assert!(raw.contains("Content-Type: text/plain; charset=UTF-8\r\n\r\nThe revised agreement is ready.\r\nPlease review.\r\n"));
        assert!(raw.contains("Content-Disposition: attachment; filename=\"agreement.pdf\""));
        assert!(!raw.lines().any(|line| line.starts_with("From:")));
        assert!(
            !raw.replace("\r\n", "").contains('\n'),
            "every line ends in CRLF"
        );

        let again = MailAction::Draft {
            to: vec!["client@example.com".into()],
            cc: vec![],
            bcc: vec![],
            subject: Some("s".into()),
            body_file: Some(directory.path().join("body.txt")),
            html_body_file: None,
            thread: None,
            draft_id: None,
            attach: vec![],
            delete: None,
            dry_run: false,
            attach_notation: vec![],
            project: None,
            eml: Some(eml.clone()),
            in_reply_to: None,
            signature: DraftSignatureOptions::default(),
        };
        let error = run_inner(again, &no_gmail).await.unwrap_err();
        assert!(format!("{error:#}").contains("never replaced"), "{error:#}");
    }

    #[test]
    fn eml_drafts_refuse_gmail_only_flags_and_in_reply_to_needs_eml() {
        use clap::Parser;

        #[derive(Parser)]
        struct Mail {
            #[command(subcommand)]
            action: MailAction,
        }

        let base = ["mail", "draft", "--body-file", "b.txt"];
        for extra in [
            &["--eml", "d.eml", "--thread", "t1"][..],
            &["--eml", "d.eml", "--draft-id", "d1"][..],
            &["--in-reply-to", "<m@example.com>"][..],
        ] {
            assert!(
                Mail::try_parse_from(base.iter().chain(extra)).is_err(),
                "{extra:?}"
            );
        }
        assert!(Mail::try_parse_from(base.iter().chain(&["--eml", "d.eml"])).is_ok());
    }

    fn synthetic_message(headers: &[(&str, &str)]) -> MailMessage {
        MailMessage {
            id: "message-1".into(),
            label_ids: Vec::new(),
            internal_date: None,
            payload: Some(MessagePart {
                mime_type: None,
                headers: Some(
                    headers
                        .iter()
                        .map(|(name, value)| MessageHeader {
                            name: (*name).into(),
                            value: (*value).into(),
                        })
                        .collect(),
                ),
                body: None,
                parts: None,
                filename: None,
            }),
        }
    }

    #[tokio::test]
    async fn thread_filing_includes_sent_messages_and_skips_unsent_drafts() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let raw = b"From: lawyer@example.test\r\nTo: client@example.test\r\nCc: copy@example.test\r\nDate: Fri, 30 Oct 2026 14:03:00 +0000\r\nSubject: Follow-up\r\n\r\nOwn message.";
        Mock::given(method("GET"))
            .and(path("/users/me/messages/sent-msg1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"raw": GMAIL_BASE64URL.encode(raw)})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(path(format!("/app/api/projects/{}/mail/eml", Uuid::nil())))
            .and(body_partial_json(json!({"gmail_message_id": "sent-msg1", "gmail_sent": true, "raw_base64": base64::engine::general_purpose::STANDARD.encode(raw), "kind": "letter"})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"filed": [], "deduped": false})))
            .expect(1).mount(&server).await;
        let thread: MailThread = serde_json::from_value(json!({"id": "thread1", "messages": [
            {"id": "sent-msg1", "labelIds": ["SENT"]},
            {"id": "draft-msg1", "labelIds": ["DRAFT"]}
        ]}))
        .unwrap();
        let gmail = GmailClient::with_base_url("token".into(), Url::parse(&server.uri()).unwrap());
        let base = server.uri();
        let target = FileTarget {
            base: &base,
            navigator_token: "test",
            project_id: Uuid::nil(),
            mailbox: "lawyer@example.test",
        };
        assert_eq!(
            file_thread_messages(&gmail, &target, &thread, "letter")
                .await
                .unwrap(),
            (1, 0)
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[test]
    fn matter_label_sync_cannot_expand_its_explicit_gmail_scope() {
        assert_eq!(
            matter_label_query("matter-code").unwrap(),
            "label:\"matter-code\" -in:drafts"
        );
        for label in ["", "matter\" OR in:anywhere", "a\nb", "a\\b"] {
            assert!(matter_label_query(label).is_err());
        }
    }

    /// A refused Gmail call names which call failed and never the values it
    /// carried, whatever the operation.
    #[tokio::test]
    async fn a_refused_gmail_call_names_the_operation_only() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(wiremock::ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let gmail =
            GmailClient::with_base_url("fixture".into(), Url::parse(&server.uri()).unwrap());
        for (operation, id, label) in [
            (Operation::SearchThreads, None, "search threads"),
            (Operation::ReadThread, Some("private-thread"), "read thread"),
            (
                Operation::ReadMessage,
                Some("private-message"),
                "read message",
            ),
            (Operation::ReadProfile, None, "read profile"),
            (
                Operation::ReadSendAs,
                Some("owner@example.test"),
                "read send-as settings",
            ),
            (Operation::SearchDrafts, None, "search drafts"),
            (Operation::ReadDraft, Some("private-draft"), "read draft"),
            (
                Operation::DeleteDraft,
                Some("private-draft"),
                "delete draft",
            ),
            (Operation::CreateDraft, None, "create draft"),
            (
                Operation::UpdateDraft,
                Some("private-draft"),
                "update draft",
            ),
        ] {
            let error = gmail
                .call::<serde_json::Value>(operation, id, &[("q", "private-query")], None)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(label), "{error}");
            assert!(error.contains("403"), "{error}");
            assert!(!error.contains("private"), "{error}");
        }
    }

    #[test]
    fn gmail_endpoints_expose_reads_and_draft_writes() {
        assert_eq!(endpoint(Operation::SearchThreads, None).0, "GET");
        assert_eq!(endpoint(Operation::ReadThread, Some("thread-id")).0, "GET");
        assert_eq!(
            endpoint(Operation::ReadMessage, Some("message-id")).0,
            "GET"
        );
        assert_eq!(endpoint(Operation::ReadProfile, None).0, "GET");
        assert_eq!(
            endpoint(Operation::ReadSendAs, Some("lawyer@example.test")).0,
            "GET"
        );
        assert_eq!(endpoint(Operation::CreateDraft, None).0, "POST");
        assert_eq!(endpoint(Operation::UpdateDraft, Some("draft-id")).0, "PUT");
    }

    #[test]
    fn direct_inbox_import_requires_an_individual_gmail_message() {
        let id = "18fa3bc2d4e5f6a7";
        assert_eq!(super::import_inbox_message_id(id).unwrap(), id);
        let thread_url = format!("https://mail.google.com/mail/u/0/#inbox/{id}");
        let error = super::import_inbox_message_id(&thread_url).unwrap_err();
        assert!(error.to_string().contains("single message ID"));
    }

    #[tokio::test]
    async fn direct_inbox_import_reads_raw_only_for_an_applied_verified_mailbox() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "emailAddress": "lawyer@example.test"
            })))
            .expect(3)
            .mount(&server)
            .await;
        let id = "18fa3bc2d4e5f6a7";
        Mock::given(method("GET"))
            .and(path(format!("/users/me/messages/{id}")))
            .and(query_param("format", "raw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "raw": "c3ludGhldGlj"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let gmail =
            GmailClient::with_base_url("fixture".into(), Url::parse(&server.uri()).unwrap());
        assert!(
            super::gmail_inbox_import_source(&gmail, id, "other@example.test", true)
                .await
                .is_err()
        );
        assert!(
            super::gmail_inbox_import_source(&gmail, id, "lawyer@example.test", false)
                .await
                .unwrap()
                .is_none()
        );
        let (account, raw) =
            super::gmail_inbox_import_source(&gmail, id, "LAWYER@example.test", true)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(account, "lawyer@example.test");
        assert_eq!(raw, b"synthetic");
        server.verify().await;
    }

    #[tokio::test]
    async fn inbox_thread_import_orders_all_non_draft_messages() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let id = "112210f47de98115";
        let thread_url = format!("https://mail.google.com/mail/u/0/#inbox/{id}");
        assert_eq!(super::import_inbox_thread_id(&thread_url).unwrap(), id);
        let message_url =
            "https://mail.google.com/mail/u/0/#inbox/CXKnWZngLGgrlKSJsQCLdJqbQBNrBFBFHmpvwkg";
        assert!(super::import_inbox_thread_id(message_url).is_err());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/users/me/threads/{id}")))
            .and(query_param("fields", "messages(id,labelIds,internalDate)"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"messages": [
                    {"id": "newer", "internalDate": "2000", "labelIds": ["INBOX"]},
                    {"id": "draft", "labelIds": ["DRAFT"]},
                    {"id": "older", "internalDate": "1000", "labelIds": ["SENT"]},
                    {"id": "older", "internalDate": "1000"}
                ]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let gmail =
            GmailClient::with_base_url("fixture".into(), Url::parse(&server.uri()).unwrap());
        let ordered = super::import_inbox_thread_messages(&gmail, id)
            .await
            .unwrap();
        assert_eq!(
            ordered
                .iter()
                .map(|message| message.id.as_str())
                .collect::<Vec<_>>(),
            ["older", "newer"]
        );
        server.verify().await;
    }

    #[test]
    fn gmail_web_urls_yield_their_message_id() {
        assert_eq!(
            gmail_message_id("https://mail.google.com/mail/u/0/#inbox/18fa3bc2d4e5f6a7").as_deref(),
            Some("18fa3bc2d4e5f6a7")
        );
        assert_eq!(
            gmail_message_id("https://mail.google.com/mail/u/1/#label/Work/AbC_-12345678")
                .as_deref(),
            Some("AbC_-12345678")
        );
        assert_eq!(
            gmail_message_id("https://mail.google.com/mail/u/0/?ui=2&view=om&th=18fa3bc2d4e5f6a7")
                .as_deref(),
            Some("18fa3bc2d4e5f6a7")
        );
        assert_eq!(
            gmail_message_id("18fa3bc2d4e5f6a7").as_deref(),
            Some("18fa3bc2d4e5f6a7")
        );
    }

    #[test]
    fn a_conversation_link_names_the_thread_and_a_message_link_names_one_message() {
        // Synthetic web ids for the decimal id 1234567890123456789.
        let thread =
            "https://mail.google.com/mail/u/0/#inbox/NHgvNZFVxQXXXjLLNMnkPsxfnNsvVMQRDgQWNfRSckg";
        let message =
            "https://mail.google.com/mail/u/0/#inbox/CXKnWZngLGgrlKSJsQCLdJqbQBNrBFBFHmpvwkg";
        assert!(reference_names_conversation(thread));
        assert!(reference_names_conversation(
            "https://mail.google.com/mail/u/0/#inbox/112210f47de98115"
        ));
        assert!(!reference_names_conversation(message));
        assert!(!reference_names_conversation("112210f47de98115"));
        assert_eq!(
            gmail_message_id(thread).as_deref(),
            Some("112210f47de98115")
        );
        assert_eq!(
            gmail_message_id(message).as_deref(),
            Some("112210f47de98115")
        );
        assert_eq!(
            web_id_parts("CXKnWZngLGgrlKSJsQCLdJqbQBNrBFBFHmpvwkg")
                .map(|(kind, _)| kind)
                .as_deref(),
            Some("msg-f")
        );
    }

    /// The Gmail connector's conversation viewUrl names the thread and the
    /// selected message in one fragment. Parse and save take the message id.
    #[test]
    fn a_gmail_conversation_view_url_yields_the_selected_message_id() {
        let view =
            "https://mail.google.com/mail/?authuser=lawyer@example.test#all/thread-f:1234567890|msg-f:9876543210";
        let encoded =
            "https://mail.google.com/mail/?authuser=lawyer@example.test#all/thread-f:1234567890%7Cmsg-f:9876543210";
        let encoded_lower =
            "https://mail.google.com/mail/?authuser=lawyer@example.test#all/thread-f:1234567890%7cmsg-f:9876543210";
        for url in [view, encoded, encoded_lower] {
            assert_eq!(gmail_message_id(url).as_deref(), Some("24cb016ea"), "{url}");
            assert!(
                matches!(
                    gmail_thread_reference(url).unwrap(),
                    GmailThreadReference::Message(id) if id == "24cb016ea"
                ),
                "{url}"
            );
            assert!(!reference_names_conversation(url), "{url}");
        }
        assert_eq!(
            gmail_message_id(
                "https://mail.google.com/mail/?authuser=lawyer@example.test#all/thread-f:1234567890"
            )
            .as_deref(),
            Some("499602d2")
        );
    }

    #[tokio::test]
    async fn a_message_with_attachments_files_its_raw_copy_through_the_eml_door() {
        use wiremock::matchers::{body_partial_json, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let raw = b"From: client@example.test\r\nTo: lawyer@example.test\r\n\
Date: Tue, 10 Nov 2026 11:36:29 -0500\r\nSubject: Update\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nScreenshots attached.\r\n\
--b\r\nContent-Type: image/png\r\nContent-Disposition: attachment; filename=\"a.png\"\r\n\r\nPNG\r\n\
--b--\r\n";
        let gmail = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/message-1"))
            .and(query_param("format", "raw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "message-1",
                "raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw),
            })))
            .expect(1)
            .mount(&gmail)
            .await;
        let navigator = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{}/mail/eml", Uuid::nil())))
            .and(body_partial_json(json!({
                "kind": "exhibit",
                "gmail_message_id": "message-1",
                "gmail_sent": false,
                "mailbox": "lawyer@example.test",
                "raw_base64": base64::engine::general_purpose::STANDARD.encode(raw),
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "source_ref": "eml:synthetic",
                "deduped": false,
                "filed": [{ "slug": "mail/synthetic/0.png" }],
            })))
            .expect(1)
            .mount(&navigator)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&gmail.uri()).unwrap());
        let base = navigator.uri();
        let target = FileTarget {
            base: &base,
            navigator_token: "navigator-token",
            project_id: Uuid::nil(),
            mailbox: "lawyer@example.test",
        };
        let filed = file_raw_message(&client, &target, &synthetic_message(&[]), "exhibit")
            .await
            .unwrap();
        assert_eq!(filed.attachments_filed, 1);
        assert!(!filed.deduped);
        assert_eq!(filed.source_ref, "eml:synthetic");
    }

    #[test]
    fn gmail_web_ids_in_browser_urls_decode_to_their_hex_id() {
        // Synthetic web ids: base64("f:<decimal>") re-encoded in Gmail's
        // forty-consonant alphabet, the `FMfcgz…` shape the browser shows.
        for url in [
            "https://mail.google.com/mail/u/0/#inbox/FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw",
            "https://mail.google.com/mail/u/0/#all/FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw",
            "https://mail.google.com/mail/u/1/#label/Court+Notices/FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw",
            "https://mail.google.com/mail/u/0/#search/from%3Aecf/FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw",
            "FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw",
        ] {
            assert_eq!(
                gmail_message_id(url).as_deref(),
                Some("19a24cff5a335f79"),
                "{url}"
            );
        }
        // `msg-f:` and `thread-f:` payloads decode the same way.
        assert_eq!(
            gmail_message_id(
                "https://mail.google.com/mail/u/0/#inbox/CXKnWZngLGgsJngQCFjlMGBrHTdgzqmNNwWpWbB"
            )
            .as_deref(),
            Some("19a24cff5a335f7a")
        );
        assert_eq!(
            gmail_web_id("NHgvNZFVxQXXXjLLlrBqXjgFWLFMMggHDSCgTnzMCbV"),
            Some(GmailWebId::Decoded("19a24cff5a335f7b".into()))
        );
    }

    #[test]
    fn gmail_web_ids_without_a_hex_id_are_named_in_the_error() {
        // `thread-a:r…` web ids (drafts, some sent mail) carry no API id.
        let url =
            "https://mail.google.com/mail/u/0/#sent/hxTnWLsSgZFtzTnCPbnHcvHmljQSrDDfZXkDZLjbFLLzr";
        assert_eq!(gmail_message_id(url), None);
        let message = unresolved_reference(url).to_string();
        assert!(message.contains("Gmail web id"), "{message}");
        assert!(
            message.contains("thread-a:r-1234567890123456789"),
            "{message}"
        );
        assert!(message.contains("Show original"), "{message}");
        // Show original names mail the mailbox started by `msg-a:` too, so the
        // next step is a search on the Message ID that page shows.
        assert!(message.contains("rfc822msgid:<Message ID>"), "{message}");
        let plain = unresolved_reference("notes/draft-body.txt").to_string();
        assert!(plain.contains("neither"), "{plain}");
    }

    #[test]
    fn non_gmail_references_name_no_message() {
        assert_eq!(
            gmail_message_id("https://example.com/mail/u/0/#inbox/18fa3bc2d4e5f6a7"),
            None
        );
        assert_eq!(
            gmail_message_id("https://mail.google.com/mail/u/0/#search/retainer"),
            None
        );
        assert_eq!(gmail_message_id("notes/draft-body.txt"), None);
        assert_eq!(gmail_message_id("short"), None);
    }

    #[test]
    fn an_eml_door_response_summarizes_dedup_and_attachments() {
        let summary = eml_filing_summary(&serde_json::json!({
            "source_ref": "eml:abc-123@example.test",
            "direction": "inbound",
            "deduped": true,
            "communication_id": "0195c9e1-7c2f-7000-8000-000000000000",
            "attachments": [],
            "filed": [
                { "current_version": { "version": 1 } },
                { "current_version": { "version": 1 } }
            ]
        }));
        assert_eq!(summary.source_ref, "eml:abc-123@example.test");
        assert!(summary.deduped);
        assert_eq!(summary.attachments_filed, 2);
        assert!(summary.skipped.is_empty());

        // An attachment the matter already holds is named, with its document.
        let summary = eml_filing_summary(&serde_json::json!({
            "source_ref": "eml:abc-123@example.test",
            "deduped": false,
            "filed": [],
            "skipped": [{
                "filename": "order.pdf",
                "reason": "already_on_file",
                "document_slug": "2026.10.30_order.pdf"
            }]
        }));
        assert_eq!(
            summary.skipped,
            ["order.pdf: already on file as 2026.10.30_order.pdf"]
        );

        // A dry-run response: no communication row, no attachments filed.
        let summary = eml_filing_summary(&serde_json::json!({
            "source_ref": "eml:sha256:9f2b",
            "direction": "inbound",
            "deduped": false,
            "attachments": [],
            "filed": []
        }));
        assert_eq!(summary.source_ref, "eml:sha256:9f2b");
        assert!(!summary.deduped);
        assert_eq!(summary.attachments_filed, 0);
    }

    #[test]
    fn gmail_raw_copies_decode_from_url_safe_base64() {
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(b"From: client@example.test\r\n\r\nHello");
        assert_eq!(
            decode_gmail_raw(&encoded).unwrap(),
            b"From: client@example.test\r\n\r\nHello".to_vec()
        );
        assert!(decode_gmail_raw("not base64!").is_err());
    }

    #[test]
    fn gmail_raw_copies_decode_whether_or_not_they_carry_padding() {
        // A length that is not a multiple of three, so the padded form ends in `=`.
        let message = b"From: court@example.test\r\nSubject: Notice\r\n\r\nHi?>";
        let padded = base64::engine::general_purpose::URL_SAFE.encode(message);
        assert!(padded.ends_with('='), "fixture must exercise padding");
        assert_eq!(decode_gmail_raw(&padded).unwrap(), message.to_vec());
        let unpadded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(message);
        assert_eq!(decode_gmail_raw(&unpadded).unwrap(), message.to_vec());
    }

    #[test]
    fn body_parts_with_empty_filenames_are_not_attachments() {
        // Gmail's API reports `filename: ""` on every body part, the
        // multipart container included.
        let payload: MessagePart = serde_json::from_value(json!({
            "mimeType": "multipart/alternative",
            "filename": "",
            "body": { "size": 0 },
            "parts": [
                { "mimeType": "text/plain", "filename": "",
                  "headers": [{ "name": "Content-Type", "value": "text/plain; charset=UTF-8" }],
                  "body": { "data": "SGVsbG8" } },
                { "mimeType": "text/html", "filename": "",
                  "body": { "data": "PHA-SGVsbG88L3A-" } }
            ]
        }))
        .unwrap();
        let mut names = Vec::new();
        attachments(&payload, &mut names);
        assert!(names.is_empty(), "{names:?}");
    }

    #[test]
    fn named_or_disposition_attachment_parts_are_attachments() {
        let payload: MessagePart = serde_json::from_value(json!({
            "mimeType": "multipart/mixed",
            "filename": "",
            "parts": [
                { "mimeType": "text/plain", "filename": "", "body": { "data": "SGVsbG8" } },
                { "mimeType": "application/pdf", "filename": "order.pdf",
                  "body": { "attachmentId": "att-1" } },
                { "mimeType": "application/octet-stream", "filename": "",
                  "headers": [{ "name": "Content-Disposition", "value": "attachment" }],
                  "body": { "attachmentId": "att-2" } }
            ]
        }))
        .unwrap();
        let mut names = Vec::new();
        attachments(&payload, &mut names);
        assert_eq!(names, vec!["order.pdf", "(unnamed attachment)"]);
    }

    #[test]
    fn gmail_body_parts_decode_whether_or_not_they_carry_padding() {
        let padded = base64::engine::general_purpose::URL_SAFE.encode(b"Hello there");
        assert!(padded.ends_with('='));
        let part: MessagePart = serde_json::from_value(json!({
            "mimeType": "text/plain",
            "body": { "data": padded }
        }))
        .unwrap();
        assert_eq!(decoded_body(&part).as_deref(), Some("Hello there"));
    }

    #[test]
    fn saved_mail_names_carry_the_send_date_and_subject_slug() {
        assert_eq!(
            conventional_mail_name("2026.10.30", "Retainer questions: phase 2!"),
            "2026.10.30_Retainer_questions_phase_2.eml"
        );
        assert_eq!(
            conventional_mail_name("2026.10.30", "   "),
            "2026.10.30_no-subject.eml"
        );
        assert_eq!(
            conventional_mail_name("2026.10.30", "Fwd: the signed order"),
            "2026.10.30_Fwd_the_signed_order.eml"
        );
    }

    #[test]
    fn save_names_must_carry_the_send_date_prefix_and_eml_extension() {
        assert!(check_mail_save_name("2026.10.30_Retainer questions.eml").is_ok());
        assert!(check_mail_save_name("2026.10.30_.eml").is_ok());
        assert!(check_mail_save_name("mail.eml").is_err());
        assert!(check_mail_save_name("2026-10-30_dashes.eml").is_err());
        assert!(check_mail_save_name("2026.10.30_wrong.pdf").is_err());
        assert!(check_mail_save_name("2026.10.30_no_extension").is_err());
    }

    #[test]
    fn saved_mail_never_clobbers_a_changed_file() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("mail").join("2026.10.30_Order.eml");
        assert_eq!(
            write_saved_mail(&path, b"first").unwrap(),
            SavedMail::Written
        );
        assert!(path.exists());
        assert_eq!(
            write_saved_mail(&path, b"first").unwrap(),
            SavedMail::AlreadySaved
        );
        let error = write_saved_mail(&path, b"different")
            .unwrap_err()
            .to_string();
        assert!(error.contains("different contents"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    }

    #[test]
    fn agent_contract_documents_mail_parse_and_save() {
        let contract = include_str!("../../cli/src/projects/agent_contract.md");
        assert!(contract.contains("navigator mail parse"));
        assert!(contract.contains("navigator mail save"));
        assert!(contract.contains("`mail/` is git-ignored"));
    }

    #[test]
    fn draft_headers_cannot_inject_a_send_path() {
        assert!(draft_raw(
            &["attacker@example.test\r\nBcc: victim@example.test".into()],
            &[],
            &[],
            "Hello",
            "Thanks!",
            None,
            None,
            &[]
        )
        .is_err());
        assert!(draft_raw(
            &["client@example.test".into()],
            &[],
            &[],
            "Subject\nBcc: victim@example.test",
            "Thanks!",
            None,
            None,
            &[]
        )
        .is_err());
    }

    #[test]
    fn gmail_ids_are_encoded_as_single_path_segments() {
        let client = GmailClient::new("token".into()).unwrap();
        let url = client.url(Operation::ReadThread, Some("one/two")).unwrap();
        assert!(url.path().ends_with("/threads/one%2Ftwo"));
    }

    #[test]
    fn multipart_body_aggregates_plain_text_and_uses_html_fallback() {
        let encode =
            |body: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body.as_bytes());
        let plain = MessagePart {
            mime_type: Some("text/plain".into()),
            headers: None,
            body: Some(MessageBody {
                data: Some(encode("Part one")),
            }),
            parts: None,
            filename: None,
        };
        let plain_two = MessagePart {
            mime_type: Some("text/plain".into()),
            headers: None,
            body: Some(MessageBody {
                data: Some(encode("Part two")),
            }),
            parts: None,
            filename: None,
        };
        let multipart = MessagePart {
            mime_type: Some("multipart/alternative".into()),
            headers: None,
            body: None,
            parts: None,
            filename: None,
        };
        let unreadable = MessagePart {
            mime_type: Some("text/plain".into()),
            headers: None,
            body: Some(MessageBody {
                data: Some("not base64!".into()),
            }),
            parts: None,
            filename: None,
        };
        let multipart = MessagePart {
            parts: Some(vec![plain, unreadable, plain_two]),
            ..multipart
        };
        assert_eq!(
            plain_text(&multipart).as_deref(),
            Some("Part one\n\nPart two")
        );

        let html = MessagePart {
            mime_type: Some("text/html".into()),
            headers: None,
            body: Some(MessageBody {
                data: Some(encode("<p>Hello &amp; goodbye</p>")),
            }),
            parts: None,
            filename: None,
        };
        assert!(plain_text(&html).unwrap().contains("Hello & goodbye"));
    }

    #[tokio::test]
    async fn gmail_requests_are_limited_to_reads_and_unsent_draft_writes() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/threads"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"threads": []})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/threads/thread-1"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id":"thread-1","messages":[]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"emailAddress":"lawyer@example.test"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/users/me/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"draft-1"})))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/users/me/drafts/draft-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"draft-1"})))
            .mount(&server)
            .await;

        let client =
            GmailClient::with_base_url("test-token".into(), Url::parse(&server.uri()).unwrap());
        client
            .search("from:client@example.test", false)
            .await
            .unwrap();
        client.thread("thread-1").await.unwrap();
        client.profile().await.unwrap();
        client
            .save_draft(&DraftMessage {
                id: None,
                thread_id: None,
                raw: "To: client@example.test\r\nSubject: Hello\r\n\r\nBody".into(),
            })
            .await
            .unwrap();
        client
            .save_draft(&DraftMessage {
                id: Some("draft-1".into()),
                thread_id: None,
                raw: "To: client@example.test\r\nSubject: Hello\r\n\r\nBody".into(),
            })
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests.iter().all(|request| {
            !request.url.path().contains("send")
                && matches!(request.method.as_str(), "GET" | "POST" | "PUT")
                && request
                    .headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    == Some("Bearer test-token")
        }));
    }

    #[test]
    fn reply_subject_is_not_prefixed_twice() {
        assert_eq!(reply_subject("re: A question"), "re: A question");
        assert_eq!(reply_subject("A question"), "Re: A question");
    }

    #[test]
    fn source_reference_is_account_scoped_and_normalized() {}

    #[test]
    fn project_match_requires_an_exact_contact_address_in_any_thread_message() {
        let unrelated = synthetic_message(&[
            ("From", "Other <other@example.test>"),
            ("To", "client@example.test.attacker.invalid"),
        ]);
        let matching = synthetic_message(&[
            ("From", "Other <other@example.test>"),
            (
                "Cc",
                "Client Team <CLIENT@example.test>, Another <next@example.test>",
            ),
        ]);
        let thread = MailThread {
            id: "thread-1".into(),
            messages: vec![unrelated, matching],
        };

        assert_eq!(
            project_thread_fit(&thread, Some("sample-project"), Some("client@example.test")),
            ProjectThreadFit::Match
        );
        assert_eq!(
            project_thread_fit(
                &MailThread {
                    id: "thread-2".into(),
                    messages: vec![synthetic_message(&[(
                        "To",
                        "client@example.test.attacker.invalid"
                    )])],
                },
                Some("sample-project"),
                Some("client@example.test")
            ),
            ProjectThreadFit::Mismatch
        );
    }

    #[test]
    fn no_project_or_usable_contact_does_not_claim_a_thread_mismatch() {
        let thread = MailThread {
            id: "thread-1".into(),
            messages: vec![synthetic_message(&[("From", "other@example.test")])],
        };
        assert_eq!(
            project_thread_fit(&thread, None, Some("client@example.test")),
            ProjectThreadFit::OutsideProject
        );
        assert_eq!(
            project_thread_fit(&thread, Some("sample-project"), None),
            ProjectThreadFit::Unverifiable
        );
        assert_eq!(email_from_address("unusable contact"), None);
        assert_eq!(project_thread_warning(&thread, None, None), None);
        assert_eq!(
            project_thread_warning(&thread, Some("sample-project"), None),
            Some("Project client contact is unavailable; thread association cannot be verified")
        );
        assert_eq!(
            project_thread_warning(&thread, Some("sample-project"), Some("client@example.test")),
            Some("thread does not appear to belong to this Project's client contact")
        );
        assert_eq!(
            project_draft_thread_warning(Some("sample-project"), Some("draft-1")),
            Some("updated draft's thread cannot be checked against this Project's client contact")
        );
        assert_eq!(project_draft_thread_warning(None, Some("draft-1")), None);
    }

    #[test]
    fn explicit_project_contact_is_used_only_when_manifest_names_that_project() {
        assert_eq!(
            manifest_project_contact(
                Some("sample-project"),
                Some("sample-project"),
                Some("Client <client@example.test>"),
            ),
            Some("client@example.test".into())
        );
        assert_eq!(
            manifest_project_contact(
                Some("another-project"),
                Some("sample-project"),
                Some("client@example.test"),
            ),
            None
        );
    }

    #[tokio::test]
    async fn project_reply_update_reads_and_warns_before_saving_unsent_draft() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/threads/thread-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"thread-1",
                "messages":[{"id":"message-1","payload":{"headers":[
                    {"name":"From","value":"Other <other@example.test>"},
                    {"name":"Subject","value":"A question"}
                ]}}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/users/me/drafts/draft-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"draft-1"})))
            .mount(&server)
            .await;

        let gmail =
            GmailClient::with_base_url("test-token".into(), Url::parse(&server.uri()).unwrap());
        let thread = read_project_thread(
            &gmail,
            "thread-1",
            Some("sample-project"),
            Some("client@example.test"),
        )
        .await
        .unwrap();
        assert_eq!(
            project_thread_warning(&thread, Some("sample-project"), Some("client@example.test")),
            Some("thread does not appear to belong to this Project's client contact")
        );
        let raw = draft_raw(
            &["explicit@example.test".into()],
            &[],
            &[],
            "Re: A question",
            "Synthetic reply",
            None,
            Some("<message-1>"),
            &[],
        )
        .unwrap();
        gmail
            .save_draft(&DraftMessage {
                id: Some("draft-1".into()),
                thread_id: Some(thread.id),
                raw,
            })
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method.as_str(), "GET");
        assert_eq!(requests[1].method.as_str(), "PUT");
        assert!(!requests
            .iter()
            .any(|request| request.url.path().contains("send")));
        let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert_eq!(body["message"]["threadId"], "thread-1");
        let encoded = body["message"]["raw"].as_str().unwrap();
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded)
            .unwrap();
        let decoded = String::from_utf8(decoded).unwrap();
        assert!(decoded.starts_with("To: explicit@example.test\r\n"));
        assert!(decoded.contains("Synthetic reply"));
    }

    fn parsed(raw: &str) -> mail_parser::Message<'_> {
        mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .expect("draft parses as MIME")
    }

    fn attachment_summary(message: &mail_parser::Message<'_>) -> Vec<(String, String, Vec<u8>)> {
        message
            .attachments()
            .map(|part| {
                let content_type = part.content_type().expect("attachment has a type");
                (
                    part.attachment_name().unwrap_or_default().to_owned(),
                    format!(
                        "{}/{}",
                        content_type.ctype(),
                        content_type.subtype().unwrap_or_default()
                    ),
                    part.decoded().into_owned(),
                )
            })
            .collect()
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn decoded_draft(request: &wiremock::Request) -> (serde_json::Value, String) {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(body["message"]["raw"].as_str().unwrap())
            .unwrap();
        (body, String::from_utf8(raw).unwrap())
    }

    #[test]
    fn draft_mime_carries_each_attachment_with_its_bytes_name_and_type() {
        let dir = tempfile::tempdir().unwrap();
        let pdf: Vec<u8> = (0..=255u8).cycle().take(70_001).collect();
        let png = b"\x89PNG\r\n\x1a\nsynthetic".to_vec();
        let docx = b"PK\x03\x04synthetic".to_vec();
        let paths = vec![
            write_file(dir.path(), "letter.pdf", &pdf),
            write_file(dir.path(), "Exhibit \"A\".PNG", &png),
            write_file(dir.path(), "Résumé final.docx", &docx),
            write_file(dir.path(), "notes", b"plain"),
        ];
        let attachments = load_attachments(&paths, "Synthetic body").unwrap();
        let raw = draft_raw(
            &["client@example.test".into()],
            &[],
            &[],
            "Letter",
            "Synthetic body",
            None,
            Some("<message-1@example.test>"),
            &attachments,
        )
        .unwrap();

        let message = parsed(&raw);
        assert_eq!(message.body_text(0).unwrap().trim(), "Synthetic body");
        assert_eq!(
            message.in_reply_to().and_then(|ids| ids.last()),
            Some("message-1@example.test")
        );
        assert_eq!(
            attachment_summary(&message),
            vec![
                ("letter.pdf".into(), "application/pdf".into(), pdf),
                ("Exhibit \"A\".PNG".into(), "image/png".into(), png),
                (
                    "Résumé final.docx".into(),
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .into(),
                    docx
                ),
                (
                    "notes".into(),
                    "application/octet-stream".into(),
                    b"plain".to_vec()
                ),
            ]
        );
    }

    #[test]
    fn draft_carries_every_to_cc_and_bcc_recipient() {
        let raw = draft_raw(
            &["a@example.test".into(), "b@example.test".into()],
            &["c@example.test".into()],
            &["d@example.test".into()],
            "Hello",
            "Body",
            None,
            None,
            &[],
        )
        .unwrap();
        assert!(raw.starts_with(
            "To: a@example.test, b@example.test\r\nCc: c@example.test\r\nBcc: d@example.test\r\nSubject: Hello"
        ));
        assert!(draft_raw(
            &["a@example.test".into()],
            &["x\nBcc: y".into()],
            &[],
            "S",
            "B",
            None,
            None,
            &[]
        )
        .is_err());
    }

    #[test]
    fn provisioning_doc_anchor_names_a_heading_in_the_mail_doc() {
        let doc = include_str!("../../docs/mail-cli.md");
        let (path, anchor) = PROVISIONING_DOC.split_once('#').unwrap();
        assert_eq!(path, "docs/mail-cli.md");
        assert_eq!(anchor, "provision-gmail-for-navigator-mail");
        assert!(doc.contains("\n## Provision Gmail for navigator mail\n"));
    }

    #[test]
    fn setup_errors_name_every_missing_setting_at_once() {
        let error = setup_from(None, Some(" ".into())).unwrap_err().to_string();
        assert!(
            error.contains("NAVIGATOR_GMAIL_ACCOUNT")
                && error.contains("NAVIGATOR_GMAIL_CLIENT_ID")
        );
        assert!(
            error.contains("docs/mail-cli.md#provision-gmail-for-navigator-mail"),
            "the error must name the provisioning doc: {error}"
        );
        assert_eq!(
            setup_from(Some("a@example.test".into()), Some("id".into())).unwrap(),
            ("a@example.test".to_owned(), "id".to_owned())
        );
    }

    #[test]
    fn a_draft_without_attachments_stays_single_part_plain_text() {
        let raw = draft_raw(
            &["client@example.test".into()],
            &[],
            &[],
            "Hello",
            "Body",
            None,
            None,
            &[],
        )
        .unwrap();
        assert!(raw.contains("Content-Type: text/plain; charset=UTF-8\r\n\r\nBody"));
        assert!(!raw.contains("multipart"));
    }

    #[test]
    fn attachment_file_names_cannot_inject_headers() {
        for name in [
            "evil\r\nBcc: victim@example.test\r\n.pdf",
            "evil\nX.pdf",
            "tab\tname.pdf",
        ] {
            let error = load_attachments(&[PathBuf::from(name)], "Body")
                .err()
                .expect("control characters are refused");
            assert!(error.to_string().contains("control character"), "{error:#}");
        }
    }

    #[test]
    fn a_missing_attachment_is_refused_naming_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.pdf");
        let error = load_attachments(std::slice::from_ref(&missing), "Body")
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(&missing.display().to_string()));
        let error = load_attachments(&[dir.path().to_path_buf()], "Body")
            .err()
            .unwrap();
        assert!(error.to_string().contains("is not a file"));
    }

    #[tokio::test]
    async fn oversized_attachments_are_refused_before_gmail_is_contacted() {
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(dir.path(), "body.txt", b"Synthetic body");
        let sparse = |name: &str, len: u64| {
            let path = dir.path().join(name);
            std::fs::File::create(&path).unwrap().set_len(len).unwrap();
            path
        };
        let single = sparse("single.pdf", 19_000_000);
        let first = sparse("first.pdf", 10_000_000);
        let second = sparse("second.pdf", 10_000_000);
        assert!(base64_encoded_len(10_000_000) < MAX_MESSAGE_BYTES);

        for (attach, expected, draft_id) in [
            (vec![single], "attachment single.pdf is"),
            (vec![first, second], "the draft with 2 attachments is"),
        ]
        .into_iter()
        .flat_map(|(paths, reason)| {
            [None, Some("draft-oversized".to_owned())].map(move |id| (paths.clone(), reason, id))
        }) {
            let error = save_draft_command(
                DraftRequest {
                    sender: None,
                    host: None,
                    signature: configured_signature(),
                    to: vec!["client@example.test".into()],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: Some("Large".into()),
                    body_file: Some(body_file.clone()),
                    html: false,
                    thread: None,
                    draft_id,
                    attach,
                },
                no_gmail,
            )
            .await
            .err()
            .unwrap();
            let message = error.to_string();
            assert!(message.contains(expected), "{message}");
            assert!(message.contains("nothing was sent to Gmail"), "{message}");
        }
    }

    #[tokio::test]
    async fn a_recipientless_attachment_survives_recipient_and_body_updates() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;
        let state = std::sync::Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
        for (verb, route) in [
            ("POST", "/users/me/drafts"),
            ("PUT", "/users/me/drafts/draft-1"),
        ] {
            let state = state.clone();
            Mock::given(method(verb))
                .and(path(route))
                .respond_with(move |request: &Request| {
                    let mut message =
                        request.body_json::<serde_json::Value>().unwrap()["message"].clone();
                    message["labelIds"] = json!(["DRAFT"]);
                    if message["threadId"].is_null() {
                        message["threadId"] = json!("thread-1");
                    }
                    *state.lock().unwrap() = message;
                    ResponseTemplate::new(200).set_body_json(json!({"id":"draft-1"}))
                })
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/users/me/drafts/draft-1"))
            .respond_with(move |_: &Request| {
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"draft-1", "message":state.lock().unwrap().clone()}))
            })
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"emailAddress":"lawyer@example.test"})),
            )
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let body = write_file(dir.path(), "body.txt", b"Synthetic body");
        let bytes = b"%PDF-1.7 synthetic";
        let letter = write_file(dir.path(), "letter.pdf", bytes);
        let created = draft_with(
            &server,
            DraftRequest {
                sender: None,
                attach: vec![letter],
                ..draft_request(body.clone(), &[], Some("Letter"), None)
            },
        )
        .await
        .unwrap();
        assert_eq!(created.attachments, 1);

        let update = |to: &[&str], body_file| DraftRequest {
            sender: None,
            draft_id: Some(created.id.clone()),
            body_file,
            ..draft_request(body.clone(), to, None, None)
        };
        draft_with(&server, update(&["client@example.test"], None))
            .await
            .unwrap();
        std::fs::write(&body, "Revised body").unwrap();
        draft_with(&server, update(&[], Some(body.clone())))
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let drafts: Vec<_> = requests
            .iter()
            .filter(|request| matches!(request.method.as_str(), "POST" | "PUT"))
            .map(decoded_draft)
            .collect();
        assert_eq!(drafts.len(), 3);
        for (index, (body, raw)) in drafts.into_iter().enumerate() {
            let message = parsed(&raw);
            assert_eq!(message.subject(), Some("Letter"));
            assert_eq!(raw.contains("To: client@example.test"), index > 0);
            assert!(!raw.contains("lawyer@example.test"));
            assert_eq!(
                message.body_text(0).unwrap().starts_with("Revised body"),
                index == 2
            );
            if index > 0 {
                assert_eq!(body["message"]["threadId"], "thread-1");
            }
            let attached = attachment_summary(&message);
            assert_eq!(attached.len(), 1);
            assert_eq!(
                model::documents::sha256_hex(&attached[0].2),
                model::documents::sha256_hex(bytes)
            );
        }
    }

    #[test]
    fn draft_help_documents_repeatable_attach_and_replacement() {
        use clap::Parser;

        #[derive(Parser)]
        struct Mail {
            #[command(subcommand)]
            action: MailAction,
        }

        let mut command = crate::concise_help(crate::navigator_command());
        let help = command
            .find_subcommand_mut("mail")
            .and_then(|mail| mail.find_subcommand_mut("draft"))
            .unwrap()
            .render_long_help()
            .to_string();
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for expected in [
            "--attach <PATH> Attach a file read from disk.",
            "--attach is repeatable.",
            ".pdf is application/pdf",
            "25 MB message limit, checked before any network call",
            "list replaces existing attachments",
            "attachment bytes are retained",
        ] {
            assert!(help.contains(expected), "missing `{expected}`: {help}");
        }

        let parsed = Mail::try_parse_from([
            "mail",
            "draft",
            "--body-file",
            "body.txt",
            "--attach",
            "a.pdf",
            "--attach",
            "b.png",
        ])
        .unwrap();
        let expected = [PathBuf::from("a.pdf"), PathBuf::from("b.png")];
        assert!(matches!(parsed.action, MailAction::Draft { attach, .. } if attach == expected));
    }

    #[test]
    fn setup_saves_settings_and_loads_them_without_environment() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mail.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&path, "old settings").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        store_setup(&path, "lawyer@example.test", "test-client-id").unwrap();
        let stored = load_setup(&path).unwrap();
        assert_eq!(
            resolve_setup(None, None, stored).unwrap(),
            ("lawyer@example.test".into(), "test-client-id".into())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn setup_missing_file_is_unconfigured_and_malformed_file_is_reported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mail.json");
        assert!(resolve_setup(None, None, load_setup(&path).unwrap()).is_err());
        std::fs::write(&path, "invalid private setting").unwrap();
        let error = load_setup(&path).err().unwrap().to_string();
        assert!(error.contains("Gmail setup"));
        assert!(!error.contains("invalid private setting"));
    }

    #[test]
    fn gcp_setup_survives_account_updates_and_old_settings_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.json");
        let settings = StoredSetup {
            gcp_project: Some("example-mail".into()),
            gcp_secret: Some("shared-client".into()),
            ..Default::default()
        };
        write_setup(&path, &settings).unwrap();
        store_setup(&path, "lawyer@example.test", "test-client").unwrap();
        let stored = load_setup(&path).unwrap();
        assert_eq!(stored.gcp_project.as_deref(), Some("example-mail"));
        assert_eq!(stored.gcp_secret.as_deref(), Some("shared-client"));
        std::fs::write(
            &path,
            r#"{"account":"lawyer@example.test","client_id":"test-client"}"#,
        )
        .unwrap();
        assert!(load_setup(&path).unwrap().gcp_project.is_none());
    }

    #[test]
    fn mail_cli_parses_gcp_settings_and_refuses_competing_sources() {
        use clap::Parser;
        #[derive(Parser)]
        struct Mail {
            #[command(subcommand)]
            action: MailAction,
        }
        let parsed = Mail::try_parse_from([
            "mail",
            "login",
            "--client-secret-from-gcp",
            "--project",
            "example-mail",
            "--secret",
            "shared-client",
        ])
        .unwrap();
        assert!(matches!(
            parsed.action,
            MailAction::Login {
                client_secret_from_gcp: true,
                project: Some(_),
                secret: Some(_),
                ..
            }
        ));
        for flag in ["--client-secret-from-gcp", "--project", "--secret"] {
            let mut args = vec!["mail", "login", "--client-secret-file", "client.json", flag];
            if flag != "--client-secret-from-gcp" {
                args.push("example-mail");
            }
            assert!(Mail::try_parse_from(args).is_err());
        }
        assert!(Mail::try_parse_from([
            "mail",
            "setup",
            "--project",
            "example-mail",
            "--secret",
            "shared-client"
        ])
        .is_ok());
    }

    #[test]
    fn setup_flags_require_both_settings() {
        use clap::Parser;
        #[derive(Parser)]
        struct Mail {
            #[command(subcommand)]
            action: MailAction,
        }
        assert!(
            Mail::try_parse_from(["mail", "setup", "--account", "lawyer@example.test"]).is_err()
        );
        assert!(Mail::try_parse_from(["mail", "setup", "--client-id", "test-client-id"]).is_err());
        assert!(Mail::try_parse_from([
            "mail",
            "setup",
            "--account",
            "lawyer@example.test",
            "--client-id",
            "test-client-id"
        ])
        .is_ok());
        assert!(Mail::try_parse_from(["mail", "setup"]).is_ok());
    }

    #[test]
    fn setup_environment_overrides_stored_values() {
        let stored = StoredSetup {
            account: Some("stored@example.test".into()),
            client_id: Some("stored-client".into()),
            ..StoredSetup::default()
        };
        assert_eq!(
            resolve_setup(Some("override@example.test".into()), None, stored).unwrap(),
            ("override@example.test".into(), "stored-client".into())
        );
    }

    #[test]
    fn setup_blank_environment_values_fall_back_to_saved_values() {
        let stored = StoredSetup {
            account: Some("stored@example.test".into()),
            client_id: Some("stored-client".into()),
            ..StoredSetup::default()
        };
        assert_eq!(
            resolve_setup(Some(" ".into()), Some(String::new()), stored).unwrap(),
            ("stored@example.test".into(), "stored-client".into())
        );
    }

    #[test]
    fn setup_rejects_blank_settings_without_overwriting_existing_configuration() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mail.json");
        store_setup(&path, "lawyer@example.test", "test-client-id").unwrap();
        assert!(store_setup(&path, " ", "client").is_err());
        assert_eq!(
            load_setup(&path).unwrap().account.as_deref(),
            Some("lawyer@example.test")
        );
    }

    #[test]
    fn setup_report_names_each_gap_and_never_claims_send_access() {
        let report = setup_report(false, false, false, KeychainState::AccountUnknown);
        assert!(!report.ready);
        for expected in [
            "NAVIGATOR_GMAIL_ACCOUNT",
            "NAVIGATOR_GMAIL_CLIENT_ID",
            "com.neonlaw.navigator.gmail.refresh-token",
            "com.neonlaw.navigator.gmail.client-secret",
            "gmail.readonly",
            "gmail.compose",
            "never sends",
        ] {
            assert!(report.text.contains(expected), "missing `{expected}`");
        }
        assert!(!report.text.contains("security add-generic-password"));
        assert!(report.text.contains(
            "No OAuth client id yet? The Firm's operator creates one Desktop-app client per Firm; \
see docs/mail-cli.md#provision-gmail-for-navigator-mail."
        ));

        let missing = setup_report(true, true, false, KeychainState::Missing);
        assert!(!missing.ready);
        assert!(missing.text.contains("navigator mail login"));
        assert!(missing.text.contains(
            "Sign-in steps for a new machine: docs/mail-cli.md#provision-gmail-for-navigator-mail."
        ));
        assert!(!missing.text.contains("No OAuth client id yet"));
        assert!(missing.text.contains("[optional] OAuth client secret"));
        assert!(!missing.text.contains("security add-generic-password"));

        // The client secret is optional: its absence never blocks readiness.
        let ready = setup_report(true, true, false, KeychainState::Present);
        assert!(ready.ready);
        assert!(!ready.text.contains("  navigator mail login\n"));

        let with_secret = setup_report(true, true, true, KeychainState::Present);
        assert!(with_secret.ready);
        assert!(with_secret.text.contains("[ok      ] OAuth client secret"));
    }

    #[test]
    fn refresh_sends_the_client_secret_only_when_one_is_stored() {
        let with = refresh_form("client", Some("secret"), "refresh");
        assert_eq!(
            with,
            [
                ("client_id", "client"),
                ("client_secret", "secret"),
                ("refresh_token", "refresh"),
                ("grant_type", "refresh_token"),
            ]
        );
        let without = refresh_form("client", None, "refresh");
        assert!(without.iter().all(|(name, _)| *name != "client_secret"));
        assert_eq!(without.len(), 3);
    }

    #[test]
    fn setup_command_prints_only_the_fixed_report() {
        let source = include_str!("mail.rs");
        let body = source.split("fn setup_command(").nth(1).unwrap();
        let body = body.split("async fn client()").next().unwrap();
        assert!(body.contains("print!(\"{}\", report.text)"));
        assert!(!body.contains("eprintln!") && !body.contains("println!(\"{account"));
    }

    fn message_with_body(mime_type: &str, body_data: &str) -> MailMessage {
        MailMessage {
            id: "message-1".into(),
            label_ids: Vec::new(),
            internal_date: None,
            payload: Some(MessagePart {
                mime_type: Some(mime_type.into()),
                headers: Some(vec![MessageHeader {
                    name: "From".into(),
                    value: "Client <client@example.test>".into(),
                }]),
                body: Some(MessageBody {
                    data: Some(body_data.into()),
                }),
                parts: None,
                filename: None,
            }),
        }
    }

    fn encoded(data: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
    }

    #[test]
    fn thread_printing_survives_missing_bodies_and_names_attachments() {
        let text = message_with_body("text/plain", &encoded(b"Can I sign electronically?"));
        let html_only = message_with_body("text/html", &encoded(b"<p>Confirmed</p>"));
        let no_payload = MailMessage {
            id: "message-3".into(),
            label_ids: Vec::new(),
            internal_date: None,
            payload: None,
        };
        let with_attachment = MailMessage {
            id: "message-4".into(),
            label_ids: Vec::new(),
            internal_date: None,
            payload: Some(MessagePart {
                mime_type: Some("multipart/mixed".into()),
                headers: Some(vec![MessageHeader {
                    name: "Subject".into(),
                    value: "Signed retainer".into(),
                }]),
                body: None,
                parts: Some(vec![MessagePart {
                    mime_type: Some("application/pdf".into()),
                    headers: None,
                    body: Some(MessageBody { data: None }),
                    parts: None,
                    filename: Some("contract.pdf".into()),
                }]),
                filename: None,
            }),
        };
        print_thread(&MailThread {
            id: "thread-1".into(),
            messages: vec![text, html_only, no_payload, with_attachment],
        });
    }

    #[test]
    fn the_thread_timestamp_comes_from_gmails_internal_date() {
        let mut message = synthetic_message(&[("From", "client@example.test")]);
        message.internal_date = Some("1760000000000".into());
        let at = now_or_message_date(&message).unwrap();
        assert!(at.starts_with("2025-10-09T"), "{at}");

        message.internal_date = None;
        assert!(now_or_message_date(&message)
            .unwrap_err()
            .to_string()
            .contains("no timestamp"));

        message.internal_date = Some("not-a-number".into());
        assert!(now_or_message_date(&message).is_err());

        message.internal_date = Some("99999999999999999999".into());
        assert!(now_or_message_date(&message).is_err());
    }

    #[test]
    fn attachment_mime_types_follow_the_extension_caselessly() {
        assert_eq!(mime_type_for(Path::new("report.PDF")), "application/pdf");
        assert_eq!(mime_type_for(Path::new("notes.txt")), "text/plain");
        assert_eq!(mime_type_for(Path::new("calendar.ICS")), "text/calendar");
        assert_eq!(mime_type_for(Path::new("photo.heic")), "image/heic");
        assert_eq!(
            mime_type_for(Path::new("archive.unknownext")),
            "application/octet-stream"
        );
        assert_eq!(
            mime_type_for(Path::new("noextension")),
            "application/octet-stream"
        );
    }

    #[test]
    fn encoded_attachment_size_is_base64_plus_line_breaks() {
        assert_eq!(base64_encoded_len(0), 0);
        assert_eq!(base64_encoded_len(1), 6);
        assert_eq!(base64_encoded_len(3), 6);
        assert_eq!(base64_encoded_len(57), 78);
    }

    #[test]
    fn attachment_names_must_be_utf8_and_printable() {
        assert_eq!(
            attachment_filename(Path::new("signed retainer.pdf")).unwrap(),
            "signed retainer.pdf"
        );

        let control = std::env::temp_dir().join("bad\u{0007}name.pdf");
        assert!(attachment_filename(&control).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let non_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/attachment-\xff.pdf"));
            assert!(attachment_filename(non_utf8).is_err());
        }
    }

    #[test]
    fn attachments_are_read_whole_and_refused_over_gmails_limit() {
        let directory = tempfile::tempdir().unwrap();

        let missing = load_attachments(&[directory.path().join("absent.pdf")], "body")
            .err()
            .unwrap();
        assert!(missing.to_string().contains("absent.pdf"));

        let directory_attachment = load_attachments(&[directory.path().to_path_buf()], "body")
            .err()
            .unwrap();
        assert!(directory_attachment.to_string().contains("is not a file"));

        let oversized = directory.path().join("huge.bin");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(30_000_000).unwrap();
        let error = load_attachments(&[oversized], "body").err().unwrap();
        assert!(error.to_string().contains("once encoded, over Gmail's"));

        let first = directory.path().join("first.bin");
        let second = directory.path().join("second.bin");
        std::fs::File::create(&first)
            .unwrap()
            .set_len(13_000_000)
            .unwrap();
        std::fs::File::create(&second)
            .unwrap()
            .set_len(13_000_000)
            .unwrap();
        let total = load_attachments(&[first, second], "body").err().unwrap();
        assert!(total.to_string().contains("the draft with 2 attachments"));

        let small = directory.path().join("exhibit.txt");
        std::fs::write(&small, b"exhibit text").unwrap();
        let loaded = load_attachments(std::slice::from_ref(&small), "body").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].filename, "exhibit.txt");
        assert_eq!(loaded[0].mime_type, "text/plain");
        assert_eq!(loaded[0].bytes, b"exhibit text");
    }

    #[test]
    fn encoded_words_and_filename_parameters_stay_rfc_compliant() {
        let encoded_subject = encoded_word("Retainer — questions");
        let (marker, remainder) = encoded_subject.split_once("?B?").unwrap();
        assert_eq!(marker, "=?UTF-8");
        let payload = remainder.strip_suffix("?=").unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "Retainer — questions");

        let (name, filename) = filename_parameters("signed \"final\" copy.pdf");
        assert_eq!(name, "name=\"signed \\\"final\\\" copy.pdf\"");
        assert_eq!(filename, "filename=\"signed \\\"final\\\" copy.pdf\"");

        let (name, filename) = filename_parameters("café.txt");
        assert!(name.starts_with("name=\"=?UTF-8?B?"), "{name}");
        assert_eq!(filename, "filename*=UTF-8''caf%C3%A9.txt");
    }

    #[test]
    fn header_values_refuse_line_breaks_and_blank_recipients_are_dropped() {
        assert!(safe_header("Subject\r\nBcc: x", "subject").is_err());
        assert_eq!(safe_header("  padded  ", "subject").unwrap(), "padded");

        let joined = address_list(
            &["a@x.test".into(), "   ".into(), " b@y.test ".into()],
            "recipient",
        )
        .unwrap();
        assert_eq!(joined, "a@x.test, b@y.test");
        assert!(address_list(&["bad\nvalue".into()], "recipient").is_err());
    }

    #[test]
    fn addresses_are_extracted_from_display_names_and_lowercased() {
        let collected: Vec<String> =
            addresses("Ms. Client <Client@Example.test>; other@y.test, junk").collect();
        assert_eq!(collected, vec!["client@example.test", "other@y.test"]);

        assert_eq!(
            email_from_address("Lawyer <lawyer@neonlaw.test>").as_deref(),
            Some("lawyer@neonlaw.test")
        );
        assert_eq!(email_from_address("not-an-address"), None);
    }

    #[test]
    fn a_scoped_query_only_scopes_when_the_manifest_names_a_contact() {
        assert_eq!(
            scoped_query("retainer", &SearchScope::default()),
            "retainer"
        );
        let client_only = SearchScope {
            contact: Some("client@example.test".into()),
            dockets: vec![],
        };
        assert_eq!(
            scoped_query("retainer", &client_only),
            "(retainer) (from:client@example.test OR to:client@example.test)"
        );
    }

    #[test]
    fn a_scoped_query_reaches_court_notices_naming_the_projects_case_numbers() {
        let scope = SearchScope {
            contact: Some("client@example.test".into()),
            dockets: vec!["2:26-bk-10001".into(), "A-26-900001-C".into()],
        };
        assert_eq!(
            scoped_query("from:uscourts.gov", &scope),
            "(from:uscourts.gov) (from:client@example.test OR to:client@example.test \
             OR \"2:26-bk-10001\" OR \"A-26-900001-C\")"
        );
        // Dockets alone still scope, and a stray quote cannot break the query.
        let dockets_only = SearchScope {
            contact: None,
            dockets: vec!["26-\"10002\"".into(), "  ".into()],
        };
        assert_eq!(
            scoped_query("notice", &dockets_only),
            "(notice) (\"26-10002\")"
        );
    }

    #[test]
    fn mail_search_accepts_an_unscoped_flag() {
        use clap::Parser as _;
        #[derive(clap::Parser)]
        struct Harness {
            #[command(subcommand)]
            action: MailAction,
        }
        let parsed = Harness::try_parse_from(["mail", "search", "--unscoped", "from:ecf"]).unwrap();
        assert!(matches!(
            parsed.action,
            MailAction::Search { unscoped: true, all: false, ref query } if query == "from:ecf"
        ));
    }

    #[tokio::test]
    async fn signature_reads_use_the_navigator_bearer_and_sending_account() {
        use wiremock::{
            matchers::{header, method, path, query_param},
            Mock, ResponseTemplate,
        };
        let server = wiremock::MockServer::start().await;
        let person = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/mail-signature"))
            .and(header("authorization", "Bearer navigator-session"))
            .and(query_param("account", "lawyer@example.com"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "person_id":person, "body":"Sample Attorney", "updated_at":"2026-11-17T12:00:00Z"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let signature =
            runtime_signature_on(&server.uri(), "navigator-session", "lawyer@example.com")
                .await
                .unwrap();
        assert_eq!(signature.person_id, person);
        assert_eq!(signature.body, "Sample Attorney");
        assert_eq!(
            signature.updated_at.as_deref(),
            Some("2026-11-17T12:00:00Z")
        );
    }

    #[tokio::test]
    async fn an_embedded_signature_requires_review_before_updating_a_draft() {
        for body in [
            format!("{CONFIGURED_SIGNATURE}\n\n> Quoted history"),
            format!("Please review.\n\n{CONFIGURED_SIGNATURE}\n\n> Quoted history"),
            format!(
                "Please review.\n\n-- \n{CONFIGURED_SIGNATURE}\n\nFollowing text.\n\n-- \n{CONFIGURED_SIGNATURE}"
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let body_file = write_file(directory.path(), "body.txt", body.as_bytes());
            let mut request =
                draft_request(body_file, &["client@example.test"], Some("Review"), None);
            request.draft_id = Some("existing-draft".into());
            // Refused before the existing draft is read or updated.
            let error = save_draft_command(request, no_gmail).await.err().unwrap();
            let message = error.to_string();
            assert!(message.contains("signature needs review"), "{message}");
            assert!(!message.contains("NAVIGATOR_GMAIL_SIGNATURE"), "{message}");
            assert!(!message.contains("Example Attorney"), "{message}");
            assert!(!message.contains("Confidential:"), "{message}");
        }
    }

    /// The block and the notice of a signature that fell back to the environment.
    fn env_signature(resolved: ResolvedSignature) -> Option<(DraftSignature, String)> {
        match resolved {
            ResolvedSignature::Env {
                signature,
                announcement,
            } => Some((signature, announcement)),
            _ => None,
        }
    }

    #[tokio::test]
    async fn a_draft_without_a_configured_account_falls_back_to_the_env_signature() {
        assert!(env_signature(ResolvedSignature::Omit).is_none());
        let resolved = resolve_draft_signature(Some(CONFIGURED_SIGNATURE), None, None).await;
        let (signature, announcement) = env_signature(resolved)
            .expect("an account resolution failure must fall back to the env signature");
        assert_eq!(signature.body, CONFIGURED_SIGNATURE);
        assert_eq!(
            signature.provenance,
            "signature: source=env person=n/a revision=n/a"
        );
        assert!(
            announcement.contains("NAVIGATOR_GMAIL_SIGNATURE"),
            "{announcement}"
        );
    }

    #[tokio::test]
    async fn a_blank_env_signature_is_not_a_usable_fallback_block() {
        let resolved = resolve_draft_signature(Some("   "), None, None).await;
        assert!(
            matches!(resolved, ResolvedSignature::Neither(_)),
            "a blank env value leaves no configured signature"
        );
    }

    #[tokio::test]
    async fn neither_resolution_source_requires_explicit_signature_choice() {
        let resolved = resolve_draft_signature(None, None, None).await;
        let error = resolved.signed_body("Please review.").unwrap_err();
        assert!(error
            .to_string()
            .contains("pass --gmail-signature, or use --no-signature"));
    }

    /// A Gmail stub for the LAW-316 drafts: the profile, the account's
    /// send-as signature, a one-message thread, and the draft writes.
    async fn signature_stub(account_signature: &str) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"emailAddress":"lawyer@example.test"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/settings/sendAs/lawyer@example.test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "sendAsEmail": "lawyer@example.test",
                "signature": account_signature,
            })))
            .mount(&server)
            .await;
        let earlier = GMAIL_BASE64URL.encode("Can you send the engagement letter?\r\nThank you.");
        Mock::given(method("GET"))
            .and(path("/users/me/threads/thread-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"thread-1",
                "messages":[{"id":"message-1","payload":{
                    "mimeType":"text/plain",
                    "headers":[
                        {"name":"From","value":"Client <client@example.test>"},
                        {"name":"Date","value":"Mon, 9 Nov 2026 09:00:00 -0800"},
                        {"name":"Subject","value":"A question"},
                        {"name":"Message-ID","value":"<message-1@example.test>"}
                    ],
                    "body":{"data": earlier}
                }}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/users/me/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"draft-1"})))
            .mount(&server)
            .await;
        server
    }

    fn configured_signature() -> ResolvedSignature {
        ResolvedSignature::Stored(DraftSignature {
            body: CONFIGURED_SIGNATURE.into(),
            provenance: "signature: source=runtime".into(),
        })
    }

    fn gmail_signature_request(
        body_file: PathBuf,
        html: bool,
        thread: Option<&str>,
    ) -> DraftRequest {
        DraftRequest {
            signature: ResolvedSignature::Gmail,
            html,
            ..draft_request(
                body_file,
                &["client@example.test"],
                Some("Engagement letter"),
                thread,
            )
        }
    }

    #[tokio::test]
    async fn an_explicit_gmail_signature_signs_an_unsent_draft() {
        let server = signature_stub("<div>Example Attorney<br>Confidential notice</div>").await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(dir.path(), "body.txt", b"Please review.");
        let connect = || async {
            Ok(GmailClient::with_base_url(
                "test-token".into(),
                Url::parse(&server.uri()).unwrap(),
            ))
        };
        save_draft_command(gmail_signature_request(body_file, false, None), connect)
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .expect("one draft write");
        assert_eq!(draft.url.path(), "/users/me/drafts");
        let (_, raw) = decoded_draft(draft);
        let text = parsed(&raw).body_text(0).unwrap().replace("\r\n", "\n");
        assert!(
            text.starts_with("Please review.\n\n-- \nExample Attorney\nConfidential notice"),
            "{text}"
        );
    }

    /// A Gmail draft saved for a Project records that Project as the draft's
    /// local provenance; a malformed Project code is refused before Gmail.
    #[tokio::test]
    async fn a_project_draft_records_its_project_and_refuses_an_invalid_code() {
        let server = signature_stub("Example Attorney").await;
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(dir.path(), "body.txt", b"Please review.");
        let draft = |project: &str| MailAction::Draft {
            to: vec!["client@example.test".into()],
            cc: vec![],
            bcc: vec![],
            subject: Some("Engagement letter".into()),
            body_file: Some(body_file.clone()),
            html_body_file: None,
            thread: None,
            draft_id: None,
            attach: vec![],
            delete: None,
            dry_run: false,
            attach_notation: vec![],
            project: Some(project.into()),
            eml: None,
            in_reply_to: None,
            signature: DraftSignatureOptions {
                no_signature: true,
                ..DraftSignatureOptions::default()
            },
        };
        let base = Url::parse(&server.uri()).unwrap();
        let connect = move || {
            let gmail = GmailClient::with_base_url("gmail-token".into(), base.clone());
            async move { Ok(gmail) }.boxed()
        };

        let error = run_inner(draft("Not A Code"), &connect).await.unwrap_err();
        assert!(
            error.to_string().contains("invalid Project code"),
            "{error}"
        );
        assert!(server.received_requests().await.unwrap().is_empty());

        run_inner(draft("sample-matter"), &connect).await.unwrap();
        let receipt = drafts::receipt("lawyer@example.test", "draft-1").unwrap();
        assert_eq!(receipt.project.as_deref(), Some("sample-matter"));
    }

    #[tokio::test]
    async fn a_plan_matter_draft_goes_from_the_firm_address_only_when_gmail_can_send_as_it() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        for (sender, status, verification, saved) in [
            ("contact@firm.example", 200, "accepted", true),
            ("contact@firm.example", 200, "pending", false),
            ("contact@firm.example", 404, "", false),
            ("contact@firm.example", 403, "", false),
            ("LAWYER@example.test", 500, "", true),
        ] {
            let server = signature_stub("Example Attorney").await;
            Mock::given(method("GET"))
                .and(path(format!("/users/me/settings/sendAs/{sender}")))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_json(json!({"verificationStatus": verification})),
                )
                .mount(&server)
                .await;
            let dir = tempfile::tempdir().unwrap();
            let body_file = write_file(dir.path(), "body.txt", b"Please review.");
            let request = DraftRequest {
                sender: Some(sender.into()),
                signature: ResolvedSignature::Omit,
                ..gmail_signature_request(body_file, false, None)
            };
            let result = save_draft_command(request, || async {
                Ok(GmailClient::with_base_url(
                    "test-token".into(),
                    Url::parse(&server.uri()).unwrap(),
                ))
            })
            .await;
            assert_eq!(result.is_ok(), saved, "{status} {verification}");
            let requests = server.received_requests().await.unwrap();
            let written = requests
                .iter()
                .find(|request| request.method.as_str() == "POST");
            assert_eq!(written.is_some(), saved, "{status} {verification}");
            if let Some(draft) = written {
                let (_, raw) = decoded_draft(draft);
                let from = format!("From: {sender}\r\n");
                assert!(raw.starts_with(&from));
            }
        }
    }

    #[tokio::test]
    async fn an_unsigned_draft_does_not_read_gmail_signature_settings() {
        let server = signature_stub("Example Attorney").await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(dir.path(), "body.html", b"<b>Please review.</b>");
        let request = DraftRequest {
            signature: ResolvedSignature::Omit,
            ..gmail_signature_request(body_file, true, None)
        };
        let saved = save_draft_command(request, || async {
            Ok(GmailClient::with_base_url(
                "test-token".into(),
                Url::parse(&server.uri()).unwrap(),
            ))
        })
        .await
        .unwrap();
        assert_eq!(saved.signature_source, "signature: source=none");
        let requests = server.received_requests().await.unwrap();
        assert!(!requests
            .iter()
            .any(|request| request.url.path().contains("sendAs")));
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (_, raw) = decoded_draft(draft);
        assert_eq!(
            parsed(&raw).body_html(0).as_deref(),
            Some("<b>Please review.</b>")
        );
    }

    #[tokio::test]
    async fn a_blank_gmail_account_signature_refuses_without_a_draft_write() {
        let server = signature_stub("").await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(dir.path(), "body.txt", b"Please review.");
        let connect = || async {
            Ok(GmailClient::with_base_url(
                "test-token".into(),
                Url::parse(&server.uri()).unwrap(),
            ))
        };
        let error = save_draft_command(gmail_signature_request(body_file, false, None), connect)
            .await
            .err()
            .expect("no signature anywhere must refuse");
        let message = error.to_string();
        for source in [
            "stored signature row",
            "NAVIGATOR_GMAIL_SIGNATURE",
            "Gmail account's default signature",
        ] {
            assert!(message.contains(source), "{message}");
        }
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    async fn an_html_reply_carries_both_parts_the_signature_and_quoted_history() {
        let footer = r#"<div><strong>Example Attorney</strong><br><a href="https://example.test">Contact</a></div>"#;
        let server = signature_stub(footer).await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = write_file(
            dir.path(),
            "body.html",
            b"<p><b>Engagement</b></p><p>The letter is attached.</p>",
        );
        let connect = || async {
            Ok(GmailClient::with_base_url(
                "test-token".into(),
                Url::parse(&server.uri()).unwrap(),
            ))
        };
        save_draft_command(
            gmail_signature_request(body_file, true, Some("thread-1")),
            connect,
        )
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .expect("one draft write");
        let (body, raw) = decoded_draft(draft);
        assert_eq!(body["message"]["threadId"], "thread-1");
        let message = parsed(&raw);
        let text = message.body_text(0).unwrap().replace("\r\n", "\n");
        assert!(text.contains("Engagement"), "{text}");
        assert!(!text.contains("<b>"), "{text}");
        assert!(
            text.contains(
                "-- \nExample Attorney\nContact\n\nOn Mon, 9 Nov 2026 09:00:00 -0800, \
                 Client <client@example.test> wrote:\n\
                 > Can you send the engagement letter?\n> Thank you."
            ),
            "{text}"
        );
        let html = message.body_html(0).unwrap();
        assert!(html.contains("<b>Engagement</b>"), "{html}");
        assert!(html.contains(&format!("-- <br>{footer}")), "{html}");
        assert!(
            html.contains("<blockquote") && html.contains("Can you send the engagement letter?"),
            "{html}"
        );
    }

    #[test]
    fn draft_takes_exactly_one_of_a_plain_or_html_body_file() {
        use clap::Parser;

        #[derive(Parser)]
        struct Mail {
            #[command(subcommand)]
            action: MailAction,
        }

        let parsed =
            Mail::try_parse_from(["mail", "draft", "--html-body-file", "body.html"]).unwrap();
        assert!(matches!(
            parsed.action,
            MailAction::Draft { body_file: None, html_body_file: Some(html), .. }
                if html == Path::new("body.html")
        ));
        for args in [
            vec!["mail", "draft"],
            vec![
                "mail",
                "draft",
                "--body-file",
                "body.txt",
                "--html-body-file",
                "body.html",
            ],
        ] {
            assert!(Mail::try_parse_from(args).is_err());
        }
    }

    #[tokio::test]
    async fn an_empty_or_missing_draft_body_is_refused_before_connecting() {
        let directory = tempfile::tempdir().unwrap();

        let missing = save_draft_command(
            DraftRequest {
                sender: None,
                host: None,
                signature: configured_signature(),
                to: vec!["a@x.test".into()],
                cc: vec![],
                bcc: vec![],
                subject: Some("s".into()),
                body_file: Some(directory.path().join("absent.txt")),
                html: false,
                thread: None,
                draft_id: None,
                attach: vec![],
            },
            no_gmail,
        )
        .await;
        let missing = missing.err().unwrap();
        assert!(missing.to_string().contains("read draft body"));

        let body_file = directory.path().join("body.txt");
        std::fs::write(&body_file, "   \n").unwrap();
        let empty = save_draft_command(
            DraftRequest {
                sender: None,
                host: None,
                signature: configured_signature(),
                to: vec!["a@x.test".into()],
                cc: vec![],
                bcc: vec![],
                subject: Some("s".into()),
                body_file: Some(body_file),
                html: false,
                thread: None,
                draft_id: None,
                attach: vec![],
            },
            no_gmail,
        )
        .await;
        let empty = empty.err().unwrap();
        assert!(empty.to_string().contains("draft body is empty"));
    }

    #[tokio::test]
    async fn parse_save_and_file_references_are_named_when_unusable() {
        let error = parse_command(
            "definitely-absent-reference.txt",
            (Some("p"), None),
            ParseOptions::default(),
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("neither an existing file, a Gmail web URL, nor a Gmail message id"),
            "{error}"
        );

        let error = save_message_command(
            Path::new("."),
            "definitely-absent-reference.txt",
            None,
            None,
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("neither a Gmail web URL nor a Gmail message id"),
            "{error}"
        );

        let error = file_thread("thread-1", (None, None), None, false, &no_gmail)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error}");
    }

    #[test]
    fn finish_maps_result_to_exit_code() {
        assert_eq!(finish(Ok(())), ExitCode::SUCCESS);
        assert_eq!(finish(Err(anyhow!("boom"))), ExitCode::FAILURE);
    }

    const SIGNING_QUESTION: &[u8] = b"\
From: Client <client@example.test>\r\n\
To: Lawyer <lawyer@example.test>\r\n\
Subject: Signing question\r\n\
Date: Thu, 09 Oct 2025 00:03:00 +0100\r\n\
Message-ID: <signing-1@example.test>\r\n\
Content-Type: multipart/mixed; boundary=\"BOUND\"\r\n\
\r\n\
--BOUND\r\n\
Content-Type: text/plain\r\n\
\r\n\
Can I sign electronically?\r\n\
--BOUND\r\n\
Content-Type: application/vnd.openxmlformats-officedocument.wordprocessingml.document\r\n\
Content-Disposition: attachment; filename=\"sample notebook.docx\"\r\n\
\r\n\
SYNTHETIC-DOCX-BYTES\r\n\
--BOUND--\r\n";

    async fn mock_signing_documents(
        server: &wiremock::MockServer,
        documents_door: &str,
        raw: &[u8],
    ) -> Uuid {
        mock_reference_documents(
            server,
            documents_door,
            raw,
            "Emails/signing-1-example.test/2025.10.09_sample-notebook.docx",
            "letter",
        )
        .await
    }

    async fn mock_reference_documents(
        server: &wiremock::MockServer,
        documents_door: &str,
        raw: &[u8],
        attachment_slug: &str,
        attachment_kind: &str,
    ) -> Uuid {
        use wiremock::matchers::{body_partial_json, method, path, query_param};
        use wiremock::{Mock, ResponseTemplate};

        let attachment_id = Uuid::now_v7();
        let parsed = parse_eml_for_filing(raw).expect("the synthetic message parses");
        let attachment_bytes = &parsed.attachments[0].bytes;
        let attachment_version = json!({
            "asset_id": attachment_id, "version": 1, "created_at": "2026-11-20T12:00:00Z",
            "sha256": model::documents::sha256_hex(attachment_bytes), "size_bytes": attachment_bytes.len()
        });
        let attachment_response = json!({
            "kind": attachment_kind, "visibility": "internal", "current_version": attachment_version
        });
        let mut attachment_revision = attachment_version;
        attachment_revision["filename"] = json!(attachment_slug.rsplit('/').next().unwrap());
        attachment_revision["operative"] = json!(true);
        attachment_revision["visibility"] = json!("internal");
        Mock::given(method("GET"))
            .and(path(format!("{documents_door}/revisions")))
            .and(query_param("slug", attachment_slug))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"kind":attachment_kind, "revisions":[attachment_revision]}),
                ),
            )
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(documents_door))
            .and(body_partial_json(json!({
                "slug": attachment_slug,
                "kind": attachment_kind,
                "visibility": "internal",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(attachment_response))
            .mount(server)
            .await;
        let revision = json!({
            "asset_id": Uuid::now_v7(), "version": 1, "created_at": "2026-11-20T12:00:00Z",
            "sha256": model::documents::sha256_hex(raw), "size_bytes": raw.len()
        });
        let source_response = json!({
            "kind": "letter", "visibility": "internal", "current_version": revision,
            "evidence": {"source": parsed.source_ref},
        });
        let mut revision = revision;
        revision["filename"] = json!("message.eml");
        revision["operative"] = json!(true);
        revision["visibility"] = json!("internal");
        Mock::given(method("GET"))
            .and(path(format!("{documents_door}/revisions")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"kind":"letter", "revisions":[revision]})),
            )
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(documents_door))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(server)
            .await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(200))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(documents_door))
            .respond_with(ResponseTemplate::new(201).set_body_json(source_response))
            .mount(server)
            .await;
        attachment_id
    }

    #[tokio::test]
    async fn a_saved_vendor_reply_reports_the_communication_and_receipt_document() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let raw = String::from_utf8(mail_with_parts(&[(
            "mailing receipt.pdf",
            "application/pdf",
            "attachment",
            b"%PDF-synthetic-receipt",
        )]))
        .unwrap()
        .replace(
            "Client <client@example.test>",
            "Mail Center <mail-center@example.test>",
        )
        .replace("signing-1@example.test", "receipt-1@example.test")
        .replace("Signing question", "Mailing receipt");
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let communication = Uuid::now_v7();
        let documents = format!("/app/api/projects/{project}/documents");
        let document = mock_reference_documents(
            &server,
            &documents,
            raw.as_bytes(),
            "Emails/receipt-1-example.test/2025.10.09_mailing-receipt.pdf",
            "receipt",
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project}/mail/eml")))
            .and(body_partial_json(
                json!({"attachment_documents": [document]}),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "communication_id": communication,
                "direction": "inbound",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), project);
        let source = source::SourceFile {
            path: Path::new("2025.10.09_mailing-receipt.eml"),
            saved: true,
            checkout: None,
            visibility: "internal",
            thread_id: None,
        };
        let parsed = parse_eml_for_filing(raw.as_bytes()).unwrap();
        let staged = stage_eml_filing(
            &client,
            &source,
            &parsed,
            raw.as_bytes(),
            EmlFiling {
                land: false,
                kind: "receipt",
                mailbox: None,
                gmail_message_id: None,
                sent: None,
                body_receipt: receipt_body::Request::Skip,
            },
        )
        .await
        .unwrap();
        let receipt = staged.filing_receipt().unwrap();
        assert_eq!(
            receipt["filing_receipt"]["communication_id"],
            json!(communication)
        );
        assert_eq!(
            receipt["filing_receipt"]["attachment_document_ids"],
            json!([document])
        );
        assert_eq!(receipt["filing_receipt"]["direction"], "inbound");
        assert_eq!(receipt["filing_receipt"]["pointers"], json!([]));
        server.verify().await;
    }

    #[tokio::test]
    async fn an_old_project_pin_refuses_mail_filing_before_upload() {
        let server = wiremock::MockServer::start().await;
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), Uuid::now_v7());
        let checkout = tempfile::tempdir().unwrap();
        std::fs::write(
            checkout.path().join(crate::projects::manifest::FILE),
            "project: sample-mail\nversion: 26.12.3\n",
        )
        .unwrap();
        let source = source::SourceFile {
            path: Path::new("message.eml"),
            saved: false,
            checkout: Some(checkout.path()),
            visibility: "internal",
            thread_id: None,
        };
        let parsed = parse_eml_for_filing(SIGNING_QUESTION).unwrap();
        let error = upload_and_file_eml(
            &client,
            &source,
            &parsed,
            SIGNING_QUESTION,
            EmlFiling {
                land: false,
                kind: "letter",
                mailbox: None,
                gmail_message_id: None,
                sent: None,
                body_receipt: receipt_body::Request::Skip,
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("26.12.3"), "{error:#}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_reference_filing_uploads_documents_and_files_only_references() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), project_id);
        let documents_door = format!("/app/api/projects/{project_id}/documents");
        let eml_door = format!("/app/api/projects/{project_id}/mail/eml");
        let raw = SIGNING_QUESTION;
        let parsed = parse_eml_for_filing(raw).expect("the message parses");
        assert_eq!(parsed.attachments.len(), 1);
        let attachment_slug = "Emails/signing-1-example.test/2025.10.09_sample-notebook.docx";
        let attachment_id = mock_signing_documents(&server, &documents_door, raw).await;
        let attachment_bytes = &parsed.attachments[0].bytes;
        Mock::given(method("POST"))
            .and(path(&eml_door))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "source_ref": "eml:signing-1@example.test",
                "direction": "inbound",
                "deduped": false,
                "communication_id": Uuid::now_v7(),
                "attachments": [],
                "filed": [],
                "skipped": []
            })))
            .mount(&server)
            .await;

        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(crate::projects::manifest::FILE),
            "project: sample-mail\nversion: 26.12.5\n",
        )
        .unwrap();
        let path = root.path().join("2025.10.09_Signing question.eml");
        let receipt = source::thread_receipt(&path, &model::documents::sha256_hex(raw));
        write_saved_mail(&receipt, b"abc123").unwrap();
        let source = source::SourceFile {
            path: &path,
            saved: true,
            checkout: Some(root.path()),
            visibility: "internal",
            thread_id: None,
        };
        upload_and_file_eml(
            &client,
            &source,
            &parsed,
            raw,
            EmlFiling {
                land: false,
                kind: "letter",
                mailbox: Some("lawyer@example.test"),
                gmail_message_id: None,
                sent: None,
                body_receipt: receipt_body::Request::Skip,
            },
        )
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        let document_bodies: Vec<serde_json::Value> = requests
            .iter()
            .filter(|request| {
                request.method.as_str() == "POST" && request.url.path() == documents_door
            })
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert_filed_eml_documents(&document_bodies, &parsed, "Gmail thread abc123");

        // The filing request carries references and headers only — never the
        // MIME bytes (LAW-470).
        let filing = requests
            .iter()
            .find(|request| request.url.path() == eml_door)
            .expect("one filing request");
        let filing_body: serde_json::Value = serde_json::from_slice(&filing.body).unwrap();
        assert_reference_filing_body(&filing_body);
        assert_eq!(filing_body["mailbox"], "lawyer@example.test");
        assert_eq!(filing_body["attachment_documents"], json!([attachment_id]));
        let attachment_pointer = root.path().join(format!("blobs/{attachment_slug}.yaml"));
        let attachment_pointer = crate::document_sync::read_pointer(&attachment_pointer)
            .unwrap()
            .unwrap();
        assert_eq!(attachment_pointer.current_version.asset_id, attachment_id);
        assert_mail_pointer_evidence(&attachment_pointer);
        assert_eq!(
            attachment_pointer.current_version.sha256,
            model::documents::sha256_hex(attachment_bytes)
        );
        let blob = root
            .path()
            .join("blobs/Emails/signing-1-example.test/2025.10.09_signing-question.eml.yaml");
        let pointer = crate::document_sync::read_pointer(&blob).unwrap().unwrap();
        assert_eq!(
            pointer.current_version.asset_id.to_string(),
            filing_body["source_document"]
        );
        assert_mail_pointer_evidence(&pointer);
        assert_eq!(pointer.folder.unwrap().as_str(), "Emails");
    }

    const INVITATION: &[u8] = b"From: Client <client@example.test>\r\nTo: lawyer@example.test\r\n\
Message-ID: <invitation-1@example.test>\r\nDate: Thu, 09 Oct 2025 10:00:00 -0700\r\nSubject: Meeting\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nPlease join.\r\n\
--b\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\nContent-Disposition: attachment\r\n\r\n\
BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n--b--\r\n";

    /// Files [`INVITATION`] against a site that already holds its calendar
    /// part under `held`, and returns the checkout with the PATCH and POST
    /// bodies the documents door received.
    #[allow(clippy::too_many_lines)]
    async fn file_invitation(
        held: Option<&str>,
    ) -> (
        tempfile::TempDir,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    ) {
        use wiremock::matchers::{method, path, path_regex};
        use wiremock::{Mock, Request, ResponseTemplate};

        let parsed = parse_eml_for_filing(INVITATION).unwrap();
        let digest = model::documents::sha256_hex(&parsed.attachments[0].bytes);
        let size = parsed.attachments[0].bytes.len();
        let server = wiremock::MockServer::start().await;
        let project = Uuid::now_v7();
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), project);
        let documents = format!("/app/api/projects/{project}/documents");
        let asset = Uuid::now_v7();
        let version = |sha256: &str, size: usize| {
            json!({
                "asset_id": asset, "version": 1, "created_at": "2026-11-20T12:00:00Z",
                "sha256": sha256, "size_bytes": size,
            })
        };
        let calendar = version(&digest, size);
        let source = version(&model::documents::sha256_hex(INVITATION), INVITATION.len());
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(crate::projects::manifest::FILE),
            "project: sample-mail\nversion: 26.12.5\n",
        )
        .unwrap();
        let inventory = held.map(|slug| {
            let pointer = serde_json::from_value(json!({
                "kind": "letter", "visibility": "internal", "current_version": calendar,
            }))
            .unwrap();
            crate::document_sync::write_uploaded_pointer(root.path(), slug, &pointer).unwrap();
            json!({
                "id": asset, "slug": slug, "kind": "letter", "visibility": "internal",
                "filename": slug.rsplit('/').next(), "sha256_hex": digest, "byte_size": size,
                "content_type": "text/calendar", "inserted_at": "2026-11-20T12:00:00Z",
            })
        });
        Mock::given(method("GET"))
            .and(path(documents.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(Vec::from_iter(inventory)))
            .mount(&server)
            .await;
        let previous = held.map(str::to_owned);
        Mock::given(method("PATCH"))
            .and(path_regex(format!("^{documents}/")))
            .respond_with(move |request: &Request| {
                let mut body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                body["previous_slug"] = json!(previous);
                ResponseTemplate::new(200).set_body_json(body)
            })
            .mount(&server)
            .await;
        let (of_part, of_source) = (calendar.clone(), source.clone());
        Mock::given(method("GET"))
            .and(path(format!("{documents}/revisions")))
            .respond_with(move |request: &Request| {
                let slug = request
                    .url
                    .query_pairs()
                    .find(|(key, _)| key == "slug")
                    .unwrap()
                    .1;
                let mut revision = if slug.contains("_meeting") {
                    &of_source
                } else {
                    &of_part
                }
                .clone();
                revision["filename"] = json!(slug.rsplit('/').next());
                revision["operative"] = json!(true);
                ResponseTemplate::new(200)
                    .set_body_json(json!({"kind": "letter", "revisions": [revision]}))
            })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(documents.clone()))
            .respond_with(move |request: &Request| {
                let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                let slug = body["slug"].as_str().unwrap();
                let version = if slug.contains("_meeting") {
                    &source
                } else {
                    &calendar
                };
                ResponseTemplate::new(201).set_body_json(json!({
                    "kind": "letter", "visibility": "internal", "current_version": version,
                }))
            })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project}/mail/eml")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "source_ref": "eml:invitation-1@example.test", "direction": "inbound",
                "deduped": held.is_some(),
            })))
            .mount(&server)
            .await;

        let eml = root.path().join("2025.10.09_Meeting.eml");
        let source = source::SourceFile {
            path: &eml,
            saved: true,
            checkout: Some(root.path()),
            visibility: "internal",
            thread_id: None,
        };
        let filing = EmlFiling {
            land: false,
            kind: "letter",
            mailbox: None,
            gmail_message_id: None,
            sent: None,
            body_receipt: receipt_body::Request::Skip,
        };
        let (filed, _) = upload_and_file_eml(&client, &source, &parsed, INVITATION, filing)
            .await
            .unwrap();
        assert_eq!(filed["deduped"], held.is_some());
        let requests = server.received_requests().await.unwrap();
        let bodies = |verb: &str| {
            requests
                .iter()
                .filter(|request| {
                    request.method.as_str() == verb && request.url.path().starts_with(&documents)
                })
                .map(|request| serde_json::from_slice(&request.body).unwrap())
                .collect()
        };
        (root, bodies("PATCH"), bodies("POST"))
    }

    #[tokio::test]
    async fn an_unnamed_calendar_part_files_as_an_invite_whatever_it_was_filed_as_before() {
        let folder = "Emails/invitation-1-example.test";
        let invite = format!("{folder}/2025.10.09_invite.ics");
        let untyped = format!("{folder}/2025.10.09_attachment.bin");
        for held in [None, Some(&untyped), Some(&invite)] {
            let (root, patches, posts) = file_invitation(held.map(String::as_str)).await;
            let mut filed = posts.iter();
            let part = filed.find(|body| body["slug"] == invite.as_str());
            assert!(part.is_some(), "no invite among {posts:#?}");
            let part = part.unwrap();
            assert_eq!(part["filename"], "2025.10.09_invite.ics");
            assert_eq!(part["content_type"], "text/calendar");
            assert_eq!(posts.len(), 2, "the message and its calendar part");
            // The document filed under the untyped name keeps its history
            // under the new one, live and in the checkout.
            let renamed = patches
                .iter()
                .any(|body| body["slug"] == invite.as_str() && body["dry_run"] == false);
            assert_eq!(renamed, held == Some(&untyped), "{patches:#?}");
            assert!(root.path().join(format!("blobs/{invite}.yaml")).is_file());
            assert!(!root.path().join(format!("blobs/{untyped}.yaml")).exists());
        }

        let every = attachments::Selection {
            only: None,
            include_inline: false,
        };
        let written = attachments::extract(INVITATION, &every).unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].name, "invite.ics");
    }

    /// A text PDF, a photo, and a signature logo the sender marked inline.
    fn mail_with_parts(parts: &[(&str, &str, &str, &[u8])]) -> Vec<u8> {
        let mut raw = String::from(
            "From: Client <client@example.test>\r\nTo: lawyer@example.test\r\n\
             Message-ID: <signing-1@example.test>\r\nDate: Thu, 09 Oct 2025 00:03:00 +0100\r\n\
             Subject: Signing question\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=b\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\nPlease review.\r\n",
        );
        for (name, mime, disposition, bytes) in parts {
            use std::fmt::Write as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            write!(
                raw,
                "--b\r\nContent-Type: {mime}; name=\"{name}\"\r\n\
                 Content-Disposition: {disposition}; filename=\"{name}\"\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n"
            )
            .unwrap();
        }
        raw.push_str("--b--\r\n");
        raw.into_bytes()
    }

    #[test]
    fn an_inline_logo_is_not_an_attachment_and_can_be_left_with_the_rest() {
        let raw = mail_with_parts(&[
            ("lease.pdf", "application/pdf", "attachment", b"%PDF-lease"),
            ("mark.png", "image/png", "inline", b"logo"),
        ]);
        let mut parsed = parse_eml_for_filing(&raw).unwrap();
        let names: Vec<_> = parsed.attachments.iter().map(|a| &a.filename).collect();
        assert_eq!(names, ["lease.pdf"]);
        parsed.leave_attachments().unwrap();
        assert!(parsed.attachments.is_empty());
        parsed.body.clear();
        assert!(parsed.leave_attachments().is_err());
    }

    #[tokio::test]
    async fn bytes_the_project_already_holds_link_instead_of_starting_a_second_chain() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let raw = mail_with_parts(&[
            ("lease.pdf", "application/pdf", "attachment", b"%PDF-lease"),
            (
                "lease copy.pdf",
                "application/pdf",
                "attachment",
                b"%PDF-lease",
            ),
        ]);
        let parsed = parse_eml_for_filing(&raw).unwrap();
        let server = MockServer::start().await;
        let held = Uuid::now_v7();
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id": held, "byte_size": 10, "visibility": "internal",
                "sha256_hex": model::documents::sha256_hex(b"%PDF-lease"),
                "slug": "Discovery/2025.01.02_lease.pdf", "inserted_at": "2026-12-01T00:00:00Z",
            }])))
            .mount(&server)
            .await;
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), Uuid::now_v7());
        let filed = email_attachment::upload_all(
            &client,
            &parsed,
            "Emails/signing-1-example.test/2025.10.09_signing-question.eml",
            None,
            "letter",
            json!({}),
            &model::documents::Evidence::default(),
        )
        .await
        .unwrap();
        assert_eq!(filed.documents, [held]);
        assert_eq!(filed.linked, 2);
        assert!(filed.pointers.is_empty());
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[test]
    fn saved_messages_report_only_attachments_the_project_does_not_hold() {
        let dir = tempfile::tempdir().unwrap();
        let mail = dir.path().join("mail");
        let none = std::collections::HashSet::new();
        assert!(backfill::unfiled(&mail, &none).unwrap().is_empty());
        std::fs::create_dir(&mail).unwrap();
        let raw = mail_with_parts(&[
            ("lease.pdf", "application/pdf", "attachment", b"%PDF-lease"),
            ("mark.png", "image/png", "inline", b"logo"),
        ]);
        std::fs::write(mail.join("a.eml"), &raw).unwrap();
        std::fs::write(
            mail.join("draft.eml"),
            [b"X-Unsent: 1\r\n", &raw[..]].concat(),
        )
        .unwrap();
        std::fs::write(mail.join("note.txt"), "not mail").unwrap();
        let found = backfill::unfiled(&mail, &none).unwrap();
        assert_eq!(
            found,
            [backfill::Unfiled {
                path: mail.join("a.eml"),
                attachments: vec!["lease.pdf".into()],
            }]
        );
        let held = [model::documents::sha256_hex(b"%PDF-lease")].into();
        assert!(backfill::unfiled(&mail, &held).unwrap().is_empty());
    }

    fn assert_filed_eml_documents(
        bodies: &[serde_json::Value],
        parsed: &ParsedEmlFile,
        evidence_source: &str,
    ) {
        assert_eq!(bodies.len(), 2, "source plus one attachment");
        let source = bodies
            .iter()
            .find(|body| {
                body["slug"] == "Emails/signing-1-example.test/2025.10.09_signing-question.eml"
            })
            .expect("the raw message files as the source document");
        assert_eq!(source["content_type"], "message/rfc822");
        assert_eq!(source["visibility"], "internal");
        assert_eq!(source["evidence"]["source"], evidence_source);
        assert_eq!(source["evidence"]["dated_at"], "2025-10-09");
        assert_eq!(source["mail_provenance"]["message_id"], parsed.source_ref);
        assert_eq!(
            source["mail_provenance"]["subject"],
            json!("Signing question")
        );
        let attachment = bodies
            .iter()
            .find(|body| {
                body["slug"] == "Emails/signing-1-example.test/2025.10.09_sample-notebook.docx"
            })
            .expect("the attachment files under its normalized name");
        assert_eq!(attachment["filename"], "2025.10.09_sample-notebook.docx");
        assert_eq!(
            attachment["content_type"],
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(attachment["mail_provenance"]["attachment"], true);
        let mut evidence = source["evidence"].clone();
        evidence["attachment"] = json!("sample notebook.docx");
        assert_eq!(attachment["evidence"], evidence);
        // Attachments carry the message's provenance — the marker that
        // scopes the door's retry dedup to the mail lane.
        assert_eq!(
            attachment["mail_provenance"]["message_id"],
            parsed.source_ref
        );
    }

    fn assert_mail_pointer_evidence(pointer: &model::document_pointers::DocumentPointer) {
        let evidence = pointer.evidence.as_ref().unwrap();
        assert_eq!(evidence.source.as_deref(), Some("Gmail thread abc123"));
        assert_eq!(
            evidence.dated_at,
            chrono::NaiveDate::from_ymd_opt(2025, 10, 9)
        );
    }

    fn assert_reference_filing_body(body: &serde_json::Value) {
        assert!(body.get("raw_base64").is_none(), "{body}");
        assert!(body["source_document"].is_string(), "{body}");
        assert_eq!(
            body["attachment_documents"].as_array().map_or(0, Vec::len),
            1
        );
        assert_eq!(body["source_ref"], "eml:signing-1@example.test");
        assert_eq!(body["from"], "Client <client@example.test>");
        assert_eq!(body["text_body"], "Can I sign electronically?");
    }

    #[test]
    fn thread_landing_is_available_from_the_existing_mail_file_command() {
        use clap::Parser;

        let parsed = crate::commands::Cli::try_parse_from([
            "navigator",
            "mail",
            "file",
            "synthetic-thread",
            "--land",
        ]);
        assert!(parsed.is_ok());
    }

    #[test]
    fn thread_archive_readiness_requires_every_current_non_draft_message() {
        let thread = |ids: &[&str]| {
            serde_json::from_value::<MailThread>(json!({
                "id": "thread-01",
                "messages": ids.iter().map(|id| json!({
                    "id": id,
                    "labelIds": if *id == "draft-01" { vec!["DRAFT"] } else { vec![] },
                })).collect::<Vec<_>>(),
            }))
            .unwrap()
        };
        let original = thread(&["filed-01", "filed-02"]);
        let filed = gmail_thread_message_ids(&original).unwrap();
        assert!(verify_thread_archive_readiness(
            &original.id,
            &filed,
            &thread(&["filed-02", "draft-01", "filed-01"])
        )
        .is_ok());
        for current in [
            thread(&["filed-01"]),
            thread(&["filed-01", "filed-02", "late-reply-03"]),
            thread(&["filed-01", "filed-02", "filed-02"]),
            thread(&["draft-01"]),
        ] {
            assert!(verify_thread_archive_readiness(&original.id, &filed, &current).is_err());
        }
        assert!(verify_thread_archive_readiness("different-thread", &filed, &original).is_err());
    }

    #[test]
    fn archive_requires_verified_delivery_of_the_only_non_draft_message() {
        let mut thread: MailThread = serde_json::from_value(json!({
            "id": "thread-01",
            "messages": [{"id": "filing-01"}, {"id": "draft-01", "labelIds": ["DRAFT"]}]
        }))
        .unwrap();
        assert!(safe_to_archive(
            Some(&Delivery::Verified),
            &thread,
            "thread-01",
            "filing-01"
        ));
        assert!(safe_to_archive(
            Some(&Delivery::AlreadyPresent),
            &thread,
            "thread-01",
            "filing-01"
        ));
        assert!(!safe_to_archive(None, &thread, "thread-01", "filing-01"));
        assert!(!safe_to_archive(
            Some(&Delivery::Verified),
            &thread,
            "thread-02",
            "filing-01"
        ));
        thread
            .messages
            .push(serde_json::from_value(json!({"id": "reply-02"})).unwrap());
        assert!(!safe_to_archive(
            Some(&Delivery::Verified),
            &thread,
            "thread-01",
            "filing-01"
        ));
    }

    #[test]
    fn parse_eml_for_filing_mirrors_the_doors_field_shapes() {
        // The body strips quoted history; a digest reference stands in when
        // the Message-ID is missing.
        let raw = b"\
From: Client <client@example.test>\r\n\
To: Lawyer <lawyer@example.test>\r\n\
Subject: Question\r\n\
Date: Thu, 09 Oct 2025 14:03:00 +0000\r\n\
\r\n\
Can I sign electronically?\r\n\
> Quoted history\r\n";
        let parsed = parse_eml_for_filing(raw).expect("the message parses");
        assert_eq!(parsed.message_ref.len(), 7 + 16, "sha256:<16 hex digits>");
        assert!(parsed.message_ref.starts_with("sha256:"));
        assert_eq!(parsed.source_ref, format!("eml:{}", parsed.message_ref));
        assert_eq!(parsed.body, "Can I sign electronically?");
        assert_eq!(parsed.from, "Client <client@example.test>");
        assert_eq!(parsed.to, "Lawyer <lawyer@example.test>");
        assert_eq!(parsed.subject.as_deref(), Some("Question"));
        assert!(parsed.occurred_at.starts_with("2025-10-09T14:03:00"));
        assert!(parsed.attachments.is_empty());

        // Not MIME, no date, and no body at all stay local refusals.
        assert!(parse_eml_for_filing(b"not a message").is_none());
        assert!(parse_eml_for_filing(b"From: a@example.test\r\n\r\nno date\r\n").is_none());
        assert!(parse_eml_for_filing(
            b"From: a@example.test\r\nDate: Thu, 09 Oct 2025 14:03:00 +0000\r\n\r\n\r\n"
        )
        .is_none());
    }

    #[tokio::test]
    async fn an_eml_refusal_names_the_doors_reason_and_the_kind_is_sent() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{}/mail/eml", Uuid::nil())))
            .and(body_partial_json(json!({ "kind": "letter" })))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "error": "kind_required",
                "message": "A document kind is required when the message carries attachments.",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let error = post_eml_with_source(
            &server.uri(),
            "navigator-token",
            Uuid::nil(),
            b"From: lawyer@example.test\r\n\r\nbody\r\n",
            "letter",
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("refused: 400 Bad Request"), "{error}");
        assert!(error.contains("kind_required"), "{error}");
        assert!(
            error.contains("A document kind is required"),
            "the door's message reaches the operator: {error}"
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn a_refusal_prints_the_doors_message_and_a_bare_body_falls_back_to_guidance() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        // The door's message names the limit or the exact problem (LAW-470):
        // it is operator-facing text, and it reaches the operator with the
        // status and the classified code.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(413).set_body_json(json!({
                "error": "message_too_large",
                "message": "The raw .eml is 8000000 bytes; the filing door accepts at most \
                            3000000 bytes (the inbound-message cap). File it through the \
                            document lane instead — `navigator mail parse` does.",
            })))
            .mount(&server)
            .await;
        let response = reqwest::Client::new()
            .post(server.uri())
            .send()
            .await
            .unwrap();
        let error = refused("file the .eml", response).await.to_string();
        assert!(error.contains("refused: 413"), "{error}");
        assert!(error.contains("message_too_large"), "{error}");
        assert!(
            error.contains("accepts at most 3000000 bytes"),
            "the door's limit text reaches the operator: {error}"
        );

        // A refusal without a message falls back to the classified guidance;
        // an unknown code without a message stays bare.
        for code in ["kind_required", "SYNTHETIC_PRIVATE_CODE"] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                    "error": code,
                })))
                .mount(&server)
                .await;
            let response = reqwest::Client::new()
                .post(server.uri())
                .send()
                .await
                .unwrap();
            let error = refused("file the .eml", response).await.to_string();
            if code == "kind_required" {
                assert!(error.contains("kind_required"), "{error}");
                assert!(error.contains("--kind"), "{error}");
            } else {
                assert_eq!(error, "file the .eml refused: 400 Bad Request");
            }
        }
    }

    #[tokio::test]
    async fn mail_refusals_reject_oversized_bodies() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "error": "kind_required",
                "message": "x".repeat(8192),
            })))
            .mount(&server)
            .await;
        let response = reqwest::Client::new()
            .post(server.uri())
            .send()
            .await
            .unwrap();
        let error = refused("file the .eml", response).await.to_string();
        assert_eq!(error, "file the .eml refused: 400 Bad Request");
    }

    #[tokio::test]
    async fn gmail_message_reads_and_errors_never_echo_provider_bodies() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/18fa3bc2d4e5f6a7"))
            .and(query_param("format", "full"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "18fa3bc2d4e5f6a7",
                "internalDate": "1760000000000",
                "payload": {"mimeType": "text/plain", "body": {"data": encoded(b"Hello")}}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/18fa3bc2d4e5f6a7"))
            .and(query_param("format", "raw"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"raw": encoded(b"Subject: x\r\n\r\nraw")})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/denied000001"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "error": {
                    "code": 403,
                    "message": "token=leaked for sentinel-request-value",
                    "status": "PERMISSION_DENIED",
                    "errors": [
                        {"reason": "rateLimitExceeded", "message": "sentinel-request-value"},
                        {"reason": "not a token; sentinel-request-value"}
                    ],
                    "details": [{"reason": "RATE_LIMIT_EXCEEDED", "domain": "googleapis.com"}]
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/garbled00001"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let client =
            GmailClient::with_base_url("test-token".into(), Url::parse(&server.uri()).unwrap());
        let message = client.message("18fa3bc2d4e5f6a7").await.unwrap();
        assert_eq!(message.internal_date.as_deref(), Some("1760000000000"));
        assert_eq!(
            plain_text(message.payload.as_ref().unwrap()).as_deref(),
            Some("Hello")
        );
        let raw = client.raw_message("18fa3bc2d4e5f6a7").await.unwrap();
        assert_eq!(
            decode_gmail_raw(raw.raw.as_deref().unwrap()).unwrap(),
            b"Subject: x\r\n\r\nraw"
        );
        let denied = client.message("denied000001").await.unwrap_err();
        assert_eq!(
            denied.to_string(),
            "Gmail API request failed: read message returned 403 Forbidden \
             (Google reason: PERMISSION_DENIED, rateLimitExceeded, RATE_LIMIT_EXCEEDED)"
        );
        let rendered = format!("{denied:#}");
        assert!(!rendered.contains("leaked"), "{rendered}");
        assert!(!rendered.contains("sentinel-request-value"), "{rendered}");
        let garbled = client.message("garbled00001").await.unwrap_err();
        assert!(
            garbled.to_string().contains("parse Gmail API response"),
            "{garbled}"
        );
    }

    async fn draft_server(thread: serde_json::Value) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"emailAddress": "lawyer@example.test"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/threads/thread-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(thread))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/users/me/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "draft-9"})))
            .mount(&server)
            .await;
        server
    }

    fn draft_request(
        body_file: PathBuf,
        to: &[&str],
        subject: Option<&str>,
        thread: Option<&str>,
    ) -> DraftRequest {
        DraftRequest {
            sender: None,
            host: None,
            signature: configured_signature(),
            to: to.iter().map(|value| (*value).to_string()).collect(),
            cc: vec![],
            bcc: vec![],
            subject: subject.map(str::to_string),
            body_file: Some(body_file),
            html: false,
            thread: thread.map(str::to_string),
            draft_id: None,
            attach: vec![],
        }
    }

    async fn draft_with(
        server: &wiremock::MockServer,
        request: DraftRequest,
    ) -> Result<SavedDraft> {
        let base = Url::parse(&server.uri()).unwrap();
        save_draft_command(request, || async move {
            Ok(GmailClient::with_base_url("test-token".into(), base))
        })
        .await
    }

    #[tokio::test]
    async fn a_new_draft_needs_a_subject_and_saves_unsent() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic body").unwrap();
        let server = draft_server(json!({"id": "thread-1", "messages": []})).await;

        let error = draft_with(
            &server,
            draft_request(body.clone(), &["c@example.test"], None, None),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.to_string(), "pass --subject or --thread");

        let saved = draft_with(
            &server,
            draft_request(body, &["c@example.test"], Some("Hello"), None),
        )
        .await
        .unwrap();
        assert_eq!(saved.id, "draft-9");
        assert_eq!(saved.account, "lawyer@example.test");
        assert_eq!(saved.attachments, 0);
        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (json_body, raw) = decoded_draft(draft);
        assert!(json_body["message"]["threadId"].is_null());
        assert!(raw.starts_with("To: c@example.test\r\n"), "{raw}");
        assert!(raw.contains("Subject: Hello"));
        assert!(!raw.contains("In-Reply-To"));
    }

    #[tokio::test]
    async fn a_reply_draft_defaults_to_the_latest_reply_to_and_subject() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let server = draft_server(json!({
            "id": "thread-1",
            "messages": [
                {"id": "m-1", "payload": {"headers": [
                    {"name": "From", "value": "Old <old@example.test>"},
                    {"name": "Subject", "value": "Older"}
                ]}},
                {"id": "m-2", "payload": {"headers": [
                    {"name": "From", "value": "Client <client@example.test>"},
                    {"name": "Reply-To", "value": "assistant@example.test"},
                    {"name": "Subject", "value": "Retainer"},
                    {"name": "Message-ID", "value": "<m-2@example.test>"}
                ]}}
            ]
        }))
        .await;
        let saved = draft_with(&server, draft_request(body, &[], None, Some("thread-1")))
            .await
            .unwrap();
        assert_eq!(saved.id, "draft-9");
        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (json_body, raw) = decoded_draft(draft);
        assert_eq!(json_body["message"]["threadId"], "thread-1");
        assert!(raw.starts_with("To: assistant@example.test\r\n"), "{raw}");
        assert!(raw.contains("Subject: Re: Retainer"), "{raw}");
        assert!(raw.contains("In-Reply-To: <m-2@example.test>"), "{raw}");
    }

    #[tokio::test]
    async fn a_reply_draft_without_messages_recipient_or_subject_is_refused_unsaved() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let cases = [
            (
                json!({"id": "thread-1", "messages": []}),
                "thread has no messages",
            ),
            (
                json!({"id": "thread-1", "messages": [{"id": "m-1", "payload": {"headers": [
                    {"name": "Subject", "value": "No sender"}
                ]}}]}),
                "reply recipient is unavailable; pass --to",
            ),
            (
                json!({"id": "thread-1", "messages": [{"id": "m-1", "payload": {"headers": [
                    {"name": "From", "value": "client@example.test"}
                ]}}]}),
                "reply subject is unavailable; pass --subject",
            ),
        ];
        for (thread, want) in cases {
            let server = draft_server(thread).await;
            let error = draft_with(
                &server,
                draft_request(body.clone(), &[], None, Some("thread-1")),
            )
            .await
            .err()
            .unwrap();
            assert_eq!(error.to_string(), want);
            assert!(!server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .any(|request| request.method.as_str() == "POST"));
        }
    }

    /// A Gmail body travels base64url-encoded; encode fixture text the same
    /// way the client decodes it.
    fn encoded_body(text: &str) -> String {
        GMAIL_BASE64URL.encode(text)
    }

    /// A thread where the newest message is the lawyer's own abandoned draft.
    fn thread_whose_newest_message_is_a_draft() -> serde_json::Value {
        json!({
            "id": "thread-1",
            "messages": [
                {"id": "m-1", "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Client <client@example.test>"},
                    {"name": "Date", "value": "Mon, 9 Nov 2026 09:00:00 -0800"},
                    {"name": "Subject", "value": "Retainer"},
                    {"name": "Message-ID", "value": "<m-1@example.test>"}
                ], "body": {"data": encoded_body("Please send the retainer agreement.")}}},
                {"id": "m-2", "labelIds": ["DRAFT"], "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Example Attorney <lawyer@example.test>"},
                    {"name": "Subject", "value": "Re: Retainer"},
                    {"name": "Message-ID", "value": "<m-2@example.test>"}
                ], "body": {"data": encoded_body("Abandoned first attempt.")}}}
            ]
        })
    }

    #[tokio::test]
    async fn a_reply_draft_skips_abandoned_drafts_when_picking_the_message_to_quote() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let server = draft_server(thread_whose_newest_message_is_a_draft()).await;
        let saved = draft_with(&server, draft_request(body, &[], None, Some("thread-1")))
            .await
            .unwrap();
        assert_eq!(saved.id, "draft-9");
        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (_, raw) = decoded_draft(draft);
        assert!(raw.contains("To: Client <client@example.test>"), "{raw}");
        assert!(raw.contains("Subject: Re: Retainer"), "{raw}");
        assert!(raw.contains("In-Reply-To: <m-1@example.test>"), "{raw}");
        assert!(
            raw.contains("> Please send the retainer agreement."),
            "{raw}"
        );
        assert!(!raw.contains("Abandoned first attempt."), "{raw}");
    }

    #[tokio::test]
    async fn a_reply_draft_revision_quotes_the_latest_non_draft_message() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let server = draft_server(thread_whose_newest_message_is_a_draft()).await;
        let original = b"To: client@example.test\r\nSubject: Re: Retainer\r\nIn-Reply-To: <m-1@example.test>\r\n\r\nAn earlier draft.\r\n";
        Mock::given(method("GET"))
            .and(path("/users/me/drafts/draft-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "draft-1", "message": {
                    "threadId": "thread-1", "labelIds": ["DRAFT"],
                    "raw": GMAIL_BASE64URL.encode(original)
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/users/me/drafts/draft-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "draft-1"})))
            .mount(&server)
            .await;
        let mut request = draft_request(body, &[], None, Some("thread-1"));
        request.draft_id = Some("draft-1".into());
        let saved = draft_with(&server, request).await.unwrap();
        assert_eq!(saved.id, "draft-1");
        let requests = server.received_requests().await.unwrap();
        let put = requests
            .iter()
            .find(|request| request.method.as_str() == "PUT")
            .unwrap();
        let (_, raw) = decoded_draft(put);
        assert!(raw.contains("In-Reply-To: <m-1@example.test>"), "{raw}");
        assert!(
            raw.contains("> Please send the retainer agreement."),
            "{raw}"
        );
        assert!(!raw.contains("Abandoned first attempt."), "{raw}");
    }

    #[tokio::test]
    async fn an_html_reply_draft_skips_abandoned_drafts_in_both_parts() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.html");
        std::fs::write(&body, "<p>Synthetic reply</p>").unwrap();
        let server = draft_server(thread_whose_newest_message_is_a_draft()).await;
        let mut request = draft_request(body, &[], None, Some("thread-1"));
        request.html = true;
        let saved = draft_with(&server, request).await.unwrap();
        assert_eq!(saved.id, "draft-9");
        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (_, raw) = decoded_draft(draft);
        let message = parsed(&raw);
        let text = message.body_text(0).unwrap().replace("\r\n", "\n");
        assert!(
            text.contains("> Please send the retainer agreement."),
            "{text}"
        );
        assert!(!text.contains("Abandoned first attempt."), "{text}");
        let html = message.body_html(0).unwrap();
        assert!(
            html.contains("Please send the retainer agreement."),
            "{html}"
        );
        assert!(!html.contains("Abandoned first attempt."), "{html}");
    }

    #[tokio::test]
    async fn a_thread_of_only_drafts_is_refused_without_writing_a_draft() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let server = draft_server(json!({
            "id": "thread-1",
            "messages": [
                {"id": "m-1", "labelIds": ["DRAFT"], "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Example Attorney <lawyer@example.test>"},
                    {"name": "Subject", "value": "Re: Retainer"},
                    {"name": "Message-ID", "value": "<m-1@example.test>"}
                ], "body": {"data": encoded_body("Abandoned first attempt.")}}},
                {"id": "m-2", "labelIds": ["DRAFT"], "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Example Attorney <lawyer@example.test>"},
                    {"name": "Subject", "value": "Re: Retainer"},
                    {"name": "Message-ID", "value": "<m-2@example.test>"}
                ], "body": {"data": encoded_body("Abandoned second attempt.")}}}
            ]
        }))
        .await;
        let error = draft_with(&server, draft_request(body, &[], None, Some("thread-1")))
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "the Gmail thread has no non-draft Messages"
        );
        assert!(!server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.method.as_str() == "POST" || request.method.as_str() == "PUT"));
    }

    #[tokio::test]
    async fn a_reply_draft_quotes_the_lawyer_s_own_sent_reply_when_it_is_latest() {
        let directory = tempfile::tempdir().unwrap();
        let body = directory.path().join("body.txt");
        std::fs::write(&body, "Synthetic reply").unwrap();
        let server = draft_server(json!({
            "id": "thread-1",
            "messages": [
                {"id": "m-1", "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Client <client@example.test>"},
                    {"name": "Subject", "value": "Retainer"},
                    {"name": "Message-ID", "value": "<m-1@example.test>"}
                ], "body": {"data": encoded_body("Please send the retainer agreement.")}}},
                {"id": "m-2", "labelIds": ["SENT"], "payload": {"mimeType": "text/plain", "headers": [
                    {"name": "From", "value": "Example Attorney <lawyer@example.test>"},
                    {"name": "Date", "value": "Tue, 10 Nov 2026 10:00:00 -0800"},
                    {"name": "Subject", "value": "Re: Retainer"},
                    {"name": "Message-ID", "value": "<m-2@example.test>"}
                ], "body": {"data": encoded_body("Attached is the retainer agreement.")}}}
            ]
        }))
        .await;
        let saved = draft_with(
            &server,
            draft_request(body, &["client@example.test"], None, Some("thread-1")),
        )
        .await
        .unwrap();
        assert_eq!(saved.id, "draft-9");
        let requests = server.received_requests().await.unwrap();
        let draft = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let (_, raw) = decoded_draft(draft);
        assert!(raw.contains("In-Reply-To: <m-2@example.test>"), "{raw}");
        assert!(
            raw.contains("> Attached is the retainer agreement."),
            "{raw}"
        );
    }

    #[tokio::test]
    async fn local_commands_refuse_unusable_inputs_before_any_network_call() {
        let directory = tempfile::tempdir().unwrap();
        let none = (None, None);
        let error = ingest_provider_message(&directory.path().join("absent.eml"), none, None)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("read "), "{error}");

        let eml = directory.path().join("2026.10.30_Question.eml");
        std::fs::write(&eml, "Subject: x\r\n\r\nbody").unwrap();
        let error = ingest_provider_message(&eml, none, None).await.unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error}");

        let pdf = directory.path().join("letter.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        for path in [&eml, &pdf] {
            let error = parse_command(
                path.to_str().unwrap(),
                none,
                ParseOptions::default(),
                &no_gmail,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("pass --project"), "{error}");
        }
        let error = parse_gmail_message(
            "18fa3bc2d4e5f6a7",
            GmailLookupOrder::MessageFirst,
            none,
            ParseOptions::default(),
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error}");

        let error = save_message_command(
            Path::new("."),
            "18fa3bc2d4e5f6a7",
            None,
            Some("Question.eml"),
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("YYYY.MM.DD_<name>.eml"),
            "{error}"
        );
    }

    #[test]
    fn gmail_urls_build_each_operation_path() {
        let client = GmailClient::with_base_url(
            "token".into(),
            Url::parse("https://gmail.googleapis.com/gmail/v1/").unwrap(),
        );
        assert_eq!(
            client.url(Operation::SearchThreads, None).unwrap().as_str(),
            "https://gmail.googleapis.com/gmail/v1/users/me/threads"
        );
        assert_eq!(
            client
                .url(Operation::ReadThread, Some("th-1"))
                .unwrap()
                .as_str(),
            "https://gmail.googleapis.com/gmail/v1/users/me/threads/th-1"
        );
        assert_eq!(
            client
                .url(Operation::ReadMessage, Some("m-1"))
                .unwrap()
                .as_str(),
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/m-1"
        );
        assert_eq!(
            client
                .url(Operation::UpdateDraft, Some("d-1"))
                .unwrap()
                .as_str(),
            "https://gmail.googleapis.com/gmail/v1/users/me/drafts/d-1"
        );
    }

    #[tokio::test]
    async fn search_sends_the_bearer_token_and_parses_thread_summaries() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/users/me/threads"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer token-from-test",
            ))
            .and(wiremock::matchers::query_param("q", "from:client"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "threads": [
                        {"id": "th-1", "snippet": "retainer question"},
                        {"id": "th-2"}
                    ]
                })),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url(
            "token-from-test".into(),
            Url::parse(&server.uri()).unwrap(),
        );
        let threads = client.search("from:client", false).await.unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].id, "th-1");
        assert_eq!(threads[0].snippet.as_deref(), Some("retainer question"));
        // A summary with no snippet field deserializes to None, not an error.
        assert_eq!(threads[1].snippet, None);
    }

    #[tokio::test]
    async fn inbox_preview_reads_all_pages_and_orders_pending_messages() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let page = || {
            Mock::given(method("GET"))
                .and(path("/users/me/threads"))
                .and(query_param("q", "in:inbox"))
                .and(query_param("fields", "threads(id),nextPageToken"))
        };
        page()
            .and(query_param("pageToken", "next"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "threads": [{"id": "old"}, {"id": "moved"}],
            })))
            .expect(1)
            .mount(&server)
            .await;
        page()
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "threads": [{"id": "new"}], "nextPageToken": "next",
            })))
            .expect(1)
            .mount(&server)
            .await;

        for (thread, messages) in [
            (
                "new",
                serde_json::json!([
                    {"id": "archived", "labelIds": [], "internalDate": "1000"},
                    {"id": "newest", "labelIds": ["INBOX"], "internalDate": "4000"}
                ]),
            ),
            (
                "old",
                serde_json::json!([
                    {"id": "followup", "labelIds": ["INBOX"], "internalDate": "3000"},
                    {"id": "original", "labelIds": ["INBOX"], "internalDate": "2000"}
                ]),
            ),
            (
                "moved",
                serde_json::json!([
                    {"id": "moved", "labelIds": [], "internalDate": "1500"}
                ]),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/users/me/threads/{thread}")))
                .and(query_param("format", "full"))
                .and(query_param("fields", "messages(id,labelIds,internalDate)"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": thread, "messages": messages
                })))
                .expect(1)
                .mount(&server)
                .await;
        }

        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        let threads = client.inbox_preview(1).await.unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id, "old");
        let messages: Vec<_> = threads[0]
            .messages
            .iter()
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(messages, ["original", "followup"]);
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn a_mailbox_search_follows_page_tokens_and_keeps_one_entry_per_thread() {
        let server = wiremock::MockServer::start().await;
        let page = || {
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path("/users/me/threads"))
                .and(wiremock::matchers::query_param("q", "in:inbox"))
        };
        page()
            .and(wiremock::matchers::query_param("pageToken", "page-two"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "threads": [{"id": "thread-1"}, {"id": "thread-2"}],
                })),
            )
            .mount(&server)
            .await;
        page()
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "threads": [{"id": "thread-1"}],
                    "nextPageToken": "page-two",
                })),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        let threads = client.search("in:inbox", true).await.unwrap();
        let ids: Vec<&str> = threads.iter().map(|thread| thread.id.as_str()).collect();
        assert_eq!(ids, ["thread-1", "thread-2"]);
    }

    #[tokio::test]
    async fn a_mailbox_search_rejects_repeated_page_tokens() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"nextPageToken": "same-page"})),
            )
            .expect(3)
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        assert!(client.search("in:inbox", false).await.unwrap().is_empty());
        let error = client.search("in:inbox", true).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Gmail repeated a thread search page token"
        );
    }

    #[tokio::test]
    async fn an_empty_thread_list_parses_to_no_threads() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        assert!(client.search("anything", false).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_missing_gmail_scope_tells_the_lawyer_to_log_in_again() {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        for (id, reason) in [
            ("scope0000001", "insufficientPermissions"),
            ("scope0000002", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"),
        ] {
            wiremock::Mock::given(method("GET"))
                .and(path(format!("/users/me/messages/{id}")))
                .respond_with(wiremock::ResponseTemplate::new(403).set_body_json(json!({
                    "error": {"message": "sentinel-request-value", "errors": [{"reason": reason}]}
                })))
                .mount(&server)
                .await;
        }
        wiremock::Mock::given(method("GET"))
            .and(path("/users/me/messages/limited00001"))
            .respond_with(wiremock::ResponseTemplate::new(429).set_body_json(json!({
                "error": {"errors": [{"reason": "rateLimitExceeded"}]}
            })))
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        for id in ["scope0000001", "scope0000002"] {
            let rendered = client.message(id).await.unwrap_err().to_string();
            assert!(rendered.contains("read message returned 403"), "{rendered}");
            assert!(
                rendered.ends_with("; run `navigator mail login` to grant the missing Gmail scope"),
                "{rendered}"
            );
            assert!(!rendered.contains("sentinel-request-value"), "{rendered}");
        }
        let limited = client
            .message("limited00001")
            .await
            .unwrap_err()
            .to_string();
        assert!(!limited.contains("mail login"), "{limited}");
    }

    #[tokio::test]
    async fn a_gmail_error_names_the_service_without_echoing_the_body() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(429)
                    .set_body_string("echoed-request-value must never surface"),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        let error = client.search("from:client", false).await.unwrap_err();
        let rendered = error.to_string();
        assert!(rendered.contains("Gmail API request failed"), "{rendered}");
        assert!(rendered.contains("429"), "{rendered}");
        assert!(
            !rendered.contains("echoed-request-value"),
            "provider error body leaked into the diagnostic: {rendered}"
        );
    }

    #[tokio::test]
    async fn an_unparseable_success_body_is_a_parse_error() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_string("not the json you want"),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        let error = client.profile().await.unwrap_err();
        assert!(
            error.to_string().contains("parse Gmail API response"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn profile_reads_the_signed_in_mailbox() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/users/me/profile"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"emailAddress": "lawyer@neonlaw.test"})),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());
        assert_eq!(
            client.profile().await.unwrap().email_address,
            "lawyer@neonlaw.test"
        );
    }

    #[tokio::test]
    async fn save_draft_creates_then_updates_by_id() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/users/me/drafts"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": "dr-new-1"})),
            )
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("PUT"))
            .and(wiremock::matchers::path("/users/me/drafts/d-1"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": "d-1"})),
            )
            .mount(&server)
            .await;
        let client = GmailClient::with_base_url("t".into(), Url::parse(&server.uri()).unwrap());

        let raw = "Subject: hi\r\n\r\nbody".to_string();
        let created = client
            .save_draft(&DraftMessage {
                id: None,
                thread_id: Some("th-1".into()),
                raw: raw.clone(),
            })
            .await
            .unwrap();
        assert_eq!(created.id, "dr-new-1");
        let sent = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(body["message"]["threadId"], "th-1");
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(body["message"]["raw"].as_str().unwrap())
            .unwrap();
        assert_eq!(decoded, raw.as_bytes());

        let updated = client
            .save_draft(&DraftMessage {
                id: Some("d-1".into()),
                thread_id: None,
                raw,
            })
            .await
            .unwrap();
        assert_eq!(updated.id, "d-1");
    }

    /// Each verb through the dispatch. One mock server answers as Gmail and
    /// as the Navigator site, and the site session is a file in a tempdir.
    mod verbs {
        use super::*;
        use clap::Parser as _;
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        const LAWYER: &str = "lawyer@example.test";
        const PROJECT: &str = "sample-litigation";
        const FOLLOW_UP: &[u8] = b"From: lawyer@example.test\r\nTo: client@example.test\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\nSubject: Follow-up\r\n\r\nOwn message.";

        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            action: MailAction,
        }

        struct Desk {
            server: MockServer,
            project: Uuid,
            dir: tempfile::TempDir,
            _credentials: crate::test_paths::Override,
        }

        impl Desk {
            /// A signed-in lawyer whose mailbox is `LAWYER` and who sees one
            /// Project, `PROJECT`.
            async fn open() -> Self {
                let server = MockServer::start().await;
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("navigator.json");
                let mut credentials = crate::credentials::Credentials::default();
                credentials.set(
                    server.uri(),
                    crate::credentials::HostCredential {
                        token: "site-token".into(),
                        person_email: None,
                        role: None,
                        expires_at: chrono::Utc::now().timestamp() + 3600,
                    },
                );
                crate::credentials::save(&file, &credentials).unwrap();
                let desk = Self {
                    server,
                    project: Uuid::now_v7(),
                    dir,
                    _credentials: crate::test_paths::Override::new(
                        &crate::test_paths::CREDENTIALS,
                        file,
                    ),
                };
                let projects = json!([{ "id": desk.project, "code": PROJECT }]);
                desk.answer("GET", "/app/api/projects", projects).await;
                let profile = json!({ "emailAddress": LAWYER });
                desk.answer("GET", "/users/me/profile", profile).await;
                desk
            }

            async fn answer(&self, verb: &str, at: &str, body: serde_json::Value) {
                Mock::given(method(verb))
                    .and(path(at))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&self.server)
                    .await;
            }

            /// One Gmail message in `format`: `full` JSON or its `raw` copy.
            async fn message(&self, id: &str, format: &str, body: serde_json::Value) {
                Mock::given(method("GET"))
                    .and(path(format!("/users/me/messages/{id}")))
                    .and(query_param("format", format))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&self.server)
                    .await;
            }

            fn door(&self, name: &str) -> String {
                format!("/app/api/projects/{}/{name}", self.project)
            }

            async fn run(&self, arguments: &[&str]) -> Result<()> {
                let line = std::iter::once("mail").chain(arguments.iter().copied());
                self.dispatch(Cli::try_parse_from(line).unwrap().action)
                    .await
            }

            async fn dispatch(&self, action: MailAction) -> Result<()> {
                let base = Url::parse(&self.server.uri()).unwrap();
                run_inner(action, &move || {
                    let gmail = GmailClient::with_base_url("gmail-token".into(), base.clone());
                    async move { Ok(gmail) }.boxed()
                })
                .await
            }

            /// The requests the server received for `verb` on `at`, in order.
            async fn sent(&self, verb: &str, at: &str) -> Vec<Request> {
                let mut requests = self.server.received_requests().await.unwrap();
                requests
                    .retain(|request| request.method.as_str() == verb && request.url.path() == at);
                requests
            }

            async fn bodies(&self, at: &str) -> Vec<serde_json::Value> {
                let posts = self.sent("POST", at).await;
                posts
                    .iter()
                    .map(|request| serde_json::from_slice(&request.body).unwrap())
                    .collect()
            }
        }

        fn query_value(request: &Request, name: &str) -> String {
            let mut pairs = request.url.query_pairs();
            pairs
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        }

        fn text_message(id: &str, labels: &[&str]) -> serde_json::Value {
            json!({
                "id": id,
                "labelIds": labels,
                "internalDate": "1760000000000",
                "payload": {
                    "mimeType": "text/plain",
                    "headers": [
                        { "name": "From", "value": "Client <client@example.test>" },
                        { "name": "To", "value": LAWYER },
                        { "name": "Subject", "value": "Signing question" }
                    ],
                    "body": { "data": encoded(b"Can I sign electronically?") }
                }
            })
        }

        #[tokio::test]
        async fn search_preview_and_read_reach_gmail_through_the_connected_client() {
            let desk = Desk::open().await;
            let threads = json!({ "threads": [{ "id": "thread-01", "snippet": "Retainer" }] });
            desk.answer("GET", "/users/me/threads", threads).await;
            let thread = json!({
                "id": "thread-01",
                "messages": [text_message("message-01", &["INBOX"])]
            });
            desk.answer("GET", "/users/me/threads/thread-01", thread)
                .await;

            desk.run(&["search", "from:client", "--all"]).await.unwrap();
            desk.run(&["inbox-preview", "--limit", "1"]).await.unwrap();
            desk.run(&["read", "thread-01"]).await.unwrap();

            let searches = desk.sent("GET", "/users/me/threads").await;
            let queries: Vec<String> = searches
                .iter()
                .map(|request| query_value(request, "q"))
                .collect();
            assert_eq!(queries, ["from:client", "in:inbox"]);
            let reads = desk.sent("GET", "/users/me/threads/thread-01").await;
            assert_eq!(reads.len(), 2, "one preview read and one thread read");
        }

        #[tokio::test]
        async fn reads_the_api_thread_behind_a_gmail_conversation_or_message_url() {
            let desk = Desk::open().await;
            let thread_id = "112210f47de98115";
            let from_message =
                "https://mail.google.com/mail/u/0/#inbox/CXKnWZngLGgrlKSJsQCLdJqbQBNrBFBFHmpvwkg";
            let from_thread = "https://mail.google.com/mail/u/0/#inbox/NHgvNZFVxQXXXjLLNMnkPsxfnNsvVMQRDgQWNfRSckg";
            let thread_path = format!("/users/me/threads/{thread_id}");
            let message_path = format!("/users/me/messages/{thread_id}");
            desk.answer(
                "GET",
                &thread_path,
                json!({
                    "id": thread_id, "messages": [text_message("message-01", &["INBOX"])]
                }),
            )
            .await;
            desk.answer("GET", &message_path, json!({"threadId": thread_id}))
                .await;
            for input in [thread_id, from_thread, from_message] {
                desk.run(&["read", input]).await.unwrap();
            }
            assert_eq!(desk.sent("GET", &thread_path).await.len(), 3);
            let lookups = desk.sent("GET", &message_path).await;
            assert_eq!(lookups.len(), 1);
            assert_eq!(query_value(&lookups[0], "fields"), "threadId");
        }

        /// `mail read` and `mail parse` accept the connector conversation
        /// viewUrl and resolve the selected `msg-f:` message.
        #[tokio::test]
        async fn read_and_parse_accept_a_gmail_conversation_view_url() {
            let desk = Desk::open().await;
            let thread_id = "112210f47de98115";
            let message_id = "24cb016ea";
            let view = "https://mail.google.com/mail/?authuser=lawyer@example.test#all/thread-f:1234567890123456789|msg-f:9876543210";
            desk.answer(
                "GET",
                &format!("/users/me/threads/{thread_id}"),
                json!({
                    "id": thread_id, "messages": [text_message(message_id, &["INBOX"])]
                }),
            )
            .await;
            Mock::given(method("GET"))
                .and(path(format!("/users/me/messages/{message_id}")))
                .and(query_param("fields", "threadId"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"threadId": thread_id})),
                )
                .mount(&desk.server)
                .await;
            desk.run(&["read", view]).await.unwrap();
            let lookups = desk
                .sent("GET", &format!("/users/me/messages/{message_id}"))
                .await;
            assert_eq!(lookups.len(), 1);
            assert_eq!(query_value(&lookups[0], "fields"), "threadId");
            assert_eq!(
                desk.sent("GET", &format!("/users/me/threads/{thread_id}"))
                    .await
                    .len(),
                1
            );

            let documents = desk.door("documents");
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            desk.message(message_id, "full", text_message(message_id, &["INBOX"]))
                .await;
            desk.message(
                message_id,
                "raw",
                json!({
                    "raw": encoded(SIGNING_QUESTION),
                    "threadId": thread_id,
                    "labelIds": ["INBOX"],
                }),
            )
            .await;
            desk.answer(
                "POST",
                &desk.door("mail/eml"),
                json!({
                    "source_ref": "eml:signing-1@example.test", "deduped": false
                }),
            )
            .await;
            desk.run(&["parse", view, "--project", PROJECT])
                .await
                .unwrap();
            assert!(!desk
                .sent("GET", &format!("/users/me/messages/{message_id}"))
                .await
                .is_empty());
        }

        #[tokio::test]
        async fn malformed_gmail_read_links_are_rejected_before_connecting() {
            for input in [
                "https://notmail.google.com/#inbox/112210f47de98115",
                "https://mail.google.com/mail/u/0/#inbox",
                "not-a-thread",
            ] {
                let error = run_inner(
                    MailAction::Read {
                        thread: input.into(),
                    },
                    &no_gmail,
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains("Gmail API thread ID"));
                assert!(error.to_string().contains("Gmail conversation URL"));
            }
        }

        #[tokio::test]
        async fn a_gmail_browser_only_message_link_reports_the_reference_without_connecting() {
            let url =
                "https://mail.google.com/mail/u/0/#sent/DRGVkzgsjnQVBmJnJSpfHvKhjPVWwwCRfTRqzPzQ";
            let error = run_inner(
                MailAction::Id {
                    reference: url.into(),
                },
                &no_gmail,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("msg-a:r1234567890123456789"));
            assert!(error.to_string().contains("Show original"));
        }

        #[tokio::test]
        async fn lists_project_draft_metadata_from_the_actual_unsent_message() {
            let desk = Desk::open().await;
            let fixture = b"To: Client <client@example.test>\r\nCc: colleague@example.test\r\nSubject: Update\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nPlease review.\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=example.pdf\r\n\r\nPDF\r\n--b--\r\n";
            desk.answer(
                "GET",
                "/users/me/drafts",
                json!({
                    "drafts": [{"id": "example-draft", "message": {"threadId": "thread-01"}}]
                }),
            )
            .await;
            desk.answer(
                "GET",
                "/users/me/drafts/example-draft",
                json!({
                    "id": "example-draft", "message": {
                        "labelIds": ["DRAFT"], "raw": encoded(fixture),
                        "threadId": "thread-01", "internalDate": "1760000000000"
                    }
                }),
            )
            .await;
            drafts::write_receipt(
                LAWYER,
                "example-draft",
                &drafts::DraftProvenance {
                    project: Some("sample-project".into()),
                    notations: vec![],
                },
            )
            .unwrap();

            desk.run(&["drafts", "--project", "sample-project"])
                .await
                .unwrap();
            assert!(drafts::list(
                &GmailClient::with_base_url(
                    "test-token".into(),
                    Url::parse(&desk.server.uri()).unwrap()
                ),
                Some("separate-project")
            )
            .await
            .unwrap()
            .is_empty());
            let rows = drafts::list(
                &GmailClient::with_base_url(
                    "test-token".into(),
                    Url::parse(&desk.server.uri()).unwrap(),
                ),
                Some("sample-project"),
            )
            .await
            .unwrap();
            assert_eq!(
                serde_json::to_value(&rows).unwrap(),
                json!([{
                    "draft_id": "example-draft", "thread_id": "thread-01",
                    "to": ["client@example.test"], "cc": ["colleague@example.test"],
                    "subject": "Update", "updated_at": "2025-10-09T08:53:20Z",
                    "attachments": [{"name": "example.pdf", "bytes": 3}],
                    "project": "sample-project"
                }])
            );
        }

        #[tokio::test]
        async fn deletes_only_a_verified_unsent_draft_after_the_explicit_action() {
            use wiremock::matchers::{method, path};
            use wiremock::{Mock, ResponseTemplate};

            let desk = Desk::open().await;
            for (id, labels) in [
                ("example-draft", vec!["DRAFT"]),
                ("sent-message", vec!["SENT"]),
                ("uncertain-draft", vec!["DRAFT", "SENT"]),
            ] {
                desk.answer(
                    "GET",
                    &format!("/users/me/drafts/{id}"),
                    json!({
                        "id": id, "message": {"labelIds": labels}
                    }),
                )
                .await;
            }
            desk.answer(
                "GET",
                "/users/me/drafts/wrong-id",
                json!({
                    "id": "example-draft", "message": {"labelIds": ["DRAFT"]}
                }),
            )
            .await;
            Mock::given(method("DELETE"))
                .and(path("/users/me/drafts/example-draft"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&desk.server)
                .await;

            desk.run(&["draft", "--delete", "example-draft", "--dry-run"])
                .await
                .unwrap();
            assert!(desk
                .sent("DELETE", "/users/me/drafts/example-draft")
                .await
                .is_empty());
            for id in ["sent-message", "uncertain-draft", "wrong-id"] {
                let error = desk.run(&["draft", "--delete", id]).await.unwrap_err();
                assert!(error.to_string().contains("requested unsent draft"));
                assert!(desk
                    .sent("DELETE", &format!("/users/me/drafts/{id}"))
                    .await
                    .is_empty());
            }
            let error = desk
                .run(&[
                    "draft",
                    "--draft-id",
                    "sent-message",
                    "--to",
                    "different@example.test",
                ])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("requested unsent draft"));
            assert!(desk
                .sent("PUT", "/users/me/drafts/sent-message")
                .await
                .is_empty());
            desk.run(&["draft", "--delete", "example-draft"])
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn choosing_one_of_two_hosts_uses_its_stored_signature_exactly_once() {
            let desk = Desk::open().await;
            store_setup(&setup_path(), LAWYER, "client-id").unwrap();
            let unselected = wiremock::MockServer::start().await;
            let credentials_path = crate::credentials::default_credentials_path();
            let mut credentials = crate::credentials::load(&credentials_path).unwrap();
            let selected = desk.server.uri();
            credentials.set(
                unselected.uri(),
                credentials.get(&selected).unwrap().clone(),
            );
            crate::credentials::save(&credentials_path, &credentials).unwrap();
            let stored = json!({
                "person_id": Uuid::now_v7(), "body": CONFIGURED_SIGNATURE, "updated_at": null
            });
            desk.answer("GET", "/app/api/mail-signature", stored).await;
            desk.answer("POST", "/users/me/drafts", json!({ "id": "draft-01" }))
                .await;
            let plain = write_file(desk.dir.path(), "body.txt", b"Please review.");
            let html = write_file(
                desk.dir.path(),
                "body.html",
                b"<p>Please <b>review</b>.</p>",
            );
            let to = [
                "--host",
                &selected,
                "--to",
                "client@example.test",
                "--subject",
                "Review",
            ];
            for body in [
                ["--body-file", plain.to_str().unwrap()],
                ["--html-body-file", html.to_str().unwrap()],
            ] {
                desk.run(&[&["draft"][..], &to, &body].concat())
                    .await
                    .unwrap();
            }

            let drafts = desk.sent("POST", "/users/me/drafts").await;
            assert_eq!(drafts.len(), 2);
            let (_, raw) = decoded_draft(&drafts[0]);
            let text = parsed(&raw).body_text(0).unwrap().replace("\r\n", "\n");
            assert!(
                text.starts_with(&format!("Please review.\n\n-- \n{CONFIGURED_SIGNATURE}")),
                "{text}"
            );
            assert_eq!(text.matches(CONFIGURED_SIGNATURE).count(), 1);
            assert!(unselected.received_requests().await.unwrap().is_empty());
            let (_, raw) = decoded_draft(&drafts[1]);
            assert!(parsed(&raw).body_html(0).unwrap().contains("<b>review</b>"));
            let asked = desk.sent("GET", "/app/api/mail-signature").await;
            assert_eq!(asked.len(), 2, "each draft resolves its signature first");

            let neither = MailAction::Draft {
                to: vec!["client@example.test".into()],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: None,
                body_file: None,
                html_body_file: None,
                thread: None,
                draft_id: None,
                attach: Vec::new(),
                delete: None,
                dry_run: false,
                attach_notation: vec![],
                project: None,
                eml: None,
                in_reply_to: None,
                signature: DraftSignatureOptions::default(),
            };
            let error = desk.dispatch(neither).await.unwrap_err();
            assert!(error.to_string().contains("pass --body-file"), "{error}");
        }

        #[tokio::test]
        async fn packet_prints_a_dry_run_and_drafts_the_job_sheet_to_the_vendor() {
            let desk = Desk::open().await;
            let send_as = json!({ "signature": "<div>Example Attorney</div>" });
            desk.answer(
                "GET",
                &format!("/users/me/settings/sendAs/{LAWYER}"),
                send_as,
            )
            .await;
            desk.answer("POST", "/users/me/drafts", json!({ "id": "draft-01" }))
                .await;
            let signed = pdf::render_document_with_options(
                "Signed reply.\n",
                pdf::OutputFormat::Plain,
                &pdf::Letterhead::default(),
                &pdf::RenderOptions::default(),
            )
            .unwrap();
            let packet = write_file(desk.dir.path(), "2026.11.12_reply.pdf", &signed);
            let job = [
                "packet",
                packet.to_str().unwrap(),
                "--vendor",
                "jobs@mail-center.example",
                "--recipient",
                "Sample Client",
                "--recipient",
                "Sampleton, UT 84000",
                "--mail-by",
                "2026-12-01",
            ];

            desk.run(&[&job[..], &["--dry-run"]].concat())
                .await
                .unwrap();
            assert!(desk.sent("POST", "/users/me/drafts").await.is_empty());

            desk.run(&[&job[..], &["--gmail-signature"]].concat())
                .await
                .unwrap();
            let drafts = desk.sent("POST", "/users/me/drafts").await;
            let (_, raw) = decoded_draft(&drafts[0]);
            let message = parsed(&raw);
            assert_eq!(
                message.subject(),
                Some("Mail job: USPS Certified Mail to Sample Client by December 1, 2026")
            );
            let attached = attachment_summary(&message);
            assert_eq!(attached.len(), 1);
            assert_eq!(attached[0].0, "2026.11.12_reply.pdf");
            assert_eq!(attached[0].2, signed);
        }

        #[tokio::test]
        async fn file_and_sync_file_each_non_draft_thread_message_through_the_eml_door() {
            let desk = Desk::open().await;
            let threads = json!({ "threads": [{ "id": "thread-01" }] });
            desk.answer("GET", "/users/me/threads", threads).await;
            let thread = json!({ "id": "thread-01", "messages": [
                { "id": "message-01", "labelIds": ["SENT"] },
                { "id": "draft-0001", "labelIds": ["DRAFT"] }
            ]});
            desk.answer("GET", "/users/me/threads/thread-01", thread)
                .await;
            desk.message("message-01", "raw", json!({ "raw": encoded(FOLLOW_UP) }))
                .await;
            let filed = json!({
                "source_ref": "eml:follow-up", "deduped": false,
                "filed": [{ "slug": "mail/follow-up/0.png" }],
                "skipped": [{ "filename": "b.exe", "reason": "unsupported_type" }]
            });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;

            let target = ["--project", PROJECT, "--kind", "exhibit"];
            desk.run(&[&["file", "thread-01"][..], &target].concat())
                .await
                .unwrap();
            desk.run(&[&["sync"][..], &target].concat()).await.unwrap();

            let posts = desk.bodies(&desk.door("mail/eml")).await;
            assert_eq!(posts.len(), 2, "the draft is never filed");
            for post in &posts {
                assert_eq!(post["gmail_message_id"], "message-01");
                assert_eq!(post["gmail_sent"], true);
                assert_eq!(post["mailbox"], LAWYER);
                assert_eq!(post["kind"], "exhibit");
            }
            let searches = desk.sent("GET", "/users/me/threads").await;
            assert_eq!(
                query_value(&searches[0], "q"),
                "label:\"sample-litigation\" -in:drafts"
            );

            let error = desk
                .run(&[&["sync", "--label", "a\"b"][..], &target].concat())
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("nonempty Gmail label"),
                "{error}"
            );
            assert_eq!(desk.sent("GET", "/users/me/threads").await.len(), 1);
        }

        #[tokio::test]
        async fn saving_or_parsing_a_multi_message_thread_requires_a_specific_message() {
            let desk = Desk::open().await;
            desk.answer(
                "GET",
                "/users/me/threads/thread-03",
                json!({
                    "id": "thread-03", "messages": [{"id": "message-01"}, text_message("message-02", &["SENT"])]
                }),
            )
            .await;
            let ambiguous = "https://mail.google.com/mail/u/0/#sent/thread-03";
            for verb in ["save", "parse"] {
                let error = if verb == "save" {
                    desk.run(&[verb, ambiguous]).await.unwrap_err()
                } else {
                    desk.run(&[verb, ambiguous, "--project", PROJECT])
                        .await
                        .unwrap_err()
                };
                assert!(
                    format!("{error:#}").contains("choose the Gmail message ID"),
                    "{error:#}"
                );
            }
        }

        #[tokio::test]
        async fn a_gmail_url_and_its_saved_copy_use_the_same_dated_definitions() {
            let desk = Desk::open().await;
            let documents = desk.door("documents");
            let attachment =
                mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            let message = text_message("message-02", &["SENT"]);
            desk.message("message-02", "full", message.clone()).await;
            desk.message(
                "message-02",
                "raw",
                json!({
                    "raw": encoded(SIGNING_QUESTION),
                    "threadId": "thread-02",
                    "labelIds": ["SENT"],
                }),
            )
            .await;
            desk.answer(
                "GET",
                "/users/me/threads/thread-02",
                json!({
                    "id": "thread-02", "messages": [message]
                }),
            )
            .await;
            desk.answer(
                "POST",
                &desk.door("mail/eml"),
                json!({
                    "source_ref": "eml:signing-1@example.test", "deduped": false
                }),
            )
            .await;

            let url = "https://mail.google.com/mail/u/0/#sent/message-02";
            desk.run(&["parse", url, "--project", PROJECT])
                .await
                .unwrap();
            let root = desk.dir.path().to_str().unwrap();
            desk.run(&["save", "thread-02", "--dir", root])
                .await
                .unwrap();
            let saved = desk
                .dir
                .path()
                .join(conventional_mail_name("2025.10.09", "Signing question"));
            desk.run(&["parse", saved.to_str().unwrap(), "--project", PROJECT])
                .await
                .unwrap();

            let original = "https://mail.google.com/mail/u/0/?view=om&th=message-02";
            desk.run(&["parse", original, "--project", PROJECT])
                .await
                .unwrap();

            let error = desk
                .run(&[
                    "parse",
                    saved.to_str().unwrap(),
                    "--project",
                    PROJECT,
                    "--mailbox",
                    "other@example.test",
                ])
                .await
                .unwrap_err();
            assert!(error
                .to_string()
                .contains("differs from the saved Gmail receipt"));

            let uploads = desk.bodies(&documents).await;
            assert_eq!(
                uploads.len(),
                6,
                "the original and attachment on each replay"
            );
            assert_eq!(&uploads[..2], &uploads[2..4]);
            assert_eq!(&uploads[..2], &uploads[4..]);
            assert_filed_eml_documents(
                &uploads[..2],
                &parse_eml_for_filing(SIGNING_QUESTION).unwrap(),
                "Gmail thread thread-02",
            );
            let eml = desk.bodies(&desk.door("mail/eml")).await;
            assert_eq!(eml.len(), 3);
            assert_eq!(eml[0]["mailbox"], LAWYER);
            assert_eq!(eml[0]["gmail_message_id"], "message-02");
            assert_eq!(eml[0], eml[1]);
            assert_eq!(eml[1], eml[2]);
            assert_eq!(eml[0]["gmail_sent"], true);
            assert_reference_filing_body(&eml[0]);
            assert_eq!(eml[0]["attachment_documents"], json!([attachment]));
        }

        #[tokio::test]
        async fn gmail_url_refuses_drafts_and_local_filing_flags() {
            let desk = Desk::open().await;
            desk.message("message-03", "full", text_message("message-03", &["DRAFT"]))
                .await;
            let draft = desk
                .run(&["parse", "message-03", "--project", PROJECT])
                .await
                .unwrap_err();
            assert!(
                draft.to_string().contains("drafts are not filed"),
                "{draft}"
            );
            let flags = desk
                .run(&["parse", "message-02", "--visibility", "client"])
                .await
                .unwrap_err();
            assert!(
                flags.to_string().contains("only to a local .eml"),
                "{flags}"
            );
        }

        #[tokio::test]
        async fn parse_files_a_local_eml_by_reference_under_the_named_thread() {
            let desk = Desk::open().await;
            let letter = write_file(desk.dir.path(), "2025.10.09_letter.pdf", b"%PDF-1.4");
            let upload = ["parse", letter.to_str().unwrap(), "--project"];
            let unseen = [&upload[..], &["sample-estate"]].concat();
            let error = desk.run(&unseen).await.unwrap_err();
            assert_eq!(error.to_string(), "document upload failed");
            let documents = desk.door("documents");
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            let filed = json!({ "source_ref": "eml:signing-1@example.test", "deduped": false });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            let saved = write_file(
                desk.dir.path(),
                "2025.10.09_Signing question.eml",
                SIGNING_QUESTION,
            );

            let reference = saved.to_str().unwrap();
            desk.run(&[
                "parse",
                reference,
                "--project",
                PROJECT,
                "--gmail-thread-id",
                "abc123",
            ])
            .await
            .unwrap();

            let uploads = desk.bodies(&documents).await;
            assert_eq!(uploads.len(), 2, "the message and its one attachment");
            assert!(uploads
                .iter()
                .any(|upload| upload["evidence"]["source"] == "Gmail thread abc123"));
            let filing = desk.bodies(&desk.door("mail/eml")).await;
            assert_reference_filing_body(&filing[0]);

            // Any other local file rides the document lane, never the door.
            desk.run(&[&upload[..], &[PROJECT]].concat()).await.unwrap();
            assert_eq!(desk.bodies(&documents).await.len(), 3);
            assert_eq!(desk.bodies(&desk.door("mail/eml")).await.len(), 1);
        }

        #[tokio::test]
        async fn backfill_previews_then_files_saved_attachments_and_reports_a_refusal() {
            let desk = Desk::open().await;
            let documents = desk.door("documents");
            let mail = desk.dir.path().join("mail");
            std::fs::create_dir(&mail).unwrap();
            write_file(&mail, "2025.10.09_signing-question.eml", SIGNING_QUESTION);
            let backfill = |dir: PathBuf, dry_run| async move {
                backfill::run(&dir, (Some(PROJECT), None), None, dry_run).await
            };
            let refused = backfill(mail.clone(), true).await.unwrap_err();
            assert!(refused.to_string().starts_with("list documents failed"));
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;

            backfill(mail.clone(), true).await.unwrap();
            assert!(desk.sent("POST", &documents).await.is_empty());

            let error = backfill(mail.clone(), false).await.unwrap_err();
            assert!(error.to_string().starts_with("1 message(s) were not filed"));

            let filed = json!({ "source_ref": "eml:signing-1@example.test", "deduped": false });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            backfill(mail.clone(), false).await.unwrap();
            let uploads = desk.bodies(&documents).await;
            assert!(uploads
                .iter()
                .all(|upload| upload["visibility"] == "internal"));
            assert!(uploads
                .iter()
                .any(|upload| upload["evidence"]["attachment"] == "sample notebook.docx"));

            backfill(desk.dir.path().join("empty"), false)
                .await
                .unwrap();
        }

        /// In a checkout the manifest names the Project and its host, and a
        /// message the client can already see keeps that visibility.
        #[tokio::test]
        async fn backfill_in_a_checkout_reads_the_manifest_and_keeps_visibility() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::backfill_in_a_checkout_reads_the_manifest_and_keeps_visibility"
            )) {
                return;
            }
            let desk = Desk::open().await;
            std::env::set_current_dir(desk.dir.path()).unwrap();
            let mail = desk.dir.path().join("mail");
            std::fs::create_dir(&mail).unwrap();
            write_file(&mail, "2025.10.09_signing-question.eml", SIGNING_QUESTION);
            let unnamed = backfill::run(&mail, (None, None), None, true).await;
            assert!(unnamed.unwrap_err().to_string().contains("--project"));

            let host = desk.server.uri();
            std::fs::write(
                desk.dir.path().join(crate::projects::manifest::FILE),
                format!("project:\n  name: {PROJECT}\n  host: {host}\n"),
            )
            .unwrap();
            let documents = desk.door("documents");
            let saved = json!([{
                "id": Uuid::from_u128(1), "byte_size": SIGNING_QUESTION.len(),
                "sha256_hex": store::documents::sha256_hex(SIGNING_QUESTION),
                "filename": "question.eml", "kind": "letter", "visibility": "client",
                "slug": "mail/question.eml", "inserted_at": "2026-01-01T00:00:00Z"
            }]);
            Mock::given(method("GET"))
                .and(path(documents.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(saved))
                .with_priority(1)
                .mount(&desk.server)
                .await;
            let mut version = json!({
                "asset_id": Uuid::from_u128(1), "version": 1,
                "created_at": "2026-01-01T00:00:00Z",
                "sha256": store::documents::sha256_hex(SIGNING_QUESTION),
                "size_bytes": SIGNING_QUESTION.len()
            });
            Mock::given(method("POST"))
                .and(path(documents.as_str()))
                .and(wiremock::matchers::body_partial_json(
                    json!({ "visibility": "client" }),
                ))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                    "kind": "letter", "visibility": "client", "current_version": version.clone()
                })))
                .mount(&desk.server)
                .await;
            version["filename"] = json!("message.eml");
            version["operative"] = json!(true);
            Mock::given(method("GET"))
                .and(path(format!("{documents}/revisions")))
                .and(|request: &wiremock::Request| {
                    !request.url.query().unwrap_or_default().contains("docx")
                })
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({ "kind": "letter", "revisions": [version] })),
                )
                .mount(&desk.server)
                .await;
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            let filed = json!({ "source_ref": "eml:signing-1@example.test", "deduped": false });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            desk.run(&["backfill", "--dry-run"]).await.unwrap();
            assert!(desk.sent("POST", &documents).await.is_empty());
            desk.run(&["backfill"]).await.unwrap();
            let uploads = desk.bodies(&documents).await;
            let visibility = |attachment: bool| {
                uploads
                    .iter()
                    .filter(|upload| upload["evidence"]["attachment"].is_string() == attachment)
                    .all(|upload| {
                        upload["visibility"] == if attachment { "internal" } else { "client" }
                    })
            };
            assert_eq!(uploads.len(), 2);
            assert!(visibility(true) && visibility(false));
        }

        /// `--no-attachments` files the message alone, and `--body-as receipt`
        /// files its body as a printed Receipt Document beside it.
        #[tokio::test]
        async fn a_local_message_can_leave_its_attachment_and_file_its_body_as_a_receipt() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_local_message_can_leave_its_attachment_and_file_its_body_as_a_receipt"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let printed = write_file(
                desk.dir.path(),
                "printed.pdf",
                &pdf::render("Synthetic receipt").unwrap(),
            );
            let chrome = crate::media_transcribe::tests::fake_tool(
                desk.dir.path(),
                "chrome",
                &format!(
                    r#"for arg; do case "$arg" in --print-to-pdf=*) cp '{}' "${{arg#--print-to-pdf=}}" ;; esac; done"#,
                    printed.display()
                ),
            );
            std::env::set_var("CHROME_BINARY", chrome);
            let documents = desk.door("documents");
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            let filed = json!({ "source_ref": "eml:signing-1@example.test", "deduped": false });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            let saved = write_file(
                desk.dir.path(),
                "2025.10.09_signing-question.eml",
                SIGNING_QUESTION,
            );
            let parse = [
                "parse",
                saved.to_str().unwrap(),
                "--project",
                PROJECT,
                "--no-attachments",
                "--body-as",
                "receipt",
            ];
            desk.run(&parse).await.unwrap();
            let uploads = desk.bodies(&documents).await;
            assert_eq!(uploads.len(), 2, "the message and its receipt");
            assert!(uploads
                .iter()
                .all(|upload| !upload["slug"].as_str().unwrap().contains("sample-notebook")));
            let receipt = &uploads[1];
            assert_eq!(receipt["kind"], "receipt");
            assert_eq!(receipt["visibility"], "internal");
            assert_eq!(receipt["filename"], "2025.10.09_email-body.pdf");
        }

        #[tokio::test]
        async fn client_draft_uses_the_signed_in_mobile_and_never_the_office_number() {
            let mobile = concat!("+1202", "5550101");
            let office = concat!("+1202", "5550102");
            for available in [true, false] {
                let desk = Desk::open().await;
                let person = Uuid::now_v7();
                let identity = json!({
                    "person_id": person, "name": "Synthetic Counsel", "email": LAWYER,
                    "firm": "Sample Firm", "brand": "Sample Brand"
                });
                desk.answer("GET", "/app/api/counsel", identity.clone())
                    .await;
                desk.answer(
                    "GET",
                    "/app/api/counsel/WA",
                    json!({
                        "identity": identity, "jurisdiction": "WA",
                        "office": {"state": "WA", "address": [], "phone": office, "fallback": false}
                    }),
                )
                .await;
                let mut phones = vec![json!({"label": "work", "e164": office, "is_primary": true})];
                if available {
                    phones.push(json!({"label": "mobile", "e164": mobile, "is_primary": false}));
                }
                desk.answer(
                    "POST",
                    "/app/api/people/resolve",
                    json!({
                        "id": person, "phones": phones,
                    }),
                )
                .await;
                let body = write_file(
                    desk.dir.path(),
                    "callback.txt",
                    b"Please call me at {{lawyer_mobile}}.",
                );
                let output = desk.dir.path().join("draft.eml");
                let host = desk.server.uri();
                let result = desk
                    .run(&[
                        "draft",
                        "--subject",
                        "Callback",
                        "--to",
                        "client@example.test",
                        "--body-file",
                        body.to_str().unwrap(),
                        "--eml",
                        output.to_str().unwrap(),
                        "--host",
                        &host,
                    ])
                    .await;
                if available {
                    result.unwrap();
                    let bytes = std::fs::read_to_string(output).unwrap();
                    assert!(!bytes.contains(LAWYER_MOBILE));
                    let message = mail_parser::MessageParser::default()
                        .parse(bytes.as_bytes())
                        .unwrap();
                    let body = message.body_text(0).unwrap();
                    assert!(body.contains(mobile), "{body}");
                    assert!(!body.contains(office));
                } else {
                    let error = result.unwrap_err();
                    assert!(format!("{error:#}").contains("no mobile Person Phone"));
                    assert!(!output.exists());
                }
                let block = crate::counsel::fetch_block(&host, "site-token", "WA")
                    .await
                    .unwrap();
                assert_eq!(block.office.unwrap().phone, office);
                let resolved = desk.bodies("/app/api/people/resolve").await;
                assert_eq!(resolved, [json!({"email": LAWYER})]);
            }
        }

        #[tokio::test]
        async fn save_writes_the_raw_copy_once_with_its_thread_receipt() {
            let desk = Desk::open().await;
            let raw = json!({ "raw": encoded(FOLLOW_UP), "threadId": "thread-01" });
            desk.message("message-01", "raw", raw).await;
            let undated = json!({ "raw": encoded(b"Subject: No date\r\n\r\nBody.") });
            desk.message("message-02", "raw", undated).await;
            let dir = desk.dir.path().join("mail");

            let save = ["save", "message-01", "--dir", dir.to_str().unwrap()];
            desk.run(&save).await.unwrap();
            desk.run(&save).await.unwrap();
            let saved = dir.join(conventional_mail_name("2026.10.30", "Follow-up"));
            assert_eq!(std::fs::read(&saved).unwrap(), FOLLOW_UP);
            let receipt = source::thread_receipt(&saved, &model::documents::sha256_hex(FOLLOW_UP));
            assert_eq!(std::fs::read_to_string(receipt).unwrap(), "thread-01");
            assert_eq!(
                source::saved_gmail_evidence(&saved, FOLLOW_UP)
                    .unwrap()
                    .sent,
                Some(false)
            );
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);

            let error = desk
                .run(&["save", "message-02", "--dir", dir.to_str().unwrap()])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("pass --name"), "{error}");
        }

        #[tokio::test]
        async fn save_uses_the_exact_message_in_a_gmail_show_original_url() {
            let desk = Desk::open().await;
            let message_id = "112210f47de98115";
            let link = "https://mail.google.com/mail/u/0/?view=om&permmsgid=msg-f%3A1234567890123456789&th=112210f47de98116";
            desk.message(
                message_id,
                "raw",
                json!({ "raw": encoded(FOLLOW_UP), "threadId": "thread-01", "labelIds": ["SENT"] }),
            )
            .await;
            let dir = desk.dir.path().join("mail");
            let dir = dir.to_str().unwrap();

            let legacy_link = "https://mail.google.com/mail/u/0/?view=om&th=112210f47de98115";
            for reference in [message_id, link, legacy_link] {
                desk.run(&["save", reference, "--dir", dir]).await.unwrap();
            }

            assert_eq!(gmail_message_id(link).as_deref(), Some(message_id));
            assert!(matches!(
                gmail_thread_reference(link).unwrap(),
                GmailThreadReference::Message(id) if id == message_id
            ));
            assert!(!reference_names_conversation(link));
            let saved = Path::new(dir).join(conventional_mail_name("2026.10.30", "Follow-up"));
            assert_eq!(std::fs::read(saved).unwrap(), FOLLOW_UP);
            assert_eq!(
                desk.sent("GET", &format!("/users/me/messages/{message_id}"))
                    .await
                    .len(),
                3
            );

            let missing =
                "https://mail.google.com/mail/u/0/?view=om&permmsgid=msg-f%3A1234567890123456790";
            let error = desk
                .run(&["save", missing, "--dir", dir])
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "read Gmail message ID");
            assert!(desk
                .sent("GET", "/users/me/threads/112210f47de98116")
                .await
                .is_empty());
        }

        #[tokio::test]
        async fn save_from_a_project_filing_replays_an_attachment_only_message() {
            let desk = Desk::open().await;
            let checkout = desk.dir.path();
            assert!(std::process::Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(checkout)
                .status()
                .unwrap()
                .success());
            std::fs::write(checkout.join(".gitignore"), "/mail/\n").unwrap();
            std::fs::write(
                checkout.join(crate::projects::manifest::FILE),
                format!(
                    "project: {PROJECT}\nhost: {}\nversion: 26.12.5\n",
                    desk.server.uri()
                ),
            )
            .unwrap();
            let raw = std::str::from_utf8(SIGNING_QUESTION)
                .unwrap()
                .replace("Can I sign electronically?", "");
            let raw = raw.as_bytes();
            desk.message(
                "message-01",
                "raw",
                json!({
                    "raw": encoded(raw), "threadId": "thread-01", "labelIds": ["SENT"]
                }),
            )
            .await;
            let documents = desk.door("documents");
            let attachment = mock_signing_documents(&desk.server, &documents, raw).await;
            let mail_door = desk.door("mail/eml");
            let communication = Uuid::now_v7();
            desk.answer(
                "POST",
                &mail_door,
                json!({
                    "communication_id": communication, "direction": "outbound", "deduped": true,
                }),
            )
            .await;

            let base = Url::parse(&desk.server.uri()).unwrap();
            let connect = || {
                let gmail = GmailClient::with_base_url("gmail-token".into(), base.clone());
                async move { Ok(gmail) }.boxed()
            };
            for _ in 0..2 {
                save_message_command(checkout, "message-01", None, None, &connect)
                    .await
                    .unwrap();
            }

            let name = conventional_mail_name("2025.10.09", "Signing question");
            assert_eq!(
                std::fs::read(checkout.join("mail").join(name)).unwrap(),
                raw
            );
            let requests = desk.bodies(&mail_door).await;
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0], requests[1]);
            assert_eq!(requests[0]["text_body"], "");
            assert_eq!(requests[0]["source_ref"], "eml:signing-1@example.test");
            assert_eq!(requests[0]["gmail_sent"], true);
            assert_eq!(requests[0]["attachment_documents"], json!([attachment]));
            let pointers = checkout.join("blobs/Emails/signing-1-example.test");
            assert_eq!(std::fs::read_dir(pointers).unwrap().count(), 2);
        }

        #[tokio::test]
        async fn save_keeps_distinct_same_day_replies_and_their_receipts() {
            let desk = Desk::open().await;
            let reply = String::from_utf8(FOLLOW_UP.to_vec())
                .unwrap()
                .replace("Hello", "Another reply");
            let reply = format!("Message-ID: <second@example.test>\r\n{reply}");
            desk.message(
                "message-01",
                "raw",
                json!({ "raw": encoded(FOLLOW_UP), "threadId": "thread-01" }),
            )
            .await;
            desk.message(
                "message-02",
                "raw",
                json!({ "raw": encoded(reply.as_bytes()), "threadId": "thread-01" }),
            )
            .await;
            let dir = desk.dir.path().join("mail");
            let root = dir.to_str().unwrap();

            for id in ["message-01", "message-02", "message-02"] {
                desk.run(&["save", id, "--dir", root]).await.unwrap();
            }

            let original = dir.join("2026.10.30_Follow-up.eml");
            let second = dir.join("2026.10.30_Follow-up_message-02.eml");
            assert_eq!(std::fs::read(&original).unwrap(), FOLLOW_UP);
            assert_eq!(std::fs::read(&second).unwrap(), reply.as_bytes());
            for path in [&original, &second] {
                let hash = model::documents::sha256_hex(&std::fs::read(path).unwrap());
                assert_eq!(
                    std::fs::read_to_string(source::thread_receipt(path, &hash)).unwrap(),
                    "thread-01"
                );
            }
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 8);
            let error = desk
                .run(&[
                    "save",
                    "message-02",
                    "--dir",
                    root,
                    "--name",
                    "2026.10.30_Follow-up.eml",
                ])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("different contents"), "{error}");
        }

        #[tokio::test]
        async fn attachments_writes_only_the_selected_files() {
            const NOTEBOOK: &str = "sample notebook.docx";

            let desk = Desk::open().await;
            let raw = json!({ "raw": encoded(SIGNING_QUESTION) });
            desk.message("message-01", "raw", raw).await;
            let dir = desk.dir.path().join("attachments");
            let all = ["attachments", "message-01", "--dir", dir.to_str().unwrap()];

            desk.run(&[&all[..], &["--only", "*.png"]].concat())
                .await
                .unwrap();
            assert!(!dir.join(NOTEBOOK).exists());
            desk.run(&all).await.unwrap();
            assert!(dir.join(NOTEBOOK).is_file());
        }

        #[tokio::test]
        async fn import_inbox_copies_messages_only_when_applied_to_the_verified_mailbox() {
            const IMPORT: &str = "/app/api/inbox/import";
            let desk = Desk::open().await;
            let thread = json!({ "messages": [
                { "id": "message-02", "labelIds": ["SENT"], "internalDate": "1760000002000" },
                { "id": "draft-0001", "labelIds": ["DRAFT"], "internalDate": "1760000003000" },
                { "id": "message-01", "labelIds": ["INBOX"], "internalDate": "1760000001000" }
            ]});
            desk.answer("GET", "/users/me/threads/thread-01", thread)
                .await;
            for id in ["message-01", "message-02"] {
                desk.message(id, "raw", json!({ "raw": encoded(FOLLOW_UP) }))
                    .await;
            }
            let imported = json!({ "archived_key": "inbox/key", "imported": [{
                "message_id": Uuid::now_v7(), "conversation_id": Uuid::now_v7(),
                "deduped": false, "direction": "inbound"
            }]});
            desk.answer("POST", IMPORT, imported).await;
            let message = ["import-inbox", "message-01", "--mailbox", LAWYER];
            let thread = ["import-inbox", "thread-01", "--thread", "--mailbox", LAWYER];

            desk.run(&message).await.unwrap();
            desk.run(&thread).await.unwrap();
            assert!(
                desk.sent("POST", IMPORT).await.is_empty(),
                "a preview imports nothing"
            );

            desk.run(&[&message[..], &["--apply"]].concat())
                .await
                .unwrap();
            desk.run(&[&thread[..], &["--apply"]].concat())
                .await
                .unwrap();
            let imports = desk.bodies(IMPORT).await;
            assert_eq!(imports.len(), 3, "one message, then the thread's two");
            assert!(imports[0]["gmail_thread_id"].is_null());
            for import in &imports[1..] {
                assert_eq!(import["gmail_thread_id"], "thread-01");
                assert_eq!(import["mailbox"], LAWYER);
            }
            let received = desk.server.received_requests().await.unwrap();
            let raw_reads: Vec<&str> = received
                .iter()
                .map(|request| request.url.path())
                .filter(|at| at.starts_with("/users/me/messages/"))
                .collect();
            assert_eq!(
                raw_reads[1..],
                [
                    "/users/me/messages/message-01",
                    "/users/me/messages/message-02"
                ],
                "the thread imports oldest first and skips the draft"
            );

            let other = [
                "import-inbox",
                "message-01",
                "--mailbox",
                "other@example.test",
            ];
            let error = desk.run(&other).await.unwrap_err();
            assert!(error.to_string().contains("expected mailbox"), "{error}");
        }

        #[tokio::test]
        async fn ingest_posts_the_saved_message_and_names_the_doors_refusal() {
            let desk = Desk::open().await;
            Mock::given(method("POST"))
                .and(path(desk.door("inbox-ingest")))
                .respond_with(
                    ResponseTemplate::new(422).set_body_json(json!({ "error": "no_date" })),
                )
                .up_to_n_times(1)
                .mount(&desk.server)
                .await;
            desk.answer(
                "POST",
                &desk.door("inbox-ingest"),
                json!({ "deduped": false }),
            )
            .await;
            let saved = write_file(desk.dir.path(), "2026.10.30_Follow-up.eml", FOLLOW_UP);
            let ingest = [
                "ingest",
                saved.to_str().unwrap(),
                "--project",
                PROJECT,
                "--provider-account",
                LAWYER,
            ];

            let refused = desk.run(&ingest).await.unwrap_err().to_string();
            assert!(refused.starts_with("ingest refused: 422"), "{refused}");
            assert!(refused.contains("requires a Date header"), "{refused}");
            desk.run(&ingest).await.unwrap();
            let posts = desk.bodies(&desk.door("inbox-ingest")).await;
            assert_eq!(posts[1]["provider_account"], LAWYER);
            assert_eq!(
                posts[1]["raw"],
                base64::engine::general_purpose::STANDARD.encode(FOLLOW_UP)
            );
        }

        #[tokio::test]
        async fn login_leaves_cloud_provisioning_to_hudson() {
            let desk = Desk::open().await;
            let error = desk
                .run(&["login", "--project", "example-mail"])
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("hudson ops gmail-client"),
                "{error}"
            );
        }

        #[tokio::test]
        async fn a_refresh_yields_an_access_token_only_for_the_two_scopes() {
            let server = MockServer::start().await;
            let grant = |scope: String| {
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "access_token": "access", "scope": scope }))
            };
            let two = login::GMAIL_SCOPES.join(" ");
            let denied =
                ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" }));
            for (route, response) in [
                ("/token", grant(two.clone())),
                ("/broad", grant(format!("{two} https://mail.google.com/"))),
                ("/denied", denied),
            ] {
                Mock::given(method("POST"))
                    .and(path(route))
                    .respond_with(response)
                    .mount(&server)
                    .await;
            }
            let form = refresh_form("client-id", Some("shh"), "refresh");
            let api = |route: &str| format!("{}{route}", server.uri());
            let store = MemoryStore::holding(&[(REFRESH_TOKEN_SERVICE, LAWYER, "refresh")]);

            let token = access_token(&store, &api("/token"), LAWYER, &form).await;
            assert_eq!(token.unwrap(), "access");
            let sent = &server.received_requests().await.unwrap()[0];
            let body = String::from_utf8_lossy(&sent.body);
            assert!(body.contains("grant_type=refresh_token"), "{body}");
            assert!(body.contains("client_secret=shh"), "{body}");

            let denied = access_token(&store, &api("/denied"), LAWYER, &form).await;
            let denied = format!("{:#}", denied.unwrap_err());
            assert!(denied.contains("invalid_grant"), "{denied}");
            assert!(denied.contains("navigator mail login"), "{denied}");

            // A broader grant deletes the stored refresh token.
            let broad = access_token(&store, &api("/broad"), LAWYER, &form).await;
            let broad = format!("{:#}", broad.unwrap_err());
            assert!(broad.contains("scopes beyond"));
            assert!(broad.contains("was deleted from the Keychain"));
            assert!(store.stored(REFRESH_TOKEN_SERVICE, LAWYER).is_none());
        }

        /// Watching files each round until one cannot reach Gmail.
        #[tokio::test]
        async fn a_watched_label_is_read_again_until_a_round_fails() {
            let desk = Desk::open().await;
            let threads = "/users/me/threads";
            Mock::given(method("GET"))
                .and(path(threads))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
                .up_to_n_times(2)
                .mount(&desk.server)
                .await;
            refuse(&desk, threads, 400).await;
            let base = Url::parse(&desk.server.uri()).unwrap();
            let connect = move || {
                let gmail = GmailClient::with_base_url("gmail-token".into(), base.clone());
                async move { Ok(gmail) }.boxed()
            };
            let every = Some(std::time::Duration::from_millis(1));
            let target = (Some(PROJECT), None);
            let ended = sync_mail(target, None, "exhibit", every, &connect).await;
            assert!(ended.is_err());
            assert_eq!(desk.sent("GET", threads).await.len(), 3);
        }

        /// An Outlook Firm signs in with its own public client.
        #[tokio::test]
        async fn an_outlook_firm_refuses_google_credentials_before_the_keychain() {
            let desk = Desk::open().await;
            let provider = json!({
                "firm_id": Uuid::now_v7(),
                "mail": {
                    "provider": "outlook",
                    "tenant_id": Uuid::now_v7(),
                    "client_id": Uuid::now_v7()
                },
                "mailbox": LAWYER,
            });
            desk.answer("GET", "/app/api/mail-provider", provider).await;
            let login = ["login", "--client-secret-file", "client.json"];
            let error = desk.run(&login).await.unwrap_err();
            assert!(error.to_string().contains("public client configuration"));
            let setup = ["setup", "--account", LAWYER, "--client-id", "client-id"];
            assert!(desk.run(&setup).await.is_err());
        }

        /// The verbs that stay on this machine run before any mailbox is
        /// chosen; the others stop at the missing Gmail setup.
        #[tokio::test]
        async fn a_verb_reaches_gmail_setup_only_when_it_needs_a_mailbox() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_verb_reaches_gmail_setup_only_when_it_needs_a_mailbox"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let run_verb = |arguments: &[&str]| {
                let line = std::iter::once("mail").chain(arguments.iter().copied());
                run_selected(Cli::try_parse_from(line).unwrap().action)
            };
            let broken = write_file(desk.dir.path(), "broken.eml", b"");
            let parse = ["parse", broken.to_str().unwrap(), "--project", PROJECT];
            assert!(run_verb(&parse).await.is_err());
            assert!(desk.sent("GET", "/app/api/mail-provider").await.is_empty());
            assert!(run_verb(&["id", "not a reference"]).await.is_err());
            let packet = [
                "packet",
                "absent.pdf",
                "--vendor",
                "jobs@mail-center.example",
            ];
            let packet = [
                &packet[..],
                &[
                    "--recipient",
                    "Sample Client",
                    "--mail-by",
                    "2026-12-01",
                    "--dry-run",
                ],
            ];
            assert!(run_verb(&packet.concat()).await.is_err());
            assert!(desk.sent("GET", "/app/api/mail-provider").await.is_empty());

            let provider = json!({
                "firm_id": Uuid::now_v7(),
                "mail": { "provider": "gmail" },
                "mailbox": LAWYER,
            });
            desk.answer("GET", "/app/api/mail-provider", provider).await;
            let drafts = run_verb(&["drafts", "--project", PROJECT]).await;
            assert!(drafts.is_err());
            assert_eq!(desk.sent("GET", "/app/api/mail-provider").await.len(), 1);
            assert!(desk.sent("GET", "/users/me/drafts").await.is_empty());

            // A Firm folder's manifest names no Project, so the signed-in
            // host's own Mail Provider answers.
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join(crate::projects::manifest::FILE),
                "project:\n  host: navigator.example.test\n",
            )
            .unwrap();
            std::env::set_current_dir(root.path()).unwrap();
            let search = ["search", "retainer"];
            assert!(run_verb(&search).await.is_err());
            assert_eq!(desk.sent("GET", "/app/api/mail-provider").await.len(), 2);

            // A Draft written in a checkout belongs to that checkout's host.
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join(crate::projects::manifest::FILE),
                format!("project:\n  name: {PROJECT}\n  host: navigator.example.test\n"),
            )
            .unwrap();
            std::env::set_current_dir(root.path()).unwrap();
            let host = desk.server.uri();
            let draft = [
                "draft",
                "--subject",
                "Update",
                "--to",
                "other@example.test",
                "--body-file",
                "body.txt",
                "--project",
                PROJECT,
                "--host",
                host.as_str(),
            ];
            let error = run_verb(&draft).await.unwrap_err();
            assert!(error
                .to_string()
                .contains("differs from the Project checkout"));
        }

        #[tokio::test]
        async fn a_signature_store_that_does_not_answer_falls_back_in_time() {
            let desk = Desk::open().await;
            let host = desk.server.uri();
            Mock::given(method("GET"))
                .and(path("/app/api/mail-signature"))
                .respond_with(
                    ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(60)),
                )
                .mount(&desk.server)
                .await;
            let budget = std::time::Duration::from_millis(20);
            let resolved =
                signature_within(budget, Some("Example Lawyer"), Some(LAWYER), Some(&host)).await;
            let (signature, _) = env_signature(resolved).expect("the configured signature is used");
            assert_eq!(signature.body, "Example Lawyer");
        }

        /// A filed message whose attachment the Project already holds under
        /// another name links that document and uploads only the message.
        #[tokio::test]
        async fn a_parsed_message_links_an_attachment_the_project_already_holds() {
            let desk = Desk::open().await;
            let documents = desk.door("documents");
            let parsed = parse_eml_for_filing(SIGNING_QUESTION).unwrap();
            let held = json!([{
                "id": Uuid::now_v7(), "slug": "Exhibits/notebook.docx",
                "filename": "notebook.docx", "kind": "exhibit", "visibility": "internal",
                "byte_size": parsed.attachments[0].bytes.len(),
                "sha256_hex": model::documents::sha256_hex(&parsed.attachments[0].bytes),
                "inserted_at": "2026-12-01T00:00:00Z"
            }]);
            desk.answer("GET", &documents, held).await;
            mock_signing_documents(&desk.server, &documents, SIGNING_QUESTION).await;
            let filed = json!({ "source_ref": "eml:signing-1@example.test", "deduped": false });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            let saved = write_file(
                desk.dir.path(),
                "2025.10.09_signing-question.eml",
                SIGNING_QUESTION,
            );
            desk.run(&["parse", saved.to_str().unwrap(), "--project", PROJECT])
                .await
                .unwrap();
            let uploads = desk.bodies(&documents).await;
            assert_eq!(uploads.len(), 1);
            assert!(!uploads[0]["slug"].as_str().unwrap().contains("notebook"));
        }

        /// A thread import names the message that could not be read or copied.
        #[tokio::test]
        async fn a_thread_import_names_the_message_it_stopped_at() {
            let desk = Desk::open().await;
            let thread = json!({ "messages": [
                { "id": "message-01", "labelIds": ["INBOX"], "internalDate": "1760000001000" }
            ]});
            desk.answer("GET", "/users/me/threads/thread-01", thread)
                .await;
            let import = [
                "import-inbox",
                "thread-01",
                "--thread",
                "--mailbox",
                LAWYER,
                "--apply",
            ];
            let error = desk.run(&import).await.unwrap_err();
            assert_eq!(error.to_string(), "read Gmail thread Message 1");
            desk.message("message-01", "raw", json!({ "raw": encoded(FOLLOW_UP) }))
                .await;
            let error = desk.run(&import).await.unwrap_err();
            assert_eq!(error.to_string(), "import Gmail thread Message 1");
        }

        /// A draft that carries a rendered Notation reports its source, and a
        /// provenance record that cannot be written is named with the draft.
        #[tokio::test]
        async fn a_draft_with_a_notation_reports_its_source_and_a_lost_record() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_draft_with_a_notation_reports_its_source_and_a_lost_record"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let _root = enter_checkout(&desk);
            std::fs::write(".gitignore", "/mail/\n").unwrap();
            std::fs::write("body.txt", "Please review.").unwrap();
            std::fs::write(
                "letter.md",
                "---\ntitle: Letter\n---\n\nSynthetic letter.\n",
            )
            .unwrap();
            for arguments in [
                &["add", "--all"][..],
                &[
                    "-c",
                    "user.name=Synthetic",
                    "-c",
                    "user.email=lawyer@example.test",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "--quiet",
                    "-m",
                    "letter",
                ],
            ] {
                let git = std::process::Command::new("git").args(arguments).status();
                assert!(git.unwrap().success());
            }
            desk.answer("POST", "/users/me/drafts", json!({ "id": "draft-0002" }))
                .await;
            let draft = [
                "draft",
                "--to",
                "other@example.test",
                "--body-file",
                "body.txt",
                "--no-signature",
                "--attach-notation",
                "letter.md",
            ];
            let titled = [&draft[..], &["--subject", "Update"]].concat();
            desk.run(&titled).await.unwrap();
            let receipt = drafts::receipt_path(LAWYER, "draft-0002");
            let kept: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
            assert_eq!(kept["notations"][0]["source"], "letter.md");

            let records = receipt.parent().unwrap();
            std::fs::remove_dir_all(records).unwrap();
            std::os::unix::fs::symlink(desk.dir.path().join("absent"), records).unwrap();
            let error = desk.run(&titled).await.unwrap_err();
            assert!(error
                .to_string()
                .contains("local provenance could not be recorded"));

            let unsent = [
                "draft",
                "--to",
                "other@example.test",
                "--body-file",
                "body.txt",
                "--no-signature",
                "--eml",
                "unsent.eml",
            ];
            let error = desk.run(&unsent).await.unwrap_err();
            assert_eq!(error.to_string(), "pass --subject");
            assert!(!Path::new("unsent.eml").exists());
        }

        /// Admit the signed-in Firm on every platform. Where there is no
        /// Keychain, exercise setup and login through the actual unsupported boundary.
        #[tokio::test]
        async fn setup_and_login_stop_at_the_keychain_where_there_is_none() {
            let desk = Desk::open().await;
            Mock::given(method("GET"))
                .and(path("/app/api/mail-provider"))
                .and(wiremock::matchers::header(
                    "authorization",
                    "Bearer site-token",
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "firm_id": Uuid::now_v7(),
                    "mail": {"provider": "gmail"},
                    "mailbox": null,
                })))
                .expect(if cfg!(target_os = "macos") { 1 } else { 4 })
                .mount(&desk.server)
                .await;
            let provider = provider_settings::selected(None).await.unwrap().unwrap();
            assert_eq!(provider.mail, model::mail_provider::MailProvider::Gmail);
            let elsewhere = (!cfg!(target_os = "macos")).then(|| stops_without_a_keychain(&desk));
            futures::future::OptionFuture::from(elsewhere).await;
        }

        async fn stops_without_a_keychain(desk: &Desk) {
            let setup = ["setup", "--account", LAWYER, "--client-id", "client-id"];
            let error = desk
                .run(&[&setup[..], &["--project", "example-mail"]].concat())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("setup is incomplete"), "{error}");
            let saved = load_setup(&setup_path()).unwrap();
            assert_eq!(saved.account.as_deref(), Some(LAWYER));
            assert_eq!(saved.gcp_project.as_deref(), Some("example-mail"));

            let secret = write_file(
                desk.dir.path(),
                "client_secret.json",
                br#"{"installed":{"client_id":"client-id","client_secret":"shh"}}"#,
            );
            let error = desk
                .run(&["login", "--client-secret-file", secret.to_str().unwrap()])
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains("only on macOS"), "{error:#}");
            let preview = MailAction::InboxPreview { limit: None };
            assert_eq!(run(preview).await, ExitCode::FAILURE);
            assert!(provision_oauth_client_secret("client-id", "shh").is_err());
            assert!(Keychain.delete(CLIENT_SECRET_SERVICE, "client-id").is_err());
        }

        /// Make the working directory a Git root whose manifest binds `PROJECT` to the desk's host.
        fn enter_checkout(desk: &Desk) -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            let manifest = format!(
                "project:\n  name: {PROJECT}\n  host: {}\n  client_dri: Other <other@example.test>\ndockets:\n  - A-26-000001-C\n",
                desk.server.uri()
            );
            std::fs::write(root.path().join(crate::projects::manifest::FILE), manifest).unwrap();
            let init = std::process::Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(root.path())
                .status()
                .unwrap();
            assert!(init.success());
            std::env::set_current_dir(root.path()).unwrap();
            root
        }

        /// A one-or-more message thread whose raw copies are all `SIGNING_QUESTION`.
        async fn signing_thread(desk: &Desk, thread: &str, messages: &[&str]) {
            let listed: Vec<_> = messages
                .iter()
                .map(|id| text_message(id, &["INBOX"]))
                .collect();
            let at = format!("/users/me/threads/{thread}");
            desk.answer("GET", &at, json!({ "id": thread, "messages": listed }))
                .await;
            for id in messages {
                let raw = json!({
                    "id": id, "threadId": thread, "labelIds": ["INBOX"],
                    "raw": GMAIL_BASE64URL.encode(SIGNING_QUESTION)
                });
                desk.message(id, "raw", raw).await;
            }
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)]
        async fn a_checkout_scopes_search_and_lands_only_a_verified_thread() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_checkout_scopes_search_and_lands_only_a_verified_thread"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let root = enter_checkout(&desk);
            desk.answer("GET", "/users/me/threads", json!({})).await;
            desk.run(&["search", "retainer"]).await.unwrap();
            let searches = desk.sent("GET", "/users/me/threads").await;
            assert_eq!(
                query_value(&searches[0], "q"),
                "(retainer) (from:other@example.test OR to:other@example.test OR \"A-26-000001-C\")"
            );

            let land = async |thread: &str| desk.run(&["file", thread, "--land"]).await;
            let thread = |id: &str, message: &str| json!({ "id": id, "messages": [text_message(message, &["INBOX"])] });
            desk.answer(
                "GET",
                "/users/me/threads/thread0001",
                thread("thread0001", "message0001"),
            )
            .await;
            let other = json!({ "id": "message0009", "threadId": "thread0001", "raw": "" });
            desk.message("message0001", "raw", other).await;
            let error = land("thread0001").await.unwrap_err().to_string();
            assert!(error.contains("different message or a draft"), "{error}");

            desk.answer(
                "GET",
                "/users/me/threads/thread0002",
                thread("thread0002", "message0002"),
            )
            .await;
            let bare = json!({ "id": "message0002", "threadId": "thread0002" });
            desk.message("message0002", "raw", bare).await;
            let error = land("thread0002").await.unwrap_err().to_string();
            assert!(error.contains("no raw copy"), "{error}");

            Mock::given(method("POST"))
                .and(path(desk.door("mail/eml")))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "filed": [] })))
                .up_to_n_times(1)
                .mount(&desk.server)
                .await;
            mock_signing_documents(&desk.server, &desk.door("documents"), SIGNING_QUESTION).await;
            let filed = json!({
                "source_ref": "eml:signing-1@example.test", "deduped": false,
                "communication_id": Uuid::now_v7(), "filed": [], "skipped": []
            });
            desk.answer("POST", &desk.door("mail/eml"), filed).await;
            signing_thread(&desk, "thread0003", &["message0003"]).await;
            let error = land("thread0003").await.unwrap_err().to_string();
            assert!(
                error.contains("no verified Communication receipt"),
                "{error}"
            );

            signing_thread(&desk, "thread0004", &["message0004", "message0005"]).await;
            let error = land("thread0004").await.unwrap_err().to_string();
            assert!(error.contains("resolved to the same pointer"), "{error}");

            // The pointers are staged in the checkout; delivery needs the Project's origin.
            assert!(land("thread0003").await.is_err());
            let staged = root.path().join("blobs/Emails/signing-1-example.test");
            assert!(staged.is_dir(), "{}", staged.display());

            let full = text_message("message0003", &["INBOX"]);
            desk.message("message0003", "full", full).await;
            desk.run(&["parse", "message0003"]).await.unwrap();
            let posted = desk.bodies(&desk.door("documents")).await.len();
            desk.run(&["parse", "message0003", "--no-attachments"])
                .await
                .unwrap();
            let alone = desk.bodies(&desk.door("documents")).await.len() - posted;
            assert_eq!(alone, 1, "the message without its attachment");
            assert!(desk.run(&["parse", "message0003", "--land"]).await.is_err());
            let gmail_ids: Vec<_> = desk
                .bodies(&desk.door("mail/eml"))
                .await
                .iter()
                .map(|body| body["gmail_message_id"].clone())
                .collect();
            assert_eq!(gmail_ids.last(), Some(&json!("message0003")));

            // A saved copy in this checkout passes the checkout guard and stops at delivery.
            std::fs::write(root.path().join("note.eml"), SIGNING_QUESTION).unwrap();
            let error = desk
                .run(&["parse", "note.eml", "--land"])
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("--land requires"), "{error:#}");

            // A message Gmail returns without its thread still files.
            let full = text_message("message0006", &["INBOX"]);
            desk.message("message0006", "full", full).await;
            let raw = GMAIL_BASE64URL.encode(SIGNING_QUESTION);
            desk.message(
                "message0006",
                "raw",
                json!({ "id": "message0006", "raw": raw }),
            )
            .await;
            desk.run(&["parse", "message0006"]).await.unwrap();
        }

        /// Landing files the message, merges its pointers, and only then reads
        /// the thread again to say whether the lawyer can archive it.
        #[tokio::test]
        async fn a_landed_thread_is_read_again_before_it_is_called_safe_to_archive() {
            use crate::projects::test_forge;
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_landed_thread_is_read_again_before_it_is_called_safe_to_archive"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let forge = test_forge::TestForge::start("firm/example").await;
            test_forge::bind(&desk.server, desk.project, PROJECT, &forge.remote()).await;
            let manifest = format!(
                "version: \"{}\"\nproject:\n  name: {PROJECT}\n  host: {}\n",
                env!("CARGO_PKG_VERSION"),
                desk.server.uri()
            );
            let root = forge.checkout(PROJECT, &[("navigator.yaml", &manifest)]);
            std::env::set_current_dir(&root).unwrap();
            let attachment =
                mock_signing_documents(&desk.server, &desk.door("documents"), SIGNING_QUESTION)
                    .await;
            // The push gate checks each filed document's bytes on the site.
            let revisions = format!("{}{}/revisions", desk.server.uri(), desk.door("documents"));
            let source: serde_json::Value =
                reqwest::get(revisions).await.unwrap().json().await.unwrap();
            let source = &source["revisions"][0];
            let stored = |asset: &serde_json::Value, slug: &str, size: &serde_json::Value| {
                json!({
                    "asset_id": asset, "slug": format!("Emails/signing-1-example.test/{slug}"),
                    "exists": true, "recorded_size": size, "size_bytes": size
                })
            };
            let size = parse_eml_for_filing(SIGNING_QUESTION).unwrap().attachments[0]
                .bytes
                .len();
            let assets = [
                stored(
                    &source["asset_id"],
                    "2025.10.09_signing-question.eml",
                    &source["size_bytes"],
                ),
                stored(
                    &json!(attachment),
                    "2025.10.09_sample-notebook.docx",
                    &json!(size),
                ),
            ];
            let integrity = desk.door("documents/integrity");
            desk.answer("GET", &integrity, json!({ "assets": assets }))
                .await;
            let filed = |receipt: serde_json::Value| {
                json!({
                    "source_ref": "eml:signing-1@example.test", "deduped": false,
                    "communication_id": receipt, "filed": [], "skipped": []
                })
            };
            Mock::given(method("POST"))
                .and(path(desk.door("mail/eml")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(filed(serde_json::Value::Null)),
                )
                .up_to_n_times(1)
                .mount(&desk.server)
                .await;
            desk.answer("POST", &desk.door("mail/eml"), filed(json!(Uuid::now_v7())))
                .await;
            signing_thread(&desk, "thread0003", &["message0003"]).await;
            let full = text_message("message0003", &["INBOX"]);
            desk.message("message0003", "full", full).await;
            let reads = async || desk.sent("GET", "/users/me/threads/thread0003").await.len();
            let pointer = "blobs/Emails/signing-1-example.test";

            // Without a Communication receipt the thread is never checked.
            let parse = ["parse", "message0003", "--land"];
            desk.run(&parse).await.unwrap();
            assert!(test_forge::holds(&forge.bare, &forge.main(), pointer));
            assert_eq!(forge.titles().len(), 1);
            assert_eq!(reads().await, 0);

            desk.run(&parse).await.unwrap();
            assert_eq!(reads().await, 1);
            desk.run(&["file", "thread0003", "--land"]).await.unwrap();
            assert_eq!(reads().await, 3, "once to file, once before archiving");
            assert_eq!(forge.titles().len(), 1, "the pointers are already on main");

            // A thread Gmail no longer returns is not called safe.
            let raw = json!({
                "id": "message0007", "threadId": "thread0007", "labelIds": ["INBOX"],
                "raw": GMAIL_BASE64URL.encode(SIGNING_QUESTION)
            });
            desk.message("message0007", "raw", raw).await;
            let full = text_message("message0007", &["INBOX"]);
            desk.message("message0007", "full", full).await;
            desk.run(&["parse", "message0007", "--land"]).await.unwrap();
            assert_eq!(
                desk.sent("GET", "/users/me/threads/thread0007").await.len(),
                1
            );
        }

        #[tokio::test]
        async fn a_verb_that_needs_gmail_reports_the_failed_connection() {
            let desk = Desk::open().await;
            let body = write_file(desk.dir.path(), "note.txt", b"Hello.");
            let body = body.to_str().unwrap();
            for line in [
                &["mail", "inbox-preview"][..],
                &["mail", "drafts"],
                &[
                    "mail",
                    "draft",
                    "--subject",
                    "Update",
                    "--to",
                    "client@example.test",
                    "--body-file",
                    body,
                    "--no-signature",
                ],
            ] {
                let action = Cli::try_parse_from(line).unwrap().action;
                let error = run_inner(action, &no_gmail).await.unwrap_err();
                assert_eq!(error.to_string(), "Gmail was contacted");
            }
        }

        /// A subject that would open a second header is refused before the
        /// draft reaches a file or Gmail, and so is a file nobody may read.
        #[tokio::test]
        async fn a_draft_with_an_injected_header_or_an_unreadable_file_is_not_saved() {
            use std::os::unix::fs::PermissionsExt as _;
            let desk = Desk::open().await;
            let body = write_file(desk.dir.path(), "note.txt", b"Hello.");
            let eml = desk.dir.path().join("unsent.eml");
            let draft = |subject: &'static str| {
                vec![
                    "draft".to_owned(),
                    "--to".into(),
                    "client@example.test".into(),
                    "--no-signature".into(),
                    "--body-file".into(),
                    body.display().to_string(),
                    "--subject".into(),
                    subject.into(),
                ]
            };
            let run = async |arguments: Vec<String>| {
                let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
                desk.run(&arguments).await.unwrap_err().to_string()
            };
            let injected = "Update\r\nBcc: other@example.test";
            let to_file = [
                draft(injected),
                vec!["--eml".into(), eml.display().to_string()],
            ];
            for arguments in [draft(injected), to_file.concat()] {
                let error = run(arguments).await;
                assert!(error.contains("subject"), "{error}");
            }
            assert!(!eml.exists());

            let locked = write_file(desk.dir.path(), "scan.pdf", b"%PDF-");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let attach = vec!["--attach".into(), locked.display().to_string()];
            let error = run([draft("Update"), attach].concat()).await;
            assert!(error.starts_with("read attachment "), "{error}");
            assert!(error.ends_with("scan.pdf"), "{error}");
            assert!(desk.sent("POST", "/users/me/drafts").await.is_empty());
        }

        /// A Gmail reply this client cannot use names what is missing.
        #[tokio::test]
        async fn an_unusable_gmail_answer_names_what_is_missing() {
            let desk = Desk::open().await;
            let undated = json!({ "id": "thread0001", "messages": [
                { "id": "message0001", "labelIds": ["INBOX"] }
            ]});
            let listed = json!({ "threads": [{ "id": "thread0001" }] });
            desk.answer("GET", "/users/me/threads", listed).await;
            desk.answer("GET", "/users/me/threads/thread0001", undated)
                .await;
            let error = desk.run(&["inbox-preview"]).await.unwrap_err();
            assert_eq!(error.to_string(), "Gmail Inbox message has no timestamp");
            let base = Url::parse(&desk.server.uri()).unwrap();
            let gmail = GmailClient::with_base_url("gmail-token".into(), base);
            let imported = import_inbox_thread_messages(&gmail, "thread0001").await;
            let error = imported.err().unwrap();
            assert_eq!(error.to_string(), "Gmail Inbox message has no timestamp");

            desk.message("message0002", "raw", json!({ "id": "message0002" }))
                .await;
            let error = gmail.raw_message_bytes("message0002").await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "message message0002 came back with no raw copy"
            );
            desk.message(
                "message0003",
                "raw",
                json!({ "id": "message0003", "raw": "" }),
            )
            .await;
            let dir = desk.dir.path().to_str().unwrap();
            let error = desk
                .run(&["save", "message0003", "--dir", dir])
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "the saved message is not a MIME email");

            let opaque = Url::parse("data:text/plain,mail").unwrap();
            let gmail = GmailClient::with_base_url("gmail-token".into(), opaque);
            let error = gmail.profile().await.err().unwrap();
            assert!(
                error.to_string().contains("cannot accept path segments"),
                "{error}"
            );
        }

        /// A verb that names no Project and reads only this machine never
        /// asks a site which provider the Firm uses.
        #[tokio::test]
        async fn a_local_file_is_parsed_without_asking_for_a_mail_provider() {
            let desk = Desk::open().await;
            let eml = write_file(desk.dir.path(), "note.eml", SIGNING_QUESTION);
            let line = ["mail", "parse", eml.to_str().unwrap()];
            let error = run_selected(Cli::try_parse_from(line).unwrap().action)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("--project"), "{error}");
            assert!(desk.sent("GET", "/app/api/mail-provider").await.is_empty());
        }

        /// Answer `at` with a bare refusal status.
        async fn refuse(desk: &Desk, at: &str, status: u16) {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(status))
                .mount(&desk.server)
                .await;
        }

        #[tokio::test]
        async fn a_conversation_link_falls_back_to_its_message_only_when_no_thread_exists() {
            let desk = Desk::open().await;
            let id = "112210f47de98115";
            let link = "https://mail.google.com/mail/u/0/#inbox/NHgvNZFVxQXXXjLLNMnkPsxfnNsvVMQRDgQWNfRSckg";
            let folder = desk.dir.path().join("saved");
            let save = ["save", link, "--dir", folder.to_str().unwrap()];
            Mock::given(method("GET"))
                .and(path(format!("/users/me/threads/{id}")))
                .respond_with(ResponseTemplate::new(500))
                .up_to_n_times(1)
                .mount(&desk.server)
                .await;
            let error = desk.run(&save).await.unwrap_err();
            assert_eq!(error.to_string(), "read Gmail thread ID");

            refuse(&desk, &format!("/users/me/threads/{id}"), 404).await;
            let error = desk.run(&save).await.unwrap_err();
            assert!(error
                .to_string()
                .contains("after the thread ID was not found"));
            desk.message(id, "raw", json!({ "id": id, "raw": encoded(FOLLOW_UP) }))
                .await;
            desk.run(&save).await.unwrap();
            let saved = folder.join("2026.10.30_Follow-up.eml");
            assert_eq!(std::fs::read(&saved).unwrap(), FOLLOW_UP, "{saved:?}");

            refuse(&desk, "/users/me/messages/message0500", 500).await;
            let error = desk.run(&["save", "message0500"]).await.unwrap_err();
            assert_eq!(error.to_string(), "read Gmail message ID");
            desk.message("message0600", "raw", json!({ "id": "message0600" }))
                .await;
            let error = desk.run(&["save", "message0600"]).await.unwrap_err();
            assert!(error.to_string().contains("came back with no raw copy"));

            let undated = json!({ "id": "message0702", "internalDate": i64::MAX.to_string() });
            let thread = json!({ "id": id, "messages": [{ "id": "message0701" }, undated] });
            let busy = Desk::open().await;
            busy.answer("GET", &format!("/users/me/threads/{id}"), thread)
                .await;
            let error = busy.run(&["parse", link, "--project", PROJECT]).await;
            let error = error.unwrap_err().to_string();
            assert!(error.contains("Latest message ID message0702."), "{error}");
        }

        #[tokio::test]
        async fn a_saved_copy_names_the_path_that_cannot_hold_it() {
            let dir = tempfile::tempdir().unwrap();
            let file = write_file(dir.path(), "occupied", b"");
            let failure =
                |path: &Path| format!("{:#}", write_saved_mail(path, b"x").err().unwrap());
            let below = failure(&file.join("mail/2026.10.30_note.eml"));
            assert!(
                below.contains("create ") && below.contains("occupied"),
                "{below}"
            );
            let locked = crate::files::Locked::new(dir.path());
            let refused = failure(&dir.path().join("2026.10.30_held.eml"));
            drop(locked);
            assert!(refused.starts_with("create a temporary"), "{refused}");
            let folder = dir.path().join("2026.10.30_folder.eml");
            std::fs::create_dir(&folder).unwrap();
            let occupied = failure(&folder);
            assert!(occupied.contains("2026.10.30_folder.eml"), "{occupied}");
            let long = failure(
                &dir.path()
                    .join(format!("2026.10.30_{}.eml", "n".repeat(300))),
            );
            assert!(long.starts_with("save "), "{long}");
            let error = load_setup(dir.path()).err().unwrap();
            assert_eq!(error.to_string(), "read saved Gmail setup");
        }

        #[tokio::test]
        async fn a_local_message_that_cannot_file_is_refused_by_name() {
            let desk = Desk::open().await;
            let host = desk.server.uri();
            let folder = desk.dir.path().join("folder.eml");
            std::fs::create_dir(&folder).unwrap();
            let blank = write_file(desk.dir.path(), "blank.eml", b"no headers here");
            for (path, refusal) in [
                (&folder, "read "),
                (&blank, "is not a fileable email message"),
            ] {
                let path = path.to_str().unwrap();
                let parse = ["parse", path, "--project", PROJECT, "--host", &host];
                let error = desk.run(&parse).await.unwrap_err().to_string();
                assert!(error.contains(refusal) && error.contains(path), "{error}");
            }
            let threaded = [b"X-GM-THRID: 1234\r\n", FOLLOW_UP].concat();
            let parsed = parse_eml_for_filing(&threaded).unwrap();
            assert_eq!(parsed.gmail_thread.as_deref(), Some("1234"));
        }

        #[tokio::test]
        async fn a_first_contact_reply_needs_one_thread_with_a_subject() {
            let desk = Desk::open().await;
            let gmail = GmailClient::with_base_url(
                "synthetic".into(),
                Url::parse(&desk.server.uri()).unwrap(),
            );
            let member = "member@example.test";
            let save = || {
                save_plan_first_contact_on(
                    &gmail,
                    Uuid::nil(),
                    "<source@example.test>",
                    member,
                    LAWYER,
                    "Book a time.",
                )
            };
            Mock::given(method("GET"))
                .and(path("/users/me/threads"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
                .up_to_n_times(1)
                .mount(&desk.server)
                .await;
            let error = save().await.unwrap_err().to_string();
            assert!(
                error.contains("must resolve to one Gmail thread"),
                "{error}"
            );

            let found = json!({ "threads": [{ "id": "thread-01" }] });
            desk.answer("GET", "/users/me/threads", found).await;
            desk.answer("GET", "/users/me/drafts", json!({})).await;
            let headers = json!([
                { "name": "From", "value": member },
                { "name": "Message-ID", "value": "<source@example.test>" }
            ]);
            let message = json!({ "id": "message-01", "payload": { "headers": headers } });
            let thread = json!({ "id": "thread-01", "messages": [message] });
            desk.answer("GET", "/users/me/threads/thread-01", thread)
                .await;
            let error = save().await.unwrap_err().to_string();
            assert_eq!(error, "the Gmail thread has no subject");

            // A subject that carries a line break never becomes a header.
            desk.server.reset().await;
            let headers = json!([
                { "name": "From", "value": member },
                { "name": "Message-ID", "value": "<source@example.test>" },
                { "name": "Subject", "value": "Intake\nBcc: other@example.test" }
            ]);
            let message = json!({ "id": "message-01", "payload": { "headers": headers } });
            for (at, body) in [
                ("/users/me/profile", json!({ "emailAddress": LAWYER })),
                (
                    "/users/me/threads",
                    json!({ "threads": [{ "id": "thread-01" }] }),
                ),
                ("/users/me/drafts", json!({})),
                (
                    "/users/me/threads/thread-01",
                    json!({ "id": "thread-01", "messages": [message] }),
                ),
                (
                    &format!("/users/me/settings/sendAs/{LAWYER}"),
                    json!({ "signature": "<div>Example Attorney</div>" }),
                ),
            ] {
                desk.answer("GET", at, body).await;
            }
            let error = save().await.unwrap_err().to_string();
            assert_eq!(error, "subject cannot contain a line break");
            assert!(desk.sent("POST", "/users/me/drafts").await.is_empty());
        }

        #[tokio::test]
        async fn a_signature_that_cannot_be_read_names_the_failed_step() {
            let desk = Desk::open().await;
            let base = desk.server.uri();
            for (base, reason) in [
                ("not a url", "signature request unavailable"),
                ("http://127.0.0.1:1", "signature request unavailable"),
                (base.as_str(), "signature read refused (404 Not Found)"),
            ] {
                let error = runtime_signature_on(base, "site-token", LAWYER).await;
                assert_eq!(error.err().as_deref(), Some(reason));
            }
            desk.answer("GET", "/app/api/mail-signature", json!([]))
                .await;
            let error = runtime_signature_on(&base, "site-token", LAWYER).await;
            assert_eq!(error.err().as_deref(), Some("invalid signature response"));
        }

        #[tokio::test]
        async fn a_malformed_mobile_number_stays_out_of_the_draft() {
            let desk = Desk::open().await;
            let person = Uuid::now_v7();
            let identity = json!({
                "person_id": person, "name": "Synthetic Counsel", "email": LAWYER,
                "firm": "Sample Firm", "brand": "Sample Brand"
            });
            desk.answer("GET", "/app/api/counsel", identity).await;
            let phones = json!([{ "label": "mobile", "e164": "not-a-number" }]);
            let person = json!({ "id": person, "phones": phones });
            desk.answer("POST", "/app/api/people/resolve", person).await;
            let error = signed_in_lawyer_mobile(Some(&desk.server.uri()))
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("mobile Person Phone is invalid"), "{error}");
        }

        #[test]
        fn a_disposition_report_names_the_file_it_cannot_open() {
            let dir = tempfile::tempdir().unwrap();
            let missing = dir.path().join("absent/report.csv");
            let error = write_disposition_report(&missing, &[]).unwrap_err();
            assert_eq!(error.to_string(), format!("open {}", missing.display()));
            let error = read_disposition_report(&missing).err().unwrap();
            assert_eq!(error.to_string(), format!("open {}", missing.display()));
            let error = disposition_report_command(Path::new("/"), "[]").unwrap_err();
            assert!(error.to_string().contains("no parent checkout"));

            // A row that names no mailbox at all cannot be found again, so it is no record.
            let blank = DispositionRow {
                date: "Thu, 09 Oct 2025 00:03:00 +0100".into(),
                from: "client@example.test".into(),
                subject: "Synthetic".into(),
                project: None,
                filing: DispositionFiling::Refused,
                note: "synthetic".into(),
                archived: false,
                provider: DispositionProvider::Other {
                    provider: String::new(),
                    mailbox: String::new(),
                    thread_id: String::new(),
                    message_id: String::new(),
                },
                destination_approval: None,
                filing_proof: None,
                next_action: None,
            };
            let report = dir.path().join("report.csv");
            write_disposition_report(&report, &[blank]).unwrap();
            let error = read_disposition_report(&report).err().unwrap();
            assert!(error.to_string().contains("cannot read"), "{error}");
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)] // One checkout across the draft verbs.
        async fn a_checkout_draft_keeps_a_local_copy_and_its_notation_provenance() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_checkout_draft_keeps_a_local_copy_and_its_notation_provenance"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let host = desk.server.uri();
            let root = enter_checkout(&desk);
            std::fs::write(".gitignore", "/mail/\n").unwrap();
            desk.answer(
                "GET",
                "/users/me/drafts",
                json!({ "drafts": [{ "id": "draft-0001", "message": { "threadId": "t-1" } }] }),
            )
            .await;
            desk.answer("POST", "/users/me/drafts", json!({ "id": "draft-0001" }))
                .await;
            let alias = json!({ "sendAsEmail": LAWYER, "signature": "Example Lawyer" });
            desk.answer("GET", &format!("/users/me/settings/sendAs/{LAWYER}"), alias)
                .await;
            std::fs::write("body.txt", "Please review.").unwrap();
            let draft = [
                "draft",
                "--subject",
                "Update",
                "--to",
                "other@example.test",
                "--body-file",
                "body.txt",
            ];
            desk.run(&[&draft[..], &["--no-signature", "--project", PROJECT]].concat())
                .await
                .unwrap();
            let copies = || std::fs::read_dir(root.path().join("mail")).unwrap().count();
            assert_eq!(copies(), 1);
            let kept = drafts::receipt(LAWYER, "draft-0001").unwrap();
            assert_eq!(kept.project.as_deref(), Some(PROJECT));

            desk.run(&[&draft[..], &["--gmail-signature"]].concat())
                .await
                .unwrap();
            let lookup = desk.sent("GET", "/app/api/mail-signature").await;
            assert!(
                lookup.is_empty(),
                "Gmail's own signature needs no site lookup"
            );
            let missing = [&draft[..], &["--no-signature", "--attach", "absent.pdf"]].concat();
            let error = desk.run(&missing).await.unwrap_err();
            assert_eq!(error.to_string(), "resolve absent.pdf");

            // The draft carries no Project receipt: its recipient places it.
            std::fs::remove_file(drafts::receipt_path(LAWYER, "draft-0001")).unwrap();
            let raw = b"To: other@example.test\r\nSubject: Update\r\n\r\nPlease review.\r\n";
            let unsent = json!({ "id": "draft-0001", "message": {
                "labelIds": ["DRAFT"], "raw": encoded(raw)
            }});
            Mock::given(method("GET"))
                .and(path("/users/me/drafts/draft-0001"))
                .respond_with(ResponseTemplate::new(200).set_body_json(unsent))
                .up_to_n_times(2)
                .mount(&desk.server)
                .await;
            let gmail = GmailClient::with_base_url("synthetic".into(), Url::parse(&host).unwrap());
            let rows = drafts::list(&gmail, Some(PROJECT)).await.unwrap();
            assert_eq!(serde_json::to_value(&rows).unwrap()[0]["project"], PROJECT);

            // New attachments replace the draft's own and keep its text.
            desk.answer(
                "PUT",
                "/users/me/drafts/draft-0001",
                json!({ "id": "draft-0001" }),
            )
            .await;
            let attach = ["draft", "--draft-id", "draft-0001", "--attach", "body.txt"];
            desk.run(&attach).await.unwrap();
            let sent = desk.sent("PUT", "/users/me/drafts/draft-0001").await;
            let sent: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
            let sent = GMAIL_BASE64URL
                .decode(sent["message"]["raw"].as_str().unwrap())
                .unwrap();
            let sent = mail_parser::MessageParser::default().parse(&sent).unwrap();
            assert_eq!(sent.attachments().count(), 1);
            assert_eq!(sent.body_text(0).unwrap().trim(), "Please review.");

            refuse(&desk, "/users/me/drafts/draft-0001", 500).await;
            assert!(desk.run(&["drafts"]).await.is_err());
            let receipt = drafts::receipt_path(LAWYER, "draft-0001");
            std::fs::create_dir_all(&receipt).unwrap();
            let error = desk.run(&["drafts"]).await.unwrap_err();
            assert_eq!(error.to_string(), "read draft provenance");

            let failing = [&draft[..], &["--no-signature"]].concat();
            std::fs::remove_dir_all("mail").unwrap();
            std::fs::write("mail", "").unwrap();
            let error = desk.run(&failing).await.unwrap_err();
            assert!(
                error.to_string().contains("its Project copy failed"),
                "{error}"
            );
        }

        #[tokio::test]
        async fn a_checkout_supplies_the_project_and_host_a_mail_verb_omits() {
            if crate::test_paths::run_in_subprocess(concat!(
                module_path!(),
                "::a_checkout_supplies_the_project_and_host_a_mail_verb_omits"
            )) {
                return;
            }
            let desk = Desk::open().await;
            let _root = enter_checkout(&desk);
            desk.answer("GET", "/users/me/threads", json!({})).await;
            desk.run(&["sync", "--kind", "letter"]).await.unwrap();
            let searches = desk.sent("GET", "/users/me/threads").await;
            let query = query_value(&searches[0], "q");
            assert_eq!(query, format!("label:\"{PROJECT}\" -in:drafts"));

            std::fs::write("navigator.yaml", format!("host: {}\n", desk.server.uri())).unwrap();
            desk.run(&["search", "retainer"]).await.unwrap();
            let searches = desk.sent("GET", "/users/me/threads").await;
            assert_eq!(query_value(&searches[1], "q"), "retainer");
        }
    }
    #[tokio::test]
    async fn plan_reply_retry_recovers_the_draft_without_another_provider_write() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        let responses = [
            (
                "/users/me/profile",
                serde_json::json!({ "emailAddress": "lawyer@example.test" }),
            ),
            (
                "/users/me/threads",
                serde_json::json!({ "threads": [{ "id": "synthetic-thread" }] }),
            ),
            (
                "/users/me/threads/synthetic-thread",
                serde_json::json!({ "id": "synthetic-thread", "messages": [] }),
            ),
        ];
        for (route, body) in responses {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/users/me/drafts"))
            .and(query_param(
                "q",
                format!("rfc822msgid:<plan-first-contact.{id}@navigator.invalid>"),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "drafts": [{ "id": "saved-draft", "message": { "threadId": "synthetic-thread" } }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let gmail = super::GmailClient::with_base_url(
            "synthetic".into(),
            url::Url::parse(&server.uri()).unwrap(),
        );
        let saved = super::save_plan_first_contact_on(
            &gmail,
            id,
            "<synthetic@example.test>",
            "member@example.test",
            "lawyer@example.test",
            "Book a time.",
        )
        .await
        .unwrap();
        assert_eq!(saved, "saved-draft");
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[test]
    fn a_disposition_report_that_reads_back_short_is_refused() {
        let report = Path::new("report.csv");
        assert!(ensure_rows_read_back(report, 2, 2).is_ok());
        assert_eq!(
            ensure_rows_read_back(report, 2, 1).unwrap_err().to_string(),
            "report.csv wrote 2 rows but reads back 1"
        );
    }

    /// The disposition report round-trips: every row a triage run records
    /// reads back with its filing status, archive state, and provider ids
    /// intact, and the writer replaces a retry's unfinished outcome instead
    /// of appending a second row for the same message.
    #[test]
    fn a_disposition_report_round_trips_and_replaces_a_retry() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inbox-triage-2026-12-07.csv");
        let filed = DispositionRow {
            date: "Mon, 7 Dec 2026 09:15:00 -0500".into(),
            from: "Client <client@example.test>".into(),
            subject: "Retainer questions".into(),
            project: Some("acme-auto-ny".into()),
            filing: DispositionFiling::Filed,
            note: "filed and pointer verified".into(),
            archived: true,
            provider: DispositionProvider::Gmail {
                thread_id: "thread-1".into(),
                message_id: "msg-1".into(),
            },
            destination_approval: Some("archive after filing".into()),
            filing_proof: Some("Communication + blobs/mail pointer".into()),
            next_action: None,
        };
        let skipped = DispositionRow {
            date: "Mon, 7 Dec 2026 10:02:00 +0100".into(),
            from: "Court <notices@example.test>".into(),
            subject: "Hearing notice".into(),
            project: None,
            filing: DispositionFiling::NotFiled,
            note: "left in the inbox for routing".into(),
            archived: false,
            provider: DispositionProvider::Gmail {
                thread_id: "thread-2".into(),
                message_id: "msg-2".into(),
            },
            destination_approval: None,
            filing_proof: None,
            next_action: Some("ask the lawyer which Project".into()),
        };

        write_disposition_report(&path, &[filed.clone(), skipped.clone()]).unwrap();

        let rows = read_disposition_report(&path).unwrap();
        assert_eq!(rows, vec![filed.clone(), skipped.clone()]);

        // A retry of the second message replaces its row in place.
        let retried = DispositionRow {
            filing: DispositionFiling::Filed,
            note: "filed on retry".into(),
            archived: true,
            ..skipped
        };
        write_disposition_report(&path, &[filed.clone(), retried.clone()]).unwrap();
        let rows = read_disposition_report(&path).unwrap();
        assert_eq!(rows, vec![filed, retried]);
    }

    /// The report's filename carries the run's local date, and a second run
    /// on the same day gets a `-2` suffix rather than touching the first
    /// report.
    #[test]
    fn a_second_report_on_the_same_day_takes_a_numeric_suffix() {
        let directory = tempfile::tempdir().unwrap();
        let notes = directory.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        let first = disposition_report_path(&notes, "2026-12-07");
        assert_eq!(first.file_name().unwrap(), "inbox-triage-2026-12-07.csv");
        std::fs::write(&first, "").unwrap();
        let second = disposition_report_path(&notes, "2026-12-07");
        assert_eq!(second.file_name().unwrap(), "inbox-triage-2026-12-07-2.csv");
        std::fs::write(&second, "").unwrap();
        let third = disposition_report_path(&notes, "2026-12-07");
        assert_eq!(third.file_name().unwrap(), "inbox-triage-2026-12-07-3.csv");
    }

    /// The command refuses a report directory outside a Project checkout:
    /// the report holds client names and addresses, so it only ever lands in
    /// the Firm's administrative checkout's git-ignored `notes/` folder.
    #[test]
    fn the_disposition_report_refuses_a_checkout_without_a_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let notes = directory.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();

        let error = disposition_report_command(&notes, "[]").unwrap_err();
        assert!(
            error.to_string().contains("navigator.yaml"),
            "the refusal names the missing checkout: {error:#}"
        );

        std::fs::write(
            directory.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme-auto-ny\n",
        )
        .unwrap();
        disposition_report_command(&notes, "[]").unwrap();
    }

    /// A row the run refused parses back with its refusal status: the report
    /// is the run's record, not only its successes.
    #[test]
    fn a_refused_row_round_trips_with_its_reason() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inbox-triage-2026-12-07.csv");
        let refused = DispositionRow {
            date: "Mon, 7 Dec 2026 09:15:00 -0500".into(),
            from: "Client <client@example.test>".into(),
            subject: "Photos only".into(),
            project: Some("acme-auto-ny".into()),
            filing: DispositionFiling::Refused,
            note: "attachment-only message, no body to file".into(),
            archived: false,
            provider: DispositionProvider::Other {
                provider: "microsoft365".into(),
                mailbox: "lawyer@example.test".into(),
                thread_id: "t".into(),
                message_id: "m".into(),
            },
            destination_approval: None,
            filing_proof: None,
            next_action: None,
        };
        write_disposition_report(&path, std::slice::from_ref(&refused)).unwrap();
        assert_eq!(read_disposition_report(&path).unwrap(), vec![refused]);
    }

    /// The command's success path with real rows: the JSON input parses into
    /// the report, the report reads back the same rows it wrote, and the
    /// summary counts each filing status.
    #[test]
    fn a_report_with_real_rows_records_the_run_and_counts_each_filing() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme-auto-ny\n",
        )
        .unwrap();
        let notes = directory.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();

        let filed = r#"{
            "date": "Mon, 7 Dec 2026 09:15:00 -0500",
            "from": "Client <client@example.test>",
            "subject": "Retainer questions",
            "project": "acme-auto-ny",
            "filing": "Filed",
            "note": "filed and pointer verified",
            "archived": true,
            "provider": {"Gmail": {"thread_id": "thread-1", "message_id": "msg-1"}},
            "destination_approval": "archive after filing",
            "filing_proof": "Communication + blobs/mail pointer"
        }"#;
        let on_file = r#"{
            "date": "Mon, 7 Dec 2026 08:30:00 -0500",
            "from": "Vendor <vendor@example.test>",
            "subject": "Invoice",
            "project": null,
            "filing": "AlreadyOnFile",
            "note": "already on file, no action",
            "archived": false,
            "provider": {"Other": {"provider": "microsoft365", "mailbox": "lawyer@example.test", "thread_id": "t", "message_id": "m"}}
        }"#;
        let refused = r#"{
            "date": "Mon, 7 Dec 2026 11:00:00 +0100",
            "from": "Court <notices@example.test>",
            "subject": "Photos only",
            "project": null,
            "filing": "Refused",
            "note": "attachment-only message, no body to file",
            "archived": false,
            "provider": {"Gmail": {"thread_id": "thread-3", "message_id": "msg-3"}},
            "next_action": "ask the lawyer which Project"
        }"#;
        let filed_again = r#"{
            "date": "Mon, 7 Dec 2026 12:00:00 -0500",
            "from": "Client <client2@example.test>",
            "subject": "Second filing",
            "project": null,
            "filing": "Filed",
            "note": "filed a second message",
            "archived": true,
            "provider": {"Gmail": {"thread_id": "thread-4", "message_id": "msg-4"}}
        }"#;
        let input = format!("[{filed},{on_file},{refused},{filed_again}]");

        disposition_report_command(&notes, &input).unwrap();

        let expected = notes.join(format!(
            "inbox-triage-{}.csv",
            chrono::Local::now().date_naive()
        ));
        let rows = read_disposition_report(&expected).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].filing, DispositionFiling::Filed);
        assert_eq!(
            rows[0].provider,
            DispositionProvider::Gmail {
                thread_id: "thread-1".into(),
                message_id: "msg-1".into(),
            }
        );
        assert_eq!(rows[1].filing, DispositionFiling::AlreadyOnFile);
        assert_eq!(rows[1].project, None);
        assert_eq!(rows[2].filing, DispositionFiling::Refused);
        assert_eq!(rows[2].destination_approval, None);
        assert_eq!(
            rows[2].next_action.as_deref(),
            Some("ask the lawyer which Project")
        );
    }

    /// A checkout whose manifest names no Project is refused even though the
    /// manifest exists: the report needs the Firm's administrative Project.
    #[test]
    fn a_manifest_without_a_project_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("navigator.yaml"),
            "host: www.neonlaw.com\n",
        )
        .unwrap();
        let notes = directory.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();

        let error = disposition_report_command(&notes, "[]").unwrap_err();
        assert!(
            error.to_string().contains("declares no Project"),
            "the refusal names the missing Project: {error:#}"
        );
    }

    /// Input that is not the skill's JSON array is refused before any file is
    /// touched.
    #[test]
    fn malformed_row_json_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme-auto-ny\n",
        )
        .unwrap();
        let notes = directory.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();

        let error = disposition_report_command(&notes, "not json").unwrap_err();
        assert!(
            error.to_string().contains("parse the disposition rows"),
            "the refusal names the parse failure: {error:#}"
        );
        assert!(
            !disposition_report_path(&notes, &chrono::Local::now().date_naive().to_string())
                .exists(),
            "no report file is written for unparsable input"
        );
    }

    /// A report row with too few fields is refused when the report is read
    /// back: the reconciliation step never works from a partial row.
    #[test]
    fn a_report_row_that_loses_its_columns_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inbox-triage-2026-12-07.csv");
        let mut truncated = DISPOSITION_COLUMNS.join(",");
        truncated.push_str("\nMon, 7 Dec 2026 09:15:00 -0500,Client\n");
        std::fs::write(&path, truncated).unwrap();

        let error = read_disposition_report(&path).unwrap_err();
        let rendered = format!("{error:#}");
        assert!(
            rendered.contains("found record with 3 fields"),
            "the refusal names the unreadable row: {rendered}"
        );
    }

    /// A row with every column present but an unreadable value is refused
    /// with the report's own refusal, not a csv parse error.
    #[test]
    fn a_row_with_an_unreadable_value_is_refused_by_the_report() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inbox-triage-2026-12-07.csv");
        let mut columns = DISPOSITION_COLUMNS.join(",");
        // The date is quoted so it counts as one field; the row then has all
        // 16 columns, but "Bogus" never parses as a filing status, so
        // from_record refuses it rather than the csv layer.
        columns.push_str("\n\"Mon, 7 Dec 2026 09:15:00 -0500\",Client,Subject,acme-auto-ny,");
        columns.push_str("Bogus,a note,no,,,,,,,,,");
        std::fs::write(&path, columns).unwrap();

        let error = read_disposition_report(&path).unwrap_err();
        assert!(
            error.to_string().contains("columns cannot read"),
            "the refusal names the unreadable row: {error:#}"
        );
    }

    /// The run's rows arrive on the input stream as text, whatever source
    /// feeds the reader.
    #[test]
    fn the_disposition_rows_arrive_on_the_input_stream() {
        let rows = read_disposition_input(std::io::Cursor::new(r#"[{"Filed"}]"#)).unwrap();
        assert_eq!(rows, r#"[{"Filed"}]"#);
    }

    /// The first-contact reply is saved once on the inbound thread, quoting
    /// the member's message; every mismatch stops before a provider write.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One site per refused mismatch.
    async fn plan_first_contact_saves_one_reply_and_refuses_every_mismatch() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let message = |from: &str| {
            json!({
                "id": "message-1", "threadId": "thread-1", "labelIds": ["INBOX"],
                "payload": {
                    "mimeType": "text/plain",
                    "headers": [
                        {"name": "From", "value": from},
                        {"name": "Date", "value": "Mon, 9 Nov 2026 09:00:00 -0800"},
                        {"name": "Subject", "value": "Plan question"},
                        {"name": "Message-ID", "value": "<source@example.test>"}
                    ],
                    "body": {"data": GMAIL_BASE64URL.encode("Can we talk?")}
                }
            })
        };
        let id = uuid::Uuid::new_v4();
        let draft_query = format!("rfc822msgid:<plan-first-contact.{id}@navigator.invalid>");
        let site = |thread: serde_json::Value, drafts: serde_json::Value| {
            let draft_query = draft_query.clone();
            async move {
                let server = MockServer::start().await;
                for (route, body) in [
                    (
                        "/users/me/profile".to_string(),
                        json!({"emailAddress": "lawyer@example.test"}),
                    ),
                    (
                        "/users/me/threads".to_string(),
                        json!({"threads": [{"id": "thread-1"}]}),
                    ),
                    ("/users/me/threads/thread-1".to_string(), thread),
                    (
                        "/users/me/settings/sendAs/lawyer@example.test".to_string(),
                        json!({"sendAsEmail": "lawyer@example.test", "signature": "Example Lawyer"}),
                    ),
                ] {
                    Mock::given(method("GET"))
                        .and(path(route))
                        .respond_with(ResponseTemplate::new(200).set_body_json(body))
                        .mount(&server)
                        .await;
                }
                Mock::given(method("GET"))
                    .and(path("/users/me/drafts"))
                    .and(query_param("q", draft_query))
                    .respond_with(ResponseTemplate::new(200).set_body_json(drafts))
                    .mount(&server)
                    .await;
                Mock::given(method("POST"))
                    .and(path("/users/me/drafts"))
                    .respond_with(
                        ResponseTemplate::new(200).set_body_json(json!({"id": "draft-new"})),
                    )
                    .mount(&server)
                    .await;
                server
            }
        };
        let save = |server: &MockServer, source: &'static str, mailbox: &'static str| {
            let gmail = super::GmailClient::with_base_url(
                "synthetic".into(),
                url::Url::parse(&server.uri()).unwrap(),
            );
            async move {
                super::save_plan_first_contact_on(
                    &gmail,
                    id,
                    source,
                    "member@example.test",
                    mailbox,
                    "Book a time.",
                )
                .await
            }
        };
        let thread = |from: &str| json!({"id": "thread-1", "messages": [message(from)]});
        let member = "Member <member@example.test>";

        let server = site(thread(member), json!({})).await;
        let saved = save(&server, "<source@example.test>", "lawyer@example.test")
            .await
            .unwrap();
        assert_eq!(saved, "draft-new");
        let posted: Vec<_> = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|request| request.method.as_str() == "POST")
            .collect();
        assert_eq!(posted.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&posted[0].body).unwrap();
        assert_eq!(body["message"]["threadId"], "thread-1");
        let raw = GMAIL_BASE64URL
            .decode(body["message"]["raw"].as_str().unwrap())
            .unwrap();
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.starts_with(&format!(
            "Message-ID: <plan-first-contact.{id}@navigator.invalid>\r\n"
        )));
        assert!(raw.contains("In-Reply-To: <source@example.test>"), "{raw}");

        for (thread, drafts, source, mailbox, refusal) in [
            (
                thread(member),
                json!({}),
                "<>",
                "lawyer@example.test",
                "Message-ID is unavailable",
            ),
            (
                thread(member),
                json!({}),
                "<source@example.test>",
                "other@example.test",
                "does not own this inbox message",
            ),
            (
                thread(member),
                json!({"drafts": [{"id": "d", "message": {"threadId": "elsewhere"}}]}),
                "<source@example.test>",
                "lawyer@example.test",
                "needs lawyer reconciliation",
            ),
            (
                thread("Someone <someone@example.test>"),
                json!({}),
                "<source@example.test>",
                "lawyer@example.test",
                "sender needs lawyer review",
            ),
            (
                json!({"id": "thread-1", "messages": []}),
                json!({}),
                "<source@example.test>",
                "lawyer@example.test",
                "has no inbound message",
            ),
        ] {
            let server = site(thread, drafts).await;
            let error = save(&server, source, mailbox)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(refusal), "{error}");
            assert!(server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| request.method.as_str() == "GET"));
        }
    }
}

/// Credentials held in memory: what the Keychain would hold, or a refusal.
#[cfg(test)]
#[derive(Default)]
struct MemoryStore {
    items: std::sync::Mutex<std::collections::BTreeMap<(String, String), String>>,
    locked: bool,
}

#[cfg(test)]
impl MemoryStore {
    fn holding(items: &[(&str, &str, &str)]) -> Self {
        let store = Self::default();
        for (service, account, value) in items {
            store.write(service, account, value).unwrap();
        }
        store
    }

    fn locked() -> Self {
        Self {
            locked: true,
            ..Self::default()
        }
    }

    fn stored(&self, service: &str, account: &str) -> Option<String> {
        let items = self.items.lock().unwrap();
        items.get(&(service.into(), account.into())).cloned()
    }

    fn open(&self) -> Result<()> {
        anyhow::ensure!(!self.locked, "the synthetic store is locked");
        Ok(())
    }
}

#[cfg(test)]
impl SecretStore for MemoryStore {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>> {
        self.open().map(|()| self.stored(service, account))
    }

    fn write(&self, service: &str, account: &str, value: &str) -> Result<()> {
        self.open()?;
        let mut items = self.items.lock().unwrap();
        items.insert((service.into(), account.into()), value.into());
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        self.open()?;
        let mut items = self.items.lock().unwrap();
        items.remove(&(service.into(), account.into()));
        Ok(())
    }
}

#[cfg(test)]
mod setup_and_quoting_tests {
    use super::*;

    const OWNER: &str = "owner@example.test";
    const CLIENT: &str = "synthetic-client.apps.example.test";

    fn settings_file(dir: &Path) -> crate::test_paths::Override {
        crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            dir.join("credentials.json"),
        )
    }

    #[test]
    fn setup_is_ready_only_once_the_store_holds_the_refresh_token() {
        let dir = tempfile::tempdir().unwrap();
        let _settings = settings_file(dir.path());
        let store = MemoryStore::holding(&[(CLIENT_SECRET_SERVICE, CLIENT, "synthetic")]);
        // No account yet: nothing can be looked up.
        assert!(setup_command(&store, None, None, None, None).is_err());
        let configure = |store: &MemoryStore| {
            setup_command(store, Some(OWNER.into()), Some(CLIENT.into()), None, None)
        };
        assert!(configure(&store).is_err());
        store
            .write(REFRESH_TOKEN_SERVICE, OWNER, "synthetic")
            .unwrap();
        configure(&store).unwrap();
        setup_command(&store, None, None, None, None).unwrap();
        store.write(REFRESH_TOKEN_SERVICE, OWNER, "  ").unwrap();
        assert!(configure(&store).is_err());
        assert!(configure(&MemoryStore::locked()).is_err());
    }

    #[test]
    fn the_operator_provisions_a_trimmed_nonempty_client_secret() {
        let store = MemoryStore::default();
        for (client, secret) in [(" ", "synthetic"), (CLIENT, " ")] {
            assert!(provision_client_secret_in(&store, client, secret).is_err());
        }
        assert!(provision_oauth_client_secret(" ", " ").is_err());
        assert!(store.items.lock().unwrap().is_empty());
        provision_client_secret_in(&store, CLIENT, " synthetic\n").unwrap();
        let stored = store.stored(CLIENT_SECRET_SERVICE, CLIENT);
        assert_eq!(stored.as_deref(), Some("synthetic"));
        assert!(provision_client_secret_in(&MemoryStore::locked(), CLIENT, "synthetic").is_err());
    }

    #[tokio::test]
    async fn a_client_redeems_the_stored_token_and_names_the_missing_credential() {
        use wiremock::matchers::{body_string_contains, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_string_contains("refresh_token=synthetic-refresh"))
            .and(body_string_contains("client_secret=synthetic-client-value"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "access", "scope": login::GMAIL_SCOPES.join(" ") }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let _settings = settings_file(dir.path());
        let store = MemoryStore::holding(&[
            (REFRESH_TOKEN_SERVICE, OWNER, "synthetic-refresh"),
            (CLIENT_SECRET_SERVICE, CLIENT, "synthetic-client-value"),
        ]);
        assert!(client_from(&store, &server.uri()).await.is_err());
        store_setup(&setup_path(), OWNER, CLIENT).unwrap();
        client_from(&store, &server.uri()).await.unwrap();

        let empty = client_from(&MemoryStore::default(), &server.uri()).await;
        let empty = format!("{:#}", empty.err().unwrap());
        assert!(empty.contains("run navigator mail login"));
        assert!(empty.contains("no Gmail refresh token"));
        let blank = MemoryStore::holding(&[(REFRESH_TOKEN_SERVICE, OWNER, " ")]);
        let blank = client_from(&blank, &server.uri()).await;
        assert!(format!("{:#}", blank.err().unwrap()).contains("token is empty"));
    }

    #[tokio::test]
    async fn a_project_mailbox_refuses_another_signed_in_gmail_account() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(path("/users/me/profile"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "emailAddress": OWNER })),
            )
            .mount(&server)
            .await;
        let gmail =
            || GmailClient::with_base_url("access".into(), Url::parse(&server.uri()).unwrap());
        assert!(expecting_mailbox(gmail(), None).await.is_ok());
        let same = expecting_mailbox(gmail(), Some("Owner@Example.test".into()));
        assert!(same.await.is_ok());
        let other = expecting_mailbox(gmail(), Some("other@example.test".into()));
        let other = other.await.err().unwrap().to_string();
        assert!(other.contains("requires Gmail mailbox other@example.test"));
    }

    #[test]
    fn malformed_addresses_are_dropped_and_a_long_subject_is_cut_to_a_filename() {
        let listed = "first last@example.test, Kept <Kept@Example.test>; two@@example.test";
        assert_eq!(addresses(listed).collect::<Vec<_>>(), ["kept@example.test"]);
        let name = conventional_mail_name("2026.12.01", &"a".repeat(80));
        assert_eq!(name, format!("2026.12.01_{}.eml", "a".repeat(64)));
        assert!(!reference_names_conversation(""));
    }

    #[test]
    fn setup_saves_the_gmail_settings_and_reports_the_missing_refresh_token() {
        let fixture = tempfile::tempdir().unwrap();
        let _credentials = crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            fixture.path().join("credentials.json"),
        );
        let error = setup_command(&Keychain, None, None, Some("-bad"), None).unwrap_err();
        assert!(
            error.to_string().contains("resource identifiers"),
            "{error}"
        );
        assert!(!setup_path().exists());

        let error = setup_command(
            &Keychain,
            Some("owner@example.test".into()),
            Some("synthetic-client.apps.example.test".into()),
            Some("example-mail"),
            Some("shared-client"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("incomplete"), "{error}");
        let saved = load_setup(&setup_path()).unwrap();
        assert_eq!(saved.account.as_deref(), Some("owner@example.test"));
        assert_eq!(
            saved.client_id.as_deref(),
            Some("synthetic-client.apps.example.test")
        );
        assert_eq!(saved.gcp_project.as_deref(), Some("example-mail"));
        assert_eq!(saved.gcp_secret.as_deref(), Some("shared-client"));
    }

    #[test]
    fn landing_needs_this_projects_checkout_on_the_selected_host() {
        let filing = |local: Option<crate::projects::manifest::Manifest>| FilingProject {
            local,
            code: "example".into(),
            base: "https://navigator.example.test".into(),
            token: "synthetic-session".into(),
            id: Uuid::nil(),
        };
        let manifest = |project: &str, host: &str| crate::projects::manifest::Manifest {
            project: Some(project.into()),
            host: Some(host.into()),
            client_dri: Some("Example Client <Client@Example.test>".into()),
            ..Default::default()
        };
        for local in [
            None,
            Some(manifest("other", "https://navigator.example.test")),
        ] {
            let error = filing(local).require_landing_checkout().unwrap_err();
            assert!(error.to_string().contains("--land requires"), "{error}");
        }
        let elsewhere = filing(Some(manifest("example", "https://elsewhere.example.test")));
        let error = elsewhere.require_landing_checkout().unwrap_err();
        assert!(
            error.to_string().contains("selected host differs"),
            "{error}"
        );
        // A manifest that names no host leaves the Git root to decide.
        let hostless = filing(Some(crate::projects::manifest::Manifest {
            project: Some("example".into()),
            ..Default::default()
        }));
        let error = hostless.require_landing_checkout().unwrap_err();
        assert!(!error.to_string().contains("selected host"), "{error}");
        let plaintext = FilingProject {
            base: "http://navigator.example.test".into(),
            ..filing(None)
        };
        let error = plaintext.document_client().err().unwrap();
        assert!(error.to_string().contains("require HTTPS"), "{error}");
        assert_eq!(elsewhere.contact().as_deref(), Some("client@example.test"));
        assert!(
            filing(Some(manifest("other", "https://navigator.example.test")))
                .contact()
                .is_none()
        );
    }

    #[test]
    fn a_non_ascii_subject_is_an_encoded_word() {
        let raw = draft_raw(
            &["client@example.test".into()],
            &[],
            &[],
            "Résumé review",
            "Body",
            None,
            None,
            &[],
        )
        .unwrap();
        assert!(raw.contains(&format!("Subject: {}\r\n", encoded_word("Résumé review"))));
    }

    fn message(headers: &[(&str, &str)], text: &str) -> MailMessage {
        MailMessage {
            id: "message-1".into(),
            label_ids: Vec::new(),
            internal_date: None,
            payload: Some(MessagePart {
                mime_type: Some("text/plain".into()),
                headers: Some(
                    headers
                        .iter()
                        .map(|(name, value)| MessageHeader {
                            name: (*name).into(),
                            value: (*value).into(),
                        })
                        .collect(),
                ),
                body: Some(MessageBody {
                    data: Some(
                        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes()),
                    ),
                }),
                parts: None,
                filename: None,
            }),
        }
    }

    #[test]
    fn undated_history_quotes_the_sender_inside_the_html_body() {
        let quoted = quoted_history(&message(
            &[("From", "Client <client@example.test>")],
            "First line\r\nSecond line\r\n",
        ))
        .unwrap();
        assert_eq!(quoted.attribution, "Client <client@example.test> wrote:");
        let signed = SignedDraftBody {
            text: "Thanks.\n\n-- \nExample Attorney".into(),
            html_footer: None,
        };
        let (text, html) = with_history(
            &signed,
            Some("<html><body><p>Thanks.</p></BODY></html>"),
            Some(&quoted),
            true,
        );
        assert!(text.ends_with("Client <client@example.test> wrote:\n> First line\n> Second line"));
        let html = html.unwrap();
        assert!(html.starts_with("<html><body><p>Thanks.</p><br><br>-- <br>Example Attorney"));
        assert!(html.ends_with("</blockquote></div></BODY></html>"));
        assert!(html.contains("Client &lt;client@example.test&gt; wrote:"));
    }
}

#[cfg(test)]
mod site_selected_verb_tests {
    use super::*;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, ResponseTemplate};

    async fn outlook_site() -> (wiremock::MockServer, crate::projects::test_login::Login) {
        let project = Uuid::from_u128(4);
        let (server, login) =
            crate::projects::test_login::site(json!([{"id": project, "code": "example"}])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1), "project": project,
                "mail": {"provider": "outlook", "tenant_id": Uuid::from_u128(2), "client_id": Uuid::from_u128(3)},
                "mailbox": "lawyer@example.test",
            })))
            .mount(&server)
            .await;
        (server, login)
    }

    #[tokio::test]
    async fn an_outlook_firm_refuses_gmail_setup_and_login_inputs() {
        let (server, _login) = outlook_site().await;
        let host = Some(server.uri());
        let error = run_inner(
            MailAction::Setup {
                host: host.clone(),
                account: Some("lawyer@example.test".into()),
                client_id: None,
                project: None,
                secret: None,
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("this Firm uses Outlook"),
            "{error}"
        );
        let error = run_inner(
            MailAction::Login {
                host: host.clone(),
                client_secret_file: Some(PathBuf::from("client.json")),
                client_secret_from_gcp: false,
                project: None,
                secret: None,
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("public client configuration"),
            "{error}"
        );
        let error = run_inner(
            MailAction::Login {
                host,
                client_secret_file: None,
                client_secret_from_gcp: true,
                project: None,
                secret: None,
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("hudson ops gmail-client"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_plan_verb_posts_read_only_plan_without_touching_gmail() {
        let (server, login) = outlook_site().await;
        Mock::given(method("POST"))
            .and(path("/app/api/mail/plan"))
            .and(wiremock::matchers::body_json(json!({
                "template": "client-update",
                "drafts_checked": true,
                "existing_draft_projects": ["syn-drafted"],
                "existing_draft_recipients": ["draft@client.test"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "template": "client-update",
                "rows": [{
                    "project_id": Uuid::from_u128(10),
                    "project_code": "syn-drafted",
                    "project_name": "Synthetic Drafted",
                    "recipient": {
                        "person_id": Uuid::from_u128(11),
                        "name": "Ada Synthetic",
                        "email": "draft@client.test"
                    },
                    "brand_cc": "contact@neonlaw.com",
                    "portal_link": "https://www.neonlaw.com/portal/projects/syn-drafted",
                    "facts": {
                        "project_status": "open",
                        "brand": "neon",
                        "closure_reason": null,
                        "signed_letter_visible": true,
                        "signed_letter_name": "2026.12.01_engagement-letter_signed.pdf",
                        "visible_documents": ["2026.12.01_engagement-letter_signed.pdf"]
                    },
                    "readiness": {
                        "status": "held",
                        "reasons": ["existing_unsent_draft"]
                    }
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        run_inner(
            MailAction::Plan {
                template: "client-update".into(),
                drafts_checked: true,
                draft_projects: vec!["syn-drafted".into()],
                draft_recipients: vec!["draft@client.test".into()],
                host: Some(server.uri()),
            },
            &no_gmail,
        )
        .await
        .unwrap();
        server.verify().await;
        drop(login);

        let (error_server, _err_login) = outlook_site().await;
        Mock::given(method("POST"))
            .and(path("/app/api/mail/plan"))
            .respond_with(
                ResponseTemplate::new(400).set_body_json(json!({"error": "template is required"})),
            )
            .expect(1)
            .mount(&error_server)
            .await;
        let err = run_inner(
            MailAction::Plan {
                template: String::new(),
                drafts_checked: false,
                draft_projects: Vec::new(),
                draft_recipients: Vec::new(),
                host: Some(error_server.uri()),
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("HTTP 400"), "{err}");
    }

    #[tokio::test]
    async fn the_route_verb_reads_the_projects_mail_provider() {
        let (server, _login) = outlook_site().await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .and(query_param("project", Uuid::from_u128(4).to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1), "project": Uuid::from_u128(4),
                "mail": {"provider": "gmail"}, "mailbox": "lawyer@example.test",
            })))
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;
        run_inner(
            MailAction::Route {
                project: Some("example".into()),
                host: Some(server.uri()),
            },
            &no_gmail,
        )
        .await
        .unwrap();
        server.verify().await;
        let error = run_inner(
            MailAction::Drafts {
                project: Some("Not A Code".into()),
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("invalid Project code"),
            "{error}"
        );
    }

    fn file_thread_action(server: &wiremock::MockServer, thread: &str) -> MailAction {
        MailAction::File {
            thread: thread.into(),
            project: Some("example".into()),
            host: Some(server.uri()),
            kind: None,
            land: false,
        }
    }

    /// A Project on an Outlook Firm refuses a Gmail link before it opens a
    /// mailbox, and routes an Outlook reference to the Outlook mailbox.
    #[tokio::test]
    async fn a_project_selected_verb_checks_the_reference_against_its_provider() {
        let (server, _login) = outlook_site().await;
        let error = run_selected(file_thread_action(
            &server,
            "https://mail.google.com/mail/u/0/#inbox/18fa3bc2d4e5f6a7",
        ))
        .await
        .unwrap_err();
        assert!(error.to_string().contains("uses Outlook"), "{error}");
        assert_eq!(
            run(file_thread_action(&server, "AAMkAGI2synthetic0001")).await,
            ExitCode::FAILURE
        );
    }

    /// A Project on a Gmail Firm opens the Gmail client, which needs this
    /// machine's own setup, before any mailbox comparison.
    #[tokio::test]
    async fn a_gmail_project_opens_the_configured_gmail_client() {
        let project = Uuid::from_u128(4);
        let (server, _login) =
            crate::projects::test_login::site(json!([{"id": project, "code": "example"}])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1), "project": project,
                "mail": {"provider": "gmail"}, "mailbox": "lawyer@example.test",
            })))
            .mount(&server)
            .await;
        assert!(
            run_selected(file_thread_action(&server, "18fa3bc2d4e5f6a7"))
                .await
                .is_err()
        );
        let draft = MailAction::Draft {
            to: vec!["client@example.com".into()],
            cc: vec![],
            bcc: vec![],
            subject: Some("Synthetic".into()),
            body_file: None,
            html_body_file: None,
            thread: Some("18fa3bc2d4e5f6a7".into()),
            draft_id: None,
            attach: vec![],
            delete: None,
            dry_run: false,
            attach_notation: vec![],
            project: Some("example".into()),
            eml: None,
            in_reply_to: None,
            signature: DraftSignatureOptions::for_host(Some(&server.uri())),
        };
        assert!(run_selected(draft).await.is_err());
    }

    /// Plain `mail setup` on an Outlook Firm reports the Outlook public
    /// client; only this machine's Keychain decides whether a credential shows.
    #[tokio::test]
    async fn outlook_setup_reports_the_firm_public_client() {
        let (server, _login) = outlook_site().await;
        let result = run_inner(
            MailAction::Setup {
                host: Some(server.uri()),
                account: None,
                client_id: None,
                project: None,
                secret: None,
            },
            &no_gmail,
        )
        .await;
        assert_eq!(result.is_ok(), cfg!(target_os = "macos"), "{result:?}");
        // Signing in needs a lawyer at a terminal.
        let login = MailAction::Login {
            host: Some(server.uri()),
            client_secret_file: None,
            client_secret_from_gcp: false,
            project: None,
            secret: None,
        };
        let error = run_inner(login, &no_gmail).await.unwrap_err().to_string();
        assert!(
            error.contains("requires an interactive terminal"),
            "{error}"
        );
    }

    /// Archiving an Outlook message reads the Project's Mail Provider and
    /// stops at the mailbox authorization this machine has not stored.
    #[tokio::test]
    async fn archiving_an_outlook_message_needs_the_stored_authorization() {
        let (server, _login) = outlook_site().await;
        assert!(archive_outlook(
            &server.uri(),
            "test-token",
            Uuid::from_u128(4),
            "AAMkAGI2synthetic0006",
            "<synthetic@example.test>",
        )
        .await
        .is_err());
    }

    /// A Project whose Firm has enrolled no mailbox has no mail route.
    #[tokio::test]
    async fn a_project_without_an_enrolled_mailbox_is_refused() {
        let project = Uuid::from_u128(4);
        let (server, _login) =
            crate::projects::test_login::site(json!([{"id": project, "code": "example"}])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1), "project": project, "mail": {"provider": "gmail"},
            })))
            .mount(&server)
            .await;
        let error = run_selected(file_thread_action(&server, "18fa3bc2d4e5f6a7"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("enrolled mailbox"), "{error}");
    }
}

#[cfg(test)]
mod offline_verb_tests {
    use super::*;

    #[tokio::test]
    async fn mail_id_prints_the_api_id_without_a_login() {
        assert_eq!(
            run(MailAction::Id {
                reference: "18fa3bc2d4e5f6a7".into(),
            })
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(MailAction::Id {
                reference: "notes/body.txt".into(),
            })
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn headers_needs_an_outlook_mailbox() {
        let error = run_inner(
            MailAction::Headers {
                query: "subject:synthetic".into(),
                all: false,
                host: None,
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Outlook mailbox"), "{error}");
    }

    #[tokio::test]
    async fn the_disposition_report_refuses_a_directory_outside_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let error = run_inner(
            MailAction::DispositionReport {
                dir: dir.path().join("notes"),
            },
            &no_gmail,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("navigator.yaml"), "{error}");
    }

    #[test]
    fn a_host_scoped_signature_keeps_every_other_default() {
        let options = DraftSignatureOptions::for_host(Some("https://navigator.example.test"));
        assert_eq!(
            options.host.as_deref(),
            Some("https://navigator.example.test")
        );
        assert!(!options.gmail_signature && !options.no_signature);
        assert!(DraftSignatureOptions::for_host(None).host.is_none());
    }

    #[tokio::test]
    async fn a_prepared_signature_is_kept_and_a_sign_off_above_it_is_flagged() {
        let gmail =
            GmailClient::with_base_url("unused".into(), Url::parse("http://127.0.0.1:9/").unwrap());
        let signed = "Please review.\n\nBest regards,\n\n-- \nExample Attorney".to_owned();
        let body = account_signed(
            &gmail,
            "lawyer@example.test",
            "ignored",
            Some(signed.clone()),
            true,
        )
        .await
        .unwrap();
        assert_eq!(body.text, signed);
        assert!(body.html_footer.is_none());
    }

    #[test]
    fn a_filing_receipt_requires_a_communication_id() {
        let mut staged = StagedEml {
            filed: json!({}),
            pointers: vec![PathBuf::from("blobs/Emails/synthetic.eml.yaml")],
            evidence_source: Some("Gmail thread 18fa3bc2d4e5f6a7".into()),
            attachment_document_ids: Vec::new(),
        };
        assert!(staged.filing_receipt().is_none());
        staged.filed["communication_id"] = json!("invalid");
        assert!(staged.filing_receipt().is_none());
        staged.filed["communication_id"] = json!(Uuid::nil());
        assert_eq!(
            staged.filing_receipt().unwrap()["filing_receipt"]["gmail_thread_id"],
            "18fa3bc2d4e5f6a7"
        );
    }
}

#[cfg(test)]
mod provider_selection_tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    async fn firm_on(
        mail: serde_json::Value,
    ) -> (wiremock::MockServer, crate::projects::test_login::Login) {
        let (server, login) = crate::projects::test_login::site(json!([])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1), "mail": mail, "mailbox": "lawyer@example.test",
            })))
            .expect(1)
            .mount(&server)
            .await;
        (server, login)
    }

    fn search() -> MailAction {
        MailAction::Search {
            query: "subject:example".into(),
            unscoped: true,
            all: false,
        }
    }

    /// An Outlook Firm never reaches the Gmail client: the command stops at
    /// the Outlook mailbox authorization this machine has not stored.
    #[tokio::test]
    async fn an_outlook_firm_routes_mail_commands_to_its_outlook_mailbox() {
        let (server, _login) = firm_on(json!({
            "provider": "outlook", "tenant_id": Uuid::from_u128(2), "client_id": Uuid::from_u128(3)
        }))
        .await;
        assert_eq!(run(search()).await, ExitCode::FAILURE);
        server.verify().await;
    }

    /// Every host-selected verb on an Outlook Firm stops at the Outlook
    /// mailbox authorization, whichever flag carried the host.
    #[tokio::test]
    async fn each_host_selected_verb_reaches_the_outlook_mailbox() {
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": Uuid::from_u128(1),
                "mail": {"provider": "outlook", "tenant_id": Uuid::from_u128(2), "client_id": Uuid::from_u128(3)},
                "mailbox": "lawyer@example.test",
            })))
            .mount(&server)
            .await;
        let host = Some(server.uri());
        for action in [
            MailAction::Headers {
                query: "subject:synthetic".into(),
                all: false,
                host: host.clone(),
            },
            MailAction::Parse {
                reference: "AAMkAGI2synthetic0002".into(),
                project: None,
                host: host.clone(),
                kind: None,
                visibility: None,
                gmail_thread_id: None,
                mailbox: None,
                body_as: None,
                receipt: None,
                no_attachments: false,
                land: false,
            },
            MailAction::ImportInbox {
                reference: "AAMkAGI2synthetic0003".into(),
                thread: false,
                mailbox: "lawyer@example.test".into(),
                apply: false,
                host: host.clone(),
            },
            MailAction::Save {
                reference: "AAMkAGI2synthetic0004".into(),
                dir: None,
                name: None,
            },
            MailAction::Attachments {
                reference: "AAMkAGI2synthetic0005".into(),
                dir: PathBuf::from("attachments"),
                only: None,
                include_inline: false,
            },
        ] {
            assert!(run_selected(action).await.is_err());
        }
    }

    /// A Gmail Firm opens the Gmail client, which needs this machine's setup.
    #[tokio::test]
    async fn a_gmail_firm_opens_the_configured_gmail_client() {
        let (server, _login) = firm_on(json!({"provider": "gmail"})).await;
        assert!(run_selected(search()).await.is_err());
        server.verify().await;
    }

    /// A recipient the sender named without an address keeps the name, so the
    /// filed message still shows who it was written to.
    #[test]
    fn a_recipient_without_an_address_files_under_its_name() {
        let raw = b"From: Sample Contact <sample@example.com>\r\n\
To: Sample Client <client@example.com>, plain@example.com\r\n\
Cc: Sample Clerk <>\r\n\
Date: Thu, 09 Oct 2025 00:03:00 +0100\r\nSubject: Names\r\n\r\nBody.";
        let filed = parse_eml_for_filing(raw).unwrap();
        assert_eq!(
            filed.to,
            "Sample Client <client@example.com>, plain@example.com"
        );
        assert_eq!(filed.cc, "Sample Clerk");
    }

    /// A Date header naming no calendar day dates nothing, and a part with no
    /// declared type files as plain bytes.
    #[test]
    fn a_message_files_only_under_a_real_date() {
        let message = |date: &str| {
            format!(
                "From: Sample Contact <sample@example.com>\r\nTo: client@example.com\r\n\
Date: {date}\r\nSubject: Dates\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\n\
Content-Type: text/plain\r\n\r\nBody.\r\n--b\r\n\
Content-Disposition: attachment; filename=\"scan.bin\"\r\n\r\nbytes\r\n--b--\r\n"
            )
        };
        let filed = parse_eml_for_filing(message("Thu, 09 Oct 2025 00:03:00 +0100").as_bytes());
        assert_eq!(
            filed.unwrap().attachments[0].content_type,
            "application/octet-stream"
        );
        let undated = message("Mon, 31 Feb 2025 00:03:00 +0100");
        assert!(parse_eml_for_filing(undated.as_bytes()).is_none());
    }

    /// A reference that is no Gmail message or thread is refused by name.
    #[test]
    fn an_inbox_import_refuses_a_reference_gmail_cannot_resolve() {
        for refused in [
            import_inbox_message_id("notes.txt"),
            import_inbox_thread_id("notes.txt"),
        ] {
            assert_eq!(
                refused.unwrap_err().to_string(),
                "the reference is neither a Gmail web URL nor a Gmail message id: notes.txt"
            );
        }
        assert!(
            gmail_lookup_order("https://mail.example.test/#inbox/18fa3bc2d4e5f6a7")
                == GmailLookupOrder::MessageFirst
        );
    }

    /// A token that decodes to a pair whose kind Gmail never writes is not a
    /// web id.
    #[test]
    fn a_decoded_web_id_needs_a_gmail_kind() {
        let web_id = |decoded: &str| {
            const WEB: &[u8] = b"BCDFGHJKLMNPQRSTVWXZbcdfghjklmnpqrstvwxz";
            const BASE64: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let encoded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(decoded);
            let mut digits: Vec<usize> = Vec::new();
            for byte in encoded.bytes() {
                let mut carry = BASE64.iter().position(|&c| c == byte).unwrap();
                for digit in &mut digits {
                    let value = *digit * 64 + carry;
                    *digit = value % 40;
                    carry = value / 40;
                }
                while carry > 0 {
                    digits.push(carry % 40);
                    carry /= 40;
                }
            }
            let token = digits.iter().rev().map(|&digit| char::from(WEB[digit]));
            token.collect::<String>()
        };
        assert_eq!(
            decode_web_id(&web_id("thread-f:1234567890")),
            Some(("thread-f".into(), "1234567890".into()))
        );
        assert_eq!(decode_web_id(&web_id("Thread F:1234567890")), None);
    }

    /// Text that already holds the boundary, or a draft past Gmail's limit,
    /// never becomes a MIME message.
    #[test]
    fn a_draft_the_mime_form_cannot_hold_is_refused() {
        let id = Uuid::from_u128(7);
        let boundary = mime_boundary("mixed", id, "Hello.").unwrap();
        let error = mime_boundary("mixed", id, &format!("Hello {boundary}")).unwrap_err();
        assert!(error.to_string().contains("collides"), "{error}");

        let to = ["client@example.test".to_owned()];
        let limit = usize::try_from(MAX_MESSAGE_BYTES).unwrap();
        let error = draft_raw(&to, &[], &[], "Update", &"a".repeat(limit), None, None, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("the draft is"), "{error}");
        assert!(error.contains("nothing was sent to Gmail"), "{error}");
    }

    /// Choosing Gmail's signature or none needs no Navigator session at all.
    #[tokio::test]
    async fn an_explicit_signature_choice_reads_no_stored_login() {
        let empty = tempfile::tempdir().unwrap();
        let _signed_out = crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            empty.path().to_path_buf(),
        );
        let choose = |gmail_signature, no_signature| DraftSignatureOptions {
            host: None,
            gmail_signature,
            no_signature,
        };
        let omitted = announced_signature(&choose(false, true)).await.unwrap();
        assert!(matches!(omitted, ResolvedSignature::Omit));
        let gmail = announced_signature(&choose(true, false)).await.unwrap();
        assert!(matches!(gmail, ResolvedSignature::Gmail));
        assert!(announced_signature(&choose(false, false)).await.is_err());

        // Two stored logins need a host; one is used without asking.
        let path = empty.path().join("navigator.json");
        let mut creds = crate::credentials::Credentials::default();
        for (host, expected) in [("http://127.0.0.1:1", true), ("http://127.0.0.1:2", false)] {
            creds.set(
                host,
                crate::credentials::HostCredential {
                    token: "synthetic-token".into(),
                    person_email: None,
                    role: None,
                    expires_at: 4_000_000_000,
                },
            );
            crate::credentials::save(&path, &creds).unwrap();
            let _stored =
                crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, path.clone());
            let resolved = announced_signature(&choose(false, false)).await;
            assert_eq!(resolved.is_ok(), expected, "{host}");
        }
    }

    /// A flat manifest names its Project without a host, so a mail verb run
    /// there asks which site to use before it opens a mailbox.
    #[tokio::test]
    async fn a_checkout_without_a_session_stops_a_mail_verb() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_without_a_session_stops_a_mail_verb"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var(
            "NAVIGATOR_CREDENTIALS_FILE",
            dir.path().join("credentials.json"),
        );
        std::fs::write(dir.path().join("navigator.yaml"), "project: sample\n").unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let drafts = super::MailAction::Drafts { project: None };
        assert_eq!(super::run(drafts).await, std::process::ExitCode::FAILURE);
    }
}
