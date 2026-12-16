//! Read overdue work and apply explicitly selected, verified completions.
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::{project_deadlines as deadlines, tasks};
use uuid::Uuid;

use super::{chat_records, Identity, ToolError};

pub(super) const LIST: &str = "list_overdue_work";
pub(super) const COMPLETE: &str = "complete_verified_work";

pub(super) fn descriptors() -> [Value; 2] {
    [
        json!({"name":LIST,"description":"List overdue open Tasks and Deadlines visible to this Firm connector.",
          "inputSchema":{"type":"object","additionalProperties":false,"required":["timezone"],
            "properties":{"project_id":{"type":"string","format":"uuid"},"timezone":{"type":"string"},
              "cutoff":{"type":"string","format":"date"},"offset":{"type":"integer","minimum":0},
              "limit":{"type":"integer","minimum":1,"maximum":100}}}}),
        json!({"name":COMPLETE,"description":"Preview or complete only the chosen verified Task and Deadline IDs. Use the lawyer approval surface for court-order, court-setting and contract Deadlines.",
          "inputSchema":{"type":"object","additionalProperties":false,"required":["items","preview"],
            "properties":{"preview":{"type":"boolean"},"items":{"type":"array","minItems":1,"maxItems":25,
              "items":{"type":"object","additionalProperties":false,"required":["project_id","id","kind","verification_note"],
                "properties":{"project_id":{"type":"string","format":"uuid"},"id":{"type":"string","format":"uuid"},
                  "kind":{"type":"string","enum":["task","deadline"]},"verification_note":{"type":"string","maxLength":2000},
                  "evidence_document_id":{"type":"string","format":"uuid"}}}}}}}),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    project_id: Option<Uuid>,
    timezone: Tz,
    cutoff: Option<NaiveDate>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

fn due_date(instant: &str, timezone: Tz) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(instant)
        .ok()
        .map(|instant| instant.with_timezone(&timezone).date_naive())
}

pub(super) async fn list(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: ListArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
    let limit = args.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ToolError::InvalidArguments("limit must be 1–100".into()));
    }
    let projects = chat_records::projects(db, actor, firm, args.project_id).await?;
    if args.project_id.is_some() && projects.is_empty() {
        return Err(ToolError::InvalidArguments("Project not found.".into()));
    }
    let ids: Vec<_> = projects.iter().map(|project| project.id).collect();
    let as_of = Utc::now();
    let cutoff = args
        .cutoff
        .unwrap_or_else(|| as_of.with_timezone(&args.timezone).date_naive());
    let mut read_failures = Vec::new();
    let mut rows = Vec::new();
    let task_result = match db.postgres().await {
        Ok(pg) => tasks::list_for_projects(&pg, &ids).await.ok(),
        Err(_) => None,
    };
    if let Some(tasks) = task_result {
        for task in tasks
            .into_iter()
            .filter(|row| row.state != tasks::TaskState::Done)
        {
            let date = task
                .due_at
                .map(|value| value.with_timezone(&args.timezone).date_naive())
                .or(task.due_on);
            if let Some(date) = date.filter(|date| *date < cutoff) {
                rows.push((
                    date,
                    task.id,
                    json!({"kind":"task","record":task,
                    "href":format!("/app/projects/{}/tasks", task.project_id)}),
                ));
            }
        }
    } else {
        read_failures.push("tasks");
    }
    if let Ok(deadlines) = deadlines::open_for_projects(&ids).await {
        for deadline in deadlines {
            let date = deadline
                .due_on
                .as_ref()
                .map(|due| due.date)
                .or_else(|| due_date(&deadline.due_at, args.timezone));
            if let Some(date) = date.filter(|date| *date < cutoff) {
                rows.push((
                    date,
                    deadline.id,
                    json!({"kind":"deadline","record":deadline,
                    "href":format!("/app/projects/{}/deadlines", deadline.project_id)}),
                ));
            }
        }
    } else {
        read_failures.push("deadlines");
    }
    rows.sort_by_key(|(date, id, _)| (*date, *id));
    rows.dedup_by_key(|(_, id, _)| *id);
    let total = rows.len();
    let page: Vec<_> = rows
        .into_iter()
        .skip(args.offset)
        .take(limit)
        .map(|(_, _, row)| row)
        .collect();
    let end = args.offset.saturating_add(page.len());
    Ok(response(
        "Overdue work read.",
        &json!({
            "items":page, "as_of":as_of, "cutoff":cutoff, "offset":args.offset,
            "next_offset":(end < total).then_some(end), "total":total, "read_failures":read_failures,
            "projects_read":ids.len()
        }),
    ))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Task,
    Deadline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    project_id: Uuid,
    id: Uuid,
    kind: Kind,
    verification_note: String,
    evidence_document_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteArgs {
    preview: bool,
    items: Vec<Selection>,
}

