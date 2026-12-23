//! Vesta's self-service birth details. The session supplies the sole Person id.

use axum::extract::{DefaultBodyLimit, Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use chrono::{Datelike, NaiveDate, NaiveTime};
use serde::Deserialize;
use store::person_birth_details::{self, BirthDetails};
use uuid::Uuid;
use views::brand::{brand_key, BrandKey};
use webapp::personal_chart::VESTA_CHART_PATH;
use webapp::profile::{BIRTH_DETAILS_PATH, PROFILE_PATH};

use crate::admin::AdminState;
use crate::api::AuthedSession;
use crate::session::{SessionData, SessionSource};

pub(crate) fn profile_person(session: &SessionData) -> Option<Uuid> {
    if brand_key() != BrandKey::Vesta
        || session.scope.is_some()
        || session.source != SessionSource::Browser
    {
        return None;
    }
    session.person_id
}

#[derive(Deserialize)]
struct BirthDetailsForm {
    birth_date: NaiveDate,
    birth_time: NaiveTime,
    city: String,
    country: String,
}

impl BirthDetailsForm {
    fn validate(self) -> Option<BirthDetails> {
        let city = self.city.trim();
        let country = self.country.trim();
        if !(1900..=2049).contains(&self.birth_date.year())
            || [city, country]
                .into_iter()
                .any(|name| name.is_empty() || name.chars().count() > 128)
        {
            return None;
        }
        geotime::resolve(city, country, self.birth_date, Some(self.birth_time)).ok()?;
        Some(BirthDetails {
            birth_date: self.birth_date,
            birth_time: self.birth_time,
            city: city.into(),
            country: country.into(),
        })
    }
}

async fn save(
    State(state): State<AdminState>,
    AuthedSession(session): AuthedSession,
    form: Result<Form<BirthDetailsForm>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Some(person_id) = profile_person(&session) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(birth) = form.ok().and_then(|Form(form)| form.validate()) else {
        return profile_outcome(session.role, "invalid");
    };
    let Ok(db) = state.application_store.postgres().await else {
        return profile_outcome(session.role, "unavailable");
    };
    if person_birth_details::save(&db, person_id, &birth)
        .await
        .is_err()
    {
        return profile_outcome(session.role, "unavailable");
    }
    Redirect::to(VESTA_CHART_PATH).into_response()
}

async fn remove(
    State(state): State<AdminState>,
    AuthedSession(session): AuthedSession,
) -> Response {
    let Some(person_id) = profile_person(&session) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(db) = state.application_store.postgres().await else {
        return profile_outcome(session.role, "unavailable");
    };
    if person_birth_details::remove(&db, person_id).await.is_err() {
        return profile_outcome(session.role, "unavailable");
    }
    profile_outcome(session.role, "removed")
}

fn profile_outcome(role: store::persons::Role, code: &str) -> Response {
    let profile = if role == store::persons::Role::Client {
        "/portal/profile"
    } else {
        PROFILE_PATH
    };
    Redirect::to(&format!("{profile}?birth_details={code}#birth-details")).into_response()
}

pub(crate) fn routes() -> axum::Router<AdminState> {
    axum::Router::new()
        .route(
            BIRTH_DETAILS_PATH,
            post(save).layer(DefaultBodyLimit::max(8192)),
        )
        .route(webapp::profile::REMOVE_BIRTH_DETAILS_PATH, post(remove))
        .route(
            "/portal/profile/birth-details",
            post(save).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/portal/profile/birth-details/remove", post(remove))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_checks_the_same_place_index_used_for_calculation() {
        let form = |city: &str| BirthDetailsForm {
            birth_date: "1990-06-15".parse().unwrap(),
            birth_time: "10:30".parse().unwrap(),
            city: city.into(),
            country: " US ".into(),
        };
        let details = form(" New York City ").validate().unwrap();
        assert_eq!(details.city, "New York City");
        assert_eq!(details.country, "US");
        assert!(form("Atlantis Synthetic").validate().is_none());
    }

    fn form() -> BirthDetailsForm {
        BirthDetailsForm {
            birth_date: "1990-06-15".parse().unwrap(),
            birth_time: "10:30".parse().unwrap(),
            city: "New York City".into(),
            country: "US".into(),
        }
    }

    fn location(response: &Response) -> &str {
        response.headers()[axum::http::header::LOCATION]
            .to_str()
            .unwrap()
    }

    /// Only Vesta's browser session reaches the store; each outcome returns to the matching profile.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_doors_save_and_remove_only_on_vesta_for_the_signed_person() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let person = store::test_support::ensure_person(
                &db,
                &store::persons::NewPerson::with_role(
                    "Synthetic Chart Client",
                    "synthetic-chart-client@example.com",
                    store::persons::Role::Client,
                ),
            )
            .await;
            let state = crate::expense_forms::tests::admin_state(db).await;
            let session = |person_id: Option<Uuid>, role: store::persons::Role| {
                let mut session = SessionData::fresh("synthetic-chart", role);
                session.person_id = person_id;
                session.source = SessionSource::Browser;
                AuthedSession(session)
            };
            let refused = save(
                State(state.clone()),
                session(Some(person.id), store::persons::Role::Client),
                Ok(Form(form())),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            let refused = remove(
                State(state.clone()),
                session(Some(person.id), store::persons::Role::Client),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);

            views::brand::scope(&views::brand::VESTA_BRANDING, async {
                let saved = save(
                    State(state.clone()),
                    session(Some(person.id), store::persons::Role::Client),
                    Ok(Form(form())),
                )
                .await;
                assert_eq!(location(&saved), VESTA_CHART_PATH);
                let mut invalid = form();
                invalid.city = "  ".into();
                let rejected = save(
                    State(state.clone()),
                    session(Some(person.id), store::persons::Role::Lawyer),
                    Ok(Form(invalid)),
                )
                .await;
                assert_eq!(
                    location(&rejected),
                    format!("{PROFILE_PATH}?birth_details=invalid#birth-details")
                );
                let removed = remove(
                    State(state.clone()),
                    session(Some(person.id), store::persons::Role::Client),
                )
                .await;
                assert_eq!(
                    location(&removed),
                    "/portal/profile?birth_details=removed#birth-details"
                );
                let unsigned = remove(
                    State(state.clone()),
                    session(None, store::persons::Role::Client),
                )
                .await;
                assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);
                store::test_support::hide_table(&pg, "person_birth_details").await;
                let lost = remove(
                    State(state.clone()),
                    session(Some(person.id), store::persons::Role::Client),
                )
                .await;
                store::test_support::restore_table(&pg, "person_birth_details").await;
                assert_eq!(
                    location(&lost),
                    "/portal/profile?birth_details=unavailable#birth-details"
                );
                let away = Box::pin(async {
                    let mut state = state.clone();
                    state.application_store =
                        store::application_store::ApplicationStore::uninitialized();
                    let client = || session(Some(person.id), store::persons::Role::Client);
                    let saved = save(State(state.clone()), client(), Ok(Form(form()))).await;
                    let removed = remove(State(state), client()).await;
                    location(&saved).contains("unavailable")
                        && location(&removed).contains("unavailable")
                });
                assert!(store::faulty_postgres::refused_while_unavailable(&pg, away).await);
                let unknown = save(
                    State(state.clone()),
                    session(Some(Uuid::now_v7()), store::persons::Role::Client),
                    Ok(Form(form())),
                )
                .await;
                assert_eq!(
                    location(&unknown),
                    "/portal/profile?birth_details=unavailable#birth-details"
                );
            })
            .await;
        })
        .await;
    }
}
