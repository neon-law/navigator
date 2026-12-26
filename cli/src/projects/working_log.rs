//! `navigator project log add|show` — prepend and read a Project's
//! [Working Log](../../../docs/glossary/working-log.md).
//!
//! Entries are privileged, firm-internal, and never client-visible. The server
//! is append-only (no edit or delete path); a correction is a new entry above.
//! Project and host coordinates resolve from `navigator.yaml` via
//! [`super::communication::coordinates`] when `--project` or `--host` is omitted.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};
use uuid::Uuid;

use super::communication::coordinates;

#[derive(Subcommand, Debug)]
pub enum WorkingLogCmd {
    /// Prepend an immutable entry to the Project's Working Log.
    Add {
        /// Path to a local file holding the entry body.
        #[arg(long, value_name = "PATH")]
        body_file: PathBuf,
        /// Project code or UUID. Defaults to the checkout.
        #[arg(long)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long)]
        host: Option<String>,
        /// Print the stored entry as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the Project's newest Working Log entries.
    Show {
        /// Maximum number of newest entries to print.
        #[arg(long, value_name = "N")]
        last: Option<i64>,
        /// Project code or UUID. Defaults to the checkout.
        #[arg(long)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long)]
        host: Option<String>,
        /// Print the stored entries as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("working log {action} refused: {status} {body}")]
struct WorkingLogRefused {
    action: String,
    status: reqwest::StatusCode,
    body: String,
}

fn read_body_file(path: &Path) -> Result<String> {
    let body = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    if body.trim().is_empty() {
        return Err(anyhow!("{} is empty", path.display()));
    }
    Ok(body)
}

async fn send(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("{action} working log"))?;
    let status = response.status();
    let body = response.text().await.context("read working log response")?;
    if !status.is_success() {
        return Err(WorkingLogRefused {
            action: action.to_owned(),
            status,
            body,
        }
        .into());
    }
    serde_json::from_str(&body).context("parse working log response")
}

async fn add_entry(base: &str, token: &str, project_id: Uuid, body: &str) -> Result<Value> {
    send(
        reqwest::Client::new()
            .post(format!("{base}/app/api/projects/{project_id}/working-log"))
            .bearer_auth(token)
            .json(&json!({ "body": body })),
        "add",
    )
    .await
}

async fn show_entries(
    base: &str,
    token: &str,
    project_id: Uuid,
    last: Option<i64>,
) -> Result<Value> {
    if let Some(n) = last {
        if n < 1 {
            return Err(anyhow!("--last must be at least 1"));
        }
    }
    let mut request = reqwest::Client::new()
        .get(format!("{base}/app/api/projects/{project_id}/working-log"))
        .bearer_auth(token);
    if let Some(n) = last {
        request = request.query(&[("last", n.to_string())]);
    }
    send(request, "show").await
}

fn format_entry(entry: &Value) -> String {
    let timestamp = entry
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let body = entry.get("body").and_then(Value::as_str).unwrap_or("");
    format!("## {timestamp}\n\n{body}")
}

fn format_entries(entries: &Value) -> String {
    let Some(items) = entries.as_array() else {
        return entries.to_string();
    };
    if items.is_empty() {
        return "No working log entries.".to_owned();
    }
    items
        .iter()
        .map(format_entry)
        .collect::<Vec<_>>()
        .join("\n\n---\n\n")
}

fn finish(result: Result<String>) -> ExitCode {
    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project log: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn run(action: WorkingLogCmd) -> ExitCode {
    finish(match action {
        WorkingLogCmd::Add {
            body_file,
            project,
            host,
            json,
        } => {
            async move {
                let body = read_body_file(&body_file)?;
                let (base, token, id) = coordinates(host.as_deref(), project.as_deref()).await?;
                let entry = add_entry(&base, &token, id, &body).await?;
                Ok(if json {
                    entry.to_string()
                } else {
                    format_entry(&entry)
                })
            }
            .await
        }
        WorkingLogCmd::Show {
            last,
            project,
            host,
            json,
        } => {
            async move {
                if let Some(n) = last {
                    if n < 1 {
                        return Err(anyhow!("--last must be at least 1"));
                    }
                }
                let (base, token, id) = coordinates(host.as_deref(), project.as_deref()).await?;
                let entries = show_entries(&base, &token, id, last).await?;
                Ok(if json {
                    entries.to_string()
                } else {
                    format_entries(&entries)
                })
            }
            .await
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use wiremock::matchers::{bearer_token, body_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Parser)]
    struct Harness {
        #[command(subcommand)]
        cmd: WorkingLogCmd,
    }

    #[test]
    fn cli_accepts_add_and_show_and_has_no_edit_or_delete_verb() {
        let add = Harness::try_parse_from(["log", "add", "--body-file", "notes/session.md"])
            .expect("add parses");
        assert!(matches!(add.cmd, WorkingLogCmd::Add { .. }));

        let show = Harness::try_parse_from(["log", "show", "--last", "3"]).expect("show parses");
        assert!(matches!(
            show.cmd,
            WorkingLogCmd::Show { last: Some(3), .. }
        ));

        assert!(Harness::try_parse_from(["log", "edit"]).is_err());
        assert!(Harness::try_parse_from(["log", "delete"]).is_err());
    }

    #[test]
    fn read_body_file_rejects_missing_and_blank_files() {
        let dir = tempfile::tempdir().unwrap();
        let blank = dir.path().join("blank.md");
        std::fs::write(&blank, "  \n\t ").unwrap();
        assert!(read_body_file(&blank)
            .unwrap_err()
            .to_string()
            .contains("empty"));

        let missing = dir.path().join("missing.md");
        assert!(read_body_file(&missing).is_err());

        let valid = dir.path().join("entry.md");
        std::fs::write(&valid, "Session summary").unwrap();
        assert_eq!(read_body_file(&valid).unwrap(), "Session summary");
    }

    #[test]
    fn format_entries_renders_empty_and_newest_first_markdown() {
        assert_eq!(format_entries(&json!([])), "No working log entries.");
        assert_eq!(format_entries(&json!({"raw": true})), "{\"raw\":true}");
        let rendered = format_entries(&json!([
            {"created_at": "2026-12-26T14:00:00Z", "body": "Second entry"},
            {"created_at": "2026-12-26T13:00:00Z", "body": "First entry"}
        ]));
        assert_eq!(
            rendered,
            "## 2026-12-26T14:00:00Z\n\nSecond entry\n\n---\n\n## 2026-12-26T13:00:00Z\n\nFirst entry"
        );
    }

    #[test]
    fn finish_maps_ok_and_err_to_exit_codes() {
        assert_eq!(finish(Ok("ok".into())), ExitCode::SUCCESS);
        assert_eq!(finish(Err(anyhow!("boom"))), ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn add_and_show_hit_the_working_log_api_and_surface_refusals() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let endpoint = format!("/app/api/projects/{project_id}/working-log");

        Mock::given(method("POST"))
            .and(path(&endpoint))
            .and(bearer_token("tok"))
            .and(body_json(json!({"body": "Session 1 notes"})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": Uuid::now_v7(),
                "project_id": project_id,
                "author_person_id": null,
                "body": "Session 1 notes",
                "created_at": "2026-12-26T14:00:00Z"
            })))
            .mount(&server)
            .await;

        let created = add_entry(&server.uri(), "tok", project_id, "Session 1 notes")
            .await
            .unwrap();
        assert_eq!(created["body"], "Session 1 notes");

        Mock::given(method("GET"))
            .and(path(&endpoint))
            .and(query_param("last", "1"))
            .and(bearer_token("tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id": Uuid::now_v7(),
                "project_id": project_id,
                "author_person_id": null,
                "body": "Session 1 notes",
                "created_at": "2026-12-26T14:00:00Z"
            }])))
            .mount(&server)
            .await;

        let shown = show_entries(&server.uri(), "tok", project_id, Some(1))
            .await
            .unwrap();
        assert_eq!(shown.as_array().unwrap().len(), 1);
        assert!(show_entries(&server.uri(), "tok", project_id, Some(0))
            .await
            .unwrap_err()
            .to_string()
            .contains("--last"));

        Mock::given(method("GET"))
            .and(path(&endpoint))
            .and(bearer_token("bad"))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
            .mount(&server)
            .await;

        let refused = show_entries(&server.uri(), "bad", project_id, None)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("403"));
    }

    #[test]
    fn canonical_agent_contract_documents_working_log_start_and_end_rules() {
        let contract = include_str!("agent_contract.md");
        assert!(contract.contains("navigator project log show --last 1"));
        assert!(contract.contains("navigator project log add --body-file"));
        assert!(contract.contains("append-only"));
    }
}
