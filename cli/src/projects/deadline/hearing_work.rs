//! Write hearing work through the authenticated Project API.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use model::hearing_work::ReportInput;
use serde_json::{json, Value};
use uuid::Uuid;

pub(crate) async fn objectives(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    lines: Vec<String>,
    dry_run: bool,
) -> ExitCode {
    super::finish(
        write(
            host,
            project,
            id,
            json!({
                "action": "objectives", "lines": lines, "dry_run": dry_run,
            }),
        )
        .await,
    )
}

pub(crate) async fn report(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    file: PathBuf,
    dry_run: bool,
) -> ExitCode {
    let result = async {
        let bytes = std::fs::read(&file).context("read outcome report file")?;
        let report: ReportInput =
            serde_json::from_slice(&bytes).context("parse outcome report JSON")?;
        write(
            host,
            project,
            id,
            json!({
                "action": "report", "report": report, "dry_run": dry_run,
            }),
        )
        .await
    }
    .await;
    super::finish(result)
}

async fn write(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    request: Value,
) -> Result<Value> {
    let (base, token, project) = super::coordinates(host, project).await?;
    let client = crate::remote::authenticated_client_builder(&base)?.build()?;
    super::call(
        client
            .post(format!(
                "{base}/app/api/projects/{project}/hearings/{id}/work"
            ))
            .bearer_auth(token)
            .json(&request),
        "hearing work",
    )
    .await
}
