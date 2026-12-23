//! Access telemetry for successful Project page renders, including each
//! client preview a firm-side participant opens, on the matter page or on a
//! client workspace page that previews it.

use axum::extract::Request;
use axum::{
    extract::{MatchedPath, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::Response,
};

use crate::session::SessionData;

/// Log one successful, authorized render of a Project page, with the client
/// preview it rendered (`client`, `client-dri`) or `none`.
///
/// The middleware is attached only to GET page routes, but it also checks the
/// matched route and response status so redirects, refusals, API calls, and
/// static portal assets cannot become visits. `MatchedPath` is the route
/// template Axum stores in request extensions for middleware and extractors:
/// <https://docs.rs/axum/latest/axum/extract/struct.MatchedPath.html>.
pub(crate) async fn log_project_visit(
    State(application_store): State<store::application_store::ApplicationStore>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() != Method::GET {
        return next.run(request).await;
    }
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned());
    let session = request.extensions().get::<SessionData>().cloned();
    let brand = request
        .extensions()
        .get::<views::brand::BrandKey>()
        .copied();
    // A client workspace page names its previewed matter in `of`; without one
    // it is the client's own page, not a visit to any one matter.
    let project_code = webapp::client_preview::portal_preview(request.uri())
        .map(|(code, _)| code)
        .or_else(|| {
            route
                .as_deref()
                .filter(|route| is_project_page_route(route))
                .and_then(|_| project_code_from_path(request.uri().path()))
        })
        .or_else(|| {
            route
                .as_deref()
                .and_then(webapp::client_workspace::ClientPage::from_path)
                .and(request.uri().query())
                .and_then(webapp::client_workspace::matter_of)
        })
        .map(str::to_owned);
    let requested = request
        .uri()
        .query()
        .and_then(webapp::client_preview::ClientPreview::parse);

    let response = next.run(request).await;
    if response.status() != StatusCode::OK {
        return response;
    }

    let (Some(route), Some(session), Some(project_code)) = (route, session, project_code) else {
        return response;
    };
    let Some(person_id) = session.person_id else {
        return response;
    };
    let Ok(Some(project)) = store::projects::find_by_code(&application_store, &project_code).await
    else {
        return response;
    };

    let preview = match requested {
        // The same rule the page applied: only a firm-side participant's
        // request renders a preview, so only theirs is logged as one.
        Some(_) => store::access::matter_viewer(
            &application_store,
            Some(person_id),
            session.role,
            project.id,
        )
        .await
        .ok()
        .and_then(|viewer| webapp::client_preview::preview_for(viewer, requested)),
        None => None,
    };
    tracing::info!(
        target: "audit",
        audit = true,
        person_id = %person_id,
        project_id = %project.id,
        route = %route,
        brand = brand.map(views::brand::BrandKey::as_str),
        role = session.role.as_str(),
        preview = preview.map_or("none", webapp::client_preview::ClientPreview::slug),
        "project visited"
    );
    response
}

fn is_project_page_route(route: &str) -> bool {
    let path = route
        .strip_prefix("/portal")
        .map(|suffix| format!("/app{suffix}"));
    let route = path.as_deref().unwrap_or(route);
    route
        .strip_prefix("/app/projects/{project_code}/")
        .is_some_and(|segment| {
            webapp::sections::page::MatterTab::ROUTED
                .iter()
                .any(|tab| tab.segment() == segment)
        })
        || matches!(
            route,
            "/app/projects/{project_code}"
                | "/app/projects/{project_code}/edit"
                | "/app/projects/{project_code}/people/new"
                | "/app/projects/{project_code}/people/{role_id}/edit"
                | "/app/projects/{project_code}/notations/new"
                | "/app/projects/{project_code}/documents/{doc_id}"
                | "/app/projects/{project_code}/conversation"
                | "/app/projects/{project_code}/intake/{notation_id}"
                | "/app/projects/{project_code}/review/{doc_id}"
                | "/app/projects/{project_code}/{page_slug}"
        )
}

pub(crate) fn project_code_from_path(path: &str) -> Option<&str> {
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    (matches!(segments.next(), Some("app" | "portal")) && segments.next() == Some("projects"))
        .then(|| segments.next())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{is_project_page_route, project_code_from_path};

    #[test]
    fn only_project_page_templates_are_visits() {
        assert!(is_project_page_route("/app/projects/{project_code}"));
        assert!(is_project_page_route(
            "/app/projects/{project_code}/participants"
        ));
        assert!(is_project_page_route(
            "/app/projects/{project_code}/documents/{doc_id}"
        ));
        assert!(!is_project_page_route("/app/projects"));
        assert!(!is_project_page_route("/app/api/projects/{id}"));
        assert!(!is_project_page_route(
            "/app/projects/{project_code}/documents/{doc_id}/download"
        ));
    }

    #[test]
    fn project_code_is_read_only_from_the_resolved_path() {
        assert_eq!(
            project_code_from_path("/app/projects/sample-litigation/documents/abc"),
            Some("sample-litigation")
        );
        assert_eq!(project_code_from_path("/app/projects"), None);
        assert_eq!(project_code_from_path("/app/api/projects/abc"), None);
    }

    /// Only a signed-in person's successful page read of a known matter is a
    /// visit; anything else passes through unlogged.
    #[tokio::test]
    async fn a_visit_is_one_known_persons_successful_page_read() {
        use axum::{body::Body, http::Request, http::StatusCode, routing::any, Router};
        use std::sync::{Arc, Mutex};
        use tower::ServiceExt as _;

        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        store::test_support::with_native_application_fixture(|db, _| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Visited matter",
                "visit-lawyer@example.test",
            )
            .await;
            crate::test_tracing::ensure_callsite_interest();
            let logged = Buf::default();
            let writer = logged.clone();
            let subscriber = tracing_subscriber::fmt()
                .json()
                .with_writer(move || writer.clone())
                .finish();
            let _guard = tracing::subscriber::set_default(subscriber);
            let app = Router::new()
                .route("/app/projects/{project_code}", any(|| async { "page" }))
                .layer(axum::middleware::from_fn_with_state(
                    db.clone(),
                    super::log_project_visit,
                ));
            let visit = async |method: &str, code: &str, session: &crate::SessionData| {
                let mut request = Request::builder()
                    .method(method)
                    .uri(format!("/app/projects/{code}"))
                    .body(Body::empty())
                    .unwrap();
                request.extensions_mut().insert(session.clone());
                let response = app.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let taken = std::mem::take(&mut *logged.0.lock().unwrap());
                String::from_utf8(taken).unwrap()
            };
            let mut unnamed = session.clone();
            unnamed.person_id = None;
            for unlogged in [
                visit("POST", &project.code, &session).await,
                visit("GET", &project.code, &unnamed).await,
                visit("GET", "no-such-matter", &session).await,
            ] {
                assert!(!unlogged.contains("project visited"));
            }
            let seen = visit("GET", &project.code, &session).await;
            assert!(seen.contains("project visited"));
            assert!(seen.contains(&project.id.to_string()));
            assert!(seen.contains("\"preview\":\"none\""));
        })
        .await;
    }
}
