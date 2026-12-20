//! Read Connect health or queue missed completions through a Firm administrator's Navigator session.

use std::process::ExitCode;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use uuid::Uuid;

#[derive(Debug, Args)]
pub struct DocuSignCmd {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Args)]
struct Target {
    /// Navigator deployment with a stored administrator session.
    #[arg(long)]
    host: Option<String>,
    /// Firm identifier from the authorized Firm directory.
    #[arg(long)]
    firm: Uuid,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Report Connect delivery health for the Firm.
    Health(Target),
    /// Queue completed envelopes from an explicit UTC date range for recovery.
    Reconcile {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        from: DateTime<Utc>,
        #[arg(long)]
        through: DateTime<Utc>,
    },
}

async fn request(command: DocuSignCmd) -> Result<serde_json::Value> {
    let target = match &command.action {
        Action::Health(target) | Action::Reconcile { target, .. } => target,
    };
    let (base, token) = crate::remote::resolve(target.host.as_deref())?;
    let http = crate::remote::authenticated_client_builder(&base)?
        .timeout(std::time::Duration::from_secs(90))
        .build()?;
    let endpoint = format!("{base}/app/api/firms/{}/docusign", target.firm);
    let response = match command.action {
        Action::Health(_) => http.get(format!("{endpoint}/health")),
        Action::Reconcile { from, through, .. } => http
            .post(format!("{endpoint}/reconcile"))
            .json(&serde_json::json!({ "from": from, "through": through })),
    }
    .bearer_auth(token)
    .send()
    .await
    .context("request Firm DocuSign operations")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read Firm DocuSign response")?;
    anyhow::ensure!(
        status.is_success(),
        "{}",
        crate::firm_forgejo::refusal(status, &body)
    );
    serde_json::from_str(&body).context("parse Firm DocuSign report")
}

pub async fn run(command: DocuSignCmd) -> ExitCode {
    match request(command).await {
        Ok(report) => {
            println!("{report:#}");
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
    use clap::Parser as _;

    #[test]
    fn docusign_recovery_cli_requires_an_explicit_firm_and_window() {
        let reconcile = [
            "navigator",
            "site",
            "docusign",
            "reconcile",
            "--firm",
            "0192f0a0-0000-7000-8000-000000000001",
            "--from",
            "2026-04-01T00:00:00Z",
            "--through",
            "2026-04-02T00:00:00Z",
        ];
        assert!(crate::commands::Cli::try_parse_from(reconcile).is_ok());
        assert!(crate::commands::Cli::try_parse_from(&reconcile[..8]).is_err());
        assert!(
            crate::commands::Cli::try_parse_from(["navigator", "site", "docusign", "health"])
                .is_err()
        );
    }

    async fn run_args(base: &str, args: &[&str]) -> std::process::ExitCode {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            docusign: super::DocuSignCmd,
        }
        let command_line = ["docusign"].into_iter().chain(args.iter().copied()).chain([
            "--host",
            base,
            "--firm",
            "0192f0a0-0000-7000-8000-000000000001",
        ]);
        super::run(Cli::try_parse_from(command_line).unwrap().docusign).await
    }

    #[tokio::test]
    async fn health_and_reconcile_reach_the_firm_routes_and_report_refusals() {
        use wiremock::matchers::{body_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let endpoint = "/app/api/firms/0192f0a0-0000-7000-8000-000000000001/docusign";
        Mock::given(method("GET"))
            .and(path(format!("{endpoint}/health")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "healthy": true })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{endpoint}/reconcile")))
            .and(body_json(serde_json::json!({
                "from": "2026-04-01T00:00:00Z", "through": "2026-04-02T00:00:00Z"
            })))
            .respond_with(ResponseTemplate::new(403).set_body_string("not an administrator"))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(
            run_args(&base, &["health"]).await,
            std::process::ExitCode::SUCCESS
        );
        let reconcile = [
            "reconcile",
            "--from",
            "2026-04-01T00:00:00Z",
            "--through",
            "2026-04-02T00:00:00Z",
        ];
        assert_eq!(
            run_args(&base, &reconcile).await,
            std::process::ExitCode::FAILURE
        );
    }
}
