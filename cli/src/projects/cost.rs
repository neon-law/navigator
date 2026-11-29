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
    /// Post the filed receipt as a confirmed, unbilled expense.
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
        /// Confirm the receipt amount and post the cost.
        #[arg(long, required = true)]
        confirm: bool,
    },
}

#[derive(serde::Deserialize)]
struct PostedCost {
    id: Uuid,
}

pub async fn run(action: CostCmd) -> ExitCode {
    let CostCmd::Create {
        host,
        project,
        receipt,
        occurred_on,
        confirm: _,
    } = action;
    match create(
        host.host.as_deref(),
        project.as_deref(),
        receipt,
        occurred_on,
    )
    .await
    {
        Ok((id, true)) => {
            println!("Posted Project Cost {id}");
            ExitCode::SUCCESS
        }
        Ok((id, false)) => {
            println!("Skipped existing Project Cost {id}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project cost create: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn create(
    host: Option<&str>,
    project: Option<&str>,
    receipt_document_id: Uuid,
    occurred_on: NaiveDate,
) -> Result<(Uuid, bool)> {
    let (host, project) = super::project_target(host, project)?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let id = super::surfaces::resolve_project_id(&base, &token, &project).await?;
    let response = remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!("{base}/app/api/projects/{id}/costs/from-receipt"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "receipt_document_id": receipt_document_id,
            "occurred_on": occurred_on,
        }))
        .send()
        .await
        .context("post receipt as a Project Cost")?;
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
    let cost: PostedCost = serde_json::from_str(&body).context("parse Project Cost response")?;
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
        }
    }

    #[tokio::test]
    async fn create_fails_before_login_without_a_project() {
        let receipt = Uuid::now_v7();
        let error = create(None, None, receipt, occurred_on())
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
        let posted = create(Some(&host), Some(PROJECT), receipt, occurred_on())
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
        let skipped = create(Some(&host), Some(PROJECT), receipt, occurred_on())
            .await
            .unwrap();
        assert_eq!(skipped, (cost, false));
        assert_eq!(
            run(command(Some(&host), Some(PROJECT), receipt)).await,
            ExitCode::SUCCESS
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
        let duplicate = create(Some(&host), Some(PROJECT), receipt, occurred_on())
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
        let missing = create(Some(&host), Some(PROJECT), receipt, occurred_on())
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
        let unparsed = create(Some(&host), Some(PROJECT), receipt, occurred_on())
            .await
            .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse Project Cost response"),
            "{unparsed:#}"
        );
    }
}
