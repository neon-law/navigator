//! The matter page in the redesign's markup (the prototype's `matterView` and `matterOverview` in
//! `navigator/v1/app.js`): the header with its crumb, title, actions, stage bar and tabs, and the Overview body.
//!
//! The workbench supplies matter and participation data through [`LawyerDetailView`]. The Overview opens
//! jurisdiction and contact details in native dialogs, and the workbench write controls use plain forms.
use chrono::NaiveDate;
use dioxus::prelude::*;

use crate::lawyer_project_detail::{LawyerDetailView, MatterTab};
use crate::project_resources::ResourceKind;
use crate::redesign::{ic, initials};
use crate::workspace_agenda::due_tag;

/// The prototype's shorter names for the built-in tabs; declared Matter Pages keep their own titles.
fn tab_label(label: &str) -> &str {
    match label {
        "Finances" => "Billing",
        "Matter timeline" => "Timeline",
        "Court docket" => "Docket",
        "Matter notes" => "Notes",
        "Matter calendar" => "Calendar",
        other => other,
    }
}

/// The status chip beside the code.
fn status_tag(status: &str) -> Element {
    let (class, label) = match status {
        "pitch" => ("amber", "Pitch"),
        "closed" => ("grey", "Closed"),
        "active" => ("green", "Active"),
        other => ("grey", other),
    };
    rsx! { span { class: "tag {class}", "{label}" } }
}

fn parse_day(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.get(..10)?, "%Y-%m-%d").ok()
}

/// Whether a deadline's authority makes it a hard date: a statute, a court rule or a court order.
pub(crate) fn is_hard(authority_kind: &str) -> bool {
    matches!(authority_kind, "Statute" | "Court rule" | "Court order")
}

/// A deadline's type chip, colored as the home agenda colors its kind: a court date (hearing or trial day), discovery,
/// a court deadline, a meeting, an internal task, or a plain deadline.
pub(crate) fn deadline_tag(category: &str) -> (&'static str, String) {
    match category {
        "Hearing" | "Trial day" => ("hearing", "Court date".into()),
        "" | "Uncategorized" => ("deadline", "Deadline".into()),
        "Discovery" | "Deposition" => ("discovery", category.into()),
        "Court" => ("court", category.into()),
        "Conference" | "Consult" | "Call" => ("meeting", category.into()),
        "Internal" | "Tickler" => ("task", category.into()),
        _ => ("deadline", category.into()),
    }
}

/// A deadline's name: its title, else the first line of its description (cut at 80 characters), else its kind
/// ("Court date", "Discovery deadline").
pub(crate) fn deadline_name(d: &crate::project_deadlines::DeadlineRow) -> String {
    if !d.title.trim().is_empty() {
        return d.title.clone();
    }
    d.description
        .lines()
        .chain(d.authority.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || match d.category.as_str() {
                "Hearing" => "Court date".into(),
                "" | "Uncategorized" => "Deadline".into(),
                category => format!("{category} deadline"),
            },
            |line| {
                if line.chars().count() > 80 {
                    format!("{}…", line.chars().take(80).collect::<String>().trim_end())
                } else {
                    line.to_string()
                }
            },
        )
}

/// `9:30 AM` from `09:30`, `8 PM` from `20:00` (the prototype drops the minutes on the hour); empty for an
/// all-day date.
pub(crate) fn time_label(time: &str) -> String {
    chrono::NaiveTime::parse_from_str(time, "%H:%M")
        .map(|t| {
            let pattern = if chrono::Timelike::minute(&t) == 0 {
                "%-I %p"
            } else {
                "%-I:%M %p"
            };
            t.format(pattern).to_string()
        })
        .unwrap_or_default()
}

