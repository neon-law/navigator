//! Native-form write doors for the matter dashboard's Tasks tab — the
//! browser half of the task commands, beside the JSON API in
//! [`crate::project_tasks_api`].
//!
//! The dashboard is a native-form surface: the Tasks tab's create, assign,
//! and transition controls POST here, and every handler redirects (303) back
//! to the Tasks tab (`/app/projects/{code}/tasks`), with an `?error=` flash when a command is refused. The
//! authorization, mirroring, and store commands are the JSON door's own —
//! both doors call the same `prepared_store`, so the two entry points cannot
//! drift. The flash copy refuses in the user's vocabulary: never the wire's
//! `TaskState` words, a forbidden UUID, or a store variant name.
use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;

use crate::admin::{encode_query_value, not_found_response};
use crate::session::SessionData;

/// Back to the tab the write came from, success or refusal alike — the flash
/// parameter carries the outcome.
fn back_to_tasks(code: &str, flash: Option<&str>) -> Response {
    let mut url = webapp::sections::page::MatterTab::Tasks.href(code);
    if let Some(flash) = flash {
        url.push_str("?error=");
        url.push_str(&encode_query_value(flash));
    }
    Redirect::to(&url).into_response()
}

/// The create form on the Tasks tab: a title, an optional body, an optional
/// assignee chosen from the matter's own participants, and an optional due
/// date. The CSRF token travels with the form but is consumed by the session
/// middleware before this handler sees it, so it is not a field here.
#[derive(Deserialize)]
pub(crate) struct TaskCreateForm {
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: String,
    #[serde(default)]
    pub(crate) assignee_id: String,
    #[serde(default)]
    pub(crate) due_on: String,
    pub(crate) reviewed_handoff: Option<String>,
    pub(crate) responsible_role: Option<String>,
    pub(crate) retry_on_release: Option<String>,
    pub(crate) communication_id: Option<String>,
    pub(crate) deadline_id: Option<String>,
    pub(crate) issue: Option<String>,
    /// The Tasks page's quick-add names its matter here; it wins over the path's, and the same access check runs on
    /// it.
    #[serde(default)]
    pub(crate) matter: String,
    /// Where to go back to instead of the matter's Tasks tab: a workspace page or a page of a matter, never another
    /// origin (`webapp::workspace_agenda::return_path`).
    #[serde(default)]
    pub(crate) return_to: String,
}

/// Back to `return_to` when it is a page Navigator may return to, else to the matter's Tasks tab.
fn back_from_create(code: &str, return_to: &str, flash: Option<&str>) -> Response {
    let Some(page) = webapp::workspace_agenda::return_path(return_to).filter(|p| !p.is_empty())
    else {
        return back_to_tasks(code, flash);
    };
    crate::project_billing_forms::back_to_page(page, None, flash)
}

