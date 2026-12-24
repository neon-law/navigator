//! `navigator project onboarding verify` — the lawyer's attestation of a
//! manually executed onboarding revision (LAW-654).
//!
//! A thin client: the server's session supplies the attesting lawyer, so no
//! local identity is read here. The verb POSTs the attestation to the
//! Project's verify door and renders its reply; `--apply` is withheld for
//! dry runs, which change nothing.
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};

/// Onboarding verification verbs.
#[derive(Subcommand)]
pub enum ProjectOnboardingCmd {
    /// Attest that the current onboarding revision was fully executed: by
    /// hand, on an emailed PDF, or through a Firm-only `DocuSign`
    /// countersignature. A revision filed after the attestation is not
    /// covered by it.
    Verify {
        /// Project code. Defaults to `project.name` in the current manifest.
        project_code: Option<String>,
        /// How the retainer was executed: `wet_ink`, `emailed_pdf`, or
        /// `docusign_countersign`.
        #[arg(long, value_parser = ["wet_ink", "emailed_pdf", "docusign_countersign"])]
        method: String,
        /// The client's own signing date, `YYYY-MM-DD`.
        #[arg(long = "client-signed-on", value_parser = crate::commands::parse_calendar_date)]
        client_signed_on: chrono::NaiveDate,
        /// The Firm's countersignature date, `YYYY-MM-DD`; defaults to the
        /// client's date.
        #[arg(long = "firm-signed-on", value_parser = crate::commands::parse_calendar_date)]
        firm_signed_on: Option<chrono::NaiveDate>,
        /// The Firm's `DocuSign` envelope UUID, required when the method is
        /// `docusign_countersign`.
        #[arg(
            long = "envelope-id",
            required_if_eq_all = [("method", "docusign_countersign")]
        )]
        envelope_id: Option<uuid::Uuid>,
        /// The onboarding revision to attest. Defaults to the Project's one
        /// current onboarding revision; pass the UUID when several are filed.
        #[arg(long)]
        asset: Option<uuid::Uuid>,
        /// Record the attestation. Without this flag the verb is a dry run
        /// and records nothing.
        #[arg(long)]
        apply: bool,
        /// Print the door's response as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: crate::commands::HostOpt,
    },
}

/// The verb's flags, gathered from the command dispatch.
pub struct VerifyArgs<'a> {
    pub host: Option<&'a str>,
    pub project_code: Option<&'a str>,
    pub method: &'a str,
    pub client_signed_on: chrono::NaiveDate,
    pub firm_signed_on: Option<chrono::NaiveDate>,
    pub envelope_id: Option<uuid::Uuid>,
    pub asset: Option<uuid::Uuid>,
    pub apply: bool,
    pub as_json: bool,
}

