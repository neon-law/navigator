//! `navigator site firm provision-forgejo <slug>`: ask a deployment to create
//! or reconcile a Firm's Forgejo organization.
//!
//! The deployment does the work with its own provisioning identity
//! (`POST /app/api/firms/{id}/forgejo-organization`); this verb only resolves
//! the Firm from the caller's authorized directory and reports the outcome.
//! Its output is built from the server's answer, never from the argument.

use std::process::ExitCode;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

#[derive(Deserialize)]
struct VisibleFirm {
    id: uuid::Uuid,
    slug: Option<String>,
}

#[derive(Deserialize)]
struct Provisioned {
    organization: String,
    owner_login: String,
    created: bool,
    made_private: bool,
    owner_added: bool,
    library_main: Option<String>,
}

#[must_use]
pub fn refusal(status: reqwest::StatusCode, body: &str) -> String {
    let value = serde_json::from_str::<serde_json::Value>(body).ok();
    let message = value
        .as_ref()
        .and_then(|value| {
            value["message"]
                .as_str()
                .or_else(|| value["error"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.lines().next().unwrap_or_default().trim().to_string());
    format!("{status}: {message}")
}

/// Resolve the Firm whose slug is `slug` and provision its organization.
/// Returns the one-line report.
async fn provision_at(base: &str, token: &str, slug: &str, library: bool) -> Result<String> {
    let http = reqwest::Client::new();
    let response = http
        .get(format!("{base}/app/api/firms"))
        .bearer_auth(token)
        .send()
        .await
        .context("GET /app/api/firms")?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("list Firms failed: {}", refusal(status, &body));
    }
    let firms: Vec<VisibleFirm> =
        serde_json::from_str(&body).context("parse GET /app/api/firms")?;
    let needle = slug.trim();
    let firm = firms
        .into_iter()
        .find(|firm| firm.slug.as_deref() == Some(needle))
        .ok_or_else(|| anyhow!("no Firm with that slug is visible to this caller"))?;

    let mut request = http
        .post(format!(
            "{base}/app/api/firms/{}/forgejo-organization",
            firm.id
        ))
        .bearer_auth(token)
        // An empty JSON object supplies the Content-Length required by the ingress.
        .json(&serde_json::json!({}));
    if library {
        request = request.query(&[("library", true)]);
    }
    let response = request
        .send()
        .await
        .context("POST /app/api/firms/{id}/forgejo-organization")?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!(
            "Forgejo organization provisioning refused: {}",
            refusal(status, &body)
        );
    }
    let report: Provisioned =
        serde_json::from_str(&body).context("parse the provisioning report")?;
    let organization = if report.created {
        "created"
    } else if report.made_private {
        "made private"
    } else {
        "already present"
    };
    let owner = if report.owner_added {
        "added to its owners team"
    } else {
        "already in its owners team"
    };
    let mut outcome = format!(
        "organization {}: {organization}; {} {owner}",
        report.organization, report.owner_login
    );
    if library {
        use std::fmt::Write as _;
        let main = report
            .library_main
            .context("the deployment did not verify Firm Library main")?;
        write!(outcome, "; Firm Library main verified at {main}")?;
    }
    Ok(outcome)
}

/// `navigator site firm provision-forgejo`.
pub async fn provision(host: Option<&str>, slug: &str, library: bool) -> ExitCode {
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        provision_at(&base, &token, slug, library).await
    }
    .await;
    match result {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::provision_at;
    use serde_json::json;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const FIRM: &str = "0192f0a0-0000-7000-8000-000000000001";

    async fn directory(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .and(header("authorization", "Bearer session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": FIRM, "name": "Example Law PC", "slug": "example-law-pc" }
            ])))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn the_firm_is_resolved_by_slug_and_the_server_report_is_printed() {
        let server = MockServer::start().await;
        directory(&server).await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{FIRM}/forgejo-organization")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": FIRM, "organization": "example-law-pc", "forgejo_id": 7,
                "owner_login": "firm-account", "created": true, "made_private": false,
                "owner_added": true, "provisioned_at": "2026-11-01T00:00:00Z",
                "reconciled_at": "2026-11-01T00:00:00Z"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let report = provision_at(&server.uri(), "session", "example-law-pc", false)
            .await
            .unwrap();
        assert_eq!(
            report,
            "organization example-law-pc: created; firm-account added to its owners team"
        );
    }

    #[tokio::test]
    async fn the_library_is_opt_in_and_reports_its_verified_main() {
        let server = MockServer::start().await;
        directory(&server).await;
        let main = "a".repeat(40);
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{FIRM}/forgejo-organization")))
            .and(wiremock::matchers::query_param("library", "true"))
            .and(body_json(json!({})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "organization": "example-law-pc", "owner_login": "firm-account",
                "created": false, "made_private": false, "owner_added": false,
                "library_main": main,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let report = provision_at(&server.uri(), "session", "example-law-pc", true)
            .await
            .unwrap();
        assert!(report.ends_with(&format!("; Firm Library main verified at {main}")));
    }

    /// ENG-1226: GKE's ingress answers a bodiless POST (no `Content-Length`)
    /// with 411 Length Required, so the write must carry an explicit body.
    #[tokio::test]
    async fn the_provisioning_post_carries_a_content_length() {
        let server = MockServer::start().await;
        directory(&server).await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{FIRM}/forgejo-organization")))
            .and(header("content-length", "2"))
            .and(header("content-type", "application/json"))
            .and(body_json(json!({})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": FIRM, "organization": "example-law-pc", "forgejo_id": 7,
                "owner_login": "firm-account", "created": false, "made_private": false,
                "owner_added": false, "provisioned_at": "2026-11-01T00:00:00Z",
                "reconciled_at": "2026-11-01T00:00:00Z"
            })))
            .expect(1)
            .mount(&server)
            .await;
        provision_at(&server.uri(), "session", "example-law-pc", false)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_unknown_slug_is_refused_without_a_write() {
        let server = MockServer::start().await;
        directory(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let error = provision_at(&server.uri(), "session", "another-firm", false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no Firm with that slug"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_servers_refusal_is_reported() {
        let server = MockServer::start().await;
        directory(&server).await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{FIRM}/forgejo-organization")))
            .respond_with(ResponseTemplate::new(503).set_body_json(json!({
                "error": "forgejo_provisioning_unconfigured",
                "message": "Forgejo organization provisioning needs NAVIGATOR_FORGEJO_IDENTITY_DIR"
            })))
            .mount(&server)
            .await;
        let error = provision_at(&server.uri(), "session", "example-law-pc", false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("NAVIGATOR_FORGEJO_IDENTITY_DIR"),
            "{error}"
        );
    }
}
