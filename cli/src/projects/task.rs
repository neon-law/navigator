//! Operate on the same Project Tasks as the Navigator portal.

use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use clap::Subcommand;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{commands::parse_calendar_date, legal_plans, remote};

#[derive(Subcommand)]
pub enum TaskCmd {
    /// List Tasks on the Project, including completed work.
    List,
    /// Read one Task by UUID.
    Show { id: Uuid },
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
    /// Edit the title, details, or calendar due date of a Task.
    #[command(group(clap::ArgGroup::new("changes").required(true).multiple(true)
        .args(["title", "body", "clear_body", "due_on"])))]
    Update {
        id: Uuid,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, conflicts_with = "clear_body")]
        body: Option<String>,
        #[arg(long)]
        clear_body: bool,
        /// The new calendar date (YYYY-MM-DD).
        #[arg(long, value_parser = parse_calendar_date)]
        due_on: Option<NaiveDate>,
    },
    /// Remove a Task from working views and retain its audit history.
    Delete { id: Uuid },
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
    fn request(self) -> (Method, String, Option<Value>) {
        match self {
            Self::List => (Method::GET, "tasks".into(), None),
            Self::Show { id } => (Method::GET, format!("tasks/{id}"), None),
            Self::Create {
                title,
                due_on,
                body,
                assignee,
            } => (
                Method::POST,
                "tasks".into(),
                Some(
                    json!({"title": title, "due_on": due_on, "body": body, "assignee_id": assignee}),
                ),
            ),
            Self::Update {
                id,
                title,
                body,
                clear_body,
                due_on,
            } => {
                let mut changes = serde_json::Map::new();
                if let Some(title) = title {
                    changes.insert("title".into(), json!(title));
                }
                if let Some(body) = body.or_else(|| clear_body.then(String::new)) {
                    changes.insert("body".into(), json!(body));
                }
                if let Some(due_on) = due_on {
                    changes.insert("due_on".into(), json!(due_on));
                }
                (
                    Method::PATCH,
                    format!("tasks/{id}"),
                    Some(Value::Object(changes)),
                )
            }
            Self::Delete { id } => (Method::DELETE, format!("tasks/{id}"), None),
            Self::Assign { id, assignee, .. } => (
                Method::POST,
                format!("tasks/{id}/assign"),
                Some(json!({"assignee_id": assignee})),
            ),
            Self::Start { id } => (
                Method::POST,
                format!("tasks/{id}/transition"),
                Some(json!({"state": "in_progress"})),
            ),
            Self::Complete { id } => (
                Method::POST,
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
    let (method, path, body) = action.request();
    let url = format!("{route}/{path}");
    let client = remote::authenticated_client_builder(&route)?
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut request = client.request(method, url);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .bearer_auth(token)
        .send()
        .await
        .context("send the Project Task request")?;
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return Ok("null".into());
    }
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
