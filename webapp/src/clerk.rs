//! The supervised Clerk rendering of the matter surface (`/app/projects` and
//! `/app/projects/{code}`) as Dioxus
//! components (#956 Phase 4) — the supervised, read-only Project lens.
//!
//! Project visibility uses the Clerk's firm-side participation and licensed supervising lawyer.
//! The overview shows matter facts, collaboration resources and a link to court-date proposals.
//! The proposal queue reads the supervised Project API. Returned revisions include the lawyer's
//! correction reason, and only the lawyer's workbench offers a decision or opens a filed Authority.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "server")]
use crate::csrf::CsrfToken;
use crate::people::ViewerRole;
#[cfg(feature = "server")]
use crate::portal_project_list::PersonId;

/// One supervised matter, in a wasm-safe shape (plain strings — no
/// `store`/`SeaORM` types cross to the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ClerkProjectRow {
    pub id: String,
    /// The Project code, which keys the matter page.
    pub code: String,
    pub name: String,
    pub status: String,
    /// The display name of the licensed lawyer accountable for the matter. Never
    /// empty: a matter whose supervisor could not be resolved is not visible.
    pub lawyer_dri: String,
}

/// The rendered Clerk projects list.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ClerkProjectsView {
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The supervised matters. Empty both when the Clerk has no assignments yet
    /// and when the surface is hidden — [`ClerkProjectsView::found`] tells them
    /// apart.
    pub rows: Vec<ClerkProjectRow>,
    /// The surface exists for this viewer (they hold the `clerk` role). `false`
    /// renders the not-found body under a committed `404`, the same answer the
    /// handler gave a non-Clerk.
    pub found: bool,
    pub role: ViewerRole,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
}

/// The rendered Clerk project detail page.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ClerkProjectDetailView {
    #[serde(default)]
    pub court_date_review: bool,
    /// The court-date queue, loaded only for the court-date review view.
    #[serde(default)]
    pub court_dates: Vec<crate::court_date_review::CourtDateRow>,
    /// The matter's page strip from its synced `pages:`, clerk lens.
    #[serde(default)]
    pub page_tabs: Vec<crate::sections::page::PageTab>,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The matter, or `None` when it is not visible to this Clerk (an unknown
    /// id, another Clerk's matter, or a non-Clerk caller) — rendered as
    /// not-found under a committed `404`.
    pub project: Option<ClerkProjectRow>,
    /// The matter's six collaboration resources, read-only. A Clerk is a firm
    /// tier, so all six are visible; `can_configure` is `false`, because a
    /// supervised non-lawyer reads the matter's working surfaces without
    /// holding authority to change them.
    #[serde(default)]
    pub resources: crate::project_resources::ProjectResourcesView,
    pub role: ViewerRole,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
    /// The session CSRF token for the page's forms.
    #[serde(default)]
    pub csrf_token: String,
}

/// Read the injected viewer tier, defaulting to the least-privileged tier when
/// the request did not carry it (a direct hit on the generated `#[server]`
/// endpoint need not run behind the route's auth + embedded Rego policy gate).
#[cfg(feature = "server")]
async fn injected_role() -> ViewerRole {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default()
}

/// Read the injected `persons.id` of the signed-in viewer. `None` when the
/// session carries no linked person — fail-closed, so the loader sees nothing.
#[cfg(feature = "server")]
async fn injected_person_id() -> Option<uuid::Uuid> {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<PersonId>, _>()
        .await
        .ok()
        .and_then(|axum::Extension(id)| id.0)
        .and_then(|raw| raw.parse::<uuid::Uuid>().ok())
}

/// Commit a `404` and wrap a query error as a `500`, mirroring the
/// handler's `not_found` / `internal_error` responses.
#[cfg(feature = "server")]
fn commit_not_found() {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
}

#[cfg(feature = "server")]
fn server_error(e: impl std::fmt::Display) -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        None,
    );
    ServerFnError::new(e.to_string())
}

