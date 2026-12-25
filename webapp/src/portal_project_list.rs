//! The web app's projects list (`/portal/projects`) as a Dioxus component
//! (#641 Phase 3, portal cluster) — the read-only "Your Projects" dashboard.
//!
//! The successor to the `portal::project_list_response`. It scopes the
//! signed-in client's matters through `store::access::ClientPortal::visible_projects`
//! (the visibility layer relocated to `store` in #733 so a `#[server]` function
//! can reach it), aggregates the open/closed KPI summary, and renders the
//! dashboard cards. Read-only — the client clicks a card to the project detail
//! page; there are no forms.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The signed-in viewer's linked `persons.id`, injected into the request by the
/// portal `inject_person_id` layer — a wasm-safe newtype the `#[server]` function
/// extracts to scope the visible matters. `webapp` cannot see the portal
/// `SessionData` where it lives, so it is injected the same way [`ViewerRole`] /
/// [`crate::csrf::CsrfToken`] are. `None` when the session has no linked person.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersonId(pub Option<String>);

/// One project card, in a wasm-safe shape (plain strings — no `store`/`SeaORM`
/// types cross to the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ClientProjectRow {
    pub id: String,
    pub code: String,
    pub name: String,
    pub status: String,
    /// Which house brand's storefront this matter was opened through
    /// (`store::projects::Project::brand`) — `"neon"` or
    /// `"delete-your-data"` today.
    pub brand: String,
}

/// The dashboard KPI summary: open vs closed matters.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ClientProjectsSummary {
    pub open_projects: usize,
    pub closed_projects: usize,
}

/// The rendered client projects dashboard.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ClientProjectsView {
    pub summary: ClientProjectsSummary,
    pub rows: Vec<ClientProjectRow>,
    pub role: ViewerRole,
    /// The deploy's brand mark for the navbar. `None` when the mounted brand
    /// configures none.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The deploy's own firm, for the document title. Resolved from
    /// request-scoped branding so a white-label portal names its operator.
    #[serde(default)]
    pub firm_name: String,
}

/// Fetch the signed-in client's projects dashboard: scope the matters through
/// `store::access::ClientPortal::visible_projects` and aggregate the KPI summary —
/// the same command boundary `project_list_response` used, now server-side of
/// a Dioxus render.
#[server]
pub async fn list_client_projects() -> Result<ClientProjectsView, ServerFnError> {
    let PersonId(person_id) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<PersonId>, _>()
            .await
            .map(|axum::Extension(id)| id)
            .unwrap_or_default();
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let person_id = person_id.and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let axum::Extension(brand) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<views::brand::BrandKey>,
        _,
    >()
    .await?;
    let projects = store::access::ClientPortal {
        brand: brand.as_str(),
    }
    .visible_projects(&application_store, person_id, store::persons::Role::Client)
    .await
    .map_err(|e| ServerFnError::new(e.clone()))?;

    let summary = ClientProjectsSummary {
        open_projects: projects
            .iter()
            .filter(|p| p.status.eq_ignore_ascii_case("open"))
            .count(),
        closed_projects: projects
            .iter()
            .filter(|p| p.status.eq_ignore_ascii_case("closed"))
            .count(),
    };

    let rows = projects
        .into_iter()
        .map(|p| ClientProjectRow {
            id: p.id.to_string(),
            code: p.code,
            name: p.name,
            status: p.status,
            brand: p.brand,
        })
        .collect();

    Ok(ClientProjectsView {
        summary,
        rows,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
    })
}

/// The web app's projects dashboard. Server-side rendered with the matters
/// already in the markup (via [`use_server_future`]), readable before hydration.
#[component]
pub fn ClientProjects() -> Element {
    crate::workspace_page(
        list_client_projects,
        "portal-projects",
        "Failed to load your projects.",
        |view| {
            rsx! {
                document::Title { "{view.firm_name} | Portal" }
                document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
                document::Stylesheet { href: "{view.tokens_href}" }
                crate::redesign::AppShell { active: "Projects", path: "/portal/projects",
                    {client_projects_body(&view)}
                }
            }
        },
    )
}

