//! Assignable matter work: reads and commands over the PostgreSQL task store.
//!
//! Route admission is lawyer tier (the `LawyerSession`
//! extractor plus an embedded-Rego `route_allow` rule); the matter-scope
//! question is asked once through [`store::access::matter_viewer`], so a
//! caller with no firm-side participation row — a client, a clerk, an
//! unassigned lawyer, Owner and Admin included — gets the non-disclosing 404,
//! never a refusal.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::tasks;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

fn refused(status: StatusCode) -> Response {
    (
        status,
        Json(serde_json::json!({"error": "project_task_command_refused"})),
    )
        .into_response()
}

fn error(
    error: &tasks::ProjectTaskError,
    operation: &'static str,
    project_id: Uuid,
    task_id: Option<Uuid>,
) -> Response {
    let status = match error {
        tasks::ProjectTaskError::Invalid(_)
        | tasks::ProjectTaskError::Transition { .. }
        | tasks::ProjectTaskError::AssigneeNotParticipant => StatusCode::UNPROCESSABLE_ENTITY,
        tasks::ProjectTaskError::NotFound => StatusCode::NOT_FOUND,
        tasks::ProjectTaskError::EvidenceOutsideProject => StatusCode::FORBIDDEN,
        tasks::ProjectTaskError::Postgres(_) => StatusCode::SERVICE_UNAVAILABLE,
        tasks::ProjectTaskError::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    if status.is_server_error() {
        tracing::warn!(
            event = "project_task_operation_failed",
            operation,
            outcome = "store_error",
            project_id = %project_id,
            task_id = ?task_id,
            store_error = %error
        );
    }
    refused(status)
}

/// The matter surface's own question, asked once: `store::access` requires the
/// participation row of every tier (ENG-81), and Tasks are a firm-side
/// surface, so only the Lawyer and LawyerDri viewers pass. Everyone else —
/// including a client-side participant and an unassigned Owner — collapses to
/// the non-disclosing 404.
async fn ensure_firm_side(
    state: &ApiState,
    person_id: Option<Uuid>,
    role: store::persons::Role,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let viewer =
        store::access::matter_viewer(&state.application_store, person_id, role, project_id)
            .await
            .map_err(ApiError::Db)?;
    match viewer {
        Some(viewer) if viewer.is_firm_side() => Ok(()),
        _ => Err(ApiError::NotFound),
    }
}

async fn postgres(
    operation: &'static str,
    project_id: Uuid,
    task_id: Option<Uuid>,
) -> Result<store::postgres::PostgresDb, Response> {
    store::postgres::PostgresDb::from_env().await.map_err(|_| {
        tracing::warn!(
            event = "project_task_store_unavailable",
            operation,
            outcome = "unavailable",
            project_id = %project_id,
            task_id = ?task_id
        );
        refused(StatusCode::SERVICE_UNAVAILABLE)
    })
}

/// Open PostgreSQL for the authorized operation.
pub(crate) async fn prepared_store(
    _application_store: &store::application_store::ApplicationStore,
    operation: &'static str,
    project_id: Uuid,
    task_id: Option<Uuid>,
) -> Result<store::postgres::PostgresDb, Response> {
    postgres(operation, project_id, task_id).await
}

/// A new task as the API takes it: the task's fields and its optional `reminder_minutes` (minutes before, at most
/// five, up to four weeks; an empty list removes them), checked before anything is written (Waleed, 2026-12-05).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateTaskRequest {
    title: String,
    body: Option<String>,
    assignee_id: Option<Uuid>,
    due_on: Option<chrono::NaiveDate>,
    filing: Option<store::project_deadlines::FilingRecord>,
    reminder_minutes: Option<Vec<i64>>,
}

impl CreateTaskRequest {
    fn split(self) -> Result<(tasks::NewProjectTask, Option<Vec<i64>>), ApiError> {
        let reminders = checked_reminders(self.reminder_minutes)?;
        let input = tasks::NewProjectTask {
            title: self.title,
            body: self.body,
            assignee_id: self.assignee_id,
            due_on: self.due_on,
            filing: checked_filing(self.filing)?,
        };
        Ok((input, reminders))
    }
}

/// A task edit as the API takes it; `reminder_minutes` as on [`CreateTaskRequest`], where omitted or `null` leaves
/// the reminders as they are.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTaskRequest {
    title: Option<String>,
    body: Option<String>,
    due_on: Option<chrono::NaiveDate>,
    /// `null` clears the filing record.
    #[serde(default, deserialize_with = "crate::deadlines_api::present")]
    #[allow(clippy::option_option)]
    filing: Option<Option<store::project_deadlines::FilingRecord>>,
    reminder_minutes: Option<Vec<i64>>,
}

impl UpdateTaskRequest {
    fn split(self) -> Result<(tasks::TaskUpdate, Option<Vec<i64>>), ApiError> {
        let reminders = checked_reminders(self.reminder_minutes)?;
        let input = tasks::TaskUpdate {
            title: self.title,
            body: self.body,
            due_on: self.due_on,
            filing: self.filing.map(checked_filing).transpose()?,
        };
        Ok((input, reminders))
    }
}