/// Run `project onboarding verify`.
pub async fn run(args: VerifyArgs<'_>) -> ExitCode {
    match verify(&args).await {
        Ok(reply) => {
            if args.as_json {
                println!("{reply}");
            } else {
                let applied = if reply["applied"].as_bool() == Some(true) {
                    ""
                } else {
                    " (dry run; pass --apply to record it)"
                };
                println!(
                    "Onboarding verified: {} · client {}, Firm countersigned on {}{applied}.",
                    reply["method"].as_str().unwrap_or(args.method),
                    reply["client_signed_on"].as_str().unwrap_or_default(),
                    reply["firm_signed_on"].as_str().unwrap_or_default(),
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn verify(args: &VerifyArgs<'_>) -> Result<Value> {
    let manifest = std::fs::read_to_string(super::manifest::FILE).context("read navigator.yaml")?;
    let manifest = super::manifest::parse(&manifest).map_err(|error| anyhow!("{error}"))?;
    let code = args
        .project_code
        .map(str::to_owned)
        .or(manifest.project)
        .ok_or_else(|| anyhow!("navigator.yaml has no Project code; pass one"))?;
    let (base, token) = crate::remote::resolve(args.host.or(manifest.host.as_deref()))?;
    let id = super::surfaces::resolve_project_id(&base, &token, &code).await?;
    let asset = match args.asset {
        Some(asset) => asset,
        None => current_onboarding_asset(&base, &token, id).await?,
    };
    let reply = crate::remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!("{base}/app/api/projects/{id}/onboarding/verify"))
        .bearer_auth(&token)
        .json(&json!({
            "asset_id": asset,
            "method": args.method,
            "client_signed_on": args.client_signed_on,
            "firm_signed_on": args.firm_signed_on,
            "envelope_id": args.envelope_id,
            "apply": args.apply,
        }))
        .send()
        .await
        .context("verify onboarding execution")?;
    let status = reply.status();
    let result: Value = reply.json().await.context("read verification result")?;
    anyhow::ensure!(
        status.is_success(),
        "{code} {status}: {}",
        result["message"]
            .as_str()
            .or_else(|| result["error"].as_str())
            .unwrap_or("Verification refused")
    );
    Ok(result)
}

/// The Project's one current onboarding revision, read from the status door.
async fn current_onboarding_asset(base: &str, token: &str, id: uuid::Uuid) -> Result<uuid::Uuid> {
    let reply = crate::remote::authenticated_client_builder(base)?
        .build()?
        .get(format!("{base}/app/api/projects/{id}/status"))
        .bearer_auth(token)
        .send()
        .await
        .context("read the Project's onboarding documents")?;
    let status = reply.status();
    let result: Value = reply.json().await.context("read the Project status")?;
    anyhow::ensure!(
        status.is_success(),
        "read the Project's onboarding documents: {status}: {}",
        result["message"].as_str().unwrap_or("status refused")
    );
    let documents = result["onboarding"]["documents"]
        .as_array()
        .ok_or_else(|| anyhow!("The Project status did not list onboarding documents"))?;
    match documents.as_slice() {
        [only] => {
            Ok(uuid::Uuid::parse_str(only["id"].as_str().ok_or_else(
                || anyhow!("The onboarding document has no id"),
            )?)?)
        }
        [] => Err(anyhow!(
            "No onboarding revision is filed yet; upload the signed PDF first"
        )),
        _ => Err(anyhow!(
            "Several onboarding revisions are filed; pass --asset with the revision to attest"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::current_onboarding_asset;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn status_door(status: u16, body: serde_json::Value) -> (MockServer, uuid::Uuid) {
        let server = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{id}/status")))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        (server, id)
    }

    #[tokio::test]
    async fn the_one_filed_onboarding_revision_is_the_one_attested() {
        let asset = uuid::Uuid::new_v4();
        let (server, id) =
            status_door(200, json!({"onboarding": {"documents": [{"id": asset}]}})).await;
        assert_eq!(
            current_onboarding_asset(&server.uri(), "test-token", id)
                .await
                .unwrap(),
            asset
        );
    }

    #[tokio::test]
    async fn no_single_onboarding_revision_refuses_with_the_next_step() {
        let one = json!({"id": uuid::Uuid::new_v4()});
        for (status, body, message) in [
            (
                403,
                json!({"message": "not a participant"}),
                "403 Forbidden: not a participant",
            ),
            (500, json!({}), "status refused"),
            (
                200,
                json!({"onboarding": {}}),
                "did not list onboarding documents",
            ),
            (
                200,
                json!({"onboarding": {"documents": []}}),
                "upload the signed PDF first",
            ),
            (
                200,
                json!({"onboarding": {"documents": [one.clone(), one]}}),
                "pass --asset",
            ),
            (
                200,
                json!({"onboarding": {"documents": [{"name": "letter.pdf"}]}}),
                "has no id",
            ),
        ] {
            let (server, id) = status_door(status, body).await;
            let error = current_onboarding_asset(&server.uri(), "test-token", id)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[tokio::test]
    async fn a_verification_runs_from_the_checkout_and_reports_the_sites_answer() {
        use crate::projects::test_login::{answer, site};
        use std::process::ExitCode;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_verification_runs_from_the_checkout_and_reports_the_sites_answer"
        )) {
            return;
        }
        let id = uuid::Uuid::from_u128(1);
        let (server, _login) = site(json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let verify = |as_json, asset| {
            super::run(super::VerifyArgs {
                host: None,
                project_code: None,
                method: "wet_signature",
                client_signed_on: "2026-10-01".parse().unwrap(),
                firm_signed_on: None,
                envelope_id: None,
                asset,
                apply: false,
                as_json,
            })
        };
        assert_eq!(verify(false, None).await, ExitCode::FAILURE);
        for manifest in ["- a list\n", "host: signed-out.example.test\n"] {
            std::fs::write("navigator.yaml", manifest).unwrap();
            assert_eq!(verify(false, None).await, ExitCode::FAILURE);
        }
        std::fs::write(
            "navigator.yaml",
            format!("host: {}\nproject: acme\n", server.uri()),
        )
        .unwrap();
        let status = json!({"onboarding": {"documents": [{"id": id}]}});
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}/status"),
            200,
            status,
        )
        .await;
        let route = format!("/app/api/projects/{id}/onboarding/verify");
        Mock::given(method("POST"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(409).set_body_json(json!({"error": "conflict"})))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert_eq!(verify(false, None).await, ExitCode::FAILURE);
        let reply = json!({"applied": false, "method": "wet_signature"});
        answer(&server, "POST", &route, 200, reply).await;
        assert_eq!(verify(false, None).await, ExitCode::SUCCESS);
        assert_eq!(verify(true, None).await, ExitCode::SUCCESS);
        let sent = server.received_requests().await.unwrap();
        let body: serde_json::Value = sent.last().unwrap().body_json().unwrap();
        assert_eq!(body["asset_id"], json!(id));
        assert_eq!(body["apply"], false);

        // A named revision needs no status read, and an applied reply says so.
        server.reset().await;
        let projects = json!([{"id": id, "code": "acme"}]);
        answer(&server, "GET", "/app/api/projects", 200, projects).await;
        answer(&server, "POST", &route, 200, json!({"applied": true})).await;
        let named = uuid::Uuid::from_u128(2);
        assert_eq!(verify(false, Some(named)).await, ExitCode::SUCCESS);
        let sent = server.received_requests().await.unwrap();
        let body: serde_json::Value = sent.last().unwrap().body_json().unwrap();
        assert_eq!(body["asset_id"], json!(named));
    }
}
