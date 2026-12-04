//! The native-form door for a matter's Communications tab: Add note. A note is firm-internal (`direction =
//! internal`), so it never reaches a client view. After the same firm-side admission as the matter's task forms, the
//! write is `store::communications::log_note`, the command the JSON door (`navigator project communication note`)
//! runs.
use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use serde::Deserialize;

use crate::admin::encode_query_value;
use crate::project_tasks_forms::firm_side_matter;
use crate::session::SessionData;

/// The composer: the note's text. The CSRF token is consumed by the session middleware before this handler.
#[derive(Deserialize)]
pub(crate) struct NoteForm {
    #[serde(default)]
    pub(crate) body: String,
}

/// Back to the matter's Communications tab, with an `?error=` flash when the note was refused.
fn back_to_communications(code: &str, flash: Option<&str>) -> Response {
    let mut url = webapp::sections::page::MatterTab::Communications.href(code);
    if let Some(flash) = flash {
        url.push_str("?error=");
        url.push_str(&encode_query_value(flash));
    }
    Redirect::to(&url).into_response()
}

/// `POST /app/projects/{code}/communications/note` — add a firm-internal note to the matter.
pub(crate) async fn create(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<NoteForm>,
) -> Response {
    let (project, person_id) =
        match firm_side_matter(&application_store, session.as_ref(), &code).await {
            Ok(admitted) => admitted,
            Err(refused) => return refused,
        };
    if input.body.trim().is_empty() {
        return back_to_communications(&code, Some("Write the note before adding it."));
    }
    let note = store::communications::NewNote {
        project_id: project.id,
        author_person_id: Some(person_id),
        subject: None,
        body: input.body,
    };
    match store::communications::log_note(&application_store, &note).await {
        Ok(_) => back_to_communications(&code, None),
        Err(error) => {
            tracing::warn!(%error, "matter note refused");
            back_to_communications(&code, Some("That note couldn’t be saved. Try again."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_composer_posts_its_text_as_body() {
        use axum::extract::FromRequest;
        let request = axum::http::Request::builder()
            .method(axum::http::Method::POST)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(
                "_csrf=synthetic&body=Client+prefers+email",
            ))
            .unwrap();
        let Form(form) = Form::<NoteForm>::from_request(request, &()).await.unwrap();
        assert_eq!(form.body, "Client prefers email");
    }

    #[test]
    fn every_outcome_returns_to_the_communications_tab() {
        let location = |response: Response| {
            response
                .headers()
                .get(axum::http::header::LOCATION)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            location(back_to_communications("acme", None)),
            "/app/projects/acme/communications"
        );
        assert_eq!(
            location(back_to_communications(
                "acme",
                Some("Write the note before adding it.")
            )),
            "/app/projects/acme/communications?error=Write%20the%20note%20before%20adding%20it."
        );
    }
}