/// A filing record the API was given, refused with the allowed systems named before anything is written.
fn checked_filing(
    filing: Option<store::project_deadlines::FilingRecord>,
) -> Result<Option<store::project_deadlines::FilingRecord>, ApiError> {
    filing
        .map(store::project_deadlines::FilingRecord::validate)
        .transpose()
        .map_err(|reason| ApiError::DeadlineInvalid(format!("filing: {reason}")))
}

/// A reminder list the API was given, cleaned and checked before anything is written.
fn checked_reminders(minutes: Option<Vec<i64>>) -> Result<Option<Vec<i64>>, ApiError> {
    minutes
        .map(|list| {
            store::reminders::clean(&list)
                .map_err(|reason| ApiError::DeadlineInvalid(format!("reminder_minutes: {reason}")))
        })
        .transpose()
}

/// Save the task's reminders and answer the row with them.
async fn saved_with_reminders(
    pg: &store::postgres::PostgresDb,
    row: tasks::ProjectTask,
    reminders: Option<Vec<i64>>,
    actor: Uuid,
) -> Result<serde_json::Value, ApiError> {
    if let Some(list) = &reminders {
        store::reminders::set_for_task(pg, row.id, list, Some(actor))
            .await
            .map_err(ApiError::DeadlineInvalid)?;
    }
    let reminders = store::reminders::for_task(pg, row.id)
        .await
        .unwrap_or_default();
    let mut value = serde_json::to_value(&row).map_err(|error| ApiError::Db(error.to_string()))?;
    value["reminder_minutes"] = serde_json::json!(reminders);
    Ok(value)
}

/// `GET /app/api/projects/{id}/tasks` — the matter's Tasks tab rows.
pub(crate) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match postgres("list", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    match tasks::list_for_project(&pg, project_id).await {
        Ok(rows) => Ok(Json(serde_json::json!({"tasks": rows})).into_response()),
        Err(e) => Ok(error(&e, "list", project_id, None)),
    }
}

