//! A firm member's own choice on `/app/profile`: an invitation for every event on every matter they work, now and
//! later (hearings, depositions, meetings, calls, all-day deadlines and tasks), so their day shows on their own
//! calendar. The subject is always the signed session's Person; the form names no one.
//!
//! Saving refreshes the person's open matters in the background, so existing upcoming events gain or lose the
//! invitation at once rather than on the next scheduled pass.

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use std::collections::HashMap;

use crate::api::{ApiState, AuthedSession};

/// The profile card's native form posts here.
pub(crate) const PATH: &str = webapp::profile::PROFILE_CALENDAR_INVITES_PATH;

fn back_to_profile(code: &str) -> Response {
    Redirect::to(&format!(
        "{}?calendar_invites={code}#calendar-invites",
        webapp::profile::PROFILE_PATH
    ))
    .into_response()
}

pub(crate) async fn save(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if session.scope.is_some() || matches!(session.role, store::persons::Role::Client) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(person_id) = session.person_id else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let enabled = form.get("invites").is_some_and(|value| value == "on");
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return back_to_profile("unavailable");
    };
    if store::project_calendar::set_matter_invites(&pg, person_id, enabled)
        .await
        .is_err()
    {
        return back_to_profile("unavailable");
    }
    // Only a simulated-matters site shows the demo choice, so only there does the form carry it.
    let demo = if store::config::simulated_matters() {
        let hidden = form.get("hide_demo").is_some_and(|value| value == "on");
        let was = store::persons::simulated_matters_hidden(person_id)
            .await
            .unwrap_or(false);
        if store::project_calendar::set_simulated_matters_hidden(&pg, person_id, hidden)
            .await
            .is_err()
        {
            return back_to_profile("unavailable");
        }
        (hidden != was).then_some(if hidden { "demo_hidden" } else { "demo_shown" })
    } else {
        None
    };
    match store::project_calendar::open_calendar_matters(&pg, person_id).await {
        Ok(matters) if !matters.is_empty() => {
            tokio::spawn(refresh(state, matters));
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, %person_id, "listing matters to refresh after an invitation change");
        }
    }
    back_to_profile(demo.unwrap_or(if enabled { "on" } else { "off" }))
}

/// Re-render each matter's deadlines and re-sync its other events' guests.
async fn refresh(state: ApiState, matters: Vec<uuid::Uuid>) {
    for project_id in matters {
        let Ok(Some(project)) =
            store::projects::find_by_id(&state.application_store, project_id).await
        else {
            continue;
        };
        let outcome = crate::integrations_api::mirror_one(&state, &project, false).await;
        tracing::debug!(%project_id, outcome = outcome.outcome, "refreshed deadline invitations");
        let Ok(calendar) = state
            .integration_providers
            .calendar(&state.application_store, project_id)
            .await
        else {
            continue;
        };
        let Ok(_guard) = crate::integrations_api::calendar_lock(project_id).await else {
            continue;
        };
        if let Err(error) = store::project_calendar::sync_membership(
            &state.application_store,
            project_id,
            calendar.as_ref(),
        )
        .await
        {
            tracing::warn!(%project_id, %error, "refreshing event guests after an invitation change");
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use store::application_store::ApplicationStore;
    use store::persons::Role;
    use tower::ServiceExt as _;
    use uuid::Uuid;

    #[tokio::test]
    async fn a_firm_member_saves_their_own_choice_and_a_client_cannot() {
        store::test_support::with_postgres(async {
            let db = store::postgres::PostgresDb::application().await.unwrap();
            let person = |name: &'static str, role: &'static str| {
                sqlx::query_scalar::<_, Uuid>(
                    "INSERT INTO person (name,email,role) VALUES ($1,$2,$3) RETURNING id",
                )
                .bind(name)
                .bind(format!("{role}@example.test"))
                .bind(role)
                .fetch_one(db.pool())
            };
            let lawyer = person("Synthetic Lawyer", "lawyer").await.unwrap();
            let client = person("Synthetic Client", "client").await.unwrap();
            let mut state = crate::test_support::app_state(ApplicationStore::uninitialized()).await;
            state.policy = crate::policy::PolicyClient::embedded().unwrap();
            let sessions = state.sessions.clone();
            let router = crate::router(state);
            let post = async |person: Uuid, role: Role, body: &'static str| {
                let mut session = crate::SessionData::fresh("synthetic-subject", role);
                session.person_id = Some(person);
                session.source = crate::session::SessionSource::Cli;
                router
                    .clone()
                    .oneshot(
                        Request::post(super::PATH)
                            .header(
                                header::AUTHORIZATION,
                                format!("Bearer {}", sessions.encode(&session)),
                            )
                            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                            .body(Body::from(body))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
            };
            let saved = post(
                lawyer,
                Role::Lawyer,
                "invites=on&person_id=00000000-0000-0000-0000-000000000000",
            )
            .await;
            assert_eq!(saved.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                saved.headers()[header::LOCATION],
                "/app/profile?calendar_invites=on#calendar-invites"
            );
            assert!(store::project_calendar::matter_invites(&db, lawyer)
                .await
                .unwrap());
            let cleared = post(lawyer, Role::Lawyer, "").await;
            assert_eq!(
                cleared.headers()[header::LOCATION],
                "/app/profile?calendar_invites=off#calendar-invites"
            );
            assert!(!store::project_calendar::matter_invites(&db, lawyer)
                .await
                .unwrap());
            assert_ne!(
                post(client, Role::Client, "invites=on").await.status(),
                StatusCode::SEE_OTHER
            );
            assert!(!store::project_calendar::matter_invites(&db, client)
                .await
                .unwrap());
        })
        .await;
    }

    /// A session with no Person is refused, and a refresh skips a matter that no longer exists.
    #[tokio::test]
    async fn a_personless_session_is_refused_and_a_missing_matter_is_skipped() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let project = store::test_support::seed_project(&db, "invitation refresh").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let refused = super::save(
                axum::extract::State(state.clone()),
                crate::api::AuthedSession(crate::SessionData::fresh(
                    "synthetic-subject",
                    Role::Lawyer,
                )),
                axum::extract::Form(std::collections::HashMap::new()),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            super::refresh(state, vec![Uuid::now_v7(), project.id]).await;
        })
        .await;
    }
}
