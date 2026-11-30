//! Operate on the same Project Tasks as the Navigator portal.

use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use clap::Subcommand;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{commands::parse_calendar_date, legal_plans, remote};

#[derive(Subcommand)]
pub enum TaskCmd {
    /// List Tasks on the Project, including completed work.
    List,
    /// Create a Task in todo.
    Create {
        #[arg(long)]
        title: String,
        /// The calendar date the work is due (YYYY-MM-DD).
        #[arg(long, value_parser = parse_calendar_date)]
        due_on: NaiveDate,
        /// Optional details for the Task.
        #[arg(long)]
        body: Option<String>,
        /// Person UUID of a participant on the Project.
        #[arg(long)]
        assignee: Option<Uuid>,
    },
    /// Set or clear a Task's assignee.
    Assign {
        /// Task UUID from the list.
        id: Uuid,
        /// Person UUID of a participant on the Project.
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        assignee: Option<Uuid>,
        /// Clear the current assignment.
        #[arg(long)]
        clear: bool,
    },
    /// Move a Task from todo to in progress.
    Start {
        /// Task UUID from the list.
        id: Uuid,
    },
    /// Move a Task from in progress to done.
    Complete {
        /// Task UUID from the list.
        id: Uuid,
    },
}

impl TaskCmd {
    fn request(self) -> (String, Option<Value>) {
        match self {
            Self::List => ("tasks".into(), None),
            Self::Create {
                title,
                due_on,
                body,
                assignee,
            } => (
                "tasks".into(),
                Some(
                    json!({"title": title, "due_on": due_on, "body": body, "assignee_id": assignee}),
                ),
            ),
            Self::Assign { id, assignee, .. } => (
                format!("tasks/{id}/assign"),
                Some(json!({"assignee_id": assignee})),
            ),
            Self::Start { id } => (
                format!("tasks/{id}/transition"),
                Some(json!({"state": "in_progress"})),
            ),
            Self::Complete { id } => (
                format!("tasks/{id}/transition"),
                Some(json!({"state": "done"})),
            ),
        }
    }
}

pub async fn run(host: Option<&str>, project: Option<&str>, action: TaskCmd) -> ExitCode {
    crate::billing::finish("project task", execute(host, project, action).await)
}

async fn execute(host: Option<&str>, project: Option<&str>, action: TaskCmd) -> Result<String> {
    let (route, token, _) = legal_plans::project_route(host, project).await?;
    let (path, body) = action.request();
    let url = format!("{route}/{path}");
    let client = remote::authenticated_client_builder(&route)?
        .timeout(Duration::from_secs(30))
        .build()?;
    let request = match body {
        Some(body) => client.post(url).json(&body),
        None => client.get(url),
    };
    let response = request
        .bearer_auth(token)
        .send()
        .await
        .context("send the Project Task request")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read the Project Task response")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    let value: Value = serde_json::from_str(&body).context("parse the Project Task response")?;
    Ok(serde_json::to_string_pretty(&value)?)
}