/// `POST /app/projects/{code}/tasks` — create a task from the tab's form.
/// An empty assignee or due date means "none"; a malformed date or a title
/// that is only whitespace comes back as a flash, not a 500.
pub(crate) async fn create(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TaskCreateForm>,
) -> Response {
    let code = match input.matter.trim() {
        "" => code,
        chosen => chosen.to_owned(),
    };
    let return_to = input.return_to.clone();
    let back_to_tasks = |code: &str, flash: Option<&str>| back_from_create(code, &return_to, flash);
    let (project, person_id) =
        match firm_side_matter(&application_store, session.as_ref(), &code).await {
            Ok(admitted) => admitted,
            Err(refused) => return refused,
        };

    if !input.matter.trim().is_empty() {
        match store::projects::active_project_ids(std::slice::from_ref(&project)).await {
            Ok(active) if !active.is_empty() => {}
            Ok(_) => return back_to_tasks(&code, Some("Choose an active matter.")),
            Err(_) => {
                return back_to_tasks(&code, Some("The matter could not be verified. Try again."))
            }
        }
    }
    let title = input.title.trim().to_string();
    let body = input.body.trim().to_string();
    let Ok(assignee_id) = parse_assignee(&input.assignee_id) else {
        return back_to_tasks(&code, Some("Choose a participant from the assignee list."));
    };
    let due_on = parse_due_on(&input.due_on);
    if title.is_empty() {
        return back_to_tasks(&code, Some("Give the task a title."));
    }
    if !input.due_on.trim().is_empty() && due_on.is_none() {
        return back_to_tasks(
            &code,
            Some("Enter the due date as a calendar date, or leave it empty."),
        );
    }

    let Ok(pg) =
        crate::project_tasks_api::prepared_store(&application_store, "create", project.id, None)
            .await
    else {
        return back_to_tasks(
            &code,
            Some("The task store is unavailable right now — try again shortly."),
        );
    };
    let task = store::tasks::NewProjectTask {
        title,
        body: (!body.is_empty()).then_some(body),
        assignee_id,
        due_on,
        filing: None,
    };
    let result = match handoff_from_form(input) {
        Ok(Some(_)) if task.body.is_none() => {
            return back_to_tasks(&code, Some("Enter the reviewed handoff note."));
        }
        Ok(Some(handoff)) => {
            store::task_handoffs::create(
                &application_store,
                &pg,
                project.id,
                person_id,
                &task,
                &handoff,
            )
            .await
        }
        Ok(None) => store::tasks::create(&pg, project.id, person_id, &task).await,
        Err(message) => return back_to_tasks(&code, Some(message)),
    };
    match result {
        Ok(created) => {
            crate::deadlines_api::mirror_soon(created.project_id);
            back_to_tasks(&code, None)
        }
        Err(e) => back_to_tasks(&code, Some(&flash_for(&e))),
    }
}

fn handoff_from_form(
    input: TaskCreateForm,
) -> Result<Option<store::task_handoffs::Handoff>, &'static str> {
    fn optional(raw: Option<String>) -> Option<String> {
        raw.map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }
    fn source_id(raw: Option<String>) -> Result<Option<Uuid>, &'static str> {
        optional(raw)
            .map(|id| id.parse().map_err(|_| "Enter a valid source ID."))
            .transpose()
    }

    let Some(role) = input.responsible_role else {
        return if input.reviewed_handoff.is_some() {
            Err("Choose the role responsible for this handoff.")
        } else {
            Ok(None)
        };
    };
    if input.reviewed_handoff.as_deref() != Some("yes") {
        return Err("Review the handoff for this Project before saving it.");
    }
    Ok(Some(store::task_handoffs::Handoff {
        responsible_role: role,
        retry_on_release: optional(input.retry_on_release),
        communication_id: source_id(input.communication_id)?,
        deadline_id: source_id(input.deadline_id)?,
        issue: optional(input.issue),
    }))
}

/// The row action's assign control: names the person the task now belongs
/// to. An empty choice clears the assignment.
#[derive(Deserialize)]
pub(crate) struct TaskAssignForm {
    #[serde(default)]
    pub(crate) assignee_id: String,
}

/// `POST /app/projects/{code}/tasks/{task_id}/assign` — set or clear the
/// task's assignee.
pub(crate) async fn assign(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, task_id)): Path<(String, Uuid)>,
    Form(input): Form<TaskAssignForm>,
) -> Response {
    let gate = match row_action_gate(
        &application_store,
        session.as_ref(),
        &code,
        "assign",
        task_id,
    )
    .await
    {
        Ok(gate) => gate,
        Err(response) => return response,
    };
    let Ok(assignee_id) = parse_assignee(&input.assignee_id) else {
        return back_to_tasks(&code, Some("Choose a participant from the assignee list."));
    };
    match store::tasks::assign(&gate.pg, task_id, gate.person_id, assignee_id).await {
        Ok(_) => back_to_tasks(&code, None),
        Err(e) => back_to_tasks(&code, Some(&flash_for(&e))),
    }
}

/// The row action's transition control: the one forward move the task's
/// current state offers.
#[derive(Deserialize)]
pub(crate) struct TaskTransitionForm {
    #[serde(default)]
    pub(crate) next_state: String,
    /// The page to return to: Home's agenda, when the task was checked off there. Nothing else is honored.
    #[serde(default)]
    pub(crate) return_to: Option<String>,
    /// Home's check-off: finish the task from wherever it is, one recorded step at a time.
    #[serde(default)]
    pub(crate) finish: Option<String>,
    /// The proposed Resolution's outcome word; empty completes the task without one.
    #[serde(default)]
    pub(crate) outcome: String,
    #[serde(default)]
    pub(crate) explanation: String,
    /// One `kind:id` evidence link per line, each a record on this matter.
    #[serde(default)]
    pub(crate) evidence: String,
}

