//! SendGrid Inbound Parse webhook handler.
//!
//! SendGrid POSTs `multipart/form-data` to a configured URL whenever
//! mail lands at our MX-pointed domain. The standard fields are:
//!
//! - `from`, `to`, `subject` — required for any useful message.
//! - `text`, `html` — body parts.
//! - `email` — the raw RFC 5322 message (we store this verbatim).
//! - `attachments` — count of attachment parts (ignored for v1).
//!
//! We persist the raw message to object storage (filesystem in dev,
//! GCS in prod via the [`cloud::StorageService`] trait) and insert a
//! `letters` row so the admin UI can surface it.
//!
//! Auth: the endpoint sits at `/webhook/sendgrid/inbound/:secret` and
//! the path segment is compared (constant-time) against
//! `AppState::inbound_email_secret`, loaded from
//! `SENDGRID_INBOUND_SECRET`. In dev/tests the configured secret is
//! `None` and any token is accepted; in production the deploy
//! invariant requires the env var, so a missing secret crashes the
//! binary at boot rather than silently letting the world POST mail
//! at us. The opt-in summary lane additionally verifies a separate signed
//! event header over the original multipart bytes before parsing; the legacy
//! lane keeps the path-secret contract unchanged.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Multipart, Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

use cloud::StorageService;

use crate::attachment_scanner::{AttachmentScanner, ScanError, ScanVerdict};
use crate::audit_fields::domain_of;
use crate::webhook_auth::verify_ecdsa_p256_der_b64;

pub const SUMMARY_SIGNATURE_HEADER: &str = "x-twilio-email-event-webhook-signature";
pub const SUMMARY_TIMESTAMP_HEADER: &str = "x-twilio-email-event-webhook-timestamp";
const SUMMARY_TIMESTAMP_MAX_AGE_SECONDS: i64 = 86_400;
const SUMMARY_TIMESTAMP_MAX_FUTURE_SECONDS: i64 = 300;

/// Comma-separated final SMTP envelope recipients the summary lane admits.
///
/// Deploy sets this per row to the address that SendGrid Inbound Parse
/// receives after any Google Workspace recipient rewrite (usually the Parse
/// intake address). This intentionally does not match the visible `To:` header
/// or the original Workspace mailbox. There is no compiled default, so a
/// simulated-matters row cannot silently infer from the production inbox.
pub const NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS: &str = "NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS";

/// Why [`summary_envelope_recipients_from_lookup`] refused the allowlist.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SummaryEnvelopeError {
    #[error("NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS must list at least one envelope recipient")]
    Empty,
}

/// Parse [`NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS`]: unset is an empty
/// allowlist (the summary lane stays off), a present-but-empty value fails.
pub fn summary_envelope_recipients_from_env() -> Result<Vec<String>, SummaryEnvelopeError> {
    summary_envelope_recipients_from_lookup(|key| std::env::var(key).ok())
}

/// Testable seam for [`summary_envelope_recipients_from_env`].
pub fn summary_envelope_recipients_from_lookup<F: Fn(&str) -> Option<String>>(
    get: F,
) -> Result<Vec<String>, SummaryEnvelopeError> {
    match get(NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS) {
        None => Ok(Vec::new()),
        Some(raw) if raw.trim().is_empty() => Err(SummaryEnvelopeError::Empty),
        Some(raw) => {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for part in raw.split(',') {
                let address = normalize_address(part);
                if address.is_empty() {
                    continue;
                }
                if seen.insert(address.clone()) {
                    out.push(address);
                }
            }
            if out.is_empty() {
                Err(SummaryEnvelopeError::Empty)
            } else {
                Ok(out)
            }
        }
    }
}

/// Opt-in authentication and routing for the summary-only intake lane.
///
/// Hosting supplies this only when the opt-in feature configuration is
/// complete. The legacy SendGrid path stays unchanged while this lane
/// authenticates, archives, and submits an opaque receipt to the DBOS ingress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryIntakeConfig {
    pub envelope_recipients: Vec<String>,
    pub inbound_public_key: String,
    pub deployment: String,
    pub workflow_ingress: String,
    pub project_id: String,
    pub channel_id: String,
    pub firm_id: Uuid,
    pub matter_project_id: Option<Uuid>,
    pub provider_account: String,
    pub gemini_model: String,
    pub gemini_location: String,
    pub max_input_chars: usize,
    pub max_output_tokens: u32,
}

