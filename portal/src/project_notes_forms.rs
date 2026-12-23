//! The native-form door for a matter's Communications tab: Add note. A note is firm-internal (`direction =
//! internal`), so it never reaches a client view. After the same firm-side admission as the matter's task forms, the
//! write is `store::communications::log_note`, the command the JSON door (`navigator project communication note`)
//! runs.
use axum::{
    extract::{Form, Path, State},
    response::Response,
    Extension,
};
use serde::Deserialize;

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
    crate::project_billing_forms::back_to_page(
        &webapp::sections::page::MatterTab::Communications.href(code),
        None,
        flash,
    )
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

    /// A blank note returns with a flash; a written one is logged and returns to the Communications tab.
    #[tokio::test]
    async fn a_firm_side_viewer_adds_a_note() {
        use axum::Extension;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "synthetic-notes").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic notes").await;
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
            let post = |body: &str| {
                create(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(project.code.clone()),
                    Form(NoteForm { body: body.into() }),
                )
            };
            let blank = post("   ").await;
            assert!(blank.headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .contains("error="));
            let written = post("Synthetic follow-up call").await;
            assert_eq!(
                written.headers()[axum::http::header::LOCATION],
                format!("/app/projects/{}/communications", project.code).as_str()
            );
            let refused = create(
                State(db.clone()),
                None,
                Path(project.code.clone()),
                Form(NoteForm {
                    body: "Synthetic".into(),
                }),
            )
            .await;
            assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
        })
        .await;
    }

    /// A note the store refuses returns to the tab with a flash, and nothing
    /// is recorded.
    #[tokio::test]
    async fn a_note_the_store_refuses_is_flashed_and_not_recorded() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Noted matter",
                "note-lawyer@example.test",
            )
            .await;
            let add = |body: &str| {
                create(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(project.code.clone()),
                    Form(NoteForm { body: body.into() }),
                )
            };
            store::test_support::refuse_writes(&pg, "communication").await;
            let refused = add("Synthetic note").await;
            store::test_support::accept_writes(&pg, "communication").await;
            let location = refused.headers()[axum::http::header::LOCATION].to_str();
            assert!(location.unwrap().contains("error="));
            let count = async || {
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM communication")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
            };
            assert_eq!(count().await, 0);
            let added = add("Synthetic note").await;
            let location = added.headers()[axum::http::header::LOCATION].to_str();
            assert!(!location.unwrap().contains("error="));
            assert_eq!(count().await, 1);
        })
        .await;
    }
}
