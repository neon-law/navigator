//! Read the client Matter Page link through the lawyer's participation.

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{
    application_store::ApplicationStore,
    client_portal_read::{self, ClientContact},
    projects::Project,
};
use views::project_portal::{Link, Readiness, ReadinessGap};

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
        rows.push(project_link(&project, &base, contact.as_ref()));
    }
    Ok(private_json(rows))
}

pub(crate) async fn readiness(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Query(selection): Query<Selection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let projects = authorized_projects(&state, &session, &selection).await?;
    let base = request_origin(&state, &headers);
    let mut rows = Vec::with_capacity(projects.len());
    for project in projects {
        rows.push(check_project(&state, &project, &base).await?);
    }
    Ok(private_json(rows))
}

async fn check_project(
    state: &ApiState,
    project: &Project,
    base: &str,
) -> Result<Readiness, ApiError> {
    let db = &state.application_store;
    let contact = client_portal_read::client_contact(db, project)
        .await
        .map_err(ApiError::Db)?;
    let link = project_link(project, base, contact.as_ref());
    let mut reasons: Vec<ReadinessGap> = link.host_gap.into_iter().map(Into::into).collect();
    if link.placeholder_address {
        reasons.push(ReadinessGap::PlaceholderAddress);
    }
    if contact.is_none() {
        reasons.push(ReadinessGap::NoClientDri);
    }
    let channel = project
        .internal_slack_channel_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    if !channel {
        reasons.push(ReadinessGap::NoPrivateSlackChannel);
    }
    let (page_renders, signed_letter, answers) = match contact.as_ref() {
        Some(client) if link.portal_url.is_some() => {
            if client_can_open(db, client.person_id, client.role, project.id).await? {
                let signed_letter =
                    webapp::portal_project_detail::client_signed_engagement_visible(
                        db,
                        state.storage.as_ref(),
                        project.id,
                        client.person_id,
                    )
                    .await
                    .map_err(ApiError::Db)?;
                if !signed_letter {
                    reasons.push(ReadinessGap::SignedEngagementLetterNotVisible);
                }
                let answers =
                    store::answers::current_for_respondent(db, project.id, client.person_id)
                        .await
                        .map_err(|error| ApiError::Db(error.to_string()))?
                        .len();
                (true, signed_letter, answers)
            } else {
                reasons.push(ReadinessGap::ClientPageUnavailable);
                (false, false, 0)
            }
        }
        _ => (false, false, 0),
    };
    Ok(Readiness {
        link,
        client_dri_present: contact.is_some(),
        page_renders,
        signed_engagement_letter_visible: signed_letter,
        visible_answers: answers,
        private_slack_channel_recorded: channel,
        ready: reasons.is_empty(),
        reasons,
    })
}

pub(crate) async fn client_can_open(
    db: &ApplicationStore,
    person_id: uuid::Uuid,
    role: store::persons::Role,
    project_id: uuid::Uuid,
) -> Result<bool, ApiError> {
    if role != store::persons::Role::Client || !store::persons::is_admitted(db, person_id).await? {
        return Ok(false);
    }
    store::projects::can_access_as_client(db, Some(person_id), project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))
}

fn project_link(project: &Project, base: &str, contact: Option<&ClientContact>) -> Link {
    Link::for_project(
        &project.code,
        &project.brand,
        base,
        contact.map(|person| person.email.clone()),
        contact.is_some_and(ClientContact::placeholder),
    )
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