impl SummaryIntakeConfig {
    #[must_use]
    pub fn matches_envelope(&self, envelope: &SmtpEnvelope) -> bool {
        envelope.to.iter().any(|candidate| {
            self.envelope_recipients
                .iter()
                .any(|configured| normalize_address(candidate) == normalize_address(configured))
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SmtpEnvelope {
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub from: Option<String>,
}

/// SendGrid accepts complete inbound messages up to 30 MB. This is also the
/// scanner's per-attachment ceiling, and the router applies it to the full
/// multipart request before Axum's smaller default limit can reject it.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = crate::attachment_scanner::DEFAULT_MAX_STREAM_BYTES;

/// One attachment carried on an inbound message. SendGrid Inbound Parse
/// splits each MIME attachment into its own multipart field
/// (`attachment1`, `attachment2`, …), with the original filename and
/// content type carried on the part itself — so we read them straight
/// off the field rather than parsing the `attachment-info` JSON.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InboundAttachment {
    /// Original filename from the part's `Content-Disposition`.
    pub filename: String,
    /// MIME type from the part's `Content-Type`.
    pub content_type: String,
    /// Raw attachment bytes.
    pub bytes: Vec<u8>,
}

/// Parsed multipart payload — the subset of fields we actually use.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InboundEmail {
    pub from: String,
    pub to: String,
    /// SendGrid's SMTP envelope, separate from display headers. Only this
    /// value is routing authority for the opt-in summary lane.
    pub envelope: Option<SmtpEnvelope>,
    pub subject: String,
    pub text: String,
    pub raw: Vec<u8>,
    /// Provider-supplied RFC headers in parsed mode; never a substitute for raw MIME.
    pub headers: String,
    /// SendGrid Inbound Parse's DKIM verdict, e.g. `{@neonlaw.com : pass}`.
    /// SendGrid validates the message's DKIM signature against the sending
    /// domain's published key and reports the result here. The threading
    /// layer uses it to authenticate the privileged command channel — a
    /// lawyer `@approve` is trusted only when DKIM passes for the firm
    /// domain (see `email_threads`). Empty when SendGrid omits the field.
    pub dkim: String,
    /// Attachments split out by SendGrid as `attachment1`, `attachment2`, …
    /// The threading layer files these into the `documents` lane when the
    /// conversation is linked to a matter (see `email_threads`).
    pub attachments: Vec<InboundAttachment>,
    /// Safe metadata for attachments quarantined by the scanner. Their bytes
    /// remain only in the archived raw `.eml`.
    pub quarantined_attachments: Vec<QuarantinedAttachment>,
    /// The message's RFC 5322 `Message-ID` (without angle brackets),
    /// parsed from the raw MIME. Recorded as the conversation hop's
    /// `provider_message_id` and chained into outbound `References` /
    /// `In-Reply-To` so the attorney's mail client threads the exchange.
    /// `None` when the raw bytes carry no parseable id.
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedAttachment {
    pub filename: String,
    pub signature: String,
}

/// Extract the RFC 5322 `Message-ID` (without angle brackets) from raw
/// MIME bytes, or `None` when absent/unparseable.
#[must_use]
pub fn message_id_from_raw(raw: &[u8]) -> Option<String> {
    mail_parser::MessageParser::default()
        .parse(raw)
        .and_then(|m| m.message_id().map(str::to_string))
}

/// Parse raw RFC 5322 bytes into the shared inbound shape — the path the
/// CLI ingest door takes (`POST /app/api/projects/{id}/inbox-ingest`),
/// where the lawyer's mail client or the CLI hands over the message it
/// read, rather than SendGrid posting a webhook. Attachments come out
/// with their bytes, ready for the same clean-attachment Asset lane the
/// webhook path uses; quarantine is the caller's decision.
///
/// Returns `None` when the bytes carry no parseable sender or recipient —
/// the door turns that into a 400, not a half-ingested row.
#[must_use]
pub fn parse_raw_eml(raw: &[u8]) -> Option<InboundEmail> {
    let message = mail_parser::MessageParser::default().parse(raw)?;
    let from = message.from()?.first()?.address().map(str::to_string)?;
    if from.is_empty() {
        return None;
    }
    let to = message.to()?.first()?.address().map(str::to_string)?;
    let subject = message.subject().unwrap_or_default().to_string();
    let text = message.body_text(0).unwrap_or_default().to_string();
    let attachments = message
        .attachments()
        .map(|part| inbound_attachment(&part))
        .collect();
    Some(InboundEmail {
        from,
        to,
        envelope: None,
        subject,
        text,
        raw: raw.to_vec(),
        headers: String::new(),
        dkim: String::new(),
        attachments,
        quarantined_attachments: Vec::new(),
        message_id: message.message_id().map(str::to_string),
    })
}

/// Every From, To, and Cc mailbox address the raw RFC 5322 bytes carry, in
/// header order and deduplicated case-insensitively — the candidate set
/// the inbox address-match reads (`store::inbox::assign_match`). Groups
/// flatten to their member mailboxes; headerless or unparseable bytes
/// yield an empty list and the caller falls back to the stored From.
#[must_use]
pub fn envelope_addresses_from_raw(raw: &[u8]) -> Vec<String> {
    let Some(message) = mail_parser::MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    let mut addresses: Vec<String> = Vec::new();
    for list in [message.from(), message.to(), message.cc()]
        .into_iter()
        .flatten()
    {
        for mailbox in list.mailboxes() {
            if let Some(address) = mailbox.address() {
                let address = address.trim();
                if !address.is_empty()
                    && !addresses
                        .iter()
                        .any(|seen| seen.eq_ignore_ascii_case(address))
                {
                    addresses.push(address.to_owned());
                }
            }
        }
    }
    addresses
}

/// The thread keys a raw RFC 5322 message carries, for
/// `store::inbox::ingest_inbound_threaded`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadKeys {
    /// The provider's own thread id, when the export carries one (Gmail's
    /// `X-GM-THRID`, present in Takeout mbox exports).
    pub provider_thread_ref: Option<String>,
    /// The Message-IDs the message answers, nearest ancestor first, without
    /// angle brackets: `In-Reply-To`, then `References` newest to oldest.
    pub references: Vec<String>,
}

/// Read the [`ThreadKeys`] from raw MIME bytes. A message that names no
/// thread yields empty keys and starts a new Conversation.
#[must_use]
pub fn thread_keys_from_raw(raw: &[u8]) -> ThreadKeys {
    let Some(message) = mail_parser::MessageParser::default().parse(raw) else {
        return ThreadKeys::default();
    };
    let own_id = message.message_id();
    let mut references: Vec<String> = Vec::new();
    let in_reply_to = message.in_reply_to();
    let chain = message.references();
    let candidates = in_reply_to
        .iter()
        .flat_map(|ids| ids.iter().rev())
        .chain(chain.iter().flat_map(|ids| ids.iter().rev()));
    for candidate in candidates {
        let id = candidate
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        if id.is_empty() || Some(id) == own_id || references.iter().any(|known| known == id) {
            continue;
        }
        references.push(id.to_string());
    }
    let provider_thread_ref = message
        .headers()
        .iter()
        .find(|header| header.raw_name().eq_ignore_ascii_case("X-GM-THRID"))
        .map(|header| {
            String::from_utf8_lossy(header.raw_value())
                .trim()
                .to_string()
        })
        .filter(|thread| !thread.is_empty())
        .map(|thread| format!("gmail:{thread}"));
    ThreadKeys {
        provider_thread_ref,
        references,
    }
}

/// The message's `Date` header rendered as RFC 3339 in UTC, or `None`
/// when the raw bytes carry no parseable date.
#[must_use]
pub fn date_from_raw(raw: &[u8]) -> Option<String> {
    let parsed = mail_parser::MessageParser::default().parse(raw)?;
    let date = parsed.date()?;
    let stamped = chrono::DateTime::from_timestamp(date.to_timestamp(), 0)?;
    Some(stamped.to_rfc3339())
}

/// True for a SendGrid attachment-part field (`attachment1`, `attachment2`,
/// …) — i.e. `attachment` followed by a positive integer. Excludes the
/// `attachments` count field and the `attachment-info` JSON metadata field.
#[must_use]
pub fn is_attachment_field(name: &str) -> bool {
    name.strip_prefix("attachment")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Reasons the webhook cannot proceed.
#[derive(Debug, thiserror::Error)]
pub enum InboundError {
    #[error("missing required field: {0}")]
    MissingField(&'static str),
    #[error("invalid SMTP envelope")]
    InvalidEnvelope,
    #[error("malformed multipart payload: {0}")]
    Multipart(String),
    #[error("no mailroom configured to route inbound mail through")]
    NoMailroom,
    #[error("storage write failed: {0}")]
    Storage(String),
    #[error("database write failed: {0}")]
    Database(String),
    #[error("unauthorized: webhook secret mismatch")]
    Unauthorized,
    #[error("unauthorized: missing or invalid summary signature")]
    UnauthorizedSignature,
    #[error("attachment scanner failed: {0}")]
    Scanner(#[from] ScanError),
    #[error("durable summary handoff failed: {0}")]
    WorkflowStart(String),
    #[error("durable summary configuration is incomplete: {0}")]
    WorkflowConfig(String),
}

impl IntoResponse for InboundError {
    fn into_response(self) -> axum::response::Response {
        let code = match &self {
            Self::MissingField(_) | Self::InvalidEnvelope | Self::Multipart(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::NoMailroom
            | Self::Scanner(_)
            | Self::WorkflowStart(_)
            | Self::WorkflowConfig(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Storage(_) | Self::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Unauthorized | Self::UnauthorizedSignature => StatusCode::UNAUTHORIZED,
        };
        (code, self.to_string()).into_response()
    }
}

/// Scan each attachment once, retaining bytes only for clean results.
pub async fn scan_attachments(
    scanner: &dyn AttachmentScanner,
    email: &mut InboundEmail,
) -> Result<(), InboundError> {
    let attachments = std::mem::take(&mut email.attachments);
    for attachment in attachments {
        match scanner.scan(&attachment.bytes).await? {
            ScanVerdict::Clean => email.attachments.push(attachment),
            ScanVerdict::Found { signature } => {
                tracing::warn!(
                    signature,
                    "inbound attachment quarantined after malware scan"
                );
                email.quarantined_attachments.push(QuarantinedAttachment {
                    filename: non_empty_metadata(&attachment.filename, "attachment"),
                    signature,
                });
            }
        }
    }
    Ok(())
}

fn non_empty_metadata(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_owned()
    } else {
        value.to_owned()
    }
}

/// Constant-time string comparison. Leaks length (acceptable here —
/// the secret length isn't sensitive), but XORs every byte so a
/// timing attack cannot probe the secret one character at a time.
#[must_use]
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn normalize_address(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn parse_envelope(value: &str) -> Result<SmtpEnvelope, InboundError> {
    serde_json::from_str(value).map_err(|_| InboundError::InvalidEnvelope)
}

fn verify_summary_signature(
    config: &SummaryIntakeConfig,
    headers: &HeaderMap,
    body: &[u8],
    now: SystemTime,
) -> Result<(), InboundError> {
    let signature = headers
        .get(SUMMARY_SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or(InboundError::UnauthorizedSignature)?;
    let timestamp = headers
        .get(SUMMARY_TIMESTAMP_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or(InboundError::UnauthorizedSignature)?;
    let timestamp_seconds = timestamp
        .parse::<i64>()
        .map_err(|_| InboundError::UnauthorizedSignature)?;
    let now_seconds: i64 = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| InboundError::UnauthorizedSignature)?
        .as_secs()
        .try_into()
        .map_err(|_| InboundError::UnauthorizedSignature)?;
    if timestamp_seconds > now_seconds.saturating_add(SUMMARY_TIMESTAMP_MAX_FUTURE_SECONDS)
        || now_seconds.saturating_sub(timestamp_seconds) > SUMMARY_TIMESTAMP_MAX_AGE_SECONDS
    {
        return Err(InboundError::UnauthorizedSignature);
    }
    let mut signed_payload = timestamp.as_bytes().to_vec();
    signed_payload.extend_from_slice(body);
    if !verify_ecdsa_p256_der_b64(&config.inbound_public_key, &signed_payload, signature) {
        return Err(InboundError::UnauthorizedSignature);
    }
    Ok(())
}

/// The allowlisted SMTP envelope recipient that received this message,
/// normalized as the receipt stores it. The first envelope recipient that
/// matches the allowlist wins, so the digest and the stored
/// `receiving_mailbox` can never name different mailboxes.
fn summary_receiving_mailbox(config: &SummaryIntakeConfig, email: &InboundEmail) -> Option<String> {
    email
        .envelope
        .as_ref()?
        .to
        .iter()
        .find(|candidate| {
            config
                .envelope_recipients
                .iter()
                .any(|configured| normalize_address(candidate) == normalize_address(configured))
        })
        .map(|value| normalize_address(value))
}

/// Digest the immutable raw message with the receiving mailbox and deployment
/// scope, via the same [`workflows::scoped_email_digest`] the worker uses to
/// verify the archive. The outer multipart boundary is not part of the digest,
/// so a retry with a different boundary reaches the same receipt and archive.
#[must_use]
pub fn summary_raw_digest(config: &SummaryIntakeConfig, email: &InboundEmail) -> String {
    let mailbox = summary_receiving_mailbox(config, email).unwrap_or_default();
    workflows::scoped_email_digest(&config.deployment, &mailbox, &email.raw)
}

/// Require SendGrid to report a passing DKIM signature for the same domain
/// as the RFC From address. The summary sender approval then narrows that
/// authenticated domain to one explicitly approved Person mailbox.
#[must_use]
pub fn sender_domain_authenticated(email: &InboundEmail) -> bool {
    let start = email.from.rfind('<').map_or(0, |index| index + 1);
    let end = email.from.rfind('>').unwrap_or(email.from.len());
    let address = email
        .from
        .get(start..end)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let Some(domain) = address.rsplit_once('@').map(|(_, domain)| domain) else {
        return false;
    };
    let target = domain.trim().trim_start_matches('@');
    if target.is_empty() {
        return false;
    }
    email
        .dkim
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .split(',')
        .any(|entry| {
            let mut parts = entry.splitn(2, ':');
            let signed_domain = parts
                .next()
                .unwrap_or_default()
                .trim()
                .trim_start_matches('@')
                .to_ascii_lowercase();
            let result = parts
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("pass");
            signed_domain == target && result
        })
}

fn stable_uuid_from_digest(digest: &str) -> Uuid {
    let bytes = digest.as_bytes();
    let mut raw = [0_u8; 16];
    for (index, slot) in raw.iter_mut().enumerate() {
        let high = hex_digit(bytes[index * 2]);
        let low = hex_digit(bytes[index * 2 + 1]);
        *slot = (high << 4) | low;
    }
    raw[6] = (raw[6] & 0x0f) | 0x50;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    Uuid::from_bytes(raw)
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

#[must_use]
pub fn summary_archive_key(digest: &str) -> String {
    format!("inbound/{digest}.eml")
}

/// Pull every relevant field off the multipart body and assemble an
/// [`InboundEmail`]. Required fields (`from`, `to`, `subject`)
/// produce [`InboundError::MissingField`] on absence; unrecognized
/// fields are silently dropped.
#[allow(clippy::too_many_lines)] // multipart normalization covers both SendGrid modes
pub async fn parse_multipart(mut form: Multipart) -> Result<InboundEmail, InboundError> {
    let mut out = InboundEmail::default();
    let mut saw_from = false;
    let mut saw_to = false;
    let mut saw_subject = false;
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| InboundError::Multipart(e.to_string()))?
    {
        let name = field.name().unwrap_or("").to_string();
        // `email` carries the raw RFC 5322 bytes — keep as bytes so
        // we don't UTF-8-mangle a binary attachment. Everything else
        // is text we read as a String.
        if name == "email" {
            out.raw = field
                .bytes()
                .await
                .map_err(|e| InboundError::Multipart(e.to_string()))?
                .to_vec();
            continue;
        }
        // Attachment parts carry their filename + content type on the part;
        // capture those (owned) before consuming the field for its bytes.
        if is_attachment_field(&name) {
            let filename = non_empty_metadata(field.file_name().unwrap_or_default(), "attachment");
            let content_type = non_empty_metadata(
                field.content_type().unwrap_or_default(),
                "application/octet-stream",
            );
            let bytes = field
                .bytes()
                .await
                .map_err(|e| InboundError::Multipart(e.to_string()))?
                .to_vec();
            out.attachments.push(InboundAttachment {
                filename,
                content_type,
                bytes,
            });
            continue;
        }
        let value = field
            .text()
            .await
            .map_err(|e| InboundError::Multipart(e.to_string()))?;
        match name.as_str() {
            "from" => {
                out.from = value;
                saw_from = true;
            }
            "to" => {
                out.to = value;
                saw_to = true;
            }
            "envelope" => {
                out.envelope = Some(parse_envelope(&value)?);
            }
            "subject" => {
                out.subject = value;
                saw_subject = true;
            }
            "text" => out.text = value,
            "headers" => out.headers = value,
            "dkim" => out.dkim = value,
            _ => {}
        }
    }
    // In SendGrid raw mode the outer multipart can contain only `email`.
    // Recover the envelope fields from the RFC 5322 headers before applying
    // the required-field contract, so raw-mode messages are normalized just
    // like the default parsed-field mode.
    if (!saw_from || !saw_to || !saw_subject || out.text.is_empty()) && !out.raw.is_empty() {
        if let Some(message) = mail_parser::MessageParser::default().parse(&out.raw) {
            if !saw_from {
                out.from = message
                    .from()
                    .and_then(|addresses| addresses.first())
                    .map(format_mailbox)
                    .unwrap_or_default();
                saw_from = !out.from.is_empty();
            }
            if !saw_to {
                out.to = message
                    .to()
                    .and_then(|addresses| addresses.first())
                    .map(format_mailbox)
                    .unwrap_or_default();
                saw_to = !out.to.is_empty();
            }
            if !saw_subject {
                out.subject = message.subject().unwrap_or_default().to_owned();
                saw_subject = !out.subject.is_empty();
            }
            if out.text.is_empty() {
                out.text = message
                    .body_text(0)
                    .map(std::borrow::Cow::into_owned)
                    .unwrap_or_default();
            }
        }
    }
    if !saw_from {
        return Err(InboundError::MissingField("from"));
    }
    if !saw_to {
        return Err(InboundError::MissingField("to"));
    }
    if !saw_subject {
        return Err(InboundError::MissingField("subject"));
    }
    // `send_raw=true` nests attachments inside the raw RFC 5322 message.
    // Use that only as a fallback so providers that supply both shapes do
    // not duplicate attachments.
    if out.attachments.is_empty() {
        out.attachments = attachments_from_raw(&out.raw);
    }
    out.message_id =
        message_id_from_raw(&out.raw).or_else(|| message_id_from_raw(out.headers.as_bytes()));
    Ok(out)
}

fn format_mailbox(address: mail_parser::Mailbox<'_>) -> String {
    match (address.name(), address.address()) {
        (Some(name), Some(address)) if !name.is_empty() => format!("{name} <{address}>"),
        (_, Some(address)) => address.to_owned(),
        _ => String::new(),
    }
}

/// Recover attachments from SendGrid raw mode.
#[must_use]
pub fn attachments_from_raw(raw: &[u8]) -> Vec<InboundAttachment> {
    let Some(message) = mail_parser::MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    message
        .attachments()
        .map(|part| inbound_attachment(&part))
        .collect()
}

/// One MIME attachment part as filing reads it: name, type, decoded bytes.
#[must_use]
pub fn inbound_attachment(part: &mail_parser::MessagePart<'_>) -> InboundAttachment {
    let part = store::inbox_import::email_attachment(part);
    InboundAttachment {
        filename: part.filename,
        content_type: part.content_type,
        bytes: part.bytes,
    }
}

/// Storage key for a freshly received inbound message. Includes a
/// unix-epoch millisecond stamp so collisions between concurrent
/// deliveries are vanishingly rare without needing a UUID dep.
#[must_use]
pub fn storage_key_for(email: &InboundEmail) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    // Stable, lowercase, alphanumeric-ish slug from the sender so
    // the object lists are scannable by domain.
    let sender_slug: String = email
        .from
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    format!("inbound/{now_ms}-{sender_slug}.eml")
}

/// Persist the inbound message: raw bytes to storage, summary row
/// to the `letters` table under the first mailroom available
/// (caller-configurable routing belongs to a future change). Returns
/// the object-storage key of the archived `.eml` so the threading layer
/// can reference it from the conversation transcript.
pub async fn persist(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    email: &InboundEmail,
) -> Result<String, InboundError> {
    let key = storage_key_for(email);
    storage
        .put(&key, &email.raw, "message/rfc822")
        .await
        .map_err(|e| InboundError::Storage(e.to_string()))?;

    // Route via the first registered mailroom. We'll grow a
    // per-recipient routing layer when the second mailroom appears.
    let mailrooms = store::mailrooms::list_all(application_store)
        .await
        .map_err(|e| InboundError::Database(e.to_string()))?;
    let mailroom_id = mailrooms
        .first()
        .map(|m| m.id)
        .ok_or(InboundError::NoMailroom)?;

    store::letters::record(
        application_store,
        &store::letters::NewLetter {
            mailroom_id,
            // Inbound mail lands unclassified — no matter is known at this
            // hop, so nothing here could name one without guessing (ENG-310).
            project_id: None,
            direction: store::letters::DIRECTION_INCOMING.to_string(),
            sender: email.from.clone(),
            recipient: email.to.clone(),
            summary: email.subject.clone(),
        },
    )
    .await
    .map_err(|e| InboundError::Database(e.to_string()))?;
    Ok(key)
}

/// Persist one summary-lane receipt, archive, and letter. Every derived key
/// is stable for the scoped raw-message digest, so retries can complete a
/// partial attempt without allocating another object or letter.
pub async fn persist_summary(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    config: &SummaryIntakeConfig,
    email: &InboundEmail,
) -> Result<store::email_receipts::EmailReceipt, InboundError> {
    let receiving_mailbox =
        summary_receiving_mailbox(config, email).ok_or(InboundError::InvalidEnvelope)?;
    persist_summary_receipt(
        application_store,
        storage,
        &config.deployment,
        receiving_mailbox,
        email,
        Some(config.firm_id),
        Some(&config.provider_account),
        sender_domain_authenticated(email),
    )
    .await
}

/// Persist a summary-lane receipt for a message whose receiving mailbox the
/// caller has already authenticated — an allowlisted SMTP envelope recipient,
/// or the firm's SMS number ([`crate::twilio_sms`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn persist_summary_receipt(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    deployment: &str,
    receiving_mailbox: String,
    email: &InboundEmail,
    firm_id: Option<Uuid>,
    provider_account: Option<&str>,
    sender_authenticated: bool,
) -> Result<store::email_receipts::EmailReceipt, InboundError> {
    let mailrooms = store::mailrooms::list_all(application_store)
        .await
        .map_err(|e| InboundError::Database(e.to_string()))?;
    let mailroom_id = mailrooms
        .first()
        .map(|mailroom| mailroom.id)
        .ok_or(InboundError::NoMailroom)?;
    let digest = workflows::scoped_email_digest(deployment, &receiving_mailbox, &email.raw);
    let archive_key = summary_archive_key(&digest);
    let letter_id = stable_uuid_from_digest(&digest);
    let ensured = store::email_receipts::ensure(
        application_store,
        &store::email_receipts::NewEmailReceipt {
            receiving_mailbox: &receiving_mailbox,
            deployment,
            firm_id,
            provider_account,
            sender_authenticated,
            raw_digest: &digest,
            source_message_id: email.message_id.as_deref(),
            archive_key: &archive_key,
            letter_id,
        },
    )
    .await
    .map_err(|e| InboundError::Database(e.to_string()))?;

    let archive_started = std::time::Instant::now();
    let receipt_id = ensured.receipt.id;
    telemetry::record_email_stage(
        &receipt_id.to_string(),
        telemetry::EmailStage::Received,
        telemetry::EmailOutcome::Succeeded,
        std::time::Duration::ZERO,
    );
    let result = async {
        storage
            .put(&archive_key, &email.raw, "message/rfc822")
            .await
            .map_err(|e| InboundError::Storage(e.to_string()))?;

        if store::letters::find_by_id(application_store, letter_id)
            .await
            .map_err(|e| InboundError::Database(e.to_string()))?
            .is_none()
        {
            let new_letter = store::letters::NewLetter {
                mailroom_id,
                project_id: None,
                direction: store::letters::DIRECTION_INCOMING.to_string(),
                sender: email.from.clone(),
                recipient: receiving_mailbox,
                summary: email.subject.clone(),
            };
            match store::letters::record_with_id(application_store, letter_id, &new_letter).await {
                Ok(_) => {}
                Err(error) => {
                    let recovered = store::letters::find_by_id(application_store, letter_id)
                        .await
                        .map_err(|e| InboundError::Database(e.to_string()))?;
                    if recovered.is_none() {
                        return Err(InboundError::Database(error.to_string()));
                    }
                }
            }
        }
        store::email_receipts::mark_archived(application_store, ensured.receipt.id)
            .await
            .map_err(|e| InboundError::Database(e.to_string()))?;
        let receipt = store::email_receipts::find(
            application_store,
            &ensured.receipt.receiving_mailbox,
            &ensured.receipt.deployment,
            &ensured.receipt.raw_digest,
        )
        .await
        .map_err(|e| InboundError::Database(e.to_string()))?
        .ok_or(InboundError::Database(
            "receipt disappeared after update".into(),
        ))?;
        Ok(receipt)
    }
    .await;
    telemetry::record_email_stage(
        &receipt_id.to_string(),
        telemetry::EmailStage::Archive,
        if result.is_ok() {
            telemetry::EmailOutcome::Succeeded
        } else {
            telemetry::EmailOutcome::Failed
        },
        archive_started.elapsed(),
    );
    result
}

fn summary_workflow_request(
    config: &SummaryIntakeConfig,
    receipt: &store::email_receipts::EmailReceipt,
) -> Result<workflows::EmailSummaryRequest, InboundError> {
    for (name, value) in [
        ("workflow_ingress", config.workflow_ingress.as_str()),
        ("project_id", config.project_id.as_str()),
        ("channel_id", config.channel_id.as_str()),
        ("provider_account", config.provider_account.as_str()),
    ] {
        if value.trim().is_empty() {
            return Err(InboundError::WorkflowConfig(name.to_string()));
        }
    }
    if config.firm_id.is_nil() {
        return Err(InboundError::WorkflowConfig("firm_id".to_string()));
    }
    let gemini = workflows::EmailSummaryRunConfig::new(
        workflows::SummaryProvider::Gemini,
        &config.gemini_model,
        &config.gemini_location,
        workflows::SUMMARY_PROMPT_VERSION,
        &receipt.raw_digest,
    )
    .map_err(|error| InboundError::WorkflowConfig(error.to_string()))?
    .with_limits(config.max_input_chars, config.max_output_tokens);
    Ok(workflows::EmailSummaryRequest {
        receipt_id: receipt.id,
        matter_project_id: config.matter_project_id,
        project_id: config.project_id.clone(),
        channel_id: config.channel_id.clone(),
        gemini,
    })
}

/// Start the summary for an archived receipt. Redelivery reuses the same run.
pub(crate) async fn start_summary_workflow(
    config: &SummaryIntakeConfig,
    receipt: &store::email_receipts::EmailReceipt,
) -> Result<(), InboundError> {
    let request = summary_workflow_request(config, receipt)?;
    let (ingress, token) = workflows::trigger::dbos_ingress_from_env()
        .map_err(|error| InboundError::WorkflowStart(error.to_string()))?;
    let started = std::time::Instant::now();
    let result = workflows::trigger::start_dbos_email_summary(
        &ingress,
        &token,
        &serde_json::json!({
            "workflow_id": workflows::trigger::email_summary_workflow_id(receipt.id),
            "request": request,
        }),
    )
    .await
    .map_err(|error| InboundError::WorkflowStart(error.to_string()));
    telemetry::record_email_stage(
        &receipt.id.to_string(),
        telemetry::EmailStage::Trigger,
        if result.is_ok() {
            telemetry::EmailOutcome::Succeeded
        } else {
            telemetry::EmailOutcome::Failed
        },
        started.elapsed(),
    );
    result
}

/// Webhook handler — verifies the path-embedded secret, parses the
/// multipart, persists, returns 200.
///
/// If `AppState::inbound_email_secret` is `Some`, the path token
/// must match exactly (constant-time). If `None` (dev/test default),
/// the token is accepted unconditionally — production runs gate this
/// via `enforce_deployment_invariants` so a missing env var crashes at
/// boot rather than letting the world POST mail at the pod.
pub async fn webhook(
    State(state): State<crate::AppState>,
    Path(provided): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, InboundError> {
    if let Some(configured) = state.inbound_email_secret.as_deref() {
        if !constant_time_eq(&provided, configured) {
            tracing::warn!("inbound webhook: secret mismatch");
            return Err(InboundError::Unauthorized);
        }
    }
    if let Some(config) = state.summary_intake.as_ref() {
        verify_summary_signature(config, &headers, &body, SystemTime::now())?;
    }
    let mut request = Request::new(Body::from(body));
    *request.headers_mut() = headers;
    let form = Multipart::from_request(request, &state)
        .await
        .map_err(|error| InboundError::Multipart(error.to_string()))?;
    let mut email = parse_multipart(form).await?;
    let summary_config = state.summary_intake.as_ref();
    let summary_eligible = if let Some(config) = summary_config {
        let envelope = email
            .envelope
            .as_ref()
            .ok_or(InboundError::MissingField("envelope"))?;
        config.matches_envelope(envelope)
    } else {
        false
    };
    if summary_eligible && email.raw.is_empty() {
        return Err(InboundError::MissingField("email"));
    }
    // Any scanner error returns 503 before storage, conversation,
    // notification, or document side effects.
    scan_attachments(state.attachment_scanner.as_ref(), &mut email).await?;
    if route_shared_mail(&state, &email).await? {
        return Ok(StatusCode::ACCEPTED);
    }
    // Surface SendGrid's DKIM verdict on every inbound message — domains and
    // counts only, never an address, a subject, or a body. This is the signal
    // the operator watches before flipping NAVIGATOR_DKIM_REQUIRE_DOMAIN on:
    // confirm real support mail arrives as `{@neonlaw.com : pass}` while the
    // command-channel gate is still trust-on-token, then enforce. The sending
    // domain is the half that verdict is about, so dropping the local part
    // costs the operator nothing and keeps a correspondent's identity out of
    // telemetry.
    tracing::info!(
        from_domain = %domain_of(&email.from),
        to_domain = %domain_of(&email.to),
        dkim = %email.dkim,
        attachments = email.attachments.len(),
        "inbound parse received"
    );
    if summary_eligible {
        if let Some(config) = summary_config {
            let receipt =
                persist_summary(&state.application_store, &state.storage, config, &email).await?;
            crate::email_acknowledgment::receive(
                &state.application_store,
                &state.storage,
                state.email.as_ref(),
                &email,
            )
            .await
            .map_err(InboundError::Database)?;
            start_summary_workflow(config, &receipt).await?;
        }
        return Ok(StatusCode::ACCEPTED);
    }
    let raw_key = persist(&state.application_store, &state.storage, &email).await?;

    // Mail addressed to the lawyer's own mailbox joins the Firm inbox as its
    // own channel (LAW-238). Best-effort like threading: the raw `.eml` is
    // already archived, and a non-2xx would make SendGrid redeliver.
    if let Err(error) =
        crate::lawyer_mailbox::ingest(&state.application_store, &state.storage, &email).await
    {
        tracing::error!(
            error = %error,
            "lawyer mailbox ingest failed (message archived; inbox not advanced)"
        );
    }

    // Thread the message into a support conversation when the feature is
    // configured (both NAVIGATOR_PARSE_HOST + NAVIGATOR_LAWYER_NOTIFY_EMAIL).
    // Best-effort: the raw `.eml` is already archived, so a threading
    // failure is logged rather than returned — a non-2xx would make
    // SendGrid retry and duplicate the conversation.
    if let Some(cfg) = crate::email_threads::ThreadConfig::from_env() {
        if let Err(e) = crate::email_threads::thread_inbound(
            &state.application_store,
            &state.storage,
            state.email.as_ref(),
            state.workflow_runtime.as_ref(),
            &cfg,
            &email,
            &raw_key,
        )
        .await
        {
            tracing::error!(error = %e, "inbound threading failed (message archived; conversation not advanced)");
        }
    }
    crate::email_acknowledgment::receive(
        &state.application_store,
        &state.storage,
        state.email.as_ref(),
        &email,
    )
    .await
    .map_err(InboundError::Database)?;
    Ok(StatusCode::OK)
}

async fn route_shared_mail(
    state: &crate::AppState,
    email: &InboundEmail,
) -> Result<bool, InboundError> {
    let Some(envelope) = &email.envelope else {
        return Ok(false);
    };
    let Some(mailbox) = store::inbox::mailboxes::shared_mailbox_for_envelope(&envelope.to)
        .await
        .map_err(|error| match error {
            store::inbox::InboxError::Denied => InboundError::InvalidEnvelope,
            _ => InboundError::Database(error.to_string()),
        })?
    else {
        return Ok(false);
    };
    if state
        .inbound_email_secret
        .as_deref()
        .is_none_or(str::is_empty)
    {
        return Err(InboundError::Unauthorized);
    }
    if email.raw.is_empty() {
        return Err(InboundError::MissingField("email"));
    }
    crate::inbox::ingest_shared_mailbox(&state.application_store, &state.storage, email, &mailbox)
        .await
        .map_err(InboundError::Database)?;
    Ok(true)
}

/// The inbox-process route the classification layer assigns to an inbound
/// message. Four routes cover the firm inbox's recurring mail: court
/// noticing, claims-agent noticing, chambers scheduling, and everything
/// else. `inbox process` plans against the verdict (see
/// `docs/glossary/inbox-process.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxRoute {
    /// A court-generated Notice of Electronic Filing.
    Nef,
    /// A bankruptcy claims-agent notice from a recognized noticing vendor.
    ClaimsAgent,
    /// Mail from a fixed-fee legal-plan provider, read for its Plan Case Number.
    PlanAssignment,
    /// Court mail that is not a noticing event, or any message carrying a
    /// video-conference link (a hearing).
    Chambers,
    /// Anything the classifier cannot name confidently.
    Other,
}

impl InboxRoute {
    /// The storage spelling, matching `store::inbox::route`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nef => "nef",
            Self::ClaimsAgent => "claims_agent",
            Self::PlanAssignment => "plan_assignment",
            Self::Chambers => "chambers",
            Self::Other => "other",
        }
    }

    /// The label the plan and the Slack notice show a lawyer.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Nef => "NEF",
            Self::ClaimsAgent => "Claims agent",
            Self::PlanAssignment => "Plan assignment",
            Self::Chambers => "Chambers",
            Self::Other => "Other",
        }
    }
}

/// A classification verdict: the route plus the exact marker it matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDecision {
    /// The assigned route.
    pub route: InboxRoute,
    /// Why the route was chosen. Names the matched marker and sender
    /// domain — metadata a lawyer reads on the plan, never body content.
    pub reason: String,
}

/// The court noticer's local part: CM/ECF sends notices from an address
/// ending in `_ECF_Reply` at a `uscourts.gov` domain.
const ECF_REPLY_SUFFIX: &str = "ecf_reply";
/// The court's own domain.
const COURT_DOMAIN: &str = "uscourts.gov";
/// The notice's own title — the subject of every generated NEF.
const NEF_SUBJECT_MARKER: &str = "notice of electronic filing";
/// A CM/ECF notice always says this much about itself in the body.
const NEF_BODY_MARKER: &str = "cm/ecf";
/// Sender domains of the recognized bankruptcy claims-agent noticing
/// vendors (Kroll, Epiq, Stretto, Omnia).
const CLAIMS_AGENT_DOMAINS: &[&str] = &["kroll.com", "epiq.com", "stretto.com", "omnimanager.com"];
/// Zoom meeting and government-meeting links: a hearing invitation.
const HEARING_LINK_MARKERS: &[&str] = &["zoom.us/j/", "zoomgov.com/j/"];

/// `domain` is `suffix` or a subdomain of it: `ecf.alsd.uscourts.gov`
/// matches `uscourts.gov`, `notuscourts.gov` does not.
fn domain_matches(domain: &str, suffix: &str) -> bool {
    domain == suffix || domain.ends_with(&format!(".{suffix}"))
}

/// The federal noticer must use a court domain and the ordinary district
/// or bankruptcy mailbox format. A district mailbox names its own host.
pub(crate) fn federal_notice_sender(local: &str, domain: &str) -> bool {
    domain_matches(domain, COURT_DOMAIN)
        && (local.ends_with(ECF_REPLY_SUFFIX)
            || local
                .strip_prefix("ecf-")
                .is_some_and(|district| domain.strip_suffix(".uscourts.gov") == Some(district)))
}

/// The RFC 5322 sender as `local@domain`, lowercased, display names
/// stripped. Returns `("", "")` for an unparseable header.
fn sender_parts(from: &str) -> (String, String) {
    let address = crate::inbox::extract_addr(from).to_ascii_lowercase();
    match address.rsplit_once('@') {
        Some((local, domain)) => (local.to_owned(), domain.to_owned()),
        None => (String::new(), String::new()),
    }
}

/// Classify an inbound message from its transport facts: sender, subject,
/// and body text. The pure core of the inbox-process routing layer —
/// transport adapters (the SendGrid webhook, the lawyer-mailbox ingest,
/// `mail parse`) all feed it, and `inbox process` plans against its
/// verdict. Detection is marker-based and conservative: an unmatched
/// message routes as [`InboxRoute::Other`] rather than guessing.
#[must_use]
pub fn classify_inbound_facts(from: &str, subject: &str, body: &str) -> RouteDecision {
    let (local, domain) = sender_parts(from);
    let subject = subject.to_lowercase();
    let body = body.to_lowercase();

    let nef_marker = subject.contains(NEF_SUBJECT_MARKER)
        || body.contains(NEF_BODY_MARKER)
        || body.lines().any(|line| line.trim() == NEF_SUBJECT_MARKER);
    if federal_notice_sender(&local, &domain) && nef_marker {
        return RouteDecision {
            route: InboxRoute::Nef,
            reason: format!(
                "sender `{local}@{domain}` is the court's CM/ECF noticing address and the \
                 message self-identifies as an electronic filing notice"
            ),
        };
    }

    if CLAIMS_AGENT_DOMAINS
        .iter()
        .any(|vendor| domain_matches(&domain, vendor))
    {
        return RouteDecision {
            route: InboxRoute::ClaimsAgent,
            reason: format!(
                "sender domain `{domain}` is a recognized claims-agent noticing vendor"
            ),
        };
    }

    if let Some(provider) = store::plan_assignment::provider_for_sender(from) {
        return RouteDecision {
            route: InboxRoute::PlanAssignment,
            reason: format!(
                "sender domain `{domain}` is the `{}` plan provider's noticing domain",
                provider.as_str()
            ),
        };
    }

    if domain_matches(&domain, COURT_DOMAIN) {
        return RouteDecision {
            route: InboxRoute::Chambers,
            reason: format!("sender domain `{domain}` is a court domain"),
        };
    }

    if let Some(marker) = HEARING_LINK_MARKERS
        .iter()
        .find(|marker| body.contains(*marker))
    {
        return RouteDecision {
            route: InboxRoute::Chambers,
            reason: format!("the body carries a video-conference link (`{marker}`)"),
        };
    }

    RouteDecision {
        route: InboxRoute::Other,
        reason: "no court, claims-agent, or hearing marker matched".to_owned(),
    }
}

/// Classify a parsed inbound message.
#[must_use]
pub fn classify_inbound(email: &InboundEmail) -> RouteDecision {
    classify_inbound_facts(&email.from, &email.subject, &email.text)
}

#[cfg(test)]
mod tests {
    use crate::attachment_scanner::{FakeAttachmentScanner, ScanError, ScanVerdict};
    use uuid::Uuid;

