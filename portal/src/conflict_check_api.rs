//! The signed-in lawyer's pre-intake Conflict Check door.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{
    conflict_checks,
    firm_capability::{self, FirmCapability},
};
use uuid::Uuid;

use crate::api::{bad_request, ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
pub(crate) struct CheckBody {
    firm_id: Option<Uuid>,
    query: conflict_checks::Query,
}

pub(crate) async fn check(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Json(body): Json<CheckBody>,
) -> Result<Response, ApiError> {
    if session.scope.is_some() || session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    let firm = if let Some(id) = body.firm_id {
        id
    } else {
        let ids = firm_capability::allowed_firm_ids(
            &state.application_store,
            session.role,
            Some(actor),
            FirmCapability::ScreenConflicts,
        )
        .await
        .map_err(|_| ApiError::Db("could not resolve Firm access".into()))?;
        match ids.as_slice() {
            [id] => *id,
            [] => return Err(ApiError::Forbidden),
            _ => return Ok(bad_request("firm_required", "Select the Firm to check.")),
        }
    };
    match conflict_checks::record(
        &state.application_store,
        session.role,
        actor,
        firm,
        body.query,
    )
    .await
    {
        Ok(report) => Ok(Json(report).into_response()),
        Err(conflict_checks::Error::Forbidden) => Err(ApiError::Forbidden),
        Err(conflict_checks::Error::InvalidQuery) => Ok(bad_request(
            "invalid_query",
            "Supply up to 32 nonempty names, aliases, or email addresses.",
        )),
        Err(conflict_checks::Error::Unavailable) => Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "conflict_check_incomplete" })),
        )
            .into_response()),
    }
}