/// The client's own page (the prototype's portal): their matters, each a row to open, with the open and closed
/// counts above.
fn client_projects_body(view: &ClientProjectsView) -> Element {
    rsx! {
        div { id: "portal-projects",
            div { class: "page-head",
                div {
                    h1 { "Your matters" }
                    p { "Everything {view.firm_name} is handling for you. Open a matter to see its dates, documents and messages." }
                }
            }
            div { class: "dt-stats",
                {kpi_card("Open", view.summary.open_projects, "Currently active")}
                {kpi_card("Closed", view.summary.closed_projects, "Completed")}
            }
            div { class: "card",
                if view.rows.is_empty() {
                    div { class: "empty", "You have no matters yet." }
                }
                for row in view.rows.iter() {
                    a { class: "item", key: "{row.id}", href: "/portal/projects/{row.code}", style: "grid-template-columns:minmax(0,1fr) auto",
                        div { class: "what",
                            b { "{row.name}" }
                            span { "{crate::brand_website::BrandWebsite::from_key(&row.brand).attached_line()}" }
                        }
                        span { class: if row.status == "closed" { "tag grey" } else { "tag green" }, "{status_word(&row.status)}" }
                    }
                }
            }
        }
    }
}

/// A matter's status as a client reads it: the stored word, capitalized, with underscores as spaces.
fn status_word(status: &str) -> String {
    let mut chars = status.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars)
            .collect::<String>()
            .replace('_', " ")
    })
}

/// One KPI tile on the dashboard.
fn kpi_card(label: &str, value: usize, hint: &str) -> Element {
    rsx! {
        div { class: "card dt-stat", title: "{hint}",
            b { "{value}" }
            span { "{label}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: &str, status: &str) -> ClientProjectRow {
        ClientProjectRow {
            id: code.into(),
            code: code.into(),
            name: format!("Matter {code}"),
            status: status.into(),
            brand: "neon".into(),
        }
    }

    /// Matters that cannot be read are an error, never an empty list.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn an_unreadable_matter_list_is_not_shown_as_empty() {
        use crate::workspace_agenda::server_harness::serve_with;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let person = store::test_support::dri_person(&db).await;
            let read = || {
                serve_with(
                    views::brand::BrandKey::Neon,
                    ViewerRole::Client,
                    Some(person),
                    "",
                    db.clone(),
                    list_client_projects(),
                )
            };
            assert!(read().await.unwrap().rows.is_empty());
            store::test_support::hide_table(&pg, "project_list").await;
            assert!(read().await.is_err());
        })
        .await;
    }

    /// The prototype's portal list: the client's matters as rows to open, with open and closed counts.
    #[test]
    fn the_client_sees_their_matters_as_rows_with_the_counts() {
        let view = ClientProjectsView {
            summary: ClientProjectsSummary {
                open_projects: 1,
                closed_projects: 1,
            },
            rows: vec![row("acme", "open"), row("old", "closed")],
            firm_name: "Guieb & Shook P.C.".into(),
            ..ClientProjectsView::default()
        };
        let html = dioxus_ssr::render_element(client_projects_body(&view));
        assert!(
            html.contains("<h1>Your matters</h1>") && html.contains("Guieb &#38; Shook P.C."),
            "{html}"
        );
        assert!(
            html.contains(r#"class="card dt-stat""#) && html.contains("<span>Closed</span>"),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/portal/projects/acme""#) && html.contains("<b>Matter acme</b>"),
            "{html}"
        );
        assert!(
            html.contains(r#"<span class="tag green">Open</span>"#),
            "{html}"
        );
        assert!(
            html.contains(r#"<span class="tag grey">Closed</span>"#),
            "{html}"
        );
    }

    #[test]
    fn a_client_with_no_matters_is_told_so() {
        let html = dioxus_ssr::render_element(client_projects_body(&ClientProjectsView::default()));
        assert!(html.contains("You have no matters yet."), "{html}");
    }
}
