//! Authenticated operator commands for a Firm's assumptions: the stated
//! premises the CEO Digest checks actuals against. Keys come from the
//! repository's public catalog; the values are Firm data in PostgreSQL.
use anyhow::{bail, Context, Result};
use clap::Subcommand;
use std::process::ExitCode;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum AssumptionsCmd {
    /// The Firm's current assumptions: one row per known key it has set.
    List,
    /// The newest version of one key, or a blank result when never set.
    Show {
        /// The dotted-path key, for example `plan.target_minutes.document_review`.
        key: String,
    },
    /// Record a new version of one key; history is the table.
    Set {
        /// The dotted-path key, for example `plan.target_minutes.document_review`.
        key: String,
        /// The JSON value, for example `45` or `40.5` — checked against the
        /// key's catalog type.
        #[arg(long)]
        value: String,
        /// Why the value changed; recorded with the version.
        #[arg(long)]
        reason: String,
    },
    /// Every version of one key, newest first.
    History {
        /// The dotted-path key, for example `plan.target_minutes.document_review`.
        key: String,
    },
    /// The public catalog of known keys with their types and null defaults.
    Catalog,
}

pub async fn run(firm: Uuid, host: Option<String>, action: AssumptionsCmd) -> ExitCode {
    match execute(firm, host, action).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("navigator: assumptions: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn call(
    base: &str,
    token: &str,
    method: reqwest::Method,
    route: &str,
    body: Option<&serde_json::Value>,
) -> Result<serde_json::Value> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    for attempt in 0..3u32 {
        let mut request = client
            .request(method.clone(), format!("{base}{route}"))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        match crate::remote::send(request).await {
            Ok(response) if response.status().is_success() => {
                return response.json().await.context("decode assumptions response");
            }
            Ok(response)
                if response.status().is_server_error()
                    || response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS =>
            {
                if attempt == 2 {
                    bail!(
                        "assumptions service unavailable after bounded retries ({})",
                        response.status()
                    );
                }
            }
            Ok(response) => bail!("assumptions command refused ({})", response.status()),
            Err(_) if attempt == 2 => {
                bail!("assumptions command transport unavailable after bounded retries")
            }
            Err(_) => {}
        }
        tokio::time::sleep(std::time::Duration::from_secs(1u64 << attempt)).await;
    }
    bail!("assumptions retry limit reached")
}

async fn execute(firm: Uuid, host: Option<String>, action: AssumptionsCmd) -> Result<()> {
    let (base, token) = crate::remote::resolve(host.as_deref())?;
    execute_at(firm, &base, &token, action).await
}

async fn execute_at(firm: Uuid, base: &str, token: &str, action: AssumptionsCmd) -> Result<()> {
    let route = format!("/app/api/firms/{firm}/assumptions");
    match action {
        AssumptionsCmd::List => println!(
            "{}",
            serde_json::to_string_pretty(
                &call(base, token, reqwest::Method::GET, &route, None).await?
            )?
        ),
        AssumptionsCmd::Show { key } => println!(
            "{}",
            serde_json::to_string_pretty(
                &call(
                    base,
                    token,
                    reqwest::Method::GET,
                    &format!("{route}/{key}"),
                    None
                )
                .await?
            )?
        ),
        AssumptionsCmd::Set { key, value, reason } => {
            let parsed: serde_json::Value =
                serde_json::from_str(&value).context("the --value must be one JSON value")?;
            let body = serde_json::json!({"value": parsed, "reason": reason});
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &call(
                        base,
                        token,
                        reqwest::Method::POST,
                        &format!("{route}/{key}"),
                        Some(&body)
                    )
                    .await?
                )?
            );
        }
        AssumptionsCmd::History { key } => println!(
            "{}",
            serde_json::to_string_pretty(
                &call(
                    base,
                    token,
                    reqwest::Method::GET,
                    &format!("{route}/{key}/history"),
                    None
                )
                .await?
            )?
        ),
        AssumptionsCmd::Catalog => println!(
            "{}",
            serde_json::to_string_pretty(
                &call(
                    base,
                    token,
                    reqwest::Method::GET,
                    "/app/api/assumptions",
                    None
                )
                .await?
            )?
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{execute_at, run, AssumptionsCmd};
    use serde_json::json;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const FIRM: uuid::Uuid = uuid::Uuid::from_u128(0x0192_f0a0_0000_7000_8000_0000_0000_00a1);
    const KEY: &str = "plan.target_minutes.document_review";

    #[tokio::test]
    async fn every_verb_reads_or_writes_its_own_firm_route() {
        let server = MockServer::start().await;
        let route = format!("/app/api/firms/{FIRM}/assumptions");
        for (verb, at) in [
            ("GET", route.clone()),
            ("GET", format!("{route}/{KEY}")),
            ("GET", format!("{route}/{KEY}/history")),
            ("GET", "/app/api/assumptions".to_owned()),
        ] {
            Mock::given(method(verb))
                .and(path(at))
                .and(header("authorization", "Bearer synthetic"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path(format!("{route}/{KEY}")))
            .and(body_json(json!({ "value": 45, "reason": "revised plan" })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "version": 2 })))
            .expect(1)
            .mount(&server)
            .await;

        let base = server.uri();
        for action in [
            AssumptionsCmd::List,
            AssumptionsCmd::Show { key: KEY.into() },
            AssumptionsCmd::History { key: KEY.into() },
            AssumptionsCmd::Catalog,
            AssumptionsCmd::Set {
                key: KEY.into(),
                value: "45".into(),
                reason: "revised plan".into(),
            },
        ] {
            execute_at(FIRM, &base, "synthetic", action).await.unwrap();
        }
    }

    /// A site that keeps answering 503 is tried three times, with the two
    /// short waits between, and then named as unavailable.
    #[tokio::test]
    async fn a_site_that_stays_unavailable_is_retried_a_bounded_number_of_times() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .expect(3)
            .mount(&server)
            .await;
        let error = execute_at(FIRM, &server.uri(), "synthetic", AssumptionsCmd::List)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "assumptions service unavailable after bounded retries (503 Service Unavailable)"
        );
    }

    /// An unreachable site is a transport failure; the clock is paused, so the
    /// waits between attempts pass without real waiting.
    #[tokio::test(start_paused = true)]
    async fn an_unreachable_site_is_named_after_its_bounded_retries() {
        let error = execute_at(
            FIRM,
            "http://127.0.0.1:1",
            "synthetic",
            AssumptionsCmd::Catalog,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "assumptions command transport unavailable after bounded retries"
        );
    }

    #[tokio::test]
    async fn a_value_that_is_not_json_and_a_client_refusal_both_fail() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let base = server.uri();
        let error = execute_at(
            FIRM,
            &base,
            "synthetic",
            AssumptionsCmd::Set {
                key: KEY.into(),
                value: "forty-five".into(),
                reason: "typo".into(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "the --value must be one JSON value");

        let error = execute_at(FIRM, &base, "synthetic", AssumptionsCmd::List)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "assumptions command refused (403 Forbidden)"
        );

        let _login = crate::test_paths::stored_login(&base);
        assert_eq!(
            run(FIRM, Some(base), AssumptionsCmd::Catalog).await,
            std::process::ExitCode::FAILURE
        );
    }
}
