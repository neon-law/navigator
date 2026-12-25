//! `navigator project efiling` — record what an e-filing service provider
//! (EFSP) reported about a submission, and file the court-stamped copy it
//! returned.
//!
//! - `record <email.eml>` reads an EFSP status email, takes the transaction id
//!   from it, and records the status. A conformed PDF attached to an
//!   acceptance email is filed as `--kind filing` and linked to the
//!   transaction. A notice that names only an eFileNV envelope reports one of
//!   its lead filings, named by the email's Filing ID or `--lead`; with no lead
//!   it can only record the envelope itself.
//! - `pair <pdf> --transaction <id>` files a stamped copy the attorney
//!   downloaded by hand and links it to the same transaction, instead of
//!   leaving it an unrelated upload.
//! - `list` prints the transactions recorded on the Project.
//! - `files <pdf>…` prints each staged PDF's name, page count, SHA-256, and
//!   byte size, for the read-back after a lawyer uploads to a portal's file
//!   list.
//!
//! A notification-only email — one that names the transaction but not its
//! status — records `unknown`, never `accepted`. A Journal Technologies portal
//! sends only that kind ("Filing Confirmation", "Filing Notification"), so
//! `record --portal-status accepted|rejected` records what the lawyer read in
//! the portal's own filing list instead: `--accepted-on` for an acceptance,
//! `--reason` with the clerk's words for a rejection, and `--portal-served` /
//! `--portal-not-served` for each party the portal did or did not serve.
//!
//! An accepted court copy can link to a verified Docket Entry. A rejection
//! reports other waiting or accepted transactions from the same case on stderr.
//! Writes go through the portal API and print the row the store read back.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use mail_parser::MessageParser;
use model::efiling_transactions::{
    PartyService, STATUS_ACCEPTED, STATUS_REJECTED, STATUS_SUBMITTED, STATUS_UNKNOWN,
};
use serde_json::{json, Value};
use uuid::Uuid;

mod prepare;
pub use prepare::{prepare, Preparation};

use crate::{
    projects::{manifest, surfaces},
    remote,
};

/// What an EFSP status email says about one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EfspEmail {
    /// The EFSP's own transaction id. Never an eFileNV payment transaction.
    pub transaction_id: Option<String>,
    /// The provider envelope the notice names.
    pub envelope: Option<String>,
    /// The provider's id for the lead filing inside the envelope.
    pub lead: Option<String>,
    /// `submitted`, `accepted`, `rejected`, or `unknown`.
    pub status: &'static str,
    /// The notice reports the filing served.
    pub served: bool,
    /// The court-local filed time, as printed, on an accepted notice.
    pub filed_at: Option<String>,
    pub efsp: Option<String>,
    pub court: Option<String>,
    pub case_number: Option<String>,
    pub filed_on: Option<String>,
    pub accepted_on: Option<String>,
    pub note: Option<String>,
    /// The first PDF attachment: the conformed copy on an acceptance email.
    pub attachment: Option<Attachment>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    pub filename: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attachment")
            .field("filename", &self.filename)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Parse an EFSP status email.
///
/// # Errors
/// The bytes are not a MIME message, or the message names no transaction id.
pub fn parse_email(raw: &[u8]) -> Result<EfspEmail> {
    let message = MessageParser::default()
        .parse(raw)
        .ok_or_else(|| anyhow!("not a MIME email message"))?;
    let mut text = String::new();
    if let Some(subject) = message.subject() {
        text.push_str(subject);
        text.push('\n');
    }
    if let Some(body) = message.body_text(0) {
        text.push_str(&body);
    }
    let envelope = envelope_number(&text);
    // An eFileNV notice's "Transaction Id" is the card payment, not a filing.
    let transaction_id =
        transaction_id(&text).filter(|_| envelope.is_none() || !from_efilenv(&message, &text));
    if transaction_id.is_none() && envelope.is_none() {
        return Err(anyhow!(
            "the email names no e-filing envelope or transaction id"
        ));
    }
    let fields = labelled_fields(&text);
    let field = |names: &[&str]| {
        fields
            .iter()
            .find(|(label, _)| names.contains(&label.as_str()))
            .map(|(_, value)| value.clone())
    };
    let status = field(&["status", "filing status", "transaction status"])
        .and_then(|value| status_word(&value))
        .or_else(|| {
            message
                .subject()
                .and_then(status_subject)
                .map(|(status, _)| status)
        })
        .or_else(|| status_phrase(&text))
        .unwrap_or(model::efiling_transactions::STATUS_UNKNOWN);
    let served = message
        .subject()
        .and_then(status_subject)
        .is_some_and(|(_, served)| served);
    let decided = status == model::efiling_transactions::STATUS_ACCEPTED;
    let filed_at = decided
        .then(|| field(&["date filed", "filed date", "filing date", "filed on"]))
        .flatten();
    let filed_on = filed_at.as_deref().and_then(parse_date);
    let accepted_on = decided
        .then(|| {
            field(&["date accepted", "accepted date", "accepted on"])
                .and_then(|value| parse_date(&value))
                .or_else(|| {
                    message.date().and_then(|date| {
                        NaiveDate::from_ymd_opt(
                            i32::from(date.year),
                            u32::from(date.month),
                            u32::from(date.day),
                        )
                        .map(|date| date.format("%Y-%m-%d").to_string())
                    })
                })
        })
        .flatten();
    let note = (status == model::efiling_transactions::STATUS_REJECTED)
        .then(|| {
            field(&[
                "rejection reason",
                "reason for rejection",
                "reason",
                "rejection comments",
            ])
        })
        .flatten();
    let efsp = sender(&message);
    let attachment = pdf_attachment(&message);
    Ok(EfspEmail {
        transaction_id,
        envelope,
        lead: field(&["filing id", "lead filing id", "filing #"]),
        status,
        served,
        filed_at,
        efsp,
        court: field(&["court", "court name", "court location"]),
        case_number: field(&["case number", "case no.", "case no", "case #"]),
        filed_on,
        accepted_on,
        note,
        attachment,
    })
}

/// The sender's display name, else its domain: the EFSP that wrote.
fn sender(message: &mail_parser::Message<'_>) -> Option<String> {
    message
        .from()
        .and_then(|from| from.first())
        .and_then(|from| {
            from.name()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    from.address()
                        .and_then(|address| address.rsplit_once('@'))
                        .map(|(_, domain)| domain.to_string())
                })
        })
}

/// The first PDF attachment: the conformed copy on an acceptance email.
fn pdf_attachment(message: &mail_parser::Message<'_>) -> Option<Attachment> {
    message.attachments().find_map(|part| {
        let filename = part
            .attachment_name()
            .unwrap_or("conformed.pdf")
            .to_string();
        let is_pdf = part
            .content_type()
            .is_some_and(|ct| ct.ctype() == "application" && ct.subtype() == Some("pdf"))
            || filename.to_ascii_lowercase().ends_with(".pdf");
        is_pdf.then(|| Attachment {
            filename,
            bytes: part.decoded().into_owned(),
        })
    })
}

impl EfspEmail {
    /// The row this notice reports, and the envelope it rode in: the EFSP's
    /// transaction id, else the envelope's lead (`lead` wins over the email's
    /// Filing ID), else the envelope itself for an envelope-level notice.
    ///
    /// # Errors
    /// The notice names only an envelope but reports a lead's outcome, service
    /// or stamped copy, so recording it on the envelope would misstate a lead.
    pub fn key(&self, lead: Option<&str>) -> Result<(String, Option<String>)> {
        if let Some(id) = &self.transaction_id {
            return Ok((id.clone(), None));
        }
        let envelope = self
            .envelope
            .clone()
            .ok_or_else(|| anyhow!("the email names no e-filing envelope or transaction id"))?;
        if let Some(lead) = lead.or(self.lead.as_deref()) {
            let key = model::efiling_transactions::lead_transaction_id(&envelope, lead)
                .map_err(|error| anyhow!(error))?;
            return Ok((key, Some(envelope)));
        }
        let lead_fact = self.served
            || self.attachment.is_some()
            || matches!(
                self.status,
                model::efiling_transactions::STATUS_ACCEPTED
                    | model::efiling_transactions::STATUS_REJECTED
            );
        if lead_fact {
            return Err(anyhow!(
                "the email names envelope {envelope} but not which lead filing it reports; pass --lead <filing id>"
            ));
        }
        Ok((envelope.clone(), Some(envelope)))
    }
}

/// Whether a notice comes from Odyssey eFileNV.
pub(super) fn from_efilenv(message: &mail_parser::Message<'_>, text: &str) -> bool {
    text.to_ascii_lowercase().contains("efilenv")
        || message
            .from()
            .and_then(|from| from.first())
            .and_then(|from| from.address())
            .and_then(|address| address.rsplit_once('@'))
            .is_some_and(|(_, domain)| {
                let domain = domain.to_ascii_lowercase();
                ["tylerhost.net", "tylertech.cloud"]
                    .iter()
                    .any(|known| domain == *known || domain.ends_with(&format!(".{known}")))
            })
}

/// Fallback for provider notices that name an envelope without a transaction id.
fn envelope_number(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    [
        "envelope number",
        "envelope no.",
        "envelope no",
        "envelope #",
    ]
    .iter()
    .find_map(|label| {
        lower.match_indices(label).find_map(|(start, _)| {
            if start > 0 && lower.as_bytes()[start - 1].is_ascii_alphanumeric() {
                return None;
            }
            let rest = text[start + label.len()..].trim_start();
            let value = if label.ends_with('#') {
                rest.trim_start_matches(':').trim_start()
            } else {
                rest.strip_prefix([':', '#'])?.trim_start()
            };
            let end = value
                .find(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '_'))
                .unwrap_or(value.len());
            let id = value[..end].trim_end_matches(['-', '_']);
            id.bytes()
                .any(|byte| byte.is_ascii_digit())
                .then(|| id.to_owned())
        })
    })
}

