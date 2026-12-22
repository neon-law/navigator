//! Archive Receipts over the operator's own Navigator session: request a paired capture around a fleet rollout
//! (`POST /app/api/archive-receipts`) and read its receipt (`GET /app/api/archive-receipts/{rollout}/{phase}`).
//! No cloud credential is used here; the deployment's archive worker captures and verifies.
use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use model::archive_receipts::{
    self as receipts, ArchiveReceipt, Blocked, Expected, Phase, VerifiedFacts,
};
use reqwest::{Method, StatusCode};

use crate::remote;

/// The rollout ID a fleet bump uses when the operator names none: stable across reruns of one release.
pub(crate) fn default_rollout_id(tag: &str) -> String {
    format!("navigator-fleet-{tag}")
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum ArchiveReceiptCmd {
    /// Request (or re-request) the paired capture for a rollout phase. Safe to repeat. Prints the receipt.
    Request {
        #[command(flatten)]
        target: Target,
    },
    /// Print a rollout phase's receipt. Exits non-zero unless it is verified.
    Status {
        #[command(flatten)]
        target: Target,
    },
}

#[derive(Debug, clap::Args)]
pub(crate) struct Target {
    /// The Navigator deployment whose archive the receipt covers.
    #[arg(long)]
    host: String,
    /// The Navigator release the rollout delivers.
    #[arg(long)]
    tag: String,
    #[arg(long)]
    rollout_id: Option<String>,
    #[arg(long, value_parser = ["pre", "post", "scheduled"])]
    phase: String,
}

pub(crate) async fn run(action: ArchiveReceiptCmd) -> ExitCode {
    let (target, requested) = match action {
        ArchiveReceiptCmd::Request { target } => (target, true),
        ArchiveReceiptCmd::Status { target } => (target, false),
    };
    let phase = Phase::parse(&target.phase).expect("clap restricts the phase");
    if phase == Phase::Scheduled && (requested || target.rollout_id.is_none()) {
        eprintln!("navigator release archive-receipt: scheduled receipts can only be read with an explicit rollout ID");
        return ExitCode::FAILURE;
    }
    let rollout_id = target
        .rollout_id
        .unwrap_or_else(|| default_rollout_id(&target.tag));
    let result = if requested {
        request(&target.host, &target.tag, &rollout_id, phase)
            .await
            .map(Some)
    } else {
        read(&target.host, &rollout_id, phase).await
    };
    match result {
        Ok(receipt) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&receipt).unwrap_or_default()
            );
            let verified = receipt
                .as_ref()
                .is_some_and(|receipt| receipt.state == receipts::State::Verified);
            if requested || verified {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("navigator release archive-receipt: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn call(
    host: &str,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<Option<ArchiveReceipt>> {
    let (base, token) = remote::resolve(Some(host))?;
    let client = remote::authenticated_client_builder(&base)?
        .timeout(Duration::from_secs(20))
        .build()?;
    let mut request = client
        .request(method, format!("{base}/app/api/archive-receipts{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = remote::send(request)
        .await
        .context("contact the Navigator site")?;
    let status = response.status();
    let text = response
        .text()
        .await
        .context("read the Navigator response")?;
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &text));
    }
    Ok(Some(
        serde_json::from_str(&text).context("read the archive receipt")?,
    ))
}

/// Request the capture for `(rollout_id, phase)`; repeating returns the same attempt.
pub(crate) async fn request(
    host: &str,
    tag: &str,
    rollout_id: &str,
    phase: Phase,
) -> Result<ArchiveReceipt> {
    let body = serde_json::json!({"release": tag, "rollout_id": rollout_id, "phase": phase});
    call(host, Method::POST, "", Some(body))
        .await?
        .context("the Navigator site does not offer archive receipts")
}

/// The latest receipt for `(rollout_id, phase)`, if any.
pub(crate) async fn read(
    host: &str,
    rollout_id: &str,
    phase: Phase,
) -> Result<Option<ArchiveReceipt>> {
    call(
        host,
        Method::GET,
        &format!("/{rollout_id}/{}", phase.as_str()),
        None,
    )
    .await
}

/// Request this phase's capture (idempotently) and accept only a verified production receipt for this exact
/// rollout. Anything else is the reason the step is blocked.
pub(crate) async fn production_gate(
    host: &str,
    tag: &str,
    rollout_id: &str,
    phase: Phase,
) -> Result<std::result::Result<VerifiedFacts, Blocked>> {
    let receipt = request(host, tag, rollout_id, phase).await?;
    let expected = Expected {
        environment: "production",
        release: tag,
        rollout_id,
        phase,
    };
    Ok(receipts::verified(Some(&receipt), expected).cloned())
}

/// The visible attention row for a blocked rollout step.
pub(crate) fn blocked_row(step: &str, rollout_id: &str, blocked: &Blocked) -> serde_json::Value {
    serde_json::json!({
        "status": "held",
        "step": step,
        "rollout_id": rollout_id,
        "reason": blocked.to_string(),
        "retry": "rerun the same bump; the capture request is idempotent",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::{self, Credentials, HostCredential};
    use crate::test_paths::{Override, CREDENTIALS};
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn logged_in(base: &str) -> (Override, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("navigator.json");
        let mut creds = Credentials::default();
        creds.set(
            base,
            HostCredential {
                token: "operator-token".into(),
                person_email: Some("operator@example.com".into()),
                role: Some("admin".into()),
                expires_at: i64::MAX,
            },
        );
        credentials::save(&file, &creds).unwrap();
        (Override::new(&CREDENTIALS, file), dir)
    }

    fn receipt(environment: &str, state: &str) -> serde_json::Value {
        let mut receipt = serde_json::json!({
            "environment": environment, "release": "26.12.9", "rollout_id": "navigator-fleet-26.12.9",
            "phase": "pre", "attempt": 1, "state": state, "requested_at": "2026-12-09T00:00:00Z",
        });
        if state == "verified" {
            receipt["verified"] = serde_json::json!({
                "generation_id": "4f82f6fd-7055-477a-95f9-f49f2214c23a", "inventory_sha256": "a".repeat(64),
                "navigator_cutoff_at": "2026-12-09T00:01:00Z", "forgejo_cutoff_at": "2026-12-09T00:01:09Z",
                "verified_at": "2026-12-09T00:03:00Z", "objects": 2100, "tables": 525, "rows": 345_049,
                "verification_scope": "sealed_local",
            });
        }
        receipt
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scheduled_receipts_are_read_only_and_must_name_the_capture() {
        let server = MockServer::start().await;
        let host = server.uri();
        let _creds = logged_in(&host);
        let rollout = "scheduled-archive-staging-1796771700";
        let target = |rollout_id: Option<&str>| Target {
            host: host.clone(),
            tag: "26.12.9".into(),
            rollout_id: rollout_id.map(str::to_owned),
            phase: "scheduled".into(),
        };
        assert_eq!(
            run(ArchiveReceiptCmd::Request {
                target: target(Some(rollout))
            })
            .await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run(ArchiveReceiptCmd::Status {
                target: target(None)
            })
            .await,
            ExitCode::FAILURE
        );
        assert!(server.received_requests().await.unwrap().is_empty());

        for (state, exit) in [
            ("pending", ExitCode::FAILURE),
            ("verified", ExitCode::SUCCESS),
        ] {
            server.reset().await;
            let mut scheduled = receipt("staging", state);
            scheduled["phase"] = "scheduled".into();
            scheduled["rollout_id"] = rollout.into();
            Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/archive-receipts/{rollout}/scheduled"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_json(scheduled))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                run(ArchiveReceiptCmd::Status {
                    target: target(Some(rollout))
                })
                .await,
                exit
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_gate_requests_idempotently_and_opens_only_on_a_verified_production_receipt() {
        let server = MockServer::start().await;
        let _creds = logged_in(&server.uri());
        let host = server.uri();
        let gate = || production_gate(&host, "26.12.9", "navigator-fleet-26.12.9", Phase::Pre);
        for (environment, state, expected) in [
            (
                "production",
                "pending",
                Err(Blocked::Pending(receipts::State::Pending)),
            ),
            (
                "staging",
                "verified",
                Err(Blocked::Mismatched("environment")),
            ),
            ("production", "verified", Ok(())),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .and(path("/app/api/archive-receipts"))
                .and(body_json(serde_json::json!({
                    "release": "26.12.9", "rollout_id": "navigator-fleet-26.12.9", "phase": "pre",
                })))
                .respond_with(ResponseTemplate::new(202).set_body_json(receipt(environment, state)))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                gate().await.unwrap().map(drop),
                expected,
                "{environment} {state}"
            );
        }

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(
                "/app/api/archive-receipts/navigator-fleet-26.12.9/post",
            ))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(read(&host, "navigator-fleet-26.12.9", Phase::Post)
            .await
            .unwrap()
            .is_none());
        Mock::given(method("POST"))
            .and(path("/app/api/archive-receipts"))
            .respond_with(
                ResponseTemplate::new(409)
                    .set_body_json(serde_json::json!({"error": "rollout_release_conflict"})),
            )
            .mount(&server)
            .await;
        assert!(
            gate().await.is_err(),
            "a refusal is an error, never an open gate"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_accepted_request_succeeds_before_its_receipt_is_verified() {
        let server = MockServer::start().await;
        let _creds = logged_in(&server.uri());
        for state in ["pending", "verified"] {
            server.reset().await;
            Mock::given(method("POST"))
                .and(path("/app/api/archive-receipts"))
                .respond_with(
                    ResponseTemplate::new(202).set_body_json(receipt("production", state)),
                )
                .expect(1)
                .mount(&server)
                .await;
            let target = Target {
                host: server.uri(),
                tag: "26.12.9".into(),
                rollout_id: None,
                phase: "pre".into(),
            };
            let exit = run(ArchiveReceiptCmd::Request { target }).await;
            assert_eq!(exit, ExitCode::SUCCESS, "{state}");
        }
    }
}
