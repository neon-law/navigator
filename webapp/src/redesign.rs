//! The redesigned application shell (Waleed's prototype, `navigator/v1`, approved by Nicholas Shook on
//! 2026-11-30 to be ported byte for byte).
//!
//! `/public/css/navigator-redesign.css` is the prototype's stylesheet, unchanged. These components emit the
//! prototype's markup and class names (its `shell()` in `app.js`), filled with Navigator's real destinations,
//! so the stylesheet renders the page exactly as the prototype does. Change the markup only together with the
//! prototype, and compare screenshots side by side.
use dioxus::prelude::*;

use crate::components::{AppLogo, AppNavLink};

/// The prototype stylesheet (`navigator-redesign.css`, unchanged), loaded in the lowest cascade layer.
pub const STYLESHEET_HREF: &str = "/public/css/navigator-redesign-layered.css";
/// Navigator-only additions the prototype has no need for (skip link, native disclosure markers).
pub const APP_STYLESHEET_HREF: &str = concat!(
    "/public/css/navigator-redesign-app.css?v=",
    env!("CARGO_PKG_VERSION")
);

/// The workspace font for the redesigned shell, its embedded pages, and standalone app errors.
pub const WORKSPACE_TYPE: &str = concat!(
    "<style data-navigator-type>",
    ":root{--font:\"GORP Serif\",Georgia,serif}",
    "*{--nav-font-family:var(--font) !important;",
    "--font-body:var(--font) !important;--brand-font-body:var(--font) !important;",
    "--brand-font-display:var(--font) !important;--brand-font-ui:var(--font) !important}",
    "body{font-family:var(--font)}",
    "</style>"
);
/// The shell's menus, popovers and mobile drawer. The release in the address lets a deploy replace the hour-long cached
/// copy at once, so new pages never run with an old script; the app stylesheet above carries it for the same reason.
pub const SCRIPT_SRC: &str = concat!(
    "/public/js/navigator-redesign.js?v=",
    env!("CARGO_PKG_VERSION")
);

