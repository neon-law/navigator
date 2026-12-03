//! Native-form doors for pinning extra tabs on a matter's tab strip.
//!
//! The strip always shows the nine fixed tabs; a Firm-side participant may
//! pin up to three more from the matter's More menu. Pins belong to the
//! matter, so everyone on the Firm side sees the same strip. Both doors
//! redirect (303) back to the page the form came from, with an `?error=`
//! flash when the pin is refused.
use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use serde::Deserialize;
use store::pinned_tabs::{self, PinnedTabError};

use crate::admin::{encode_query_value, not_found_response};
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
    let mut url = if return_to == base
        || (return_to.starts_with(&format!("{base}/"))
            && !return_to.contains("//")
            && !return_to.contains(['?', '#', '\\']))
    {
        return_to.to_string()
    } else {
        webapp::sections::page::MatterTab::Overview.href(code)
    };
    if let Some(flash) = flash {
        url.push_str("?error=");
        url.push_str(&encode_query_value(flash));
    }
    Redirect::to(&url).into_response()
}

/// The matter's id and the acting person, when the session is a Firm-side
/// viewer of it; `None` answers with the non-disclosing 404.
pub(crate) async fn admit(
    application_store: &store::application_store::ApplicationStore,
    session: Option<Extension<SessionData>>,
    code: &str,
) -> Option<(uuid::Uuid, uuid::Uuid)> {
    let session = session?;
    if session.viewing_as_dri.is_some() || !crate::admin::is_lawyer_tier(Some(&session)) {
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
}
