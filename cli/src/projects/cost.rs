//! Post a receipt-backed Project Cost through the authenticated matter API.

use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use uuid::Uuid;

use crate::{
    commands::{parse_calendar_date, HostOpt},
    remote,
};

#[derive(clap::Subcommand)]
pub enum CostCmd {
    /// Review or post a filed receipt as an unbilled expense.
    Create {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
        /// UUID of the filed Receipt Document.
        #[arg(long)]
        receipt: Uuid,
        /// Date of the charge (YYYY-MM-DD).
        #[arg(long, value_parser = parse_calendar_date)]
        occurred_on: NaiveDate,
        /// Post the cost after reviewing its receipt and any Mercury candidates.
        #[arg(long)]
        confirm: bool,
        /// Mercury transaction UUID selected from the receipt's review.
        #[arg(long, requires = "confirm")]
        transaction_id: Option<Uuid>,
        #[command(flatten)]
        details: ReceiptDetails,
    },
    /// Save what a receipt in Costs says (amount, payee, category, description) without recording its expense, so
    /// its row on the matter's Billing tab reads at a glance and "Record expense" opens filled.
    Describe {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
        /// UUID of the receipt, or the document in Costs.
        receipt: Uuid,
        #[command(flatten)]
        details: ReceiptDetails,
    },
    /// List the matter's expenses with their ids, amounts and billing status.
    List {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
    },
    /// Report expenses that may already appear on an issued invoice. Findings exit with status one.
    Audit {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long, conflicts_with = "all_projects")]
        project: Option<String>,
        #[arg(long)]
        all_projects: bool,
    },
    /// Resolve an unbilled expense without linking it to an invoice.
    Resolve {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
        cost_id: Uuid,
        #[arg(long)]
        reason: String,
    },
    /// Delete an unbilled or resolved expense. Its history keeps it, and its receipt can record an expense again;
    /// an invoiced expense is never deleted.
    Delete {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
        /// The expense's id, from `cost list`.
        cost_id: Uuid,
    },
    /// File a receipt (a PDF, an emailed .eml, a photo) in this checkout's documents/Costs/ as a PDF under the
    /// firm's dated name, so anyone can open it. An email or photo is rendered to PDF with a local Chrome; the
    /// original stays where it is (an email filed under mail/ is never moved). Upload the PDF with
    /// `navigator project sync --only`, then record its expense.
    FileReceipt {
        /// The receipt to copy.
        from: std::path::PathBuf,
        /// The name in Costs. Defaults to `YYYY.MM.DD_<name>` from the file's own name, dated today when the name
        /// carries no date.
        #[arg(long)]
        name: Option<String>,
    },
}

/// What the receipt says, for a receipt that carries no saved details (one uploaded, moved or reclassified into
/// Costs). Given together, they are stored on the receipt and the expense posts from them in one step.
#[derive(clap::Args, Default)]
pub struct ReceiptDetails {
    /// The amount paid, as on the receipt: 409.70, $1,875 or 1875.00.
    #[arg(long, requires_all = ["payee", "category"])]
    amount: Option<String>,
    /// Who was paid, as on the receipt.
    #[arg(long, requires = "amount")]
    payee: Option<String>,
    /// court-filing-fee, e-filing-service-fee, deposition-and-court-reporter, transcript, certified-mail-and-postage,
    /// process-service, copies, travel, mileage, expert-fees, records-retrieval, ai-model-usage or other.
    #[arg(long, requires = "amount")]
    category: Option<String>,
    /// Three-letter currency. Defaults to USD.
    #[arg(long, requires = "amount")]
    currency: Option<String>,
    /// What the charge was for, in a line the client will read on the invoice.
    #[arg(long, requires = "amount")]
    description: Option<String>,
}

impl ReceiptDetails {
    /// The request fields these details add, or none.
    fn fields(&self) -> Result<Option<serde_json::Value>> {
        let Some(amount) = self.amount.as_deref() else {
            return Ok(None);
        };
        let category = self
            .category
            .as_deref()
            .unwrap_or_default()
            .trim()
            .replace('-', "_");
        let category: model::documents::ExpenseCategory =
            serde_json::from_value(serde_json::Value::String(category.clone()))
                .with_context(|| format!("unknown --category {category}"))?;
        let mut fields = serde_json::json!({
            "amount_cents": amount_cents(amount)?,
            "payee": self.payee.as_deref().unwrap_or_default().trim(),
            "category": category,
            "currency": self.currency.as_deref().map_or("USD", str::trim).to_ascii_uppercase(),
        });
        if let Some(description) = self.description.as_deref().map(str::trim) {
            fields["description"] = description.into();
        }
        Ok(Some(fields))
    }
}

/// The firm's dated name for a receipt: the file's own name, lowercased and hyphenated, opening with its date
/// (`2026.11.20_`) or today's.
fn receipt_name(original: &str, today: NaiveDate) -> String {
    let (stem, ext) = original
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or((original, None), |(stem, ext)| {
            (stem, Some(ext.to_ascii_lowercase()))
        });
    let (day, rest) = match stem
        .get(..10)
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y.%m.%d").ok())
    {
        Some(day) => (day, stem[10..].trim_start_matches(['_', '-', ' '])),
        None => (today, stem),
    };
    let mut slug = String::new();
    for c in rest.chars() {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "receipt" } else { slug };
    let day = day.format("%Y.%m.%d");
    ext.map_or_else(
        || format!("{day}_{slug}"),
        |ext| format!("{day}_{slug}.{ext}"),
    )
}

/// What a receipt file is, and so how it becomes the PDF Costs holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceiptFile {
    Pdf,
    Email,
    /// A photo or scan, with its image type for the data URL.
    Image(&'static str),
}

impl ReceiptFile {
    fn of(name: &str) -> Result<Self> {
        let ext = name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        Ok(match ext.as_str() {
            "pdf" => Self::Pdf,
            "eml" => Self::Email,
            "png" => Self::Image("png"),
            "jpg" | "jpeg" => Self::Image("jpeg"),
            "gif" => Self::Image("gif"),
            "webp" => Self::Image("webp"),
            _ => bail!(
                "Costs holds PDFs: a receipt must be a PDF, an emailed .eml, or a PNG, JPEG, GIF or WebP photo \
                 (convert {name} to PDF first)"
            ),
        })
    }
}

