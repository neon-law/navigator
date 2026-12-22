//! CLI adapter for the audited participant DRI designation and removal doors.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use uuid::Uuid;

use crate::{
    projects::{manifest, surfaces},
    remote,
};

pub async fn dri(host: Option<&str>, project: Option<&str>, row: Uuid, clear: bool) -> ExitCode {
    let method = if clear {
        reqwest::Method::DELETE
    } else {
        reqwest::Method::PUT
    };
    match change(host, project, row, method, "/dri").await {
        Ok(()) => {
            println!(
                "participant DRI {}",
                if clear { "cleared" } else { "designated" }
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project participant dri: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn coordinates(host: Option<&str>, project: Option<&str>) -> Result<(String, String, Uuid)> {
    let local = manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    let id = surfaces::resolve_project_id(&base, &token, project).await?;
    Ok((base, token, id))
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Participant {
    person_id: Uuid,
    #[serde(flatten)]
    fields: serde_json::Map<String, serde_json::Value>,
}

pub async fn add(host: Option<&str>, project: Option<&str>, person_id: Uuid) -> ExitCode {
    let result: Result<serde_json::Value> = async {
        let (base, token, id) = coordinates(host, project).await?;
        post_participant(&base, &token, id, person_id).await
    }
    .await;
    match result {
        Ok(row) => {
            println!("{row}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project participant add: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Add an existing Person to the Project under the participation their role derives, and return the saved row.
pub(crate) async fn post_participant(
    base: &str,
    token: &str,
    project_id: Uuid,
    person_id: Uuid,
) -> Result<serde_json::Value> {
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/projects/{project_id}/participants"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(&serde_json::json!({"person_id": person_id}))
        .send()
        .await
        .context("add Project participant")?;
    let status = response.status();
    if status != reqwest::StatusCode::CREATED {
        let body = response.json::<serde_json::Value>().await.ok();
        let message = body
            .as_ref()
            .and_then(|body| body["message"].as_str())
            .unwrap_or("participant add refused");
        return Err(anyhow!("{message} (HTTP {status})"));
    }
    let row: Participant = response
        .json()
        .await
        .context("parse Project participation")?;
    Ok(serde_json::json!(row))
}

pub async fn list(host: Option<&str>, project: Option<&str>, person_id: Option<Uuid>) -> ExitCode {
    let result = async {
        let (base, token, id) = coordinates(host, project).await?;
        let response = reqwest::Client::new()
            .get(format!("{base}/app/api/projects/{id}/participants"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(token)
            .send()
            .await
            .context("list participants")?;
        if !response.status().is_success() {
            return Err(anyhow!("participant list refused: {}", response.status()));
        }
        let mut rows: Vec<Participant> = response.json().await.context("parse participants")?;
        if let Some(id) = person_id {
            rows.retain(|row| row.person_id == id);
        }
        println!("{}", serde_json::to_string(&rows)?);
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project participant list: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn remove(host: Option<&str>, project: Option<&str>, row: Uuid) -> ExitCode {
    match change(host, project, row, reqwest::Method::DELETE, "").await {
        Ok(()) => {
            println!("Project participant removed");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project participant remove: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn change(
    host: Option<&str>,
    project: Option<&str>,
    row: Uuid,
    method: reqwest::Method,
    suffix: &str,
) -> Result<()> {
    let (base, token, id) = coordinates(host, project).await?;
    change_at(&base, &token, id, row, method, suffix).await
}

async fn change_at(
    base: &str,
    token: &str,
    id: Uuid,
    row: Uuid,
    method: reqwest::Method,
    suffix: &str,
) -> Result<()> {
    let request = reqwest::Client::new()
        .request(
            method,
            format!("{base}/app/api/projects/{id}/participants/{row}{suffix}"),
        )
        .timeout(Duration::from_secs(30))
        .bearer_auth(token);
    let response = remote::send(request)
        .await
        .context("change Project participation")?;
    if response.status() != reqwest::StatusCode::NO_CONTENT {
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT
            && response
                .json::<serde_json::Value>()
                .await
                .is_ok_and(|body| body["error"] == "dri_lockout")
        {
            return Err(anyhow!(
                "designate another lawyer DRI on this Project first"
            ));
        }
        return Err(anyhow!("participant change refused: {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn the_dri_and_list_verbs_report_the_sites_answer() {
        use crate::projects::test_login::{answer, site};
        let (id, row) = (Uuid::now_v7(), Uuid::now_v7());
        let (server, _login) =
            site(serde_json::json!([{"id": id, "code": "sample-project"}])).await;
        let host = server.uri();
        let project = Some("sample-project");
        assert_eq!(
            dri(Some(&host), project, row, false).await,
            ExitCode::FAILURE
        );
        assert_eq!(list(Some(&host), project, None).await, ExitCode::FAILURE);

        let route = format!("/app/api/projects/{id}/participants");
        for verb in ["PUT", "DELETE"] {
            Mock::given(method(verb))
                .and(path(format!("{route}/{row}/dri")))
                .respond_with(ResponseTemplate::new(204))
                .mount(&server)
                .await;
        }
        assert_eq!(
            dri(Some(&host), project, row, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            dri(Some(&host), project, row, true).await,
            ExitCode::SUCCESS
        );
        let rows = serde_json::json!([{"person_id": row, "role": "lawyer"}, {"person_id": id}]);
        answer(&server, "GET", &route, 200, rows).await;
        assert_eq!(
            list(Some(&host), project, Some(row)).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn dri_designation_and_clearing_declare_a_zero_length_body() {
        let server = MockServer::start().await;
        let (id, row) = (Uuid::now_v7(), Uuid::now_v7());
        let route = format!("/app/api/projects/{id}/participants/{row}/dri");
        for verb in [reqwest::Method::PUT, reqwest::Method::DELETE] {
            Mock::given(method(verb.as_str()))
                .and(path(&route))
                .and(header("content-length", "0"))
                .respond_with(ResponseTemplate::new(204))
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method(verb.as_str()))
                .and(path(&route))
                .respond_with(ResponseTemplate::new(411))
                .with_priority(10)
                .mount(&server)
                .await;
            change_at(&server.uri(), "a-token", id, row, verb, "/dri")
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_checkout_supplies_the_project_and_host_for_participants() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_supplies_the_project_and_host_for_participants"
        )) {
            return;
        }
        let id = Uuid::from_u128(1);
        let (server, _login) = site(serde_json::json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let error = coordinates(None, None).await.unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error}");

        let manifest = format!("host: {}\nproject: acme\n", server.uri());
        std::fs::write("navigator.yaml", manifest).unwrap();
        let route = format!("/app/api/projects/{id}/participants");
        answer(&server, "GET", &route, 200, serde_json::json!([])).await;
        assert_eq!(list(None, None, None).await, ExitCode::SUCCESS);

        let error = post_participant("http://127.0.0.1:1", "synthetic", id, id).await;
        assert!(error.is_err());
    }
}