/// The prototype's icon paths (`P` in `app.js`), drawn on a 24-unit grid.
fn icon_paths(name: &str) -> &'static str {
    match name {
        "home" => {
            r#"<path d="M3.5 10.5 12 4l8.5 6.5V19a1 1 0 0 1-1 1h-5v-5.5h-5V20h-5a1 1 0 0 1-1-1z"/>"#
        }
        "cal" => {
            r#"<rect x="3.5" y="5" width="17" height="15" rx="2"/><path d="M3.5 9.5h17M8 3v4M16 3v4"/>"#
        }
        "flag" => r#"<path d="M5 21V4M5 4h11l-2 4 2 4H5"/>"#,
        "chat" => {
            r#"<path d="M4.5 5.5h15a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H10l-4.5 3.5V16.5h-1a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1z"/>"#
        }
        "check" => r#"<path d="m5 12.5 4.5 4.5L19 7.5"/>"#,
        "filter" => r#"<path d="M4 6.5h16M7 12h10M10 17.5h4"/>"#,
        "tasks" => {
            r#"<rect x="3.5" y="4" width="17" height="16" rx="2"/><path d="m7.5 9 1.5 1.5L12 7.5M7.5 15l1.5 1.5L12 13.5M14.5 9h3M14.5 15h3"/>"#
        }
        "brief" => {
            r#"<rect x="3" y="7" width="18" height="13" rx="2"/><path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2M3 12.5h18"/>"#
        }
        "users" => {
            r#"<circle cx="9" cy="8.5" r="3.5"/><path d="M2.5 20c.6-3.6 3.2-5.5 6.5-5.5s5.9 1.9 6.5 5.5M16 5.2a3.5 3.5 0 0 1 0 6.6M18 14.8c2 .6 3.2 2.4 3.5 5.2"/>"#
        }
        "inbox" => {
            r#"<path d="M3 13.5 5.5 5h13l2.5 8.5V19a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z"/><path d="M3 13.5h5l1.5 2.5h5l1.5-2.5h5"/>"#
        }
        "folder" => {
            r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#
        }
        "clock" => r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>"#,
        "chart" => r#"<path d="M4 20V10M10 20V4M16 20v-7M22 20H2"/>"#,
        "form" => {
            r#"<rect x="4" y="3" width="16" height="18" rx="2"/><path d="M8 8h8M8 12h8M8 16h5"/>"#
        }
        "megaphone" => {
            r#"<path d="M3 10v4a1 1 0 0 0 1 1h2l5 4V5L6 9H4a1 1 0 0 0-1 1zM15.5 8.5a5 5 0 0 1 0 7M18.5 6a8.5 8.5 0 0 1 0 12"/>"#
        }
        "building" => {
            r#"<path d="M4 21V5a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v16M15 9h4a1 1 0 0 1 1 1v11M2 21h20M8 8h3M8 12h3M8 16h3"/>"#
        }
        "shield" => r#"<path d="M12 3 4.5 6v5.5c0 4.5 3.2 8.3 7.5 9.5 4.3-1.2 7.5-5 7.5-9.5V6z"/>"#,
        "court" => {
            r#"<path d="M4 21h16M6 18v-7M10 18v-7M14 18v-7M18 18v-7M4 18h16M12 3 3.5 8v3h17V8z"/>"#
        }
        "layers" => r#"<path d="m12 3 9 5-9 5-9-5zM3 13l9 5 9-5"/>"#,
        "book" => {
            r#"<path d="M4.5 5.5A1.5 1.5 0 0 1 6 4h13.5v14H6a1.5 1.5 0 0 0-1.5 1.5zM4.5 19.5A1.5 1.5 0 0 0 6 21h13.5v-3M8.5 8h7"/>"#
        }
        "search" => r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>"#,
        "plus" => r#"<path d="M12 5v14M5 12h14"/>"#,
        "star" => {
            r#"<path d="m12 3.5 2.6 5.3 5.9.9-4.3 4.1 1 5.8L12 16.9l-5.2 2.7 1-5.8L3.5 9.7l5.9-.9z" fill="currentColor"/>"#
        }
        "bell" => r#"<path d="M6 16V11a6 6 0 1 1 12 0v5l1.5 2h-15zM10 20.5a2.2 2.2 0 0 0 4 0"/>"#,
        "menu" => r#"<path d="M4 7h16M4 12h16M4 17h16"/>"#,
        "left" => r#"<path d="m15 6-6 6 6 6"/>"#,
        "right" => r#"<path d="m9 6 6 6-6 6"/>"#,
        "arrow" => r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#,
        "play" => r#"<path d="M8 5.5v13l10.5-6.5z"/>"#,
        "pin" => r#"<path d="M9 4h6l-1 5 3 3v2H7v-2l3-3zM12 14v6"/>"#,
        "eye" => {
            r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>"#
        }
        "more" => {
            r#"<circle cx="5" cy="12" r="1.5" fill="currentColor"/><circle cx="12" cy="12" r="1.5" fill="currentColor"/><circle cx="19" cy="12" r="1.5" fill="currentColor"/>"#
        }
        "sync" => {
            r#"<path d="M20 11a8 8 0 0 0-14.6-4.5M4 4v3h3M4 13a8 8 0 0 0 14.6 4.5M20 20v-3h-3"/>"#
        }
        _ => "",
    }
}

/// One prototype icon (`ic()` in `app.js`).
pub fn ic(name: &str) -> Element {
    rsx! {
        svg {
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            dangerous_inner_html: icon_paths(name),
        }
    }
}

/// Navigator's own mark: the ship's wheel from neonlaw.com in the light round frame (`LOGO` in `app.js`).
const LOGO: &str = r##"<svg viewBox="0 0 32 32" role="img" aria-label="Navigator"><circle cx="16" cy="16" r="15.4" fill="#f1f8f9" stroke="#cfe2e5" stroke-width="0.8"/><g transform="translate(5.2 5.2) scale(0.9)" fill="none" stroke="#007C91" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3.25"/><circle cx="12" cy="12" r="7"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/><path d="m4.93 4.93 2.12 2.12m9.9 9.9 2.12 2.12m0-14.14-2.12 2.12m-9.9 9.9-2.12 2.12"/></g></svg>"##;

/// The prototype's icon and label for each Navigator destination. `None` keeps a destination out of the
/// sidebar (Profile and Sign out live in the person menu).
pub(crate) fn sidebar_entry(label: &str) -> Option<(&'static str, &str)> {
    Some(match label {
        "Home" => ("home", "Home"),
        "Calendar" => ("cal", "Calendar"),
        "Deadlines" => ("flag", "Deadlines"),
        "Tasks" => ("tasks", "Tasks"),
        "Court Dates" => ("court", "Court Dates"),
        "Projects" => ("brief", "Matters"),
        "Chat" => ("chat", "Chat"),
        "Inbox" => ("inbox", "Inbox"),
        "Contacts" => ("users", "Contacts"),
        "Documents" => ("folder", "Documents"),
        "Billing" => ("clock", "Billing"),
        "Reports" => ("chart", "Reports"),
        "Notations" => ("form", "Notations"),
        "Content" => ("megaphone", "Content"),
        "Firm" => ("building", "Firm"),
        "Admin" => ("shield", "Admin"),
        "Profile" | "Sign out" => return None,
        _ => ("layers", label),
    })
}

