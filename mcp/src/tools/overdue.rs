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

#[cfg(test)]
mod tests {
    use super::*;
    use store::persons::Role;

    struct Matter {
        db: ApplicationStore,
        pg: store::postgres::PostgresDb,
        firm: Uuid,
        project: Uuid,
        actor: Identity,
    }

    async fn matter() -> Matter {
        let fixture = crate::test_fixtures::firm_matter().await;
        Matter {
            db: fixture.db,
            pg: fixture.pg,
            firm: fixture.firm,
            project: fixture.project,
            actor: Identity {
                person_id: fixture.lawyer,
                role: Role::Lawyer,
            },
        }
    }

    async fn task(m: &Matter, title: &str, due_on: &str, state: tasks::TaskState) -> Uuid {
        let task = tasks::create(
            &m.pg,
            m.project,
            m.actor.person_id,
            &tasks::NewProjectTask {
                title: title.into(),
                body: None,
                assignee_id: None,
                due_on: Some(due_on.parse().unwrap()),
                filing: None,
            },
        )
        .await
        .unwrap();
        for step in [tasks::TaskState::InProgress, tasks::TaskState::Done] {
            if state == tasks::TaskState::Todo
                || (state == tasks::TaskState::InProgress && step == tasks::TaskState::Done)
            {
                break;
            }
            let resolution = (step == tasks::TaskState::Done).then(|| tasks::ResolutionInput {
                outcome: tasks::TaskOutcome::Completed,
                explanation: "Synthetic completion".into(),
                evidence: Vec::new(),
            });
            tasks::transition_with_resolution(
                &m.pg,
                task.id,
                m.actor.person_id,
                step,
                resolution.as_ref(),
            )
            .await
            .unwrap();
        }
        task.id
    }

    async fn deadline(m: &Matter, due_at: &str, authority_kind: &str) -> Uuid {
        deadlines::create(
            &m.db,
            &deadlines::NewDeadline {
                project_id: m.project,
                title: Some(format!("Synthetic {authority_kind} date")),
                description: None,
                due_at: due_at.into(),
                due_on: None,
                hearing: None,
                effort_minutes: None,
                filing: None,
                authority_kind: authority_kind.into(),
                authority: "Synthetic authority § 1".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: None,
                calendar_role: "firm".into(),
                category: Some("internal".into()),
                internal_lead_days: Some(14),
                client_lead_days: Some(7),
                replay_key: None,
            },
        )
        .await
        .unwrap()
        .id
    }

    const PAST: &str = "2026-11-02T17:00:00-08:00";
    const FUTURE: &str = "2099-11-02T17:00:00-08:00";

    fn item(m: &Matter, id: Uuid, kind: &str) -> Value {
        json!({"project_id": m.project, "id": id, "kind": kind,
            "verification_note": "Filed copy confirmed on the docket"})
    }

    async fn complete_one(m: &Matter, item: Value, preview: bool) -> Value {
        let result = complete(
            &m.db,
            m.actor,
            m.firm,
            &json!({"preview": preview, "items": [item]}),
        )
        .await
        .unwrap();
        result["structuredContent"]["items"][0].clone()
    }

    #[tokio::test]
    async fn the_list_pages_only_overdue_open_work_on_the_firms_projects() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let todo = task(&m, "Overdue task", "2026-11-01", tasks::TaskState::Todo).await;
            task(&m, "Finished task", "2026-11-01", tasks::TaskState::Done).await;
            task(&m, "Later task", "2099-01-01", tasks::TaskState::Todo).await;
            let overdue = deadline(&m, PAST, "statute").await;
            deadline(&m, FUTURE, "statute").await;

            let first = list(
                &m.db,
                m.actor,
                m.firm,
                &json!({"timezone": "America/Los_Angeles", "limit": 1, "project_id": m.project}),
            )
            .await
            .unwrap();
            let page = &first["structuredContent"];
            assert_eq!(page["total"], 2, "{page}");
            assert_eq!(page["projects_read"], 1);
            assert_eq!(page["next_offset"], 1);
            assert_eq!(page["read_failures"], json!([]));
            assert_eq!(page["items"][0]["kind"], "task");
            assert_eq!(page["items"][0]["record"]["id"], json!(todo));
            assert_eq!(
                page["items"][0]["href"],
                format!("/app/projects/{}/tasks", m.project)
            );

            let second = list(
                &m.db,
                m.actor,
                m.firm,
                &json!({"timezone": "America/Los_Angeles", "offset": 1}),
            )
            .await
            .unwrap();
            let page = &second["structuredContent"];
            assert!(page["next_offset"].is_null());
            assert_eq!(page["items"][0]["kind"], "deadline");
            assert_eq!(page["items"][0]["record"]["id"], json!(overdue));