/// Put `from` into the checkout's `documents/Costs/` as a PDF anyone can open, never over an existing file: a PDF
/// is copied, and an email or photo is rendered by `pdf`. The original stays where it is. Returns the PDF's path
/// from the checkout root.
async fn file_receipt<F, Fut>(
    here: &std::path::Path,
    from: &std::path::Path,
    name: Option<&str>,
    today: NaiveDate,
    pdf: F,
) -> Result<String>
where
    F: FnOnce(ReceiptFile, Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>>>,
{
    let root = here
        .ancestors()
        .find(|dir| dir.join(crate::projects::manifest::FILE).is_file())
        .context("run this inside a matter checkout: no navigator.yaml here or above")?;
    anyhow::ensure!(from.is_file(), "{} is not a file", from.display());
    let original = from
        .file_name()
        .and_then(|n| n.to_str())
        .context("the receipt's file name is not readable")?;
    let kind = ReceiptFile::of(original)?;
    let name = match name {
        Some(name) => {
            let name = name.trim();
            anyhow::ensure!(
                !name.is_empty() && !name.contains(['/', '\\']) && !name.starts_with('.'),
                "--name takes a plain file name"
            );
            name.to_owned()
        }
        None => receipt_name(original, today),
    };
    let stem = name
        .rsplit_once('.')
        .filter(|(_, ext)| ReceiptFile::of(&format!("x.{ext}")).is_ok())
        .map_or(name.as_str(), |(stem, _)| stem);
    let name = format!("{stem}.pdf");
    let costs = root.join("documents").join("Costs");
    let target = costs.join(&name);
    anyhow::ensure!(!target.exists(), "documents/Costs/{name} already exists");
    let bytes = std::fs::read(from).with_context(|| format!("read {}", from.display()))?;
    let bytes = match kind {
        ReceiptFile::Pdf => bytes,
        _ => pdf(kind, bytes).await?,
    };
    std::fs::create_dir_all(&costs).with_context(|| format!("create {}", costs.display()))?;
    // Never replace a filed receipt.
    let out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .with_context(|| format!("documents/Costs/{name} already exists or cannot be written"))?;
    crate::files::write_open(&out, &target, &bytes)?;
    Ok(format!("documents/Costs/{name}"))
}

/// Render an email or photo receipt as a PDF.
async fn receipt_pdf(kind: ReceiptFile, bytes: Vec<u8>) -> Result<Vec<u8>> {
    match kind {
        ReceiptFile::Pdf => Ok(bytes),
        ReceiptFile::Email => crate::mail::email_pdf(&bytes).await,
        ReceiptFile::Image(image_type) => crate::mail::image_pdf(&bytes, image_type).await,
    }
}

/// "$1,875.50" → 187550. At most two decimals; no negatives.
fn amount_cents(amount: &str) -> Result<i64> {
    let cleaned: String = amount
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',')
        .collect();
    let (whole, fraction) = cleaned.split_once('.').unwrap_or((&cleaned, ""));
    if whole.is_empty()
        || !whole.chars().all(|c| c.is_ascii_digit())
        || fraction.len() > 2
        || !fraction.chars().all(|c| c.is_ascii_digit())
    {
        bail!("--amount takes a number like 409.70");
    }
    let cents = format!("{fraction:0<2}");
    let total = whole.parse::<i64>()? * 100 + cents.parse::<i64>()?;
    anyhow::ensure!(total > 0, "--amount must be more than zero");
    Ok(total)
}