/// The sidebar labels listed under the FIRM heading, after which the Firm Library item follows.
const FIRM_SECTION: [&str; 2] = ["Firm", "Admin"];

/// The heading shown before the `index`th workspace link: Practice before Billing, and Firm before the first of the
/// Firm section's links.
fn group_before(links: &[AppNavLink], index: usize) -> Option<&'static str> {
    let firm = |link: &AppNavLink| FIRM_SECTION.contains(&link.label.as_str());
    match links[index].label.as_str() {
        "Billing" => Some("Practice"),
        _ if firm(&links[index]) && !links[..index].iter().any(firm) => Some("Firm"),
        _ => None,
    }
}

/// The viewer's Firm Library item, loaded for the selected Firm. Hidden from a client, a viewer with no linked
/// Person, and when PostgreSQL cannot be read.
#[server]
async fn get_firm_library(
    selected: Option<uuid::Uuid>,
) -> Result<Option<crate::app_chrome::FirmLibraryLink>, ServerFnError> {
    let Ok(axum::Extension(role)) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::people::ViewerRole>,
        _,
    >()
    .await
    else {
        return Ok(None);
    };
    if !role.is_firm_tier() {
        return Ok(None);
    }
    let Some(person) = crate::admin_listing::injected_person_id().await else {
        return Ok(None);
    };
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return Ok(None);
    };
    let root = std::env::var(cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV).ok();
    let Ok(locations) =
        store::firm_library::locations_for_person(&pg, person, root.as_deref()).await
    else {
        return Ok(None);
    };
    let libraries: Vec<_> = locations
        .into_iter()
        .map(|location| (location.firm_id, location.repository_url))
        .collect();
    Ok(crate::app_chrome::firm_library_link(
        role, &libraries, selected,
    ))
}

/// The Firm Library item: its repository on Forgejo in a new tab, or a disabled "Not provisioned" entry.
#[component]
fn FirmLibraryItem(link: crate::app_chrome::FirmLibraryLink) -> Element {
    match link.href {
        Some(href) => rsx! {
            a { href: "{href}", target: "_blank", rel: "noopener", title: "Library",
                "aria-label": "Library (opens in a new tab)",
                {ic("book")}
                span { class: "sidebar-label", "Library" }
                span { class: "nav-visually-hidden", " (opens in a new tab)" }
            }
        },
        None => rsx! {
            a { "aria-disabled": "true", title: "Library unavailable", "aria-label": "Library unavailable",
                {ic("book")}
                span { class: "sidebar-label", "Library" }
                span { class: "count", "Not provisioned" }
            }
        },
    }
}

/// Loads and shows the Firm Library item at the end of the sidebar, under the FIRM heading (which it adds when the
/// viewer's role lists neither Firm nor Admin).
#[component]
fn FirmLibraryEntry(selected: Option<uuid::Uuid>, heading: bool) -> Element {
    // A unit test renders the shell without a request to load from.
    if cfg!(test) {
        return rsx! {};
    }
    let loaded = use_server_future(move || get_firm_library(selected))?;
    let Some(link) = loaded.read().clone().and_then(Result::ok).flatten() else {
        return rsx! {};
    };
    rsx! {
        if heading { div { class: "group label", "Firm" } }
        FirmLibraryItem { link }
    }
}

/// Initials for an avatar: the first letter of the first and last words.
#[must_use]
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let first = words.next().and_then(|w| w.chars().next());
    let last = words.last().and_then(|w| w.chars().next());
    first
        .into_iter()
        .chain(last)
        .flat_map(char::to_uppercase)
        .collect()
}

/// A firm's name as the switcher shows it: without a trailing "P.C." (Waleed, 2026-11-30).
#[must_use]
pub fn switcher_name(name: &str) -> &str {
    let trimmed = name.trim_end();
    for suffix in [", P.C.", " P.C.", ", PC", " PC"] {
        if let Some(short) = trimmed.strip_suffix(suffix) {
            return short.trim_end();
        }
    }
    trimmed
}

/// The person shown at the foot of the sidebar.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShellPerson {
    pub name: String,
    pub role: String,
    /// Whether the person has a profile photo; the sidebar shows it (`/app/me/avatar`) in place of the initials.
    #[serde(default)]
    pub photo: bool,
}