/// The token after the first `transaction [id|number|no.|#] :` in `text`.
fn transaction_id(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find("transaction") {
        let start = from + found + "transaction".len();
        from = start;
        let mut rest = text[start..].trim_start();
        for qualifier in ["id", "number", "no.", "no", "#"] {
            if rest
                .get(..qualifier.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(qualifier))
            {
                rest = rest[qualifier.len()..].trim_start();
                break;
            }
        }
        let Some(rest) = rest.strip_prefix([':', '#']) else {
            continue;
        };
        let token: String = rest
            .trim_start()
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .collect();
        let token = token.trim_end_matches(['-', '_']);
        if token.chars().any(|ch| ch.is_ascii_digit()) {
            return Some(token.to_string());
        }
    }
    None
}

/// Every `Label: value` line, label lowercased and trimmed.
pub(super) fn labelled_fields(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (label, value) = line.split_once(':')?;
            let label = label.trim().trim_start_matches(['*', '-']).trim();
            let value = value.trim();
            (!label.is_empty() && label.len() <= 40 && !value.is_empty())
                .then(|| (label.to_ascii_lowercase(), value.to_string()))
        })
        .collect()
}

fn status_word(value: &str) -> Option<&'static str> {
    let value = value.trim().to_ascii_lowercase();
    let first = value
        .split(|ch: char| !ch.is_ascii_alphabetic())
        .find(|word| !word.is_empty())?;
    match first {
        "accepted" | "filed" => Some(model::efiling_transactions::STATUS_ACCEPTED),
        "rejected" | "returned" => Some(model::efiling_transactions::STATUS_REJECTED),
        "submitted" | "pending" | "received" | "processing" => {
            Some(model::efiling_transactions::STATUS_SUBMITTED)
        }
        _ => None,
    }
}

/// The status a subject line reports, and whether it reports service.
fn status_subject(subject: &str) -> Option<(&'static str, bool)> {
    use model::efiling_transactions::{STATUS_ACCEPTED, STATUS_REJECTED, STATUS_SUBMITTED};
    let subject = subject.trim().to_ascii_lowercase();
    [
        ("filing accepted", STATUS_ACCEPTED, false),
        ("filing rejected", STATUS_REJECTED, false),
        ("filing returned", STATUS_REJECTED, false),
        ("filing submitted", STATUS_SUBMITTED, false),
        ("notification of service", STATUS_SUBMITTED, true),
    ]
    .into_iter()
    .find_map(|(label, status, served)| {
        subject
            .strip_prefix(label)
            .filter(|rest| {
                rest.is_empty() || rest.starts_with(|ch: char| !ch.is_ascii_alphanumeric())
            })
            .map(|_| (status, served))
    })
}

fn status_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("has been accepted") {
        Some(model::efiling_transactions::STATUS_ACCEPTED)
    } else if lower.contains("has been rejected") {
        Some(model::efiling_transactions::STATUS_REJECTED)
    } else {
        None
    }
}

/// `YYYY-MM-DD` from the first date-shaped token in `value`.
fn parse_date(value: &str) -> Option<String> {
    value.split_whitespace().find_map(|token| {
        let token = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        NaiveDate::parse_from_str(token, "%Y-%m-%d")
            .or_else(|_| NaiveDate::parse_from_str(token, "%m/%d/%Y"))
            .ok()
            .map(|date| date.format("%Y-%m-%d").to_string())
    })
}

/// The slug a transaction's conformed copy is filed under, and its filename.
#[must_use]
pub fn conformed_slug(transaction_id: &str) -> (String, String) {
    let safe: String = transaction_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let filename = format!("{safe}.pdf");
    (format!("efilings/{filename}"), filename)
}

/// Overrides the caller names on the command line. Each wins over the email.
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub submitted: Option<Uuid>,
    pub efsp: Option<String>,
    pub court: Option<String>,
    pub case_number: Option<String>,
    pub filed_on: Option<String>,
    pub judge_signed: bool,
    pub fee_receipt: Option<Uuid>,
    /// The provider envelope a lead filing rode in.
    pub envelope: Option<String>,
    /// The provider's id for the lead filing inside its envelope.
    pub lead: Option<String>,
    /// The decision the lawyer read in the provider's portal: `accepted` or
    /// `rejected`. Wins over an email that reports no decision.
    pub portal_status: Option<&'static str>,
    /// The transaction identifier displayed beside the portal decision.
    pub portal_transaction: Option<String>,
    /// The clerk's rejection reason, word for word, as the portal shows it.
    pub reason: Option<String>,
    /// The date the portal shows the clerk accepted the filing.
    pub accepted_on: Option<String>,
    /// Per party, whether the portal shows it electronically served.
    pub party_service: Vec<PartyService>,
    pub complete_deadline: Option<Uuid>,
    pub confirm_deadline: bool,
}

/// The decision a report records and the note that goes with it: the portal's
/// decision when the lawyer read one, else the email's. A portal decision that
/// contradicts the email's own decision is refused, as are a reason on
/// anything but a rejection, an acceptance date on anything but an acceptance,
/// a portal rejection without the clerk's reason, and a portal acceptance
/// without its date.
fn decision(
    parsed: &EfspEmail,
    overrides: &Overrides,
) -> Result<(&'static str, Option<String>, Option<String>)> {
    let status = match overrides.portal_status {
        Some(portal)
            if matches!(parsed.status, STATUS_ACCEPTED | STATUS_REJECTED)
                && parsed.status != portal =>
        {
            return Err(anyhow!(
                "the email reports {} but --portal-status says {portal}",
                parsed.status
            ))
        }
        Some(portal) => portal,
        None => parsed.status,
    };
    let reason = overrides
        .reason
        .clone()
        .filter(|reason| !reason.trim().is_empty());
    if reason.is_some() && status != STATUS_REJECTED {
        return Err(anyhow!(
            "--reason is the clerk's reason for a rejection; this transaction is {status}"
        ));
    }
    if overrides.accepted_on.is_some() && status != STATUS_ACCEPTED {
        return Err(anyhow!(
            "--accepted-on records an acceptance; this transaction is {status}"
        ));
    }
    let note = reason.or_else(|| parsed.note.clone());
    if overrides.portal_status == Some(STATUS_REJECTED) && note.is_none() {
        return Err(anyhow!(
            "pass --reason with the clerk's rejection reason, word for word"
        ));
    }
    let accepted_on = overrides
        .accepted_on
        .clone()
        .or_else(|| parsed.accepted_on.clone());
    if overrides.portal_status == Some(STATUS_ACCEPTED) && accepted_on.is_none() {
        return Err(anyhow!(
            "pass --accepted-on YYYY-MM-DD, the date the portal shows the clerk accepted it"
        ));
    }
    Ok((status, note, accepted_on))
}

