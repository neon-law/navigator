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
    },
    /// File a closed month's Matter Workspace usage statement and post it as
    /// a confirmed, unbilled AI model usage cost at the provider's price.
    WorkspaceUsage {
        #[command(flatten)]
        host: HostOpt,
        /// Project code. Defaults to the Project checkout's code.
        #[arg(long)]
        project: Option<String>,
        /// The closed billing month (YYYY-MM).
        #[arg(long)]
        period: String,
        /// Confirm the statement amount and post the cost.
        #[arg(long, required = true)]
        confirm: bool,
    },
}

#[derive(serde::Deserialize)]
struct PostedCost {
    id: Uuid,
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
        } => {
            if !confirm {
                return match preview(
                    host.host.as_deref(),
                    project.as_deref(),
                    receipt,
                    occurred_on,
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
            )
            .await
            .map(Some)
        }
        CostCmd::WorkspaceUsage {
            host,
            project,
            period,
            confirm: _,
        } => workspace_usage(host.host.as_deref(), project.as_deref(), &period).await,
    };
    match outcome {
        Ok(Some((id, true))) => {
            println!("Posted Project Cost {id}");
            ExitCode::SUCCESS
        }
        Ok(Some((id, false))) => {
            println!("Recorded Project Cost {id} already exists");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("No billable workspace usage that month; nothing posted");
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

async fn workspace_usage(
    host: Option<&str>,
    project: Option<&str>,
    period: &str,
) -> Result<Option<(Uuid, bool)>> {
    #[derive(serde::Deserialize)]
    struct Posted {
        cost: Option<PostedCost>,
    }
    let (body, created) = post_cost(
        host,
        project,
        "workspace-usage",
        serde_json::json!({ "period": period }),
    )
    .await?;
    let posted: Posted = serde_json::from_str(&body).context("parse Project Cost response")?;
    Ok(posted.cost.map(|cost| (cost.id, created)))
}

async fn receipt_command(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    preview: bool,
    transaction_id: Option<Uuid>,
) -> Result<(String, bool)> {
    let mut input = serde_json::json!({
        "receipt_document_id": receipt_document_id,
        "occurred_on": occurred_on,
    });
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
) -> Result<Review> {
    let (body, _) =
        receipt_command(host, project, receipt_document_id, occurred_on, true, None).await?;
    serde_json::from_str(&body).context("parse receipt review response")
}

pub(crate) async fn verify_mercury_receipt_match(
    host: Option<&str>,
    project: &str,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
    transaction_id: Uuid,
) -> Result<()> {
    let review = receipt_review(host, Some(project), receipt_document_id, occurred_on).await?;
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
) -> Result<()> {
    let review = receipt_review(host, project, receipt_document_id, occurred_on).await?;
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
        }
    }

    #[tokio::test]
    async fn create_fails_before_login_without_a_project() {
        let receipt = Uuid::now_v7();
        let error = create(None, None, receipt, occurred_on(), None)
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
        let posted = create(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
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
        let skipped = create(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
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
        preview(Some(&host), Some(PROJECT), receipt, occurred_on())
            .await
            .unwrap();
        assert_eq!(
            create(
                Some(&host),
                Some(PROJECT),
                receipt,
                occurred_on(),
                Some(transaction)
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
        let duplicate = create(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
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
        let missing = create(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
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
        let unparsed = create(Some(&host), Some(PROJECT), receipt, occurred_on(), None)
            .await
            .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse Project Cost response"),
            "{unparsed:#}"
        );
    }

    #[tokio::test]
    async fn workspace_usage_posts_the_month_or_reports_nothing_to_post() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let cost = Uuid::now_v7();
        let _login = test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let route = format!("/app/api/projects/{project_id}/costs/workspace-usage");
        Mock::given(method("POST"))
            .and(path(route.clone()))
            .and(body_json(serde_json::json!({"period": "2026-11"})))
            .respond_with(ResponseTemplate::new(201).set_body_json(
                serde_json::json!({"cost": {"id": cost}, "statement_document_id": Uuid::now_v7()}),
            ))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(route))
            .and(body_json(serde_json::json!({"period": "2026-10"})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"cost": null, "statement_document_id": null}),
                ),
            )
            .mount(&server)
            .await;
        assert_eq!(
            workspace_usage(Some(&host), Some(PROJECT), "2026-11")
                .await
                .unwrap(),
            Some((cost, true))
        );
        assert_eq!(
            workspace_usage(Some(&host), Some(PROJECT), "2026-10")
                .await
                .unwrap(),
            None
        );
        let command = CostCmd::WorkspaceUsage {
            host: HostOpt { host: Some(host) },
            project: Some(PROJECT.into()),
            period: "2026-10".into(),
            confirm: true,
        };
        assert_eq!(run(command).await, ExitCode::SUCCESS);
    }
}