impl ShellPerson {
    /// The sidebar person for a stored Person viewing as `role`. Every loader builds it here.
    #[cfg(feature = "server")]
    pub(crate) fn of(person: store::persons::Person, role: crate::people::ViewerRole) -> Self {
        Self {
            photo: person.profile_image_url.is_some(),
            name: person.name,
            role: crate::workspace_agenda::role_label(role).into(),
        }
    }
}

/// The firm switcher's choices: every Firm the person works in, and the one selected.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShellFirms {
    pub firms: Vec<(uuid::Uuid, String)>,
    pub selected: Option<uuid::Uuid>,
    /// Where the switcher links point (the current page's path).
    pub path: String,
}

/// Every Firm the viewer's matters belong to, for a page that does not load its own firm list (Billing).
#[server]
async fn get_shell_firms() -> Result<Vec<(uuid::Uuid, String)>, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(shell_firms_data())).await
}

#[cfg(feature = "server")]
async fn shell_firms_data() -> Result<Vec<(uuid::Uuid, String)>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let role = crate::admin_listing::require_firm_person().await?;
    let person = crate::admin_listing::injected_person_id().await;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let projects = store::access::visible_projects_as_lawyer(
        &db,
        person,
        crate::lawyer_dashboard::store_role(role),
    )
    .await
    .map_err(server_error)?;
    let ids: std::collections::BTreeSet<uuid::Uuid> =
        projects.iter().filter_map(|p| p.firm_id).collect();
    let mut firms = Vec::new();
    for id in ids {
        if let Some(firm) = store::firms::find_by_id(&db, id)
            .await
            .map_err(server_error)?
        {
            firms.push((id, firm.name));
        }
    }
    firms.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(firms)
}

/// The sidebar's firm switcher. A page that passes no firms has them loaded here, so the switcher names the
/// viewer's Firm on every page rather than falling back to "All my Firms".
#[component]
fn FirmSwitcher(firms: ShellFirms, brand: Option<String>, badge: Option<String>) -> Element {
    let needs_load = firms.firms.is_empty();
    let loaded = use_server_future(move || async move {
        if needs_load {
            get_shell_firms().await.unwrap_or_default()
        } else {
            Vec::new()
        }
    })?;
    let list = if needs_load {
        loaded.read().clone().unwrap_or_default()
    } else {
        firms.firms.clone()
    };
    let firm_name = firms
        .selected
        .and_then(|id| list.iter().find(|(f, _)| *f == id))
        .map(|(_, name)| name.clone())
        .or_else(|| (list.len() == 1).then(|| list[0].1.clone()))
        .or(brand)
        .unwrap_or_else(|| "All my Firms".into());
    rsx! {
        button { class: "workspace", r#type: "button", "data-pop": "ws-menu", "popovertarget": "ws-menu", "aria-haspopup": "menu",
            "aria-label": "{switcher_name(&firm_name)}", title: "{switcher_name(&firm_name)}",
            if let Some(src) = badge { img { class: "ws-badge", src: "{src}", alt: "" } }
            else { span { class: "compact-firm-icon", "aria-hidden": "true", {ic("brief")} } }
            span { class: "sidebar-label", "{switcher_name(&firm_name)}" }
            span { class: "chev", "⌄" }
        }
        div { id: "ws-menu", class: "pop-source", "popover": "manual",
            a { class: "mi", href: "{firms.path}", "All my Firms" }
            for (id, name) in &list {
                a { class: "mi", href: "{firms.path}?firm={id}", "{switcher_name(name)}" }
            }
        }
    }
}