/// The Resolution the completion form proposed, or `None` when it named no outcome.
fn resolution_from_form(
    input: &TaskTransitionForm,
) -> Result<Option<store::tasks::ResolutionInput>, &'static str> {
    let outcome = input.outcome.trim();
    if outcome.is_empty() {
        return Ok(None);
    }
    let outcome =
        store::tasks::TaskOutcome::parse(outcome).ok_or("Choose an outcome from the list.")?;
    let evidence = input
        .evidence
        .split(['\n', ','])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (kind, id) = line.split_once(':').ok_or(EVIDENCE_FORMAT)?;
            Ok(store::tasks::EvidenceLink {
                kind: store::tasks::EvidenceKind::parse(kind.trim()).ok_or(EVIDENCE_FORMAT)?,
                id: id.trim().parse().map_err(|_| EVIDENCE_FORMAT)?,
            })
        })
        .collect::<Result<_, &'static str>>()?;
    Ok(Some(store::tasks::ResolutionInput {
        outcome,
        explanation: input.explanation.clone(),
        evidence,
    }))
}

const EVIDENCE_FORMAT: &str =
    "Enter each piece of evidence as document, notation, deadline, or communication, a colon, and its ID.";

/// `POST /app/projects/{code}/tasks/{task_id}/transition` — move the task to
/// the state the row action posted.
pub(crate) async fn transition(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, task_id)): Path<(String, Uuid)>,
    Form(input): Form<TaskTransitionForm>,
) -> Response {
    let gate = match row_action_gate(
        &application_store,
        session.as_ref(),
        &code,
        "transition",
        task_id,
    )
    .await
    {
        Ok(gate) => gate,
        Err(response) => return response,
    };
    // The row actions only ever offer a forward move, so the posted state is
    // one of the two targets; `todo` is never one — there is no move back.
    let next = match input.next_state.trim() {
        "in_progress" => store::tasks::TaskState::InProgress,
        "done" => store::tasks::TaskState::Done,
        _ => {
            return back_to_tasks(
                &code,
                Some("That task state is not one this dashboard offers."),
            );
        }
    };
    // Back to whichever page the task was checked off on: Home, Calendar, Deadlines, Tasks or a matter page.
    let home = input
        .return_to
        .as_deref()
        .and_then(webapp::workspace_agenda::return_path)
        .map(str::to_owned);
    let resolution = match resolution_from_form(&input) {
        Ok(resolution) => resolution,
        Err(message) => return back_to_tasks(&code, Some(message)),
    };
    let mut result = store::tasks::transition_with_resolution(
        &gate.pg,
        task_id,
        gate.person_id,
        next,
        resolution.as_ref(),
    )
    .await;
    // A check-off on a task not yet started takes both steps, to do → in progress → done; each is audited.
    if input.finish.is_some()
        && matches!(next, store::tasks::TaskState::Done)
        && matches!(
            result,
            Err(store::tasks::ProjectTaskError::Transition { from: "todo", .. })
        )
    {
        result = match store::tasks::transition(
            &gate.pg,
            task_id,
            gate.person_id,
            store::tasks::TaskState::InProgress,
        )
        .await
        {
            Ok(_) => {
                store::tasks::transition_with_resolution(
                    &gate.pg,
                    task_id,
                    gate.person_id,
                    next,
                    resolution.as_ref(),
                )
                .await
            }
            Err(e) => Err(e),
        };
    }
    if let Ok(task) = &result {
        crate::deadlines_api::mirror_soon(task.project_id);
    }
    match (result, home) {
        (Ok(_), Some(home)) => Redirect::to(&home).into_response(),
        (Ok(_), None) => back_to_tasks(&code, None),
        (Err(e), _) => back_to_tasks(&code, Some(&flash_for(&e))),
    }
}

