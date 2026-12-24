//! The Navigator CLI's authenticated Conflict Check.

use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Action {
    /// Record a search by names, aliases, or mailbox addresses.
    Check {
        #[arg(long = "name")]
        names: Vec<String>,
        #[arg(long = "alias")]
        aliases: Vec<String>,
        #[arg(long = "email")]
        emails: Vec<String>,
        #[arg(long)]
        firm: Option<Uuid>,
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Deserialize)]
struct Report {
    id: Uuid,
    #[serde(rename = "matches")]
    matched: Vec<Match>,
}

#[derive(Deserialize)]
struct Match {
    name: String,
    relationship: String,
    source: String,
    record_id: Uuid,
    project_id: Option<Uuid>,
    score: u8,
    matched_by: String,
}

pub async fn run(action: Action) -> ExitCode {
    match check(action).await {
        Ok(matched) => ExitCode::from(u8::from(matched)),
        Err(error) => {
            eprintln!("navigator conflict: could not check: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn check(action: Action) -> Result<bool> {
    let Action::Check {
        names,
        aliases,
        emails,
        firm,
        host,
        json,
    } = action;
    let (base, token) = crate::remote::resolve(host.as_deref())?;
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?
        .post(format!("{base}/app/api/conflicts/check"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "firm_id": firm,
            "query": { "names": names, "aliases": aliases, "emails": emails },
        }))
        .send()
        .await
        .context("reach the Navigator site")?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        if body.get("error").and_then(Value::as_str) == Some("firm_required") {
            bail!("select a Firm with --firm");
        }
        bail!("Navigator returned {status}");
    }
    let body: Value = response.json().await.context("read the conflict report")?;
    let report: Report =
        serde_json::from_value(body.clone()).context("read the conflict report")?;
    if json {
        println!("{}", serde_json::to_string_pretty(&body)?);
    } else if report.matched.is_empty() {
        println!("No matches found. Conflict Check {}", report.id);
    } else {
        println!("Matches for lawyer review. Conflict Check {}", report.id);
        for hit in &report.matched {
            let project = hit
                .project_id
                .map_or_else(|| "—".to_owned(), |id| id.to_string());
            println!(
                "{} · {} · project {} · {} {} · {} ({})",
                hit.name,
                hit.relationship,
                project,
                hit.source,
                hit.record_id,
                hit.matched_by,
                hit.score
            );
        }
    }
    Ok(!report.matched.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{check, Action};
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample(host: &str) -> Action {
        Action::Check {
            names: vec!["Tansy Prine".into()],
            aliases: Vec::new(),
            emails: Vec::new(),
            firm: None,
            host: Some(host.into()),
            json: true,
        }
    }

    #[tokio::test]
    async fn a_refused_check_names_the_missing_firm_or_the_status() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        for (status, body, refusal) in [
            (
                400,
                json!({"error": "firm_required"}),
                "select a Firm with --firm",
            ),
            (503, json!({}), "Navigator returned 503"),
        ] {
            server.reset().await;
            Mock::given(wiremock::matchers::any())
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let error = check(sample(&server.uri())).await.unwrap_err();
            assert!(error.to_string().contains(refusal), "{error}");
        }
    }

    #[tokio::test]
    async fn a_match_outside_any_project_still_counts_in_either_format() {
        let hit = json!({
            "name": "Tansy Prine", "relationship": "adverse party", "source": "person",
            "record_id": uuid::Uuid::nil(), "project_id": null, "score": 97,
            "matched_by": "name"
        });
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        Mock::given(wiremock::matchers::any())
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": uuid::Uuid::nil(), "matches": [hit]})),
            )
            .mount(&server)
            .await;
        assert!(check(sample(&server.uri())).await.unwrap());
        let mut table = sample(&server.uri());
        let Action::Check { json, .. } = &mut table;
        *json = false;
        assert!(check(table).await.unwrap());

        server.reset().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": uuid::Uuid::nil(), "matches": []})),
            )
            .mount(&server)
            .await;
        let mut clear = sample(&server.uri());
        let Action::Check { json, .. } = &mut clear;
        *json = false;
        assert!(!check(clear).await.unwrap(), "no match is a clear check");
    }
}
