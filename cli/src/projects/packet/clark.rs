//! Evidence for Clark County initial filings, kept with the private Filing Packet.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Manifest, Paper, Stage};

pub const COURT: &str = "wa-clark-superior";
const INSTRUCTIONS: &str = "https://clark.wa.gov/clerk/electronic-filing-superior-court";
pub(super) const EVIDENCE: &str = ".clark-filing";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NewCase {
    pub cover_sheet: PathBuf,
    pub initiating_paper: PathBuf,
    pub confidential_information: Option<PathBuf>,
    #[serde(default)]
    pub confidential_information_required: bool,
    pub intake_email: Option<String>,
    pub fee_receipt: Option<Uuid>,
    pub cause_number_notice: Option<String>,
    pub initial_papers: BTreeSet<String>,
    pub service_papers: BTreeSet<String>,
    #[serde(default)]
    pub hearings: Vec<Setting>,
    pub hearing_notice: Option<String>,
    pub emergency_presentation: Option<String>,
    pub waiver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub requested: DateTime<Utc>,
    pub request: String,
    pub confirmation: Option<Confirmation>,
    pub continuance: Option<String>,
    #[serde(default)]
    pub deadlines: Vec<DependentDeadline>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub at: DateTime<Utc>,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DependentDeadline {
    pub task: String,
    pub owner: String,
    pub trigger: String,
    pub authority: String,
    pub due_pacific: NaiveDate,
}

impl NewCase {
    pub(super) fn validate(&self, manifest: &Manifest) -> Result<()> {
        ensure!(
            manifest.court.as_deref() == Some(COURT),
            "new_case requires court: {COURT}"
        );
        ensure!(
            !self.service_papers.is_empty() && self.service_papers.is_subset(&self.initial_papers),
            "name the initial papers and the required subset for initial service"
        );
        ensure!(
            self.initial_papers.iter().all(|title| !title.is_empty()
                && title.bytes().all(|byte| byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || byte == b'-')),
            "initial_papers must be kebab-case paper titles"
        );
        if let Some(title) = &self.hearing_notice {
            ensure!(
                self.service_papers.contains(title),
                "include the required hearing notice in service_papers"
            );
        }
        for (index, setting) in self.hearings.iter().enumerate() {
            ensure!(
                present(Some(&setting.request)),
                "a hearing request needs evidence"
            );
            if index > 0 {
                ensure!(present(setting.continuance.as_deref()) &&
                    self.hearings[index - 1].confirmation.is_some(),
                    "a replacement setting needs continuance evidence and the previous confirmed setting");
            }
            if let Some(confirmation) = &setting.confirmation {
                ensure!(
                    present(Some(&confirmation.evidence)),
                    "court confirmation needs evidence"
                );
            }
            for deadline in &setting.deadlines {
                ensure!(
                    [
                        &deadline.task,
                        &deadline.owner,
                        &deadline.trigger,
                        &deadline.authority
                    ]
                    .iter()
                    .all(|value| !value.trim().is_empty()),
                    "each dependent deadline needs a task, owner, trigger, and authority"
                );
            }
        }
        Ok(())
    }

    pub(super) fn require_number<'a>(&self, manifest: &'a Manifest) -> Result<&'a str> {
        ensure!(
            present(self.intake_email.as_deref())
                && self.fee_receipt.is_some()
                && present(self.cause_number_notice.as_deref()),
            "record the sent intake email, fee receipt and clerk's cause-number notice first"
        );
        manifest
            .case_number()
            .context("record the cause number assigned by the Clerk")
    }

    fn draft(&self, folder: &Path, to: &str) -> Result<String> {
        ensure!(
            to.ends_with("@clark.wa.gov") && !to.chars().any(char::is_whitespace),
            "use the new-case mailbox listed in the Clerk's instructions"
        );
        let mut attachments = vec![&self.cover_sheet, &self.initiating_paper];
        if let Some(path) = &self.confidential_information {
            attachments.push(path);
        } else {
            ensure!(
                !self.confidential_information_required,
                "attach the Confidential Information Form"
            );
        }
        let attachments = attachments
            .into_iter()
            .map(|path| packet_path(folder, path))
            .collect::<Result<Vec<_>>>()?;
        Ok(format!(
            "Clerk instructions: {INSTRUCTIONS}\nTo: {to}\nSubject: New Superior Court case for electronic filing\n\n             Clerk's Office,\n\nPlease open a new case for electronic filing. The intake papers are attached.              Please advise how to pay the filing fee and confirm the assigned cause number.\n\nAttachments for review:\n{}",
            attachments.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("\n")
        ))
    }
}

