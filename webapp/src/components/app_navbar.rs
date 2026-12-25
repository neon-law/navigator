//! The shared navbar used by the authenticated `/app` pages that render the
//! Dioxus application chrome. Legacy native-form pages reuse its
//! [`AppProfileMenu`] leaf so the viewer affordance stays consistent there too.
//!
//! Before this component each `/app` page hand-wrote its own `nav.lawyer-nav`,
//! and they drifted: the workbench offered Admin, the matter list offered
//! neither Lawyer nor Admin, and the filed-document page still pointed at the
//! retired `/lawyer` and `/admin` prefixes. One component renders the row so a
//! new page cannot invent a fourth variant.
//!
//! Presentation only, and a leaf: it takes the destinations it should render and
//! never derives them from a role or a URL. [`crate::app_chrome`] owns that
//! mapping and is where the role gate is unit-tested.
//!
//! The brand mark is a prop for the same reason [`crate::components::SiteHeader`]
//! takes one — this crate is shared, and a white-label deploy mounting these
//! pages publishes its own mark, not the firm's.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One destination in the `/app` navbar.
///
/// `Serialize`/`Deserialize` because it crosses the server-function boundary
/// inside a page's view struct; `PartialEq` because Dioxus diffs props.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppNavLink {
    pub label: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

impl AppNavLink {
    #[must_use]
    pub fn new(label: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            href: href.into(),
            count: None,
        }
    }
}

fn destination_icon(label: &str) -> Element {
    use crate::components::icon::{Icon, IconName};
    let name = match label {
        "Home" => IconName::HouseDoorFill,
        "Deadlines" => IconName::Circle,
        "Tasks" => IconName::CheckLg,
        "Projects" => IconName::LibraScales,
        "Inbox" => IconName::EnvelopeFill,
        "Contacts" | "Assistant Chat" => IconName::ChatDotsFill,
        "Calendar" => IconName::PencilSquare,
        "Documents" => IconName::Folder,
        "Notations" => IconName::JournalText,
        "Billing" => IconName::Bank2,
        "Reports" => IconName::Diagram3Fill,
        "Content" => IconName::TreeFill,
        "Firm" => IconName::BuildingFill,
        "Admin" => IconName::ShieldLock,
        _ => return rsx! {},
    };
    rsx! { Icon { name } }
}

/// The brand mark the navbar renders at its trailing edge.
///
/// `src` is the image, `href` where the mark links, and `brand_name` names the
/// deploy for the anchor's accessible label. The image itself is decorative
/// (`alt=""`) — the label already carries the name, so a screen reader that
/// announced both would say it twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLogo {
    pub src: String,
    pub href: String,
    pub brand_name: String,
}

