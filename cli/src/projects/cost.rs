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
    /// Copy a receipt (an emailed .eml, a PDF, a photo) into this checkout's documents/Costs/ under the firm's
    /// dated name. The original stays where it is: an email filed under mail/ is copied, never moved. Upload the
    /// copy with `navigator project sync --only`, then record its expense.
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
    /// process-service, copies, travel, mileage, expert-fees, ai-model-usage or other.
    #[arg(long, requires = "amount")]
    category: Option<String>,
    /// Three-letter currency. Defaults to USD.
    #[arg(long, requires = "amount")]
    currency: Option<String>,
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
        Ok(Some(serde_json::json!({
            "amount_cents": amount_cents(amount)?,
            "payee": self.payee.as_deref().unwrap_or_default().trim(),
            "category": category,
            "currency": self.currency.as_deref().map_or("USD", str::trim).to_ascii_uppercase(),
        })))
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

/// Copy `from` into the checkout's `documents/Costs/`, never over an existing file. Returns the copy's path from
/// the checkout root.
fn file_receipt(
    here: &std::path::Path,
    from: &std::path::Path,
    name: Option<&str>,
    today: NaiveDate,
) -> Result<String> {
    let root = here
        .ancestors()
        .find(|dir| dir.join(crate::projects::manifest::FILE).is_file())
        .context("run this inside a matter checkout: no navigator.yaml here or above")?;
    anyhow::ensure!(from.is_file(), "{} is not a file", from.display());
    let original = from
        .file_name()
        .and_then(|n| n.to_str())
        .context("the receipt's file name is not readable")?;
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
    let costs = root.join("documents").join("Costs");
    std::fs::create_dir_all(&costs).with_context(|| format!("create {}", costs.display()))?;
    let target = costs.join(&name);
    // Never replace a filed receipt.
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .with_context(|| format!("documents/Costs/{name} already exists or cannot be written"))?;
    let mut input =
        std::fs::File::open(from).with_context(|| format!("read {}", from.display()))?;
    std::io::copy(&mut input, &mut out)
        .with_context(|| format!("copy into {}", target.display()))?;
    Ok(format!("documents/Costs/{name}"))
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
        CostCmd::FileReceipt { from, name } => {
            let here = match std::env::current_dir() {
                Ok(here) => here,
                Err(error) => {
                    eprintln!("navigator project cost: {error}");
                    return ExitCode::FAILURE;
                }
            };
            let today = chrono::Local::now().date_naive();
            return match file_receipt(&here, &from, name.as_deref(), today) {
                Ok(relative) => {
                    println!("Copied {} to {relative}", from.display());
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
        .post(format!("{base}/app/api/projects/{id}/costs/{route}"))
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
    post_cost(host, project, "from-receipt", input).await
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
        println!("Mercury search is unavailable for this Project. Use --confirm to record an unmatched cost.");
    } else if review.candidates.is_empty() {
        println!("No Mercury charge matches. Use --confirm to record an unmatched cost.");
    } else {
        for candidate in review.candidates {
            println!(
                "{} · {} · {} · {}",
                candidate.id, candidate.occurred_on, candidate.status, candidate.payee
            );
        }
        println!("Use --confirm --transaction-id <uuid> to accept a match.");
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

    #[test]
    fn a_receipt_is_copied_into_costs_under_its_dated_name() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(
            receipt_name("2026.11.20_Regal Invoice #88.PDF", today),
            "2026.11.20_regal-invoice-88.pdf"
        );
        assert_eq!(
            receipt_name("Direct Legal receipt.eml", today),
            "2026.12.05_direct-legal-receipt.eml"
        );
        assert_eq!(receipt_name("???.pdf", today), "2026.12.05_receipt.pdf");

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
        let relative = file_receipt(&mail, &email, None, today).unwrap();
        assert_eq!(
            relative,
            "documents/Costs/2026.12.05_direct-legal-receipt.eml"
        );
        let copy = checkout.path().join(&relative);
        assert_eq!(
            std::fs::read(&copy).unwrap(),
            std::fs::read(&email).unwrap()
        );
        assert!(email.is_file(), "the email stays in mail/");
        // A second copy never replaces the first; a path is not a name; outside a checkout nothing is copied.
        assert!(file_receipt(&mail, &email, None, today).is_err());
        assert!(file_receipt(&mail, &email, Some("../x.eml"), today).is_err());
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(file_receipt(elsewhere.path(), &email, None, today).is_err());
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
        };
        assert_eq!(
            details.fields().unwrap(),
            Some(serde_json::json!({
                "amount_cents": 187_500,
                "payee": "Regal Court Reporting",
                "category": "deposition_and_court_reporter",
                "currency": "USD",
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
}