fn present(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

fn packet_path(folder: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_))),
        "use a relative path inside the Court Paper Folder"
    );
    let path = folder.join(path).canonicalize()?;
    ensure!(
        path.starts_with(folder) && path.is_file(),
        "expected a file inside the Court Paper Folder"
    );
    Ok(path)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    paper: String,
    submitted: PathBuf,
    submitted_sha256: String,
    submitted_asset: Uuid,
    email_sha256: String,
    disposition: Disposition,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    Rejected,
    Accepted {
        returned: PathBuf,
        sha256: String,
        filed_on: NaiveDate,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Review {
    counsel: String,
    page: u32,
    sha256: String,
    signed: bool,
    hearing: Option<DateTime<Utc>>,
}

fn evidence_file(folder: &Path, receipt: &str, kind: &str) -> Result<PathBuf> {
    ensure!(
        receipt.len() == 64 && receipt.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "expected the receipt's 64-character SHA-256"
    );
    Ok(folder.join(EVIDENCE).join(format!("{receipt}.{kind}.yaml")))
}

fn save_once<T>(path: &Path, record: &T) -> Result<()>
where
    T: Serialize + serde::de::DeserializeOwned + PartialEq,
{
    let directory = path.parent().context("evidence file has no parent")?;
    std::fs::create_dir_all(directory)?;
    let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
    tmp.write_all(serde_yaml::to_string(record)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let previous: T = serde_yaml::from_slice(&std::fs::read(path)?)?;
            ensure!(
                &previous == record,
                "evidence already exists with different details"
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn receipts(folder: &Path) -> Result<BTreeMap<String, Receipt>> {
    let entries = match std::fs::read_dir(folder.join(EVIDENCE)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let mut receipts = BTreeMap::new();
    for entry in entries {
        let path = entry?.path();
        if let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".receipt.yaml"))
        {
            receipts.insert(
                id.to_string(),
                serde_yaml::from_slice(&std::fs::read(&path)?)
                    .with_context(|| format!("read {}", path.display()))?,
            );
        }
    }
    Ok(receipts)
}

fn read_pdf(folder: &Path, path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(packet_path(folder, path)?)?
        .take((pdf::DEFAULT_MAX_PDF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    pdf::validate_pdf(&bytes)?;
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> String {
    model::documents::sha256_hex(bytes)
}

#[derive(clap::Args)]
pub struct RecordArgs {
    /// Saved original clerk email, with its attachment for an acceptance.
    pub email: PathBuf,
    /// Numbered PDF as uploaded, relative to the Court Paper Folder.
    #[arg(long)]
    pub submitted: PathBuf,
    /// Asset ID of the uploaded revision in Navigator.
    #[arg(long)]
    pub submitted_asset: Uuid,
    /// Kept court-returned PDF, relative to the Court Paper Folder.
    #[arg(long, requires = "filed_on", conflicts_with = "rejected")]
    pub returned: Option<PathBuf>,
    /// Court-filed date read back from the acceptance.
    #[arg(long, requires = "returned")]
    pub filed_on: Option<NaiveDate>,
    /// The clerk explicitly rejected this submission.
    #[arg(long, conflicts_with = "returned")]
    pub rejected: bool,
}

fn prepare_receipt(
    folder: &Path,
    manifest: &Manifest,
    args: &RecordArgs,
) -> Result<(String, Receipt)> {
    let case = manifest.new_case()?;
    let number = case.require_number(manifest)?;
    let name = args
        .submitted
        .file_name()
        .and_then(|name| name.to_str())
        .context("invalid submitted filename")?;
    let paper = super::title_of(name);
    ensure!(
        case.initial_papers.contains(&paper),
        "{paper} is not an initial paper"
    );
    let bytes = read_pdf(folder, &args.submitted)?;
    let text = crate::document_read::pdf_pages(&bytes).context("read submitted caption")?;
    ensure!(
        text.first()
            .is_some_and(|page| page.split_whitespace().any(|token| token == number)),
        "the submitted first page must show the assigned cause number {number}"
    );
    let raw = std::fs::read(&args.email)?;
    let message = mail_parser::MessageParser::default()
        .parse(&raw)
        .context("read the original clerk email")?;
    let disposition = match (&args.returned, args.filed_on, args.rejected) {
        (Some(path), Some(filed_on), false) => {
            let bytes = read_pdf(folder, path)?;
            ensure!(
                message
                    .attachments()
                    .any(|part| part.decoded().as_ref() == bytes),
                "the returned PDF must match an attachment in the original clerk email"
            );
            Disposition::Accepted {
                returned: path.clone(),
                sha256: digest(&bytes),
                filed_on,
            }
        }
        (None, None, true) => Disposition::Rejected,
        _ => bail!("record --rejected or provide --returned with --filed-on"),
    };
    let id = message.message_id().map_or(raw.as_slice(), str::as_bytes);
    Ok((
        digest(id),
        Receipt {
            paper,
            submitted: args.submitted.clone(),
            submitted_sha256: digest(&bytes),
            submitted_asset: args.submitted_asset,
            email_sha256: digest(&raw),
            disposition,
        },
    ))
}

pub async fn record(folder: &Path, args: &RecordArgs, host: Option<&str>) -> ExitCode {
    super::finish(
        "clark record",
        async {
            let folder = super::resolve_folder(folder)?;
            let manifest = Manifest::read(&folder)?;
            let (id, receipt) = prepare_receipt(&folder, &manifest, args)?;
            let case = manifest.new_case()?.require_number(&manifest)?;
            save_once(&evidence_file(&folder, &id, "receipt")?, &receipt)?;
            let returned = match &receipt.disposition {
                Disposition::Accepted {
                    returned,
                    filed_on,
                    sha256,
                } => {
                    let bytes = read_pdf(&folder, returned)?;
                    ensure!(
                        digest(&bytes) == *sha256,
                        "returned PDF changed after receipt read-back"
                    );
                    Some((bytes, *filed_on))
                }
                Disposition::Rejected => None,
            };
            let row = super::super::efiling::record_clark_receipt(
                host,
                &id,
                case,
                receipt.submitted_asset,
                &receipt.submitted_sha256,
                returned,
            )
            .await?;
            let linked = serde_json::from_value::<Transaction>(row.clone())?;
            save_once(&evidence_file(&folder, &id, "transaction")?, &linked)?;
            println!("{id} {}", serde_json::to_string(&row)?);
            Ok(ExitCode::SUCCESS)
        }
        .await,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Transaction {
    conformed_document_id: Option<Uuid>,
}

fn transaction(folder: &Path, id: &str) -> Result<Transaction> {
    Ok(serde_yaml::from_slice(&std::fs::read(evidence_file(
        folder,
        id,
        "transaction",
    )?)?)?)
}

#[derive(clap::Args)]
pub struct ReviewArgs {
    /// Receipt ID printed by packet clark record.
    pub receipt: String,
    /// One-based signature page in the court-returned PDF.
    #[arg(long)]
    pub page: u32,
    /// Time shown on the returned hearing notice, with an explicit UTC offset.
    #[arg(long)]
    pub hearing: Option<DateTime<Utc>>,
    /// Counsel who inspected the returned page.
    #[arg(long, requires = "reviewed_sha256")]
    pub counsel: Option<String>,
    /// Exact SHA-256 printed for the returned file during review.
    #[arg(long, requires = "counsel")]
    pub reviewed_sha256: Option<String>,
    /// Counsel saw a signature on the returned page.
    #[arg(long, requires = "counsel", conflicts_with = "unsigned")]
    pub signed: bool,
    /// Counsel found the returned page unsigned.
    #[arg(long, requires = "counsel", conflicts_with = "signed")]
    pub unsigned: bool,
}

fn review(folder: &Path, args: &ReviewArgs) -> Result<()> {
    let records = receipts(folder)?;
    let receipt = records.get(&args.receipt).context("unknown receipt")?;
    let Disposition::Accepted {
        returned, sha256, ..
    } = &receipt.disposition
    else {
        bail!("a rejected submission has no court-returned copy to review");
    };
    transaction(folder, &args.receipt).context("record the linked E-Filing Transaction first")?;
    let returned_bytes = read_pdf(folder, returned)?;
    let submitted_bytes = read_pdf(folder, &receipt.submitted)?;
    ensure!(
        digest(&returned_bytes) == *sha256 && digest(&submitted_bytes) == receipt.submitted_sha256,
        "a PDF changed since this receipt was recorded"
    );
    let pdf = lopdf::Document::load_mem(&returned_bytes)?;
    ensure!(
        pdf.get_pages().contains_key(&args.page),
        "the returned PDF has no page {}",
        args.page
    );
    if let Some(counsel) = &args.counsel {
        ensure!(
            present(Some(counsel)) && (args.signed || args.unsigned),
            "record counsel and either --signed or --unsigned after visual review"
        );
        ensure!(
            args.reviewed_sha256.as_ref() == Some(sha256),
            "the reviewed SHA-256 does not match the returned PDF"
        );
        return save_once(
            &evidence_file(folder, &args.receipt, "review")?,
            &Review {
                counsel: counsel.clone(),
                page: args.page,
                sha256: sha256.clone(),
                signed: args.signed,
                hearing: args.hearing,
            },
        );
    }
    let submitted = packet_path(folder, &receipt.submitted)?;
    let returned = packet_path(folder, returned)?;
    let hearing = args
        .hearing
        .map_or_else(|| "No hearing time supplied".into(), pacific);
    // The packet viewer is local to the private documents directory.
    let source = |path: &Path| {
        let url = reqwest::Url::from_file_path(path)
            .expect("invariant: packet_path returns a canonical, absolute path");
        super::view::escape(url.as_str())
    };
    let target = folder.join(EVIDENCE).join("review.html");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Review court return</title>         <style>main{{display:flex;gap:1rem}}section{{flex:1}}iframe{{width:100%;height:75vh;border:1px solid}}</style>         <h1>Review court return</h1><p>{hearing}</p><p>Returned SHA-256 {sha256}</p><main>         <section><h2>Submitted</h2><iframe title=\"Submitted PDF\" src=\"{}\"></iframe></section>         <section><h2>Court return, page {page}</h2><iframe title=\"Court-returned PDF\" src=\"{}#page={page}\"></iframe></section>         </main></html>", source(&submitted), source(&returned), page = args.page
    );
    crate::files::write(&target, page)?;
    println!(
        "Open {} and inspect the returned signature on page {}. SHA-256 {sha256}",
        target.display(),
        args.page
    );
    Ok(())
}

#[must_use]
pub fn run_review(folder: &Path, args: &ReviewArgs) -> ExitCode {
    super::finish(
        "clark review",
        (|| {
            let folder = super::resolve_folder(folder)?;
            Manifest::read(&folder)?.new_case()?;
            review(&folder, args)?;
            Ok(ExitCode::SUCCESS)
        })(),
    )
}

fn pacific(time: DateTime<Utc>) -> String {
    time.with_timezone(&chrono_tz::America::Los_Angeles)
        .format("%Y-%m-%d %H:%M %Z")
        .to_string()
}

#[must_use]
pub fn intake(folder: &Path, to: &str) -> ExitCode {
    super::finish(
        "clark intake",
        (|| {
            let folder = super::resolve_folder(folder)?;
            let manifest = Manifest::read(&folder)?;
            println!("{}", manifest.new_case()?.draft(&folder, to)?);
            Ok(ExitCode::SUCCESS)
        })(),
    )
}

pub async fn status(folder: &Path, host: Option<&str>) -> ExitCode {
    super::finish(
        "clark status",
        async {
            let folder = super::resolve_folder(folder)?;
            let manifest = Manifest::read(&folder)?;
            let case = manifest.new_case()?;
            println!("Clerk instructions: {INSTRUCTIONS}");
            println!(
                "Intake email: {}\nFee receipt: {}\nCause number: {}",
                case.intake_email.as_deref().unwrap_or("pending"),
                case.fee_receipt
                    .map_or_else(|| "pending".into(), |id| id.to_string()),
                manifest.case_number().unwrap_or("pending")
            );
            if let Some(evidence) = &case.cause_number_notice {
                println!("Cause-number notice: {evidence}");
            }
            print_receipts(&folder, case)?;
            print_settings(case);
            print_service(&folder, &manifest, host).await?;
            Ok(ExitCode::SUCCESS)
        }
        .await,
    )
}

fn print_receipts(folder: &Path, case: &NewCase) -> Result<()> {
    let records = receipts(folder)?;
    for paper in &case.initial_papers {
        let mut accepted = false;
        for (id, receipt) in records
            .iter()
            .filter(|(_, receipt)| &receipt.paper == paper)
        {
            let status = if transaction(folder, id).is_err() {
                "pending transaction"
            } else if receipt.disposition == Disposition::Rejected {
                "rejected"
            } else {
                accepted = true;
                "accepted"
            };
            println!("{paper} · {id} · {status}");
        }
        if !accepted {
            println!("{paper} · awaiting accepted receipt");
        }
    }
    Ok(())
}

fn print_settings(case: &NewCase) {
    if case.hearings.is_empty() {
        println!("Hearing request: pending");
    }
    for (index, setting) in case.hearings.iter().enumerate() {
        let confirmed = setting.confirmation.is_some();
        println!(
            "Requested setting {}: {} · {}",
            index + 1,
            pacific(setting.requested),
            setting.request
        );
        if let Some(confirmation) = &setting.confirmation {
            println!(
                "Court confirmation: {} · {}",
                pacific(confirmation.at),
                confirmation.evidence
            );
        } else {
            println!("Court confirmation: pending");
        }
        if let Some(continuance) = &setting.continuance {
            println!("Continuance: {continuance}");
        }
        let status = if index + 1 < case.hearings.len() {
            "prior confirmed setting"
        } else if confirmed {
            "proposed for counsel review"
        } else {
            "awaiting confirmation"
        };
        for deadline in &setting.deadlines {
            println!(
                "{} · {status} · owner {} · trigger {} · authority {} · {} Pacific",
                deadline.task,
                deadline.owner,
                deadline.trigger,
                deadline.authority,
                deadline.due_pacific
            );
        }
    }
    println!(
        "Emergency presentation: {}",
        case.emergency_presentation
            .as_deref()
            .unwrap_or("no evidence")
    );
    println!(
        "Waiver: {}",
        case.waiver.as_deref().unwrap_or("no evidence")
    );
}

pub(super) fn service_papers(folder: &Path, case: &NewCase) -> Result<Vec<(Paper, Uuid)>> {
    let records = receipts(folder)?;
    case.service_papers
        .iter()
        .map(|paper| {
            let mut approved = Vec::new();
            for (id, receipt) in records
                .iter()
                .filter(|(_, receipt)| &receipt.paper == paper)
            {
                let Disposition::Accepted {
                    returned, sha256, ..
                } = &receipt.disposition
                else {
                    continue;
                };
                let path = evidence_file(folder, id, "review")?;
                let raw = match std::fs::read(&path) {
                    Ok(raw) => raw,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                };
                let review: Review = serde_yaml::from_slice(&raw)?;
                if review.signed && review.sha256 == *sha256 {
                    approved.push((id, returned, sha256, review));
                }
            }
            let [(id, returned, sha256, review)] = approved.as_slice() else {
                bail!("{paper} requires exactly one approved court-returned version");
            };
            if case.hearing_notice.as_ref() == Some(paper) || review.hearing.is_some() {
                let confirmed = case
                    .hearings
                    .last()
                    .and_then(|setting| setting.confirmation.as_ref());
                ensure!(
                    confirmed.is_some_and(|confirmation| review.hearing == Some(confirmation.at)),
                    "{paper} must show the current confirmed hearing"
                );
            }
            ensure!(
                digest(&read_pdf(folder, returned)?) == **sha256,
                "approved court return changed for {paper}"
            );
            let asset = transaction(folder, id)?
                .conformed_document_id
                .context("the E-Filing Transaction must name the court-returned Asset")?;
            Ok((
                Paper {
                    stage: Stage::FileReady,
                    path: packet_path(folder, returned)?,
                    title: paper.clone(),
                },
                asset,
            ))
        })
        .collect()
}

async fn print_service(folder: &Path, manifest: &Manifest, host: Option<&str>) -> Result<()> {
    let case = manifest.new_case()?;
    let approved = match service_papers(folder, case) {
        Ok(papers) => papers,
        Err(error) => {
            println!("Completed service: pending · {error}");
            return Ok(());
        }
    };
    let papers = approved.iter().map(|(paper, _)| paper).collect::<Vec<_>>();
    let matrix = super::serve::matrix(manifest, &papers)?;
    if matrix.rows.is_empty() {
        println!("Completed service: pending · add recipients");
        return Ok(());
    }
    let records = super::super::service::records(host, None).await?;
    let records = records.as_array().context("expected Service records")?;
    for row in matrix.rows {
        for (column, deliveries) in row.cells.iter().enumerate() {
            let (paper, asset) = &approved[column];
            for delivery in deliveries {
                let matching = records.iter().find(|record| {
                    record["document_id"]
                        .as_str()
                        .and_then(|value| Uuid::parse_str(value).ok())
                        == Some(*asset)
                        && record["recipient"].as_str() == Some(&row.recipient)
                        && record["counsel_for"]
                            .as_str()
                            .filter(|value| !value.is_empty())
                            == row.counsel_for.as_deref()
                        && record["method"].as_str() == Some(delivery.method.as_str())
                        && record["address"].as_str() == Some(&delivery.address)
                });
                let delivered = matching
                    .and_then(|record| record["served_on"].as_str())
                    .unwrap_or("pending");
                println!(
                    "Completed service · {} · {} · {} · {delivered}",
                    row.recipient,
                    row.role.as_deref().unwrap_or("capacity unspecified"),
                    paper.title
                );
            }
        }
    }
    Ok(())
}

/// Hand cited dates to the existing court-date review queue.
pub async fn queue_dates(folder: &Path, file: &Path, host: Option<&str>) -> ExitCode {
    super::finish(
        "clark queue-dates",
        async {
            let folder = super::resolve_folder(folder)?;
            let manifest = Manifest::read(&folder)?;
            let case = manifest.new_case()?;
            let rows = checked_proposals(case, serde_json::from_slice(&std::fs::read(file)?)?)?;
            let queued = crate::projects::deadline_review::queue(host, None, rows).await?;
            println!("{queued}");
            Ok(ExitCode::SUCCESS)
        }
        .await,
    )
}

fn checked_proposals(case: &NewCase, input: serde_json::Value) -> Result<Vec<serde_json::Value>> {
    let setting = case
        .hearings
        .last()
        .context("record the hearing request first")?;
    let confirmation = setting
        .confirmation
        .as_ref()
        .context("await court confirmation before queuing dates")?;
    let rows = match input {
        serde_json::Value::Array(rows) => rows,
        row => vec![row],
    };
    for row in &rows {
        let draft = &row["draft"];
        if draft["category"] == "hearing" {
            let due: DateTime<Utc> = serde_json::from_value(draft["due_at"].clone())?;
            ensure!(due == confirmation.at, "propose the confirmed hearing time");
            ensure!(
                case.hearings.len() < 2 || !row["target_deadline_id"].is_null(),
                "target the existing hearing Deadline when proposing a continuance"
            );
        } else {
            let title = draft["title"]
                .as_str()
                .context("a dependent proposal needs a title")?;
            let date: NaiveDate = serde_json::from_value(draft["due_on"].clone())?;
            ensure!(
                setting
                    .deadlines
                    .iter()
                    .any(|deadline| deadline.task == title && deadline.due_pacific == date),
                "a dependent proposal must match a task and Pacific date in the confirmed setting"
            );
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::Pdf;
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use serde_json::json;

    const CLERK_MAILBOX: &str = "newcase@clark.wa.gov"; // pii-scan: allow synthetic court mailbox

    fn manifest() -> Manifest {
        serde_yaml::from_str(
            "court: wa-clark-superior
case_number: '00-0-00000-00'
new_case:
  cover_sheet: cover.pdf
  initiating_paper: petition.pdf
  intake_email: intake-message
  fee_receipt: 00000000-0000-4000-8000-000000000001
  cause_number_notice: clerk-assignment
  initial_papers: [petition, summons]
  service_papers: [petition, summons]",
        )
        .unwrap()
    }

    fn paper(text: &str) -> Pdf {
        Pdf::new().page(&[(72.0, 200.0, "No. 00-0-00000-00"), (72.0, 230.0, text)])
    }

    fn receipt(
        folder: &Path,
        manifest: &Manifest,
        id: &str,
        submitted: &str,
        returned: Option<(&str, &Pdf)>,
    ) -> (String, Receipt) {
        let email = folder.join(format!("{id}.eml"));
        let head = format!("From: clerk@example.test\r\nMessage-ID: <{id}@example.test>\r\n");
        let text = if let Some((path, returned)) = returned {
            returned.write(&folder.join(path));
            let base64 = STANDARD.encode(std::fs::read(folder.join(path)).unwrap());
            let encoded = base64
                .as_bytes()
                .chunks(76)
                .map(|line| std::str::from_utf8(line).unwrap())
                .collect::<Vec<_>>()
                .join("\r\n");
            [
                head.as_str(),
                "MIME-Version: 1.0\r\n",
                "Content-Type: multipart/mixed; boundary=synthetic-receipt\r\n\r\n",
                "--synthetic-receipt\r\nContent-Type: text/plain\r\n\r\nAccepted\r\n\r\n",
                "--synthetic-receipt\r\nContent-Type: application/pdf; name=copy.pdf\r\n",
                "Content-Disposition: attachment; filename=copy.pdf\r\n",
                "Content-Transfer-Encoding: base64\r\n\r\n",
                &encoded,
                "\r\n\r\n--synthetic-receipt--\r\n",
            ]
            .concat()
        } else {
            format!("{head}\r\nSubmission rejected\r\n")
        };
        std::fs::write(&email, text).unwrap();
        let args = RecordArgs {
            email,
            submitted: submitted.into(),
            submitted_asset: Uuid::now_v7(),
            returned: returned.map(|(path, _)| path.into()),
            filed_on: returned.map(|_| "2027-02-10".parse().unwrap()),
            rejected: returned.is_none(),
        };
        let (id, receipt) = prepare_receipt(folder, manifest, &args).unwrap();
        save_once(&evidence_file(folder, &id, "receipt").unwrap(), &receipt).unwrap();
        save_once(
            &evidence_file(folder, &id, "transaction").unwrap(),
            &json!({"conformed_document_id": args.returned.map(|_| Uuid::now_v7())}),
        )
        .unwrap();
        (id, receipt)
    }

    /// The digest of the court's copy that an accepted receipt records.
    fn accepted_sha256(receipt: &Receipt) -> String {
        let disposition = serde_json::to_value(&receipt.disposition).unwrap();
        let recorded = disposition.pointer("/accepted/sha256").unwrap();
        recorded.as_str().unwrap().to_owned()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn initial_service_assembles_only_reviewed_returns_and_preserves_the_first_assembly() {
        use model::project_service::ServiceMethod;

        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().canonicalize().unwrap();
        let mut manifest = manifest();
        manifest.recipients.push(super::super::Recipient {
            name: "Synthetic Recipient".into(),
            role: Some("party".into()),
            counsel_for: None,
            method: ServiceMethod::Personal,
            address: "Synthetic Delivery Address".into(),
            papers: vec![],
        });
        let mut partly = manifest.recipients[0].clone();
        partly.name = "Synthetic Petition Recipient".into();
        partly.papers = vec!["petition".into()];
        manifest.recipients.push(partly);
        std::fs::write(
            folder.join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let assembly = folder.join(EVIDENCE).join("assembly");
        let run_service = || {
            super::super::serve::run(super::super::serve::Request {
                folder: &folder,
                dry_run: true,
                served_on: None,
                out: Some(&assembly),
                host: None,
            })
        };
        assert_ne!(run_service().await, ExitCode::SUCCESS);
        assert!(!assembly.exists());

        for title in ["petition", "summons"] {
            let submitted = format!("{title}.pdf");
            let returned = format!("returned-{title}.pdf");
            paper("Submitted").write(&folder.join(&submitted));
            let (id, saved) = receipt(
                &folder,
                &manifest,
                title,
                &submitted,
                Some((&returned, &paper("Court returned"))),
            );
            let sha256 = accepted_sha256(&saved);
            let mut args = ReviewArgs {
                receipt: id,
                page: 1,
                counsel: None,
                reviewed_sha256: None,
                signed: false,
                unsigned: false,
                hearing: None,
            };
            assert_eq!(run_review(&folder, &args), ExitCode::SUCCESS);
            let review =
                std::fs::read_to_string(folder.join(EVIDENCE).join("review.html")).unwrap();
            assert!(review.contains(&sha256));
            assert!(review.contains(&format!("{returned}#page=1")));

            args.counsel = Some("Synthetic Reviewer".into());
            args.signed = true;
            args.reviewed_sha256 = Some("unreviewed".into());
            assert_ne!(run_review(&folder, &args), ExitCode::SUCCESS);
            args.reviewed_sha256 = Some(sha256);
            assert_eq!(run_review(&folder, &args), ExitCode::SUCCESS);
        }
        assert_eq!(run_service().await, ExitCode::SUCCESS);
        for title in ["petition", "summons"] {
            let delivered = assembly.join(format!("recipient-1/{title}.pdf"));
            assert_eq!(
                std::fs::read(delivered).unwrap(),
                std::fs::read(folder.join(format!("returned-{title}.pdf"))).unwrap()
            );
        }
        assert!(assembly.join("recipient-2/petition.pdf").is_file());
        assert!(!assembly.join("recipient-2/summons.pdf").exists());
        let first = assembly.join("recipient-1/petition.pdf");
        let original = std::fs::read(&first).unwrap();
        assert_ne!(run_service().await, ExitCode::SUCCESS);
        assert_eq!(std::fs::read(first).unwrap(), original);

        // The packet page reads the same approved returns.
        let page = super::super::view::render(&folder).unwrap();
        assert!(page.contains("Synthetic Recipient"));

        // One recipient at two addresses is assembled only once resolved.
        let mut elsewhere = manifest.recipients[0].clone();
        elsewhere.address = "Synthetic Second Address".into();
        elsewhere.papers = vec!["petition".into()];
        manifest.recipients.push(elsewhere);
        let contents = serde_yaml::to_string(&manifest).unwrap();
        std::fs::write(folder.join(super::super::MANIFEST), contents).unwrap();
        let second = folder.join(EVIDENCE).join("second-assembly");
        let request = |out| super::super::serve::Request {
            folder: &folder,
            dry_run: true,
            served_on: None,
            out,
            host: None,
        };
        let conflicted = super::super::serve::run(request(Some(second.as_path()))).await;
        assert_ne!(conflicted, ExitCode::SUCCESS);
        assert!(!second.exists());
        let reported = super::super::serve::run(request(None)).await;
        assert_eq!(reported, ExitCode::SUCCESS);
    }

    #[test]
    fn the_packet_path_refuses_symlinks_and_parent_references_outside_the_packet() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("packet");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.canonicalize().unwrap();
        paper("Outside packet").write(&directory.path().join("outside.pdf"));
        std::os::unix::fs::symlink(
            directory.path().join("outside.pdf"),
            folder.join("alias.pdf"),
        )
        .unwrap();

        assert!(packet_path(&folder, Path::new("../outside.pdf"))
            .unwrap_err()
            .to_string()
            .contains("relative path"));
        assert!(packet_path(&folder, Path::new("alias.pdf"))
            .unwrap_err()
            .to_string()
            .contains("inside the Court Paper Folder"));
    }

    #[test]
    fn two_papers_keep_independent_receipts_and_the_rejected_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let manifest = manifest();
        paper("Petition").write(&folder.join("petition.pdf"));
        paper("Summons").write(&folder.join("summons.pdf"));
        paper("Amended petition").write(&folder.join("2027.02.10_petition.pdf"));
        let (rejected_id, rejected) = receipt(&folder, &manifest, "one", "petition.pdf", None);
        let (summons_id, summons) = receipt(
            &folder,
            &manifest,
            "two",
            "summons.pdf",
            Some(("stamped-summons.pdf", &paper("Filed summons"))),
        );
        let before = receipts(&folder).unwrap();
        let (correction_id, correction) = receipt(
            &folder,
            &manifest,
            "three",
            "2027.02.10_petition.pdf",
            Some(("corrected.pdf", &paper("Filed correction"))),
        );
        for (id, item) in [(&rejected_id, &rejected), (&correction_id, &correction)] {
            save_once(&evidence_file(&folder, id, "receipt").unwrap(), item).unwrap();
        }
        let after = receipts(&folder).unwrap();
        assert_eq!(after.len(), 3);
        assert_eq!(after[&rejected_id].disposition, Disposition::Rejected);
        assert_eq!(before[&summons_id], summons);
        assert_eq!(after[&summons_id], summons);
        assert!(save_once(
            &evidence_file(&folder, &rejected_id, "receipt").unwrap(),
            &correction
        )
        .is_err());
        let unnamable = folder.join("x".repeat(300));
        assert!(save_once(&unnamable, &correction).is_err());
        let unidentified = folder.join("unidentified.eml");
        std::fs::write(
            &unidentified,
            "From: clerk@example.test\r\n\r\nRejected\r\n",
        )
        .unwrap();
        let args = RecordArgs {
            email: unidentified.clone(),
            submitted: "petition.pdf".into(),
            submitted_asset: Uuid::now_v7(),
            returned: None,
            filed_on: None,
            rejected: true,
        };
        let (id, _) = prepare_receipt(&folder, &manifest, &args).unwrap();
        assert_eq!(id, digest(&std::fs::read(unidentified).unwrap()));
    }

    #[test]
    fn service_needs_visual_review_of_the_signed_returned_version() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let mut manifest = manifest();
        manifest.new_case.as_mut().unwrap().service_papers = BTreeSet::from(["petition".into()]);
        paper("Signed staged version").write(&folder.join("petition.pdf"));
        let blank_line = paper("Filed · Signature: ______ · Printed name: Counsel");
        let (unsigned_id, _) = receipt(
            &folder,
            &manifest,
            "unsigned",
            "petition.pdf",
            Some(("unsigned.pdf", &blank_line)),
        );
        let mut review_args = ReviewArgs {
            receipt: unsigned_id,
            page: 1,
            hearing: None,
            counsel: None,
            reviewed_sha256: None,
            signed: false,
            unsigned: false,
        };
        let viewer = folder.join(EVIDENCE).join("review.html");
        std::fs::create_dir(&viewer).unwrap();
        let blocked = review(&folder, &review_args).unwrap_err();
        assert!(blocked.to_string().starts_with("write "), "{blocked}");
        std::fs::remove_dir(&viewer).unwrap();
        review(&folder, &review_args).unwrap();
        let html = std::fs::read_to_string(folder.join(EVIDENCE).join("review.html")).unwrap();
        assert!(html.contains("unsigned.pdf#page=1"));
        assert!(html.contains("petition.pdf"));
        review_args.counsel = Some("Reviewing lawyer".into());
        review_args.reviewed_sha256 =
            Some(digest(&std::fs::read(folder.join("unsigned.pdf")).unwrap()));
        review_args.unsigned = true;
        review(&folder, &review_args).unwrap();
        let case = manifest.new_case().unwrap();
        assert!(service_papers(&folder, case).is_err());

        let image_signature = paper("Filed · Signature appears in image").image(300);
        let (signed_id, _) = receipt(
            &folder,
            &manifest,
            "signed",
            "petition.pdf",
            Some(("signed.pdf", &image_signature)),
        );
        review_args.receipt = signed_id;
        review_args.unsigned = false;
        review_args.signed = true;
        assert!(
            review(&folder, &review_args).is_err(),
            "approval names the other version"
        );
        review_args.reviewed_sha256 =
            Some(digest(&std::fs::read(folder.join("signed.pdf")).unwrap()));
        review(&folder, &review_args).unwrap();
        assert_eq!(
            service_papers(&folder, case).unwrap()[0].0.path,
            folder.join("signed.pdf")
        );
        blank_line.write(&folder.join("signed.pdf"));
        assert!(
            service_papers(&folder, case).is_err(),
            "replaced bytes require another review"
        );
    }

    #[test]
    fn a_tentative_setting_and_continuance_require_separate_confirmation() {
        let mut manifest = manifest();
        let case = manifest.new_case.as_mut().unwrap();
        let first: DateTime<Utc> = "2027-02-10T09:00:00-08:00".parse().unwrap();
        let next: DateTime<Utc> = "2027-04-10T09:00:00-07:00".parse().unwrap();
        case.hearings.push(Setting {
            requested: first,
            request: "request".into(),
            confirmation: None,
            continuance: None,
            deadlines: vec![],
        });
        let hearing = |at| json!({"draft": {"category": "hearing", "due_at": at}});
        assert!(checked_proposals(case, hearing(first)).is_err());
        case.hearings[0].confirmation = Some(Confirmation {
            at: first,
            evidence: "confirmation".into(),
        });
        assert!(checked_proposals(case, hearing(first)).is_ok());
        case.hearings.push(Setting {
            requested: next,
            request: "replacement request".into(),
            confirmation: None,
            continuance: Some("continuance order".into()),
            deadlines: vec![DependentDeadline {
                task: "Serve initial process".into(),
                owner: "Assigned lawyer".into(),
                trigger: "Confirmed setting".into(),
                authority: "Filed rule".into(),
                due_pacific: "2027-04-01".parse().unwrap(),
            }],
        });
        assert!(checked_proposals(case, hearing(first)).is_err());
        case.hearings[1].confirmation = Some(Confirmation {
            at: next,
            evidence: "new confirmation".into(),
        });
        assert!(
            checked_proposals(case, hearing(next)).is_err(),
            "amend the existing Deadline"
        );
        let mut amendment = hearing(next);
        amendment["target_deadline_id"] = json!(Uuid::now_v7());
        assert!(checked_proposals(case, amendment).is_ok());
        assert!(checked_proposals(
            case,
            json!({"draft": {"title": "Serve initial process", "due_on": "2027-04-01"}})
        )
        .is_ok());
        assert_eq!(case.hearings[0].confirmation.as_ref().unwrap().at, first);
        assert_eq!(pacific(first), "2027-02-10 09:00 PST");
        assert_eq!(pacific(next), "2027-04-10 09:00 PDT");
    }

    #[test]
    fn a_new_case_names_each_piece_it_is_missing() {
        let refused = |change: &dyn Fn(&mut Manifest)| {
            let mut manifest = manifest();
            change(&mut manifest);
            let case = manifest.new_case.clone().unwrap();
            case.validate(&manifest).unwrap_err().to_string()
        };
        assert!(refused(&|m| m.court = None).contains("court: wa-clark-superior"));
        assert!(
            refused(&|m| m.new_case.as_mut().unwrap().service_papers.clear())
                .contains("required subset")
        );
        assert!(refused(&|m| {
            let case = m.new_case.as_mut().unwrap();
            case.initial_papers.insert("Bad Title".into());
        })
        .contains("kebab-case"));
        assert!(refused(&|m| {
            m.new_case.as_mut().unwrap().hearing_notice = Some("notice".into());
        })
        .contains("hearing notice"));
        let setting = |request: &str, continuance: Option<&str>, evidence: Option<&str>| Setting {
            requested: "2027-02-10T17:00:00Z".parse().unwrap(),
            request: request.into(),
            confirmation: evidence.map(|evidence| Confirmation {
                at: "2027-02-10T17:00:00Z".parse().unwrap(),
                evidence: evidence.into(),
            }),
            continuance: continuance.map(Into::into),
            deadlines: vec![],
        };
        assert!(refused(&|m| {
            m.new_case.as_mut().unwrap().hearings = vec![setting(" ", None, None)];
        })
        .contains("needs evidence"));
        assert!(refused(&|m| {
            m.new_case.as_mut().unwrap().hearings = vec![
                setting("request", None, None),
                setting("again", Some("order"), None),
            ];
        })
        .contains("replacement setting"));
        assert!(refused(&|m| {
            m.new_case.as_mut().unwrap().hearings = vec![setting("request", None, Some(" "))];
        })
        .contains("court confirmation"));
        assert!(refused(&|m| {
            let mut only = setting("request", None, Some("confirmation"));
            only.deadlines.push(DependentDeadline {
                task: "Serve".into(),
                owner: " ".into(),
                trigger: "Setting".into(),
                authority: "Rule".into(),
                due_pacific: "2027-02-01".parse().unwrap(),
            });
            m.new_case.as_mut().unwrap().hearings = vec![only];
        })
        .contains("dependent deadline"));
    }

    fn packet(manifest: &Manifest) -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().canonicalize().unwrap();
        std::fs::write(
            folder.join(super::super::MANIFEST),
            serde_yaml::to_string(manifest).unwrap(),
        )
        .unwrap();
        (directory, folder)
    }

    #[test]
    fn the_intake_draft_attaches_the_packet_papers_for_the_clerk_mailbox() {
        let mut manifest = manifest();
        let (_directory, folder) = packet(&manifest);
        paper("Cover").write(&folder.join("cover.pdf"));
        paper("Petition").write(&folder.join("petition.pdf"));
        let case = manifest.new_case.clone().unwrap();
        let draft = case.draft(&folder, CLERK_MAILBOX).unwrap();
        assert!(draft.contains(&format!("To: {CLERK_MAILBOX}")), "{draft}");
        assert!(draft.contains(&folder.join("petition.pdf").display().to_string()));
        assert!(case.draft(&folder, "someone@example.test").is_err());
        assert_eq!(intake(&folder, CLERK_MAILBOX), ExitCode::SUCCESS);
        assert_ne!(intake(&folder, "other@example.test"), ExitCode::SUCCESS);

        let required = manifest.new_case.as_mut().unwrap();
        required.confidential_information_required = true;
        let required = required.clone();
        assert!(required
            .draft(&folder, CLERK_MAILBOX)
            .unwrap_err()
            .to_string()
            .contains("Confidential Information Form"));
        let mut attached = required;
        attached.confidential_information = Some("cover.pdf".into());
        assert!(attached.draft(&folder, CLERK_MAILBOX).is_ok());
    }

    #[tokio::test]
    async fn status_reports_receipts_settings_and_pending_service() {
        let mut manifest = manifest();
        let at: DateTime<Utc> = "2027-02-10T17:00:00Z".parse().unwrap();
        let case = manifest.new_case.as_mut().unwrap();
        case.emergency_presentation = Some("presentation-evidence".into());
        case.hearings = vec![
            Setting {
                requested: at,
                request: "request".into(),
                confirmation: Some(Confirmation {
                    at,
                    evidence: "confirmation".into(),
                }),
                continuance: None,
                deadlines: vec![],
            },
            Setting {
                requested: at,
                request: "replacement".into(),
                confirmation: None,
                continuance: Some("continuance".into()),
                deadlines: vec![DependentDeadline {
                    task: "Serve".into(),
                    owner: "Lawyer".into(),
                    trigger: "Setting".into(),
                    authority: "Rule".into(),
                    due_pacific: "2027-02-01".parse().unwrap(),
                }],
            },
        ];
        let (_directory, folder) = packet(&manifest);
        paper("Petition").write(&folder.join("petition.pdf"));
        receipt(&folder, &manifest, "rejected", "petition.pdf", None);
        assert_eq!(status(&folder, None).await, ExitCode::SUCCESS);

        let mut bare = manifest.clone();
        bare.new_case.as_mut().unwrap().hearings.clear();
        let (_other, folder) = packet(&bare);
        assert_eq!(status(&folder, None).await, ExitCode::SUCCESS);
        let proposals = folder.join("proposals.json");
        std::fs::write(&proposals, "[]").unwrap();
        assert_ne!(
            queue_dates(&folder, &proposals, None).await,
            ExitCode::SUCCESS
        );
        let missing = tempfile::tempdir().unwrap();
        assert_ne!(status(missing.path(), None).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn a_rejected_receipt_is_recorded_once_against_the_submitted_asset() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_rejected_receipt_is_recorded_once_against_the_submitted_asset"
        )) {
            return;
        }
        let project = Uuid::now_v7();
        let (server, _login) = site(json!([{"id": project, "code": "sample-matter"}])).await;
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().canonicalize().unwrap();
        std::fs::write(
            root.join("navigator.yaml"),
            format!(
                "project:\n  host: {}\n  name: sample-matter\n",
                server.uri()
            ),
        )
        .unwrap();
        let folder = root.join("packet");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest()).unwrap(),
        )
        .unwrap();
        paper("Petition").write(&folder.join("petition.pdf"));
        let email = folder.join("rejected.eml");
        std::fs::write(
            &email,
            "From: clerk@example.test\r\nMessage-ID: <rejected@example.test>\r\n\r\nSubmission rejected\r\n",
        )
        .unwrap();
        let submitted = Uuid::now_v7();
        let (server_uri, bytes) = (
            server.uri(),
            std::fs::read(folder.join("petition.pdf")).unwrap(),
        );
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/app/projects/sample-matter/documents/{submitted}/download"
            )))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(&server)
            .await;
        let efilings = format!("/app/api/projects/{project}/efilings");
        let row = json!({"transaction_id": "pending", "status": "rejected", "case_number": "00-0-00000-00",
                         "submitted_document_id": submitted, "filed_on": null, "conformed_document_id": null});
        let first = wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(efilings.as_str()))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!([])))
            .mount_as_scoped(&server)
            .await;
        answer(&server, "POST", &efilings, 200, row.clone()).await;
        std::env::set_current_dir(&root).unwrap();
        let args = RecordArgs {
            email,
            submitted: "petition.pdf".into(),
            submitted_asset: submitted,
            returned: None,
            filed_on: None,
            rejected: true,
        };
        assert_eq!(
            record(&folder, &args, Some(&server_uri)).await,
            ExitCode::SUCCESS
        );
        let [id] = receipts(&folder)
            .unwrap()
            .into_keys()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(transaction(&folder, &id)
            .unwrap()
            .conformed_document_id
            .is_none());
        drop(first);
        let mut recorded = row;
        recorded["transaction_id"] = json!(format!("clark-{id}"));
        answer(&server, "GET", &efilings, 200, json!([recorded])).await;
        assert_eq!(
            record(&folder, &args, Some(&server_uri)).await,
            ExitCode::SUCCESS
        );
        let posts = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|request| request.method.as_str() == "POST")
            .count();
        assert_eq!(posts, 1, "a repeated read-back reuses the recorded row");
    }

    /// Completed service lists each recipient's delivery of each approved
    /// paper, dated from the matching Service record or still pending.
    #[tokio::test]
    async fn status_reports_completed_service_from_the_matching_service_records() {
        use crate::projects::test_login::{answer, site};
        use model::project_service::ServiceMethod;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::status_reports_completed_service_from_the_matching_service_records"
        )) {
            return;
        }
        let project = Uuid::now_v7();
        let (server, _login) = site(json!([{"id": project, "code": "sample-matter"}])).await;
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().canonicalize().unwrap();
        std::fs::write(
            root.join("navigator.yaml"),
            format!(
                "project:\n  host: {}\n  name: sample-matter\n",
                server.uri()
            ),
        )
        .unwrap();
        let folder = root.join("packet");
        std::fs::create_dir(&folder).unwrap();
        let mut manifest = manifest();
        manifest.recipients.push(super::super::Recipient {
            name: "Synthetic Recipient".into(),
            role: None,
            counsel_for: None,
            method: ServiceMethod::Personal,
            address: "Synthetic Delivery Address".into(),
            papers: vec![],
        });
        std::fs::write(
            folder.join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let mut assets = Vec::new();
        for title in ["petition", "summons"] {
            let submitted = format!("{title}.pdf");
            paper("Submitted").write(&folder.join(&submitted));
            let (id, saved) = receipt(
                &folder,
                &manifest,
                title,
                &submitted,
                Some((&format!("returned-{title}.pdf"), &paper("Court returned"))),
            );
            let sha256 = accepted_sha256(&saved);
            let args = ReviewArgs {
                receipt: id.clone(),
                page: 1,
                counsel: Some("Synthetic Reviewer".into()),
                reviewed_sha256: Some(sha256),
                signed: true,
                unsigned: false,
                hearing: None,
            };
            assert_eq!(run_review(&folder, &args), ExitCode::SUCCESS);
            assets.push(
                transaction(&folder, &id)
                    .unwrap()
                    .conformed_document_id
                    .unwrap(),
            );
        }
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/service"),
            200,
            json!([{
                "document_id": assets[0], "recipient": "Synthetic Recipient",
                "counsel_for": "", "method": "personal",
                "address": "Synthetic Delivery Address", "served_on": "2027-02-12",
            }]),
        )
        .await;
        std::env::set_current_dir(&root).unwrap();
        assert_eq!(
            status(&folder, Some(&server.uri())).await,
            ExitCode::SUCCESS
        );

        manifest.recipients.clear();
        std::fs::write(
            folder.join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        assert_eq!(
            status(&folder, Some(&server.uri())).await,
            ExitCode::SUCCESS
        );
    }

    /// Evidence that cannot be written, listed, or parsed stops the step that
    /// needed it.
    #[test]
    fn unreadable_evidence_stops_each_step() {
        let (_directory, folder) = packet(&manifest());
        let record = json!({"conformed_document_id": null});
        let taken = folder.join("taken.yaml");
        std::fs::create_dir(&taken).unwrap();
        assert!(save_once(&taken, &record).is_err());
        std::fs::write(folder.join(EVIDENCE), "a file\n").unwrap();
        assert!(receipts(&folder).is_err());
        std::fs::remove_file(folder.join(EVIDENCE)).unwrap();
        std::fs::create_dir(folder.join(EVIDENCE)).unwrap();
        let broken = folder.join(EVIDENCE).join("a.receipt.yaml");
        std::fs::write(&broken, "paper: [\n").unwrap();
        let error = receipts(&folder).unwrap_err();
        assert_eq!(error.to_string(), format!("read {}", broken.display()));
    }

    /// An accepted receipt files the court's copy; a rejected one has no copy to
    /// review, and an unlinked one shows as pending.
    #[tokio::test]
    async fn an_accepted_receipt_files_the_courts_copy_and_a_rejected_one_has_none() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_accepted_receipt_files_the_courts_copy_and_a_rejected_one_has_none"
        )) {
            return;
        }
        let (project, submitted, conformed) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let (server, _login) = site(json!([{"id": project, "code": "sample-matter"}])).await;
        let host = server.uri();
        let manifest = manifest();
        let (_directory, folder) = packet(&manifest);
        let checkout = format!("project:\n  host: {host}\n  name: sample-matter\n");
        std::fs::write(folder.join("navigator.yaml"), checkout).unwrap();
        std::env::set_current_dir(&folder).unwrap();
        paper("Petition").write(&folder.join("petition.pdf"));
        let returned = paper("Court returned");
        receipt(
            &folder,
            &manifest,
            "first",
            "petition.pdf",
            Some(("returned.pdf", &returned)),
        );
        std::fs::remove_dir_all(folder.join(EVIDENCE)).unwrap();
        for (asset, name) in [(submitted, "petition.pdf"), (conformed, "returned.pdf")] {
            let route = format!("/app/projects/sample-matter/documents/{asset}/download");
            wiremock::Mock::given(wiremock::matchers::path(route))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_bytes(std::fs::read(folder.join(name)).unwrap()),
                )
                .mount(&server)
                .await;
        }
        let bytes = std::fs::read(folder.join("returned.pdf")).unwrap();
        let version = json!({"version": 1, "asset_id": conformed, "created_at": "2027-02-10T12:00:00Z",
            "sha256": digest(&bytes), "size_bytes": bytes.len()});
        let filed = json!({"kind": "filing", "visibility": "internal", "current_version": version});
        answer(
            &server,
            "POST",
            &format!("/app/api/projects/{project}/documents"),
            200,
            filed,
        )
        .await;
        let door = format!("/app/api/projects/{project}/efilings");
        answer(&server, "GET", &door, 200, json!([])).await;
        let row = json!({"transaction_id": "t", "status": "accepted", "conformed_document_id": conformed,
            "case_number": "00-0-00000-00", "submitted_document_id": submitted, "filed_on": "2027-02-10"});
        answer(&server, "POST", &door, 200, row).await;
        let accepted = |returned: Option<&str>| RecordArgs {
            email: folder.join("first.eml"),
            submitted: "petition.pdf".into(),
            submitted_asset: submitted,
            returned: returned.map(Into::into),
            filed_on: Some("2027-02-10".parse().unwrap()),
            rejected: false,
        };
        assert_eq!(
            record(&folder, &accepted(None), Some(&host)).await,
            ExitCode::from(2)
        );
        assert_eq!(
            record(&folder, &accepted(Some("returned.pdf")), Some(&host)).await,
            ExitCode::SUCCESS
        );
        let (first, _) = receipts(&folder).unwrap().pop_first().unwrap();
        assert_eq!(
            transaction(&folder, &first).unwrap().conformed_document_id,
            Some(conformed)
        );

        std::fs::remove_file(evidence_file(&folder, &first, "transaction").unwrap()).unwrap();
        print_receipts(&folder, manifest.new_case().unwrap()).unwrap();
        let (rejected, _) = receipt(&folder, &manifest, "second", "petition.pdf", None);
        let args = ReviewArgs {
            receipt: rejected,
            page: 1,
            counsel: None,
            reviewed_sha256: None,
            signed: false,
            unsigned: false,
            hearing: None,
        };
        let error = review(&folder, &args).unwrap_err();
        assert!(
            error.to_string().contains("no court-returned copy"),
            "{error:#}"
        );
    }

    /// A returned hearing notice serves only when its reviewed time is the
    /// confirmed one, and a paper without a review never serves.
    #[test]
    fn a_reviewed_hearing_must_match_the_confirmed_setting() {
        let mut manifest = manifest();
        let at: DateTime<Utc> = "2027-02-10T17:00:00Z".parse().unwrap();
        let case = manifest.new_case.as_mut().unwrap();
        case.service_papers = ["petition".into()].into();
        case.hearings = vec![Setting {
            requested: at,
            request: "request".into(),
            confirmation: Some(Confirmation {
                at,
                evidence: "confirmation".into(),
            }),
            continuance: None,
            deadlines: vec![DependentDeadline {
                task: "Serve".into(),
                owner: "Lawyer".into(),
                trigger: "Setting".into(),
                authority: "Rule".into(),
                due_pacific: "2027-02-01".parse().unwrap(),
            }],
        }];
        print_settings(case);
        let (_directory, folder) = packet(&manifest);
        paper("Petition").write(&folder.join("petition.pdf"));
        let returned = paper("Court returned");
        let copy = Some(("returned.pdf", &returned));
        let (id, saved) = receipt(&folder, &manifest, "petition", "petition.pdf", copy);
        let case = manifest.new_case().unwrap();
        let error = service_papers(&folder, case).err().unwrap();
        assert!(
            error.to_string().contains("exactly one approved"),
            "{error:#}"
        );
        let path = evidence_file(&folder, &id, "review").unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(service_papers(&folder, case).is_err());
        std::fs::remove_dir(&path).unwrap();
        let saved = serde_json::to_value(saved).unwrap();
        let sha256 = digest(&std::fs::read(folder.join("returned.pdf")).unwrap());
        assert!(saved.to_string().contains(&sha256));
        for (hearing, serves) in [(at + chrono::Duration::hours(1), false), (at, true)] {
            let seen = Review {
                counsel: "Synthetic Reviewer".into(),
                page: 1,
                sha256: sha256.clone(),
                signed: true,
                hearing: Some(hearing),
            };
            std::fs::write(&path, serde_yaml::to_string(&seen).unwrap()).unwrap();
            assert_eq!(service_papers(&folder, case).is_ok(), serves);
        }
    }
}
