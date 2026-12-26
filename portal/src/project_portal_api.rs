//! Read the client Matter Page link through the lawyer's participation.

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{client_portal_read, projects::Project};
use views::project_portal::Link;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    project: Option<String>,
}

pub(crate) async fn links(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Query(selection): Query<Selection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let projects = authorized_projects(&state, &session, &selection).await?;
    let base = request_origin(&state, &headers);
    let mut rows = Vec::with_capacity(projects.len());
    for project in projects {
        let contact = client_portal_read::client_contact(&state.application_store, &project)
            .await
            .map_err(ApiError::Db)?;
        let placeholder = contact
            .as_ref()
            .is_some_and(client_portal_read::ClientContact::placeholder);
        rows.push(Link::for_project(
            &project.code,
            &project.brand,
            &base,
            contact.map(|person| person.email),
            placeholder,
        ));
    }
    Ok(private_json(rows))
}

fn private_json(rows: impl serde::Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(rows)).into_response()
}

async fn authorized_projects(
    state: &ApiState,
    session: &crate::SessionData,
    selection: &Selection,
) -> Result<Vec<Project>, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    let projects = client_portal_read::firm_projects(
        &state.application_store,
        session.person_id,
        session.role,
        None,
        selection.project.as_deref(),
    )
    .await
    .map_err(ApiError::Db)?;
    if selection.project.is_some() && projects.is_empty() {
        return Err(ApiError::NotFound);
    }
    Ok(projects)
}

fn request_origin(state: &ApiState, headers: &HeaderMap) -> String {
    let authority = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    authority
        .or(state.canonical_base_url.as_deref())
        .map(|host| format!("{}://{host}", crate::scheme_for_authority(host)))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