/// The header: crumb, title and facts, the actions, the stage bar and the tab strip.
pub fn matter_head(view: &LawyerDetailView, current_page: &str) -> Element {
    let code = view.code.clone();
    let csrf = view.csrf_token.clone();
    let open_tasks = view.tasks.iter().filter(|t| t.state != "done").count();
    let count = |href: &str| match MatterTab::from_path(href) {
        Some(MatterTab::Deadlines) => view.deadlines.len(),
        Some(MatterTab::Tasks) => open_tasks,
        _ => 0,
    };
    let leads = view.lawyer_dris.iter().enumerate().map(|(i, name)| {
        let photo = view.lawyer_dri_avatars.get(i).cloned().flatten();
        rsx! {
            if let Some(src) = photo {
                img { class: "avatar sm", src: "{src}", alt: "", title: "{name}", width: "24", height: "24", style: "object-fit:cover" }
            } else {
                span { class: "avatar sm", title: "{name}", "{initials(name)}" }
            }
            " {name} "
        }
    });
    let timer_here = view
        .running_timer
        .as_ref()
        .is_some_and(|t| t.on_this_matter);
    let (strip, extras) = matter_strip(&code, &view.page_tabs, &view.pinned_tabs);
    rsx! {
        div { class: "matter-head",
            div { class: "crumb", a { href: "/app/projects", "Matters" } " / {code}" }
            div { class: "matter-title",
                div {
                    h1 { "{view.name}" }
                    div { class: "meta",
                        span { class: "code", "{code}" }
                        {status_tag(&view.status)}
                        if let Some(entity) = &view.entity_name { span { "{entity}" } }
                        if !view.lawyer_dris.is_empty() {
                            span { style: "white-space:nowrap", "· Lead " {leads} }
                        }
                        if view.missing_offboarding_letter { span { class: "tag red", "Missing offboarding letter" } }
                    }
                }
                div { class: "actions",
                    if let Some(path) = &view.client_portal_href {
                        crate::client_preview::ClientPreviewToggle { path: path.clone(), code: view.code.clone() }
                    }
                    if !timer_here {
                        form { method: "post", action: "/app/projects/{code}/timer/start", style: "display:contents",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                            input { r#type: "hidden", name: "return_to", value: "{current_page}", "data-return-here": "true" }
                            button { class: "btn", r#type: "submit", title: "Start a timer on this matter", {ic("clock")} "Timer" }
                        }
                    }
                    button { class: "btn primary", r#type: "button", "data-pop": "matter-new", "popovertarget": "matter-new", "aria-haspopup": "menu",
                        {ic("plus")} "New"
                    }
                    div { id: "matter-new", class: "pop-source", "popover": "manual",
                        a { class: "mi", href: "{MatterTab::Tasks.href(&code)}", "Task" }
                        a { class: "mi", href: "{MatterTab::Documents.href(&code)}", "Upload documents" }
                        a { class: "mi", href: "{MatterTab::Billing.href(&code)}", "Time entry" }
                        a { class: "mi", href: "/app/projects/{code}/notations/new", "Notation" }
                    }
                    button { class: "icon-btn", r#type: "button", "data-pop": "matter-more", "popovertarget": "matter-more", "aria-haspopup": "menu", "aria-label": "More",
                        {ic("more")}
                    }
                    div { id: "matter-more", class: "pop-source", "popover": "manual",
                        a { class: "mi", href: "/app/projects/{code}/edit", "Edit matter" }
                        if view.role.is_lawyer_tier() { a { class: "mi", href: "/app/projects/{code}/graph", "Relationship graph" } }
                        a { class: "mi", href: "/app/projects/{code}/inbox", "Conversation" }
                        if view.role.is_lawyer_tier() {
                            a { class: "mi", href: "/app/lawyer/billing?matter={code}&history=true", "Git history and time entries" }
                        }
                        {crate::project_resources::resource_actions(&view.resources, view.repository_url.as_deref())}
                        {pin_menu(&code, &csrf, current_page, &extras)}
                    }
                }
            }
            // The stage strip is held back until each matter type has its own stage list (Waleed, 2026-12-02): one
            // firm-wide list fits litigation and misreads a transactional matter.
            if let Some(plan) = &view.plan { {crate::plan_header::plan_header(plan)} }
            {tab_strip(&code, &strip, current_page, count)}
        }
    }
}

/// The nine tabs every matter shows, in order, by key (the path segment after the matter's code; empty for
/// Overview). Waleed fixed this set on 2026-12-02; everything else waits in the More menu until pinned.
pub(crate) const FIXED_TABS: [&str; 9] = [
    "",
    "matter-timeline",
    "deadlines",
    "tasks",
    "billing",
    "communications",
    "documents",
    "contacts",
    "participants",
];

/// A tab's key: the path segment after `/app/projects/{code}/`, empty for Overview.
pub(crate) fn tab_key(code: &str, href: &str) -> String {
    let base = format!("/app/projects/{code}");
    href.strip_prefix(&base)
        .map(|rest| rest.trim_start_matches('/'))
        .map(|rest| {
            rest.split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .unwrap_or_default()
}

/// A tab beyond the fixed nine, offered in the More menu.
#[derive(Clone, PartialEq)]
pub(crate) struct ExtraTab {
    pub tab: crate::sections::page::PageTab,
    pub key: String,
    pub pinned: bool,
}

/// The strip — the fixed nine, then the matter's pins in the order they were pinned — and every other tab the
/// viewer has, for the More menu. A pin naming a tab the viewer lacks is skipped.
pub(crate) fn matter_strip(
    code: &str,
    available: &[crate::sections::page::PageTab],
    pinned: &[String],
) -> (Vec<crate::sections::page::PageTab>, Vec<ExtraTab>) {
    use crate::sections::page::PageTab;
    let mut strip: Vec<PageTab> = FIXED_TABS
        .iter()
        .map(|key| {
            available
                .iter()
                .find(|tab| tab_key(code, &tab.href) == *key)
                .cloned()
                .unwrap_or_else(|| {
                    MatterTab::ROUTED
                        .into_iter()
                        .find(|tab| tab.segment() == *key)
                        .unwrap_or_default()
                        .page_tab(code)
                })
        })
        .collect();
    let extras: Vec<ExtraTab> = available
        .iter()
        .filter_map(|tab| {
            let key = tab_key(code, &tab.href);
            (!key.is_empty() && !FIXED_TABS.contains(&key.as_str())).then(|| ExtraTab {
                tab: tab.clone(),
                pinned: pinned.contains(&key),
                key,
            })
        })
        .collect();
    strip.extend(
        pinned
            .iter()
            .filter_map(|key| extras.iter().find(|extra| &extra.key == key))
            .map(|e| e.tab.clone()),
    );
    (strip, extras)
}

/// The fixed tab that covers a page not on the strip: the time and invoice ledgers sit under Billing, notes
/// under Communications.
fn covering_key(key: &str) -> &str {
    match key {
        "time-expenses" | "invoice-transactions" => "billing",
        "matter-notes" | "inbox" => "communications",
        other => other,
    }
}

/// The matter's tab strip, the current page marked and open deadlines and tasks counted.
fn tab_strip(
    code: &str,
    tabs: &[crate::sections::page::PageTab],
    current_page: &str,
    count: impl Fn(&str) -> usize,
) -> Element {
    let current = tab_key(code, current_page);
    let current = if tabs.iter().any(|tab| tab_key(code, &tab.href) == current) {
        current
    } else {
        covering_key(&current).to_string()
    };
    rsx! {
        nav { class: "tabs", "aria-label": "Matter pages",
            for tab in tabs {
                {
                    let on = tab_key(code, &tab.href) == current;
                    let n = count(&tab.href);
                    rsx! {
                        a { class: if on { "on" } else { "" }, href: "{tab.href}", "aria-current": on.then_some("page"),
                            "{tab_label(&tab.label)}"
                            if n > 0 { span { class: "n", "{n}" } }
                        }
                    }
                }
            }
        }
    }
}

/// The More menu's tab list: each tab beyond the fixed nine, with a control to pin it to the strip or unpin it.
fn pin_menu(code: &str, csrf: &str, current_page: &str, extras: &[ExtraTab]) -> Element {
    let full = extras.iter().filter(|e| e.pinned).count() >= 3;
    rsx! {
        if !extras.is_empty() {
            hr {}
            div { class: "pop-h", "More tabs" }
            for extra in extras {
                {
                    let (action, verb) = if extra.pinned { ("unpin", "Unpin") } else { ("pin", "Pin") };
                    let label = tab_label(&extra.tab.label).to_string();
                    rsx! {
                        div { class: "pin-row",
                            a { class: "mi", href: "{extra.tab.href}", "{label}" }
                            if extra.pinned || !full {
                                form { method: "post", action: "/app/projects/{code}/tabs/{action}",
                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                    input { r#type: "hidden", name: "tab", value: "{extra.key}" }
                                    input { r#type: "hidden", name: "return_to", value: "{current_page}" }
                                    button { class: if extra.pinned { "pin on" } else { "pin" }, r#type: "submit",
                                        title: "{verb} {label} on the tab strip", "aria-label": "{verb} {label}",
                                        {ic("pin")}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if full { div { class: "pop-note", "Three tabs are pinned; unpin one to pin another." } }
        }
    }
}

/// A declared Matter Page (Discovery, Trial prep, …) as the firm reads it, inside the redesign's shell: the matter's
/// crumb, name and tabs above the page's own sections.
#[component]
pub fn MatterPageInShell(view: crate::sections::page::MatterPageView) -> Element {
    let current = format!("/app/projects/{}/{}", view.code, view.slug);
    let mut hydrated = use_signal(|| false);
    rsx! {
        document::Title { "{view.matter_name} · {view.title} · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        if !view.tokens_href.is_empty() { document::Stylesheet { href: "{view.tokens_href}" } }
        crate::redesign::Shell {
            destinations: crate::app_chrome::app_destinations(view.role),
            active: "Projects",
            logo: view.logo.clone(),
            person: view.shell_person.clone(),
            firms: crate::redesign::ShellFirms { path: "/app/projects".into(), ..Default::default() },
            alerts: 0,
            div { class: "matter-head",
                div { class: "crumb", a { href: "/app/projects", "Matters" } " / {view.code}" }
                div { class: "matter-title",
                    div { h1 { "{view.matter_name}" } div { class: "meta", span { class: "code", "{view.code}" } } }
                }
                {tab_strip(&view.code, &matter_strip(&view.code, &view.tabs, &view.pinned_tabs).0, &current, |_| 0)}
            }
            div { id: "matter-page", class: "nav-theme portal-detail matter-body", "data-lens": view.lens.as_str(),
                "data-matter-page-root": "true", "data-hydrated": "{hydrated}", onmounted: move |_| hydrated.set(true),
                h2 { "{view.title}" }
                for section in view.sections.iter() {
                    crate::sections::SectionBody { view: section.clone() }
                }
            }
        }
    }
}

/// One row of the Upcoming card: an open deadline or an open, dated task.
struct Upcoming<'a> {
    date: NaiveDate,
    time: &'a str,
    when: String,
    title: String,
    href: String,
    tag: (&'static str, String),
    hard: Option<bool>,
    owner: Option<&'a str>,
}

fn upcoming(view: &LawyerDetailView) -> Vec<Upcoming<'_>> {
    let deadlines = MatterTab::Deadlines.href(&view.code);
    let tasks = MatterTab::Tasks.href(&view.code);
    let mut rows: Vec<Upcoming> = view
        .deadlines
        .iter()
        .filter_map(|d| {
            Some(Upcoming {
                date: parse_day(&d.date)?,
                time: &d.time,
                when: crate::project_deadlines::when_label(d),
                title: deadline_name(d),
                href: format!("{deadlines}#deadline-{}", d.id),
                tag: deadline_tag(&d.category),
                hard: Some(is_hard(&d.authority_kind)),
                owner: None,
            })
        })
        .chain(
            view.tasks
                .iter()
                .filter(|t| t.state != "done")
                .filter_map(|t| {
                    Some(Upcoming {
                        date: parse_day(t.due_on.as_deref()?)?,
                        time: "",
                        when: String::new(),
                        title: t.title.clone(),
                        href: format!("{tasks}#task-{}", t.id),
                        tag: ("task", "Task".into()),
                        hard: None,
                        owner: t.assignee.as_deref(),
                    })
                }),
        )
        .collect();
    rows.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.time.cmp(b.time)));
    rows
}

/// The key dates: the next three open deadlines.
fn key_dates(view: &LawyerDetailView, today: NaiveDate) -> Element {
    let key: Vec<_> = view
        .deadlines
        .iter()
        .filter_map(|d| parse_day(&d.date).map(|date| (date, d)))
        .take(3)
        .collect();
    if key.is_empty() {
        return rsx! {};
    }
    let deadlines = MatterTab::Deadlines.href(&view.code);
    rsx! {
        div { class: "keydates",
            for (date, d) in key {
                {
                    let (kind, label) = deadline_tag(&d.category);
                    let time = crate::project_deadlines::when_label(d);
                    rsx! {
                        a { class: "card kd", href: "{deadlines}#deadline-{d.id}",
                            span { class: "label", style: "color:var(--t-{kind})", "{label}" }
                            b { {deadline_name(d)} }
                            span { class: "kd-date",
                                {date.format("%a, %b %-d").to_string()}
                                if !time.is_empty() { " · {time}" }
                            }
                            {due_tag(today, date, false)}
                        }
                    }
                }
            }
        }
    }
}

fn upcoming_card(view: &LawyerDetailView, today: NaiveDate) -> Element {
    let rows = upcoming(view);
    let deadlines = MatterTab::Deadlines.href(&view.code);
    rsx! {
        div { class: "card",
            div { class: "card-head",
                h2 { "Upcoming" }
                span { class: "sub", "Deadlines, court dates and tasks on this matter" }
                div { class: "right", a { class: "link", href: "{deadlines}", "Deadlines" } }
            }
            if rows.is_empty() {
                div { class: "empty", "Nothing upcoming." }
            }
            for row in rows.iter().take(12) {
                div { class: "item", "data-href": "{row.href}",
                    span { class: "type-dot", style: "background:var(--t-{row.tag.0})" }
                    span { class: "when", {row.date.format("%b %-d").to_string()} }
                    div { class: "what",
                        a { href: "{row.href}", b { "{row.title}" } }
                        span {
                            span { class: "tag {row.tag.0}", "{row.tag.1}" }
                            if let Some(hard) = row.hard { span { class: "tag grey", if hard { "Hard" } else { "Soft" } } }
                            if !row.when.is_empty() { " · {row.when}" }
                        }
                    }
                    div { class: "end",
                        if let Some(owner) = row.owner {
                            span { class: "avatars", span { class: "avatar sm", title: "{owner}", "{initials(owner)}" } }
                        }
                        {due_tag(today, row.date, false)}
                    }
                }
            }
            if rows.len() > 12 {
                div { class: "empty", a { class: "link", href: "{deadlines}", "{rows.len() - 12} more on Deadlines" } }
            }
        }
    }
}

fn details_card(view: &LawyerDetailView) -> Element {
    let client = view.client_dris.join(", ");
    let jurisdiction = view.jurisdiction.as_deref().unwrap_or("Not set");
    let resource = |kind: ResourceKind| {
        view.resources
            .resources
            .iter()
            .find(|r| r.kind == kind)
            .map(|r| r.url.clone())
    };
    let calendar = resource(ResourceKind::ProjectCalendar);
    let slack = resource(ResourceKind::PrivateSlackChannel);
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Details" } }
            dl { class: "facts",
                if !client.is_empty() { dt { "Client" } dd { "{client}" } }
                if let Some(entity) = &view.entity_name { dt { "Entity" } dd { "{entity}" } }
                dt { "Brand" } dd { "{view.brand_name}" }
                dt { "Jurisdiction" }
                dd { button { class: "nav-row-open matter-fact-open", r#type: "button", "command": "show-modal", "commandfor": "matter-jurisdiction", "aria-haspopup": "dialog", "{jurisdiction}" } }
                dt { "Trust account" }
                dd { match &view.trust_account { Some(name) => rsx! { "{name}" }, None => rsx! { span { class: "muted", "None: trust invoices are refused" } } } }
                if let Some(jurisdiction) = &view.onboarding_jurisdiction {
                    dt { "Onboarding jurisdiction" } dd { "{jurisdiction}" }
                }
                if !view.opened_at.is_empty() {
                    dt { "Opened" } dd { crate::components::LocalTime { at: view.opened_at.clone() } }
                }
                if let Some(at) = &view.last_committed_at {
                    dt { "Last commit" } dd { crate::components::LocalTime { at: at.clone() } }
                }
                dt { "Navigator version" }
                dd { match &view.navigator_version { Some(version) => rsx! { "{version}" }, None => rsx! { span { class: "muted", "Unknown" } } } }
                if let Some(url) = calendar {
                    dt { "Calendar" } dd { a { class: "link", href: "{url}", target: "_blank", rel: "noopener", "{view.code}" } " " span { class: "muted", "(Google)" } }
                }
                if let Some(url) = slack {
                    dt { "Slack" } dd { a { class: "link", href: "{url}", target: "_blank", rel: "noopener", "Private channel" } }
                }
            }
            {matter_info_dialog("matter-jurisdiction", "Jurisdiction", rsx! {
                dl { class: "facts",
                    dt { "Matter jurisdiction" } dd { "{jurisdiction}" }
                    if let Some(onboarding) = &view.onboarding_jurisdiction {
                        dt { "Onboarding jurisdiction" } dd { "{onboarding}" }
                    }
                }
            })}
        }
    }
}

fn team_card(view: &LawyerDetailView) -> Element {
    let mut people: Vec<_> = view.participations.iter().collect();
    people.sort_by_key(|p| (!p.is_lawyer_dri, p.is_client_dri, p.person_role == "client"));
    let participants = MatterTab::Participants.href(&view.code);
    let clients = people.iter().filter(|p| p.person_role == "client").count();
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Team" } div { class: "right", a { class: "link", href: "{participants}", "Participants" } } }
            if people.is_empty() { div { class: "empty", "No one is on this matter yet." } }
            ul { class: "feed matter-team",
                for p in people {
                    {team_contact(p, clients)}
                }
            }
        }
    }
}

fn team_contact(
    p: &crate::lawyer_project_participation::ParticipationRow,
    clients: usize,
) -> Element {
    let contact = format!("matter-contact-{}", p.id);
    let role = role_label(&RoleOnMatter {
        lead: p.is_lawyer_dri,
        primary: p.is_client_dri,
        participation: &p.participation,
        tier: &p.person_role,
        label: p.role_label.as_deref(),
        clients,
    });
    let email = p.person_email.trim();
    rsx! {
        li {
            button { class: "nav-team-contact", r#type: "button", "command": "show-modal", "commandfor": "{contact}", "aria-haspopup": "dialog",
                if let Some(src) = &p.avatar_url {
                    img { class: "avatar", src: "{src}", alt: "", width: "28", height: "28" }
                } else {
                    span { class: "avatar", "aria-hidden": "true", "{initials(&p.person_name)}" }
                }
                span { b { "{p.person_name}" } span { class: "meta", "{role}" } }
            }
            {matter_info_dialog(&contact, &p.person_name, rsx! {
                dl { class: "facts",
                    dt { "Role" } dd { "{role}" }
                    dt { "Email" }
                    dd {
                        if email.is_empty() { "No email address on file." }
                        else { a { class: "link", href: "mailto:{email}", "{email}" } }
                    }
                }
            })}
        }
    }
}

fn matter_info_dialog(id: &str, title: &str, body: Element) -> Element {
    rsx! {
        dialog { id: "{id}", class: "matter-info-dialog", "closedby": "any", "aria-labelledby": "{id}-title",
            header { class: "matter-info-dialog__heading",
                h2 { id: "{id}-title", "{title}" }
                button { class: "nav-btn nav-btn--secondary", r#type: "button", "command": "close", "commandfor": "{id}", "Close" }
            }
            div { class: "matter-info-dialog__body", {body} }
        }
    }
}

/// One person's place on a matter, as [`role_label`] reads it.
pub struct RoleOnMatter<'a> {
    /// Carries the lead attorney marker (`is_lawyer_dri`).
    pub lead: bool,
    /// Carries the primary client marker (`is_client_dri`).
    pub primary: bool,
    /// The participation word on the row.
    pub participation: &'a str,
    /// The person's system tier, which decides which side of the matter they are on.
    pub tier: &'a str,
    /// The firm's own name for the role, when it typed one.
    pub label: Option<&'a str>,
    /// How many clients the matter has.
    pub clients: usize,
}

/// How the firm names someone's place on a matter (Waleed, 2026-12-05). A label the firm typed ("Paralegal",
/// "Co-counsel") wins; otherwise the lead attorney, any other attorney, the client (the primary client when the matter
/// has several), and the clerk. A firm member’s label uses their firm role even if an old row names them as a client.
#[must_use]
pub fn role_label(role: &RoleOnMatter<'_>) -> String {
    if let Some(label) = role.label.map(str::trim).filter(|label| !label.is_empty()) {
        return label.to_string();
    }
    let firm_member = matches!(role.tier, "owner" | "admin" | "lawyer" | "clerk");
    let side = if firm_member && role.participation == "client" {
        role.tier
    } else {
        role.participation
    };
    match side {
        _ if role.lead => "Lead attorney".into(),
        "client" if role.primary && role.clients > 1 => "Primary client".into(),
        "client" => "Client".into(),
        "lawyer" | "owner" | "admin" => "Attorney".into(),
        "clerk" => "Clerk".into(),
        other => participation_label(other),
    }
}

/// What a person's account reaches, in the firm's words: the tier without the internal names.
#[must_use]
pub fn access_label(tier: &str) -> &'static str {
    match tier {
        "owner" | "admin" => "Administrator",
        "lawyer" => "Attorney",
        "clerk" => "Clerk",
        "client" => "Client",
        _ => "Limited",
    }
}

fn participation_label(participation: &str) -> String {
    let mut chars = participation.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars)
            .collect::<String>()
            .replace('_', " ")
    })
}

fn billing_card(view: &LawyerDetailView) -> Element {
    let open_tasks = view.tasks.iter().filter(|t| t.state != "done").count();
    let billing = MatterTab::Billing.href(&view.code);
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Billing" } div { class: "right", a { class: "link", href: "{billing}", "Open" } } }
            dl { class: "facts",
                dt { "Work in progress" } dd { {view.wip.clone().unwrap_or_else(|| "None".into())} }
                dt { "Outstanding" } dd { {view.outstanding.clone().unwrap_or_else(|| "None".into())} }
                if view.trust.any { dt { "Trust held" } dd { "{view.trust.held}" } }
                dt { "Open tasks" } dd { "{open_tasks}" }
                dt { "Unread" } dd { a { class: "link", href: "/app/projects/{view.code}/inbox", "{view.unread_inbox}" } }
            }
        }
    }
}

/// The Overview tab's two columns: description, key dates and Upcoming on the left; details, team and billing
/// on the right. The page's own extras (stage history, testimonial, closing note) follow in `extras`.
pub fn overview(view: &LawyerDetailView, extras: Element) -> Element {
    let today = parse_day(&view.today).unwrap_or_else(|| chrono::Utc::now().date_naive());
    let description = view
        .description
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    rsx! {
        div { class: "two",
            div { class: "stack",
                if let Some(description) = description {
                    div { class: "card",
                        div { class: "card-head", h2 { "About this matter" } }
                        p { class: "card-body", style: "white-space:pre-wrap;overflow-wrap:anywhere;margin:0", "{description}" }
                    }
                }
                {key_dates(view, today)}
                {upcoming_card(view, today)}
                {extras}
            }
            div { class: "stack",
                {details_card(view)}
                {team_card(view)}
                {billing_card(view)}
            }
        }
    }
}

/// The matter switcher shared by the Deadlines and Timeline tabs (`matterSwitch`). Each option is the same tab on
/// another matter; `navigator-redesign.js` follows the choice, and the Go button does it without JavaScript.
pub(super) fn matter_switch(view: &LawyerDetailView, tab: MatterTab) -> Element {
    if view.switch_matters.len() < 2 {
        return rsx! {};
    }
    rsx! {
        form { class: "tl-switch-row", method: "get", action: "/app/projects/{view.code}/switch",
            span { class: "label", "Matter" }
            input { r#type: "hidden", name: "tab", value: "{tab.segment()}" }
            select { class: "field tl-switch", name: "code", "aria-label": "Switch matter", "data-matter-switch": "{tab.segment()}",
                if !view.switch_matters.iter().any(|(code, _)| *code == view.code) {
                    option { value: "", disabled: true, selected: true, "Choose a matter" }
                }
                for (code, name) in &view.switch_matters {
                    option { value: "{code}", selected: *code == view.code, "{name}" }
                }
            }
            noscript { button { class: "btn sm", r#type: "submit", "Go" } }
        }
    }
}

/// One deadline row (`deadlineRow`): the check that completes it, the day, what it is, and how far off it is.
fn deadline_row(
    view: &LawyerDetailView,
    d: &crate::project_deadlines::DeadlineRow,
    today: NaiveDate,
    show_month: bool,
) -> Element {
    let done = d.status == "complete";
    let date = parse_day(&d.date);
    let (kind, label) = deadline_tag(&d.category);
    let time = crate::project_deadlines::when_label(d);
    let name = deadline_name(d);
    rsx! {
        div { class: if done { "tl-row done" } else { "tl-row" }, id: "deadline-{d.id}",
            if done {
                span { class: "check on", "aria-hidden": "true" }
            } else if view.role.is_lawyer_tier() {
                form { method: "post", action: "/app/api/projects/{view.id}/deadlines/{d.id}/complete", style: "display:contents",
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                    button { class: "check", r#type: "submit", "aria-label": "Mark complete: {name}", title: "Mark complete" }
                }
            } else {
                span { class: "check", "aria-hidden": "true" }
            }
            div { class: "tl-date",
                if let Some(date) = date {
                    b { {date.format("%-d").to_string()} }
                    span { {date.format(if show_month { "%b %Y" } else { "%a" }).to_string()} }
                }
            }
            div { class: "tl-what",
                b { "{name}" }
                span {
                    span { class: "tag {kind}", "{label}" }
                    span { class: "tag grey", if is_hard(&d.authority_kind) { "Hard" } else { "Soft" } }
                    if !d.authority_preview.is_empty() { span { title: "{d.authority}", "{d.authority_preview}" } }
                    if !time.is_empty() { span { "· {time}" } }
                    if d.visibility == "Client" { span { "· client sees it" } }
                }
            }
            div { class: "tl-end",
                if let Some(date) = date { {due_tag(today, date, done)} }
            }
        }
    }
}

/// The Deadlines tab's "Next up" card: the next open deadline (or the oldest overdue one) and its countdown.
fn next_up(next: Option<&crate::project_deadlines::DeadlineRow>, today: NaiveDate) -> Element {
    rsx! {
            div { class: "card tl-next",
                if let Some(next) = next {
                    {
                        let date = parse_day(&next.date);
                        let late = next.overdue;
                        let n = date.map(|d| (d - today).num_days());
                        let time = crate::project_deadlines::when_label(next);
                        rsx! {
                            span { class: "label", style: if late { "color:var(--red)" } else { "color:var(--accent)" }, if late { "Overdue" } else { "Next up" } }
                            h2 { {deadline_name(next)} }
                            div { class: "tl-next-when",
                                if let Some(date) = date { {date.format("%A, %B %-d, %Y").to_string()} }
                                if !time.is_empty() { " · {time}" }
                            }
                            div { class: if late { "tl-count bad" } else if n.is_some_and(|n| n <= 3) { "tl-count soon" } else { "tl-count" },
                                match n {
                                    Some(n) if n < 0 => format!("{} days overdue", -n),
                                    Some(0) => "Due today".to_string(),
                                    Some(1) => "1 day".to_string(),
                                    Some(n) => format!("{n} days"),
                                    None => next.due.clone(),
                                }
                            }
                            div { class: "small muted", "{next.authority_preview} · {next.role}" }
                        }
                    }
                } else {
                    h2 { "No open deadlines" }
                }
            }
    }
}

/// The Deadlines tab (`matterDeadlines`): what is next, the case's numbers, every open deadline by month, and the
/// completed ones folded away.
pub fn deadlines(view: &LawyerDetailView) -> Element {
    let today = parse_day(&view.today).unwrap_or_else(|| chrono::Utc::now().date_naive());
    let open: Vec<_> = view.deadlines.iter().collect();
    let past: Vec<_> = view
        .past_deadlines
        .iter()
        .filter(|d| d.status == "complete")
        .rev()
        .collect();
    let day = |d: &&crate::project_deadlines::DeadlineRow| parse_day(&d.date);
    let overdue = open.iter().filter(|d| d.overdue).count();
    let next = open
        .iter()
        .find(|d| day(d).is_some_and(|date| date >= today) && !d.overdue)
        .or_else(|| open.first())
        .copied();
    let within = |n: i64| {
        open.iter()
            .filter_map(day)
            .filter(|date| *date >= today && (*date - today).num_days() <= n)
            .count()
    };
    let court = open.iter().filter(|d| d.category == "Hearing").count();
    let hard = open.iter().filter(|d| is_hard(&d.authority_kind)).count();
    let mut months: Vec<(String, Vec<&crate::project_deadlines::DeadlineRow>)> = Vec::new();
    for d in &open {
        let key = d.date.get(..7).unwrap_or("").to_string();
        match months.last_mut() {
            Some((k, rows)) if *k == key => rows.push(d),
            _ => months.push((key, vec![d])),
        }
    }
    let this_month = today.format("%Y-%m").to_string();
    let review = format!(
        "{}?review=court-dates",
        MatterTab::Deadlines.href(&view.code)
    );
    rsx! {
        div { class: "tl-top",
            {next_up(next, today)}
            div { class: "card tl-stats",
                {matter_switch(view, MatterTab::Deadlines)}
                div { class: "tl-nums",
                    div { b { class: if overdue > 0 { "bad" } else { "" }, "{overdue}" } span { "Overdue" } }
                    div { b { "{within(7)}" } span { "Next 7 days" } }
                    div { b { "{within(30)}" } span { "Next 30 days" } }
                    div { b { "{court}" } span { "Court Dates" } }
                    div { b { "{hard}" } span { "Hard deadlines" } }
                    div { b { "{past.len()}" } span { "Completed" } }
                }
                div { class: "tl-actions",
                    a { class: "btn sm ghost", href: "{MatterTab::Timeline.href(&view.code)}", {ic("layers")} "Case timeline" }
                    span { style: "flex:1" }
                    a { class: "btn sm", href: "{review}", {ic("flag")} "Review proposed court dates" }
                }
            }
        }
        div { class: "card",
            div { class: "card-head", h2 { "Upcoming" } span { class: "sub", "{open.len()} open · synced to the matter calendar" } }
            if months.is_empty() { div { class: "empty", "No open deadlines." } }
            for (key, rows) in months {
                div { class: "tl-group",
                    div { class: if key < this_month { "day-label overdue" } else { "day-label" },
                        b {
                            {NaiveDate::parse_from_str(&format!("{key}-01"), "%Y-%m-%d").map_or_else(|_| "Undated".to_string(), |d| d.format("%B %Y").to_string())}
                        }
                        span { "{rows.len()}" }
                    }
                    for d in rows { {deadline_row(view, d, today, false)} }
                }
            }
        }
        if !past.is_empty() {
            details { class: "card", style: "margin-top:16px",
                summary { class: "card-head", style: "cursor:pointer", h2 { "Completed" } span { class: "sub", "{past.len()} · most recent first" } }
                for d in past { {deadline_row(view, d, today, false)} }
            }
        }
    }
}

/// What a timeline item is, which sets its colour, its filter and its row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Docket,
    Deadline,
    Hearing,
    Event,
    Activity,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Docket,
        Self::Deadline,
        Self::Hearing,
        Self::Event,
        Self::Activity,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Docket => "docket",
            Self::Deadline => "deadline",
            Self::Hearing => "hearing",
            Self::Event => "event",
            Self::Activity => "activity",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Docket => "Docket",
            Self::Deadline => "Deadlines",
            Self::Hearing => "Court Dates",
            Self::Event => "Calendar",
            Self::Activity => "Activity",
        }
    }

    const fn color(self) -> &'static str {
        match self {
            Self::Docket => "var(--t-docket)",
            Self::Deadline => "var(--t-deadline)",
            Self::Hearing => "var(--t-hearing)",
            Self::Event => "var(--t-meeting)",
            Self::Activity => "var(--t-task)",
        }
    }
}

/// One dated item on the Timeline tab: a docket entry, a deadline or court date, or other recorded activity.
struct Item<'a> {
    date: NaiveDate,
    title: String,
    sub: String,
    kind: Kind,
    deadline: Option<&'a crate::project_deadlines::DeadlineRow>,
}

/// The timeline's items, in date order: the docket rows the matter timeline already joins, each deadline (open and
/// completed) with its category, and the activity rows. The timeline's own copies of deadlines are left out, since
/// the deadline rows carry more.
fn timeline_items(view: &LawyerDetailView) -> (Vec<Item<'_>>, usize) {
    let mut undated = 0;
    let mut items: Vec<Item> = Vec::new();
    for event in &view.calendar_events {
        if event.status.starts_with("Deadline") {
            continue;
        }
        let Some(date) = event.sort_date.as_deref().and_then(parse_day) else {
            undated += 1;
            continue;
        };
        let kind = match event.status.as_str() {
            "Hearing" | "Trial" => Kind::Hearing,
            "Filed" | "Superseded" | "Source pending" => Kind::Docket,
            crate::project_timeline::CALENDAR_EVENT => Kind::Event,
            _ => Kind::Activity,
        };
        items.push(Item {
            date,
            title: event.event.clone(),
            sub: event.status.clone(),
            kind,
            deadline: None,
        });
    }
    for d in view.deadlines.iter().chain(
        view.past_deadlines
            .iter()
            .filter(|d| d.status == "complete"),
    ) {
        let Some(date) = parse_day(&d.date) else {
            undated += 1;
            continue;
        };
        let kind = if d.category == "Hearing" {
            Kind::Hearing
        } else {
            Kind::Deadline
        };
        items.push(Item {
            date,
            title: deadline_name(d),
            sub: String::new(),
            kind,
            deadline: Some(d),
        });
    }
    items.sort_by_key(|item| item.date);
    (items, undated)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimelineOrder {
    Date,
    Title,
}

/// The case Timeline defaults to chronology. Changing order keeps the filter controls mounted.
#[component]
pub fn MatterTimeline(view: LawyerDetailView) -> Element {
    let order = use_signal(|| TimelineOrder::Date);
    render_timeline(&view, order(), move |choice| {
        let mut order = order;
        order.set(choice);
    })
}

fn render_timeline(
    view: &LawyerDetailView,
    order: TimelineOrder,
    set_order: impl Fn(TimelineOrder) + Clone + 'static,
) -> Element {
    let today = parse_day(&view.today).unwrap_or_else(|| chrono::Utc::now().date_naive());
    let (items, undated) = timeline_items(view);
    let mut items: Vec<_> = items.into_iter().enumerate().collect();
    let by_date = order == TimelineOrder::Date;
    if !by_date {
        items.sort_by_cached_key(|(identity, item)| {
            (item.title.to_lowercase(), item.date, *identity)
        });
    }
    let count = |kind: Kind| items.iter().filter(|(_, item)| item.kind == kind).count();
    let today_at = by_date.then(|| {
        items
            .iter()
            .position(|(_, item)| item.date >= today)
            .unwrap_or(items.len())
    });
    let order_by_date = set_order.clone();
    let (date_style, title_style) = if by_date {
        ("nav-btn--primary", "nav-btn--secondary")
    } else {
        ("nav-btn--secondary", "nav-btn--primary")
    };
    let description = if by_date {
        "oldest first"
    } else {
        "title A–Z"
    };
    rsx! {
        div { class: "tl-view",
            div { class: "filters tl-bar",
                for kind in Kind::ALL {
                    input { class: "tl-filter", r#type: "checkbox", id: "tl-f-{kind.key()}", checked: kind != Kind::Activity }
                    label { class: "chip", r#for: "tl-f-{kind.key()}",
                        span { class: "sw", style: "background:{kind.color()}" }
                        "{kind.label()} "
                        span { class: "muted", "{count(kind)}" }
                    }
                }
                span { class: "grow" }
                div { role: "group", "aria-label": "Timeline order",
                    button { class: "nav-btn {date_style}", r#type: "button", "aria-pressed": by_date,
                        onclick: move |_| order_by_date(TimelineOrder::Date), "Date" }
                    button { class: "nav-btn {title_style}", r#type: "button", "aria-pressed": !by_date,
                        onclick: move |_| set_order(TimelineOrder::Title), "Title A–Z" }
                }
                {matter_switch(view, MatterTab::Timeline)}
            }
            div { class: "card", "data-open-at": by_date.then_some("today"),
                div { class: "card-head",
                    h2 { "Case timeline" }
                    span { class: "sub",
                        "{items.len()} entries · docket, deadlines, court dates, calendar events and matter activity, {description}"
                        if undated > 0 { " · {undated} undated not shown" }
                    }
                }
                if items.is_empty() { div { class: "empty", "Nothing recorded on this matter yet." } }
                for (n, (identity, item)) in items.iter().enumerate() {
                    div { key: "{identity}",
                        if Some(n) == today_at { div { class: "tl-now", id: "today", span { "Today · " {today.format("%b %-d").to_string()} } } }
                        if by_date && (n == 0 || items[n - 1].1.date.format("%Y-%m").to_string() != item.date.format("%Y-%m").to_string()) {
                            div { class: "day-label tl-month-h", b { {item.date.format("%B %Y").to_string()} } }
                        }
                        div { id: "tl-{identity}", class: "k-{item.kind.key()}",
                            if let Some(d) = item.deadline {
                                {deadline_row(view, d, today, !by_date)}
                            } else {
                                div { class: "tl-row docket", tabindex: "0", role: "button",
                                    "data-facts": crate::item_drawer::facts(item.kind.label(), &item.title, &[
                                        ("When", &item.date.format("%A, %B %-d, %Y").to_string()),
                                        ("Details", &item.sub),
                                        ("Status", if item.date <= today { "Recorded" } else { "Scheduled" }),
                                    ], ""),
                                    span { class: "tl-dk", style: "background:{item.kind.color()}" }
                                    div { class: "tl-date",
                                        b { {item.date.format("%-d").to_string()} }
                                        span { {item.date.format(if by_date { "%a" } else { "%b %Y" }).to_string()} }
                                    }
                                    div { class: "tl-what", b { "{item.title}" } span { span { class: "tag grey", "{item.sub}" } } }
                                    div { class: "tl-end", span { class: "small muted", if item.date <= today { "Recorded" } else { "Scheduled" } } }
                                }
                            }
                        }
                    }
                }
                if today_at == Some(items.len()) && !items.is_empty() { div { class: "tl-now", id: "today", span { "Today · " {today.format("%b %-d").to_string()} } } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(
        lead: bool,
        primary: bool,
        participation: &str,
        tier: &str,
        label: Option<&str>,
        clients: usize,
    ) -> String {
        role_label(&RoleOnMatter {
            lead,
            primary,
            participation,
            tier,
            label,
            clients,
        })
    }

    /// A custom label takes precedence. The fallback for a firm member uses their firm role.
    #[test]
    fn the_firm_names_each_role_and_keeps_firm_members_distinct_from_clients() {
        assert_eq!(
            named(false, false, "clerk", "clerk", Some("Paralegal"), 1),
            "Paralegal"
        );
        assert_eq!(
            named(
                false,
                false,
                "clerk",
                "clerk",
                Some("  Case coordinator "),
                1
            ),
            "Case coordinator"
        );
        assert_eq!(named(false, false, "client", "clerk", None, 1), "Clerk");
        assert_eq!(
            named(false, false, "clerk", "clerk", Some("   "), 1),
            "Clerk"
        );
        assert_eq!(
            named(true, false, "lawyer", "lawyer", None, 1),
            "Lead attorney"
        );
        assert_eq!(named(false, false, "lawyer", "lawyer", None, 1), "Attorney");
        assert_eq!(named(false, true, "client", "client", None, 1), "Client");
        assert_eq!(
            named(false, true, "client", "client", None, 2),
            "Primary client"
        );
        assert_eq!(access_label("clerk"), "Clerk");
        assert_eq!(access_label("owner"), "Administrator");
    }

    /// A declared Matter Page keeps the matter's crumb and tabs, and marks itself live once it mounts.
    #[test]
    fn a_declared_page_reads_inside_the_shell_and_reports_when_it_is_live() {
        let page_view = crate::sections::page::MatterPageView {
            code: "synthetic-matter".into(),
            matter_name: "Synthetic matter".into(),
            slug: "discovery".into(),
            title: "Discovery".into(),
            lens: crate::sections::PageLens::Lawyer,
            sections: crate::sections::SectionView::empty_set()
                .into_iter()
                .take(1)
                .collect(),
            tabs: Vec::new(),
            engagement_handoff: None,
            role: crate::people::ViewerRole::Lawyer,
            logo: None,
            tokens_href: String::new(),
            preview: None,
            shell_person: None,
            pinned_tabs: Vec::new(),
        };
        let mut page = crate::test_events::Mounted::new(VirtualDom::new_with_props(
            MatterPageInShell,
            MatterPageInShellProps { view: page_view },
        ));
        let html = page.html();
        assert!(
            html.contains("<h2>Discovery</h2>") && html.contains("Synthetic matter"),
            "{html}"
        );
        assert!(html.contains(r#"data-hydrated="false""#), "{html}");
        page.mount(0);
        assert!(page.html().contains(r#"data-hydrated="true""#));
    }

    #[component]
    fn TimelinePreview(view: LawyerDetailView, order: TimelineOrder) -> Element {
        render_timeline(&view, order, drop)
    }

    fn timeline_html(view: &LawyerDetailView, order: TimelineOrder) -> String {
        dioxus_ssr::render_element(rsx! { TimelinePreview { view: view.clone(), order } })
    }

    #[test]
    fn the_order_buttons_switch_the_timeline_between_date_and_title() {
        let view = LawyerDetailView {
            code: "m".into(),
            name: "Tansy v. Tansy".into(),
            today: "2026-12-03".into(),
            ..Default::default()
        };
        let mut page = crate::test_events::Mounted::new(VirtualDom::new_with_props(
            MatterTimeline,
            MatterTimelineProps { view },
        ));
        assert!(page.html().contains("oldest first"));
        page.click(1);
        let html = page.html();
        assert!(
            html.contains("title A–Z") && !html.contains("oldest first"),
            "{html}"
        );
        page.click(0);
        assert!(page.html().contains("oldest first"));
    }

    #[test]
    fn built_in_tabs_take_the_prototype_names() {
        assert_eq!(tab_label("Finances"), "Billing");
        assert_eq!(tab_label("Matter timeline"), "Timeline");
        assert_eq!(tab_label("Discovery"), "Discovery");
    }

    #[test]
    fn each_kind_of_deadline_takes_its_agenda_color() {
        for (category, class, label) in [
            ("Hearing", "hearing", "Court date"),
            ("Trial day", "hearing", "Court date"),
            ("Discovery", "discovery", "Discovery"),
            ("Deposition", "discovery", "Deposition"),
            ("Court", "court", "Court"),
            ("Conference", "meeting", "Conference"),
            ("Consult", "meeting", "Consult"),
            ("Call", "meeting", "Call"),
            ("Internal", "task", "Internal"),
            ("Tickler", "task", "Tickler"),
            ("", "deadline", "Deadline"),
            ("Uncategorized", "deadline", "Deadline"),
        ] {
            assert_eq!(
                deadline_tag(category),
                (class, label.to_string()),
                "{category}"
            );
        }
    }

    #[test]
    fn hearings_are_court_dates_and_statutes_are_hard() {
        assert!(is_hard("Court order"));
        assert!(!is_hard("Internal target"));
        assert_eq!(time_label("09:30"), "9:30 AM");
        // On the hour the prototype drops the minutes: `8 PM`, not `8:00 PM`.
        assert_eq!(time_label("20:00"), "8 PM");
        assert_eq!(time_label("12:00"), "12 PM");
        assert_eq!(time_label("00:05"), "12:05 AM");
        assert_eq!(time_label(""), "");
    }

    /// Waleed (2026-12-03): the drawn line was unreadable with a real docket, so the timeline is the list alone,
    /// titled Case timeline, with a Today divider the page opens at and the filter chips over it.
    #[test]
    fn the_timeline_is_a_list_that_opens_at_today() {
        let row = |title: &str, date: &str| crate::project_deadlines::DeadlineRow {
            title: title.into(),
            date: date.into(),
            ..Default::default()
        };
        let view = LawyerDetailView {
            code: "m".into(),
            name: "Tansy v. Tansy".into(),
            deadlines: vec![
                row("Answer filed", "2026-11-20"),
                row("Pretrial memo due", "2026-12-08"),
            ],
            today: "2026-12-03".into(),
            ..Default::default()
        };
        let html = timeline_html(&view, TimelineOrder::Date);
        assert!(!html.contains("tl-track"), "no drawn line: {html}");
        assert!(!html.contains("In date order"), "{html}");
        assert!(html.contains("<h2>Case timeline</h2>"), "{html}");
        assert!(
            html.contains(r#"id="tl-f-docket""#),
            "the chips still filter: {html}"
        );
        let today = html
            .find(r#"id="today""#)
            .expect("a Today divider to open at");
        let before = html.find("Answer filed").unwrap();
        let after = html.find("Pretrial memo due").unwrap();
        assert!(
            before < today && today < after,
            "Today sits between past and ahead: {html}"
        );
        assert!(html.contains(r#"data-open-at="today""#), "{html}");
    }

    #[test]
    fn title_sort_keeps_each_row_and_its_date_and_links() {
        let deadline = |id: &str, title: &str, date: &str| crate::project_deadlines::DeadlineRow {
            id: id.into(),
            title: title.into(),
            date: date.into(),
            ..Default::default()
        };
        let view = LawyerDetailView {
            code: "sample-timeline".into(),
            deadlines: vec![
                deadline("z", "Zebra", "2026-11-20"),
                deadline("b-later", "beta", "2026-12-10"),
                deadline("b-earlier", "Beta", "2026-12-01"),
            ],
            calendar_events: vec![crate::project_calendar::CalendarEvent {
                event: "alpha".into(),
                sort_date: Some("2026-12-08T10:00:00Z".into()),
                status: "Filed".into(),
                ..Default::default()
            }],
            today: "2026-12-03".into(),
            ..Default::default()
        };

        let chronological = timeline_html(&view, TimelineOrder::Date);
        let alphabetical = timeline_html(&view, TimelineOrder::Title);
        assert!(chronological.find("Zebra").unwrap() < chronological.find("alpha").unwrap());
        assert!(alphabetical.find("alpha").unwrap() < alphabetical.find("Beta").unwrap());
        assert!(alphabetical.find("Beta").unwrap() < alphabetical.find("beta").unwrap());
        assert!(alphabetical.find("beta").unwrap() < alphabetical.find("Zebra").unwrap());
        assert!(alphabetical.contains("Title A–Z") && alphabetical.contains("Nov 2026"));
        assert!(!alphabetical.contains("data-open-at="));
        for identifier in [
            "tl-0",
            "tl-1",
            "tl-2",
            "tl-3",
            "deadline-b-earlier",
            "tl-f-docket",
        ] {
            let id = format!("id=\"{identifier}\"");
            assert!(chronological.contains(&id) && alphabetical.contains(&id));
        }
    }

    /// Both modes open the Project Brand portal in their own tab.
    #[test]
    fn the_header_offers_both_client_previews() {
        let view = LawyerDetailView {
            code: "m".into(),
            client_portal_href: Some("https://portal.example.test/portal".into()),
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(matter_head(&view, "/app/projects/m/tasks"));
        for mode in ["client", "client-dri"] {
            assert!(
                html.contains(&format!(
                    r#"href="https://portal.example.test/portal?as={mode}&#38;of=m" target="_blank""#
                )),
                "{html}"
            );
        }
    }

    #[test]
    fn the_header_marks_the_current_tab_and_counts_open_deadlines() {
        let view = LawyerDetailView {
            code: "m".into(),
            name: "Cruller v. Prine".into(),
            status: "active".into(),
            lawyer_dris: vec!["Nicholas Shook".into()],
            page_tabs: vec![
                MatterTab::Overview.page_tab("m"),
                MatterTab::Deadlines.page_tab("m"),
                MatterTab::Billing.page_tab("m"),
            ],
            deadlines: vec![crate::project_deadlines::DeadlineRow {
                title: "Answer due".into(),
                date: "2026-12-10".into(),
                ..Default::default()
            }],
            today: "2026-12-02".into(),
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(matter_head(&view, "/app/projects/m/deadlines"));
        assert!(html.contains("Cruller v. Prine"), "{html}");
        assert!(html.contains(r#"class="on""#), "{html}");
        assert!(html.contains(r#"<span class="n">1</span>"#), "{html}");
        assert!(html.contains(">Billing<"), "{html}");
        let body = dioxus_ssr::render_element(overview(&view, rsx! {}));
        assert!(body.contains("Answer due"), "{body}");
        assert!(body.contains("8 days"), "{body}");
    }

    fn labels(tabs: &[crate::sections::page::PageTab]) -> Vec<String> {
        tabs.iter()
            .map(|t| tab_label(&t.label).to_string())
            .collect()
    }

    #[test]
    fn the_strip_is_the_fixed_nine_then_the_pins() {
        use crate::sections::page::PageTab;
        let mut available: Vec<PageTab> = std::iter::once(MatterTab::Overview)
            .chain(MatterTab::WORKBENCH)
            .map(|t| t.page_tab("m"))
            .collect();
        available.push(PageTab {
            label: "Discovery".into(),
            href: "/app/projects/m/discovery".into(),
        });
        available.push(PageTab {
            label: "Trial prep".into(),
            href: "/app/projects/m/trial-prep".into(),
        });

        let (strip, extras) = matter_strip("m", &available, &[]);
        assert_eq!(
            labels(&strip),
            [
                "Overview",
                "Timeline",
                "Deadlines",
                "Tasks",
                "Billing",
                "Communications",
                "Documents",
                "Contacts",
                "Participants"
            ]
        );
        let offered: Vec<&str> = extras.iter().map(|e| e.key.as_str()).collect();
        assert!(
            offered.contains(&"onboarding")
                && offered.contains(&"court-docket")
                && offered.contains(&"discovery"),
            "{offered:?}"
        );
        assert!(!offered.contains(&"deadlines"), "{offered:?}");

        let pins = vec![
            "trial-prep".to_string(),
            "court-docket".to_string(),
            "gone".to_string(),
        ];
        let (strip, extras) = matter_strip("m", &available, &pins);
        assert_eq!(labels(&strip)[9..], ["Trial prep", "Docket"]);
        assert!(extras.iter().any(|e| e.key == "trial-prep" && e.pinned));
    }

    #[test]
    fn a_ledger_page_marks_billing_and_notes_mark_communications() {
        let tabs: Vec<_> = [
            MatterTab::Overview,
            MatterTab::Billing,
            MatterTab::Communications,
        ]
        .map(|t| t.page_tab("m"))
        .to_vec();
        let html = dioxus_ssr::render_element(tab_strip(
            "m",
            &tabs,
            "/app/projects/m/time-expenses",
            |_| 0,
        ));
        assert!(
            html.contains(r#"class="on" href="/app/projects/m/billing""#),
            "{html}"
        );
        let html = dioxus_ssr::render_element(tab_strip(
            "m",
            &tabs,
            "/app/projects/m/matter-notes",
            |_| 0,
        ));
        assert!(
            html.contains(r#"class="on" href="/app/projects/m/communications""#),
            "{html}"
        );
    }

    fn deadline(
        id: &str,
        title: &str,
        date: &str,
        category: &str,
    ) -> crate::project_deadlines::DeadlineRow {
        crate::project_deadlines::DeadlineRow {
            id: id.into(),
            title: title.into(),
            date: date.into(),
            category: category.into(),
            authority_kind: "Court order".into(),
            authority: "Scheduling order, page 2".into(),
            authority_preview: "Scheduling order".into(),
            status: "open".into(),
            ..Default::default()
        }
    }

    fn person(
        name: &str,
        role: &str,
        participation: &str,
        lead: bool,
        primary: bool,
    ) -> crate::lawyer_project_participation::ParticipationRow {
        crate::lawyer_project_participation::ParticipationRow {
            id: name.into(),
            person_name: name.into(),
            person_email: String::new(),
            person_role: role.into(),
            participation: participation.into(),
            is_lawyer_dri: lead,
            is_client_dri: primary,
            role_label: None,
            avatar_url: None,
        }
    }

    fn busy_matter() -> LawyerDetailView {
        use crate::project_resources::{ProjectResource, ProjectResourcesView};
        let mut hearing = deadline("h", "", "2026-12-04", "Hearing");
        hearing.time = "09:30".into();
        hearing.visibility = "Client".into();
        let mut late = deadline("late", "Overdue answer", "2026-11-20", "");
        late.overdue = true;
        let mut done = deadline("done", "Filed complaint", "2026-10-01", "Pleadings");
        let mut long = deadline("d1", "", "2026-12-20", "Discovery");
        long.description = format!("\n{}", "Serve discovery responses ".repeat(5));
        done.status = "complete".into();
        LawyerDetailView {
            id: "project-id".into(),
            code: "m".into(),
            name: "Cruller v. Prine".into(),
            status: "pitch".into(),
            role: crate::people::ViewerRole::Lawyer,
            entity_name: Some("Cruller LLC".into()),
            brand: "guieb-shook".into(),
            brand_name: "Guieb Shook".into(),
            jurisdiction: Some("California".into()),
            trust_account: Some("CA IOLTA".into()),
            onboarding_jurisdiction: Some("CA".into()),
            description: Some("A dispute about donuts.".into()),
            client_dris: vec!["Casey Client".into()],
            opened_at: "2026-01-02T03:04:05Z".into(),
            last_committed_at: Some("2026-12-01T00:00:00Z".into()),
            navigator_version: Some("26.12.1".into()),
            missing_offboarding_letter: true,
            wip: Some("$1,200.00".into()),
            trust: crate::portal_project_detail::TrustView {
                held: "$5,000.00".into(),
                any: true,
                ..Default::default()
            },
            unread_inbox: 3,
            resources: ProjectResourcesView {
                resources: vec![
                    ProjectResource {
                        kind: ResourceKind::ProjectCalendar,
                        url: "https://calendar.example.com/m".into(),
                    },
                    ProjectResource {
                        kind: ResourceKind::PrivateSlackChannel,
                        url: "https://slack.example.com/m".into(),
                    },
                ],
                ..Default::default()
            },
            participations: vec![
                person("Casey Client", "client", "client", false, true),
                person("Nora Lead", "lawyer", "lawyer", true, false),
                person("Pat Roe", "clerk", "clerk", false, false),
            ],
            deadlines: vec![
                late,
                hearing,
                long,
                deadline("d2", "", "2027-01-15", "Uncategorized"),
            ],
            past_deadlines: vec![done],
            tasks: (0..12)
                .map(|n| crate::project_tasks::TaskRow {
                    id: format!("t{n}"),
                    title: format!("Task {n}"),
                    state: if n == 0 { "done".into() } else { "todo".into() },
                    assignee: Some("Nora Lead".into()),
                    cutoff: None,
                    due_on: Some(format!("2027-02-{:02}", n + 1)),
                    ..Default::default()
                })
                .collect(),
            switch_matters: vec![
                ("m".into(), "Cruller v. Prine".into()),
                ("n".into(), "Tansy v. Tansy".into()),
            ],
            today: "2026-12-03".into(),
            csrf_token: "tok".into(),
            ..Default::default()
        }
    }

    /// The Overview reads every card from the matter: key dates, Upcoming (twelve rows, then a link), the description,
    /// details with the calendar and Slack, the team by role, and billing with trust.
    #[test]
    fn the_overview_shows_each_card_from_the_matter() {
        let mut view = busy_matter();
        view.participations[1].id = "lead".into();
        view.participations[1].avatar_url = Some("/app/people/abc/avatar".into());
        view.participations[1].person_email = "nora@example.test".into();
        let html = dioxus_ssr::render_element(overview(&view, rsx! { p { "Extra card" } }));
        for expected in [
            "Overdue answer",
            "Court date",
            "9:30 AM",
            "Discovery",
            "Hard",
            "A dispute about donuts.",
            "Cruller LLC",
            "Guieb Shook",
            r#"commandfor="matter-jurisdiction" aria-haspopup="dialog">California</button>"#,
            r#"<dialog id="matter-jurisdiction" class="matter-info-dialog""#,
            "<dt>Matter jurisdiction</dt><dd>California</dd>",
            "<dt>Trust account</dt><dd>CA IOLTA</dd>",
            "<dt>Onboarding jurisdiction</dt><dd>CA</dd>",
            "<dt>Navigator version</dt><dd>26.12.1</dd>",
            r#"datetime="2026-01-02T03:04:05Z" data-local"#,
            "Casey Client",
            "https://calendar.example.com/m",
            "Private channel",
            "Lead attorney",
            "Clerk",
            "$5,000.00",
            "$1,200.00",
            "more on Deadlines",
            "Extra card",
            r#"title="Nora Lead""#,
            r#"src="/app/people/abc/avatar""#,
            r#"command="show-modal" commandfor="matter-contact-lead""#,
            r#"<dialog id="matter-contact-lead" class="matter-info-dialog""#,
            r#"href="mailto:nora@example.test""#,
            "No email address on file.",
            ">PR</span>",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        let description = html.find("About this matter").expect("description heading");
        let upcoming = html.find("Upcoming").expect("upcoming heading");
        assert!(description < upcoming);
        assert!(
            !html.contains("guiebshook.com"),
            "the brand reads by name, not host: {html}"
        );
        assert!(
            html.contains("Serve discovery responses") && html.contains('…'),
            "a long name is cut: {html}"
        );
        assert!(
            !html.contains("Task 0"),
            "a finished task is not upcoming: {html}"
        );

        let empty = LawyerDetailView {
            code: "e".into(),
            today: "2026-12-03".into(),
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(overview(&empty, rsx! {}));
        assert!(
            html.contains("Nothing upcoming.") && html.contains("No one is on this matter yet."),
            "{html}"
        );
        assert!(
            html.contains("Jurisdiction") && html.contains("Not set"),
            "{html}"
        );
        assert!(!html.contains("About this matter"), "{html}");
        assert!(
            html.contains(
                r#"<dt>Navigator version</dt><dd><span class="muted">Unknown</span></dd>"#
            ),
            "{html}"
        );
    }

    #[test]
    fn the_header_flags_a_missing_letter_and_offers_the_more_tabs() {
        use crate::sections::page::PageTab;
        let mut view = busy_matter();
        view.lawyer_dris = vec!["Nora Lead".into()];
        view.page_tabs = ["discovery", "trial-prep", "exhibits", "witnesses"]
            .iter()
            .map(|key| PageTab {
                label: (*key).into(),
                href: format!("/app/projects/m/{key}"),
            })
            .collect();
        view.pinned_tabs = vec!["discovery".into(), "trial-prep".into(), "exhibits".into()];
        let html = dioxus_ssr::render_element(matter_head(&view, "/app/projects/m/discovery"));
        for expected in [
            "Missing offboarding letter",
            "Pitch",
            "More tabs",
            "Three tabs are pinned",
            "Unpin discovery",
            "Relationship graph",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        assert!(
            !html.contains("Pin witnesses"),
            "a full strip offers no fourth pin: {html}"
        );
        assert!(html.contains("/timer/start"), "{html}");
        assert!(html.contains(">NL<"), "initials without a photo: {html}");
        view.lawyer_dri_avatars = vec![Some("/app/people/abc/avatar".into())];
        let html = dioxus_ssr::render_element(matter_head(&view, "/app/projects/m"));
        assert!(
            html.contains(r#"src="/app/people/abc/avatar""#) && !html.contains(">NL<"),
            "the lead's photo replaces the initials: {html}"
        );
        assert_eq!(status_tag_text("closed"), "Closed");
        assert_eq!(status_tag_text("on-hold"), "on-hold");
    }

    fn status_tag_text(status: &str) -> String {
        let html = dioxus_ssr::render_element(status_tag(status));
        html.split('>')
            .nth(1)
            .unwrap()
            .trim_end_matches("</span")
            .to_string()
    }

    /// The Deadlines tab: what is next, the numbers, the open deadlines by month and the completed ones folded away.
    #[test]
    fn the_deadlines_tab_counts_and_groups_by_month() {
        let view = busy_matter();
        let html = dioxus_ssr::render_element(deadlines(&view));
        for expected in [
            "Next up",
            "Friday, December 4, 2026",
            "1 day",
            "Review proposed court dates",
            "November 2026",
            "January 2027",
            "day-label overdue",
            "Completed",
            "Filed complaint",
            "client sees it",
            "Mark complete: Overdue answer",
            r#"data-matter-switch="deadlines""#,
            "Tansy v. Tansy",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        let client = LawyerDetailView {
            role: crate::people::ViewerRole::Client,
            ..busy_matter()
        };
        assert!(!dioxus_ssr::render_element(deadlines(&client)).contains("Mark complete"));

        let late_only = LawyerDetailView {
            deadlines: vec![busy_matter().deadlines[0].clone()],
            ..busy_matter()
        };
        let html = dioxus_ssr::render_element(deadlines(&late_only));
        assert!(
            html.contains("Overdue") && html.contains("13 days overdue"),
            "{html}"
        );
        let none = LawyerDetailView {
            today: "2026-12-03".into(),
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(deadlines(&none));
        assert!(html.contains("No open deadlines"), "{html}");
    }

    #[test]
    fn a_countdown_names_today_tomorrow_and_days_ahead() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        for (date, expected) in [("2026-12-03", "Due today"), ("2026-12-10", "7 days")] {
            let html =
                dioxus_ssr::render_element(next_up(Some(&deadline("x", "X", date, "")), today));
            assert!(html.contains(expected), "{expected}: {html}");
        }
        let mut undated = deadline("x", "X", "", "");
        undated.due = "When the court rules".into();
        let html = dioxus_ssr::render_element(next_up(Some(&undated), today));
        assert!(html.contains("When the court rules"), "{html}");
    }

    #[test]
    fn the_timeline_names_hearings_docket_and_undated_rows() {
        let mut view = busy_matter();
        view.calendar_events = vec![
            crate::project_calendar::CalendarEvent {
                event: "Trial".into(),
                sort_date: Some("2027-03-01".into()),
                status: "Trial".into(),
                ..Default::default()
            },
            crate::project_calendar::CalendarEvent {
                event: "Status note".into(),
                sort_date: Some("2026-11-01".into()),
                status: "Note".into(),
                ..Default::default()
            },
            crate::project_calendar::CalendarEvent {
                event: "Undated".into(),
                sort_date: None,
                status: "Filed".into(),
                ..Default::default()
            },
            crate::project_calendar::CalendarEvent {
                event: "Mirror".into(),
                sort_date: Some("2026-11-02".into()),
                status: "Deadline set".into(),
                ..Default::default()
            },
        ];
        view.deadlines.push(deadline("nodate", "No date", "", ""));
        let html = timeline_html(&view, TimelineOrder::Date);
        assert!(html.contains("2 undated not shown"), "{html}");
        assert!(
            html.contains("Scheduled") && html.contains("Recorded"),
            "{html}"
        );
        assert!(!html.contains("Mirror"), "{html}");
        let future = LawyerDetailView {
            today: "2030-01-01".into(),
            ..view.clone()
        };
        let html = timeline_html(&future, TimelineOrder::Date);
        assert!(
            html.rfind(r#"id="today""#).unwrap() > html.find("Trial").unwrap(),
            "{html}"
        );
        let empty = timeline_html(
            &LawyerDetailView {
                today: "2026-12-03".into(),
                ..Default::default()
            },
            TimelineOrder::Date,
        );
        assert!(
            empty.contains("Nothing recorded on this matter yet."),
            "{empty}"
        );
    }

    #[test]
    fn participation_words_read_as_labels() {
        assert_eq!(
            named(false, false, "local_counsel", "client", None, 1),
            "Local counsel"
        );
        assert_eq!(named(false, false, "", "client", None, 1), "");
        assert_eq!(access_label("someone"), "Limited");
        assert_eq!(access_label("lawyer"), "Attorney");
        assert_eq!(tab_label("Court docket"), "Docket");
    }

    #[test]
    fn an_untitled_deadline_without_text_is_named_by_its_category() {
        let name = |category: &str| {
            deadline_name(&crate::project_deadlines::DeadlineRow {
                category: category.into(),
                ..crate::project_deadlines::DeadlineRow::default()
            })
        };
        assert_eq!(name("Hearing"), "Court date");
        assert_eq!(name(""), "Deadline");
        assert_eq!(name("Uncategorized"), "Deadline");
        assert_eq!(name("Discovery"), "Discovery deadline");
    }

    /// A page date that does not parse falls back to today, and a deadline without a date is grouped as undated.
    #[test]
    fn an_unreadable_date_groups_as_undated_and_todays_page_still_renders() {
        let view = LawyerDetailView {
            code: "m".into(),
            today: "today".into(),
            deadlines: vec![
                deadline("b", "Second filing", "2999-01-05", "court"),
                deadline("a", "First filing", "2999-01-05", "court"),
                deadline("c", "Someday", "", "court"),
            ],
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(deadlines(&view));
        assert!(html.contains("<b>Undated</b>"));
        assert!(html.contains("<b>January 2999</b>"));
        let dates = dioxus_ssr::render_element(overview(&view, rsx! {}));
        assert!(dates.contains("Second filing") && dates.contains("First filing"));
        let timeline = timeline_html(&view, TimelineOrder::Date);
        assert!(timeline.contains("Second filing") && !timeline.contains("Someday"));
    }
}