            let earlier = list(
                &m.db,
                m.actor,
                m.firm,
                &json!({"timezone": "UTC", "cutoff": "2026-10-01"}),
            )
            .await
            .unwrap();
            assert_eq!(earlier["structuredContent"]["total"], 0);

            let other_firm = list(&m.db, m.actor, Uuid::new_v4(), &json!({"timezone": "UTC"}))
                .await
                .unwrap();
            assert_eq!(other_firm["structuredContent"]["projects_read"], 0);
        })
        .await;
    }

    #[tokio::test]
    async fn the_list_refuses_malformed_arguments_and_unknown_projects() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            for arguments in [
                json!({"timezone": "Mars/Olympus"}),
                json!({"timezone": "UTC", "limit": 0}),
                json!({"timezone": "UTC", "limit": 101}),
                json!({"timezone": "UTC", "extra": true}),
                json!({"timezone": "UTC", "project_id": Uuid::new_v4()}),
            ] {
                let error = list(&m.db, m.actor, m.firm, &arguments).await.unwrap_err();
                assert!(
                    matches!(error, ToolError::InvalidArguments(_)),
                    "{arguments}: {error}"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_task_completes_only_from_in_progress_and_only_once() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let todo = task(&m, "Unstarted", "2026-11-01", tasks::TaskState::Todo).await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;

            let refused = complete_one(&m, item(&m, todo, "task"), false).await;
            assert_eq!(refused["outcome"], "refused");
            assert_eq!(
                refused["reason"],
                "Move the Task to in progress before completion."
            );

            let preview = complete_one(&m, item(&m, started, "task"), true).await;
            assert_eq!(preview["outcome"], "would_complete");
            assert_eq!(
                tasks::find_by_id(&m.pg, started).await.unwrap().state,
                tasks::TaskState::InProgress
            );

            let done = complete_one(&m, item(&m, started, "task"), false).await;
            assert_eq!(done["outcome"], "completed", "{done}");
            assert_eq!(done["record"]["state"], "done");
            let again = complete_one(&m, item(&m, started, "task"), false).await;
            assert_eq!(again["outcome"], "already_complete");

            let missing = complete_one(&m, item(&m, Uuid::new_v4(), "task"), false).await;
            assert_eq!(missing["reason"], "Project Task not found.");
        })
        .await;
    }

    #[tokio::test]
    async fn a_task_on_another_project_is_not_found() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let other = store::test_support::seed_project_on_firm(&m.db, Some(m.firm), "Other")
                .await
                .id;
            crate::test_fixtures::participate(&m.db, other, m.actor.person_id).await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;
            let mut selection = item(&m, started, "task");
            selection["project_id"] = json!(other);
            let refused = complete_one(&m, selection, false).await;
            assert_eq!(refused["reason"], "Project Task not found.");
        })
        .await;
    }

    #[tokio::test]
    async fn an_overdue_deadline_completes_once_and_protected_ones_are_refused() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let overdue = deadline(&m, PAST, "statute").await;
            let preview = complete_one(&m, item(&m, overdue, "deadline"), true).await;
            assert_eq!(preview["outcome"], "would_complete", "{preview}");
            let done = complete_one(&m, item(&m, overdue, "deadline"), false).await;
            assert_eq!(done["outcome"], "completed", "{done}");
            assert_eq!(done["record"]["status"], "complete");
            let again = complete_one(&m, item(&m, overdue, "deadline"), false).await;
            assert_eq!(again["outcome"], "already_complete");

            let later = deadline(&m, FUTURE, "statute").await;
            let refused = complete_one(&m, item(&m, later, "deadline"), false).await;
            assert_eq!(refused["reason"], "The Deadline is not overdue.");

            let contract = deadline(&m, PAST, "contract").await;
            let refused = complete_one(&m, item(&m, contract, "deadline"), false).await;
            assert_eq!(
                refused["reason"],
                "This Deadline requires lawyer confirmation outside the connector."
            );

            let cancelled = deadline(&m, PAST, "statute").await;
            deadlines::cancel(&m.db, m.project, cancelled)
                .await
                .unwrap();
            let refused = complete_one(&m, item(&m, cancelled, "deadline"), false).await;
            assert_eq!(refused["reason"], "Only an open Deadline can be completed.");

            let missing = complete_one(&m, item(&m, Uuid::new_v4(), "deadline"), false).await;
            assert_eq!(missing["reason"], "Project Deadline not found.");
        })
        .await;
    }

    #[tokio::test]
    async fn a_selection_needs_a_note_scoped_evidence_and_a_visible_project() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let overdue = deadline(&m, PAST, "statute").await;

            let mut blank = item(&m, overdue, "deadline");
            blank["verification_note"] = json!("   ");
            let refused = complete_one(&m, blank, false).await;
            assert_eq!(
                refused["reason"],
                "Supply a verification note of 1–2000 bytes."
            );

            let mut foreign = item(&m, overdue, "deadline");
            foreign["evidence_document_id"] =
                json!(store::test_support::seed_body_asset(&m.db, b"synthetic evidence").await);
            let refused = complete_one(&m, foreign, false).await;
            assert_eq!(
                refused["reason"],
                "Evidence document not found on this Project."
            );

            let mut unscoped = item(&m, overdue, "deadline");
            unscoped["project_id"] = json!(Uuid::new_v4());
            let refused = complete_one(&m, unscoped, false).await;
            assert_eq!(refused["reason"], "Project not found.");

            for arguments in [
                json!({"preview": true, "items": []}),
                json!({"preview": true}),
                json!({"preview": true, "items": vec![item(&m, overdue, "deadline"); 26]}),
            ] {
                let error = complete(&m.db, m.actor, m.firm, &arguments)
                    .await
                    .unwrap_err();
                assert!(matches!(error, ToolError::InvalidArguments(_)), "{error}");
            }
        })
        .await;
    }

    #[test]
    fn descriptors_name_both_tools() {
        let [listed, completed] = descriptors();
        assert_eq!(listed["name"], LIST);
        assert_eq!(completed["name"], COMPLETE);
    }

    #[test]
    fn a_due_instant_reads_as_the_local_calendar_date() {
        let eastern: Tz = "America/New_York".parse().unwrap();
        assert_eq!(
            due_date("2026-11-03T02:00:00Z", eastern),
            Some(NaiveDate::from_ymd_opt(2026, 11, 2).unwrap())
        );
        assert_eq!(due_date("not a date", eastern), None);
    }

    #[tokio::test]
    async fn the_list_names_the_records_it_could_not_read() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            task(&m, "Listed", "2026-11-01", tasks::TaskState::Todo).await;
            let arguments = json!({"timezone": "America/Los_Angeles", "cutoff": "2026-11-03"});
            let read = async || {
                list(&m.db, m.actor, m.firm, &arguments).await.unwrap()["structuredContent"].clone()
            };
            let all = read().await;
            assert_eq!(all["total"], 1);
            assert_eq!(all["read_failures"], json!([]));

            store::test_support::hide_table(&m.pg, "project_task").await;
            let partial = read().await;
            assert_eq!(partial["total"], 0);
            assert_eq!(partial["read_failures"], json!(["tasks"]));
            store::test_support::restore_table(&m.pg, "project_task").await;

            store::test_support::hide_table(&m.pg, "project_deadlines").await;
            let partial = read().await;
            assert_eq!(partial["total"], 1);
            assert_eq!(partial["read_failures"], json!(["deadlines"]));
            store::test_support::restore_table(&m.pg, "project_deadlines").await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_failed_completion_is_refused_and_leaves_the_work_open() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;
            let overdue = deadline(&m, PAST, "statute").await;
            for table in ["project_task", "project_deadlines"] {
                store::test_support::refuse_writes(&m.pg, table).await;
            }
            for (id, kind) in [(started, "task"), (overdue, "deadline")] {
                let refused = complete_one(&m, item(&m, id, kind), false).await;
                assert_eq!(refused["outcome"], "refused");
                assert!(refused["record"].is_null());
            }
            for table in ["project_task", "project_deadlines"] {
                store::test_support::accept_writes(&m.pg, table).await;
            }
            let state = tasks::find_by_id(&m.pg, started).await.unwrap().state;
            assert_eq!(state, tasks::TaskState::InProgress);
        })
        .await;
    }

    /// A Task due at an instant is overdue by the caller's own calendar day.
    #[tokio::test]
    async fn an_instant_is_overdue_by_the_callers_calendar_day() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let id = task(
                &m,
                "Synthetic instant",
                "2026-11-02",
                tasks::TaskState::Todo,
            )
            .await;
            // The Task writers set only a day, so the fixture stores an
            // instant past the audit trigger.
            let mut tx = m.pg.pool().begin().await.unwrap();
            sqlx::raw_sql("SET LOCAL session_replication_role=replica")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE project_task SET due_on=NULL, due_at='2026-11-03T02:00:00Z' WHERE id=$1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            for (timezone, expected) in [("America/Los_Angeles", 1), ("Europe/Paris", 0)] {
                let listed = list(
                    &m.db,
                    m.actor,
                    m.firm,
                    &json!({"timezone": timezone, "cutoff": "2026-11-03"}),
                )
                .await
                .unwrap();
                assert_eq!(listed["structuredContent"]["total"], expected);
            }
        })
        .await;
    }

    /// Evidence filed on the Project is linked to the completion. Evidence
    /// that cannot be read refuses it.
    #[tokio::test]
    async fn a_completion_carries_the_evidence_filed_on_its_project() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;
            let evidence = store::test_support::seed_body_asset(&m.db, b"synthetic evidence").await;
            sqlx::query("UPDATE asset SET project_id=$2 WHERE id=$1")
                .bind(evidence)
                .bind(m.project)
                .execute(m.pg.pool())
                .await
                .unwrap();
            let mut selection = item(&m, started, "task");
            selection["evidence_document_id"] = json!(evidence);

            store::test_support::hide_table(&m.pg, "asset").await;
            let refused = complete_one(&m, selection.clone(), false).await;
            assert_eq!(refused["reason"], "Evidence read failed.");
            store::test_support::restore_table(&m.pg, "asset").await;

            let done = complete_one(&m, selection, false).await;
            assert_eq!(done["outcome"], "completed", "{done}");
            let linked: String = sqlx::query_scalar(
                "SELECT to_jsonb(project_task)::text FROM project_task WHERE id=$1",
            )
            .bind(started)
            .fetch_one(m.pg.pool())
            .await
            .unwrap();
            assert!(linked.contains(&evidence.to_string()), "{linked}");
        })
        .await;
    }

    /// Work whose database goes away between two reads is named as unread, and
    /// nothing is completed.
    #[tokio::test]
    async fn work_cut_off_between_reads_is_named_as_unread() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;
            let zone = json!({"timezone": "America/Los_Angeles"});
            let unread = store::faulty_postgres::answers_as_the_pool_closes(&m.pg, &|| {
                Box::pin(async {
                    list(&m.db, m.actor, m.firm, &zone).await.is_ok_and(|read| {
                        read["structuredContent"]["read_failures"] == json!(["tasks", "deadlines"])
                    })
                })
            })
            .await;
            assert!(unread.contains(&true), "{unread:?}");
            let arguments = json!({"preview": false, "items": [item(&m, started, "task")]});
            let refused = store::faulty_postgres::answers_as_the_pool_closes(&m.pg, &|| {
                Box::pin(async {
                    matches!(
                        complete(&m.db, m.actor, m.firm, &arguments).await,
                        Err(ToolError::Database(m)) if m == "Work records unavailable"
                    )
                })
            })
            .await;
            assert!(refused.contains(&true), "{refused:?}");
        })
        .await;
    }

    /// Another writer finishing the Task first is not a failure.
    #[tokio::test]
    async fn a_task_finished_by_another_writer_is_already_complete() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            let started = task(&m, "Started", "2026-11-01", tasks::TaskState::InProgress).await;
            let finish = format!(
                "BEGIN; SET LOCAL session_replication_role=replica; \
                 UPDATE project_task SET state='done' WHERE id='{started}'; COMMIT"
            );
            let arguments = json!({"preview": false, "items": [item(&m, started, "task")]});
            let (actor, firm) = (m.actor, m.firm);
            let refused = store::faulty_postgres::refused_after_interleaving(
                &m.pg,
                "FOR UPDATE",
                &finish,
                &mut |db, _| {
                    let arguments = arguments.clone();
                    Box::pin(async move {
                        let read = complete(&db, actor, firm, &arguments).await.unwrap();
                        read["structuredContent"]["items"][0]["outcome"] != "already_complete"
                    })
                },
            )
            .await;
            assert!(!refused);
        })
        .await;
    }

    /// A Deadline recorded to the fraction of a second is a machine record
    /// with no civil date, so its instant decides.
    #[tokio::test]
    async fn a_deadline_with_no_civil_date_is_overdue_by_its_instant() {
        store::test_support::with_postgres(async {
            let m = matter().await;
            deadline(&m, "2026-11-02T17:00:00.500-08:00", "statute").await;
            for (cutoff, expected) in [("2026-11-03", 1), ("2026-11-02", 0)] {
                let read = list(
                    &m.db,
                    m.actor,
                    m.firm,
                    &json!({"timezone": "America/Los_Angeles", "cutoff": cutoff}),
                )
                .await
                .unwrap();
                assert_eq!(read["structuredContent"]["total"], expected);
            }
        })
        .await;
    }
}
