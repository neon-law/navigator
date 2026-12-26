//! `navigator project jurisdiction list` and `navigator project jurisdiction set` — which court a Project sits in.
//!
//! `set` writes the one field through `PUT /app/api/projects/{id}/jurisdiction`. It reads no checkout and moves no
//! document, unlike a full `navigator project sync`, which also carries `project.jurisdiction` from the manifest.

use std::process::ExitCode;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use super::reference::{coordinates, host_from_manifest};
use crate::remote;

#[derive(serde::Deserialize)]
struct Row {
    code: String,
    name: String,
    jurisdiction_type: String,
}

async fn within(base: &str, token: &str, code: &str) -> Result<Vec<Row>> {
    reqwest::Client::new()
        .get(format!("{base}/app/api/jurisdictions"))
        .query(&[("within", code)])
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .send()
        .await
        .context("list jurisdictions")?
        .error_for_status()
        .context("list jurisdictions")?
        .json()
        .await
        .context("read jurisdictions")
}

fn print_rows(rows: &[Row]) {
    for row in rows {
        println!("{}  {}  ({})", row.code, row.name, row.jurisdiction_type);
    }
}

fn finish(verb: &str, result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project jurisdiction {verb}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Codes are uppercase; a lowercase one typed by hand means the same row.
fn canonical(code: &str) -> String {
    code.trim().to_ascii_uppercase()
}

pub async fn list(host: Option<&str>, code: &str) -> ExitCode {
    let result = async {
        let (base, token) = remote::resolve(host_from_manifest(host).as_deref())?;
        let code = canonical(code);
        let rows = within(&base, &token, &code).await?;
        if rows.is_empty() {
            println!("No narrower jurisdiction is recorded inside {code}.");
        }
        print_rows(&rows);
        Ok(())
    }
    .await;
    finish("list", result)
}

pub async fn set(host: Option<&str>, project: Option<&str>, code: &str) -> ExitCode {
    let result = async {
        let (base, token, id) = coordinates(host, project).await?;
        let code = canonical(code);
        let response = reqwest::Client::new()
            .put(format!("{base}/app/api/projects/{id}/jurisdiction"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await
            .context("set the Project's jurisdiction")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            bail!("Navigator refused {code} (HTTP {status}): {body}");
        }
        println!("jurisdiction: {code}");
        let narrower = within(&base, &token, &code).await?;
        if !narrower.is_empty() {
            println!("Narrower jurisdictions inside {code}, if the venue supports one:");
            print_rows(&narrower);
        }
        Ok(())
    }
    .await;
    finish("set", result)
}

#[cfg(test)]
mod tests {
    use super::{list, set};
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn inside(server: &MockServer, code: &str, rows: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path("/app/api/jurisdictions"))
            .and(query_param("within", code))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn set_writes_one_code_and_reads_the_narrower_rows() {
        let project = uuid::Uuid::new_v4();
        let (server, _login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": project, "code": "acme" }]),
        )
        .await;
        let row = serde_json::json!([{
            "code": "NV-EXAMPLE", "name": "Example County", "jurisdiction_type": "county"
        }]);
        inside(&server, "NV", row).await;
        inside(&server, "NV-EXAMPLE", serde_json::json!([])).await;
        for (code, status) in [("NV", 204), ("NV-EXAMPLE", 204), ("ZZ", 422)] {
            Mock::given(method("PUT"))
                .and(path(format!("/app/api/projects/{project}/jurisdiction")))
                .and(body_json(serde_json::json!({ "code": code })))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&server)
                .await;
        }
        let uri = server.uri();
        let run = |code: &'static str| set(Some(&uri), Some("acme"), code);
        assert_eq!(run(" nv ").await, ExitCode::SUCCESS);
        assert_eq!(run("NV-EXAMPLE").await, ExitCode::SUCCESS);
        assert_eq!(run("ZZ").await, ExitCode::FAILURE);
        assert_eq!(list(Some(&uri), "nv").await, ExitCode::SUCCESS);
        assert_eq!(list(Some(&uri), "NV-EXAMPLE").await, ExitCode::SUCCESS);
        // No answer is mounted for this code, so the read fails.
        assert_eq!(list(Some(&uri), "ZZ").await, ExitCode::FAILURE);
    }
}
