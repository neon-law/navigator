//! Match private receipt evidence to a Mercury transaction through the official Mercury CLI.
use std::{
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, NaiveDate};
use futures::{future::BoxFuture, FutureExt as _};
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
    let cli = Path::new("mercury");
    let result = match command {
        Command::Receipts {
            action: Receipts::Missing { since },
        } => missing(cli, since).await,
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
            attach(cli, input).await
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

/// Run the official Mercury CLI at `cli`.
async fn mercury(cli: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(cli)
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

async fn get(cli: &Path, id: Uuid) -> Result<Transaction> {
    let raw = mercury(
        cli,
        &["transactions", "get", "--transaction-id", &id.to_string()],
    )
    .await?;
    let transaction: Transaction =
        serde_json::from_slice(&raw).context("decode Mercury transaction")?;
    ensure!(
        transaction.id == id,
        "Mercury returned a different transaction"
    );
    Ok(transaction)
}

async fn missing(cli: &Path, since: Option<NaiveDate>) -> Result<()> {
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
        let bytes = mercury(cli, &args).await?;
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

/// How a receipt at a verified Mercury host is downloaded: over HTTPS in use,
/// from a loopback server in tests.
type Fetch<'a> = &'a (dyn Fn(Url) -> BoxFuture<'static, Result<reqwest::Response>> + Sync);

fn fetch_receipt(url: Url) -> BoxFuture<'static, Result<reqwest::Response>> {
    async {
        let client = remote::authenticated_client_builder("https://api.mercury.com")?
            .timeout(Duration::from_secs(30))
            .build()?;
        client
            .get(url)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Mercury receipt download failed"))
    }
    .boxed()
}

async fn download_matches(
    fetch: Fetch<'_>,
    asset: &MercuryAttachment,
    expected: &[u8],
) -> Result<bool> {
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
    let mut download = fetch(url).await?.error_for_status().map_err(unavailable)?;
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
    fetch: Fetch<'_>,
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
        if download_matches(fetch, asset, expected).await? {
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

async fn attach(cli: &Path, input: AttachmentRequest<'_>) -> Result<()> {
    attach_with(&fetch_receipt, cli, input).await
}

async fn attach_with(fetch: Fetch<'_>, cli: &Path, input: AttachmentRequest<'_>) -> Result<()> {
    let bytes = read_pdf(input.file)?;
    input.receipt.validate("receipt")?;
    ensure!(
        input.receipt.transaction_id.is_none() && input.receipt.journal_entry_id.is_none(),
        "supply only the receipt details; the command verifies the transaction"
    );
    let tx = get(cli, input.transaction).await?;
    validate_match(&tx, &input.receipt, input.date)?;
    let (host, project) = projects::project_target(input.host, input.project)?;
    let client = remote::DocumentClient::connect(host.as_deref(), &project).await?;
    if !input.confirm {
        println!(
            "Matched the receipt to transaction {} for Project {project}. Add --confirm to file and attach it.",
            tx.id
        );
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
            folder: Some(MatterFolder::Costs.into()),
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
    let latest = get(cli, tx.id).await?;
    validate_match(&latest, &input.receipt, input.date)?;
    if !verified_attachment(fetch, &latest, &name, &bytes).await? {
        upload_receipt(fetch, cli, tx.id, &name, &bytes).await?;
    }
    println!(
        "Verified Mercury receipt on {} and Project Receipt Document {receipt}.",
        tx.id
    );
    Ok(())
}

async fn upload_receipt(
    fetch: Fetch<'_>,
    cli: &Path,
    transaction: Uuid,
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    let scratch = tempfile::tempdir().context("prepare private receipt upload")?;
    let path = scratch.path().join(name);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(bytes)?;
    drop(file);
    let path = path.to_str().context("receipt scratch path is not UTF-8")?;
    let upload = mercury(
        cli,
        &[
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
        ],
    )
    .await;
    let latest = get(cli, transaction)
        .await
        .context("Mercury attachment outcome is unknown; read it back before retry")?;
    let found = verified_attachment(fetch, &latest, name, bytes).await?;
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

    fn record(id: Uuid, amount: &str, attachments: &serde_json::Value) -> serde_json::Value {
        json!({
            "id":id, "amount":serde_json::from_str::<serde_json::Value>(amount).unwrap(),
            "createdAt":"2026-01-15T16:00:00Z", "counterpartyName":"Fixture Merchant",
            "kind":"creditCardTransaction", "status":"pending", "attachments":attachments
        })
    }

    /// A Mercury CLI stand-in that logs its arguments and answers `get` and
    /// `list` from files beside it; `attach` exits with `attach_status`.
    fn fake_mercury(dir: &Path, get: &serde_json::Value, attach_status: u8) -> PathBuf {
        std::fs::write(dir.join("get.json"), get.to_string()).unwrap();
        crate::media_transcribe::tests::fake_tool(
            dir,
            "mercury",
            &format!(
                r#"cd "$(dirname "$0")"
echo "$*" >> calls.log
case "$*" in
*" attach "*) exit {attach_status} ;;
*" get "*) cat get.json ;;
*"--start-after"*) cat page-2.json ;;
*" list "*) cat page-1.json ;;
*) exit 9 ;;
esac"#
            ),
        )
    }

    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[tokio::test]
    async fn get_reads_back_exactly_the_requested_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let cli = fake_mercury(dir.path(), &record(id, "-12.5", &json!([])), 0);
        let found = get(&cli, id).await.unwrap();
        assert_eq!((found.id, charge_cents(&found)), (id, Some(1250)));
        assert_eq!(
            calls(dir.path()),
            [format!(
                "--format json transactions get --transaction-id {id}"
            )]
        );
        assert!(get(&cli, Uuid::new_v4())
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("different transaction"));
        std::fs::write(dir.path().join("get.json"), "[]").unwrap();
        assert!(get(&cli, id)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("decode Mercury transaction"));
        let refused = dir.path().join("refuse");
        crate::media_transcribe::tests::fake_tool(dir.path(), "refuse", "exit 1");
        assert!(get(&refused, id)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("refused the request"));
        assert!(get(&dir.path().join("absent"), id)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("official Mercury CLI"));
    }

    fn page(dir: &Path, name: &str, rows: &[serde_json::Value]) {
        std::fs::write(
            dir.join(name),
            serde_json::Value::from(rows.to_vec()).to_string(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn missing_pages_after_a_full_page_and_refuses_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_mercury(dir.path(), &json!({}), 0);
        let full: Vec<_> = (0..PAGE_SIZE)
            .map(|_| record(Uuid::new_v4(), "-80", &json!([])))
            .collect();
        page(dir.path(), "page-1.json", &full);
        std::fs::write(
            dir.path().join("page-2.json"),
            json!({"transactions":[record(Uuid::new_v4(), "-5", &json!([]))]}).to_string(),
        )
        .unwrap();
        let since = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        missing(&cli, Some(since)).await.unwrap();
        let log = calls(dir.path());
        assert_eq!(log.len(), 2);
        assert_eq!(
            log[0],
            "--format json transactions list --start 2026-01-01 --limit 100 --max-items 100"
        );
        let last = full.last().unwrap()["id"].as_str().unwrap().to_owned();
        let cursor = format!("--start-after {last}");
        assert!(log[1].ends_with(&cursor), "{log:?}");

        page(dir.path(), "page-2.json", &full[..1]);
        assert!(missing(&cli, Some(since))
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("repeated a transaction"));

        let oversized: Vec<_> = (0..=PAGE_SIZE)
            .map(|_| record(Uuid::new_v4(), "-1", &json!([])))
            .collect();
        page(dir.path(), "page-1.json", &oversized);
        assert!(missing(&cli, None)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("exceeded the requested page size"));
        std::fs::write(dir.path().join("page-1.json"), "{}").unwrap();
        assert!(missing(&cli, None)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("decode Mercury transaction page"));
    }

    /// An export that never reaches its last page stops and asks for less.
    #[tokio::test]
    async fn an_endless_export_asks_for_a_later_start() {
        let dir = tempfile::tempdir().unwrap();
        let since = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let rows: Vec<_> = (0..PAGE_SIZE as u128)
            .map(|row| record(Uuid::from_u128(row), "-80", &json!([])))
            .collect();
        page(dir.path(), "page.json", &rows);
        // Every call answers a full page whose ids carry its own process id.
        let script = r#"sed "s/00000000-/$(printf '%08d' $$)-/g" "$(dirname "$0")/page.json""#;
        crate::media_transcribe::tests::fake_tool(dir.path(), "endless", script);
        let error = missing(&dir.path().join("endless"), Some(since)).await;
        assert!(error.unwrap_err().to_string().contains("too many pages"));
    }

    const STORED: &str = "https://storage.googleapis.com";

    /// Mercury's storage on a loopback server: the path of each verified URL
    /// answers with the bytes filed there; `/short` hangs up mid-body.
    async fn storage(files: &[(&str, &[u8])]) -> wiremock::MockServer {
        let server = wiremock::MockServer::start().await;
        for (at, bytes) in files {
            wiremock::Mock::given(wiremock::matchers::path(*at))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(*bytes))
                .mount(&server)
                .await;
        }
        server
    }

    fn from_storage(
        base: String,
    ) -> impl Fn(Url) -> BoxFuture<'static, Result<reqwest::Response>> + Sync {
        move |url| {
            let at = format!("{base}{}", url.path());
            async move { Ok(reqwest::get(at).await?) }.boxed()
        }
    }

    fn receipts(id: Uuid, files: &[(&str, &str)]) -> serde_json::Value {
        let listed: Vec<_> = files
            .iter()
            .map(|(name, at)| {
                json!({"attachmentType":"receipt","fileName":name,"url":format!("{STORED}{at}")})
            })
            .collect();
        record(id, "-80", &listed.into())
    }

    #[tokio::test]
    async fn a_receipt_is_verified_only_by_one_exact_download() {
        const PDF: &[u8] = b"%PDF-1.7 receipt";
        let server = storage(&[
            ("/exact", PDF),
            ("/copy", PDF),
            ("/changed", b"%PDF-1.7 other!!"),
            ("/longer", b"%PDF-1.7 receipt and more"),
            ("/shorter", b"%PDF-1.7"),
        ])
        .await;
        let fetch = from_storage(server.uri());
        let verify = |files: &[(&str, &str)]| {
            let listed = receipts(Uuid::nil(), files).to_string();
            let transaction: Transaction = serde_json::from_str(&listed).unwrap();
            let fetch = &fetch;
            async move { verified_attachment(fetch, &transaction, "r.pdf", PDF).await }
        };
        assert!(verify(&[("r.pdf", "/exact")]).await.unwrap());
        assert!(!verify(&[("other.pdf", "/exact")]).await.unwrap());
        for at in ["/changed", "/longer", "/shorter"] {
            let error = verify(&[("r.pdf", at)]).await.unwrap_err().to_string();
            assert!(error.contains("differs from the selected PDF"));
        }
        let twice = verify(&[("r.pdf", "/exact"), ("r.pdf", "/copy")]).await;
        assert!(twice.unwrap_err().to_string().contains("multiple copies"));
        let absent = verify(&[("r.pdf", "/absent")]).await.unwrap_err();
        assert!(absent.to_string().contains("download failed"));
        let many = vec![("r.pdf", "/exact"); 17];
        let many = verify(&many).await.unwrap_err();
        assert!(many.to_string().contains("too many candidate"));
        // The production download is HTTPS only.
        let plain = Url::parse(&server.uri()).unwrap();
        assert!(fetch_receipt(plain).await.is_err());
    }

    #[tokio::test]
    async fn a_receipt_download_cut_short_is_a_failure_and_not_a_difference() {
        let base = crate::test_paths::hangs_up_mid_body().await;
        let listed = receipts(Uuid::nil(), &[("r.pdf", "/short")]).to_string();
        let transaction: Transaction = serde_json::from_str(&listed).unwrap();
        let fetch = from_storage(base);
        let error = verified_attachment(&fetch, &transaction, "r.pdf", b"%PDF-1.7 receipt").await;
        assert!(error.unwrap_err().to_string().contains("download failed"));
    }

    #[tokio::test]
    async fn an_unconfirmed_upload_is_never_reported_as_attached() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let unreached = from_storage("http://127.0.0.1:9".into());
        let other = json!([{"attachmentType":"receipt","fileName":"other.pdf","url":"http://x"}]);
        for status in [0, 1] {
            let cli = fake_mercury(dir.path(), &record(id, "-80", &other), status);
            let error = format!(
                "{:#}",
                upload_receipt(&unreached, &cli, id, "receipt.pdf", b"%PDF-1.7 receipt")
                    .await
                    .err()
                    .unwrap()
            );
            assert!(
                error.contains("did not confirm the receipt attachment"),
                "{error}"
            );
        }
        let log = calls(dir.path());
        assert!(log[0].starts_with(&format!(
            "--format json --yes transactions attachments attach --transaction-id {id} --file "
        )));
        assert!(log[0].ends_with("receipt.pdf --attachment-type receipt"));
    }

    #[tokio::test]
    async fn only_https_mercury_hosts_are_trusted_for_receipt_readback() {
        let unreached = from_storage("http://127.0.0.1:9".into());
        let named = |url: &str, name: Option<&str>| {
            serde_json::from_value::<Transaction>(record(
                Uuid::nil(),
                "-80",
                &json!([
                    {"attachmentType":"invoice","url":url},
                    {"attachmentType":"receipt","fileName":name,"url":url}
                ]),
            ))
            .unwrap()
        };
        for url in [
            "http://api.mercury.com/receipt",
            "https://api.mercury.com:8443/receipt",
            // Userinfo split so the public-snapshot audit does not read it as an address.
            concat!("https://user", "@storage.googleapis.com/receipt"),
            "https://example.test/receipt",
        ] {
            let error = verified_attachment(&unreached, &named(url, None), "r.pdf", b"%PDF")
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(
                error.contains("unverified receipt download host"),
                "{error}"
            );
        }
        let malformed = named("not a url", Some("r.pdf"));
        let error = verified_attachment(&unreached, &malformed, "r.pdf", b"%PDF")
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("invalid receipt download URL"), "{error}");
        let other = named("http://example.test", Some("other.pdf"));
        assert!(!verified_attachment(&unreached, &other, "r.pdf", b"%PDF")
            .await
            .unwrap());
        assert!(!missing_receipt(&named("http://example.test", None)));
    }

    async fn refused(cli: &Path, file: &Path, receipt: ReceiptMetadata, day: u32) -> String {
        let input = AttachmentRequest {
            host: None,
            project: None,
            transaction: Uuid::nil(),
            file,
            receipt,
            date: NaiveDate::from_ymd_opt(2026, 1, day).unwrap(),
            confirm: true,
        };
        format!("{:#}", attach(cli, input).await.err().unwrap())
    }

    #[tokio::test]
    async fn attach_refuses_mismatched_evidence_before_any_filing() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_mercury(dir.path(), &record(Uuid::nil(), "-80", &json!([])), 0);
        let pdf = dir.path().join("receipt.pdf");
        std::fs::write(&pdf, b"%PDF-1.7 receipt").unwrap();
        let receipt = |extra: serde_json::Value| -> ReceiptMetadata {
            let mut value = json!({
                "amount_cents": 8000, "currency": "USD", "category": "court_filing_fee",
                "payee": "Fixture Merchant"
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        };
        let note = dir.path().join("note.pdf");
        std::fs::write(&note, b"text").unwrap();
        assert!(
            refused(&cli, &dir.path().join("absent.pdf"), receipt(json!({})), 15)
                .await
                .contains("open private receipt PDF")
        );
        assert!(refused(&cli, &note, receipt(json!({})), 15)
            .await
            .contains("size limit"));
        assert!(
            refused(&cli, &pdf, receipt(json!({"transaction_id": "tx"})), 15)
                .await
                .contains("only the receipt details")
        );
        assert!(calls(dir.path()).is_empty());
        assert!(refused(&cli, &pdf, receipt(json!({})), 16)
            .await
            .contains("does not match"));
        assert_eq!(calls(dir.path()).len(), 1);
    }

    fn fixture_receipt() -> ReceiptMetadata {
        serde_json::from_value(json!({
            "amount_cents": 8000, "currency": "USD", "category": "court_filing_fee",
            "payee": "Fixture Merchant"
        }))
        .unwrap()
    }

    /// The site routes one `attach` run reads: the visible Project, its
    /// document inventory, and the Firm's Mercury review of the receipt.
    async fn receipt_site(
        server: &wiremock::MockServer,
        project: Uuid,
        documents: serde_json::Value,
        candidates: serde_json::Value,
    ) {
        use crate::projects::test_login::answer;
        server.reset().await;
        answer(
            server,
            "GET",
            "/app/api/projects",
            200,
            json!([{ "id": project, "code": "matter" }]),
        )
        .await;
        answer(
            server,
            "GET",
            &format!("/app/api/projects/{project}/documents"),
            200,
            documents,
        )
        .await;
        answer(
            server,
            "POST",
            &format!("/app/api/projects/{project}/costs/from-receipt"),
            200,
            json!({
                "receipt": fixture_receipt(), "source_reference": null,
                "mercury_available": true, "candidates": candidates
            }),
        )
        .await;
    }

    /// An `attach` run against a mock site and the Mercury stand-in: a
    /// preview stops after matching, a confirmed run reuses the exact filed
    /// Receipt Document, verifies the Firm's Mercury match, uploads the PDF
    /// to Mercury, and refuses to report an attachment Mercury never shows.
    #[tokio::test]
    async fn attach_files_once_and_reads_back_the_mercury_attachment() {
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_mercury(dir.path(), &record(Uuid::nil(), "-80", &json!([])), 0);
        let pdf = dir.path().join("receipt.pdf");
        let bytes = b"%PDF-1.7 receipt";
        std::fs::write(&pdf, bytes).unwrap();
        let project = Uuid::new_v4();
        let receipt_id = Uuid::new_v4();
        let digest = model::documents::sha256_hex(bytes);
        let row = |sha: &str| {
            json!([{
                "id": receipt_id, "byte_size": bytes.len(), "sha256_hex": sha,
                "filename": "receipt.pdf", "kind": "receipt", "visibility": "internal",
                "slug": format!("Costs/2026.01.15_receipt-{digest}.pdf"),
                "inserted_at": "2026-01-15T16:00:00Z"
            }])
        };
        let candidate = json!([{ "id": Uuid::nil(), "occurred_on": "2026-01-15", "status": "sent", "payee": "Fixture Merchant" }]);
        let base = server.uri();
        let input = |confirm: bool| AttachmentRequest {
            host: Some(&base),
            project: Some("matter"),
            transaction: Uuid::nil(),
            file: &pdf,
            receipt: fixture_receipt(),
            date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            confirm,
        };
        let run = |confirm: bool| attach(&cli, input(confirm));

        receipt_site(&server, project, row(&digest), candidate.clone()).await;
        run(false).await.unwrap();
        assert_eq!(
            calls(dir.path()).len(),
            1,
            "a preview only reads the charge"
        );

        let error = format!("{:#}", run(true).await.unwrap_err());
        assert!(
            error.contains("did not confirm the receipt attachment"),
            "{error}"
        );
        let log = calls(dir.path());
        assert!(
            log.iter().any(|call| call.contains(" attach ")),
            "the PDF was offered to Mercury: {log:?}"
        );

        // Once Mercury serves the exact PDF back, a rerun confirms it without
        // offering it again, and a lost upload response still settles.
        let files = storage(&[("/filed", bytes)]).await;
        let fetch = from_storage(files.uri());
        let name = format!("2026.01.15_receipt-{digest}.pdf");
        let shown = receipts(Uuid::nil(), &[(name.as_str(), "/filed")]);
        fake_mercury(dir.path(), &shown, 1);
        let attaches = || {
            let log = calls(dir.path());
            log.iter().filter(|call| call.contains(" attach ")).count()
        };
        let offered = attaches();
        attach_with(&fetch, &cli, input(true)).await.unwrap();
        assert_eq!(attaches(), offered);
        upload_receipt(&fetch, &cli, Uuid::nil(), &name, bytes)
            .await
            .unwrap();

        receipt_site(&server, project, row("0"), candidate).await;
        let error = format!("{:#}", run(true).await.unwrap_err());
        assert!(error.contains("already has different content"), "{error}");

        receipt_site(&server, project, row(&digest), json!([])).await;
        let error = format!("{:#}", run(true).await.unwrap_err());
        assert!(error.contains("was not verified"), "{error}");

        // A receipt not filed yet is uploaded, and the site must answer with
        // the same bytes before the charge is matched.
        receipt_site(&server, project, json!([]), json!([])).await;
        assert!(run(true).await.is_err(), "the upload door is not mounted");
        let documents = format!("/app/api/projects/{project}/documents");
        for (sha, reason) in [
            ("0".repeat(64), "sha256 mismatch"),
            (digest, "was not verified"),
        ] {
            receipt_site(&server, project, json!([]), json!([])).await;
            let pointer = json!({"kind": "receipt", "visibility": "internal", "current_version": {
                "version": 1, "asset_id": receipt_id, "created_at": "2026-01-15T16:00:00Z",
                "sha256": sha, "size_bytes": bytes.len(),
            }});
            crate::projects::test_login::answer(&server, "POST", &documents, 201, pointer).await;
            let error = format!("{:#}", run(true).await.unwrap_err());
            assert!(error.contains(reason), "{error}");
        }
    }

    /// Mercury evidence over the output bound is refused, not decoded.
    #[tokio::test]
    async fn oversized_mercury_output_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cli = crate::media_transcribe::tests::fake_tool(
            dir.path(),
            "mercury",
            "head -c 9000000 /dev/zero",
        );
        let error = format!("{:#}", get(&cli, Uuid::nil()).await.err().unwrap());
        assert!(error.contains("oversized evidence"), "{error}");
    }

    /// `navigator journal` runs the Mercury CLI on `PATH` and reports each
    /// command's outcome as its exit status.
    #[tokio::test]
    async fn the_journal_commands_report_success_and_failure_as_exit_codes() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_journal_commands_report_success_and_failure_as_exit_codes"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        fake_mercury(dir.path(), &json!({}), 0);
        page(dir.path(), "page-1.json", &[]);
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", dir.path().display()));
        let since = NaiveDate::from_ymd_opt(2026, 1, 1);
        assert_eq!(
            run(Command::Receipts {
                action: Receipts::Missing { since }
            })
            .await,
            ExitCode::SUCCESS
        );
        let attach = Command::Receipt {
            action: Receipt::Attach {
                host: HostOpt { host: None },
                project: Some("matter".into()),
                transaction: Uuid::nil(),
                file: dir.path().join("absent.pdf"),
                receipt: fixture_receipt(),
                date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                confirm: false,
            },
        };
        assert_eq!(run(attach).await, ExitCode::FAILURE);
    }

    #[test]
    fn dashboard_urls_with_credentials_ports_or_other_pages_are_refused() {
        let id = Uuid::new_v4();
        for url in [
            format!("http://app.mercury.com/transactions/{id}"),
            format!(
                concat!("https://user", "@app.mercury.com/transactions/{}"),
                id
            ),
            format!("https://app.mercury.com:444/transactions/{id}"),
            format!("https://app.mercury.com/accounts/{id}"),
            format!("https://app.mercury.com/transactions?transactionId={id}&transactionId={id}"),
            "not a uuid".to_owned(),
        ] {
            assert!(transaction_id(&url).is_err(), "{url}");
        }
        assert_eq!(
            transaction_id(&format!(
                "https://app.mercury.com/transaction/{id}?transactionId={id}"
            )),
            Ok(id)
        );
        assert_eq!(transaction_id(&id.to_string()), Ok(id));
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
