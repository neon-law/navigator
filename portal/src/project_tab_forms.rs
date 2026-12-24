//! Native-form doors for pinning extra tabs on a matter's tab strip.
//!
//! The strip always shows the nine fixed tabs; a Firm-side participant may
//! pin up to three more from the matter's More menu. Pins belong to the
//! matter, so everyone on the Firm side sees the same strip. Both doors
//! redirect (303) back to the page the form came from, with an `?error=`
//! flash when the pin is refused.
use axum::{
    extract::{Form, Path, State},
    response::Response,
    Extension,
};
use serde::Deserialize;
use store::pinned_tabs::{self, PinnedTabError};

use crate::admin::not_found_response;
use crate::session::SessionData;

#[derive(Deserialize)]
pub(crate) struct TabForm {
    #[serde(default)]
    pub(crate) tab: String,
    #[serde(default)]
    pub(crate) return_to: String,
}

/// Back to the matter page the form came from — only a path under this
/// matter, so the field cannot send the browser anywhere else.
fn back(code: &str, return_to: &str, flash: Option<&str>) -> Response {
    let base = format!("/app/projects/{code}");
    let url = if return_to == base
        || (return_to.starts_with(&format!("{base}/"))
            && webapp::local_path::is_local(return_to)
            && !return_to.contains('?'))
    {
        return_to.to_string()
    } else {
        webapp::sections::page::MatterTab::Overview.href(code)
    };
    crate::project_billing_forms::back_to_page(&url, None, flash)
}

/// The matter's id and the acting person, when the session is a Firm-side
/// viewer of it; `None` answers with the non-disclosing 404.
pub(crate) async fn admit(
    application_store: &store::application_store::ApplicationStore,
    session: Option<Extension<SessionData>>,
    code: &str,
) -> Option<(uuid::Uuid, uuid::Uuid)> {
    let session = session?;
    if !crate::admin::is_lawyer_tier(Some(&session)) {
        return None;
    }
    let person_id = session.person_id?;
    let project = store::projects::find_by_code(application_store, code)
        .await
        .ok()
        .flatten()?;
    let viewer = store::access::matter_viewer(
        application_store,
        session.person_id,
        session.role,
        project.id,
    )
    .await
    .ok()
    .flatten()?;
    viewer.is_firm_side().then_some((project.id, person_id))
}

const UNAVAILABLE: &str = "Tabs can’t be changed right now — try again shortly.";

fn flash_for(error: &PinnedTabError) -> String {
    match error {
        PinnedTabError::Database(_) => UNAVAILABLE.to_string(),
        other => other.to_string(),
    }
}

/// `POST /app/projects/{code}/tabs/pin`
pub(crate) async fn pin(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TabForm>,
) -> Response {
    let Some((project_id, person_id)) = admit(&application_store, session, &code).await else {
        return not_found_response();
    };
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return back(&code, &input.return_to, Some(UNAVAILABLE));
    };
    match pinned_tabs::pin(&pg, project_id, input.tab.trim(), person_id).await {
        Ok(()) => back(&code, &input.return_to, None),
        Err(e) => back(&code, &input.return_to, Some(&flash_for(&e))),
    }
}

/// `POST /app/projects/{code}/tabs/unpin`
pub(crate) async fn unpin(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TabForm>,
) -> Response {
    let Some((project_id, _)) = admit(&application_store, session, &code).await else {
        return not_found_response();
    };
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return back(&code, &input.return_to, Some(UNAVAILABLE));
    };
    match pinned_tabs::unpin(&pg, project_id, input.tab.trim()).await {
        Ok(()) => back(&code, &input.return_to, None),
        Err(e) => back(&code, &input.return_to, Some(&flash_for(&e))),
    }
}

#[cfg(test)]
mod tests {
    use super::back;

    fn location(response: &axum::response::Response) -> String {
        response.headers()["location"].to_str().unwrap().to_string()
    }

    #[test]
    fn the_redirect_stays_on_the_matter() {
        assert_eq!(
            location(&back("acme", "/app/projects/acme/deadlines", None)),
            "/app/projects/acme/deadlines"
        );
        assert_eq!(
            location(&back("acme", "https://evil.test/", None)),
            "/app/projects/acme"
        );
        assert_eq!(
            location(&back("acme", "/app/projects/other", None)),
            "/app/projects/acme"
        );
        assert_eq!(
            location(&back("acme", "/app/projects/acme//evil.test", None)),
            "/app/projects/acme"
        );
    }

    #[test]
    fn a_full_strip_says_how_to_make_room() {
        let message = super::flash_for(&store::pinned_tabs::PinnedTabError::Full);
        assert!(message.contains("unpin one first"), "{message}");
    }