/// Load the supervised matters for the signed-in Clerk.
///
/// The exact-role check is repeated here rather than left to the route layers:
/// Admin's general embedded Rego policy bypass must not turn `/clerk` into another admin
/// workbench, and a direct hit on the generated endpoint carries no gate at all.
/// A non-Clerk caller gets the handler's `404` — the surface is hidden from
/// them, not merely refused.
#[server]
pub async fn get_clerk_projects() -> Result<ClerkProjectsView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(get_clerk_projects_data())).await
}

#[cfg(feature = "server")]
async fn get_clerk_projects_data() -> Result<ClerkProjectsView, ServerFnError> {
    let role = injected_role().await;
    let firm_name = crate::app_chrome::firm_name_from_context().await;
    let Some(person_id) = injected_person_id()
        .await
        .filter(|_| role == ViewerRole::Clerk)
    else {
        commit_not_found();
        return Ok(ClerkProjectsView {
            role,
            firm_name,
            ..ClerkProjectsView::default()
        });
    };

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    // The lens resolves each matter's supervising lawyer as part of deciding
    // visibility, so there is no second lookup and no way to render a matter
    // whose supervisor could not be named.
    let supervised = store::access::supervised_projects(&application_store, person_id)
        .await
        .map_err(server_error)?;

    Ok(ClerkProjectsView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name,
        rows: supervised
            .into_iter()
            .map(|(project, supervisor)| ClerkProjectRow {
                id: project.id.to_string(),
                code: project.code,
                name: project.name,
                status: project.status,
                lawyer_dri: supervisor.name,
            })
            .collect(),
        found: true,
        role,
    })
}

/// Load one supervised matter for the signed-in Clerk. Visibility and the
/// supervisor disclosure are the same answer as the list's, so the detail page
/// cannot disagree with the list about who supervises a matter. Anything the
/// Clerk may not see — a non-Clerk caller, an unknown id, another Clerk's matter
/// — is the same `404`.
#[server]
pub async fn get_clerk_project() -> Result<ClerkProjectDetailView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(get_clerk_project_data())).await
}

#[cfg(feature = "server")]
async fn get_clerk_project_data() -> Result<ClerkProjectDetailView, ServerFnError> {
    let axum::extract::Path(code) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<String>, _>()
            .await?;
    let role = injected_role().await;
    let firm_name = crate::app_chrome::firm_name_from_context().await;
    let tokens_href = crate::app_chrome::app_tokens_href_from_context().await;
    let csrf_token =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<CsrfToken>, _>()
            .await
            .map(|axum::Extension(token)| token.0)
            .unwrap_or_default();
    let not_found = |role| {
        commit_not_found();
        Ok(ClerkProjectDetailView {
            court_date_review: false,
            court_dates: Vec::new(),
            page_tabs: Vec::new(),
            tokens_href: tokens_href.clone(),
            firm_name: firm_name.clone(),
            project: None,
            resources: crate::project_resources::ProjectResourcesView::default(),
            role,
            csrf_token: csrf_token.clone(),
        })
    };
    let Some(person_id) = injected_person_id()
        .await
        .filter(|_| role == ViewerRole::Clerk)
    else {
        return not_found(role);
    };

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let supervised = store::access::supervised_projects(&application_store, person_id)
        .await
        .map_err(server_error)?;
    let Some((project, supervisor)) = supervised
        .into_iter()
        .find(|(project, _supervisor)| project.code == code)
    else {
        return not_found(role);
    };

    let resources = crate::project_resources::ProjectResourcesView {
        resources: crate::project_resources::visible_resources(
            &crate::project_resources::ProjectResourceLinks {
                client_submissions_folder_id: None,
                private_slack_channel_url: project.internal_slack_channel_url.clone(),
                private_slack_channel_id: project.internal_slack_channel_id.clone(),
                private_notion_page_url: project.private_notion_page_url.clone(),
                drive_folder_id: None,
                shared_slack_channel_url: project.external_slack_channel_url.clone(),
                shared_notion_page_url: project.shared_notion_page_url.clone(),
                calendar_id: project.calendar_id.clone(),
                booking_url: project.booking_url.clone(),
            }
            .for_firm(crate::project_resources::firm_integrations(project.firm_id).await),
            role,
        ),
        // Read-only: a Clerk holds no authority to change a matter.
        can_configure: false,
        project_code: project.code.clone(),
    };
    let page_tabs = crate::sections::page::stored_page_tabs(
        &application_store,
        project.id,
        &project.code,
        store::access::MatterViewer::Clerk,
    )
    .await;
    let court_date_review = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<crate::lawyer_project_detail::MatterQuery>,
        _,
    >()
    .await
    .is_ok_and(|axum::extract::Query(query)| query.review.as_deref() == Some("court-dates"));
    Ok(ClerkProjectDetailView {
        court_dates: crate::court_date_review::load_rows(
            &application_store,
            store::persons::Role::Clerk,
            Some(person_id),
            project.id,
            court_date_review,
        )
        .await
        .map_err(server_error)?,
        court_date_review,
        page_tabs,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name,
        project: Some(ClerkProjectRow {
            id: project.id.to_string(),
            code: project.code,
            name: project.name,
            status: project.status,
            lawyer_dri: supervisor.name,
        }),
        resources,
        role,
        csrf_token,
    })
}