pub(super) async fn complete(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: CompleteArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
    if args.items.is_empty() || args.items.len() > 25 {
        return Err(ToolError::InvalidArguments(
            "Select 1–25 work items.".into(),
        ));
    }
    let scoped = chat_records::projects(db, actor, firm, None).await?;
    let pg = db
        .postgres()
        .await
        .map_err(|_| ToolError::Database("Work records unavailable".into()))?;
    let mut results = Vec::with_capacity(args.items.len());
    for selection in args.items {
        let result = if scoped
            .iter()
            .any(|project| project.id == selection.project_id)
        {
            selected(db, &pg, actor.person_id, &selection, args.preview).await
        } else {
            Err("Project not found.".into())
        };
        results.push(match result {
            Ok((status, record)) => json!({"id":selection.id,"project_id":selection.project_id,
                "outcome":status,"record":record}),
            Err(reason) => json!({"id":selection.id,"project_id":selection.project_id,
                "outcome":"refused","reason":reason}),
        });
    }
    Ok(response(
        "Selected work reviewed.",
        &json!({"preview":args.preview,"items":results}),
    ))
}

async fn selected(
    db: &ApplicationStore,
    pg: &store::postgres::PostgresDb,
    actor: Uuid,
    selection: &Selection,
    preview: bool,
) -> Result<(&'static str, Value), String> {
    let note = selection.verification_note.trim();
    if note.is_empty() || note.len() > 2000 {
        return Err("Supply a verification note of 1–2000 bytes.".into());
    }
    let id = selection.id;
    let project_id = selection.project_id;
    if let Some(asset) = selection.evidence_document_id {
        let asset = store::assets::find_by_id(db, asset)
            .await
            .map_err(|_| "Evidence read failed.")?;
        if !asset.is_some_and(|row| row.project_id == Some(project_id) && row.deleted_at.is_none())
        {
            return Err("Evidence document not found on this Project.".into());
        }
    }
    match selection.kind {
        Kind::Task => selected_task(pg, actor, selection, note, preview).await,
        Kind::Deadline => {
            let deadline = deadlines::find(db, project_id, id)
                .await
                .map_err(|_| "Deadline read failed.")?
                .ok_or("Project Deadline not found.")?;
            if deadline.status == "complete" {
                return Ok(("already_complete", json!(deadline)));
            }
            if deadline.status != "open" {
                return Err("Only an open Deadline can be completed.".into());
            }
            if matches!(
                deadline.authority_kind.as_str(),
                "court_order" | "court_setting" | "contract"
            ) {
                return Err(
                    "This Deadline requires lawyer confirmation outside the connector.".into(),
                );
            }
            if !deadline
                .due_at
                .parse::<DateTime<Utc>>()
                .is_ok_and(|due| due < Utc::now())
            {
                return Err("The Deadline is not overdue.".into());
            }
            if preview {
                return Ok(("would_complete", json!(deadline)));
            }
            let row = deadlines::complete_verified_overdue(
                db,
                project_id,
                id,
                actor,
                note,
                selection.evidence_document_id,
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(("completed", json!(row)))
        }
    }
}

async fn selected_task(
    pg: &store::postgres::PostgresDb,
    actor: Uuid,
    selection: &Selection,
    note: &str,
    preview: bool,
) -> Result<(&'static str, Value), String> {
    let id = selection.id;
    let project_id = selection.project_id;
    let task = tasks::find_by_id(pg, id)
        .await
        .map_err(|_| "Project Task not found.")?;
    if task.project_id != project_id {
        return Err("Project Task not found.".into());
    }
    if task.state == tasks::TaskState::Done {
        return Ok(("already_complete", json!(task)));
    }
    if task.state != tasks::TaskState::InProgress {
        return Err("Move the Task to in progress before completion.".into());
    }
    if preview {
        return Ok(("would_complete", json!(task)));
    }
    let resolution = tasks::ResolutionInput {
        outcome: tasks::TaskOutcome::Completed,
        explanation: note.into(),
        evidence: selection
            .evidence_document_id
            .into_iter()
            .map(|id| tasks::EvidenceLink {
                kind: tasks::EvidenceKind::Document,
                id,
            })
            .collect(),
    };
    let completed =
        tasks::transition_with_resolution(pg, id, actor, tasks::TaskState::Done, Some(&resolution))
            .await;
    match completed {
        Ok(row) => Ok(("completed", json!(row))),
        Err(error) => match tasks::find_by_id(pg, id).await {
            Ok(row) if row.project_id == project_id && row.state == tasks::TaskState::Done => {
                Ok(("already_complete", json!(row)))
            }
            _ => Err(error.to_string()),
        },
    }
}

fn response(message: &str, payload: &Value) -> Value {
    json!({"content":[{"type":"text","text":message}],"structuredContent":payload})
}