    use super::{
        attachments_from_raw, classify_inbound, classify_inbound_facts, constant_time_eq,
        envelope_addresses_from_raw, is_attachment_field, message_id_from_raw, scan_attachments,
        sender_domain_authenticated, storage_key_for, InboundAttachment, InboundEmail, InboxRoute,
    };

    #[test]
    fn envelope_addresses_gather_from_to_and_cc_without_duplicates() {
        let raw = b"From: Client <client@example.com>\r\n\
                    To: firm@neonlaw.com, Spouse <CLIENT@example.com>\r\n\
                    Cc: efiling-notice@courts.example.test, paralegal@example.com\r\n\
                    Subject: synthetic\r\n\
                    \r\n\
                    body";

        let addresses = envelope_addresses_from_raw(raw);

        assert_eq!(
            addresses,
            [
                "client@example.com",
                "firm@neonlaw.com",
                "efiling-notice@courts.example.test",
                "paralegal@example.com",
            ]
        );
        // Dedup is case-insensitive, so the To field's uppercase spelling
        // of client@example.com collapses into the From spelling; the
        // matcher's case-insensitive joins would collapse them anyway.
        assert_eq!(addresses.len(), 4);
    }

    #[test]
    fn unparseable_bytes_gather_no_addresses() {
        assert!(envelope_addresses_from_raw(b"not an email").is_empty());
    }