    /// A Firm admin with participation in `project`, signed in on the Firm side.
    async fn admitted_admin(
        db: &store::application_store::ApplicationStore,
        project: uuid::Uuid,
        admin: uuid::Uuid,
    ) -> crate::session::SessionData {
        store::test_support::grant_project_firm_admin(db, project, admin).await;
        store::participation::add_participant(
            db,
            &store::participation::AddParticipantCommand {
                project_id: project,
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
        session
    }

    /// A Firm admin pins and unpins a tab; an invalid key returns with a flash, and a visitor without a session or
    /// outside the Firm side gets the non-disclosing 404.
    #[tokio::test]
    async fn pins_follow_the_firm_side_admission() {
        use axum::extract::{Form, Path, State};
        use axum::Extension;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "synthetic-tab-pins").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic tab pins")
                    .await;
            let session = admitted_admin(&db, project.id, admin).await;
            let tab_form = |tab: &str| {
                Form(super::TabForm {
                    tab: tab.into(),
                    return_to: format!("/app/projects/{}/deadlines", project.code),
                })
            };
            let pinned = super::pin(
                State(db.clone()),
                Some(Extension(session.clone())),
                Path(project.code.clone()),
                tab_form(" court-docket "),
            )
            .await;
            assert_eq!(
                location(&pinned),
                format!("/app/projects/{}/deadlines", project.code)
            );
            assert_eq!(
                store::pinned_tabs::list(&pg, project.id).await.unwrap(),
                ["court-docket"]
            );
            let refused = super::pin(
                State(db.clone()),
                Some(Extension(session.clone())),
                Path(project.code.clone()),
                tab_form("Not A Tab"),
            )
            .await;
            assert!(
                location(&refused).contains("error="),
                "{}",
                location(&refused)
            );
            let unpinned = super::unpin(
                State(db.clone()),
                Some(Extension(session.clone())),
                Path(project.code.clone()),
                tab_form("court-docket"),
            )
            .await;
            assert!(!location(&unpinned).contains("error="));
            assert!(store::pinned_tabs::list(&pg, project.id)
                .await
                .unwrap()
                .is_empty());

            let client = crate::session::SessionData::fresh(
                "synthetic-client@example.test",
                store::persons::Role::Client,
            );
            for session in [None, Some(Extension(client))] {
                let response = super::unpin(
                    State(db.clone()),
                    session,
                    Path(project.code.clone()),
                    tab_form("court-docket"),
                )
                .await;
                assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
            }
            let mut lawyer = session.clone();
            lawyer.person_id = None;
            let missing = super::pin(
                State(db.clone()),
                Some(Extension(lawyer)),
                Path(project.code.clone()),
                tab_form("court-docket"),
            )
            .await;
            assert_eq!(missing.status(), axum::http::StatusCode::NOT_FOUND);
            let unknown = super::pin(
                State(db.clone()),
                Some(Extension(session)),
                Path("synthetic-no-such-matter".into()),
                tab_form("court-docket"),
            )
            .await;
            assert_eq!(unknown.status(), axum::http::StatusCode::NOT_FOUND);
        })
        .await;
    }

    /// A lost store never reads as an unknown matter to a person already
    /// admitted: the tab returns with a flash and keeps its pins.
    #[tokio::test]
    async fn a_lost_store_flashes_instead_of_changing_pins() {
        use axum::extract::{Form, Path, State};
        use axum::Extension;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Pinned matter",
                "pin-lawyer@example.test",
            )
            .await;
            let form = || {
                Form(super::TabForm {
                    tab: "court-docket".into(),
                    return_to: String::new(),
                })
            };
            let door = || {
                (
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(project.code.clone()),
                )
            };
            store::test_support::hide_table(&pg, "project_pinned_tabs").await;
            let (state, session, code) = door();
            let pinned = super::pin(state, session, code, form()).await;
            let (state, session, code) = door();
            let unpinned = super::unpin(state, session, code, form()).await;
            store::test_support::restore_table(&pg, "project_pinned_tabs").await;
            for refused in [pinned, unpinned] {
                assert!(location(&refused).contains("error="));
            }
            for pinning in [true, false] {
                let answers = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                    Box::pin(async {
                        let (state, session, code) = door();
                        let answer = if pinning {
                            super::pin(state, session, code, form()).await
                        } else {
                            super::unpin(state, session, code, form()).await
                        };
                        let to = answer.headers().get("location");
                        to.is_some_and(|to| to.to_str().unwrap().contains("error="))
                    })
                })
                .await;
                assert!(answers.contains(&true));
            }
            assert!(store::pinned_tabs::list(&pg, project.id)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }
}