/// One line per other transaction in the rejected transaction's case that is
/// still waiting or already accepted: each may depend on the rejected paper,
/// as a proof of service depends on the paper it proves. An envelope's own
/// row holds only its receipt and fee, so it is never named.
fn companion_flags(rows: &Value, rejected: &str, case_number: &str) -> Vec<String> {
    let case_number = case_number.trim();
    if case_number.is_empty() {
        return Vec::new();
    }
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            let id = row["transaction_id"].as_str().unwrap_or_default();
            id != rejected
                && row["envelope"].as_str() != Some(id)
                && row["case_number"].as_str().map(str::trim) == Some(case_number)
                && matches!(
                    row["status"].as_str(),
                    Some(STATUS_SUBMITTED | STATUS_UNKNOWN | STATUS_ACCEPTED)
                )
        })
        .map(|row| {
            let status = row["status"].as_str().unwrap_or_default();
            let waiting = if status == STATUS_ACCEPTED {
                "already accepted"
            } else {
                "still waiting"
            };
            format!(
                "flag: transaction {} in case {case_number} is {waiting} ({status}) while {rejected} \
                 was rejected; check whether it depends on the rejected paper",
                row["transaction_id"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

struct Coordinates {
    base: String,
    token: String,
    code: String,
    project_id: Uuid,
}

async fn coordinates(host: Option<&str>, project: Option<&str>) -> Result<Coordinates> {
    let local = manifest::read(Path::new("."));
    let code = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?
        .to_string();
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    let project_id = surfaces::resolve_project_id(&base, &token, &code).await?;
    Ok(Coordinates {
        base,
        token,
        code,
        project_id,
    })
}

#[derive(serde::Deserialize)]
struct FilingDeadline {
    id: Uuid,
    description: Option<String>,
    status: String,
    client_lead_days: Option<i64>,
}

fn filing_conditions(rows: &[FilingDeadline]) -> impl Iterator<Item = (&FilingDeadline, &str)> {
    rows.iter().filter_map(|row| {
        let (label, condition) = row.description.as_deref()?.trim().split_once(':')?;
        (row.status == "open"
            && row.client_lead_days.is_none()
            && label.trim().eq_ignore_ascii_case("before filing"))
        .then_some((row, condition.trim()))
    })
}

fn dated_line(line: &str) -> Option<&str> {
    let (label, value) = line.trim().split_once(':')?;
    matches!(
        label.trim().to_ascii_lowercase().as_str(),
        "date"
            | "dated"
            | "signed on"
            | "signature date"
            | "declaration date"
            | "date of service"
            | "served on"
    )
    .then_some(value.trim())
}

fn filing_text_findings(pages: &[String], submission: NaiveDate) -> Vec<String> {
    let mut findings = Vec::new();
    let mut date_fields = 0;
    for (index, page) in pages.iter().enumerate() {
        let page_number = index + 1;
        if page.trim().is_empty() {
            findings.push(format!(
                "page {page_number}: no extractable text; review the image"
            ));
        }
        findings.extend(
            rules::final_document::scan(page)
                .iter()
                .map(|finding| format!("page {page_number}: {finding}")),
        );
        for (index, line) in page.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().eq_ignore_ascii_case("draft") {
                findings.push(format!(
                    "page {page_number}, line {line_number}: draft marker"
                ));
            }
            let Some(value) = dated_line(line) else {
                continue;
            };
            date_fields += 1;
            let date = ["%Y-%m-%d", "%m/%d/%Y", "%B %e, %Y", "%b %e, %Y"]
                .iter()
                .find_map(|format| NaiveDate::parse_from_str(value, format).ok());
            if let Some(date) = date {
                if date != submission {
                    findings.push(format!(
                        "page {page_number}, line {line_number}: date {date} differs from {submission}"
                    ));
                }
            } else {
                findings.push(format!(
                    "page {page_number}, line {line_number}: review the unrecognized date"
                ));
            }
        }
    }
    if date_fields == 0 {
        findings.push("no labeled signature or service date found; review the dates".into());
    }
    findings
}

struct FilingPreflight {
    pages: Vec<String>,
    sha256: String,
    findings: Vec<String>,
}

/// A local PDF within the size limit, and the text of each of its pages.
fn local_pdf(file: &Path) -> Result<(Vec<u8>, Vec<String>)> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .with_context(|| format!("open {}", file.display()))?
        .take((pdf::DEFAULT_MAX_PDF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", file.display()))?;
    pdf::validate_pdf(&bytes)?;
    let pages = crate::document_read::pdf_pages(&bytes)?;
    Ok((bytes, pages))
}

fn read_filing(file: &Path, submission: NaiveDate) -> Result<FilingPreflight> {
    let (bytes, pages) = local_pdf(file)?;
    let mut findings = filing_text_findings(&pages, submission);
    let filename = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !rules::c004::is_conventional_filename(filename) {
        findings.push("C004: name the filing YYYY.MM.DD_short-name.pdf".into());
    }
    let sha256 = model::documents::sha256_hex(&bytes);
    Ok(FilingPreflight {
        pages,
        sha256,
        findings,
    })
}

impl FilingPreflight {
    async fn review(&mut self, at: &Coordinates) -> Result<()> {
        let rows = super::deadline::call(
            reqwest::Client::new()
                .get(format!(
                    "{}/app/api/projects/{}/deadlines",
                    at.base, at.project_id
                ))
                .bearer_auth(&at.token),
            "list",
        )
        .await?;
        let rows: Vec<FilingDeadline> =
            serde_json::from_value(rows).context("parse Project Deadlines")?;
        self.findings.extend(
            filing_conditions(&rows).map(|(row, condition)| {
                format!("open filing prerequisite {}: {condition}", row.id)
            }),
        );
        Ok(())
    }
}

/// Read the PDF and fresh Project prerequisites without preparing, filing, or
/// completing an obligation.
pub async fn check(
    host: Option<&str>,
    project: Option<&str>,
    file: &Path,
    submission: NaiveDate,
) -> ExitCode {
    let result = async {
        let mut preflight = read_filing(file, submission)?;
        println!(
            "{} page(s) · SHA-256 {}",
            preflight.pages.len(),
            preflight.sha256
        );
        let at = coordinates(host, project).await?;
        preflight.review(&at).await?;
        for finding in &preflight.findings {
            println!("{finding}");
        }
        println!("Review the complete filing before submitting it.");
        anyhow::ensure!(
            preflight.findings.is_empty(),
            "{} filing preflight finding(s)",
            preflight.findings.len()
        );
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project efiling check: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("{action} e-filing transaction"))?;
    let status = response.status();
    let body = response.text().await.context("read e-filing response")?;
    if !status.is_success() {
        return Err(anyhow!("e-filing {action} refused: {status} {body}"));
    }
    serde_json::from_str(&body).context("parse e-filing response")
}

async fn list_rows(at: &Coordinates) -> Result<Value> {
    call(
        reqwest::Client::new()
            .get(format!(
                "{}/app/api/projects/{}/efilings",
                at.base, at.project_id
            ))
            .bearer_auth(&at.token),
        "list",
    )
    .await
}

async fn find_row(at: &Coordinates, transaction_id: &str) -> Result<Option<Value>> {
    Ok(list_rows(at)
        .await?
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["transaction_id"].as_str() == Some(transaction_id))
        })
        .cloned())
}

async fn post_row(at: &Coordinates, body: &Value) -> Result<Value> {
    call(
        reqwest::Client::new()
            .post(format!(
                "{}/app/api/projects/{}/efilings",
                at.base, at.project_id
            ))
            .bearer_auth(&at.token)
            .json(body),
        "record",
    )
    .await
}

async fn record_filing(
    at: &Coordinates,
    body: &Value,
    deadline: Option<Uuid>,
    confirmed: bool,
) -> Result<Value> {
    use model::efiling_transactions::STATUS_ACCEPTED;

    let Some(deadline) = deadline else {
        let stored = post_row(at, body).await?;
        if body["status"] == STATUS_REJECTED {
            let transaction = body["transaction_id"].as_str().unwrap_or_default();
            let case_number = stored["case_number"]
                .as_str()
                .or(body["case_number"].as_str())
                .unwrap_or_default();
            flag_companions(at, transaction, case_number).await;
        }
        return Ok(stored);
    };
    anyhow::ensure!(
        body["status"] == STATUS_ACCEPTED,
        "--complete-deadline requires an accepted filing"
    );
    let mut stored = post_row(at, body).await?;
    let transaction = stored["transaction_id"].as_str()
        .filter(|_| stored["status"] == STATUS_ACCEPTED)
        .ok_or_else(|| anyhow!("the site did not confirm the accepted filing; review before completing the Deadline"))?;
    let completion = call(
        reqwest::Client::new()
            .post(format!(
                "{}/app/api/projects/{}/deadlines/{deadline}/triage",
                at.base, at.project_id
            ))
            .bearer_auth(&at.token)
            .json(&json!({
                "action": "complete",
                "filing": transaction,
                "confirmed": confirmed,
            })),
        "complete Deadline for",
    )
    .await
    .with_context(|| {
        format!("filing {transaction} was recorded; review the Deadline completion before retrying")
    })?;
    // Reading its transaction ID above proves the row is an object.
    stored["completed_deadline"] = completion;
    Ok(stored)
}

/// What a conformed-copy upload is filed with.
pub struct ConformedUpload<'a> {
    pub transaction_id: &'a str,
    pub bytes: &'a [u8],
    pub filed_on: &'a str,
    pub submitted: Option<&'a str>,
    pub judge_signed: bool,
}

/// File a conformed copy as `--kind filing` through the document upload seam
/// and return its asset id.
async fn upload_conformed(at: &Coordinates, upload: &ConformedUpload<'_>) -> Result<Uuid> {
    let client =
        remote::DocumentClient::with_credential(at.base.clone(), at.token.clone(), &at.code)
            .await?;
    let (slug, filename) = conformed_slug(upload.transaction_id);
    let what = if upload.judge_signed {
        "Received copy (entered order still needed)"
    } else {
        "Conformed copy"
    };
    let description = format!(
        "{what} of e-filing transaction {}, filed {}",
        upload.transaction_id, upload.filed_on
    );
    let metadata = json!({
        "efiling_transaction_id": upload.transaction_id,
        "filed_on": upload.filed_on,
        "submitted_document_id": upload.submitted,
    });
    let pointer = client
        .upload_bytes(
            &filename,
            upload.bytes,
            "filing",
            Some("internal"),
            Some(&description),
            Some("application/pdf"),
            Some(&slug),
            Some(metadata),
        )
        .await?;
    eprintln!("filed {slug}");
    Ok(pointer.current_version.asset_id)
}

/// Refuse a conformed copy that cannot be linked to a submitted version: one
/// for a transaction already rejected, or for a transaction that names no
/// submitted revision when the caller did not name one either.
fn require_linkable(
    existing: Option<&Value>,
    submitted: Option<Uuid>,
    transaction: &str,
) -> Result<()> {
    if existing.and_then(|row| row["status"].as_str())
        == Some(model::efiling_transactions::STATUS_REJECTED)
    {
        return Err(anyhow!(
            "transaction {transaction} is recorded as rejected; a stamped copy cannot be filed against it"
        ));
    }
    let linked =
        submitted.is_some() || existing.is_some_and(|row| row["submitted_document_id"].is_string());
    if !linked {
        return Err(anyhow!(
            "transaction {transaction} names no submitted version; pass --submitted <asset id> so the \
             stamped copy links to it"
        ));
    }
    Ok(())
}

fn insert_some(body: &mut Value, key: &str, value: Option<impl Into<Value>>) {
    if let (Some(object), Some(value)) = (body.as_object_mut(), value) {
        object.insert(key.to_string(), value.into());
    }
}