    #[test]
    fn summary_sender_authentication_requires_dkim_pass_aligned_to_from_domain() {
        let email = InboundEmail {
            from: "Attorney <sender@example.com>".into(),
            dkim: "{@example.com : pass, @other.example : fail}".into(),
            ..Default::default()
        };
        assert!(sender_domain_authenticated(&email));
        let mut spoofed = email.clone();
        spoofed.from = "sender@example.com".into();
        spoofed.dkim = "{@evil.example : pass}".into();
        assert!(!sender_domain_authenticated(&spoofed));
        spoofed.dkim = "{@example.com : fail}".into();
        assert!(!sender_domain_authenticated(&spoofed));
        spoofed.dkim.clear();
        assert!(!sender_domain_authenticated(&spoofed));
    }

    #[tokio::test]
    async fn parsed_mode_preserves_provider_headers_for_receipts() {
        use axum::extract::FromRequest;
        use std::fmt::Write as _;
        let mut body = String::new();
        for (name, value) in [
            ("from", "sender@example.com"),
            ("to", "support@neonlaw.com"),
            ("subject", "Question"),
            ("text", "Hello"),
            (
                "headers",
                "Message-ID: <parsed@example.com>\r\nAuto-Submitted: auto-replied",
            ),
        ] {
            write!(
                body,
                "--receipt\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .unwrap();
        }
        body.push_str("--receipt--\r\n");
        let request = axum::http::Request::builder()
            .header("content-type", "multipart/form-data; boundary=receipt")
            .body(axum::body::Body::from(body))
            .unwrap();
        let form = axum::extract::Multipart::from_request(request, &())
            .await
            .unwrap();
        let email = super::parse_multipart(form).await.unwrap();
        assert_eq!(email.message_id.as_deref(), Some("parsed@example.com"));
        assert!(email.headers.contains("Auto-Submitted: auto-replied"));
        assert!(email.raw.is_empty());
        assert_eq!(email.text, "Hello");
    }

    #[test]
    fn message_id_from_raw_extracts_unwrapped_id() {
        let raw = b"Message-ID: <abc123@mail.example.com>\r\nFrom: a@sender.example\r\n\
                    Subject: x\r\n\r\nbody";
        assert_eq!(
            message_id_from_raw(raw).as_deref(),
            Some("abc123@mail.example.com")
        );
        // No Message-ID header → None.
        assert!(message_id_from_raw(b"Subject: x\r\n\r\nbody").is_none());
    }

    #[test]
    fn thread_keys_order_the_reference_chain_nearest_first() {
        let raw = b"Message-ID: <c@x.example>\r\nIn-Reply-To: <b@x.example>\r\n\
                    References: <a@x.example> <b@x.example>\r\nX-GM-THRID: 179\r\n\
                    From: a@sender.example\r\nSubject: x\r\n\r\nbody";
        let keys = super::thread_keys_from_raw(raw);
        assert_eq!(keys.references, vec!["b@x.example", "a@x.example"]);
        assert_eq!(keys.provider_thread_ref.as_deref(), Some("gmail:179"));
        assert_eq!(
            super::thread_keys_from_raw(b"Message-ID: <c@x.example>\r\nSubject: x\r\n\r\nbody"),
            super::ThreadKeys::default()
        );
    }

    #[test]
    fn raw_mime_fallback_preserves_decoded_attachment_metadata() {
        let raw = b"From: pisces@example.com\r\nTo: support@example.com\r\nSubject: Intake\r\n\
Content-Type: multipart/mixed; boundary=nav\r\n\r\n--nav\r\nContent-Type: text/plain\r\n\r\nhello\r\n\
--nav\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; \
filename*=UTF-8''signed%20intake.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjc=\r\n\
--nav--\r\n";
        let attachments = attachments_from_raw(raw);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].filename, "signed intake.pdf");
        assert_eq!(attachments[0].content_type, "application/pdf");
        assert_eq!(attachments[0].bytes, b"%PDF-1.7");
    }

