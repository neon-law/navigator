//! Review legacy internal Deadlines against the Project's Tasks.

use std::process::ExitCode;

use chrono::{DateTime, Utc};
use clap::{Subcommand, ValueEnum};
use serde_json::{json, Value};
use uuid::Uuid;

use super::deadline;

#[derive(Clone, Copy, ValueEnum)]
pub enum Decision {
    Convert,
    RetireCompleted,
    RetireSuperseded,
}

impl Decision {
    const fn wire(self) -> &'static str {
        match self {
            Self::Convert => "convert",
            Self::RetireCompleted => "retire_completed",
            Self::RetireSuperseded => "retire_superseded",
        }
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Show evidence and matching Tasks without making changes.
    Preview {
        /// Narrow the report to candidates rendered as one-minute markers.
        #[arg(long)]
        only_one_minute: bool,
    },
    /// Apply the reviewed decision to one exact Deadline revision.
    Apply {
        id: Uuid,
        #[arg(long)]
        decision: Decision,
        /// Use `updated_at` from the reviewed preview.
        #[arg(long)]
        reviewed_updated_at: DateTime<Utc>,
        /// Select an existing Task from the preview.
        #[arg(long)]
        existing_task: Option<Uuid>,
    },
}

pub async fn run(host: Option<&str>, project: Option<&str>, action: Action) -> ExitCode {
    deadline::finish(execute(host, project, action).await)
}

async fn execute(
    host: Option<&str>,
    project: Option<&str>,
    action: Action,
) -> anyhow::Result<Value> {
    let (base, token, project_id) = deadline::coordinates(host, project).await?;
    let url = format!("{base}/app/api/projects/{project_id}/deadlines");
    let client = reqwest::Client::new();
    match action {
        Action::Preview { only_one_minute } => {
            deadline::call(
                client
                    .get(format!("{url}/task-dispositions"))
                    .query(&[("only_one_minute", only_one_minute)])
                    .bearer_auth(&token),
                "preview internal Deadline dispositions",
            )
            .await
        }
        Action::Apply {
            id,
            decision,
            reviewed_updated_at,
            existing_task,
        } => {
            deadline::call(
                client
                    .post(format!("{url}/{id}/task-disposition"))
                    .bearer_auth(&token)
                    .json(&json!({
                        "action": decision.wire(),
                        "reviewed_updated_at": reviewed_updated_at,
                        "existing_task_id": existing_task
                    })),
                "apply internal Deadline disposition",
            )
            .await
        }
    }
}
