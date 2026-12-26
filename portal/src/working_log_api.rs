//! Working Log API doors.
//!
//! Exposes the append-only, privileged, firm-internal
//! [Working Log](../../docs/glossary/working-log.md) for a Project:
//! `GET /app/api/projects/{id}/working-log` reads entries newest-first (optionally
//! bounded by `?last=N`) and `POST /app/api/projects/{id}/working-log` prepends a
//! new entry. There is no edit or delete route. Authorization requires a
//! [`LawyerSession`] with firm-side participation in the Project; clients and
//! non-participants never see or write entries.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use store::firms::FirmMembership;
use store::persons::Role;
use store::working_log::{WorkingLogEntry, WorkingLogError};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkingLogQuery {
    last: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppendWorkingLogRequest {
    body: String,
}

async fn require_firm_participant(
    state: &ApiState,
    person_id: Option<Uuid>,
    role: Role,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let actor = person_id.ok_or(ApiError::NotFound)?;
    let db = &state.application_store;
    let project = store::projects::find_by_id(db, project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .ok_or(ApiError::NotFound)?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    let membership = store::firms::membership_for_person(db, actor, firm)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    if !membership.is_some_and(|entry| {
        matches!(
            entry.membership,
            FirmMembership::Lawyer | FirmMembership::Admin
        )
    }) {
        return Err(ApiError::NotFound);
    }
    let viewer = store::access::matter_viewer(db, Some(actor), role, project_id)
        .await
        .map_err(ApiError::Db)?;
    if viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

fn map_error(error: WorkingLogError) -> ApiError {
    match error {
        WorkingLogError::EmptyBody | WorkingLogError::InvalidLimit => {
            ApiError::WorkingLogInvalid(error.to_string())
        }
        WorkingLogError::Database(error) => ApiError::Db(error.to_string()),
    }
}

/// `GET /app/api/projects/{id}/working-log` — read a Project's Working Log newest-first.
pub(crate) async fn list_working_log(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Query(query): Query<WorkingLogQuery>,
) -> Result<Json<Vec<WorkingLogEntry>>, ApiError> {
    require_firm_participant(&state, session.person_id, session.role, id).await?;
    let pg = state
        .application_store
        .postgres()
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let entries = store::working_log::latest(&pg, id, query.last)
        .await
        .map_err(map_error)?;
    Ok(Json(entries))
}

/// `POST /app/api/projects/{id}/working-log` — prepend an immutable entry to a Project's Working Log.
pub(crate) async fn append_working_log(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Json(request): Json<AppendWorkingLogRequest>,
) -> Result<(StatusCode, Json<WorkingLogEntry>), ApiError> {
    require_firm_participant(&state, session.person_id, session.role, id).await?;
    let pg = state
        .application_store
        .postgres()
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let entry = store::working_log::append(&pg, id, session.person_id, &request.body)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::CREATED, Json(entry)))
}
