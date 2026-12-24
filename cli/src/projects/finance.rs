//! Start and read a Project's finance aggregate run through its authenticated,
//! matter-scoped API (`POST`/`GET /app/api/projects/{id}/finance`). The run
//! reads `finance/<code>/input.json` already in the deployment's storage; this
//! module never writes it.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use crate::{
    projects::{manifest, surfaces},
    remote,
};

/// Resolve the deployment and the Project's id: the explicit code, else the
/// checkout's `project.name`.
async fn resolve(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, uuid::Uuid)> {
    let local = manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass a Project code or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    let id = surfaces::resolve_project_id(&base, &token, project).await?;
    Ok((base, token, id))
}

/// `navigator project finance run`: queue a run, print its `run_id`.
pub async fn run(host: Option<&str>, project: Option<&str>) -> ExitCode {
    match start(host, project).await {
        Ok(run_id) => {
            println!("{run_id}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project finance run: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn start(host: Option<&str>, project: Option<&str>) -> Result<String> {
    let (base, token, id) = resolve(host, project).await?;
    let request = reqwest::Client::new()
        .post(format!("{base}/app/api/projects/{id}/finance/run"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token);
    let response = crate::remote::send(request)
        .await
        .context("start finance run")?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!("finance run failed: {status}"));
    }
    let body: serde_json::Value = response.json().await.context("parse finance run")?;
    body["run_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("finance run answered without a run_id"))
}

/// `navigator project finance show`: read the stored report.
pub async fn show(host: Option<&str>, project: Option<&str>, json: bool) -> ExitCode {
    match read(host, project).await {
        Ok(Some(report)) => {
            if json {
                println!("{report}");
            } else {
                print_report(&report);
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            eprintln!("navigator project finance show: no run stored yet");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("navigator project finance show: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn read(host: Option<&str>, project: Option<&str>) -> Result<Option<serde_json::Value>> {
    let (base, token, id) = resolve(host, project).await?;
    let response = reqwest::Client::new()
        .get(format!("{base}/app/api/projects/{id}/finance"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .send()
        .await
        .context("read finance report")?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(anyhow!("finance read failed: {status}"));
    }
    response
        .json()
        .await
        .map(Some)
        .context("parse finance report")
}

fn print_report(report: &serde_json::Value) {
    for field in ["source", "run_id", "computed_at"] {
        println!("{field}: {}", report[field].as_str().unwrap_or("none"));
    }
    if let Some(totals) = report["totals"].as_object() {
        println!("totals:");
        for (key, value) in totals {
            println!("  {key}: {value}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_login::{answer, site};
    use serde_json::json;

    #[tokio::test]
    async fn a_run_is_queued_and_its_report_read_through_the_matter_scoped_api() {
        let id = uuid::Uuid::from_u128(41);
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let host = server.uri();
        let project = Some("sample-matter");

        // Nothing stored yet: the read reports absence, not an error.
        assert_eq!(read(Some(&host), project).await.unwrap(), None);
        assert_eq!(show(Some(&host), project, false).await, ExitCode::FAILURE);

        let runs = format!("/app/api/projects/{id}/finance/run");
        answer(&server, "POST", &runs, 202, json!({"run_id": "run-1"})).await;
        assert_eq!(start(Some(&host), project).await.unwrap(), "run-1");
        assert_eq!(run(Some(&host), project).await, ExitCode::SUCCESS);

        let report = format!("/app/api/projects/{id}/finance");
        let stored = json!({
            "source": "finance/sample-matter/input.json",
            "run_id": "run-1",
            "totals": {"billed": 1200, "collected": 900},
        });
        answer(&server, "GET", &report, 200, stored.clone()).await;
        assert_eq!(read(Some(&host), project).await.unwrap(), Some(stored));
        assert_eq!(show(Some(&host), project, false).await, ExitCode::SUCCESS);
        assert_eq!(show(Some(&host), project, true).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn failed_or_incomplete_answers_are_errors() {
        let id = uuid::Uuid::from_u128(42);
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let host = server.uri();
        let project = Some("sample-matter");
        answer(
            &server,
            "POST",
            &format!("/app/api/projects/{id}/finance/run"),
            200,
            json!({"queued": true}),
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}/finance"),
            500,
            json!({}),
        )
        .await;
        let error = start(Some(&host), project).await.unwrap_err().to_string();
        assert!(error.contains("without a run_id"), "{error}");
        let error = read(Some(&host), project).await.unwrap_err().to_string();
        assert!(error.contains("finance read failed: 500"), "{error}");
        assert_eq!(show(Some(&host), project, true).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_refused_run_and_a_missing_project_fail_the_command() {
        let id = uuid::Uuid::from_u128(43);
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let host = server.uri();
        answer(
            &server,
            "POST",
            &format!("/app/api/projects/{id}/finance/run"),
            403,
            json!({}),
        )
        .await;
        let error = start(Some(&host), Some("sample-matter"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("finance run failed: 403"), "{error}");
        assert_eq!(
            run(Some(&host), Some("sample-matter")).await,
            ExitCode::FAILURE
        );
        // Outside a checkout, the Project code is required.
        let error = resolve(Some(&host), None).await.unwrap_err().to_string();
        assert!(error.contains("pass a Project code"), "{error}");
    }

    #[tokio::test]
    async fn a_checkout_supplies_the_project_and_host_for_a_finance_run() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_supplies_the_project_and_host_for_a_finance_run"
        )) {
            return;
        }
        let id = uuid::Uuid::from_u128(44);
        let (server, _login) = site(json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let error = start(None, None).await.unwrap_err();
        assert!(error.to_string().contains("pass a Project code"), "{error}");
        let manifest = format!("host: {}\nproject: acme\n", server.uri());
        std::fs::write("navigator.yaml", manifest).unwrap();
        let runs = format!("/app/api/projects/{id}/finance/run");
        answer(&server, "POST", &runs, 202, json!({"run_id": "run-1"})).await;
        assert_eq!(start(None, None).await.unwrap(), "run-1");
    }

    /// A report whose run stored no totals still prints.
    #[tokio::test]
    async fn a_report_without_totals_is_shown() {
        let id = uuid::Uuid::from_u128(43);
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let door = format!("/app/api/projects/{id}/finance");
        answer(&server, "GET", &door, 200, json!({"run_id": "run-1"})).await;
        let host = server.uri();
        assert_eq!(
            show(Some(&host), Some("sample-matter"), false).await,
            ExitCode::SUCCESS
        );
    }
}