/// The row menu's blocker note: what still stands in the way and the next action. An empty note clears it.
#[derive(Deserialize)]
pub(crate) struct TaskBlockerForm {
    #[serde(default)]
    pub(crate) note: String,
    #[serde(default)]
    pub(crate) next_action: String,
}

/// `POST /app/projects/{code}/tasks/{task_id}/blocker` — record or clear an open task's blocker note, leaving its
/// state and due date alone.
pub(crate) async fn blocker(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, task_id)): Path<(String, Uuid)>,
    Form(input): Form<TaskBlockerForm>,
) -> Response {
    let gate = match row_action_gate(
        &application_store,
        session.as_ref(),
        &code,
        "blocker",
        task_id,
    )
    .await
    {
        Ok(gate) => gate,
        Err(response) => return response,
    };
    let note = (!input.note.trim().is_empty()).then_some(store::tasks::BlockerInput {
        note: input.note,
        next_action: Some(input.next_action),
    });
    match store::tasks::set_blocker(
        &gate.pg,
        gate.project_id,
        task_id,
        gate.person_id,
        note.as_ref(),
    )
    .await
    {
        Ok(_) => back_to_tasks(&code, None),
        Err(e) => back_to_tasks(&code, Some(&flash_for(&e))),
    }
}

/// `POST /app/projects/{code}/tasks/{task_id}/undo` — the check-off toast's Undo: put the task back where it stood,
/// if the same person checked it off in the last few minutes. Answers 204 on success and 409 when the window has
/// passed, for the page's script; there is no page to return to.
/// The Tasks tab's calendar switch: whether this matter's open, dated tasks show on its Google Calendar
/// (Waleed, 2026-12-05). They do unless a lawyer turns them off; the mirror applies the change at once.
#[derive(Deserialize)]
pub(crate) struct TaskCalendarForm {
    #[serde(default)]
    on: String,
}

/// `POST /app/projects/{code}/tasks/calendar`
pub(crate) async fn calendar(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TaskCalendarForm>,
) -> Response {
    let (project, person_id) =
        match firm_side_matter(&application_store, session.as_ref(), &code).await {
            Ok(admitted) => admitted,
            Err(refused) => return refused,
        };
    let on = input.on == "1";
    let saved = match store::postgres::PostgresDb::from_env().await {
        Ok(pg) => store::task_calendar::set_on_calendar(&pg, project.id, on, Some(person_id))
            .await
            .is_ok(),
        Err(_) => false,
    };
    if !saved {
        return back_to_tasks(
            &code,
            Some("The calendar setting could not be saved right now — try again shortly."),
        );
    }
    crate::deadlines_api::mirror_soon(project.id);
    back_to_tasks(&code, None)
}

pub(crate) async fn undo(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, task_id)): Path<(String, Uuid)>,
) -> Response {
    let gate = match row_action_gate(
        &application_store,
        session.as_ref(),
        &code,
        "transition",
        task_id,
    )
    .await
    {
        Ok(gate) => gate,
        Err(response) => return response,
    };
    match store::tasks::undo_done(&gate.pg, task_id, gate.person_id).await {
        Ok(task) => {
            crate::deadlines_api::mirror_soon(task.project_id);
            axum::http::StatusCode::NO_CONTENT.into_response()
        }
        Err(store::tasks::ProjectTaskError::Invalid(message)) => {
            (axum::http::StatusCode::CONFLICT, message).into_response()
        }
        Err(error) => (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            flash_for(&error),
        )
            .into_response(),
    }
}

/// What the row-action doors share once the preamble passes: the acting
/// person and the prepared task store — mirrored for this matter's project.
struct RowActionGate {
    person_id: Uuid,
    project_id: Uuid,
    pg: store::postgres::PostgresDb,
}

