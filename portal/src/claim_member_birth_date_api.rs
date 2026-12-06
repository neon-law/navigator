//! Browser write and status-only read for a Legal Plan Claim member's date.
use axum::{
    extract::{rejection::FormRejection, Extension, Form, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use chrono::{Datelike as _, NaiveDate, Utc};
use serde::Deserialize;
use std::sync::Arc;
use store::claim_member_birth_date as birth_date;
use uuid::Uuid;

use super::{ApiError, ApiState, LawyerSession};
use crate::session::{SessionData, SessionSource};

const NO_STORE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "private, no-store")];

pub(super) fn actor(session: &SessionData) -> Result<Uuid, ApiError> {
    if session.scope.is_some() || session.viewing_as_dri.is_some() {
        return Err(ApiError::NotFound);
    }
    session.person_id.ok_or(ApiError::NotFound)
}

pub(super) fn browser_actor(session: &SessionData, headers: &HeaderMap) -> Result<Uuid, ApiError> {
    if session.source != SessionSource::Browser || headers.contains_key(header::AUTHORIZATION) {
        return Err(ApiError::NotFound);
    }
    actor(session)
}

fn unavailable(error: &birth_date::Error) -> StatusCode {
    match error {
        birth_date::Error::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn database(state: &ApiState) -> Result<store::postgres::PostgresDb, StatusCode> {
    state
        .application_store
        .postgres()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn present(state: &ApiState, project: Uuid, actor: Uuid) -> Result<bool, StatusCode> {
    birth_date::present(&database(state).await?, project, actor)
        .await
        .map_err(|error| unavailable(&error))
}

pub(super) async fn status(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
) -> Response {
    let actor = match actor(&session) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };
    match present(&state, project, actor).await {
        Ok(present) => (
            NO_STORE,
            Json(serde_json::json!({
                "present": present,
                "form": format!("/app/api/projects/{project}/claim-member-birth-date/form")
            })),
        )
            .into_response(),
        Err(status) => status.into_response(),
    }
}

pub(super) async fn form(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let actor = match browser_actor(&session, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };
    let status = match present(&state, project, actor).await {
        Ok(true) => "A date is on file. Saving a date replaces it.",
        Ok(false) => "Enter the verified date from the claim record.",
        Err(status) => return status.into_response(),
    };
    let csrf = webapp::html_escape::escape_attr(&session.csrf_token);
    let body = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8">
<title>Claim member date of birth</title><main>
<h1>Claim member date of birth</h1><p>{status}</p>
<form method="post"><input type="hidden" name="_csrf" value="{csrf}">
<label>Date of birth <input type="date" name="date" required></label>
<button type="submit">Save date of birth</button></form></main></html>"#,
    );
    (NO_STORE, Html(body)).into_response()
}

#[derive(Deserialize)]
pub(super) struct DateForm {
    date: NaiveDate,
}

pub(super) async fn save(
    State(state): State<ApiState>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    headers: HeaderMap,
    form: Result<Form<DateForm>, FormRejection>,
) -> Response {
    let actor = match browser_actor(&session, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };
    let Ok(Form(DateForm { date })) = form else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    if date.year() < 1900 || date > Utc::now().date_naive() {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let db = match database(&state).await {
        Ok(db) => db,
        Err(status) => return status.into_response(),
    };
    match birth_date::save(&db, kms.as_ref(), project, actor, date).await {
        Ok(()) => Redirect::to(&format!(
            "/app/api/projects/{project}/claim-member-birth-date/form"
        ))
        .into_response(),
        Err(error) => unavailable(&error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bearer_or_cli_session_cannot_open_the_browser_form() {
        let mut session = SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(Uuid::new_v4());
        assert_eq!(
            browser_actor(&session, &HeaderMap::new()).unwrap(),
            session.person_id.unwrap()
        );
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer fixture".parse().unwrap());
        assert!(browser_actor(&session, &headers).is_err());
        session.source = SessionSource::Cli;
        assert!(browser_actor(&session, &HeaderMap::new()).is_err());
        assert!(actor(&session).is_ok());
    }
}
