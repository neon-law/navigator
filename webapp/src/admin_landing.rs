//! The `/admin` console landing, as a Dioxus component (#956 Phase 4).
//!
//! The successor to the `views::pages::admin::landing`. The admin root is
//! a small hub, not a data table: it links to the admin-only surfaces so each
//! has a stable home. The people directory itself lives one click away at
//! `/app/admin/people`.
//!
//! The page has no per-request content beyond the viewer's tier, so the tiles
//! are a compile-time table rather than a loaded view model.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// One link on the admin landing: its label, where it goes and what is there (shown on hover).
type AdminLink = (&'static str, &'static str, &'static str);

/// The prototype's `adminView`: every existing admin page, grouped. External links leave the app in a new tab.
const ADMIN_SECTIONS: &[(&str, &[AdminLink])] = &[
    (
        "People and entities",
        &[
            (
                "Firm",
                crate::firm_show::MY_FIRM_PATH,
                "Your firm’s members: who added them, last sign-in and intake access",
            ),
            (
                "People",
                "/app/admin/people",
                "Every person: roles, records, deactivation and removal",
            ),
            (
                "Entities",
                "/app/admin/entities",
                "Every legal organization the firm tracks",
            ),
            (
                "Entity types",
                "/app/admin/entity-types",
                "The kinds of entity and their jurisdictions",
            ),
            (
                "Addresses",
                "/app/admin/addresses",
                "Postal addresses for people and entities",
            ),
            (
                "Person–entity roles",
                "/app/lawyer/person-entity-roles",
                "Who holds which role at each entity",
            ),
            (
                "Person–project roles",
                "/app/lawyer/person-project-roles",
                "Who works on each matter, and as what",
            ),
        ],
    ),
    (
        "Practice",
        &[
            (
                "Jurisdictions",
                "/app/admin/jurisdictions",
                "Courts and jurisdictions",
            ),
            ("Playbooks", "/app/admin/playbooks", "Practice playbooks"),
            ("Templates", "/app/admin/templates", "Notation templates"),
            ("Drafts", "/app/admin/drafts", "Template drafts"),
            (
                "Questions",
                "/app/admin/questions",
                "The questions notations ask",
            ),
            ("Clause library", "/app/admin/clauses", "Reusable clauses"),
            ("Letters", "/app/admin/letters", "Letters sent and received"),
            (
                "Leads",
                crate::admin_leads::LEADS_PATH,
                "Public contact requests and conversion",
            ),
            (
                "Matter directory",
                crate::matter_directory::MATTER_DIRECTORY_PATH,
                "Every matter, its code, status and lead",
            ),
        ],
    ),
    (
        "Records",
        &[
            ("Notations", "/app/lawyer/notations", "Every notation run"),
            (
                "Answers",
                "/app/lawyer/answers",
                "Answers given to notation questions",
            ),
            (
                "Assets",
                "/app/lawyer/assets",
                "Stored files and authorities",
            ),
            (
                "Disclosures",
                "/app/lawyer/disclosures",
                "Disclosures made on matters",
            ),
            (
                "Relationship logs",
                "/app/lawyer/relationship-logs",
                "The relationship history between people and entities",
            ),
            (
                "Communications",
                "/app/admin/communications",
                "Every communication on record",
            ),
            (
                "Expunge requests",
                "/app/lawyer/expunge-requests",
                "Requests to delete a person’s data",
            ),
        ],
    ),
    (
        "Brands and content",
        &[
            (
                "Brands",
                crate::app_chrome::APP_BRANDS_HREF,
                "Each brand’s website, letterhead, logo, font and social accounts",
            ),
            ("Blog", "/app/admin/blog", "Posts across the brands"),
            ("Social", "/app/social", "Publishing status for each post"),
            (
                "Social calendar",
                "/app/social/calendar",
                "Scheduled brand posts by date",
            ),
            (
                "Plausible",
                "https://plausible.io/sites",
                "Public-site traffic, measured by Plausible",
            ),
        ],
    ),
    (
        "Systems",
        &[
            (
                "Git repositories",
                "/app/admin/git-repositories",
                "Each matter’s repository",
            ),
            (
                "Mailrooms",
                "/app/admin/mailrooms",
                "Inbound mail addresses",
            ),
            (
                "Email log",
                "/app/admin/email-log",
                "Every email Navigator sent",
            ),
            (
                "Scheduled jobs",
                crate::schedules::SCHEDULES_PATH,
                "Cron jobs and their last runs",
            ),
        ],
    ),
];

/// Everything the hub renders: the viewer's tier and the deploy's brand mark,
/// both for the nav chrome. The tiles are compile-time constants, so nothing
/// else crosses the boundary.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct AdminLandingView {
    pub role: ViewerRole,
    /// `None` when the mounted brand configures no mark.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
}

/// Resolve the hub. Admin-only: `require_admin` commits a real `403` for a
/// non-admin caller, the status the `admin_gate` returned, so a direct hit
/// on the generated endpoint cannot render the admin hub.
#[server]
pub async fn admin_landing_view() -> Result<AdminLandingView, ServerFnError> {
    let role = crate::admin_listing::require_admin().await?;
    Ok(AdminLandingView {
        firm_name: crate::app_chrome::firm_name_from_context().await,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
    })
}