    #[tokio::test]
    async fn raw_email_and_sendgrid_preserve_all_mime_attachments() {
        use axum::extract::FromRequest;
        use store::inbox_import::ImportSource;

        let raw = concat!(
            "From: Sender <sender@example.test>\r\n",
            "To: intake@example.test\r\n",
            "Subject: Notice\r\nDate: Tue, 15 Dec 2026 15:00:00 +0000\r\n",
            "Message-ID: <notice@example.test>\r\n",
            "Content-Type: multipart/mixed; boundary=sample\r\n\r\n",
            "--sample\r\nContent-Type: text/plain\r\n\r\nNotice text\r\n",
            "--sample\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=notice.pdf\r\n\r\nfirst\r\n",
            "--sample\r\nContent-Type: application/octet-stream\r\n",
            "Content-Disposition: attachment\r\n\r\nsecond\r\n--sample--\r\n",
        );
        let body = format!(
            "--fixture\r\nContent-Disposition: form-data; name=\"email\"\r\n\r\n{raw}\r\n--fixture--\r\n"
        );
        let request = axum::http::Request::builder()
            .header("content-type", "multipart/form-data; boundary=fixture")
            .body(axum::body::Body::from(body))
            .unwrap();
        let form = axum::extract::Multipart::from_request(request, &())
            .await
            .unwrap();
        let webhook = super::parse_multipart(form).await.unwrap();
        let raw_email = super::parse_raw_eml(raw.as_bytes()).unwrap();
        let imported = store::inbox_import::EmailAdapter
            .parse("intake@example.test", raw.as_bytes())
            .unwrap();
        assert_eq!(webhook.raw, raw.as_bytes());
        assert_eq!(webhook.message_id, raw_email.message_id);
        assert_eq!(webhook.text, raw_email.text);
        assert_eq!(webhook.attachments, raw_email.attachments);
        assert_eq!(webhook.attachments.len(), 2);
        for (webhook, import) in webhook.attachments.iter().zip(&imported[0].attachments) {
            assert_eq!(webhook.filename, import.filename);
            assert_eq!(webhook.content_type, import.content_type);
            assert_eq!(webhook.bytes, import.bytes);
        }
        assert_eq!(webhook.attachments[1].filename, "attachment");
    }

