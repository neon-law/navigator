//! The Tasks tab's rows: a matter's assignable work with state and assignee.
//!
//! The dashboard's read seam for [`store::tasks`], beside the write doors in
//! the portal's task API. Reached only through `store::access::matter_viewer`
//! — a participation row is required of every tier (ENG-81), and the Tasks tab
//! is a firm-side surface, so a client-side participant, a clerk, an
//! unassigned lawyer, Owner and Admin included, all get the non-disclosing
//! `404`. A direct hit on the generated `#[server]` endpoint defaults to the
//! least-privileged tier, so the lawyer-tier check here is defense in depth,
//! not a duplicate of the router's gate.
//!
//! Rows are plain scalars — no `store` type crosses to the wasm build — and
//! the assignee is resolved to a display name from the person directory, never
//! carried as a bare id.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Choice, Field, FormCard};
#[cfg(feature = "server")]
use crate::people::ViewerRole;

/// One task row for the Tasks tab.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskRow {
    pub id: String,
    pub title: String,
    pub body: Option<String>,
    /// The stored word: `todo`, `in_progress`, or `done` — the same vocabulary
    /// the task API's transition command speaks.
    pub state: String,
    /// The assignee's display name, when the task carries one.
    pub assignee: Option<String>,
    /// The assignee's person id, when there is one — the value the row's
    /// assign control preselects. The display name is the label; this is the
    /// wire value.
    pub assignee_id: Option<String>,
    /// ISO `yyyy-mm-dd`, a scheduling aid — never a docket obligation.
    pub due_on: Option<String>,
    #[serde(default)]
    pub cutoff: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// Why a done task is done.
    #[serde(default)]
    pub resolution: Option<ResolutionView>,
    /// What still blocks an open task.
    #[serde(default)]
    pub blocker: Option<BlockerView>,
}

/// A done task's Resolution as the tab shows it: the outcome word, the explanation, and each cited record as
/// `(kind, id)`.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResolutionView {
    pub outcome: String,
    pub explanation: String,
    pub evidence: Vec<(String, String)>,
}

/// An open task's blocker note and next action.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlockerView {
    pub note: String,
    pub next_action: Option<String>,
}

/// The tab's words for a Resolution outcome; the stored word stays on the wire.
fn outcome_label(outcome: &str) -> &'static str {
    match outcome {
        "already_done" => "Already done",
        "superseded" => "Superseded",
        "no_action_needed" => "No action needed",
        _ => "Completed",
    }
}

/// The outcomes the completion form offers, as stored words.
const OUTCOMES: [&str; 4] = [
    "completed",
    "already_done",
    "superseded",
    "no_action_needed",
];