/// The page body shown when the Clerk surface does not exist for this viewer.
fn clerk_not_found(heading: &str, message: &str) -> Element {
    rsx! {
        h1 { "{heading}" }
        p { class: "nav-muted", "{message}" }
    }
}

/// The Clerk matter list. Server-side rendered with the supervised
/// matters already in the markup — readable before hydration, each card a real
/// anchor to the matter's detail page.
#[component]
pub fn ClerkProjects() -> Element {
    let resource = use_server_future(get_clerk_projects)?;

    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "clerk-projects", class: "nav-theme", p { "Failed to load your projects." } }
            };
        }
        None => {
            return rsx! {
                main { id: "clerk-projects", class: "nav-theme", p { "Loading…" } }
            };
        }
    };

    rsx! {
        document::Title { "{view.firm_name} | Clerk projects" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        if view.found {
            crate::redesign::AppShell { active: "Projects", path: "/app/projects", {clerk_list_body(&view)} }
        } else {
            {clerk_list_body(&view)}
        }
    }
}

/// The clerk's matters: each one a row naming its supervising lawyer.
fn clerk_list_body(view: &ClerkProjectsView) -> Element {
    if !view.found {
        return clerk_not_found("Not found", "This page is not available.");
    }
    rsx! {
        div { id: "clerk-projects",
            div { class: "page-head",
                div {
                    h1 { "Matters you support" }
                    p { "A read-only coordination view. Your supervising lawyer is named on every matter; legal advice, drafts, documents, approvals, Git and conversations are not available here." }
                }
            }
            div { class: "card",
                if view.rows.is_empty() {
                    div { class: "empty",
                        "No supervised projects are assigned to you. A project appears here only after an administrator records your firm-side participation and a licensed lawyer is its disclosed lawyer DRI."
                    }
                }
                for row in view.rows.iter() {
                    a { class: "item", key: "{row.id}", href: "/app/projects/{row.code}", style: "grid-template-columns:minmax(0,1fr) auto",
                        div { class: "what",
                            b { "{row.name}" }
                            span { span { class: "code", "{row.code}" } "Supervised by " strong { "{row.lawyer_dri}" } }
                        }
                        span { class: "tag grey", "{row.status}" }
                    }
                }
            }
        }
    }
}

/// The Clerk matter page — the matter's name,
/// status, and supervising lawyer, plus the limited-access disclosure. The one
/// form opens the matter's existing client rendering, and the server rechecks
/// the Clerk's supervised access before switching the session.
#[component]
pub fn ClerkProjectDetail() -> Element {
    let resource = use_server_future(get_clerk_project)?;

    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "clerk-project-detail", class: "nav-theme", p { "Failed to load the project." } }
            };
        }
        None => {
            return rsx! {
                main { id: "clerk-project-detail", class: "nav-theme", p { "Loading…" } }
            };
        }
    };

    rsx! {
        document::Title { "{view.firm_name} | Clerk project" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        if view.project.is_some() {
            crate::redesign::AppShell { active: "Projects", path: "/app/projects", {clerk_detail_body(&view)} }
        } else {
            {clerk_detail_body(&view)}
        }
    }
}

