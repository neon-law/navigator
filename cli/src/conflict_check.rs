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