/// The authenticated navigation rail, mobile destinations, and workspace actions.
/// Pages supplying `main_id` expose a keyboard shortcut past the navigation.
///
/// `logo` is `None` for a deploy that configures no mark, which renders the row
/// of links alone rather than a broken image.
#[component]
pub fn AppNavbar(
    destinations: Vec<AppNavLink>,
    #[props(default)] logo: Option<AppLogo>,
    #[props(default)] main_id: Option<String>,
) -> Element {
    // Pages with matter-specific client branding supply their own mark. Other
    // pages inherit the authenticated request's mark across SSR and hydration.
    let inherited = use_server_cached(|| {
        #[cfg(feature = "server")]
        if let Some(context) = dioxus_fullstack_core::FullstackContext::current() {
            return context
                .parts_mut()
                .extensions
                .get::<crate::app_chrome::AppBrandMark>()
                .and_then(|mark| mark.logo.clone());
        }
        None::<AppLogo>
    });
    let logo = logo.or(inherited);
    let (account, workspace): (Vec<_>, Vec<_>) = destinations.into_iter().partition(|link| {
        matches!(
            link.href.as_str(),
            crate::app_chrome::APP_PROFILE_HREF | crate::app_chrome::APP_SIGN_OUT_HREF
        )
    });
    let (mobile, more): (Vec<_>, Vec<_>) = workspace.iter().partition(|link| {
        matches!(
            link.href.split('?').next().unwrap_or_default(),
            "/app/home"
                | "/app/team"
                | "/app/calendar"
                | "/app/deadlines"
                | crate::app_chrome::APP_PROJECTS_HREF
        )
    });
    let lawyer = workspace
        .iter()
        .any(|link| link.label == "Home" && link.href != crate::app_chrome::APP_TEAM_HREF);
    let deadline_url = workspace
        .iter()
        .find(|link| link.label == "Deadlines")
        .map(|link| link.href.as_str());
    rsx! {
        if let Some(main_id) = main_id {
            a { class: "workspace-skip", href: "#{main_id}", "Skip to main content" }
        }
        nav { class: "lawyer-nav", "aria-label": "Application",
            div { class: "workspace-links",
                for (index, link) in workspace.iter().enumerate() {
                    if matches!(link.label.as_str(), "Billing" | "Notations") && !workspace[..index].iter().any(|previous| previous.label == "Billing") {
                        span { class: "workspace-group", "Practice" }
                    }
                    if matches!(link.label.as_str(), "Firm" | "Admin") && !workspace[..index].iter().any(|previous| previous.label == "Firm") {
                        span { class: "workspace-group", "Firm" }
                    }
                    a { class: "nav-link", href: "{link.href}", {destination_icon(&link.label)} "{link.label}"
                        if let Some(count) = link.count { span {class:"workspace-count","{count}"} }
                    }
                }
            }
            div { class: "workspace-mobile",
                for link in mobile { a { class: "nav-link", href: "{link.href}", "{link.label}" } }
                details {
                    summary { "More" }
                    div { class: "workspace-mobile-menu",
                        for link in more.into_iter().chain(&account) {
                            a { class: "nav-link", href: "{link.href}", "{link.label}" }
                        }
                    }
                }
            }
            AppProfileMenu { destinations: account }
            if let Some(logo) = logo.as_ref() {
                a {
                    class: "lawyer-nav__brand",
                    href: "{logo.href}",
                    "aria-label": "{logo.brand_name} home",
                    if logo.src.is_empty() {
                        span { class: "workspace-firm-name", "{logo.brand_name}" }
                    } else { img {
                        class: "lawyer-nav__logo",
                        src: "{logo.src}",
                        alt: "",
                        width: "28",
                        height: "28",
                    } }
                }
            }
        }
        nav { class: "workspace-tools", "aria-label": "Workspace actions",
            button { r#type:"button", class:"workspace-search", "data-nav-palette-open":"true",
                "aria-haspopup": "dialog",
                "aria-keyshortcuts": "Meta+K Control+K",
                "Search" kbd { "aria-hidden": "true", "⌘ K" }
            }
            if lawyer {
                a { class:"workspace-tool-link", href:crate::billing_dashboard::PATH, "Time entries" }
                if let Some(deadlines) = deadline_url {
                    details { class: "workspace-create",
                        summary { class: "nav-link", "Reminders" }
                        div { class: "workspace-create__menu",
                            for (status, label) in [("overdue", "Overdue deadlines"), ("week", "Due this week")] {
                                a { class: "nav-link", href: deadline_filter_href(deadlines,status), "{label}" }
                            }
                            a { class: "nav-link", href: "{deadlines}#deadline-proposals", "Deadline Proposals" }
                        }
                    }
                }
                crate::project_billing::RunningTimer {}
                details { class: "workspace-create",
                    summary { class:"nav-btn nav-btn--primary", "New" }
                    div { class:"workspace-create__menu",
                        a { class:"nav-link", href:"/app/projects/new", "New matter" }
                        if let Some(deadlines) = workspace.iter().find(|link| link.label == "Deadlines") {
                            a { class:"nav-link", href:"{deadlines.href}#deadline-proposals", "Review a proposed deadline or court date" }
                        }
                        if let Some(calendar) = workspace.iter().find(|link| link.label == "Calendar") {
                            a { class:"nav-link", href:"{calendar.href}#book-meeting", "Book a meeting" }
                        }
                        if let Some(tasks) = workspace.iter().find(|link| link.label == "Tasks") {
                            a { class:"nav-link", href:"{tasks.href}#new-task", "Task" }
                        }
                        a { class:"nav-link", href: "{crate::billing_dashboard::PATH}#quick", "Time entry" }
                    }
                }
            }
        }
    }
}

fn deadline_filter_href(deadlines: &str, status: &str) -> String {
    let separator = if deadlines.contains('?') { '&' } else { '?' };
    format!("{deadlines}{separator}status={status}")
}