#[allow(clippy::too_many_lines)] // One arm per subcommand, each a thin call.
pub async fn run(action: CostCmd) -> ExitCode {
    let outcome = match action {
        CostCmd::Create {
            host,
            project,
            receipt,
            occurred_on,
            confirm,
            transaction_id,
            details,
        } => {
            let details = match details.fields() {
                Ok(details) => details,
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    return ExitCode::FAILURE;
                }
            };
            if !confirm {
                return match preview(
                    host.host.as_deref(),
                    project.as_deref(),
                    receipt,
                    occurred_on,
                    details.as_ref(),
                )
                .await
                {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("navigator project cost: {error:#}");
                        ExitCode::FAILURE
                    }
                };
            }
            create(
                host.host.as_deref(),
                project.as_deref(),
                receipt,
                occurred_on,
                transaction_id,
                details.as_ref(),
            )
            .await
        }
        CostCmd::List { host, project } => {
            return match list(host.host.as_deref(), project.as_deref()).await {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
        CostCmd::Describe {
            host,
            project,
            receipt,
            details,
        } => {
            let fields = match details.fields() {
                Ok(Some(fields)) => fields,
                Ok(None) => {
                    eprintln!("navigator project cost: give --amount, --payee and --category");
                    return ExitCode::FAILURE;
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    return ExitCode::FAILURE;
                }
            };
            return match post_cost(
                host.host.as_deref(),
                project.as_deref(),
                &format!("receipts/{receipt}/details"),
                fields,
            )
            .await
            {
                Ok(_) => {
                    println!("Saved what receipt {receipt} says; its row shows it and Record expense opens filled");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
        CostCmd::Audit {
            host,
            project,
            all_projects,
        } => {
            return match audit(host.host.as_deref(), project.as_deref(), all_projects).await {
                Ok(true) => ExitCode::FAILURE,
                Ok(false) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("navigator project cost audit: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
        CostCmd::Resolve {
            host,
            project,
            cost_id,
            reason,
        } => {
            return match post_cost(
                host.host.as_deref(),
                project.as_deref(),
                &format!("costs/{cost_id}/resolve"),
                serde_json::json!({"reason": reason}),
            )
            .await
            {
                Ok(_) => {
                    println!("Resolved expense {cost_id}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
        CostCmd::Delete {
            host,
            project,
            cost_id,
        } => {
            return match post_cost(
                host.host.as_deref(),
                project.as_deref(),
                &format!("costs/{cost_id}/delete"),
                serde_json::json!({}),
            )
            .await
            {
                Ok(_) => {
                    println!("Deleted expense {cost_id}; its receipt can record an expense again");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
        CostCmd::FileReceipt { from, name } => {
            let here = match std::env::current_dir() {
                Ok(here) => here,
                Err(error) => {
                    eprintln!("navigator project cost: {error}");
                    return ExitCode::FAILURE;
                }
            };
            let today = chrono::Local::now().date_naive();
            return match file_receipt(&here, &from, name.as_deref(), today, receipt_pdf).await {
                Ok(relative) => {
                    println!("Filed {} as {relative}", from.display());
                    println!("Upload it: navigator project sync --dry-run --only \"{relative}\"");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("navigator project cost: {error:#}");
                    ExitCode::FAILURE
                }
            };
        }
    };
    match outcome {
        Ok((id, true)) => {
            println!("Posted Project Cost {id}");
            ExitCode::SUCCESS
        }
        Ok((id, false)) => {
            println!("Recorded Project Cost {id} already exists");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project cost: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn post_cost(
    host: Option<&str>,
    project: Option<&str>,
    route: &str,
    body: serde_json::Value,
) -> Result<(String, bool)> {
    let (host, project) = super::project_target(host, project)?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let id = super::surfaces::resolve_project_id(&base, &token, &project).await?;
    let response = remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!("{base}/app/api/projects/{id}/{route}"))
        .timeout(Duration::from_secs(60))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .context("post a Project Cost")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read Project Cost response")?;
    let created = match status {
        reqwest::StatusCode::CREATED => true,
        reqwest::StatusCode::OK => false,
        _ => bail!("{}", remote::server_error(status, &body)),
    };
    Ok((body, created))
}

#[derive(serde::Deserialize, serde::Serialize)]
struct CostInvoiceAudit {
    unbilled_matches: Vec<serde_json::Value>,
    unmatched_expense_lines: Vec<serde_json::Value>,
}

async fn read_cost_audit(base: &str, token: &str, project_id: Uuid) -> Result<CostInvoiceAudit> {
    let response = remote::authenticated_client_builder(base)?
        .build()?
        .get(format!("{base}/app/api/projects/{project_id}/costs/audit"))
        .timeout(Duration::from_secs(60))
        .bearer_auth(token)
        .send()
        .await
        .context("read issued invoice and Project Cost matches")?;
    let status = response.status();
    let body = response.text().await.context("read Project Cost audit")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    serde_json::from_str(&body).context("parse Project Cost audit")
}

async fn audit(host: Option<&str>, project: Option<&str>, all_projects: bool) -> Result<bool> {
    let (base, token, projects) = if all_projects {
        let (base, token) = remote::resolve(host)?;
        let projects = remote::visible_projects_on(&base, &token).await?;
        (base, token, projects)
    } else {
        let (host, project) = super::project_target(host, project)?;
        let (base, token) = remote::resolve(host.as_deref())?;
        let id = super::surfaces::resolve_project_id(&base, &token, &project).await?;
        (base, token, vec![(id, project)])
    };
    let mut findings = false;
    for (id, code) in projects {
        let result = read_cost_audit(&base, &token, id)
            .await
            .with_context(|| format!("audit {code}"))?;
        if !result.unbilled_matches.is_empty() || !result.unmatched_expense_lines.is_empty() {
            findings = true;
            println!("{code}: {}", serde_json::to_string(&result)?);
        }
    }
    if !findings {
        println!("No issued invoice and Project Cost mismatches");
    }
    Ok(findings)
}

/// One line per expense: id, date, amount, payee, description, amount status, billing status.
async fn list(host: Option<&str>, project: Option<&str>) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Row {
        id: Uuid,
        occurred_on: NaiveDate,
        payee: String,
        description: String,
        amount_cents: i64,
        currency: String,
        amount_status: String,
        billing_status: String,
    }
    #[derive(serde::Deserialize)]
    struct Listing {
        costs: Vec<Row>,
    }
    let (host, project) = super::project_target(host, project)?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let id = super::surfaces::resolve_project_id(&base, &token, &project).await?;
    let response = remote::authenticated_client_builder(&base)?
        .build()?
        .get(format!("{base}/app/api/projects/{id}/costs"))
        .timeout(Duration::from_secs(60))
        .bearer_auth(token)
        .send()
        .await
        .context("list Project Costs")?;
    let status = response.status();
    let body = response.text().await.context("read Project Cost list")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    let listing: Listing = serde_json::from_str(&body).context("parse Project Cost list")?;
    Ok(render_list(
        &listing
            .costs
            .iter()
            .map(|row| {
                (
                    row.id,
                    row.occurred_on,
                    row.currency.as_str(),
                    row.amount_cents,
                    row.payee.as_str(),
                    row.description.as_str(),
                    row.amount_status.as_str(),
                    row.billing_status.as_str(),
                )
            })
            .collect::<Vec<_>>(),
    ))
}

type ListRow<'a> = (
    Uuid,
    NaiveDate,
    &'a str,
    i64,
    &'a str,
    &'a str,
    &'a str,
    &'a str,
);

fn render_list(rows: &[ListRow<'_>]) -> String {
    use std::fmt::Write as _;
    if rows.is_empty() {
        return "No expenses on this matter.\n".into();
    }
    rows.iter().fold(
        String::new(),
        |mut text, (id, day, currency, cents, payee, description, amount, billing)| {
            let _ = writeln!(
                text,
                "{id} · {day} · {currency} {}.{:02} · {payee} · {description} · {amount} · {billing}",
                cents / 100,
                cents % 100
            );
            text
        },
    )
}

async fn receipt_command(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    preview: bool,
    transaction_id: Option<Uuid>,
    details: Option<&serde_json::Value>,
) -> Result<(String, bool)> {
    let mut input = serde_json::json!({
        "receipt_document_id": receipt_document_id,
        "occurred_on": occurred_on,
    });
    if let Some(serde_json::Value::Object(details)) = details {
        for (key, value) in details {
            input[key] = value.clone();
        }
    }
    if preview {
        input["preview"] = serde_json::Value::Bool(true);
    }
    if let Some(transaction_id) = transaction_id {
        input["transaction_id"] = serde_json::json!(transaction_id);
    }
    post_cost(host, project, "costs/from-receipt", input).await
}

#[derive(serde::Deserialize)]
struct MercuryCandidate {
    id: Uuid,
    occurred_on: NaiveDate,
    status: String,
    payee: String,
}

#[derive(serde::Deserialize)]
struct Review {
    receipt: model::documents::ReceiptMetadata,
    source_reference: Option<String>,
    mercury_available: bool,
    candidates: Vec<MercuryCandidate>,
}

async fn receipt_review(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    details: Option<&serde_json::Value>,
) -> Result<Review> {
    let (body, _) = receipt_command(
        host,
        project,
        receipt_document_id,
        occurred_on,
        true,
        None,
        details,
    )
    .await?;
    serde_json::from_str(&body).context("parse receipt review response")
}

pub(crate) async fn verify_mercury_receipt_match(
    host: Option<&str>,
    project: &str,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    transaction_id: Uuid,
) -> Result<()> {
    let review =
        receipt_review(host, Some(project), receipt_document_id, occurred_on, None).await?;
    anyhow::ensure!(
        review.mercury_available
            && review.source_reference.is_none()
            && review.candidates.iter().any(|candidate| {
                candidate.id == transaction_id && candidate.occurred_on == occurred_on
            }),
        "the selected transaction was not verified in the Project's Firm Mercury account"
    );
    Ok(())
}

async fn preview(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    details: Option<&serde_json::Value>,
) -> Result<()> {
    let review = receipt_review(host, project, receipt_document_id, occurred_on, details).await?;
    let receipt = review.receipt;
    println!(
        "{} {}.{:02} · {} · {} · {}",
        receipt.currency,
        receipt.amount_cents / 100,
        receipt.amount_cents % 100,
        receipt.payee,
        receipt.category.label(),
        occurred_on
    );
    if let Some(source) = review.source_reference {
        println!("Receipt source {source}. Use --confirm to post the cost.");
    } else if !review.mercury_available {
        println!("Mercury search is unavailable for this Project. Use --confirm to record the expense with its receipt as the source.");
    } else if review.candidates.is_empty() {
        println!("No Mercury charge matches. Use --confirm to record the expense with its receipt as the source.");
    } else {
        for candidate in review.candidates {
            println!(
                "{} · {} · {} · {}",
                candidate.id, candidate.occurred_on, candidate.status, candidate.payee
            );
        }
        println!("Use --confirm --transaction-id <uuid> to accept a match, or --confirm alone to record the expense with its receipt as the source.");
    }
    Ok(())
}

async fn create(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    transaction_id: Option<Uuid>,
    details: Option<&serde_json::Value>,
) -> Result<(Uuid, bool)> {
    #[derive(serde::Deserialize)]
    struct ReceiptCost {
        id: Uuid,
        source_reference: Option<String>,
        #[serde(default)]
        amount_status: String,
    }
    let (body, created) = receipt_command(
        host,
        project,
        receipt_document_id,
        occurred_on,
        false,
        transaction_id,
        details,
    )
    .await?;
    let cost: ReceiptCost = serde_json::from_str(&body).context("parse Project Cost response")?;
    if let Some(source) = cost.source_reference {
        println!("Cost Source Reference {source}");
    } else if cost.amount_status == "estimated" {
        println!("Awaiting a Mercury transaction match");
    }
    let (host, project) = super::project_target(host, project)?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let id = super::surfaces::resolve_project_id(&base, &token, &project).await?;
    match read_cost_audit(&base, &token, id).await {
        Ok(audit) => {
            for row in audit.unbilled_matches.iter().filter(|row| row["cost_id"].as_str()
                .and_then(|value| Uuid::parse_str(value).ok()) == Some(cost.id)) {
                for line in row["invoice_lines"].as_array().into_iter().flatten() {
                    println!("Possible issued invoice match: {} line {}. If it bills this charge, run invoice link-cost {} {} --line {} --reason <reason>.",
                        line["invoice_id"].as_str().unwrap_or_default(), line["line"],
                        line["invoice_id"].as_str().unwrap_or_default(), cost.id, line["line"]);
                }
            }
        }
        Err(error) => eprintln!("navigator project cost: saved expense {}, but could not check issued invoices: {error:#}", cost.id),
    }
    Ok((cost.id, created))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::HostOpt;
    use crate::projects::test_login;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const PROJECT: &str = "sample-matter";

    fn occurred_on() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
    }

    fn command(host: Option<&str>, project: Option<&str>, receipt: Uuid) -> CostCmd {
        CostCmd::Create {
            host: HostOpt {
                host: host.map(str::to_owned),
            },
            project: project.map(str::to_owned),
            receipt,
            occurred_on: occurred_on(),
            confirm: true,
            transaction_id: None,
            details: ReceiptDetails::default(),
        }
    }

    #[tokio::test]
    async fn a_receipt_is_filed_in_costs_as_a_pdf_under_its_dated_name() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(
            receipt_name("2026.11.20_Regal Invoice #88.PDF", today),
            "2026.11.20_regal-invoice-88.pdf"
        );
        assert_eq!(receipt_name("???.pdf", today), "2026.12.05_receipt.pdf");
        assert_eq!(
            receipt_name("Parking Stub", today),
            "2026.12.05_parking-stub"
        );

        let checkout = tempfile::tempdir().unwrap();
        std::fs::write(
            checkout.path().join("navigator.yaml"),
            "project: synthetic\n",
        )
        .unwrap();
        let mail = checkout.path().join("mail");
        std::fs::create_dir_all(&mail).unwrap();
        let email = mail.join("Direct Legal receipt.eml");
        std::fs::write(&email, b"From: billing\r\n\r\nPaid $409.70").unwrap();
        // Only the email is ever handed to the renderer.
        let rendered = |kind: ReceiptFile, bytes: Vec<u8>| async move {
            anyhow::ensure!(kind == ReceiptFile::Email, "only the email is rendered");
            assert!(bytes.ends_with(b"Paid $409.70"));
            Ok(b"%PDF-rendered".to_vec())
        };
        // An email lands in Costs as its rendered PDF; the email stays in mail/.
        let relative = file_receipt(&mail, &email, None, today, rendered)
            .await
            .unwrap();
        assert_eq!(
            relative,
            "documents/Costs/2026.12.05_direct-legal-receipt.pdf"
        );
        assert_eq!(
            std::fs::read(checkout.path().join(&relative)).unwrap(),
            b"%PDF-rendered"
        );
        assert!(email.is_file(), "the email stays in mail/");
        // A PDF is copied as it is, without rendering.
        let scan = mail.join("2026.11.20_court fee.pdf");
        std::fs::write(&scan, b"%PDF-court").unwrap();
        let relative = file_receipt(&mail, &scan, None, today, rendered)
            .await
            .unwrap();
        assert_eq!(relative, "documents/Costs/2026.11.20_court-fee.pdf");
        // A given name is kept as it is, under the PDF extension.
        let relative = file_receipt(&mail, &scan, Some(" court fee.eml "), today, rendered)
            .await
            .unwrap();
        assert_eq!(relative, "documents/Costs/court fee.pdf");
        assert_eq!(
            std::fs::read(checkout.path().join(&relative)).unwrap(),
            b"%PDF-court"
        );
        // A second filing never replaces the first; a path is not a name; outside a checkout nothing is filed; a
        // file that is neither a PDF, an email nor a photo is refused.
        let fake = rendered;
        assert!(file_receipt(&mail, &email, None, today, fake)
            .await
            .is_err());
        assert!(file_receipt(&mail, &email, Some("../x.eml"), today, fake)
            .await
            .is_err());
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(file_receipt(elsewhere.path(), &email, None, today, fake)
            .await
            .is_err());
        let sheet = mail.join("fees.xlsx");
        std::fs::write(&sheet, b"x").unwrap();
        assert!(file_receipt(&mail, &sheet, None, today, fake)
            .await
            .is_err());
        assert_eq!(
            ReceiptFile::of("IMG_1.JPG").unwrap(),
            ReceiptFile::Image("jpeg")
        );
        for (name, kind) in [
            ("scan.png", ReceiptFile::Image("png")),
            ("scan.gif", ReceiptFile::Image("gif")),
            ("scan.webp", ReceiptFile::Image("webp")),
            ("receipt.eml", ReceiptFile::Email),
        ] {
            assert_eq!(ReceiptFile::of(name).unwrap(), kind);
        }
        // A PDF needs no rendering; a refused filing fails the command.
        assert_eq!(
            receipt_pdf(ReceiptFile::Pdf, b"%PDF-as-is".to_vec())
                .await
                .unwrap(),
            b"%PDF-as-is"
        );
        assert_eq!(
            run(CostCmd::FileReceipt {
                from: sheet,
                name: None
            })
            .await,
            ExitCode::FAILURE
        );
    }

    #[test]
    fn amounts_read_as_cents() {
        assert_eq!(amount_cents("409.70").unwrap(), 40_970);
        assert_eq!(amount_cents("$1,875").unwrap(), 187_500);
        assert_eq!(amount_cents("1875.5").unwrap(), 187_550);
        for bad in ["", "$", "-5", "1.234", "12a", "0", "0.00", ".50x"] {
            assert!(amount_cents(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn receipt_details_become_request_fields() {
        let details = ReceiptDetails {
            amount: Some("$1,875.00".into()),
            payee: Some(" Regal Court Reporting ".into()),
            category: Some("deposition-and-court-reporter".into()),
            currency: None,
            description: Some(" Deposition deposit ".into()),
        };
        assert_eq!(
            details.fields().unwrap(),
            Some(serde_json::json!({
                "amount_cents": 187_500,
                "payee": "Regal Court Reporting",
                "category": "deposition_and_court_reporter",
                "currency": "USD",
                "description": "Deposition deposit",
            }))
        );
        assert!(ReceiptDetails::default().fields().unwrap().is_none());
        let unknown = ReceiptDetails {
            category: Some("lunch".into()),
            ..details
        };
        assert!(unknown.fields().is_err());
    }

    #[test]
    fn details_flags_go_together() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(subcommand)]
            cmd: CostCmd,
        }
        let receipt = Uuid::nil().to_string();
        let base = [
            "x",
            "create",
            "--project",
            "p",
            "--receipt",
            &receipt,
            "--occurred-on",
            "2026-01-15",
        ];
        assert!(Cli::try_parse_from(base.iter().copied().chain(["--amount", "5"])).is_err());
        assert!(Cli::try_parse_from(base.iter().copied().chain(["--payee", "Regal"])).is_err());
        assert!(Cli::try_parse_from(base.iter().copied().chain([
            "--amount",
            "5",
            "--payee",
            "Regal",
            "--category",
            "copies"
        ]))
        .is_ok());
    }

    #[tokio::test]
    async fn create_fails_before_login_without_a_project() {
        let receipt = Uuid::now_v7();
        let error = create(None, None, receipt, occurred_on(), None, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("run in a Project checkout or provide --project"),
            "{error:#}"
        );
        assert_eq!(run(command(None, None, receipt)).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_receipt_posts_once_and_a_repeat_is_skipped() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let receipt = Uuid::now_v7();
        let cost = Uuid::now_v7();
        let _login = test_login::signed_in(&server.uri()).await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let route = format!("/app/api/projects/{project_id}/costs/from-receipt");
        let body = serde_json::json!({
            "receipt_document_id": receipt,
            "occurred_on": "2026-01-15",
        });
        Mock::given(method("POST"))
            .and(path(route.clone()))
            .and(body_json(body.clone()))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": cost})))
            .expect(2)
            .mount(&server)
            .await;
        let host = server.uri();
        let posted = create(
            Some(&host),
            Some(PROJECT),
            receipt,
            occurred_on(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(posted, (cost, true));
        assert_eq!(
            run(command(Some(&host), Some(PROJECT), receipt)).await,
            ExitCode::SUCCESS
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(route.clone()))
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": cost})))
            .mount(&server)
            .await;
        let skipped = create(
            Some(&host),
            Some(PROJECT),
            receipt,
            occurred_on(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(skipped, (cost, false));
        assert_eq!(
            run(command(Some(&host), Some(PROJECT), receipt)).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn a_new_expense_names_its_source_and_any_issued_invoice_it_may_match() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let receipt = Uuid::now_v7();
        let cost = Uuid::now_v7();
        let invoice = Uuid::now_v7();
        let _login = test_login::signed_in(&server.uri()).await;
        let route = format!("/app/api/projects/{project_id}/costs/from-receipt");
        let audit = format!("/app/api/projects/{project_id}/costs/audit");
        let host = server.uri();
        for (cost_row, audit_status) in [
            (
                serde_json::json!({"id": cost, "source_reference": "MERCURY-0001"}),
                200,
            ),
            (
                serde_json::json!({"id": cost, "amount_status": "estimated"}),
                500,
            ),
        ] {
            server.reset().await;
            test_login::answer(
                &server,
                "GET",
                "/app/api/projects",
                200,
                serde_json::json!([{"id": project_id, "code": PROJECT}]),
            )
            .await;
            test_login::answer(&server, "POST", &route, 201, cost_row).await;
            test_login::answer(
                &server,
                "GET",
                &audit,
                audit_status,
                serde_json::json!({
                    "unbilled_matches": [
                        {"cost_id": cost, "invoice_lines": [{"invoice_id": invoice, "line": 2}]},
                        {"cost_id": Uuid::now_v7(), "invoice_lines": [{"invoice_id": invoice, "line": 3}]},
                    ],
                    "unmatched_expense_lines": [],
                }),
            )
            .await;
            let posted = create(
                Some(&host),
                Some(PROJECT),
                receipt,
                occurred_on(),
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(posted, (cost, true));
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn expenses_are_listed_described_and_deleted_on_the_matter() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let (receipt, cost) = (Uuid::now_v7(), Uuid::now_v7());
        let _login = test_login::signed_in(&server.uri()).await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let costs = format!("/app/api/projects/{project_id}/costs");
        Mock::given(method("GET"))
            .and(path(costs.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"costs": [{
                "id": cost, "occurred_on": "2026-01-15", "payee": "Synthetic Court", "description": "Filing fee",
                "amount_cents": 40970, "currency": "USD", "amount_status": "confirmed", "billing_status": "unbilled",
            }]})))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{costs}/{cost}/delete")))
            .and(body_json(serde_json::json!({})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": cost})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/receipts/{receipt}/details"
            )))
            .and(body_json(serde_json::json!({
                "amount_cents": 40970, "payee": "Synthetic Court", "category": "court_filing_fee",
                "currency": "USD", "description": "Filing fee",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let host = server.uri();
        let target = || {
            (
                HostOpt {
                    host: Some(host.clone()),
                },
                Some(PROJECT.to_owned()),
            )
        };

        assert_eq!(
            list(Some(&host), Some(PROJECT)).await.unwrap(),
            format!("{cost} · 2026-01-15 · USD 409.70 · Synthetic Court · Filing fee · confirmed · unbilled\n")
        );
        assert_eq!(render_list(&[]), "No expenses on this matter.\n");
        let (host_opt, project) = target();
        assert_eq!(
            run(CostCmd::List {
                host: host_opt,
                project
            })
            .await,
            ExitCode::SUCCESS
        );
        let (host_opt, project) = target();
        assert_eq!(
            run(CostCmd::Delete {
                host: host_opt,
                project,
                cost_id: cost
            })
            .await,
            ExitCode::SUCCESS
        );
        let details = || ReceiptDetails {
            amount: Some("$409.70".into()),
            payee: Some(" Synthetic Court ".into()),
            category: Some("court-filing-fee".into()),
            currency: None,
            description: Some("Filing fee".into()),
        };
        let (host_opt, project) = target();
        assert_eq!(
            run(CostCmd::Describe {
                host: host_opt,
                project,
                receipt,
                details: details(),
            })
            .await,
            ExitCode::SUCCESS
        );
        // Describing needs the details, and a category the firm knows.
        for details in [
            ReceiptDetails::default(),
            ReceiptDetails {
                category: Some("snacks".into()),
                ..details()
            },
        ] {
            let (host_opt, project) = target();
            assert_eq!(
                run(CostCmd::Describe {
                    host: host_opt,
                    project,
                    receipt,
                    details,
                })
                .await,
                ExitCode::FAILURE
            );
        }
        // A refused delete or an unreadable listing fails the command.
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{costs}/{cost}/delete")))
            .respond_with(
                ResponseTemplate::new(409).set_body_json(
                    serde_json::json!({"error": "invoiced_expense_is_never_deleted"}),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(costs.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_string("not a listing"))
            .expect(1)
            .mount(&server)
            .await;
        let (host_opt, project) = target();
        assert_eq!(
            run(CostCmd::Delete {
                host: host_opt,
                project,
                cost_id: cost
            })
            .await,
            ExitCode::FAILURE
        );
        let (host_opt, project) = target();
        assert_eq!(
            run(CostCmd::List {
                host: host_opt,
                project
            })
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn preview_and_candidate_selection_send_distinct_requests() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let receipt = Uuid::now_v7();
        let transaction = Uuid::now_v7();
        let cost = Uuid::now_v7();
        let host = server.uri();
        let _login = test_login::signed_in(&host).await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let route = format!("/app/api/projects/{project}/costs/from-receipt");
        Mock::given(method("POST"))
            .and(path(&route))
            .and(body_json(serde_json::json!({
                "receipt_document_id": receipt, "occurred_on": occurred_on(), "preview": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "receipt": {"payee": "Synthetic Mail", "amount_cents": 1000, "currency": "USD", "category": "other"},
                "mercury_available": true,
                "candidates": [{"id": transaction, "status": "pending", "payee":"Synthetic Mail", "occurred_on": occurred_on()}]
            })))
            .expect(1).mount(&server).await;
        Mock::given(method("POST"))
            .and(path(&route))
            .and(body_json(serde_json::json!({
                "receipt_document_id": receipt, "occurred_on": occurred_on(), "transaction_id": transaction,
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": cost})))
            .expect(1).mount(&server).await;
        preview(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
            .await
            .unwrap();
        assert_eq!(
            create(
                Some(&host),
                Some(PROJECT),
                receipt,
                occurred_on(),
                Some(transaction),
                None
            )
            .await
            .unwrap(),
            (cost, true)
        );
    }

    #[tokio::test]
    async fn an_unconfirmed_cost_previews_its_receipt_and_mercury_match() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let (receipt, transaction) = (Uuid::now_v7(), Uuid::now_v7());
        let host = server.uri();
        let _login = test_login::signed_in(&host).await;
        let projects = || {
            Mock::given(method("GET"))
                .and(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"id": project, "code": PROJECT}
                ])))
        };
        let route = format!("/app/api/projects/{project}/costs/from-receipt");
        let preview_command = || CostCmd::Create {
            host: HostOpt {
                host: Some(host.clone()),
            },
            project: Some(PROJECT.to_owned()),
            receipt,
            occurred_on: occurred_on(),
            confirm: false,
            transaction_id: None,
            details: ReceiptDetails {
                amount: Some("10.00".into()),
                payee: Some("Synthetic Mail".into()),
                category: Some("other".into()),
                currency: None,
                description: None,
            },
        };
        let receipt_json = serde_json::json!(
            {"payee": "Synthetic Mail", "amount_cents": 1000, "currency": "USD", "category": "other"}
        );
        for review in [
            serde_json::json!({"receipt": receipt_json, "mercury_available": false, "candidates": []}),
            serde_json::json!({"receipt": receipt_json, "mercury_available": true, "candidates": []}),
            serde_json::json!({"receipt": receipt_json, "mercury_available": true, "candidates": [],
                               "source_reference": "receipt:synthetic"}),
        ] {
            server.reset().await;
            projects().mount(&server).await;
            Mock::given(method("POST"))
                .and(path(&route))
                .and(body_json(serde_json::json!({
                    "receipt_document_id": receipt, "occurred_on": occurred_on(), "preview": true,
                    "amount_cents": 1000, "payee": "Synthetic Mail", "category": "other", "currency": "USD",
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(review))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(run(preview_command()).await, ExitCode::SUCCESS);
        }
        // A Mercury match is verified only when the review lists it on that day.
        server.reset().await;
        projects().mount(&server).await;
        Mock::given(method("POST"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "receipt": receipt_json, "mercury_available": true,
                "candidates": [{"id": transaction, "status": "posted", "payee": "Synthetic Mail",
                                "occurred_on": occurred_on()}]
            })))
            .mount(&server)
            .await;
        verify_mercury_receipt_match(Some(&host), PROJECT, receipt, occurred_on(), transaction)
            .await
            .unwrap();
        assert!(verify_mercury_receipt_match(
            Some(&host),
            PROJECT,
            receipt,
            occurred_on(),
            Uuid::now_v7()
        )
        .await
        .is_err());
        // A refused review fails the preview.
        server.reset().await;
        projects().mount(&server).await;
        Mock::given(method("POST"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        assert_eq!(run(preview_command()).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_refused_or_unreadable_cost_names_the_failure() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let receipt = Uuid::now_v7();
        let _login = test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        let route = format!("/app/api/projects/{project_id}/costs/from-receipt");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": "duplicate",
                "message": "already posted"
            })))
            .mount(&server)
            .await;
        let duplicate = create(
            Some(&host),
            Some(PROJECT),
            receipt,
            occurred_on(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            duplicate.to_string(),
            "409 Conflict: duplicate — already posted"
        );
        assert_eq!(
            run(command(Some(&host), Some(PROJECT), receipt)).await,
            ExitCode::FAILURE
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let missing = create(
            Some(&host),
            Some(PROJECT),
            receipt,
            occurred_on(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("no visible matter with that code"),
            "{missing:#}"
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/costs/from-receipt"
            )))
            .respond_with(ResponseTemplate::new(201).set_body_string("not-json"))
            .mount(&server)
            .await;
        let unparsed = create(
            Some(&host),
            Some(PROJECT),
            receipt,
            occurred_on(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse Project Cost response"),
            "{unparsed:#}"
        );
    }

    #[tokio::test]
    async fn the_audit_fails_on_a_mismatch_and_resolve_posts_its_reason() {
        let server = MockServer::start().await;
        let (matter, other, cost) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let _login = test_login::signed_in(&server.uri()).await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": matter, "code": PROJECT},
                {"id": other, "code": "sample-other"}
            ])))
            .mount(&server)
            .await;
        let clean = serde_json::json!({"unbilled_matches": [], "unmatched_expense_lines": []});
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{matter}/costs/audit")))
            .respond_with(ResponseTemplate::new(200).set_body_json(clean))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{other}/costs/audit")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "unbilled_matches": [{"cost_id": cost}], "unmatched_expense_lines": []
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{matter}/costs/{cost}/resolve"
            )))
            .and(body_json(
                serde_json::json!({"reason": "Absorbed by the firm"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": cost})))
            .expect(1)
            .mount(&server)
            .await;
        let host = server.uri();
        let audit_of = |project: Option<&str>, all_projects: bool| CostCmd::Audit {
            host: HostOpt {
                host: Some(host.clone()),
            },
            project: project.map(str::to_owned),
            all_projects,
        };

        // One clean matter passes; the whole firm holds a mismatch on another.
        assert!(!audit(Some(&host), Some(PROJECT), false).await.unwrap());
        assert_eq!(run(audit_of(Some(PROJECT), false)).await, ExitCode::SUCCESS);
        assert!(audit(Some(&host), None, true).await.unwrap());
        assert_eq!(run(audit_of(None, true)).await, ExitCode::FAILURE);
        // A matter the site does not list cannot be audited.
        assert_eq!(
            run(audit_of(Some("sample-missing"), false)).await,
            ExitCode::FAILURE
        );

        let resolve = |cost_id| CostCmd::Resolve {
            host: HostOpt {
                host: Some(host.clone()),
            },
            project: Some(PROJECT.to_owned()),
            cost_id,
            reason: "Absorbed by the firm".into(),
        };
        assert_eq!(run(resolve(cost)).await, ExitCode::SUCCESS);
        // The site refuses an expense it does not hold.
        assert_eq!(run(resolve(Uuid::now_v7())).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn an_unreadable_amount_stops_create_and_describe_before_any_request() {
        let details = || ReceiptDetails {
            amount: Some("four hundred".into()),
            payee: Some("Sample Payee".into()),
            category: Some("copies".into()),
            ..ReceiptDetails::default()
        };
        let receipt = Uuid::now_v7();
        let create = CostCmd::Create {
            host: HostOpt { host: None },
            project: Some(PROJECT.into()),
            receipt,
            occurred_on: occurred_on(),
            confirm: false,
            transaction_id: None,
            details: details(),
        };
        assert_eq!(run(create).await, ExitCode::FAILURE);
        let describe = CostCmd::Describe {
            host: HostOpt { host: None },
            project: Some(PROJECT.into()),
            receipt,
            details: details(),
        };
        assert_eq!(run(describe).await, ExitCode::FAILURE);
        // Readable details still need a Project to be saved against.
        let unplaced = CostCmd::Describe {
            host: HostOpt { host: None },
            project: None,
            receipt,
            details: ReceiptDetails {
                amount: Some("4.00".into()),
                ..details()
            },
        };
        assert_eq!(run(unplaced).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn the_command_files_a_receipt_from_inside_a_checkout() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_command_files_a_receipt_from_inside_a_checkout"
        )) {
            return;
        }
        let checkout = tempfile::tempdir().unwrap();
        std::fs::write(
            checkout.path().join("navigator.yaml"),
            "project: synthetic\n",
        )
        .unwrap();
        let scan = checkout.path().join("stub.pdf");
        std::fs::write(&scan, b"%PDF-stub").unwrap();
        std::env::set_current_dir(checkout.path()).unwrap();
        let filed = CostCmd::FileReceipt {
            from: scan,
            name: Some("parking.pdf".into()),
        };
        assert_eq!(run(filed).await, ExitCode::SUCCESS);
        assert_eq!(
            std::fs::read(checkout.path().join("documents/Costs/parking.pdf")).unwrap(),
            b"%PDF-stub"
        );
    }

    #[tokio::test]
    async fn a_receipt_that_cannot_land_or_print_is_refused_by_name() {
        let today = occurred_on();
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path();
        std::fs::write(root.join("navigator.yaml"), "project: synthetic\n").unwrap();
        let scan = root.join("stub.pdf");
        std::fs::write(&scan, b"%PDF-stub").unwrap();
        std::fs::write(root.join("documents"), b"a file").unwrap();
        let file = |name: &'static str| {
            let (root, scan) = (root.to_owned(), scan.clone());
            async move { file_receipt(&root, &scan, Some(name), today, receipt_pdf).await }
        };
        let error = file("fee.pdf").await.unwrap_err();
        assert!(error.to_string().starts_with("create "), "{error:#}");
        std::fs::remove_file(root.join("documents")).unwrap();
        let costs = root.join("documents/Costs");
        std::fs::create_dir_all(&costs).unwrap();
        std::os::unix::fs::symlink(root.join("gone/fee.pdf"), costs.join("fee.pdf")).unwrap();
        let error = file("fee.pdf").await.unwrap_err();
        assert!(error.to_string().contains("cannot be written"), "{error:#}");
        std::fs::set_permissions(&scan, std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();
        let error = file("stub.pdf").await.unwrap_err();
        assert!(error.to_string().starts_with("read "), "{error:#}");
        std::fs::set_permissions(&scan, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        assert_eq!(file("stub.pdf").await.unwrap(), "documents/Costs/stub.pdf");
        let error = receipt_pdf(
            ReceiptFile::Email,
            b"From: billing@example.com\r\n\r\n".to_vec(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("no receipt body"), "{error:#}");
    }

    /// A photographed receipt becomes a PDF only where a browser can print it.
    #[tokio::test]
    async fn an_image_receipt_needs_a_browser() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_image_receipt_needs_a_browser"
        )) {
            return;
        }
        std::env::set_var("CHROME_BINARY", "/nonexistent/navigator-test-chrome");
        let printed = receipt_pdf(ReceiptFile::Image("png"), b"synthetic".to_vec()).await;
        let error = format!("{:#}", printed.unwrap_err());
        assert!(error.contains("CHROME_BINARY"), "{error}");
    }

    #[tokio::test]
    async fn a_refused_audit_or_list_names_the_project_and_the_reason() {
        let id = Uuid::now_v7();
        let (server, _login) =
            test_login::site(serde_json::json!([{"id": id, "code": PROJECT}])).await;
        let host = server.uri();
        let refused = serde_json::json!({"error": "forbidden", "message": "not a member"});
        for leaf in ["costs", "costs/audit"] {
            let route = format!("/app/api/projects/{id}/{leaf}");
            test_login::answer(&server, "GET", &route, 403, refused.clone()).await;
        }
        let error = audit(Some(&host), Some(PROJECT), false).await.unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.starts_with(&format!("audit {PROJECT}: 403")),
            "{error}"
        );
        let error = list(Some(&host), Some(PROJECT)).await.unwrap_err();
        assert!(error.to_string().contains("not a member"), "{error:#}");
    }

    #[tokio::test]
    async fn a_receipt_cannot_be_filed_from_a_directory_that_is_gone() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_receipt_cannot_be_filed_from_a_directory_that_is_gone"
        )) {
            return;
        }
        let gone = tempfile::tempdir().unwrap();
        std::env::set_current_dir(gone.path()).unwrap();
        drop(gone);
        let filed = CostCmd::FileReceipt {
            from: "stub.pdf".into(),
            name: None,
        };
        assert_eq!(run(filed).await, ExitCode::FAILURE);
    }
}
