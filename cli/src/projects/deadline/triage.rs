//! Resolve overdue Deadlines across the caller's participating Projects.

use std::{collections::HashSet, path::Path, process::ExitCode};

use anyhow::{anyhow, ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{deadline_brief, manifest, remote, Deadline, Project};

const SHORT_ID_LEN: usize = 12;

pub(super) fn short_id(id: Uuid) -> String {
    let id = id.simple().to_string();
    id[id.len() - SHORT_ID_LEN..].to_owned()
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Complete,
    Cancel,
}

impl Action {
    const fn verb(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Cancel => "cancel",
        }
    }

    const fn target(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Cancel => "cancelled",
        }
    }
}

pub(crate) async fn run(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action,
) -> ExitCode {
    let local = manifest::read(Path::new("."));
    if let [id] = ids {
        if let Ok(id) = id.parse::<Uuid>() {
            if !dry_run
                && !confirmed
                && (project.is_some() || local.as_ref().is_some_and(|row| row.project.is_some()))
            {
                return match action {
                    Action::Complete => super::complete(host, project, id).await,
                    Action::Cancel => super::cancel(host, project, id).await,
                };
            }
        }
    }
    let host = host.or_else(|| local.as_ref().and_then(|row| row.host.as_deref()));
    match apply(host, project, ids, dry_run, confirmed, action).await {
        Ok(report) => {
            println!("{report}");
            if report["complete"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn apply(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action,
) -> Result<Value> {
    let (base, token) = remote::resolve(host)?;
    let client = remote::authenticated_client_builder(&base)?.build()?;
    let batch: deadline_brief::DeadlineBatch = deadline_brief::list(
        &client,
        format!("{base}{}?scope=participating&include_deadlines=true&status=open&status=complete&status=cancelled",
            deadline_brief::INVENTORY_PATH),
        &token,
    ).await.context("read the participating Deadline inventory")?;
    ensure!(
        batch.confirms_participation_scope(),
        "the site did not confirm participation-wide Deadline coverage"
    );
    let groups = deadline_brief::partition_batch(batch)?;
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut planned = Vec::new();
    for input in ids {
        let (project, row) = resolve(&groups, project, input)?;
        if !seen.insert(row.id) {
            continue;
        }
        let next = action.target();
        let already = row.status == next;
        ensure!(
            already
                || (row.status == "open"
                    && deadline_brief::due_utc(row).is_some_and(|due| due < now)),
            "Deadline {} is not open and overdue",
            short_id(row.id)
        );
        let confirmation_needed = !already
            && matches!(
                row.authority_kind.as_str(),
                "court_order" | "court_setting" | "contract"
            );
        ensure!(
            dry_run || confirmed || !confirmation_needed,
            "Deadline {} requires --confirm; use --dry-run to review the complete plan",
            short_id(row.id)
        );
        planned.push((project, row, already, confirmation_needed));
    }

    let mut results = Vec::new();
    for (project, row, already, confirmation_needed) in planned {
        let mut result = json!({"id": row.id, "short_id": short_id(row.id), "project_code": project.code,
            "title": row.title, "authority_kind": row.authority_kind, "due_at": row.due_at,
            "current_status": row.status, "target_status": action.target(),
            "confirmation_needed": confirmation_needed && !confirmed});
        result["outcome"] = if already {
            json!("already_applied")
        } else if dry_run {
            json!("planned")
        } else {
            let request = client
                .post(format!(
                    "{base}/app/api/projects/{}/deadlines/{}/triage",
                    project.id, row.id
                ))
                .bearer_auth(&token)
                .json(&json!({"action": action.verb(), "confirmed": confirmed}));
            match super::call(request, action.verb()).await {
                Ok(saved) if saved["id"] == json!(row.id) && saved["status"] == action.target() => {
                    result["deadline"] = saved;
                    json!("applied")
                }
                Ok(_) => {
                    result["error"] =
                        json!("the response did not verify the requested Deadline and status");
                    json!("failed")
                }
                Err(error) => {
                    result["error"] = json!(format!("{error:#}"));
                    json!("failed")
                }
            }
        };
        results.push(result);
    }
    Ok(
        json!({"dry_run": dry_run, "complete": results.iter().all(|row| row["outcome"] != "failed"), "results": results}),
    )
}

fn resolve<'a>(
    groups: &'a [(Project, Vec<Deadline>)],
    project: Option<&str>,
    input: &str,
) -> Result<(&'a Project, &'a Deadline)> {
    let full = input.parse::<Uuid>().ok();
    ensure!(
        full.is_some()
            || (input.len() == SHORT_ID_LEN && input.bytes().all(|b| b.is_ascii_hexdigit())),
        "use a full Deadline UUID or a {SHORT_ID_LEN}-digit ID from deadline list"
    );
    let prefix = input.to_ascii_lowercase();
    let mut candidates = groups
        .iter()
        .filter(|(row, _)| project.is_none_or(|code| row.code == code))
        .flat_map(|(project, rows)| rows.iter().map(move |row| (project, row)))
        .filter(|(_, row)| full.map_or_else(|| short_id(row.id) == prefix, |id| row.id == id));
    let row = candidates
        .next()
        .ok_or_else(|| anyhow!("no visible Deadline matches `{input}`"))?;
    ensure!(
        candidates.next().is_none(),
        "ambiguous Deadline ID `{input}`; use the full UUID"
    );
    Ok(row)
}
