//! The Matters page's star: one person's bookmark on a matter (`project_stars`).
//!
//! `POST /app/projects/{code}/star` with `on=1` stars the matter for the signed-in
//! person and `on=0` unstars it, then returns (303) to the Matters page the form came
//! from. The page's script posts it in place, so the list does not reload.
use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use serde::Deserialize;

use crate::admin::not_found_response;
use crate::session::SessionData;

#[derive(Deserialize)]
pub(crate) struct StarForm {
    #[serde(default)]
    pub(crate) on: String,
    #[serde(default)]
    pub(crate) return_to: String,
}

/// Back to the Matters page, filters kept; anything else falls back to the plain list.
fn back(return_to: &str) -> Response {
    let safe = (return_to == "/app/projects" || return_to.starts_with("/app/projects?"))
        && webapp::local_path::is_local(return_to);
    Redirect::to(if safe { return_to } else { "/app/projects" }).into_response()
}

/// `POST /app/projects/{code}/star`
pub(crate) async fn star(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<StarForm>,
) -> Response {
    let Some((project_id, person_id)) =
        crate::project_tab_forms::admit(&application_store, session, &code).await
    else {
        return not_found_response();
    };
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Stars are unavailable right now.",
        )
            .into_response();
    };
    match store::project_stars::set(&pg, person_id, project_id, input.on == "1").await {
        Ok(_) => back(&input.return_to),
        Err(_) => (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Stars are unavailable right now.",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::back;

    fn location(response: &axum::response::Response) -> String {
        response.headers()["location"].to_str().unwrap().to_string()
    }

    #[test]
    fn the_redirect_stays_on_the_matters_page() {
        assert_eq!(
            location(&back("/app/projects?view=starred")),
            "/app/projects?view=starred"
        );
        assert_eq!(location(&back("https://evil.test/")), "/app/projects");
        assert_eq!(location(&back("/app/projects//evil.test")), "/app/projects");
        assert_eq!(location(&back("/app/projectsx")), "/app/projects");
    }

    /// Starring and unstarring a matter returns to the Matters page; a visitor without a session gets the 404.
    #[tokio::test]
    async fn a_firm_side_viewer_stars_and_unstars_a_matter() {
        use axum::extract::{Form, Path, State};
        use axum::Extension;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "synthetic-stars").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic stars").await;
            store::test_support::grant_project_firm_admin(&db, project.id, admin).await;
            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id: project.id,
                    person_id: admin,
                    dri: store::participation::DriRequest::Unchanged,
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
            let mut session = crate::session::SessionData::fresh(
                "synthetic-admin@example.test",
                store::persons::Role::Admin,
            );
            session.person_id = Some(admin);
            for on in ["1", "0"] {
                let response = super::star(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(project.code.clone()),
                    Form(super::StarForm {
                        on: on.into(),
                        return_to: "/app/projects?view=starred".into(),
                    }),
                )
                .await;
                assert_eq!(location(&response), "/app/projects?view=starred");
            }
            let anonymous = super::star(
                State(db.clone()),
                None,
                Path(project.code.clone()),
                Form(super::StarForm {
                    on: "1".into(),
                    return_to: String::new(),
                }),
            )
            .await;
            assert_eq!(anonymous.status(), axum::http::StatusCode::NOT_FOUND);
        })
        .await;
    }
}