/// `POST /app/api/projects/{id}/tasks` — open a Task in the `todo` state.
pub(crate) async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
    Json(request): Json<CreateTaskRequest>,
) -> Result<Response, ApiError> {
    let (input, reminders) = request.split()?;
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match prepared_store(&state.application_store, "create", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    match tasks::create(&pg, project_id, actor_id, &input).await {
        Ok(row) => {
            let row = saved_with_reminders(&pg, row, reminders, actor_id).await?;
            crate::deadlines_api::mirror_soon(project_id);
            Ok((StatusCode::CREATED, Json(row)).into_response())
        }
        Err(e) => Ok(error(&e, "create", project_id, None)),
    }
}

/// Read one Task in the requested Project.
pub(crate) async fn show(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match postgres("show", project_id, Some(task_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let row = match tasks::find_by_id(&pg, task_id).await {
        Ok(row) if row.project_id == project_id => row,
        Ok(_) => return Err(ApiError::NotFound),
        Err(e) => return Ok(error(&e, "show", project_id, Some(task_id))),
    };
    // The detail read carries the Task's history, so a corrected or withdrawn Resolution stays visible.
    let history = match tasks::list_events(&pg, task_id).await {
        Ok(events) => events,
        Err(e) => return Ok(error(&e, "show", project_id, Some(task_id))),
    };
    let mut value = serde_json::to_value(&row).map_err(|error| ApiError::Db(error.to_string()))?;
    value["history"] =
        serde_json::to_value(history).map_err(|error| ApiError::Db(error.to_string()))?;
    Ok(Json(value).into_response())
}

/// Edit the supplied Task details.
pub(crate) async fn update(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<UpdateTaskRequest>,
) -> Result<Response, ApiError> {
    let (input, reminders) = request.split()?;
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match prepared_store(
        &state.application_store,
        "update",
        project_id,
        Some(task_id),
    )
    .await
    {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    match tasks::update(&pg, project_id, task_id, actor_id, &input).await {
        Ok(row) => {
            let row = saved_with_reminders(&pg, row, reminders, actor_id).await?;
            crate::deadlines_api::mirror_soon(project_id);
            Ok(Json(row).into_response())
        }
        Err(e) => Ok(error(&e, "update", project_id, Some(task_id))),
    }
}

/// Remove one Task from all working views while retaining its audit record.
pub(crate) async fn delete(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match prepared_store(
        &state.application_store,
        "delete",
        project_id,
        Some(task_id),
    )
    .await
    {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    match tasks::delete(&pg, project_id, task_id, actor_id).await {
        Ok(()) => {
            crate::deadlines_api::mirror_soon(project_id);
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Err(e) => Ok(error(&e, "delete", project_id, Some(task_id))),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssignInput {
    assignee_id: Option<Uuid>,
}

/// `POST /app/api/projects/{id}/tasks/{task_id}/assign` — set or clear the
/// assignee. `None` clears; repeating the current assignee is a no-op.
pub(crate) async fn assign(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<AssignInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match prepared_store(
        &state.application_store,
        "assign",
        project_id,
        Some(task_id),
    )
    .await
    {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let task = match tasks::find_by_id(&pg, task_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "assign", project_id, Some(task_id))),
    };
    if task.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    Ok(
        match tasks::assign(&pg, task_id, actor_id, input.assignee_id).await {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "assign", project_id, Some(task_id)),
        },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransitionInput {
    state: String,
    /// Why the Task is done and the same-Project evidence for it; only with `state: "done"`.
    #[serde(default)]
    resolution: Option<tasks::ResolutionInput>,
}

/// The stored word is the wire word: the task store's vocabulary is
/// `todo` → `in_progress` → `done`, and the API never invents a second one.
fn parse_state(raw: &str) -> Option<tasks::TaskState> {
    match raw {
        "todo" => Some(tasks::TaskState::Todo),
        "in_progress" => Some(tasks::TaskState::InProgress),
        "done" => Some(tasks::TaskState::Done),
        _ => None,
    }
}

/// `POST /app/api/projects/{id}/tasks/{task_id}/transition` — move a Task one
/// step forward. Done is a transition, never a delete.
pub(crate) async fn transition(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<TransitionInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match prepared_store(
        &state.application_store,
        "transition",
        project_id,
        Some(task_id),
    )
    .await
    {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let task = match tasks::find_by_id(&pg, task_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "transition", project_id, Some(task_id))),
    };
    if task.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    let Some(next) = parse_state(&input.state) else {
        return Ok(refused(StatusCode::UNPROCESSABLE_ENTITY));
    };
    Ok(
        match tasks::transition_with_resolution(
            &pg,
            task_id,
            actor_id,
            next,
            input.resolution.as_ref(),
        )
        .await
        {
            Ok(row) => {
                crate::deadlines_api::mirror_soon(project_id);
                Json(row).into_response()
            }
            Err(e) => error(&e, "transition", project_id, Some(task_id)),
        },
    )
}

/// `POST /app/api/projects/{id}/tasks/{task_id}/resolution` — correct a done Task's Resolution. The Task's history
/// keeps the Resolution this one replaces.
pub(crate) async fn resolution(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<tasks::ResolutionInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match postgres("resolution", project_id, Some(task_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(
        match tasks::record_resolution(&pg, project_id, task_id, actor_id, &input).await {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "resolution", project_id, Some(task_id)),
        },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockerRequest {
    /// `null` clears the note.
    blocker: Option<tasks::BlockerInput>,
}

/// `POST /app/api/projects/{id}/tasks/{task_id}/blocker` — record or clear what blocks an open Task and the next
/// action. The state and due date stay as they are.
pub(crate) async fn blocker(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<BlockerRequest>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_firm_side(&state, session.person_id, session.role, project_id).await?;
    let pg = match postgres("blocker", project_id, Some(task_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(
        match tasks::set_blocker(&pg, project_id, task_id, actor_id, input.blocker.as_ref()).await {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "blocker", project_id, Some(task_id)),
        },
    )
}

#[cfg(test)]
mod request_tests {
    use super::*;

    fn parse<T: serde::de::DeserializeOwned>(
        body: serde_json::Value,
    ) -> Result<T, serde_json::Error> {
        serde_json::from_value(body)
    }

    #[test]
    fn a_new_task_carries_its_reminders_cleaned_beside_its_fields() {
        let request: CreateTaskRequest = parse(
            serde_json::json!({"title": "File the answer", "reminder_minutes": [60, 1440, 60]}),
        )
        .unwrap();
        let (input, reminders) = request.split().unwrap();
        assert_eq!(input.title, "File the answer");
        assert_eq!(
            reminders,
            Some(store::reminders::clean(&[60, 1440]).unwrap())
        );
    }

    #[test]
    fn an_edit_without_reminders_leaves_them_alone_and_null_means_the_same() {
        for body in [
            serde_json::json!({"title": "Renamed"}),
            serde_json::json!({"reminder_minutes": null}),
        ] {
            let (_, reminders) = parse::<UpdateTaskRequest>(body).unwrap().split().unwrap();
            assert_eq!(reminders, None);
        }
        let (_, cleared) = parse::<UpdateTaskRequest>(serde_json::json!({"reminder_minutes": []}))
            .unwrap()
            .split()
            .unwrap();
        assert_eq!(cleared, Some(Vec::new()));
    }

    #[test]
    fn reminders_out_of_reach_and_unknown_fields_are_refused() {
        let far: CreateTaskRequest =
            parse(serde_json::json!({"title": "t", "reminder_minutes": [i64::MAX]})).unwrap();
        assert!(far.split().is_err());
        assert!(
            parse::<CreateTaskRequest>(serde_json::json!({"title": "t", "state": "done"})).is_err()
        );
        assert!(parse::<UpdateTaskRequest>(serde_json::json!({"assignee_id": null})).is_err());
        assert!(parse::<CreateTaskRequest>(
            serde_json::json!({"title": "t", "reminder_minutes": ["soon"]})
        )
        .is_err());
    }
}