/// The prototype's clerk view: who supervises, the facts, the matter's resources or court-date proposals, and what a
/// clerk cannot see.
fn clerk_detail_body(view: &ClerkProjectDetailView) -> Element {
    let Some(project) = view.project.as_ref() else {
        return rsx! {
            {clerk_not_found("Not found", "This project is not available to you.")}
            p { a { href: "/app/projects", "Back to matters" } }
        };
    };
    let current = if view.court_date_review {
        crate::sections::page::clerk_court_dates_href(&project.code)
    } else {
        crate::sections::page::MatterTab::Overview.href(&project.code)
    };
    rsx! {
        div { id: "clerk-project-detail",
            nav { class: "crumb", a { href: "/app/projects", "Matters" } " / {project.code}" }
            div { class: "page-head",
                div {
                    h1 { "{project.name}" }
                    p { "Supervised by {project.lawyer_dri} (lead attorney). A clerk sees facts and logistics only." }
                }
            }
            {crate::sections::page::tab_strip(&view.page_tabs, &current)}
            div { class: "two",
                div { class: "stack",
                    div { class: "card",
                        div { class: "card-head", h2 { "Facts" } }
                        dl { class: "facts clerk-facts",
                            dt { "Matter" } dd { span { class: "code", "{project.code}" } }
                            dt { "Project status" } dd { "{project.status}" }
                            dt { "Supervising lawyer" } dd { "{project.lawyer_dri}" }
                        }
                    }
                    if view.court_date_review {
                        crate::court_date_review::CourtDateReview {
                            project_id: project.id.clone(), project_code: project.code.clone(), csrf: view.csrf_token.clone(), supervised: true,
                            rows: view.court_dates.clone(),
                        }
                    } else {
                        crate::project_resources::ProjectResourcesPanel { view: view.resources.clone() }
                    }
                }
                div { class: "stack",
                    div { class: "callout", role: "note",
                        strong { "Limited access. " }
                        "Legal advice, drafting, approval, filing, Git, MCP, A2A, and conversations are not available on this surface. Hidden from clerks: documents, notes and legal work, Tasks and Billing."
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> ClerkProjectRow {
        ClerkProjectRow {
            id: "p1".into(),
            code: "acme".into(),
            name: "Acme v. Roe".into(),
            status: "open".into(),
            lawyer_dri: "Nicholas Shook".into(),
        }
    }

    /// Each supported matter is a row naming the lawyer who supervises the clerk on it.
    #[test]
    fn the_clerk_list_names_each_supervising_lawyer() {
        let view = ClerkProjectsView {
            found: true,
            rows: vec![row()],
            ..ClerkProjectsView::default()
        };
        let html = dioxus_ssr::render_element(clerk_list_body(&view));
        assert!(
            html.contains(r#"href="/app/projects/acme""#) && html.contains("<b>Acme v. Roe</b>"),
            "{html}"
        );
        assert!(
            html.contains("Supervised by <strong>Nicholas Shook</strong>"),
            "{html}"
        );
    }

    /// The prototype's clerk view: who supervises, the facts, and what a clerk cannot see.
    #[test]
    fn the_clerk_view_shows_facts_and_what_is_hidden() {
        let view = ClerkProjectDetailView {
            project: Some(row()),
            ..ClerkProjectDetailView::default()
        };
        let html = dioxus_ssr::render_element(clerk_detail_body(&view));
        assert!(html.contains("<h1>Acme v. Roe</h1>"), "{html}");
        assert!(
            html.contains("Supervised by Nicholas Shook (lead attorney)"),
            "{html}"
        );
        assert!(
            html.contains("<dt>Supervising lawyer</dt><dd>Nicholas Shook</dd>"),
            "{html}"
        );
        assert!(html.contains("Hidden from clerks"), "{html}");
    }
}
