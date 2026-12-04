//! Authorized reads and corrections of existing Project References.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use store::project_references::{self, Party, ReferenceChange, ReferenceChangeError};
use uuid::Uuid;

use super::{bad_request, participates_as_firm, ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangeReference {
    party: ReferenceParty,
    reason: String,
    change: ReferenceChange,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ReferenceParty {
    Person { id: Uuid },
    Entity { id: Uuid },
}

impl From<ReferenceParty> for Party {
    fn from(input: ReferenceParty) -> Self {
        match input {
            ReferenceParty::Person { id } => Self::person(id),
            ReferenceParty::Entity { id } => Self::entity(id),
        }
    }
}

pub(super) async fn list(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
) -> Result<Json<Vec<project_references::ProjectReference>>, ApiError> {
    require_project(&state, &lawyer, project).await?;
    project_references::for_project(&state.application_store, project)
        .await
        .map(Json)
        .map_err(|error| ApiError::Db(error.to_string()))
}

pub(super) async fn change(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<ChangeReference>,
) -> Result<Response, ApiError> {
    require_project(&state, &lawyer, project).await?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    match project_references::change(
        project,
        actor,
        input.party.into(),
        &input.reason,
        &input.change,
    )
    .await
    {
        Ok(changed) => Ok(Json(serde_json::json!({ "changed": changed })).into_response()),
        Err(ReferenceChangeError::NotFound) => Err(ApiError::NotFound),
        Err(
            error @ (ReferenceChangeError::Duplicate
            | ReferenceChangeError::SharedEntity
            | ReferenceChangeError::EntityTypeConflict),
        ) => Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "reference_conflict",
                "message": error.to_string(),
            })),
        )
            .into_response()),
        Err(
            error @ (ReferenceChangeError::UnknownEntityType(_)
            | ReferenceChangeError::PersonHasNoEntityType
            | ReferenceChangeError::Reference(
                project_references::ProjectReferenceError::UnknownReason(_),
            )),
        ) => Ok(bad_request("invalid_reference", &error.to_string())),
        Err(error) => Err(ApiError::Db(error.to_string())),
    }
}

async fn require_project(
    state: &ApiState,
    lawyer: &LawyerSession,
    project: Uuid,
) -> Result<(), ApiError> {
    if lawyer.0.scope.is_some()
        || lawyer.0.viewing_as_dri.is_some()
        || lawyer.0.source == crate::session::SessionSource::Ci
    {
        return Err(ApiError::Forbidden);
    }
    if !participates_as_firm(state, lawyer, project).await {
        return Err(ApiError::NotFound);
    }
    Ok(())
}
