//! Match private receipt evidence to a Mercury transaction through the official Mercury CLI.
use std::{io::Write as _, path::PathBuf, process::ExitCode, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, NaiveDate};
use model::{document_pointers::MatterFolder, documents::ReceiptMetadata};
use serde::Deserialize;
use serde_json::value::RawValue;
use url::Url;
use uuid::Uuid;

use crate::{commands::HostOpt, projects, remote};

const MAX_PDF_BYTES: usize = 32 * 1024 * 1024;
const PAGE_SIZE: usize = 100;

#[derive(clap::Subcommand)]
#[allow(clippy::large_enum_variant)] // Parsed once per process; boxing buys nothing.
pub enum Command {
    /// Review Mercury card charges with missing required receipt evidence.
    Receipts {
        #[command(subcommand)]
        action: Receipts,
    },
    /// Match and file an individual Receipt Document.
    Receipt {
        #[command(subcommand)]
        action: Receipt,
    },
}

#[derive(clap::Subcommand)]
pub enum Receipts {
    /// List unresolved receipt requests since a date within the selected period.
    Missing {
        #[arg(long, value_parser = crate::commands::parse_calendar_date)]
        since: Option<NaiveDate>,
    },
}

#[derive(clap::Subcommand)]
pub enum Receipt {
    /// Compare a receipt with an exact charge and file it after confirmation.
    Attach {
        #[command(flatten)]
        host: HostOpt,
        #[arg(long)]
        project: Option<String>,
        /// Transaction UUID or a Mercury dashboard transaction URL.
        #[arg(long, value_parser = transaction_id)]
        transaction: Uuid,
        /// Path to the exact private receipt PDF.
        #[arg(long)]
        file: PathBuf,
        /// Private receipt metadata YAML.
        #[arg(long, value_parser = crate::matter_site::read_receipt_metadata)]
        receipt: ReceiptMetadata,
        /// Date the charge occurred, as reviewed against the receipt.
        #[arg(long, value_parser = crate::commands::parse_calendar_date)]
        date: NaiveDate,
        /// File the receipt and attach it to the exact verified charge.
        #[arg(long)]
        confirm: bool,
    },
}

