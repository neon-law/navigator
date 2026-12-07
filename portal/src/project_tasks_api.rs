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

/// Split a task body's optional `reminder_minutes` out of the raw JSON, leaving
/// the rest of the body for the caller to deserialize into its concrete input
/// struct (minutes before, at most five, up to four weeks; an empty list removes
/// them), checked before anything is written (Waleed, 2026-12-05).
///
/// This stays non-generic on purpose: deserializing user input through a
/// `DeserializeOwned` bound makes the deserializer opaque to analysis (CodeQL
/// alert #561), while each call site names the repo-defined struct it builds.
fn split_reminders(body: &mut serde_json::Value) -> Result<Option<Vec<i64>>, ApiError> {
    let invalid = |reason: String| ApiError::DeadlineInvalid(reason);
    match body
        .as_object_mut()
        .and_then(|o| o.remove("reminder_minutes"))
    {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => {
            let list: Vec<i64> = serde_json::from_value(value)
                .map_err(|_| invalid("reminder_minutes is a list of whole minutes".into()))?;
            store::reminders::clean(&list)
                .map(Some)
                .map_err(|reason| invalid(format!("reminder_minutes: {reason}")))
        }
    }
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
    Json(mut body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let reminders = split_reminders(&mut body)?;
    let input: tasks::NewProjectTask = serde_json::from_value(body)
        .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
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
    match tasks::find_by_id(&pg, task_id).await {
        Ok(row) if row.project_id == project_id => Ok(Json(row).into_response()),
        Ok(_) => Err(ApiError::NotFound),
        Err(e) => Ok(error(&e, "show", project_id, Some(task_id))),
    }
}

/// Edit the supplied Task details.
pub(crate) async fn update(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Json(mut body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let reminders = split_reminders(&mut body)?;
    let input: tasks::TaskUpdate = serde_json::from_value(body)
        .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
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
        match tasks::transition(&pg, task_id, actor_id, next).await {
            Ok(row) => {
                crate::deadlines_api::mirror_soon(project_id);
                Json(row).into_response()
            }
            Err(e) => error(&e, "transition", project_id, Some(task_id)),
        },
    )
}