fn finish(verb: &str, result: Result<Value>) -> ExitCode {
    match result {
        Ok(row) => {
            println!("{row}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project efiling {verb}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// `navigator project efiling list`
pub async fn list(host: Option<&str>, project: Option<&str>) -> ExitCode {
    finish(
        "list",
        async {
            let at = coordinates(host, project).await?;
            list_rows(&at).await
        }
        .await,
    )
}

/// `navigator project efiling files` — print each staged PDF's name, page
/// count, SHA-256, and byte size, for the read-back after the lawyer uploads
/// to a portal whose file list shows them. Local only; touches nothing.
#[must_use]
pub fn files(files: &[PathBuf]) -> ExitCode {
    let mut failed = false;
    for file in files {
        match file_row(file) {
            Ok(row) => println!("{row}"),
            Err(error) => {
                failed = true;
                eprintln!("navigator project efiling files: {error:#}");
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// One read-back row for a local PDF, or the error that keeps it from being
/// compared with a portal's file list.
fn file_row(file: &Path) -> Result<String> {
    let (bytes, pages) = local_pdf(file)?;
    Ok(format!(
        "{} · {} page(s) · SHA-256 {} · {} bytes",
        file.display(),
        pages.len(),
        model::documents::sha256_hex(&bytes),
        bytes.len()
    ))
}

#[derive(serde::Serialize)]
pub struct FeeMatch {
    pub envelope: String,
    pub account_id: Uuid,
    pub transaction_id: Uuid,
    pub confirm: bool,
}

/// Confirm a reviewed match and let the server verify the exact bank charge.
pub async fn settle_fee(
    host: Option<&str>,
    project: Option<&str>,
    fee_match: FeeMatch,
) -> ExitCode {
    finish(
        "settle fee",
        async {
            let at = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .post(format!(
                        "{}/app/api/projects/{}/efilings/settle-fee",
                        at.base, at.project_id
                    ))
                    .bearer_auth(&at.token)
                    .json(&fee_match),
                "settle fee",
            )
            .await
        }
        .await,
    )
}

/// `navigator project efiling record <email.eml>`
pub async fn record(
    host: Option<&str>,
    project: Option<&str>,
    email: &Path,
    overrides: Overrides,
) -> ExitCode {
    finish(
        "record",
        record_email(host, project, email, overrides).await,
    )
}

async fn file_email_copy(
    at: &Coordinates,
    transaction_id: &str,
    attachment: Option<&Attachment>,
    filed_on: Option<&str>,
    overrides: &Overrides,
) -> Result<Option<Uuid>> {
    let check_scope = overrides.portal_status.is_some()
        && [&overrides.case_number, &overrides.court, &overrides.efsp]
            .iter()
            .any(|value| value.is_some());
    let existing = if check_scope || attachment.is_some() {
        find_row(at, transaction_id).await?
    } else {
        None
    };
    if check_scope {
        require_same_portal_scope(existing.as_ref(), overrides)?;
    }
    let (Some(attachment), Some(filed_on)) = (attachment, filed_on) else {
        return Ok(None);
    };
    require_linkable(existing.as_ref(), overrides.submitted, transaction_id)?;
    let submitted = overrides.submitted.map(|id| id.to_string()).or_else(|| {
        existing
            .as_ref()
            .and_then(|row| row["submitted_document_id"].as_str())
            .map(str::to_string)
    });
    upload_conformed(
        at,
        &ConformedUpload {
            transaction_id,
            bytes: &attachment.bytes,
            filed_on,
            submitted: submitted.as_deref(),
            judge_signed: overrides.judge_signed,
        },
    )
    .await
    .map(Some)
}

fn verify_portal_transaction(transaction: &str, observed: Option<&str>) -> Result<()> {
    if let Some(observed) = observed {
        let observed = model::efiling_transactions::normalize_transaction_id(observed)
            .map_err(|error| anyhow!(error))?;
        anyhow::ensure!(
            observed == transaction,
            "portal transaction does not match the notification"
        );
    }
    Ok(())
}

async fn record_email(
    host: Option<&str>,
    project: Option<&str>,
    email: &Path,
    overrides: Overrides,
) -> Result<Value> {
    let raw = std::fs::read(email).with_context(|| format!("read {}", email.display()))?;
    let mut parsed = parse_email(&raw)?;
    let (status, note, accepted_on) = decision(&parsed, &overrides)?;
    parsed.status = status;
    model::efiling_transactions::merge_party_service(&[], &overrides.party_service)
        .map_err(|error| anyhow!(error))?;
    let (transaction_id, envelope) = parsed.key(overrides.lead.as_deref())?;
    verify_portal_transaction(&transaction_id, overrides.portal_transaction.as_deref())?;
    let envelope = overrides.envelope.clone().or(envelope);
    let accepted = parsed.status == STATUS_ACCEPTED;
    let filed_on = overrides.filed_on.clone().or(parsed.filed_on.clone());
    if !accepted && overrides.filed_on.is_some() {
        return Err(anyhow!(
            "the transaction is {}, so --filed-on would record a pending filing as filed",
            parsed.status
        ));
    }
    if !accepted && overrides.fee_receipt.is_some() {
        return Err(anyhow!("a fee receipt requires an accepted envelope"));
    }
    let conformed = parsed.attachment.as_ref().filter(|_| accepted);
    if let Some(attachment) = &parsed.attachment {
        if !accepted {
            eprintln!(
                "not filing {}: the email reports {}, not accepted",
                attachment.filename, parsed.status
            );
        }
    }
    if conformed.is_some() && filed_on.is_none() {
        return Err(anyhow!(
            "the email attaches a conformed copy but names no court-filed date; pass --filed-on YYYY-MM-DD"
        ));
    }

    let at = coordinates(host, project).await?;
    let conformed_id = file_email_copy(
        &at,
        &transaction_id,
        conformed,
        filed_on.as_deref(),
        &overrides,
    )
    .await?;

    let mut body = json!({
        "transaction_id": transaction_id,
        "status": parsed.status,
        "served": parsed.served,
    });
    if !overrides.party_service.is_empty() {
        body["party_service"] = json!(overrides.party_service);
    }
    insert_some(&mut body, "envelope", envelope);
    insert_some(
        &mut body,
        "fee_receipt_document_id",
        overrides.fee_receipt.map(|id| id.to_string()),
    );
    insert_some(&mut body, "efsp", overrides.efsp.or(parsed.efsp));
    insert_some(&mut body, "court", overrides.court.or(parsed.court));
    insert_some(
        &mut body,
        "case_number",
        overrides.case_number.or(parsed.case_number),
    );
    insert_some(
        &mut body,
        "submitted_document_id",
        overrides.submitted.map(|id| id.to_string()),
    );
    if accepted {
        insert_some(&mut body, "filed_on", filed_on);
        insert_some(&mut body, "accepted_on", accepted_on);
        insert_some(&mut body, "filed_at", parsed.filed_at);
    }
    insert_some(
        &mut body,
        "conformed_document_id",
        conformed_id.map(|id| id.to_string()),
    );
    insert_some(&mut body, "note", note);
    if overrides.judge_signed {
        mark_judge_signed(&mut body);
    }
    record_filing(
        &at,
        &body,
        overrides.complete_deadline,
        overrides.confirm_deadline,
    )
    .await
}

/// Say that a rejection made no Docket Entry, and name every companion
/// transaction in its case. The rejection is already recorded, so a failed
/// read only says to check by hand.
async fn flag_companions(at: &Coordinates, rejected: &str, case_number: &str) {
    eprintln!("no Docket Entry: transaction {rejected} was rejected");
    match list_rows(at).await {
        Ok(rows) => {
            for flag in companion_flags(&rows, rejected, case_number) {
                eprintln!("{flag}");
            }
        }
        Err(error) => eprintln!(
            "flag: could not read the case's other transactions; check them by hand: {error:#}"
        ),
    }
}

/// A judge-signed document comes back only as a received copy: flag the row
/// until the entered order is obtained.
fn mark_judge_signed(body: &mut Value) {
    body["needs_entered_order"] = json!(true);
    if body.get("note").is_none() {
        body["note"] = json!(JUDGE_SIGNED_NOTE);
    }
}

const JUDGE_SIGNED_NOTE: &str =
    "received copy of a judge-signed document; obtain the entered order";

/// Record one Clark County clerk reply, which has no EFSP envelope number.
pub(super) async fn record_clark_receipt(
    host: Option<&str>,
    receipt: &str,
    case_number: &str,
    submitted: Uuid,
    submitted_sha256: &str,
    returned: Option<(Vec<u8>, NaiveDate)>,
) -> Result<Value> {
    use model::efiling_transactions::{STATUS_ACCEPTED, STATUS_REJECTED};

    let at = coordinates(host, None).await?;
    let documents =
        remote::DocumentClient::with_credential(at.base.clone(), at.token.clone(), &at.code)
            .await?;
    anyhow::ensure!(
        model::documents::sha256_hex(&documents.download_revision(submitted).await?)
            == submitted_sha256,
        "submitted PDF does not match the linked Project Asset"
    );
    let transaction = format!("clark-{receipt}");
    let status = if returned.is_some() {
        STATUS_ACCEPTED
    } else {
        STATUS_REJECTED
    };
    let mut body = json!({
        "transaction_id": transaction,
        "status": status,
        "efsp": "Clark County Serv-U",
        "court": "Clark County Superior Court",
        "case_number": case_number,
        "submitted_document_id": submitted,
    });
    if let Some(row) = find_row(&at, &transaction).await? {
        anyhow::ensure!(
            row["status"] == status
                && row["case_number"] == case_number
                && row["submitted_document_id"] == body["submitted_document_id"]
                && row["filed_on"].as_str().map(str::to_owned)
                    == returned.as_ref().map(|(_, date)| date.to_string()),
            "this clerk receipt is already linked to another filing or disposition"
        );
        if let Some((bytes, _)) = &returned {
            let conformed: Uuid = serde_json::from_value(row["conformed_document_id"].clone())?;
            anyhow::ensure!(
                documents.download_revision(conformed).await? == *bytes,
                "the recorded court return differs from this receipt"
            );
        }
        return Ok(row);
    }
    if let Some((bytes, date)) = returned {
        let filed_on = date.to_string();
        let conformed = upload_conformed(
            &at,
            &ConformedUpload {
                transaction_id: &transaction,
                bytes: &bytes,
                filed_on: &filed_on,
                submitted: Some(&submitted.to_string()),
                judge_signed: false,
            },
        )
        .await?;
        body["filed_on"] = json!(filed_on);
        body["conformed_document_id"] = json!(conformed);
    }
    post_row(&at, &body).await
}

/// `navigator project efiling pair <pdf> --transaction <id>`, or
/// `--envelope <envelope> --lead <filing id>` for one lead of an envelope.
pub async fn pair(
    host: Option<&str>,
    project: Option<&str>,
    file: &Path,
    transaction: Option<&str>,
    accepted_on: Option<String>,
    overrides: Overrides,
) -> ExitCode {
    finish(
        "pair",
        pair_file(host, project, file, transaction, accepted_on, overrides).await,
    )
}

/// The row a stamped copy pairs with: the named transaction, or the lead of
/// the named envelope.
fn pair_key(transaction: Option<&str>, overrides: &Overrides) -> Result<String> {
    let key = match (transaction, &overrides.envelope, &overrides.lead) {
        (Some(transaction), None, None) => {
            model::efiling_transactions::normalize_transaction_id(transaction)
        }
        (None, Some(envelope), Some(lead)) => {
            model::efiling_transactions::lead_transaction_id(envelope, lead)
        }
        _ => {
            return Err(anyhow!(
                "name the stamped copy's filing with --transaction <id>, or with --envelope <envelope> --lead <filing id>"
            ))
        }
    };
    key.map_err(|error| anyhow!(error))
}

/// Refuse a stamped copy whose case differs from the case its lead recorded.
fn require_same_case(existing: Option<&Value>, case_number: Option<&str>) -> Result<()> {
    let recorded = existing
        .and_then(|row| row["case_number"].as_str())
        .filter(|case| !case.is_empty());
    match (recorded, case_number) {
        (Some(recorded), Some(named)) if recorded != named.trim() => Err(anyhow!(
            "the filing is recorded in case {recorded}, not {named}"
        )),
        _ => Ok(()),
    }
}

fn require_same_portal_scope(existing: Option<&Value>, overrides: &Overrides) -> Result<()> {
    let Some(row) = existing else {
        return Ok(());
    };
    require_same_case(Some(row), overrides.case_number.as_deref())?;
    for (field, supplied) in [
        ("court", overrides.court.as_deref()),
        ("efsp", overrides.efsp.as_deref()),
    ] {
        if let (Some(recorded), Some(supplied)) = (row[field].as_str(), supplied) {
            anyhow::ensure!(
                recorded.trim().is_empty() || recorded.trim().eq_ignore_ascii_case(supplied.trim()),
                "the recorded transaction has a different {field}"
            );
        }
    }
    Ok(())
}

async fn pair_file(
    host: Option<&str>,
    project: Option<&str>,
    file: &Path,
    transaction: Option<&str>,
    accepted_on: Option<String>,
    overrides: Overrides,
) -> Result<Value> {
    let transaction = pair_key(transaction, &overrides)?;
    let filed_on = overrides
        .filed_on
        .clone()
        .ok_or_else(|| anyhow!("pass --filed-on YYYY-MM-DD: the date the court deems it filed"))?;
    let bytes = std::fs::read(file).with_context(|| format!("read {}", file.display()))?;
    let shown = file.display();
    anyhow::ensure!(bytes.starts_with(b"%PDF"), "{shown} is not a PDF");

    let at = coordinates(host, project).await?;
    let existing = find_row(&at, &transaction).await?;
    require_linkable(existing.as_ref(), overrides.submitted, &transaction)?;
    require_same_case(existing.as_ref(), overrides.case_number.as_deref())?;
    let submitted = overrides.submitted.map(|id| id.to_string()).or_else(|| {
        existing
            .as_ref()
            .and_then(|row| row["submitted_document_id"].as_str())
            .map(str::to_string)
    });
    let conformed = upload_conformed(
        &at,
        &ConformedUpload {
            transaction_id: &transaction,
            bytes: &bytes,
            filed_on: &filed_on,
            submitted: submitted.as_deref(),
            judge_signed: overrides.judge_signed,
        },
    )
    .await?;

    let mut body = json!({
        "transaction_id": transaction,
        "status": model::efiling_transactions::STATUS_ACCEPTED,
        "filed_on": filed_on,
        "conformed_document_id": conformed.to_string(),
    });
    insert_some(&mut body, "efsp", overrides.efsp);
    insert_some(&mut body, "court", overrides.court);
    insert_some(&mut body, "case_number", overrides.case_number);
    insert_some(
        &mut body,
        "submitted_document_id",
        overrides.submitted.map(|id| id.to_string()),
    );
    insert_some(&mut body, "accepted_on", accepted_on);
    insert_some(&mut body, "envelope", overrides.envelope);
    if overrides.judge_signed {
        mark_judge_signed(&mut body);
    }
    post_row(&at, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCEPTED: &[u8] = include_bytes!("../../tests/fixtures/efiling/accepted.eml");
    const REJECTED: &[u8] = include_bytes!("../../tests/fixtures/efiling/rejected.eml");
    const NOTIFICATION: &[u8] = include_bytes!("../../tests/fixtures/efiling/notification.eml");
    const JOURNAL_CONFIRMATION: &[u8] =
        include_bytes!("../../tests/fixtures/efiling/journal-confirmation.eml");
    const JOURNAL_NOTIFICATION: &[u8] =
        include_bytes!("../../tests/fixtures/efiling/journal-notification.eml");

    #[test]
    fn journal_technologies_emails_name_the_transaction_but_no_decision() {
        for (raw, transaction) in [
            (JOURNAL_CONFIRMATION, "2612020101"),
            (JOURNAL_NOTIFICATION, "2612020102"),
        ] {
            let email = parse_email(raw).unwrap();
            assert_eq!(email.transaction_id.as_deref(), Some(transaction));
            assert_eq!(
                (email.status, email.note, email.accepted_on),
                ("unknown", None, None)
            );
        }
    }

    #[test]
    fn a_portal_decision_needs_its_reason_or_date_and_never_contradicts_the_email() {
        let unknown = parse_email(JOURNAL_NOTIFICATION).unwrap();
        let portal = |status, reason: Option<&str>, accepted_on: Option<&str>| Overrides {
            portal_status: status,
            reason: reason.map(str::to_owned),
            accepted_on: accepted_on.map(str::to_owned),
            ..Overrides::default()
        };
        let reason = "Caption does not match the case title.";
        assert_eq!(
            decision(&unknown, &portal(Some("rejected"), Some(reason), None)).unwrap(),
            ("rejected", Some(reason.to_owned()), None)
        );
        assert_eq!(
            decision(
                &unknown,
                &portal(Some("accepted"), None, Some("2026-12-03"))
            )
            .unwrap(),
            ("accepted", None, Some("2026-12-03".to_owned()))
        );
        assert_eq!(
            decision(&unknown, &Overrides::default()).unwrap(),
            ("unknown", None, None)
        );
        for (overrides, expected) in [
            (portal(Some("rejected"), None, None), "pass --reason"),
            (portal(Some("accepted"), None, None), "pass --accepted-on"),
            (
                portal(Some("accepted"), Some(reason), Some("2026-12-03")),
                "--reason is",
            ),
            (
                portal(Some("rejected"), Some(reason), Some("2026-12-03")),
                "--accepted-on records",
            ),
            (portal(None, Some(reason), None), "--reason is"),
        ] {
            let error = decision(&unknown, &overrides).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        let accepted = parse_email(ACCEPTED).unwrap();
        let error = decision(&accepted, &portal(Some("rejected"), Some(reason), None))
            .unwrap_err()
            .to_string();
        assert!(error.contains("the email reports accepted"), "{error}");
        let rejected = parse_email(REJECTED).unwrap();
        assert_eq!(
            decision(&rejected, &portal(Some("rejected"), None, None))
                .unwrap()
                .1
                .as_deref(),
            Some("Document is missing the attorney signature.")
        );
    }

    #[test]
    fn a_rejection_flags_only_waiting_or_accepted_transactions_in_its_case() {
        let rows = json!([
            {"transaction_id": "T-1", "status": "rejected", "case_number": "26EX0001"},
            {"transaction_id": "T-2", "status": "accepted", "case_number": "26EX0001"},
            {"transaction_id": "T-3", "status": "submitted", "case_number": " 26EX0001 "},
            {"transaction_id": "T-4", "status": "unknown", "case_number": "26EX0001"},
            {"transaction_id": "T-5", "status": "rejected", "case_number": "26EX0001"},
            {"transaction_id": "T-6", "status": "accepted", "case_number": "26EX0002"},
            {"transaction_id": "E-1", "envelope": "E-1", "status": "submitted", "case_number": "26EX0001"},
        ]);
        let flags = companion_flags(&rows, "T-1", "26EX0001");
        assert_eq!(flags.len(), 3, "{flags:?}");
        assert!(flags[0].starts_with("flag: transaction T-2 in case 26EX0001 is already accepted"));
        assert!(flags[1].contains("T-3") && flags[1].contains("still waiting"));
        assert!(flags[2].contains("T-4"));
        assert!(flags
            .iter()
            .all(|flag| flag.contains("while T-1 was rejected")));
        assert!(companion_flags(&rows, "T-1", " ").is_empty());
    }

    #[test]
    fn envelope_notices_name_their_lead_and_never_record_a_lead_fact_on_the_envelope() {
        for (subject, status, served) in [
            ("Filing Submitted", "submitted", false),
            ("Notification of Service", "submitted", true),
            ("Filing Accepted", "accepted", false),
            ("Filing Returned", "rejected", false),
        ] {
            let eml = format!(
                "From: Filing Service <filing@example.test>\r\nSubject: {subject}\r\n\r\n\
                 Envelope Number: TEST-4242\r\n"
            );
            let parsed = super::parse_email(eml.as_bytes()).unwrap();
            assert_eq!((parsed.status, parsed.served), (status, served));
            assert_eq!(
                parsed.key(Some("F-1")).unwrap(),
                ("TEST-4242:F-1".to_owned(), Some("TEST-4242".to_owned()))
            );
            let envelope_only = parsed.key(None);
            if subject == "Filing Submitted" {
                assert_eq!(envelope_only.unwrap().0, "TEST-4242");
            } else {
                assert!(envelope_only.unwrap_err().to_string().contains("--lead"));
            }
        }
    }

    #[test]
    fn an_efilenv_notice_reads_its_filing_id_and_never_keys_on_the_payment_transaction() {
        let raw = b"From: eFileNV <no-reply@example.test>\r\n\
                    Subject: Filing Accepted - eFileNV Envelope Number: 4242\r\n\r\n\
                    Envelope Number: 4242\r\nFiling ID: 9001\r\nTransaction Id: 5555\r\n\
                    Date Filed: 12/10/2026 4:58 PM PST\r\n";
        let parsed = super::parse_email(raw).unwrap();
        assert_eq!(parsed.transaction_id, None);
        assert_eq!(parsed.filed_at.as_deref(), Some("12/10/2026 4:58 PM PST"));
        assert_eq!(parsed.filed_on.as_deref(), Some("2026-12-10"));
        assert_eq!(parsed.key(None).unwrap().0, "4242:9001");
        let unpaid = String::from_utf8_lossy(raw).replace("Transaction Id: 5555\r\n", "");
        assert_eq!(
            super::parse_email(unpaid.as_bytes())
                .unwrap()
                .key(None)
                .unwrap()
                .0,
            "4242:9001"
        );
    }

    #[test]
    fn a_stamped_copy_names_its_lead_and_stays_in_its_case() {
        let lead = Overrides {
            envelope: Some("4242".into()),
            lead: Some("9001".into()),
            ..Overrides::default()
        };
        assert_eq!(pair_key(None, &lead).unwrap(), "4242:9001");
        assert_eq!(
            pair_key(Some("TX-1"), &Overrides::default()).unwrap(),
            "TX-1"
        );
        assert!(pair_key(None, &Overrides::default()).is_err());
        let row = json!({"case_number": "D-26-000001-D"});
        assert!(require_same_case(Some(&row), Some("D-26-000001-D")).is_ok());
        assert!(require_same_case(Some(&row), Some("D-26-000002-D")).is_err());
        assert!(require_same_case(None, Some("D-26-000002-D")).is_ok());
    }

    #[test]
    fn existing_transaction_label_keeps_its_key_when_an_envelope_is_also_named() {
        let raw = b"From: Filing Service <filing@example.test>\r\nSubject: Filing Accepted\r\n\r\n\
                    Envelope Number: TEST-4242\r\nTransaction Number: TEST-7423\r\n";
        assert_eq!(
            super::parse_email(raw).unwrap().transaction_id.as_deref(),
            Some("TEST-7423")
        );
        // Without either number there is nothing to record the notice under.
        let unnamed = EfspEmail {
            transaction_id: None,
            envelope: None,
            ..super::parse_email(raw).unwrap()
        };
        let error = unnamed.key(Some("F-1")).unwrap_err();
        assert!(error.to_string().contains("no e-filing envelope"));
        let blank = EfspEmail {
            envelope: Some("TEST-4242".into()),
            ..unnamed
        };
        let error = blank.key(Some(" ")).unwrap_err();
        assert!(error.to_string().contains("lead filing id is required"));
    }

    #[test]
    fn a_read_back_row_names_the_file_its_pages_hash_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026.12.09_declaration-of-client.pdf");
        crate::projects::packet::fixtures::Pdf::new()
            .page(&[(72.0, 72.0, "DECLARATION OF CLIENT")])
            .write(&path);
        let row = file_row(&path).unwrap();
        assert!(
            row.contains("2026.12.09_declaration-of-client.pdf"),
            "{row}"
        );
        assert!(row.contains("1 page(s)"), "{row}");
        assert!(row.contains("SHA-256 "), "{row}");
        assert!(row.contains(" bytes"), "{row}");
        assert!(file_row(&dir.path().join("missing.pdf"))
            .unwrap_err()
            .to_string()
            .contains("missing.pdf"));
    }

    #[test]
    fn an_acceptance_email_yields_the_filed_date_and_the_conformed_copy() {
        let email = parse_email(ACCEPTED).unwrap();
        assert_eq!(email.transaction_id.as_deref(), Some("EX-20261005-0042"));
        assert_eq!(email.status, "accepted");
        assert_eq!(email.efsp.as_deref(), Some("Example EFSP"));
        assert_eq!(
            email.court.as_deref(),
            Some("Superior Court of California, County of Example")
        );
        assert_eq!(email.case_number.as_deref(), Some("26EXCV00042"));
        assert_eq!(email.filed_on.as_deref(), Some("2026-10-05"));
        assert_eq!(email.accepted_on.as_deref(), Some("2026-10-06"));
        let attachment = email.attachment.unwrap();
        assert_eq!(attachment.filename, "conformed-motion.pdf");
        assert!(attachment.bytes.starts_with(b"%PDF-1.4"));
        // An attachment sent as plain bytes is a PDF by its name.
        let untyped = String::from_utf8_lossy(ACCEPTED)
            .replace("application/pdf", "application/octet-stream");
        let email = parse_email(untyped.as_bytes()).unwrap();
        assert_eq!(email.attachment.unwrap().filename, "conformed-motion.pdf");
    }

    #[test]
    fn a_rejection_email_yields_its_reason_and_no_filed_date() {
        let email = parse_email(REJECTED).unwrap();
        assert_eq!(email.transaction_id.as_deref(), Some("EX-20261005-0043"));
        assert_eq!(email.status, "rejected");
        assert_eq!(email.filed_on, None);
        assert_eq!(email.accepted_on, None);
        assert_eq!(
            email.note.as_deref(),
            Some("Document is missing the attorney signature.")
        );
        assert_eq!(email.attachment, None);
    }

    #[test]
    fn a_notification_only_email_is_unknown_never_accepted() {
        let email = parse_email(NOTIFICATION).unwrap();
        assert_eq!(email.transaction_id.as_deref(), Some("EX-20261005-0044"));
        assert_eq!(email.status, "unknown");
        assert_eq!(email.filed_on, None);
        assert_eq!(email.accepted_on, None);
        assert_eq!(email.attachment, None);
    }

    #[test]
    fn an_email_without_a_transaction_id_is_refused() {
        let raw =
            b"From: Example EFSP <noreply@example.com>\r\nSubject: Hello\r\n\r\nNothing here.\r\n";
        assert!(parse_email(raw).is_err());
    }

    #[test]
    fn a_subject_or_phrase_decides_the_status_and_the_date_header_dates_acceptance() {
        let accepted = b"From: <notices@efsp.example.com>\r\n\
Date: Tue, 6 Oct 2026 09:30:00 -0700\r\n\
Subject: Filing Accepted - Transaction ID: EX-1001\r\n\r\n\
Your filing was reviewed.\r\n";
        let email = parse_email(accepted).unwrap();
        assert_eq!(email.status, "accepted");
        assert_eq!(email.accepted_on.as_deref(), Some("2026-10-06"));
        assert_eq!(email.efsp.as_deref(), Some("efsp.example.com"));
        assert!(!email.served);

        let served = b"From: Sample EFSP <notices@efsp.example.com>\r\n\
Subject: Notification of Service: Transaction #: EX-1002\r\n\r\n\
Served.\r\n";
        let email = parse_email(served).unwrap();
        assert_eq!(email.status, "submitted");
        assert!(email.served);
        assert_eq!(email.efsp.as_deref(), Some("Sample EFSP"));

        let rejected = b"From: <notices@efsp.example.com>\r\n\
Subject: Update\r\n\r\n\
Envelope No: 778899\r\nYour envelope has been rejected.\r\nReason: Missing cover sheet\r\n";
        let email = parse_email(rejected).unwrap();
        assert_eq!(email.envelope.as_deref(), Some("778899"));
        assert_eq!(email.status, "rejected");
        assert_eq!(email.note.as_deref(), Some("Missing cover sheet"));
        assert!(parse_email(b"").is_err());
    }

    #[test]
    fn status_words_subjects_and_phrases_map_to_transaction_states() {
        for (value, status) in [
            ("Accepted by clerk", Some("accepted")),
            ("  filed", Some("accepted")),
            ("Returned for correction", Some("rejected")),
            ("processing", Some("submitted")),
            ("Received", Some("submitted")),
            ("-- ", None),
            ("queued", None),
        ] {
            assert_eq!(status_word(value), status, "{value}");
        }
        assert_eq!(status_subject("Filing Returned"), Some(("rejected", false)));
        assert_eq!(
            status_subject("filing submitted: EX-1"),
            Some(("submitted", false))
        );
        assert_eq!(status_subject("Filing acceptedness"), None);
        assert_eq!(status_subject("Re: filing accepted"), None);
        assert_eq!(status_phrase("It has been accepted."), Some("accepted"));
        assert_eq!(status_phrase("Nothing decided"), None);
        assert_eq!(envelope_number("subenvelope no: 12"), None);
        assert_eq!(envelope_number("Envelope #: AB-12-"), Some("AB-12".into()));
        assert_eq!(envelope_number("Envelope number pending"), None);
        assert_eq!(
            transaction_id("transaction is pending; transaction no.: TX-9"),
            Some("TX-9".into())
        );
        assert_eq!(transaction_id("Transaction ID: none"), None);
        let attachment = Attachment {
            filename: "stamped.pdf".into(),
            bytes: vec![0; 3],
        };
        assert_eq!(
            format!("{attachment:?}"),
            "Attachment { filename: \"stamped.pdf\", bytes: 3 }"
        );
    }

    #[test]
    fn the_conformed_slug_is_stable_and_slug_safe() {
        assert_eq!(
            conformed_slug("EX-20261005-0042"),
            (
                "efilings/EX-20261005-0042.pdf".to_string(),
                "EX-20261005-0042.pdf".to_string()
            )
        );
        assert_eq!(conformed_slug("A/B 1").0, "efilings/A-B-1.pdf");
    }

    #[test]
    fn dates_parse_in_both_court_shapes() {
        assert_eq!(
            parse_date("10/05/2026 4:59 PM").as_deref(),
            Some("2026-10-05")
        );
        assert_eq!(parse_date("2026-10-05").as_deref(), Some("2026-10-05"));
        assert_eq!(parse_date("pending"), None);
    }

    use crate::projects::test_login::{site, Login};
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const CODE: &str = "sample-matter";

    /// A signed-in site with one matter, a directory of fixtures, and the
    /// matter's e-filing door.
    async fn matter() -> (MockServer, Login, tempfile::TempDir, String) {
        let id = Uuid::new_v4();
        let (server, login) = site(json!([{"id": id, "code": CODE}])).await;
        let files = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("accepted.eml", ACCEPTED),
            ("rejected.eml", REJECTED),
            ("stamped.pdf", b"%PDF-1.4 stamped".as_slice()),
            ("notes.txt", b"not a pdf".as_slice()),
        ] {
            std::fs::write(files.path().join(name), bytes).unwrap();
        }
        (
            server,
            login,
            files,
            format!("/app/api/projects/{id}/efilings"),
        )
    }

    #[tokio::test]
    async fn a_rejection_is_recorded_with_its_reason_and_the_callers_overrides() {
        let (server, _login, files, door) = matter().await;
        let host = server.uri();
        let submitted = Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path(door.as_str()))
            .and(body_json(json!({
                "transaction_id": "EX-20261005-0043",
                "status": "rejected",
                "served": false,
                "efsp": "Override EFSP",
                "court": "Override Court",
                "case_number": "26EXCV00099",
                "submitted_document_id": submitted.to_string(),
                "note": "Document is missing the attorney signature.",
                "needs_entered_order": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "rejected"})))
            .mount(&server)
            .await;
        let overrides = Overrides {
            submitted: Some(submitted),
            efsp: Some("Override EFSP".into()),
            court: Some("Override Court".into()),
            case_number: Some("26EXCV00099".into()),
            filed_on: None,
            judge_signed: true,
            ..Overrides::default()
        };
        let email = files.path().join("rejected.eml");
        let recorded = record(Some(&host), Some(CODE), &email, overrides.clone()).await;
        assert_eq!(recorded, ExitCode::SUCCESS);

        let dated = Overrides {
            filed_on: Some("2026-10-05".into()),
            ..overrides
        };
        let error = record_email(Some(&host), Some(CODE), &email, dated)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("--filed-on would record a pending filing as filed"));
        let missing = files.path().join("absent.eml");
        let unread = record(Some(&host), Some(CODE), &missing, Overrides::default()).await;
        assert_eq!(unread, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_stamped_copy_is_filed_only_against_a_linkable_transaction() {
        let (server, _login, files, door) = matter().await;
        let host = Some(server.uri());
        let host = host.as_deref();
        let email = files.path().join("accepted.eml");
        let pdf = files.path().join("stamped.pdf");
        let dated = || Overrides {
            filed_on: Some("2026-10-05".into()),
            ..Overrides::default()
        };
        assert_eq!(list(host, Some(CODE)).await, ExitCode::FAILURE);
        for (rows, expected) in [
            (json!([]), "names no submitted version"),
            (
                json!([{"transaction_id": "EX-20261005-0042", "status": "rejected"}]),
                "is recorded as rejected",
            ),
        ] {
            let _rows = Mock::given(method("GET"))
                .and(path(door.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(rows))
                .mount_as_scoped(&server)
                .await;
            assert_eq!(list(host, Some(CODE)).await, ExitCode::SUCCESS);
            let error = record_email(host, Some(CODE), &email, Overrides::default())
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            let error = pair_file(
                host,
                Some(CODE),
                &pdf,
                Some("EX-20261005-0042"),
                None,
                dated(),
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }

        let notes = files.path().join("notes.txt");
        for (file, transaction, overrides, expected) in [
            (&pdf, " ", dated(), ""),
            (
                &pdf,
                "EX-1",
                Overrides::default(),
                "pass --filed-on YYYY-MM-DD",
            ),
            (&notes, "EX-1", dated(), "is not a PDF"),
        ] {
            let error = pair_file(host, Some(CODE), file, Some(transaction), None, overrides)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        let paired = pair(host, None, &pdf, Some("EX-1"), None, dated()).await;
        assert_eq!(paired, ExitCode::FAILURE);
    }

    /// Only an acceptance carries a fee receipt or a conformed copy: a
    /// rejection's attachment stays unfiled, and an acceptance whose email
    /// names no court-filed date is refused before anything is uploaded.
    #[tokio::test]
    async fn only_a_dated_acceptance_files_its_attachment_or_fee_receipt() {
        let (server, _login, files, door) = matter().await;
        let host = server.uri();
        let with_receipt = Overrides {
            fee_receipt: Some(Uuid::new_v4()),
            ..Overrides::default()
        };
        let rejected = files.path().join("rejected.eml");
        let error = record_email(Some(&host), Some(CODE), &rejected, with_receipt)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "a fee receipt requires an accepted envelope"
        );

        let accepted = String::from_utf8(ACCEPTED.to_vec()).unwrap();
        let undated = files.path().join("undated.eml");
        let without_filed_date = accepted.replace("Date Filed: 10/05/2026 4:59 PM\n", "");
        assert_ne!(without_filed_date, accepted);
        std::fs::write(&undated, without_filed_date).unwrap();
        let error = record_email(Some(&host), Some(CODE), &undated, Overrides::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("names no court-filed date"));

        let returned = files.path().join("returned.eml");
        let rejection = accepted
            .replace("Filing Accepted", "Filing Rejected")
            .replace("has been accepted by", "has been rejected by")
            .replace("Status: Accepted", "Status: Rejected");
        std::fs::write(&returned, rejection).unwrap();
        Mock::given(method("POST"))
            .and(path(door.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "rejected"})))
            .mount(&server)
            .await;
        let stored = record_email(Some(&host), Some(CODE), &returned, Overrides::default())
            .await
            .unwrap();
        assert_eq!(stored["status"], "rejected");
        let requests = server.received_requests().await.unwrap();
        let posted: Vec<_> = requests
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .collect();
        assert_eq!(posted.len(), 1);
        let body: Value = posted[0].body_json().unwrap();
        assert_eq!(body["conformed_document_id"], Value::Null);
        assert_eq!(body["filed_on"], Value::Null);
    }

    /// A clerk's returned copy is filed once as the conformed copy; reading
    /// the same receipt again compares the recorded copy instead of refiling.
    #[tokio::test]
    async fn a_clerk_return_is_filed_once_and_read_back_against_the_recorded_copy() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_clerk_return_is_filed_once_and_read_back_against_the_recorded_copy"
        )) {
            return;
        }
        let (server, _login, files, door) = matter().await;
        let host = server.uri();
        let manifest = format!("project:\n  host: {host}\n  name: {CODE}\n");
        std::fs::write(files.path().join("navigator.yaml"), manifest).unwrap();
        let (submitted, conformed) = (Uuid::new_v4(), Uuid::new_v4());
        let (petition, stamped) = (b"%PDF-1.4 petition".to_vec(), b"%PDF-1.4 stamped".to_vec());
        for (asset, bytes) in [(submitted, &petition), (conformed, &stamped)] {
            Mock::given(method("GET"))
                .and(path(format!(
                    "/app/projects/{CODE}/documents/{asset}/download"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path(door.replace("/efilings", "/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "kind": "filing",
                "visibility": "internal",
                "current_version": {
                    "version": 1,
                    "asset_id": conformed,
                    "created_at": "2026-10-05T12:00:00Z",
                    "sha256": model::documents::sha256_hex(&stamped),
                    "size_bytes": stamped.len()
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let row = json!({
            "transaction_id": "clark-receipt-1", "status": "accepted",
            "case_number": "00-0-00000-00", "submitted_document_id": submitted,
            "filed_on": "2026-10-05", "conformed_document_id": conformed,
        });
        Mock::given(method("POST"))
            .and(path(door.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(row.clone()))
            .expect(1)
            .mount(&server)
            .await;
        let unrecorded = Mock::given(method("GET"))
            .and(path(door.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount_as_scoped(&server)
            .await;
        std::env::set_current_dir(files.path()).unwrap();
        let sha256 = model::documents::sha256_hex(&petition);
        let court_date = NaiveDate::from_ymd_opt(2026, 10, 5).unwrap();
        let read = |returned: Vec<u8>| {
            record_clark_receipt(
                Some(&host),
                "receipt-1",
                "00-0-00000-00",
                submitted,
                &sha256,
                Some((returned, court_date)),
            )
        };
        assert_eq!(read(stamped.clone()).await.unwrap(), row);
        let posted = server.received_requests().await.unwrap();
        let recorded: Value = posted
            .iter()
            .find(|request| request.method.as_str() == "POST" && request.url.path() == door)
            .unwrap()
            .body_json()
            .unwrap();
        assert_eq!(recorded["status"], "accepted");
        assert_eq!(recorded["filed_on"], "2026-10-05");
        assert_eq!(recorded["conformed_document_id"], json!(conformed));

        drop(unrecorded);
        Mock::given(method("GET"))
            .and(path(door.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([row])))
            .mount(&server)
            .await;
        assert_eq!(read(stamped).await.unwrap(), row);
        let error = read(b"%PDF-1.4 another return".to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("differs from this receipt"));
    }

    #[test]
    fn a_judge_signed_row_keeps_an_existing_note() {
        let mut body = json!({"note": "from the clerk"});
        mark_judge_signed(&mut body);
        assert_eq!(
            body,
            json!({"note": "from the clerk", "needs_entered_order": true})
        );
        let mut body = json!({});
        mark_judge_signed(&mut body);
        assert_eq!(body["note"], JUDGE_SIGNED_NOTE);
    }

    #[test]
    fn filing_text_names_drafts_blank_pages_and_each_dated_line() {
        let submission = NaiveDate::from_ymd_opt(2026, 10, 5).unwrap();
        let pages = vec![
            "Motion\nDRAFT\nDated: 2026-10-05\nSigned on: 10/04/2026\nDate of service: soon"
                .to_string(),
            " ".to_string(),
        ];
        let findings = filing_text_findings(&pages, submission);
        let joined = findings.join("\n");
        assert!(joined.contains("page 1, line 2: draft marker"), "{joined}");
        assert!(
            joined.contains("line 4: date 2026-10-04 differs"),
            "{joined}"
        );
        assert!(
            joined.contains("line 5: review the unrecognized date"),
            "{joined}"
        );
        assert!(joined.contains("page 2: no extractable text"), "{joined}");
        assert!(!joined.contains("line 3"), "{joined}");
        let undated = filing_text_findings(&["Motion".to_string()], submission);
        assert!(undated
            .iter()
            .any(|finding| finding.contains("no labeled signature")));
    }

    #[tokio::test]
    async fn the_filing_check_reads_the_pdf_and_lists_open_prerequisites() {
        let (server, _login, dir, door) = matter().await;
        let deadlines = door.replace("/efilings", "/deadlines");
        let prerequisite = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path(deadlines.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": prerequisite, "description": "Before filing: client signs", "status": "open", "client_lead_days": null},
                {"id": Uuid::new_v4(), "description": "Before filing: done", "status": "completed", "client_lead_days": null},
                {"id": Uuid::new_v4(), "description": "Hearing prep", "status": "open", "client_lead_days": null},
            ])))
            .mount(&server)
            .await;
        let pdf = dir.path().join("2026.10.05_motion.pdf");
        crate::projects::packet::fixtures::Pdf::new()
            .page(&[(72.0, 200.0, "Dated: 2026-10-05")])
            .write(&pdf);
        let submission = NaiveDate::from_ymd_opt(2026, 10, 5).unwrap();
        let mut preflight = read_filing(&pdf, submission).unwrap();
        assert_eq!(preflight.pages.len(), 1);
        let at = coordinates(Some(&server.uri()), Some(CODE)).await.unwrap();
        preflight.review(&at).await.unwrap();
        assert_eq!(
            preflight.findings,
            vec![format!(
                "open filing prerequisite {prerequisite}: client signs"
            )]
        );
        let host = server.uri();
        assert_eq!(
            check(Some(&host), Some(CODE), &pdf, submission).await,
            ExitCode::FAILURE
        );
        let misnamed = dir.path().join("motion.pdf");
        std::fs::copy(&pdf, &misnamed).unwrap();
        assert!(read_filing(&misnamed, submission)
            .unwrap()
            .findings
            .iter()
            .any(|finding| finding.starts_with("C004")));
    }

    /// A dated acceptance files its stamped copy against the submitted version
    /// the transaction already names, and records every fact the notice reports.
    #[tokio::test]
    async fn an_acceptance_files_its_copy_against_the_recorded_submission() {
        let (server, _login, files, door) = matter().await;
        let host = server.uri();
        let (submitted, conformed) = (Uuid::new_v4(), Uuid::new_v4());
        let answer = crate::projects::test_login::answer;
        let version = json!({"version": 1, "asset_id": conformed, "created_at": "2026-10-05T12:00:00Z",
            "sha256": "0".repeat(64), "size_bytes": 10});
        let stored =
            json!({"kind": "filing", "visibility": "internal", "current_version": version});
        answer(
            &server,
            "POST",
            &door.replace("/efilings", "/documents"),
            200,
            stored,
        )
        .await;
        let row = json!({"transaction_id": "EX-20261005-0042", "status": "accepted",
            "submitted_document_id": submitted});
        answer(&server, "GET", &door, 200, json!([row])).await;
        answer(&server, "POST", &door, 200, row).await;
        let email = files.path().join("accepted.eml");
        let overrides = Overrides {
            fee_receipt: Some(Uuid::new_v4()),
            party_service: vec![PartyService {
                party: "Sample Party".into(),
                served: true,
            }],
            portal_transaction: Some("EX-20261005-0042".into()),
            ..Overrides::default()
        };
        record_email(Some(&host), Some(CODE), &email, overrides)
            .await
            .unwrap();
        let pdf = files.path().join("stamped.pdf");
        let dated = Overrides {
            filed_on: Some("2026-10-05".into()),
            ..Overrides::default()
        };
        let paired = pair_file(
            Some(&host),
            Some(CODE),
            &pdf,
            Some("EX-20261005-0042"),
            None,
            dated,
        );
        paired.await.unwrap();
        let named = Overrides {
            filed_on: Some("2026-10-05".into()),
            submitted: Some(submitted),
            ..Overrides::default()
        };
        let key = Some("EX-20261005-0042");
        pair_file(Some(&host), Some(CODE), &pdf, key, None, named)
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let posted: Vec<Value> = requests
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| request.body_json().unwrap())
            .collect();
        assert_eq!(posted.len(), 6);
        assert!(posted[3].get("submitted_document_id").is_none());
        assert_eq!(posted[5]["submitted_document_id"], json!(submitted));
        assert_eq!(
            posted[0]["metadata"]["submitted_document_id"],
            json!(submitted)
        );
        assert_eq!(posted[1]["conformed_document_id"], json!(conformed));
        assert_eq!(posted[1]["filed_on"], "2026-10-05");
        assert_eq!(
            posted[2]["metadata"]["submitted_document_id"],
            json!(submitted)
        );

        let missing = files.path().join("absent.pdf");
        let dated = Overrides {
            filed_on: Some("2026-10-05".into()),
            ..Overrides::default()
        };
        let error = pair_file(None, None, &missing, Some("EX-1"), None, dated)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), format!("read {}", missing.display()));
    }

    /// A rejection still records when the case's other transactions cannot be
    /// read, and an unreachable door names what was attempted.
    #[tokio::test]
    async fn a_failed_companion_read_does_not_undo_a_recorded_rejection() {
        let (server, _login, files, door) = matter().await;
        let host = server.uri();
        let stored = json!({"status": "rejected", "case_number": "24-0001"});
        crate::projects::test_login::answer(&server, "POST", &door, 200, stored).await;
        let email = files.path().join("rejected.eml");
        let kept = record_email(Some(&host), Some(CODE), &email, Overrides::default()).await;
        assert_eq!(kept.unwrap()["status"], "rejected");
        let rows =
            json!([{"transaction_id": "EX-9", "case_number": "24-0001", "status": "submitted"}]);
        crate::projects::test_login::answer(&server, "GET", &door, 200, rows).await;
        let kept = record_email(Some(&host), Some(CODE), &email, Overrides::default()).await;
        assert_eq!(kept.unwrap()["status"], "rejected");
        // Nor is a Deadline completed on a filing the site did not accept.
        let at = coordinates(Some(&host), Some(CODE)).await.unwrap();
        let body = json!({"transaction_id": "EX-1", "status": "accepted"});
        let deadline = Some(Uuid::from_u128(1));
        let error = record_filing(&at, &body, deadline, true).await.unwrap_err();
        assert!(error.to_string().contains("did not confirm"), "{error}");
        let request = reqwest::Client::new().get("http://127.0.0.1:1");
        let error = call(request, "list").await.unwrap_err();
        assert_eq!(error.to_string(), "list e-filing transaction");
    }

    #[test]
    fn local_filing_reads_name_the_file_and_the_portal_scope_must_match() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026.12.09_declaration.pdf");
        crate::projects::packet::fixtures::Pdf::new()
            .page(&[(72.0, 72.0, "DECLARATION")])
            .write(&path);
        assert_eq!(super::files(&[path]), ExitCode::SUCCESS);
        let folder = [dir.path().to_path_buf()];
        assert_eq!(super::files(&folder), ExitCode::FAILURE);
        let submission = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let error = read_filing(&folder[0], submission).err().unwrap();
        assert_eq!(error.to_string(), format!("read {}", folder[0].display()));
        assert_eq!(
            super::dated_line("Served on: December 9"),
            Some("December 9")
        );

        let row = json!({"court": "Sample Court", "efsp": " "});
        let scope = |court: &str| Overrides {
            court: Some(court.into()),
            efsp: Some("Sample EFSP".into()),
            ..Overrides::default()
        };
        assert!(require_same_portal_scope(Some(&row), &scope("sample court")).is_ok());
        assert!(require_same_portal_scope(Some(&row), &scope("Other Court")).is_err());
        assert!(require_same_portal_scope(None, &scope("Other Court")).is_ok());
        assert!(require_same_portal_scope(Some(&row), &Overrides::default()).is_ok());
        assert!(verify_portal_transaction("EX-1", Some(" ")).is_err());
        let unread = crate::document_read::pdf_pages(b"not a PDF").unwrap_err();
        assert!(unread.to_string().starts_with("extract PDF text: "));
    }
}
