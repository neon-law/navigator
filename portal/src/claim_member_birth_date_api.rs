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
    if session.scope.is_some() {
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

    #[tokio::test]
    async fn a_store_that_loses_the_claim_record_is_an_outage() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Claim record matter",
                "claim-record-lawyer@example.test",
            )
            .await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let actor = session.person_id.unwrap();
            let failures = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                Box::pin(async move {
                    present(&state, project.id, actor).await == Err(StatusCode::SERVICE_UNAVAILABLE)
                })
            })
            .await;
            assert_eq!(failures, [""; 0]);
        })
        .await;
    }

    #[tokio::test]
    async fn each_door_refuses_a_bearer_and_reports_an_unreachable_store() {
        let state = crate::expense_forms::tests::api_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let kms: Arc<dyn cloud::RuntimeKms> = Arc::new(cloud::NoRuntimeKms);
        let project = Uuid::new_v4();
        let mut browser = SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        browser.person_id = Some(Uuid::new_v4());
        let mut cli = browser.clone();
        cli.source = SessionSource::Cli;
        let mut unlinked = browser.clone();
        unlinked.person_id = None;
        let date = || {
            Ok(Form(DateForm {
                date: NaiveDate::from_ymd_opt(1980, 5, 17).unwrap(),
            }))
        };

        let read = |session: &SessionData| {
            status(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(project),
            )
        };
        assert_eq!(read(&unlinked).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            read(&browser).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        let open = |session: &SessionData| {
            form(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(project),
                HeaderMap::new(),
            )
        };
        assert_eq!(open(&cli).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            open(&browser).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        let write = |session: &SessionData| {
            save(
                State(state.clone()),
                Extension(kms.clone()),
                LawyerSession(session.clone()),
                Path(project),
                HeaderMap::new(),
                date(),
            )
        };
        assert_eq!(write(&cli).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            write(&browser).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        assert_eq!(
            unavailable(&birth_date::Error::NotFound),
            StatusCode::NOT_FOUND
        );
        let mut scoped = browser.clone();
        scoped.source = SessionSource::Ci;
        scoped.scope = Some(crate::session::SessionScope::Document(
            crate::session::DocumentScope {
                project_id: project,
                project_code: "synthetic".into(),
            },
        ));
        assert!(matches!(actor(&scoped), Err(ApiError::NotFound)));
    }
}
