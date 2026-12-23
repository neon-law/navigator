//! Project page access for Admins and clients.

use axum::{
    extract::{MatchedPath, Path, Request},
    http::StatusCode,
    RequestExt,
};
use store::{access::ClientPortal, application_store::ApplicationStore, projects};

/// Mount a shared handler at the firm and client addresses.
pub(crate) fn shared_route<S: Clone + Send + Sync + 'static>(
    router: axum::Router<S>,
    app_path: &str,
    handler: axum::routing::MethodRouter<S>,
) -> axum::Router<S> {
    let suffix = app_path.strip_prefix("/app").unwrap_or(app_path);
    router
        .route(app_path, handler.clone())
        .route(&format!("/portal{suffix}"), handler)
}

/// Choose the namespace for a client address rendered by either workspace.
pub(crate) fn path_for_role(role: store::persons::Role, path: String) -> String {
    if role == store::persons::Role::Client {
        return path;
    }
    match path.strip_prefix("/portal/") {
        Some(suffix) => format!("/app/{suffix}"),
        None => path,
    }
}

pub(crate) async fn no_store(
    request: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let private = request.uri().path() == "/portal" || request.uri().path().starts_with("/portal/");
    let response = next.run(request).await;
    if private {
        crate::dioxus_app::private_page_response(response).await
    } else {
        response
    }
}

pub(crate) fn access() -> ClientPortal<'static> {
    ClientPortal {
        brand: views::brand::brand_key().as_str(),
    }
}

pub(crate) use views::brand::project_origin;

#[derive(Clone)]
pub(crate) struct WorkspaceFirm(pub String);

/// Firm users carry the same palette on every host and see the owning Firm in the sidebar.
pub(crate) fn apply_firm_mark(request: &mut Request, role: store::persons::Role) {
    use webapp::{app_chrome::AppBrandMark, components::AppLogo};
    let Some(WorkspaceFirm(name)) = request.extensions().get::<WorkspaceFirm>() else {
        return;
    };
    let mark = AppBrandMark {
        logo: Some(AppLogo {
            src: String::new(),
            href: if role == store::persons::Role::Clerk {
                "/app/team"
            } else {
                "/app/home"
            }
            .into(),
            brand_name: name.clone(),
        }),
        firm_name: name.clone(),
        tokens_href: "/public/css/tokens.css".into(),
    };
    request.extensions_mut().insert(mark);
}

/// All reads and writes beneath a Project code share this boundary after route admission.
/// The retired portal redirect only echoes the caller's own path and reads no Project.
pub(crate) async fn admits_page(request: &mut Request) -> Result<bool, StatusCode> {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("", MatchedPath::as_str);
    if !(route.starts_with("/app/projects/{") || route.starts_with("/portal/projects/{"))
        || route.starts_with(crate::project_portal::PROJECT_PORTAL_PATH)
    {
        return Ok(true);
    }
    let Path(params) = request
        .extract_parts::<Path<Vec<String>>>()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let code = params.first().ok_or(StatusCode::BAD_REQUEST)?;
    let session = request.extensions().get::<crate::SessionData>();
    if let Some(admin) = session.filter(|session| session.role == store::persons::Role::Admin) {
        return projects::administrative_project(
            admin.role,
            admin.person_id,
            projects::ProjectLookup::Code(code),
        )
        .await
        .map(|project| project.is_some())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
    }

    let db = request
        .extensions()
        .get::<ApplicationStore>()
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let project = projects::find_by_code(db, code)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let Some(project) = project.filter(|project| access().contains(project)) else {
        return Ok(false);
    };
    let person = session.and_then(|session| session.person_id);
    store::access::can_see_project_as_client(db, person, project.id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::project_origin;

    #[test]
    fn client_links_use_the_project_host_in_the_same_deployment() {
        for (base, expected) in [
            (
                "https://www.guiebshook.com",
                Some("https://www.deleteyourdata.com"),
            ),
            ("https://www.neonlaw.com", Some("https://www.neonlaw.com")),
            ("https://portal.example.org/", None),
        ] {
            assert_eq!(
                project_origin("delete-your-data", base).as_deref(),
                expected
            );
        }
    }

    /// Only a lawyer's address leaves the client namespace.
    #[test]
    fn a_client_address_moves_to_the_workspace_only_for_a_lawyer() {
        use store::persons::Role;
        for (role, path, expected) in [
            (Role::Client, "/portal/projects/a", "/portal/projects/a"),
            (Role::Lawyer, "/portal/projects/a", "/app/projects/a"),
            (Role::Lawyer, "/contact", "/contact"),
        ] {
            assert_eq!(super::path_for_role(role, path.into()), expected);
        }
    }
}
