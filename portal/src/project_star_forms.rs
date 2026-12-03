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
        && !return_to.contains("//")
        && !return_to.contains(['#', '\\']);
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
}