    #[test]
    fn raw_mode_can_supply_envelope_fields_without_outer_duplicates() {
        let raw = b"From: Pisces <pisces@example.com>\r\nTo: support@example.com\r\n\
Subject: Intake\r\nContent-Type: multipart/mixed; boundary=nav\r\n\r\n--nav\r\n\
Content-Type: text/plain\r\n\r\nhello\r\n--nav--\r\n";
        let parsed = mail_parser::MessageParser::default().parse(raw).unwrap();
        assert_eq!(
            parsed
                .from()
                .and_then(|a| a.first())
                .and_then(|a| a.address()),
            Some("pisces@example.com")
        );
        assert_eq!(parsed.subject(), Some("Intake"));
    }

    #[tokio::test]
    async fn found_attachment_is_reduced_to_safe_quarantine_metadata() {
        let scanner = FakeAttachmentScanner::new(Ok(ScanVerdict::Found {
            signature: "Eicar-Signature".into(),
        }));
        let mut email = InboundEmail {
            envelope: None,
            attachments: vec![InboundAttachment {
                filename: "eicar.txt".into(),
                content_type: "text/plain".into(),
                bytes: b"harmless test fixture".to_vec(),
            }],
            ..Default::default()
        };
        scan_attachments(&scanner, &mut email).await.unwrap();
        assert_eq!(scanner.calls(), 1);
        assert!(email.attachments.is_empty());
        assert_eq!(email.quarantined_attachments.len(), 1);
        assert_eq!(email.quarantined_attachments[0].filename, "eicar.txt");
    }