/// The `/admin` route entry.
#[component]
pub fn AdminLandingEntry() -> Element {
    let resource = use_server_future(admin_landing_view)?;
    // Clone the view out of the read guard before rendering so the borrow does
    // not outlive it (the `rsx!` output escapes this scope).
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "admin", p { "Failed to load." } }
            }
        }
        None => {
            return rsx! {
                main { id: "admin", p { "Loading…" } }
            }
        }
    };
    admin_landing_body(&view)
}

/// The hub in the redesigned shell. Owners also see the deployment keys, which only they can open.
pub fn admin_landing_body(view: &AdminLandingView) -> Element {
    rsx! {
        document::Title { "Admin · Navigator" }
        crate::redesign::AppShell {
            active: "Admin",
            path: crate::app_chrome::APP_ADMIN_HREF,
            {admin_content(view.role)}
        }
    }
}

pub(crate) fn admin_content(role: ViewerRole) -> Element {
    let owner_links: &[AdminLink] = &[(
        "Deployment keys",
        "/app/owner/keys",
        "Masked deployment keys (Owner only)",
    )];
    rsx! {
        div { id: "admin",
            div { class: "page-head",
                div {
                    h1 { "Admin" }
                    p { "Every admin page, grouped. Owners and Admins only." }
                }
            }
            div { class: "stack admin-hub",
                for (title, links) in ADMIN_SECTIONS.iter() {
                    {section(title, links.iter().chain(if role.is_owner() && *title == "Systems" { owner_links.iter() } else { [].iter() }))}
                }
            }
        }
    }
}

fn section<'a>(title: &str, links: impl Iterator<Item = &'a AdminLink>) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "{title}" } }
            div { class: "card-body", style: "display:flex;flex-wrap:wrap;gap:8px",
                for (label, href, about) in links {
                    if href.starts_with("https://") {
                        a { class: "chip", href: "{href}", title: "{about}", target: "_blank", rel: "noopener", "{label}" }
                    } else {
                        a { class: "chip", href: "{href}", title: "{about}", "{label}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(role: ViewerRole) -> String {
        dioxus_ssr::render_element(admin_content(role))
    }

    #[test]
    fn the_hub_page_wraps_the_tiles_in_the_admin_shell() {
        let view = AdminLandingView {
            role: ViewerRole::Admin,
            ..AdminLandingView::default()
        };
        let page = dioxus_ssr::render_element(admin_landing_body(&view));
        assert!(page.contains(&html(ViewerRole::Admin)), "{page}");
        assert!(page.contains(crate::app_chrome::APP_ADMIN_HREF), "{page}");
    }

    #[test]
    fn the_hub_groups_every_admin_page() {
        let out = html(ViewerRole::Admin);
        for title in [
            "People and entities",
            "Practice",
            "Records",
            "Brands and content",
            "Systems",
        ] {
            assert!(out.contains(&format!("<h2>{title}</h2>")), "{title}: {out}");
        }
        for href in [
            crate::firm_show::MY_FIRM_PATH,
            "/app/admin/people",
            "/app/admin/entities",
            "/app/social",
            "/app/social/calendar",
            crate::matter_directory::MATTER_DIRECTORY_PATH,
            crate::app_chrome::APP_BRANDS_HREF,
            crate::admin_leads::LEADS_PATH,
            crate::schedules::SCHEDULES_PATH,
        ] {
            assert!(out.contains(&format!(r#"href="{href}""#)), "{href}: {out}");
        }
        assert!(
            !out.contains("<table"),
            "the hub is links, not the people table: {out}"
        );
    }

    #[test]
    fn plausible_opens_in_a_new_tab() {
        let out = html(ViewerRole::Admin);
        assert!(
            out.contains(r#"href="https://plausible.io/sites""#),
            "{out}"
        );
        assert!(out.contains(r#"target="_blank""#), "{out}");
        assert!(out.contains(r#"rel="noopener""#), "{out}");
    }

    #[test]
    fn only_owners_see_the_deployment_keys() {
        assert!(!html(ViewerRole::Admin).contains("/app/owner/keys"));
        assert!(html(ViewerRole::Owner).contains("/app/owner/keys"));
    }
}

#[cfg(all(test, feature = "server"))]
mod server_tests {
    use super::admin_landing_view;
    use crate::people::ViewerRole;
    use crate::workspace_agenda::server_harness::serve;
    use store::application_store::ApplicationStore;

    #[tokio::test]
    async fn the_hub_resolves_for_the_admin_tier_and_refuses_everyone_else() {
        let view = serve(
            ViewerRole::Owner,
            None,
            "",
            ApplicationStore::uninitialized(),
            admin_landing_view(),
        )
        .await
        .expect("an owner opens the hub");
        assert_eq!(view.role, ViewerRole::Owner);
        assert!(!view.firm_name.is_empty());
        assert!(serve(
            ViewerRole::Lawyer,
            None,
            "",
            ApplicationStore::uninitialized(),
            admin_landing_view(),
        )
        .await
        .is_err());
    }
}