/// The avatar trigger and disclosure shared by migrated and legacy `/app`
/// routes. Keeping this leaf separate lets a native-form page retain its
/// existing links while gaining the same authenticated profile affordance.
#[component]
pub fn AppProfileMenu(
    destinations: Vec<AppNavLink>,
    #[props(default = true)] shortcuts: bool,
) -> Element {
    rsx! {
        // Every authenticated page renders this menu, so it is the one place the
        // keyboard-shortcut host mounts with no per-page wiring.
        if shortcuts { crate::keyboard::ShortcutHost {} }
        details { class: "lawyer-nav__profile",
            summary {
                class: "lawyer-nav__profile-trigger",
                "aria-label": "Open profile menu",
                img {
                    class: "lawyer-nav__avatar",
                    src: "/app/me/avatar",
                    alt: "Your profile photo",
                    width: "36",
                    height: "36",
                }
                span { class: "lawyer-nav__profile-chevron", "⌄" }
            }
            div { class: "lawyer-nav__profile-menu",
                for link in destinations.iter() {
                    a { class: "nav-link", href: "{link.href}", "{link.label}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssr(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn logo() -> AppLogo {
        AppLogo {
            src: "/public/img/logo.svg".to_string(),
            href: "/".to_string(),
            brand_name: "Example Law".to_string(),
        }
    }

    #[test]
    fn renders_every_supplied_destination_in_order() {
        fn app() -> Element {
            rsx! {
                AppNavbar {
                    destinations: vec![
                        AppNavLink::new("Projects", "/app/projects"),
                        AppNavLink::new("Lawyer", "/app/lawyer"),
                        AppNavLink::new("Sign out", "/auth/logout"),
                    ],
                }
            }
        }

        let html = ssr(app);
        let projects = html.find("Projects").expect("Projects present");
        let lawyer = html.find("Lawyer").expect("Lawyer present");
        let sign_out = html.find("Sign out").expect("Sign out present");
        let account = html.find("<details").expect("account disclosure present");
        assert!(lawyer < account && account < sign_out, "{html}");
        assert!(projects < lawyer && lawyer < sign_out, "{html}");
        assert!(html.contains(r#"class="lawyer-nav""#), "{html}");
        assert!(html.contains(r#"aria-label="Application""#), "{html}");
    }

    #[test]
    fn renders_the_configured_brand_mark_after_the_destinations() {
        fn app() -> Element {
            rsx! {
                AppNavbar {
                    destinations: vec![AppNavLink::new("Sign out", "/auth/logout")],
                    logo: Some(logo()),
                }
            }
        }

        let html = ssr(app);
        assert!(html.contains(r#"src="/public/img/logo.svg""#), "{html}");
        assert!(html.contains(r#"aria-label="Example Law home""#), "{html}");
        // The mark is decorative: the anchor's label carries the brand name.
        assert!(html.contains(r#"alt="""#), "{html}");
        assert!(html.contains(r#"src="/app/me/avatar""#), "{html}");
        assert!(html.contains(r#"aria-label="Open profile menu""#), "{html}");
        // It trails the profile menu, which is what the `margin-left: auto` on
        // `.lawyer-nav__brand` pushes to the right-hand edge.
        let sign_out = html.find("Sign out").expect("Sign out present");
        let mark = html.find("lawyer-nav__brand").expect("mark present");
        assert!(sign_out < mark, "{html}");
    }

    /// Without a mark of its own, a page wears the one its request carries.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_page_without_a_mark_inherits_the_requests() {
        fn app() -> Element {
            rsx! {
                AppNavbar { destinations: vec![AppNavLink::new("Sign out", "/auth/logout")] }
            }
        }
        let mark = crate::app_chrome::AppBrandMark {
            logo: Some(logo()),
            ..Default::default()
        };
        let html = crate::public_chrome::in_public_request(
            |extensions| {
                extensions.insert(mark);
            },
            async { ssr(app) },
        )
        .await;
        assert!(html.contains(r#"aria-label="Example Law home""#), "{html}");
    }

    #[test]
    fn renders_no_mark_when_the_deploy_configures_none() {
        fn app() -> Element {
            rsx! {
                AppNavbar { destinations: vec![AppNavLink::new("Sign out", "/auth/logout")] }
            }
        }

        let html = ssr(app);
        assert!(!html.contains("lawyer-nav__brand"), "{html}");
        assert!(!html.contains("lawyer-nav__logo"), "{html}");
    }
}