    #[tokio::test]
    async fn scanner_error_fails_closed_without_retaining_bytes() {
        let scanner = FakeAttachmentScanner::new(Err(ScanError::Timeout));
        let mut email = InboundEmail {
            envelope: None,
            attachments: vec![InboundAttachment {
                filename: "document.pdf".into(),
                content_type: "application/pdf".into(),
                bytes: b"document".to_vec(),
            }],
            ..Default::default()
        };
        let error = scan_attachments(&scanner, &mut email).await.unwrap_err();
        assert!(matches!(
            error,
            super::InboundError::Scanner(ScanError::Timeout)
        ));
        assert_eq!(scanner.calls(), 1);
        assert!(email.attachments.is_empty());
        assert!(email.quarantined_attachments.is_empty());
    }

    #[test]
    fn is_attachment_field_matches_only_numbered_parts() {
        assert!(is_attachment_field("attachment1"));
        assert!(is_attachment_field("attachment12"));
        // the count field and the JSON metadata field are not parts
        assert!(!is_attachment_field("attachments"));
        assert!(!is_attachment_field("attachment-info"));
        // unrelated fields
        assert!(!is_attachment_field("attachment"));
        assert!(!is_attachment_field("from"));
        assert!(!is_attachment_field("attachmentx"));
    }

    #[test]
    fn constant_time_eq_matches_identical_strings() {
        assert!(constant_time_eq("hello", "hello"));
    }

    #[test]
    fn constant_time_eq_rejects_different_strings() {
        assert!(!constant_time_eq("hello", "world"));
    }

    #[test]
    fn constant_time_eq_rejects_different_lengths() {
        assert!(!constant_time_eq("hello", "hellox"));
        assert!(!constant_time_eq("", "x"));
    }

    #[test]
    fn constant_time_eq_handles_empty_strings() {
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn storage_key_carries_inbound_prefix_and_sender_slug() {
        let email = InboundEmail {
            from: "Aries <aries@example.com>".into(),
            to: "support@example.com".into(),
            envelope: None,
            subject: "Hello".into(),
            text: String::new(),
            raw: vec![],
            headers: String::new(),
            dkim: String::new(),
            attachments: vec![],
            quarantined_attachments: vec![],
            message_id: None,
        };
        let key = storage_key_for(&email);
        assert!(key.starts_with("inbound/"));
        assert!(std::path::Path::new(&key)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("eml")));
        // Punctuation, spaces, brackets all become `_`.
        assert!(key.contains("aries__aries_example_com_"));
    }

    #[test]
    fn storage_key_truncates_long_sender_slugs() {
        let email = InboundEmail {
            from: "a".repeat(200),
            envelope: None,
            ..Default::default()
        };
        let key = storage_key_for(&email);
        // 40 chars of slug + ".eml" + prefix + millisecond stamp.
        // Asserting the slug is capped — full-length sender doesn't
        // run away into a multi-kilobyte path.
        let slug = key
            .rsplit_once('-')
            .map_or("", |(_, tail)| tail.trim_end_matches(".eml"));
        assert!(slug.len() <= 40, "slug too long: {} chars", slug.len());
    }

    fn summary_config(recipients: &[&str], deployment: &str) -> super::SummaryIntakeConfig {
        super::SummaryIntakeConfig {
            envelope_recipients: recipients.iter().map(|r| (*r).to_string()).collect(),
            inbound_public_key: String::new(),
            deployment: deployment.to_string(),
            workflow_ingress: String::new(),
            project_id: String::new(),
            channel_id: String::new(),
            firm_id: Uuid::nil(),
            matter_project_id: Some(Uuid::nil()),
            provider_account: "sendgrid-example".into(),
            gemini_model: String::new(),
            gemini_location: String::new(),
            max_input_chars: 0,
            max_output_tokens: 0,
        }
    }