impl TaskRow {
    pub(crate) fn is_overdue(&self, today: &str) -> bool {
        self.state != "done"
            && self.cutoff.as_ref().map_or_else(
                || self.due_on.as_deref().is_some_and(|due| due < today),
                |cutoff| *cutoff < chrono::Utc::now(),
            )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRow {
    title: String,
    body: Option<String>,
    author: Option<String>,
    updated_at: String,
    state: String,
    responsible_role: String,
    due_on: Option<String>,
    retry_on_release: Option<String>,
    sources: Vec<(String, String)>,
}

#[cfg(feature = "server")]
impl From<store::task_handoffs::PendingHandoff> for HandoffRow {
    fn from(row: store::task_handoffs::PendingHandoff) -> Self {
        Self {
            title: row.title,
            body: row.body,
            author: row.author,
            updated_at: row.updated_at,
            state: row.state.into(),
            responsible_role: row.responsible_role,
            due_on: row.due_on,
            retry_on_release: row.retry_on_release,
            sources: row
                .sources
                .into_iter()
                .map(|source| (source.label, source.href))
                .collect(),
        }
    }
}

#[component]
pub fn PendingHandoffs(rows: Vec<HandoffRow>) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "lawyer-detail__section", id: "pending-handoffs",
            h2 { "Pending handoffs and follow-ups" }
            for row in rows.iter().filter(|row| row.state != "resolved") {
                article { class: "detail-note",
                    h3 { "{row.title}" }
                    p {
                        if row.state == "ready_to_retry" { strong { "Ready to retry" } }
                        else { strong { "Pending" } }
                        " · Responsible role: {row.responsible_role}"
                        if let Some(author) = &row.author { " · By {author}" }
                        " · Updated "
                        crate::components::LocalTime { at: row.updated_at.clone() }
                    }
                    if let Some(body) = &row.body { p { "{body}" } }
                    if let Some(due) = &row.due_on { p { "Due {due}" } }
                    if let Some(release) = &row.retry_on_release {
                        p { "Retry when release {release} or later is installed." }
                    }
                    ul {
                        for (label, href) in &row.sources {
                            li { a { href: "{href}", "{label}" } }
                        }
                    }
                }
            }
            if rows.iter().any(|row| row.state == "resolved") {
                details {
                    summary { "Resolved handoffs" }
                    ul {
                        for row in rows.iter().filter(|row| row.state == "resolved") {
                            li {
                                "{row.title} · Resolved "
                                crate::components::LocalTime { at: row.updated_at.clone() }
                                if let Some((label, href)) = row.sources.first() {
                                    " "
                                    a { href: "{href}", "{label}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn PromoteHandoff(code: String, csrf: String) -> Element {
    rsx! {
        div { id: "promote-handoff",
            FormCard {
                title: "Promote a reviewed handoff".to_string(),
                action: "/app/projects/{code}/tasks",
                submit_label: "Save handoff on this matter".to_string(),
                disclosure: Some(false),
                csrf_token: Some(csrf),
                fields: vec![
                    Field::text("Title", "title", "").id("handoff-title").required(),
                    Field::textarea("Handoff for this matter", "body", "", 5).id("handoff-body").required(),
                    Field::select("Responsible role", "responsible_role", vec![
                        Choice::new("lawyer", "Lawyer"),
                        Choice::new("clerk", "Clerk"),
                        Choice::new("admin", "Admin"),
                        Choice::new("owner", "Owner"),
                    ], None).required(),
                    Field::input("Due date", "due_on", "", "date").id("handoff-due-on"),
                    Field::text("Retry on installed release (YY.M.D)", "retry_on_release", "")
                        .help("This condition is checked when someone reads the matter."),
                    Field::text("Internal note Communication ID", "communication_id", ""),
                    Field::text("Deadline ID", "deadline_id", ""),
                    Field::text("Engineering issue identifier", "issue", ""),
                    Field::checkbox("I reviewed this note and verified it belongs to this Project.", "reviewed_handoff", "yes", false).required(),
                ],
            }
        }
    }
}

/// Commit the `404` the matter surface answers for a caller the matter does
/// not exist for, and fail the server fn with it — hidden, never refused.
#[cfg(feature = "server")]
fn hidden_matter() -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
    ServerFnError::new("no such matter")
}

/// Map the task store's rows onto the wasm-safe view rows, resolving assignee
/// ids to display names. Shared by the standalone read seam and the dashboard
/// server fn, so the two read paths cannot drift.
#[cfg(feature = "server")]
pub(crate) fn task_rows(
    tasks: &[store::tasks::ProjectTask],
    names: &std::collections::HashMap<uuid::Uuid, String>,
) -> Vec<TaskRow> {
    let eastern = "America/New_York"
        .parse::<store::projects::CalendarZone>()
        .ok();
    tasks
        .iter()
        .map(|row| TaskRow {
            id: row.id.to_string(),
            title: row.title.clone(),
            body: row.body.clone(),
            state: row.state.as_str().to_string(),
            assignee: row.assignee_id.and_then(|id| names.get(&id).cloned()),
            assignee_id: row.assignee_id.map(|id| id.to_string()),
            due_on: row.due_on.map(|date| date.to_string()),
            cutoff: row.due_at.map(|at| {
                eastern.map_or_else(
                    || at.fixed_offset(),
                    |zone| at.with_timezone(&zone).fixed_offset(),
                )
            }),
            resolution: row.resolution.as_ref().map(|resolution| ResolutionView {
                outcome: resolution.outcome.as_str().to_string(),
                explanation: resolution.explanation.clone(),
                evidence: resolution
                    .evidence
                    .iter()
                    .map(|link| (link.kind.as_str().to_string(), link.id.to_string()))
                    .collect(),
            }),
            blocker: row.blocker.as_ref().map(|blocker| BlockerView {
                note: blocker.note.clone(),
                next_action: blocker.next_action.clone(),
            }),
        })
        .collect()
}

/// Fetch the matter's tasks: open work first by due date, then done work
/// last, each with its state and assignee's name. The store access and
/// PostgreSQL handle are the caller's — both read paths have already asked
/// `store::access::matter_viewer` by the time they get here.
#[cfg(feature = "server")]
pub(crate) async fn read_rows(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project_id: uuid::Uuid,
) -> Result<Vec<TaskRow>, ServerFnError> {
    let tasks = store::tasks::list_for_project(pg, project_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let assignee_ids: Vec<uuid::Uuid> = tasks.iter().filter_map(|row| row.assignee_id).collect();
    let names: std::collections::HashMap<uuid::Uuid, String> =
        store::persons::find_by_ids(application_store, &assignee_ids)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .map(|person| (person.id, person.name))
            .collect();
    Ok(task_rows(&tasks, &names))
}

/// Fetch the matter's tasks for the Tasks tab: open work first by due date,
/// then done work last, each with its state and assignee's name.
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
#[server]
pub async fn get_matter_tasks() -> Result<Vec<TaskRow>, ServerFnError> {
    let axum::extract::Path(code) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<String>, _>()
            .await?;
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    if !role.is_lawyer_tier() {
        return Err(hidden_matter());
    }
    let crate::portal_project_list::PersonId(person_id) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::Extension<crate::portal_project_list::PersonId>,
            _,
        >()
        .await
        .map(|axum::Extension(id)| id)
        .unwrap_or_default();
    let person_id = person_id.and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?
    else {
        return Err(hidden_matter());
    };

    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    let viewer =
        store::access::matter_viewer(&application_store, person_id, store_role, project.id)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?;
    if !viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        return Err(hidden_matter());
    }

    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(|_| crate::lawyer_project_detail::server_error("the task store is unavailable"))?;
    read_rows(&application_store, &pg, project.id).await
}

/// The human word for a task's stored state. The stored snake-case word is
/// the wire and command vocabulary (`store::tasks::TaskState::as_str`); this
/// is the panel's presentation label, never a second vocabulary on the wire.
fn state_label(state: &str) -> &'static str {
    match state {
        "in_progress" => "In progress",
        "done" => "Done",
        _ => "To do",
    }
}

/// The one legal forward move from a state (`store::tasks::TaskState::
/// can_transition_to`), as the stored word the transition command speaks —
/// `None` when the task is `done`, which is a transition, never a delete.
fn next_state(state: &str) -> Option<(&'static str, &'static str)> {
    match state {
        "todo" => Some(("in_progress", "Start")),
        "in_progress" => Some(("done", "Mark done")),
        _ => None,
    }
}

/// One choice a task's assign control can name, already resolved to
/// `(person id, display name)` — a firm-side participant of this matter.
pub type AssigneeChoice = (String, String);

/// The Tasks tab: the matter's assignable work, with the create form and the
/// per-row assign and transition controls. A Task is deliberately not a
/// deadline — deadlines are docket obligations and stay on Overview.
///
/// Every write is a native-form POST to the matter's task handlers, which
/// re-ask the same authorization this page was rendered under; the controls
/// render only what the command layer would honour.
#[component]
pub fn TasksTab(
    code: String,
    csrf: String,
    tasks: Vec<TaskRow>,
    today: String,
    assignees: Vec<AssigneeChoice>,
    /// A lawyer turned this matter's tasks off its Google Calendar.
    #[props(default)]
    off_calendar: bool,
    /// The `?error=` flash a refused write redirected back with.
    #[props(default)]
    error: Option<String>,
) -> Element {
    let here = format!("/app/projects/{code}/tasks");
    let calendar_action = format!("{here}/calendar");
    let today_date = chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d").unwrap_or_default();
    let tomorrow = today_date + chrono::Days::new(1);
    let name_of = |row: &TaskRow| -> Option<String> {
        row.assignee_id
            .as_deref()
            .and_then(|id| {
                assignees
                    .iter()
                    .find(|(a, _)| a == id)
                    .map(|(_, n)| n.clone())
            })
            .or_else(|| row.assignee.clone())
    };
    let (done, open): (Vec<&TaskRow>, Vec<&TaskRow>) =
        tasks.iter().partition(|row| row.state == "done");
    rsx! {
        section { class: "lawyer-detail__section lawyer-detail__tasks",
            if let Some(error) = error {
                p { class: "nav-form-error", role: "alert", "{error}" }
            }
            div { class: "card",
                form { class: "filters", method: "post", action: "{here}", "aria-label": "Add a task",
                    style: "padding:12px 16px;margin:0;border-bottom:1px solid var(--rule)",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "return_to", value: "{here}" }
                    input { class: "nav-quick-add__title field", name: "title", placeholder: "Add a task and press Enter",
                        "aria-label": "Task title", style: "flex:1;min-width:200px", required: true }
                    select { class: "nav-quick-add__assignee field", name: "assignee_id", "aria-label": "Assignee", style: "width:auto",
                        option { value: "", "Unassigned" }
                        for (id, name) in assignees.iter() { option { value: "{id}", "{name}" } }
                    }
                    input { class: "nav-quick-add__due field", r#type: "date", name: "due_on", "aria-label": "Due date",
                        value: "{tomorrow}", style: "width:auto" }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "Add" }
                }
                if tasks.is_empty() {
                    div { class: "empty", "No tasks on this matter yet. Record hearings and filing dates under Deadlines." }
                }
                for row in open.iter() {
                    {open_row(row, &code, &csrf, &here, today_date, name_of(row), &assignees)}
                }
                if !done.is_empty() {
                    details {
                        summary { class: "day-label", style: "cursor:pointer", b { "Completed" } span { "{done.len()}" } }
                        for row in done.iter() {
                            div { class: "item done", id: "task-{row.id}", style: "grid-template-columns:22px minmax(0,1fr) auto",
                                span { class: "check on", "aria-hidden": "true" }
                                div { class: "what",
                                    b { "{row.title}" }
                                    if let Some(body) = row.body.as_ref() { p { "{body}" } }
                                    if let Some(resolution) = row.resolution.as_ref() {
                                        p { class: "task-resolution",
                                            span { class: "tag", "{outcome_label(&resolution.outcome)}" }
                                            " {resolution.explanation}"
                                        }
                                        if !resolution.evidence.is_empty() {
                                            ul { class: "task-resolution__evidence",
                                                for (kind, id) in resolution.evidence.iter() { li { "{kind} {id}" } }
                                            }
                                        }
                                    }
                                }
                                div { class: "end",
                                    if let Some(name) = name_of(row) {
                                        span { class: "avatars", span { class: "avatar sm", title: "{name}", "{crate::redesign::initials(&name)}" } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            form { class: "task-calendar small muted", method: "post", action: "{calendar_action}",
                style: "display:flex;gap:8px;align-items:center;margin:10px 2px",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                if off_calendar {
                    input { r#type: "hidden", name: "on", value: "1" }
                    span { "This matter’s tasks stay off its Google Calendar." }
                    button { class: "nav-btn", r#type: "submit", "Show them on the calendar" }
                } else {
                    input { r#type: "hidden", name: "on", value: "0" }
                    span { "Open tasks with a due date show on this matter’s Google Calendar as all-day items." }
                    button { class: "nav-btn", r#type: "submit", "Keep them off the calendar" }
                }
            }
            PromoteHandoff { code: code.clone(), csrf: csrf.clone() }
        }
    }
}

/// One open task (`taskList`'s row): the check that finishes it in place, the title with its state and date, and
/// at the end who holds it, the due tag and a menu with the carried-over Start and Assign.
fn open_row(
    row: &TaskRow,
    code: &str,
    csrf: &str,
    here: &str,
    today: chrono::NaiveDate,
    holder: Option<String>,
    assignees: &[AssigneeChoice],
) -> Element {
    let action = format!("/app/projects/{code}/tasks/{}/transition", row.id);
    let due = row
        .due_on
        .as_deref()
        .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    rsx! {
        div { class: "item", id: "task-{row.id}", style: "grid-template-columns:22px minmax(0,1fr) auto",
            {crate::workspace_agenda::check_off(&action, csrf, here, &row.title)}
            div { class: "what",
                b { "{row.title}" }
                span {
                    if row.state == "in_progress" { span { class: "tag amber", "{state_label(&row.state)}" } }
                    if let Some(cutoff) = &row.cutoff {
                        time { datetime: "{cutoff.to_rfc3339()}", {format!("{} Eastern", cutoff.format("%b %-d at %-I:%M %p"))} }
                    } else {
                        match due {
                            Some(date) => rsx! { "{date.format(\"%b %-d\")}" },
                            None => rsx! { "No due date" },
                        }
                    }
                }
                if let Some(body) = row.body.as_ref() { p { "{body}" } }
                if let Some(blocker) = row.blocker.as_ref() {
                    p { class: "task-blocker", strong { "Blocked: " } "{blocker.note}"
                        if let Some(next) = blocker.next_action.as_ref() { " · Next: {next}" }
                    }
                }
            }
            div { class: "end",
                if let Some(name) = holder {
                    span { class: "avatars", span { class: "avatar sm", title: "{name}", "{crate::redesign::initials(&name)}" } }
                }
                if let Some(date) = due { {crate::workspace_agenda::due_tag(today, date, false)} }
                details { class: "row-menu",
                    summary { class: "nav-btn nav-btn--ghost", "aria-label": "More for {row.title}", "\u{22ef}" }
                    div { class: "row-menu__body",
                        if let Some(("in_progress", label)) = next_state(&row.state) {
                            form { class: "lawyer-detail__inline-form", method: "post", action: "{action}",
                                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                input { r#type: "hidden", name: "next_state", value: "in_progress" }
                                button { class: "nav-btn nav-btn--secondary matter-task-transition", r#type: "submit",
                                    "aria-label": "{label}: {row.title}", "{label}" }
                            }
                        }
                        form { class: "lawyer-detail__inline-form", method: "post", action: "/app/projects/{code}/tasks/{row.id}/assign",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                            select { class: "nav-select matter-task-assignee", name: "assignee_id", "aria-label": "Assignee for {row.title}",
                                option { value: "", selected: row.assignee_id.is_none(), "Unassigned" }
                                for (id, name) in assignees.iter() {
                                    option { value: "{id}", selected: row.assignee_id.as_deref() == Some(id.as_str()), "{name}" }
                                }
                            }
                            button { class: "nav-btn nav-btn--secondary matter-task-assign", r#type: "submit", "Assign" }
                        }
                        if row.state == "in_progress" {
                            form { class: "lawyer-detail__inline-form matter-task-resolve", method: "post", action: "{action}",
                                "aria-label": "Complete {row.title} with a resolution",
                                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                input { r#type: "hidden", name: "next_state", value: "done" }
                                label { "Outcome"
                                    select { class: "nav-select", name: "outcome", required: true,
                                        for outcome in OUTCOMES { option { value: "{outcome}", "{outcome_label(outcome)}" } }
                                    }
                                }
                                label { "Explanation"
                                    input { class: "nav-input", name: "explanation", required: true, maxlength: "2000" }
                                }
                                label { "Evidence on this matter (kind:id per line)"
                                    textarea { class: "nav-input", name: "evidence", rows: "2",
                                        placeholder: "document:00000000-0000-0000-0000-000000000000" }
                                }
                                button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Complete with resolution" }
                            }
                        }
                        form { class: "lawyer-detail__inline-form matter-task-blocker", method: "post",
                            action: "/app/projects/{code}/tasks/{row.id}/blocker",
                            "aria-label": "Blocker for {row.title}",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                            label { "Blocked by"
                                input { class: "nav-input", name: "note", maxlength: "1000",
                                    value: row.blocker.as_ref().map(|b| b.note.clone()).unwrap_or_default() }
                            }
                            label { "Next action"
                                input { class: "nav-input", name: "next_action", maxlength: "500",
                                    value: row.blocker.as_ref().and_then(|b| b.next_action.clone()).unwrap_or_default() }
                            }
                            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Save blocker" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use std::collections::HashMap;
    use store::tasks::ProjectTask;
    use uuid::Uuid;

    fn a_task(state: store::tasks::TaskState, assignee_id: Option<Uuid>) -> ProjectTask {
        ProjectTask {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            title: "Serve the request for production".to_string(),
            body: None,
            state,
            assignee_id,
            deadline_id: None,
            due_at: None,
            due_on: Some(
                chrono::NaiveDate::from_ymd_opt(2026, 11, 9).expect("invariant: fixed date"),
            ),
            inserted_at: DateTime::default(),
            updated_at: DateTime::default(),
            filing: None,
            resolution: None,
            blocker: None,
        }
    }

    #[test]
    fn the_handoff_panel_separates_ready_work_from_resolved_history() {
        let rows = vec![
            HandoffRow {
                title: "Retry synthetic provisioning".into(),
                body: Some("Confirm the Calendar ID".into()),
                state: "ready_to_retry".into(),
                responsible_role: "admin".into(),
                updated_at: "2026-11-17T00:00:00Z".into(),
                sources: vec![(
                    "Deadline".into(),
                    "/app/projects/synthetic/deadlines#deadline-example".into(),
                )],
                ..Default::default()
            },
            HandoffRow {
                title: "Completed synthetic review".into(),
                state: "resolved".into(),
                updated_at: "2026-11-17T00:00:00Z".into(),
                ..Default::default()
            },
        ];
        let html = dioxus_ssr::render_element(rsx! {
            PendingHandoffs { rows }
        });
        assert!(html.contains("Ready to retry"));
        assert!(html.contains("Confirm the Calendar ID"));
        assert!(html.contains("/app/projects/synthetic/deadlines#deadline-example"));
        let (pending, history) = html.split_once("Resolved handoffs").unwrap();
        assert!(!pending.contains("Completed synthetic review"));
        assert!(history.contains("Completed synthetic review"));
    }

    #[test]
    fn rows_carry_the_stored_state_word_and_resolved_assignee_name() {
        let assignee = Uuid::max();
        let tasks = [
            a_task(store::tasks::TaskState::Todo, Some(assignee)),
            a_task(store::tasks::TaskState::Done, None),
        ];
        let names = HashMap::from([(assignee, "A. Rivera".to_string())]);

        let rows = super::task_rows(&tasks, &names);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].state, "todo");
        assert_eq!(rows[0].assignee.as_deref(), Some("A. Rivera"));
        assert_eq!(rows[0].due_on.as_deref(), Some("2026-11-09"));
        assert_eq!(rows[1].state, "done");
        assert_eq!(rows[1].assignee, None);
    }

    #[test]
    fn a_row_whose_assignee_is_not_in_the_directory_carries_no_name() {
        let departed = Uuid::nil();
        let tasks = [a_task(store::tasks::TaskState::InProgress, Some(departed))];

        let rows: Vec<TaskRow> = super::task_rows(&tasks, &HashMap::new());

        assert_eq!(rows[0].state, "in_progress");
        // The stored assignment survives a participant leaving the matter —
        // the row just renders an em dash until someone reassigns.
        assert_eq!(rows[0].assignee, None);
        assert_eq!(
            rows[0].assignee_id.as_deref(),
            Some("00000000-0000-0000-0000-000000000000")
        );
    }

    fn a_row(state: &str, assignee_id: Option<&str>) -> TaskRow {
        TaskRow {
            id: "00000000-0000-0000-0000-00000000aa00".to_string(),
            title: "Serve the request for production".to_string(),
            body: None,
            state: state.to_string(),
            assignee: assignee_id.map(str::to_string),
            assignee_id: assignee_id.map(str::to_string),
            due_on: Some("2026-11-09".to_string()),
            cutoff: None,
            resolution: None,
            blocker: None,
        }
    }

    #[test]
    fn the_human_labels_stay_off_the_wire_vocabulary() {
        assert_eq!(super::state_label("todo"), "To do");
        assert_eq!(super::state_label("in_progress"), "In progress");
        assert_eq!(super::state_label("done"), "Done");
    }

    #[test]
    fn done_has_no_forward_transition() {
        assert_eq!(super::next_state("todo"), Some(("in_progress", "Start")));
        assert_eq!(
            super::next_state("in_progress"),
            Some(("done", "Mark done"))
        );
        assert_eq!(super::next_state("done"), None);
    }

    fn tab(tasks: Vec<TaskRow>) -> String {
        dioxus_ssr::render_element(rsx! {
            TasksTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                today: "2026-11-16".to_string(),
                tasks,
                assignees: vec![(
                    "00000000-0000-0000-0000-0000000000aa".to_string(),
                    "A. Rivera".to_string(),
                )],
            }
        })
    }

    /// The calendar switch posts to the matter's own door and offers the opposite of where the tasks are now.
    #[test]
    fn the_tab_offers_the_calendar_switch_both_ways() {
        let html = tab(vec![]);
        assert!(
            html.contains(r#"action="/app/projects/acme/tasks/calendar""#),
            "{html}"
        );
        assert!(
            html.contains(r#"name="on" value="0""#) && html.contains("Keep them off the calendar"),
            "{html}"
        );
        let off = dioxus_ssr::render_element(rsx! {
            TasksTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                today: "2026-11-16".to_string(),
                tasks: vec![],
                assignees: vec![],
                off_calendar: true,
            }
        });
        assert!(
            off.contains(r#"name="on" value="1""#) && off.contains("Show them on the calendar"),
            "{off}"
        );
    }

    /// The prototype's `quickTask`: one line — title, who holds it, a due date (tomorrow unless changed) — posting
    /// to the matter's own task door and coming back to this tab.
    #[test]
    fn the_tab_leads_with_the_one_line_quick_add() {
        let html = tab(vec![]);
        crate::components::assert_forms_accessible(&html, "Project Tasks and handoff forms");
        let start = html
            .find(r#"aria-label="Add a task""#)
            .expect("the quick add");
        let form = &html[html[..start].rfind("<form").unwrap()..];
        let form = &form[..form.find("</form>").unwrap()];
        assert!(
            form.contains(r#"action="/app/projects/acme/tasks""#),
            "{form}"
        );
        assert!(
            form.contains(r#"name="title""#) && form.contains("Add a task and press Enter"),
            "{form}"
        );
        assert!(
            form.contains(r#"name="assignee_id""#) && form.contains("A. Rivera"),
            "{form}"
        );
        assert!(
            form.contains(r#"name="due_on""#) && form.contains(r#"value="2026-11-17""#),
            "{form}"
        );
        assert!(
            form.contains(r#"name="return_to" value="/app/projects/acme/tasks""#),
            "{form}"
        );
        assert!(html.contains("No tasks on this matter yet"), "{html}");
    }

    /// An open task checks off in place, with Undo, through the same form as Home and Tasks; a done task shows a
    /// filled check and folds under Completed.
    #[test]
    fn open_tasks_check_off_in_place_and_done_ones_fold_away() {
        let html = tab(vec![a_row("in_progress", None), a_row("done", None)]);
        assert!(html.contains(r#"action="/app/projects/acme/tasks/00000000-0000-0000-0000-00000000aa00/transition""#), "{html}");
        assert!(html.contains(r#"name="next_state" value="done""#), "{html}");
        assert!(html.contains(r#"name="finish" value="1""#), "{html}");
        assert!(html.contains(r#"data-return-here="true""#), "{html}");
        assert!(
            html.contains(r#"aria-label="Mark done: Serve the request for production""#),
            "{html}"
        );
        let (open, done) = html.split_once("Completed").expect("the completed fold");
        assert!(open.contains(">In progress</span>"), "{open}");
        assert!(
            done.contains(r#"class="item done""#) && done.contains("check on"),
            "{done}"
        );
    }

    /// Every carried-over row action stays: Start on a task not begun, and Assign on every open task, preselecting
    /// who holds it. An overdue task says so.
    #[test]
    fn rows_keep_start_and_assign() {
        let html = tab(vec![
            a_row("todo", None),
            a_row("in_progress", Some("00000000-0000-0000-0000-0000000000aa")),
        ]);
        assert_eq!(
            html.matches("matter-task-transition").count(),
            1,
            "one Start: {html}"
        );
        assert!(
            html.contains(r#"name="next_state" value="in_progress""#),
            "{html}"
        );
        assert_eq!(html.matches("matter-task-assign\"").count(), 2, "{html}");
        assert!(
            html.contains("Assignee for Serve the request for production"),
            "{html}"
        );
        assert!(
            html.contains(r#"value="00000000-0000-0000-0000-0000000000aa" selected=true"#),
            "{html}"
        );
        assert!(
            html.contains(r#"title="A. Rivera""#),
            "the holder's avatar: {html}"
        );
        assert!(html.contains("7d overdue"), "{html}");
    }

    /// A done task with a filed document and an open task waiting on a signer read back apart, and the in-progress
    /// row offers completion with a Resolution.
    #[test]
    fn resolutions_and_blockers_read_back_apart() {
        let mut done = a_row("done", None);
        done.id = "00000000-0000-0000-0000-00000000bb00".into();
        done.resolution = Some(ResolutionView {
            outcome: "completed".into(),
            explanation: "Filed and stamped.".into(),
            evidence: vec![(
                "document".into(),
                "00000000-0000-0000-0000-0000000000dd".into(),
            )],
        });
        let mut open = a_row("in_progress", None);
        open.blocker = Some(BlockerView {
            note: "Awaiting the client's signature.".into(),
            next_action: Some("Send the signer packet".into()),
        });
        let html = tab(vec![open, done]);
        crate::components::assert_forms_accessible(&html, "Task resolution and blocker forms");
        let (open, done) = html
            .split_once("Completed</b>")
            .expect("the completed fold");
        assert!(
            open.contains("Awaiting the client&#39;s signature."),
            "{open}"
        );
        assert!(open.contains("Next: Send the signer packet"), "{open}");
        assert!(
            open.contains(r#"name="outcome""#) && open.contains("Complete with resolution"),
            "{open}"
        );
        assert!(
            open.contains(
                r#"action="/app/projects/acme/tasks/00000000-0000-0000-0000-00000000aa00/blocker""#
            ),
            "{open}"
        );
        assert!(!open.contains("Filed and stamped."), "{open}");
        assert!(
            done.contains(">Completed</span> Filed and stamped."),
            "{done}"
        );
        assert!(
            done.contains("document 00000000-0000-0000-0000-0000000000dd"),
            "{done}"
        );
        assert!(!done.contains("Awaiting"), "{done}");
    }

    #[test]
    fn task_details_are_visible_without_hover_or_focus() {
        let mut row = a_row("todo", None);
        row.body = Some("Send the signed request to counsel.".to_string());
        let html = tab(vec![row]);
        assert!(
            html.contains(">Send the signed request to counsel.</p>"),
            "{html}"
        );
        assert!(!html.contains("title=\"Send the signed request"), "{html}");
    }

    #[test]
    fn a_refused_write_rides_back_as_the_error_flash() {
        let html = dioxus_ssr::render_element(rsx! {
            TasksTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                today: "2026-11-16".to_string(),
                tasks: vec![],
                assignees: vec![],
                error: Some("That task is not on this matter.".to_string()),
            }
        });

        assert!(
            html.contains(r#"role="alert""#),
            "the refusal must be announced: {html}"
        );
        assert!(html.contains("That task is not on this matter."), "{html}");
    }
}