/// The redesigned shell: sidebar, top bar, content area and the phone tab bar.
#[component]
pub fn Shell(
    destinations: Vec<AppNavLink>,
    active: String,
    #[props(default)] logo: Option<AppLogo>,
    person: Option<ShellPerson>,
    firms: ShellFirms,
    /// Overdue deadlines and Deadline Proposals, for the bell's dot.
    alerts: usize,
    /// The pages listed under the active destination (Billing's Dashboard, Time entries, …): label, link, current.
    #[props(default)]
    subnav: Vec<(String, String, bool)>,
    children: Element,
) -> Element {
    let (account, workspace): (Vec<_>, Vec<_>) = destinations
        .into_iter()
        .partition(|link| sidebar_entry(&link.label).is_none());
    let find = |label: &str| {
        workspace
            .iter()
            .find(|link| link.label == label)
            .map(|link| link.href.clone())
    };
    // New, the timer and the reminders bell are a lawyer's (matters, deadlines, time); only a lawyer-tier sidebar
    // lists Billing.
    let lawyer = find("Billing").is_some();
    let deadlines = find("Deadlines").unwrap_or_else(|| "/app/deadlines".into());
    let overdue = workspace
        .iter()
        .find(|l| l.label == "Deadlines")
        .and_then(|l| l.count)
        .unwrap_or(0);
    let separator = if deadlines.contains('?') { '&' } else { '?' };
    let brand = logo.as_ref().map(|l| l.brand_name.clone());
    let selected_firm = firms.selected;
    let firm_heading = !workspace
        .iter()
        .any(|link| FIRM_SECTION.contains(&link.label.as_str()));
    let badge = logo
        .as_ref()
        .map(|l| l.src.clone())
        .filter(|src| !src.is_empty());
    #[cfg(feature = "server")]
    let version = crate::cli_release::release_version();
    #[cfg(not(feature = "server"))]
    let version = env!("CARGO_PKG_VERSION");
    let release = format!("{}/tag/{version}", crate::cli_release::RELEASES_HREF);
    let account_name = person
        .as_ref()
        .map_or("Account", |person| person.name.as_str());
    let bottom = [
        ("Home", "home"),
        ("Calendar", "cal"),
        ("Deadlines", "flag"),
        ("Projects", "brief"),
    ];
    rsx! {
        document::Stylesheet { href: STYLESHEET_HREF }
        document::Stylesheet { href: APP_STYLESHEET_HREF }
        document::Script { src: SCRIPT_SRC, defer: true }
        crate::keyboard::ShortcutHost {}
        a { class: "workspace-skip", href: "#workspace-main", "Skip to main content" }
        div { class: "shell", id: "shell",
            aside { class: "sidebar", "aria-label": "Application",
                div { class: "logo",
                    button { class: "nav-sidebar-toggle", r#type: "button", "data-act": "nav-compact",
                        "aria-label": "Compact sidebar", "aria-pressed": "false", title: "Toggle compact sidebar",
                        span { "aria-hidden": "true", dangerous_inner_html: LOGO }
                    }
                    b { class: "sidebar-label", "Navigator" }
                }
                FirmSwitcher { firms, brand, badge }
                nav { class: "nav", "aria-label": "Workspace",
                    for (index, link) in workspace.iter().enumerate() {
                        if let Some(group) = group_before(&workspace, index) {
                            div { class: "group label", "{group}" }
                        }
                        {
                            let (icon, label) = sidebar_entry(&link.label).unwrap_or(("layers", ""));
                            let on = link.label == active;
                            rsx! {
                                a { class: if on { "active" } else { "" }, href: "{link.href}", "aria-current": if on { "page" },
                                    title: "{label}",
                                    {ic(icon)}
                                    span { class: "sidebar-label", "{label}" }
                                    if let Some(count) = link.count.filter(|_| matches!(link.label.as_str(), "Deadlines" | "Tasks" | "Inbox")) {
                                        if link.label != "Deadlines" || count > 0 {
                                            span { class: if link.label == "Deadlines" { "count alert" } else { "count" }, "{count}" }
                                        }
                                    }
                                }
                                if on && !subnav.is_empty() {
                                    div { class: "subnav",
                                        for (label, href, current) in &subnav {
                                            a { class: if *current { "on" } else { "" }, href: "{href}", "aria-current": if *current { "page" }, "{label}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    FirmLibraryEntry { selected: selected_firm, heading: firm_heading }
                    a { class: "navigator-version", href: "{release}", target: "_blank", rel: "noopener",
                        "Navigator {version}"
                    }
                }
                button { class: "me", r#type: "button", "data-pop": "me-menu", "popovertarget": "me-menu", "aria-haspopup": "menu",
                    "aria-label": "{account_name}", title: "{account_name}",
                    if let Some(p) = &person {
                        if p.photo {
                            img { class: "avatar", src: "/app/me/avatar", alt: "", width: "28", height: "28" }
                        } else {
                            span { class: "avatar c1", "{initials(&p.name)}" }
                        }
                        div { class: "sidebar-label", b { "{p.name}" } span { "{p.role}" } }
                    } else {
                        span { class: "avatar c1", "?" }
                        div { class: "sidebar-label", b { "Account" } }
                    }
                    span { class: "chev", "⌃" }
                }
                // A native popover: its button opens Sign out and Profile without the script.
                div { id: "me-menu", class: "pop-source", "popover": "manual",
                    for link in &account { a { class: "mi", href: "{link.href}", "{link.label}" } }
                }
            }
            div { class: "main",
                header { class: "topbar",
                    button { class: "icon-btn menu-btn", r#type: "button", "data-act": "nav-open", "aria-label": "Menu", {ic("menu")} }
                    button { class: "search", r#type: "button", "data-nav-palette-open": "true", "aria-haspopup": "dialog", "aria-keyshortcuts": "Meta+K Control+K",
                        // The visible text is hidden on a phone; the name stays.
                        "aria-label": "Search matters, people, deadlines",
                        {ic("search")}
                        span { "Search matters, people, deadlines…" }
                        kbd { "⌘K" }
                    }
                    div { class: "spacer" }
                    if lawyer {
                    crate::project_billing::TimerControl { place: crate::project_billing::TimerPlace::TopBar }
                    button { class: "btn primary", r#type: "button", "data-pop": "new-menu", "popovertarget": "new-menu", "aria-haspopup": "menu", "aria-label": "New",
                        {ic("plus")} span { class: "new-label", "New" }
                    }
                    div { id: "new-menu", class: "pop-source", "popover": "manual",
                        a { class: "mi", href: "/app/projects/new", "New matter" }
                        a { class: "mi", href: "{deadlines}#deadline-proposals", "Review a proposed deadline or court date" }
                        if let Some(calendar) = find("Calendar") { a { class: "mi", href: "{calendar}#book-meeting", "Book a meeting" } }
                        if let Some(tasks) = find("Tasks") { a { class: "mi", href: "{tasks}#new-task", "Task" } }
                        a { class: "mi", href: "{crate::billing_dashboard::PATH}#quick", "Time entry" }
                    }
                    button { class: "icon-btn", r#type: "button", "data-pop": "bell-menu", "popovertarget": "bell-menu", "aria-label": "Reminders",
                        {ic("bell")}
                        if alerts > 0 { span { class: "dot" } }
                    }
                    div { id: "bell-menu", class: "pop-source", "popover": "manual",
                        a { class: "mi", href: "{deadlines}{separator}status=overdue", "Overdue deadlines" }
                        a { class: "mi", href: "{deadlines}{separator}status=week", "Due this week" }
                        a { class: "mi", href: "{deadlines}#deadline-proposals", "Deadline Proposals" }
                    }
                    }
                }
                main { class: "content", id: "workspace-main", tabindex: "-1", {children} }
            }
        }
        nav { class: "bottom-nav", "aria-label": "Workspace shortcuts",
            for (label, icon) in bottom {
                if let Some(href) = find(label) {
                    a { class: if label == active { "active" } else { "" }, href: "{href}",
                        {ic(icon)}
                        {sidebar_entry(label).map_or(label, |(_, l)| l)}
                        if label == "Deadlines" && overdue > 0 { span { class: "badge", "{overdue}" } }
                    }
                }
            }
            a { href: "#shell", "data-act": "nav-open", {ic("menu")} "More" }
        }
        div { id: "overlay", hidden: true }
    }
}

/// What [`AppShell`] loads for itself: the viewer's role, the sidebar person, Firms and counts, and the brand mark.
#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AppShellData {
    role: crate::people::ViewerRole,
    shell: crate::inbox::InboxShell,
    logo: Option<AppLogo>,
    /// The host's Firm name, which a client's frame shows beside the logo.
    #[serde(default)]
    firm_name: String,
    /// The request carried a client's role, not the default for a missing one.
    #[serde(default)]
    client: bool,
}

/// The shell's data for this request. Each part that fails to load is left empty rather than failing the page.
#[server]
async fn get_app_shell() -> Result<AppShellData, ServerFnError> {
    let injected = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::people::ViewerRole>,
        _,
    >()
    .await
    .map(|axum::Extension(role)| role)
    .ok();
    let role = injected.unwrap_or_default();
    let shell = crate::server_store::with_request_store(async move {
        Ok::<_, ServerFnError>(crate::inbox::inbox_shell(role).await)
    })
    .await
    .unwrap_or_default();
    Ok(AppShellData {
        role,
        shell,
        logo: crate::app_chrome::app_logo_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        client: injected == Some(crate::people::ViewerRole::Client),
    })
}

/// [`Shell`] for a page whose loader does not carry the shell's data (Firm, Admin, Profile and the admin listings):
/// it loads the person, Firms and sidebar counts itself, as the firm switcher does.
#[component]
pub fn AppShell(
    active: String,
    /// The current page's path, where the firm switcher's links point.
    path: String,
    #[props(default)] subnav: Vec<(String, String, bool)>,
    children: Element,
) -> Element {
    // A unit test renders the page without a request, so there is nothing to load the shell from; it renders the
    // page's own content.
    if cfg!(test) {
        let _ = (active, path, subnav);
        return rsx! { {children} };
    }
    let loaded = use_server_future(get_app_shell)?;
    let data = loaded
        .read()
        .clone()
        .and_then(Result::ok)
        .unwrap_or_default();
    // A client's page wears the client's own frame, whatever page it is.
    if data.client {
        use crate::client_workspace::{ClientPage, ClientShell};
        let page = match active.as_str() {
            "Assistant Chat" | "Chat" => ClientPage::Chat,
            "Contacts" => ClientPage::Contacts,
            "Home" => ClientPage::Home,
            _ => ClientPage::Matters,
        };
        return rsx! {
            ClientShell { preview: None, of: String::new(), here: path, active: page, logo: data.logo, firm_name: data.firm_name, {children} }
        };
    }
    rsx! {
        Shell {
            destinations: data.shell.counts.destinations(data.role, None, true),
            active,
            logo: data.logo,
            person: data.shell.person.clone(),
            firms: ShellFirms { firms: data.shell.firms.clone(), selected: None, path },
            alerts: data.shell.counts.overdue(),
            subnav,
            {children}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Firm Library that cannot be read is left off the sidebar; the page it frames still loads.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn an_unreadable_library_leaves_the_sidebar_without_one() {
        use crate::workspace_agenda::server_harness::serve;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (_, lawyer) =
                store::test_support::seed_firm_with_new_brand(&db, "library-read").await;
            let role = crate::people::ViewerRole::Lawyer;
            let read = |role, person| serve(role, person, "", db.clone(), get_firm_library(None));
            let library = read(role, Some(lawyer)).await.unwrap().unwrap();
            assert!(library.href.is_none(), "the Firm has no repository yet");
            let client = crate::people::ViewerRole::Client;
            assert!(read(client, Some(lawyer)).await.unwrap().is_none());
            assert!(read(role, None).await.unwrap().is_none());
            let outside = crate::public_chrome::in_public_request(|_| {}, get_firm_library(None));
            assert!(outside.await.unwrap().is_none(), "a request without a role");
            store::test_support::hide_table(&pg, "firm_forgejo_organization").await;
            assert!(read(role, Some(lawyer)).await.unwrap().is_none());
            pg.pool().close().await;
            assert!(read(role, Some(lawyer)).await.unwrap().is_none());
        })
        .await;
    }

    #[test]
    fn initials_take_the_first_and_last_words() {
        assert_eq!(initials("Nicholas Shook"), "NS");
        assert_eq!(initials("Waleed Amer"), "WA");
        assert_eq!(initials("Cher"), "C");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn the_switcher_drops_the_professional_corporation_suffix() {
        assert_eq!(switcher_name("Guieb & Shook P.C."), "Guieb & Shook");
        assert_eq!(switcher_name("Guieb & Shook PC"), "Guieb & Shook");
        assert_eq!(switcher_name("Example Law"), "Example Law");
    }

    fn shell_html(destinations: Vec<AppNavLink>) -> String {
        dioxus_ssr::render_element(rsx! {
            Shell { destinations, active: "Projects", person: None, firms: ShellFirms::default(), alerts: 0, div {} }
        })
    }

    /// A client or clerk gets no New menu and no reminders bell: both lead to a lawyer's pages.
    #[test]
    fn only_a_lawyers_shell_offers_new_and_reminders() {
        let client = shell_html(crate::app_chrome::app_destinations(
            crate::people::ViewerRole::Client,
        ));
        assert!(
            !client.contains("new-menu") && !client.contains("bell-menu"),
            "{client}"
        );
        let lawyer = shell_html(crate::app_chrome::app_destinations(
            crate::people::ViewerRole::Lawyer,
        ));
        assert!(
            lawyer.contains("new-menu") && lawyer.contains("bell-menu"),
            "{lawyer}"
        );
    }

    /// The person's own photo replaces the initials once they have uploaded one.
    #[test]
    fn the_sidebar_shows_the_viewers_photo_when_there_is_one() {
        let render = |photo| {
            let person = Some(ShellPerson {
                name: "Waleed Amer".into(),
                role: "Lawyer".into(),
                photo,
            });
            dioxus_ssr::render_element(rsx! {
                Shell { destinations: Vec::new(), active: "Projects", person, firms: ShellFirms::default(), alerts: 0, div {} }
            })
        };
        let with = render(true);
        assert!(
            with.contains(r#"src="/app/me/avatar""#) && !with.contains(">WA<"),
            "{with}"
        );
        let without = render(false);
        assert!(
            !without.contains("/app/me/avatar") && without.contains(">WA<"),
            "{without}"
        );
    }

    /// Every shell menu is a native popover its button opens, so Sign out, Profile, and New work
    /// without the menu script; none hides behind inert `<template>` content.
    #[test]
    fn shell_menus_open_natively_without_the_script() {
        let html = shell_html(crate::app_chrome::app_destinations(
            crate::people::ViewerRole::Lawyer,
        ));
        let menu = html.split_once(r#"id="me-menu""#).expect("person menu").1;
        let menu = menu.split_once("</div>").expect("menu end").0;
        assert!(menu.contains(r#"href="/auth/logout""#), "{html}");
        assert!(!html.contains("<template"), "{html}");
        for id in ["ws-menu", "me-menu", "new-menu", "bell-menu"] {
            assert!(
                html.contains(&format!(r#"id="{id}" class="pop-source" popover="manual""#)),
                "{id}: {html}"
            );
            assert!(
                html.contains(&format!(r#"data-pop="{id}" popovertarget="{id}""#)),
                "{id} trigger: {html}"
            );
        }
    }

    /// On a phone the top bar hides its button text, so each button carries its name as a label too (WCAG 4.1.2).
    #[test]
    fn top_bar_buttons_keep_their_names_without_visible_text() {
        let html = shell_html(crate::app_chrome::app_destinations(
            crate::people::ViewerRole::Lawyer,
        ));
        assert!(
            html.contains(r#"aria-label="Search matters, people, deadlines""#),
            "{html}"
        );
        assert!(
            html.contains(r#"data-pop="new-menu" popovertarget="new-menu" aria-haspopup="menu" aria-label="New""#),
            "{html}"
        );
    }

    fn library_html(href: Option<&str>) -> String {
        let link = crate::app_chrome::FirmLibraryLink {
            href: href.map(Into::into),
        };
        dioxus_ssr::render_element(rsx! { FirmLibraryItem { link } })
    }

    /// A provisioned Firm Library opens its repository root in a new tab, without handing Forgejo the opener.
    #[test]
    fn a_provisioned_library_opens_the_repository_in_a_new_tab() {
        let html = library_html(Some("https://forge.example.test/example-firm/library"));
        assert!(
            html.contains(r#"href="https://forge.example.test/example-firm/library""#)
                && html.contains(r#"target="_blank""#)
                && html.contains(r#"rel="noopener""#)
                && html.contains("Library"),
            "{html}"
        );
        assert!(!html.contains("Not provisioned"), "{html}");
    }

    /// An unprovisioned Firm Library is a disabled entry with no address to follow.
    #[test]
    fn an_unprovisioned_library_is_disabled_without_a_link() {
        let html = library_html(None);
        assert!(
            html.contains(r#"aria-disabled="true""#) && html.contains("Not provisioned"),
            "{html}"
        );
        assert!(!html.contains("href="), "{html}");
    }

    /// The FIRM heading opens the Firm section once, before whichever of Firm and Admin the role lists first.
    #[test]
    fn the_firm_heading_opens_the_firm_section_once() {
        let headings = |role| {
            let links = crate::app_chrome::app_destinations(role);
            (0..links.len())
                .filter_map(|index| {
                    group_before(&links, index).map(|group| (group, links[index].label.clone()))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            headings(crate::people::ViewerRole::Owner),
            [("Practice", "Billing".into()), ("Firm", "Firm".into())]
        );
        assert_eq!(
            headings(crate::people::ViewerRole::Admin),
            [("Practice", "Billing".into()), ("Firm", "Admin".into())]
        );
        assert_eq!(
            headings(crate::people::ViewerRole::Lawyer),
            [("Practice", "Billing".into())]
        );
    }

    #[test]
    fn sidebar_names_follow_the_prototype() {
        assert_eq!(sidebar_entry("Projects"), Some(("brief", "Matters")));
        assert_eq!(sidebar_entry("Notations"), Some(("form", "Notations")));
        assert_eq!(sidebar_entry("Sign out"), None);
    }

    #[test]
    fn a_destination_without_its_own_icon_still_lists_under_its_name() {
        assert_eq!(
            sidebar_entry("Sample page"),
            Some(("layers", "Sample page"))
        );
        assert_eq!(sidebar_entry("Sign out"), None);
        assert!(icon_paths("eye").contains("<circle"));
        assert_eq!(icon_paths("no-such-icon"), "");
    }
}