    fn summary_email(envelope_to: &[&str], raw: &[u8]) -> InboundEmail {
        InboundEmail {
            envelope: Some(super::SmtpEnvelope {
                to: envelope_to.iter().map(|r| (*r).to_string()).collect(),
                from: None,
            }),
            raw: raw.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn intake_digest_is_the_shared_scoped_digest_of_the_stored_mailbox() {
        let raw = b"From: a@example.com\r\n\r\nbody";
        let config = summary_config(&["Intake@Parse.Example.com"], "staging");
        let email = summary_email(&[" intake@parse.example.com "], raw);
        let mailbox = super::summary_receiving_mailbox(&config, &email).expect("allowlisted");
        assert_eq!(mailbox, "intake@parse.example.com");
        assert_eq!(
            super::summary_raw_digest(&config, &email),
            workflows::scoped_email_digest("staging", &mailbox, raw)
        );
        assert_ne!(
            super::summary_raw_digest(&config, &email),
            super::summary_raw_digest(
                &summary_config(&["intake@parse.example.com"], "production"),
                &email
            )
        );
    }

    #[test]
    fn digest_and_stored_mailbox_agree_when_several_recipients_are_allowlisted() {
        // Allowlist order differs from envelope order. The digest must be
        // scoped to the same mailbox the receipt stores, or the worker's
        // recomputation from the receipt cannot match.
        let raw = b"From: a@example.com\r\n\r\nbody";
        let config = summary_config(
            &["first@parse.example.com", "second@parse.example.com"],
            "staging",
        );
        let email = summary_email(
            &["second@parse.example.com", "first@parse.example.com"],
            raw,
        );
        let mailbox = super::summary_receiving_mailbox(&config, &email).expect("allowlisted");
        assert_eq!(
            super::summary_raw_digest(&config, &email),
            workflows::scoped_email_digest("staging", &mailbox, raw)
        );
    }

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn unset_summary_envelope_env_is_an_empty_allowlist() {
        assert_eq!(
            super::summary_envelope_recipients_from_lookup(lookup(&[])).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn blank_summary_envelope_env_fails_closed() {
        assert_eq!(
            super::summary_envelope_recipients_from_lookup(lookup(&[(
                super::NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS,
                "  ,  "
            )])),
            Err(super::SummaryEnvelopeError::Empty)
        );
        assert_eq!(
            super::summary_envelope_recipients_from_lookup(lookup(&[(
                super::NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS,
                ""
            )])),
            Err(super::SummaryEnvelopeError::Empty)
        );
    }

    #[test]
    fn summary_envelope_env_splits_trims_and_dedupes() {
        let recipients = super::summary_envelope_recipients_from_lookup(lookup(&[(
            super::NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS,
            " Intake@Parse.example.com ,staging-intake@parse.example.com, intake@parse.example.com ",
        )]))
        .unwrap();
        assert_eq!(
            recipients,
            vec![
                "intake@parse.example.com".to_string(),
                "staging-intake@parse.example.com".to_string()
            ]
        );
        let config = super::SummaryIntakeConfig {
            envelope_recipients: recipients,
            inbound_public_key: "unused".into(),
            deployment: "example".into(),
            workflow_ingress: "http://dbos-ingress.test".into(),
            project_id: "synthetic-project".into(),
            channel_id: "C-SYNTHETIC".into(),
            firm_id: Uuid::nil(),
            matter_project_id: Some(Uuid::nil()),
            provider_account: "sendgrid-example".into(),
            gemini_model: "gemini-test".into(),
            gemini_location: "global".into(),
            max_input_chars: workflows::DEFAULT_MAX_INPUT_CHARS,
            max_output_tokens: workflows::DEFAULT_MAX_OUTPUT_TOKENS,
        };
        assert!(config.matches_envelope(&super::SmtpEnvelope {
            to: vec!["INTAKE@PARSE.EXAMPLE.COM".into()],
            from: None,
        }));
        assert!(!config.matches_envelope(&super::SmtpEnvelope {
            to: vec!["other@example.com".into()],
            from: None,
        }));
    }

    #[test]
    fn nef_route_matches_the_court_noticing_address() {
        let decision = classify_inbound_facts(
            "United States Bankruptcy Court, N.D. Cal. <ECF_Reply@uscourts.gov>",
            "Notice of Electronic Filing",
            "This is an automatic email message from the CM/ECF system.",
        );
        assert_eq!(decision.route, InboxRoute::Nef);
        assert!(decision.reason.contains("CM/ECF noticing address"));
    }

    #[test]
    fn nef_route_also_matches_on_a_body_marker_when_the_subject_differs() {
        let decision = classify_inbound_facts(
            "<ECF_Reply@alsd.uscourts.gov>",
            "Automated message: new case 6:26-bk-12345",
            "This is an automatic email message from the CM/ECF system. Case 6:26-bk-12345.",
        );
        assert_eq!(decision.route, InboxRoute::Nef);
    }

    #[test]
    fn court_mail_without_a_noticing_marker_routes_as_chambers() {
        let decision = classify_inbound_facts(
            "Hon. Judge <chambers@alsd.uscourts.gov>",
            "Status hearing rescheduled",
            "The hearing moves to Friday.",
        );
        assert_eq!(decision.route, InboxRoute::Chambers);
    }

    #[test]
    fn claims_agent_route_matches_recognized_vendor_domains() {
        let decision = classify_inbound_facts(
            "Kroll Restructuring Administration <no-reply@claims.kroll.com>",
            "Notice of Bankruptcy Case",
            "Case number and claims deadline information.",
        );
        assert_eq!(decision.route, InboxRoute::ClaimsAgent);
        assert!(decision.reason.contains("claims-agent noticing vendor"));
    }

    #[test]
    fn lookalike_vendors_do_not_route_as_claims_agents() {
        let decision = classify_inbound_facts(
            "<no-reply@notkroll.com>",
            "Notice of Bankruptcy Case",
            "Case number and claims deadline information.",
        );
        assert_eq!(decision.route, InboxRoute::Other);
    }

    #[test]
    fn court_domain_subdomains_route_as_chambers_but_lookalikes_do_not() {
        let subdomain =
            classify_inbound_facts("<clerk@ecf.alsd.uscourts.gov>", "Docket update", "");
        assert_eq!(subdomain.route, InboxRoute::Chambers);
        let lookalike = classify_inbound_facts("<clerk@notuscourts.gov>", "Docket update", "");
        assert_eq!(lookalike.route, InboxRoute::Other);
    }

    #[test]
    fn a_video_conference_link_routes_the_body_as_chambers() {
        let decision = classify_inbound_facts(
            "Opposing Counsel <counsel@example.com>",
            "Proposed hearing time",
            "Let's meet: https://zoom.us/j/1234567890",
        );
        assert_eq!(decision.route, InboxRoute::Chambers);
        assert!(decision.reason.contains("video-conference"));
    }

    #[test]
    fn ordinary_client_mail_routes_as_other() {
        let decision = classify_inbound_facts(
            "Client <client@example.com>",
            "Question about my case",
            "When will the hearing be?",
        );
        assert_eq!(decision.route, InboxRoute::Other);
    }

    #[test]
    fn unparseable_sender_routes_as_other() {
        let decision = classify_inbound_facts("", "Anything", "body");
        assert_eq!(decision.route, InboxRoute::Other);
    }

    #[test]
    fn storage_spellings_match_the_store_route_vocabulary() {
        assert_eq!(InboxRoute::Nef.as_str(), store::inbox::route::NEF);
        assert_eq!(
            InboxRoute::ClaimsAgent.as_str(),
            store::inbox::route::CLAIMS_AGENT
        );
        assert_eq!(InboxRoute::Chambers.as_str(), store::inbox::route::CHAMBERS);
        assert_eq!(InboxRoute::Other.as_str(), store::inbox::route::OTHER);
    }

    #[test]
    fn the_webhook_adapter_feeds_the_same_pure_core() {
        let email = InboundEmail {
            from: "<ECF_Reply@uscourts.gov>".into(),
            subject: "Notice of Electronic Filing".into(),
            text: "This is an automatic email message from the CM/ECF system.".into(),
            ..Default::default()
        };
        let adapted = classify_inbound(&email);
        let facts = classify_inbound_facts(&email.from, &email.subject, &email.text);
        assert_eq!(adapted, facts);
        assert_eq!(adapted.route, InboxRoute::Nef);
    }
}