/// The admission every matter form door shares: a signed-in, lawyer-tier, firm-side viewer of the matter named by
/// `code`. Every refusal is the same non-disclosing 404 an off-matter lawyer gets.
pub(crate) async fn firm_side_matter(
    application_store: &store::application_store::ApplicationStore,
    session: Option<&Extension<SessionData>>,
    code: &str,
) -> Result<(store::projects::Project, Uuid), Response> {
    let Some(Extension(session)) = session else {
        return Err(not_found_response());
    };
    let Some(person_id) = session.person_id else {
        return Err(not_found_response());
    };
    let Some(project) = store::projects::find_by_code(application_store, code)
        .await
        .ok()
        .flatten()
    else {
        return Err(not_found_response());
    };
    if !crate::admin::is_lawyer_tier(Some(session)) {
        return Err(not_found_response());
    }
    // The JSON door's own admission, verbatim: a firm-side viewer of this
    // matter or the non-disclosing 404.
    let viewer = store::access::matter_viewer(
        application_store,
        session.person_id,
        session.role,
        project.id,
    )
    .await
    .ok()
    .flatten();
    match viewer {
        Some(viewer) if viewer.is_firm_side() => {}
        _ => return Err(not_found_response()),
    }
    Ok((project, person_id))
}

/// The shared preamble of the two row-action doors — session, matter gate,
/// firm side, prepared store. Every refusal is the same 404 an off-matter
/// lawyer already gets.
async fn row_action_gate(
    application_store: &store::application_store::ApplicationStore,
    session: Option<&Extension<SessionData>>,
    code: &str,
    operation: &'static str,
    task_id: Uuid,
) -> Result<RowActionGate, Response> {
    let (project, person_id) = firm_side_matter(application_store, session, code).await?;
    let Ok(pg) = crate::project_tasks_api::prepared_store(
        application_store,
        operation,
        project.id,
        Some(task_id),
    )
    .await
    else {
        return Err(back_to_tasks(
            code,
            Some("The task store is unavailable right now — try again shortly."),
        ));
    };
    match store::tasks::find_by_id(&pg, task_id).await {
        Ok(task) if task.project_id == project.id => {}
        Ok(_) | Err(store::tasks::ProjectTaskError::NotFound) => {
            return Err(not_found_response());
        }
        Err(error) => return Err(back_to_tasks(code, Some(&flash_for(&error)))),
    }
    Ok(RowActionGate {
        person_id,
        project_id: project.id,
        pg,
    })
}

/// An empty choice means "none"; anything else must parse as the UUID the
/// store will check against the participation ledger.
fn parse_assignee(raw: &str) -> Result<Option<Uuid>, uuid::Error> {
    let raw = raw.trim();
    if raw.is_empty() {
        Ok(None)
    } else {
        Uuid::parse_str(raw).map(Some)
    }
}

/// A due date arrives as the date input's `YYYY-MM-DD`; anything else is a
/// refusal the handler turns into a flash.
fn parse_due_on(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    (!raw.is_empty())
        .then(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok())
        .flatten()
}

/// The store's typed refusals, rendered as flash copy in the user's
/// vocabulary — never a variant name, never the wire's `TaskState` words.
fn flash_for(error: &store::tasks::ProjectTaskError) -> String {
    use store::tasks::ProjectTaskError;
    match error {
        ProjectTaskError::NotFound => "That task is not on this matter.".to_string(),
        ProjectTaskError::AssigneeNotParticipant => {
            "The person you chose is not a participant on this matter, so they cannot hold the task."
                .to_string()
        }
        ProjectTaskError::Transition { .. } => {
            "That task cannot move there — reload the tab and use the action it now offers."
                .to_string()
        }
        ProjectTaskError::Invalid("title") => {
            "Give the task a title of at most 300 bytes.".to_string()
        }
        ProjectTaskError::Invalid("body") => {
            "Keep task details within 2000 bytes, or leave them empty.".to_string()
        }
        ProjectTaskError::Invalid("explanation") => {
            "Explain the outcome in at most 2000 bytes.".to_string()
        }
        ProjectTaskError::Invalid("blocker" | "next action") => {
            "Keep the blocker note within 1000 bytes and the next action within 500.".to_string()
        }
        ProjectTaskError::EvidenceOutsideProject => {
            "Every piece of evidence must be a record on this matter.".to_string()
        }
        ProjectTaskError::Invalid(_) => {
            "Check the task fields and submit the form again.".to_string()
        }
        ProjectTaskError::Database(_) | ProjectTaskError::Postgres(_) => {
            "The task store is unavailable right now — try again shortly.".to_string()
        }
    }
}

#[cfg(test)]
#[path = "project_tasks_forms_tests.rs"]
mod tests;