pub async fn run(command: Command) -> ExitCode {
    let result = match command {
        Command::Receipts {
            action: Receipts::Missing { since },
        } => missing(since).await,
        Command::Receipt {
            action:
                Receipt::Attach {
                    host,
                    project,
                    transaction,
                    file,
                    receipt,
                    date,
                    confirm,
                },
        } => {
            let input = AttachmentRequest {
                host: host.host.as_deref(),
                project: project.as_deref(),
                transaction,
                file: &file,
                receipt,
                date,
                confirm,
            };
            attach(input).await
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator journal: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn transaction_id(input: &str) -> Result<Uuid, String> {
    if let Ok(id) = Uuid::parse_str(input) {
        return Ok(id);
    }
    let url =
        Url::parse(input).map_err(|_| "expected a Mercury transaction UUID or dashboard URL")?;
    if url.scheme() != "https"
        || url.host_str() != Some("app.mercury.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !matches!(
            url.path_segments().and_then(|mut parts| parts.next()),
            Some("transaction" | "transactions")
        )
    {
        return Err("expected a Mercury dashboard transaction URL".into());
    }
    let mut references = url.query_pairs().filter(|(key, _)| key == "transactionId");
    let first = references.next();
    if references.next().is_some() {
        return Err("the dashboard URL names more than one transaction".into());
    }
    let from_query = first.and_then(|(_, value)| Uuid::parse_str(&value).ok());
    let from_path = url
        .path_segments()
        .and_then(|mut parts| parts.nth(1).filter(|_| parts.next().is_none()))
        .and_then(|value| Uuid::parse_str(value).ok());
    match (from_query, from_path) {
        (Some(query), Some(path)) if query != path => {
            Err("the dashboard URL names two transactions".into())
        }
        (Some(id), _) | (_, Some(id)) => Ok(id),
        _ => Err("the Mercury dashboard URL has no transaction UUID".into()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transaction {
    id: Uuid,
    amount: Box<RawValue>,
    created_at: Option<String>,
    counterparty_name: Option<String>,
    kind: Option<String>,
    status: Option<String>,
    compliant_with_receipt_policy: Option<bool>,
    #[serde(default)]
    attachments: Vec<MercuryAttachment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MercuryAttachment {
    attachment_type: String,
    file_name: Option<String>,
    url: String,
}

fn charge_cents(transaction: &Transaction) -> Option<i64> {
    if !matches!(
        transaction.kind.as_deref(),
        Some("creditCardTransaction" | "debitCardTransaction")
    ) || !matches!(transaction.status.as_deref(), Some("sent" | "pending"))
    {
        return None;
    }
    let raw = transaction.amount.get().strip_prefix('-')?;
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty() || fraction.len() > 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let fractional = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i64>().ok()?.checked_mul(10)?,
        _ => fraction.parse::<i64>().ok()?,
    };
    let cents = whole
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(fractional)?;
    (cents > 0).then_some(cents)
}

fn missing_receipt(transaction: &Transaction) -> bool {
    charge_cents(transaction).is_some_and(|cents| {
        (transaction.compliant_with_receipt_policy == Some(false) || cents >= 7_500)
            && !transaction
                .attachments
                .iter()
                .any(|asset| asset.attachment_type == "receipt")
    })
}

fn charge_date(transaction: &Transaction) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(transaction.created_at.as_deref()?)
        .ok()
        .map(|date| date.date_naive())
}

fn validate_match(
    transaction: &Transaction,
    receipt: &ReceiptMetadata,
    date: NaiveDate,
) -> Result<()> {
    ensure!(
        receipt.currency == "USD"
            && charge_cents(transaction) == Some(receipt.amount_cents)
            && charge_date(transaction) == Some(date)
            && transaction
                .counterparty_name
                .as_ref()
                .is_some_and(
                    |payee| payee.trim().to_lowercase() == receipt.payee.trim().to_lowercase()
                ),
        "the transaction does not match the receipt amount, currency, date, and payee"
    );
    Ok(())
}

async fn mercury(args: &[&str]) -> Result<Vec<u8>> {
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new("mercury")
            .args(["--format", "json"])
            .args(args)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .context("Mercury CLI did not answer")?
    .context("run the official Mercury CLI; install it and sign in to the owning Firm")?;
    ensure!(
        output.status.success(),
        "the Mercury CLI refused the request"
    );
    ensure!(
        output.stdout.len() <= 8 * 1024 * 1024,
        "Mercury returned oversized evidence"
    );
    Ok(output.stdout)
}

async fn get(id: Uuid) -> Result<Transaction> {
    let raw = mercury(&["transactions", "get", "--transaction-id", &id.to_string()]).await?;
    let transaction: Transaction =
        serde_json::from_slice(&raw).context("decode Mercury transaction")?;
    ensure!(
        transaction.id == id,
        "Mercury returned a different transaction"
    );
    Ok(transaction)
}

async fn missing(since: Option<NaiveDate>) -> Result<()> {
    #[derive(Deserialize)]
    struct Page {
        transactions: Vec<Transaction>,
    }
    let since = since.unwrap_or_else(|| chrono::Utc::now().date_naive() - chrono::Days::new(30));
    let mut cursor: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for _ in 0..50 {
        let since = since.to_string();
        let limit = PAGE_SIZE.to_string();
        let mut args = vec![
            "transactions",
            "list",
            "--start",
            &since,
            "--limit",
            &limit,
            "--max-items",
            &limit,
        ];
        if let Some(cursor) = &cursor {
            args.extend(["--start-after", cursor]);
        }
        let bytes = mercury(&args).await?;
        let page: Vec<Transaction> =
            if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'[') {
                serde_json::from_slice(&bytes).context("decode Mercury transactions")?
            } else {
                serde_json::from_slice::<Page>(&bytes)
                    .context("decode Mercury transaction page")?
                    .transactions
            };
        ensure!(
            page.len() <= PAGE_SIZE,
            "Mercury exceeded the requested page size"
        );
        for record in &page {
            ensure!(
                seen.insert(record.id),
                "Mercury repeated a transaction while paging"
            );
            if missing_receipt(record) {
                rows.push(serde_json::json!({
                    "transaction_id": record.id,
                    "amount_cents": charge_cents(record),
                    "occurred_on": charge_date(record),
                    "payee": record.counterparty_name,
                    "provider_requires_receipt": record.compliant_with_receipt_policy == Some(false)
                }));
            }
        }
        if page.len() < PAGE_SIZE {
            println!("{}", serde_json::to_string_pretty(&rows)?);
            return Ok(());
        }
        cursor = page.last().map(|row| row.id.to_string());
    }
    bail!("Mercury returned too many pages; choose a more recent --since date")
}

async fn download_matches(asset: &MercuryAttachment, expected: &[u8]) -> Result<bool> {
    let unavailable = |_| anyhow::anyhow!("Mercury receipt download failed");
    let url = Url::parse(&asset.url)
        .map_err(|_| anyhow::anyhow!("Mercury returned an invalid receipt download URL"))?;
    let host = url.host_str().unwrap_or_default();
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && (host == "api.mercury.com"
                || host == "storage.googleapis.com"
                || host.ends_with(".amazonaws.com")),
        "Mercury returned an unverified receipt download host"
    );
    let client = remote::authenticated_client_builder("https://api.mercury.com")?
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut download = client
        .get(url)
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(unavailable)?;
    let mut read = 0usize;
    while let Some(chunk) = download.chunk().await.map_err(unavailable)? {
        let end = read.saturating_add(chunk.len());
        if expected.get(read..end) != Some(chunk.as_ref()) {
            return Ok(false);
        }
        read = end;
    }
    Ok(read == expected.len())
}

async fn verified_attachment(
    transaction: &Transaction,
    filename: &str,
    expected: &[u8],
) -> Result<bool> {
    let mut matched = false;
    let receipts = transaction
        .attachments
        .iter()
        .filter(|asset| {
            asset.attachment_type == "receipt"
                && asset
                    .file_name
                    .as_deref()
                    .is_none_or(|name| name == filename)
        })
        .collect::<Vec<_>>();
    ensure!(
        receipts.len() <= 16,
        "too many candidate Mercury attachments to verify"
    );
    for asset in receipts {
        if download_matches(asset, expected).await? {
            ensure!(
                !matched,
                "Mercury returned multiple copies of the exact receipt"
            );
            matched = true;
        } else {
            ensure!(
                asset.file_name.as_deref() != Some(filename),
                "the named Mercury receipt differs from the selected PDF"
            );
        }
    }
    Ok(matched)
}

struct AttachmentRequest<'a> {
    host: Option<&'a str>,
    project: Option<&'a str>,
    transaction: Uuid,
    file: &'a std::path::Path,
    receipt: ReceiptMetadata,
    date: NaiveDate,
    confirm: bool,
}

fn read_pdf(path: &std::path::Path) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).context("open private receipt PDF")?;
    ensure!(
        file.metadata()?.is_file(),
        "the receipt must be a regular PDF file"
    );
    let mut bytes = Vec::new();
    file.take((MAX_PDF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.starts_with(b"%PDF-") && bytes.len() <= MAX_PDF_BYTES,
        "expected a receipt PDF within Mercury's size limit"
    );
    Ok(bytes)
}

async fn attach(input: AttachmentRequest<'_>) -> Result<()> {
    let bytes = read_pdf(input.file)?;
    input.receipt.validate("receipt")?;
    ensure!(
        input.receipt.transaction_id.is_none() && input.receipt.journal_entry_id.is_none(),
        "supply only the receipt details; the command verifies the transaction"
    );
    let tx = get(input.transaction).await?;
    validate_match(&tx, &input.receipt, input.date)?;
    let (host, project) = projects::project_target(input.host, input.project)?;
    let client = remote::DocumentClient::connect(host.as_deref(), &project).await?;
    if !input.confirm {
        println!("Matched the receipt to transaction {} for Project {project}. Add --confirm to file and attach it.", tx.id);
        return Ok(());
    }

    let digest = model::documents::sha256_hex(&bytes);
    let name = format!("{}_receipt-{digest}.pdf", input.date.format("%Y.%m.%d"));
    let slug = format!("Costs/{name}");
    let rows = client.list_documents().await?;
    let receipt = if let Some(record) = rows.iter().find(|row| row.slug.as_deref() == Some(&slug)) {
        ensure!(
            record.sha256_hex == digest
                && record.kind.as_deref() == Some("receipt")
                && record.visibility == "internal",
            "the proposed Receipt Document slug already has different content"
        );
        record.id
    } else {
        let execution = remote::DocumentExecution {
            folder: Some(MatterFolder::Costs),
            receipt: Some(input.receipt.clone()),
            ..Default::default()
        };
        let pointer = client
            .upload_bytes_with_details(
                &name,
                &bytes,
                "receipt",
                Some("internal"),
                None,
                Some("application/pdf"),
                Some(&slug),
                None,
                None,
                None,
                &execution,
                None,
            )
            .await?;
        crate::document_sync::validate_upload_receipt(&pointer, &bytes)?;
        pointer.current_version.asset_id
    };
    eprintln!("Project Receipt Document {receipt} verified.");
    projects::cost::verify_mercury_receipt_match(
        host.as_deref(),
        &project,
        receipt,
        input.date,
        tx.id,
    )
    .await?;

    // Use exact bytes and a stable filename across retries. Only provider readback
    // can establish success after a lost response.
    let latest = get(tx.id).await?;
    validate_match(&latest, &input.receipt, input.date)?;
    if !verified_attachment(&latest, &name, &bytes).await? {
        upload_receipt(tx.id, &name, &bytes).await?;
    }
    println!(
        "Verified Mercury receipt on {} and Project Receipt Document {receipt}.",
        tx.id
    );
    Ok(())
}

async fn upload_receipt(transaction: Uuid, name: &str, bytes: &[u8]) -> Result<()> {
    let scratch = tempfile::tempdir().context("prepare private receipt upload")?;
    let path = scratch.path().join(name);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(bytes)?;
    drop(file);
    let path = path.to_str().context("receipt scratch path is not UTF-8")?;
    let upload = mercury(&[
        "--yes",
        "transactions",
        "attachments",
        "attach",
        "--transaction-id",
        &transaction.to_string(),
        "--file",
        path,
        "--attachment-type",
        "receipt",
    ])
    .await;
    let latest = get(transaction)
        .await
        .context("Mercury attachment outcome is unknown; read it back before retry")?;
    let found = verified_attachment(&latest, name, bytes).await?;
    if !found {
        upload.context("Mercury did not confirm the receipt attachment")?;
        bail!(
            "Mercury did not confirm the receipt attachment; review the transaction before retry"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn transaction(amount: &str, compliance: Option<bool>) -> Transaction {
        serde_json::from_str(&json!({
            "id":Uuid::nil(), "amount":serde_json::from_str::<serde_json::Value>(amount).unwrap(),
            "createdAt":"2026-01-15T16:00:00Z", "counterpartyName":"Fixture Merchant",
            "kind":"debitCardTransaction", "status":"sent",
            "compliantWithReceiptPolicy":compliance, "attachments":[]
        }).to_string()).unwrap()
    }

    #[test]
    fn missing_receipts_preserve_provider_requests_below_the_threshold() {
        assert!(!missing_receipt(&transaction("-74.99", Some(true))));
        assert!(missing_receipt(&transaction("-74.99", Some(false))));
        assert!(missing_receipt(&transaction("-75", Some(true))));
        assert!(missing_receipt(&transaction("-75.1", None)));
        assert!(!missing_receipt(&transaction("80", Some(false))));
        assert_eq!(charge_cents(&transaction("-80.123", None)), None);
    }

    #[test]
    fn exact_match_requires_the_same_currency_cents_date_and_merchant() {
        let tx = transaction("-75.50", Some(false));
        let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        let receipt: ReceiptMetadata = serde_json::from_value(json!({
            "amount_cents": 7550, "currency": "USD", "category": "court_filing_fee",
            "payee": "Fixture Merchant"
        }))
        .unwrap();
        assert!(validate_match(&tx, &receipt, day).is_ok());
        assert!(validate_match(&tx, &receipt, day.succ_opt().unwrap()).is_err());
        for key in ["currency", "amount_cents", "payee"] {
            let mut changed = serde_json::to_value(&receipt).unwrap();
            changed[key] = match key {
                "currency" => json!("EUR"),
                "amount_cents" => json!(7500),
                _ => json!("Other Merchant"),
            };
            assert!(validate_match(&tx, &serde_json::from_value(changed).unwrap(), day).is_err());
        }
    }

    #[test]
    fn a_dashboard_url_can_only_name_an_exact_mercury_transaction() {
        let id = Uuid::new_v4();
        assert_eq!(transaction_id(&id.to_string()), Ok(id));
        assert_eq!(
            transaction_id(&format!(
                "https://app.mercury.com/transactions?transactionId={id}"
            )),
            Ok(id)
        );
        assert_eq!(
            transaction_id(&format!("https://app.mercury.com/transactions/{id}")),
            Ok(id)
        );
        assert_eq!(
            transaction_id(&format!("https://app.mercury.com/transaction/{id}")),
            Ok(id)
        );
        assert!(transaction_id(&format!(
            "https://app.mercury.com.example/transactions/{id}"
        ))
        .is_err());
        assert!(transaction_id(&format!(
            "https://app.mercury.com/transactions/{id}?transactionId={}",
            Uuid::new_v4()
        ))
        .is_err());
        assert!(transaction_id(&format!(
            "https://app.mercury.com/transactions?transactionId={id}&transactionId={id}"
        ))
        .is_err());
        assert!(transaction_id("https://app.mercury.com/transactions").is_err());
        assert!(transaction_id("http://app.mercury.com/transactions").is_err());
        assert!(transaction_id(&format!(
            "https://{}@app.mercury.com/transactions/{id}",
            "user"
        ))
        .is_err());
        assert!(
            transaction_id(&format!("https://app.mercury.com:8443/transactions/{id}")).is_err()
        );
        assert!(transaction_id("not-a-uuid-or-url").is_err());
    }

    fn card(kind: &str, status: &str, amount: &str) -> Transaction {
        let mut tx = transaction(amount, Some(false));
        tx.kind = Some(kind.into());
        tx.status = Some(status.into());
        tx
    }

    #[test]
    fn charge_cents_reads_card_debits_in_sent_or_pending_status() {
        assert_eq!(
            charge_cents(&card("creditCardTransaction", "pending", "-12.5")),
            Some(1250)
        );
        assert_eq!(
            charge_cents(&card("debitCardTransaction", "sent", "-80")),
            Some(8000)
        );
        assert_eq!(
            charge_cents(&card("debitCardTransaction", "sent", "-1.00")),
            Some(100)
        );
        assert_eq!(charge_cents(&card("ach", "sent", "-80.00")), None);
        assert_eq!(
            charge_cents(&card("debitCardTransaction", "failed", "-80.00")),
            None
        );
        assert_eq!(
            charge_cents(&card("debitCardTransaction", "sent", "80.00")),
            None
        );
        assert_eq!(
            charge_cents(&card("debitCardTransaction", "sent", "-1.234")),
            None
        );
        assert_eq!(
            charge_date(&card("debitCardTransaction", "sent", "-12.00")),
            NaiveDate::from_ymd_opt(2026, 1, 15)
        );
        let mut with_receipt = card("debitCardTransaction", "sent", "-80.00");
        with_receipt.attachments.push(MercuryAttachment {
            attachment_type: "receipt".into(),
            file_name: Some("receipt.pdf".into()),
            url: "https://app.mercury.com/file".into(),
        });
        assert!(!missing_receipt(&with_receipt));
        assert!(missing_receipt(&card(
            "debitCardTransaction",
            "sent",
            "-80.00"
        )));
    }
}
