//! Home, in the redesign's markup (the prototype's `homeFocused` and `homeDetailed` in `navigator/v1/app.js`).
//!
//! Every number and row comes from the same scoped entries the agenda has always read; only the markup changed.
//! Filters stay plain GET forms, so the page works without JavaScript.
use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;

use super::{Agenda, Entry};
use crate::redesign::{ic, initials};

/// A matter on the home page's "My matters" card.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MatterRow {
    pub code: String,
    pub name: String,
    /// The matter's current case stage, when the Firm has placed it in one.
    pub stage: Option<String>,
    /// The stage's position among the Firm's stages, and how many there are.
    pub stage_step: Option<(usize, usize)>,
}

/// The query values a filter form carries forward, minus the one its own buttons set.
struct Carry<'a> {
    firm: Option<String>,
    mode: &'a str,
    assignee: &'a str,
    range: String,
    kind: &'a str,
    day: Option<String>,
}

impl Carry<'_> {
    fn hidden(&self, except: &str) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(firm) = &self.firm {
            out.push(("firm", firm.clone()));
        }
        for (key, value) in [
            ("mode", self.mode.to_owned()),
            ("assignee", self.assignee.to_owned()),
            ("range", self.range.clone()),
            ("kind", self.kind.to_owned()),
        ] {
            if !value.is_empty() {
                out.push((key, value));
            }
        }
        if let Some(day) = &self.day {
            out.push(("day", day.clone()));
        }
        out.retain(|(key, _)| *key != except);
        out
    }
}

/// A segmented control: one GET form whose buttons set `name`.
fn seg(
    class: &str,
    name: &'static str,
    options: &[(&str, &str)],
    current: &str,
    carry: &Carry,
) -> Element {
    let hidden = carry.hidden(name);
    rsx! {
        form { class: "seg {class}", method: "get", action: "/app/home",
            for (key, value) in hidden { input { r#type: "hidden", name: key, value: "{value}" } }
            for (value, label) in options.iter().copied() {
                button { class: if value == current { "on" } else { "" }, name: name, value: value, "aria-pressed": if value == current { "true" } else { "false" }, "{label}" }
            }
        }
    }
}

/// The six colored kinds, in filter order: the slug and the filter label. The same list as
/// `store::deadline_calendar::ItemKind::ALL`, which the Google Calendar mirror colors from; a test holds them equal.
pub(super) const KINDS: [(&str, &str); 6] = [
    ("filing", "Filing deadlines"),
    ("court", "Court deadlines"),
    ("hearing", "Court Dates"),
    ("discovery", "Discovery"),
    ("meeting", "Meetings"),
    ("task", "Tasks"),
];

/// An entry's colored kind (one of [`KINDS`]), and its tag label.
pub(super) fn item_type(entry: &Entry) -> (&'static str, String) {
    match entry.kind.as_str() {
        "Deadline" => {
            let label = entry
                .category
                .as_deref()
                .filter(|c| !c.is_empty())
                .map_or_else(
                    || "Deadline".into(),
                    |c| crate::project_deadlines::category_label(c).to_string(),
                );
            let tone = KINDS
                .iter()
                .map(|(slug, _)| *slug)
                .find(|slug| *slug == entry.tone)
                .unwrap_or_else(|| deadline_tone(entry.category.as_deref()));
            let label = if tone == "hearing" && entry.category.as_deref() == Some("hearing") {
                "Court date".into()
            } else {
                label
            };
            (tone, label)
        }
        "Court date" => ("hearing", "Court date".into()),
        "Task" => ("task", "Task".into()),
        _ => ("meeting", "Meeting".into()),
    }
}

/// A deadline's kind from its category alone, for an entry built without one.
fn deadline_tone(category: Option<&str>) -> &'static str {
    match category {
        Some("hearing" | "status_conference" | "trial_day") => "hearing",
        Some("discovery" | "deposition") => "discovery",
        Some("conference" | "consult" | "call") => "meeting",
        Some("internal" | "tickler") => "task",
        _ => "filing",
    }
}

pub(super) fn type_color(kind: &str) -> &'static str {
    match kind {
        "court" => "var(--t-court)",
        "hearing" => "var(--t-hearing)",
        "discovery" => "var(--t-discovery)",
        "meeting" => "var(--t-meeting)",
        "task" => "var(--t-task)",
        _ => "var(--t-deadline)",
    }
}

/// The matter code an entry's link points into (`/app/projects/<code>/…`).
pub(super) fn code_of(entry: &Entry) -> Option<&str> {
    entry
        .href
        .strip_prefix("/app/projects/")?
        .split(['/', '?', '#'])
        .next()
        .filter(|c| !c.is_empty())
}

/// The drawer facts of a docket court date or a Google Calendar meeting. A deadline or task opens its own drawer.
pub(super) fn entry_facts(entry: &Entry) -> Option<String> {
    if matches!(entry.kind.as_str(), "Deadline" | "Task") {
        return None;
    }
    let mut when = entry
        .date
        .map(|d| d.format("%A, %B %-d, %Y").to_string())
        .unwrap_or_default();
    if let Some(time) = entry.when.clone().or_else(|| {
        entry
            .time
            .as_deref()
            .map(crate::matter_redesign::time_label)
    }) {
        when = format!("{when} · {time}");
    }
    let source = if entry.kind == "Court date" {
        "Court docket"
    } else {
        "Google Calendar"
    };
    Some(crate::item_drawer::facts(
        &item_type(entry).1,
        &entry.title,
        &[
            ("When", &when),
            ("Matter", &entry.project),
            ("Source", source),
        ],
        "Open matter",
    ))
}

pub(super) fn is_hard(entry: &Entry) -> bool {
    entry.deadline.as_ref().is_some_and(|d| {
        matches!(
            d.authority_kind.as_str(),
            "Statute" | "Court rule" | "Court order"
        )
    })
}

pub(super) fn done(entry: &Entry) -> bool {
    matches!(entry.state.as_str(), "done" | "complete")
}

/// The prototype's due tag (`dueTag`).
pub(crate) fn due_tag(today: NaiveDate, date: NaiveDate, is_done: bool) -> Element {
    if is_done {
        return rsx! { span { class: "due later", "Done" } };
    }
    let n = (date - today).num_days();
    let (class, text) = match n {
        n if n < 0 => ("overdue", format!("{}d overdue", -n)),
        0 => ("overdue", "Today".into()),
        1 => ("soon", "Tomorrow".into()),
        2..=3 => ("soon", format!("{n} days")),
        n => ("later", format!("{n} days")),
    };
    rsx! { span { class: "due {class}", "{text}" } }
}

pub(super) fn owner_name(entry: &Entry) -> Option<&str> {
    entry
        .deadline
        .as_ref()
        .map(|d| d.owner.as_str())
        .filter(|o| *o != "Unassigned")
}

/// One agenda row (`itemRow`).
/// Where an entry is checked off, and what that form posts: a deadline's `complete` action, or a task's move to
/// done. Court dates from the docket and calendar meetings have none.
fn completion(entry: &Entry) -> Option<(&str, Option<&'static str>)> {
    match entry.kind.as_str() {
        "Deadline" => entry
            .deadline
            .as_ref()
            .and_then(|d| d.complete_href.as_deref())
            .map(|href| (href, None)),
        "Task" => entry.done_href.as_deref().map(|href| (href, Some("done"))),
        _ => None,
    }
}

/// One agenda row (`itemRow`). The check circle completes the deadline or task in place, as the prototype's does,
/// and the page returns to Home; the rest of the row opens the item on its matter.
pub(super) fn item_row(
    entry: &Entry,
    today: NaiveDate,
    show_date: bool,
    show_owner: bool,
    csrf: &str,
    here: &str,
) -> Element {
    let (kind, label) = item_type(entry);
    let is_done = done(entry);
    let action = completion(entry).filter(|_| !is_done);
    let when = match (show_date, entry.date) {
        (true, Some(date)) => date.format("%b %-d").to_string(),
        _ if entry.kind == "Task" => "Task".into(),
        _ => entry.when.clone().unwrap_or_else(|| {
            entry
                .time
                .as_deref()
                .map_or_else(|| "All day".into(), crate::matter_redesign::time_label)
        }),
    };
    rsx! {
        div { class: if is_done { "item done" } else { "item" }, "data-href": "{entry.href}", "data-facts": entry_facts(entry),
            if let Some((href, next)) = action {
                form { method: "post", action: "{href}", style: "display:contents",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    if let Some(next) = next {
                        input { r#type: "hidden", name: "next_state", value: next }
                        input { r#type: "hidden", name: "finish", value: "1" }
                        input { r#type: "hidden", name: "return_to", value: "{here}", "data-return-here": "true" }
                    }
                    button { class: "check", r#type: "submit", "aria-label": "Mark done: {entry.title}", title: "Mark done" }
                }
            } else if is_done {
                span { class: "check on", "aria-hidden": "true" }
            } else if kind == "meeting" {
                span { class: "type-dot", style: "background:var(--t-meeting)" }
            } else {
                span { class: "type-dot", style: "background:{type_color(kind)}" }
            }
            span { class: "when", "{when}" }
            div { class: "what", a { href: "{entry.href}", b { "{entry.title}" } }
                if let Some(coverage) = &entry.slot.coverage { span { "{coverage}" } }
                span {
                    span { class: "tag {kind}", "{label}" }
                    if entry.kind == "Deadline" { span { class: "tag grey", if is_hard(entry) { "Hard" } else { "Soft" } } }
                    if let Some(code) = code_of(entry) { span { class: "code", "{code}" } }
                }
            }
            div { class: "end",
                if show_owner {
                    if let Some(owner) = owner_name(entry) {
                        span { class: "avatars", span { class: "avatar sm", title: "{owner}", "{initials(owner)}" } }
                    }
                }
                if kind != "meeting" { if let Some(date) = entry.date { {due_tag(today, date, is_done)} } }
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The home page's filters are independent query values."
)]
fn agenda_card(
    view: &Agenda,
    scoped: &[&Entry],
    quiet: bool,
    everyone: bool,
    range: u64,
    kind: &str,
    carry: &Carry,
) -> Element {
    let today = view.today;
    let end = today + Days::new(if quiet { 7 } else { range });
    let open = |e: &&&Entry| !matches!(e.state.as_str(), "done" | "complete" | "cancelled");
    let typed = |e: &&&Entry| quiet || kind.is_empty() || e.kind == kind;
    // Past its date and still open: a deadline past its cutoff, or a task past its due day (the prototype's
    // `isOverdue`). Without the task arm, a late task would drop off Home entirely.
    let late = |e: &Entry| e.overdue || (e.kind == "Task" && e.date.is_some_and(|d| d < today));
    let overdue: Vec<&Entry> = scoped
        .iter()
        .filter(open)
        .filter(typed)
        .filter(|e| late(e))
        .copied()
        .collect();
    let mut days: Vec<(NaiveDate, Vec<&Entry>)> = Vec::new();
    for entry in scoped
        .iter()
        .filter(open)
        .filter(typed)
        .filter(|e| !late(e))
    {
        let Some(date) = entry.date.filter(|d| *d >= today && *d <= end) else {
            continue;
        };
        match days.iter_mut().find(|(d, _)| *d == date) {
            Some((_, list)) => list.push(entry),
            None => days.push((date, vec![entry])),
        }
    }
    days.sort_by_key(|(d, _)| *d);
    let scope = if everyone { "everyone" } else { "mine" };
    let range_s = range.to_string();
    let chips = [
        ("Deadline", "filing", "Deadlines"),
        ("Court date", "hearing", "Court Dates"),
        ("Task", "task", "Tasks"),
    ];
    let chip_carry = carry.hidden("kind");
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Agenda" }
                span { class: "sub hide-sm", if quiet { "Overdue and the next 7 days" } else { "Deadlines, court dates, meetings and tasks together" } }
                div { class: "right",
                    {seg("", "assignee", &[("mine", "Mine"), ("everyone", "Everyone")], scope, carry)}
                    if !quiet { {seg("hide-sm", "range", &[("7", "7d"), ("14", "14d"), ("30", "30d")], &range_s, carry)} }
                }
            }
            if !quiet {
                form { class: "filters", style: "padding:0 16px;margin-bottom:6px", method: "get", action: "/app/home",
                    for (key, value) in chip_carry { input { r#type: "hidden", name: key, value: "{value}" } }
                    for (value, t, label) in chips {
                        button { class: if kind.is_empty() || kind == value { "chip" } else { "chip off" }, name: "kind", value: if kind == value { "" } else { value },
                            span { class: "sw", style: "background:{type_color(t)}" }
                            "{label}"
                        }
                    }
                }
            }
            if !overdue.is_empty() {
                div { class: "agenda-day",
                    div { class: "day-label overdue", b { "Overdue" } span { "{overdue.len()}" } }
                    for entry in &overdue { {item_row(entry, today, true, everyone, &view.csrf, "/app/home")} }
                }
            }
            if days.is_empty() {
                div { class: "empty", "Nothing scheduled in this range." }
            }
            for (date, list) in &days {
                div { class: "agenda-day",
                    div { class: if *date == today { "day-label today" } else { "day-label" },
                        b { if *date == today { "Today" } else if *date == today + Days::new(1) { "Tomorrow" } else { {date.format("%A").to_string()} } }
                        span { {date.format("%B %-d").to_string()} }
                    }
                    for entry in list { {item_row(entry, today, false, everyone, &view.csrf, "/app/home")} }
                }
            }
        }
    }
}

fn my_matters_card(view: &Agenda, scoped: &[&Entry]) -> Element {
    let today = view.today;
    let next = |code: &str| {
        scoped
            .iter()
            .filter(|e| e.kind == "Deadline" && e.state == "open" && code_of(e) == Some(code))
            .min_by_key(|e| e.date)
            .copied()
    };
    let mut rows: Vec<_> = view
        .matter_rows
        .iter()
        .map(|m| (m, next(&m.code)))
        .collect();
    rows.sort_by_key(|(m, nd)| {
        (
            nd.and_then(|e| e.date).is_none(),
            nd.and_then(|e| e.date),
            m.name.clone(),
        )
    });
    let count = rows.len();
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "My matters" }
                span { class: "sub", {format!("{count} matter{} you work on", if count == 1 { "" } else { "s" })} }
                div { class: "right", a { class: "link", href: crate::app_chrome::APP_PROJECTS_HREF, style: "display:inline-flex;align-items:center;gap:4px",
                        "All matters"
                        span { style: "display:inline-flex;width:13px;height:13px", {ic("arrow")} }
                    } }
            }
            if rows.is_empty() { div { class: "empty", "No matters yet." } }
            for (m, nd) in rows.into_iter().take(8) {
                a { class: "mrow", href: "/app/projects/{m.code}",
                    div { class: "t", b { "{m.name}" } span { span { class: "code", "{m.code}" } } }
                    div { class: "nx",
                        if let Some(e) = nd {
                            div { "{e.title}" }
                            if let Some(date) = e.date { {due_tag(today, date, false)} }
                        } else { span { class: "muted", "No open deadlines" } }
                    }
                    div { class: "stagecol small",
                        {m.stage.clone().unwrap_or_else(|| "—".into())}
                        if let Some((at, of)) = m.stage_step {
                            div { class: "stage-bar", for k in 0..of { i { class: if k <= at { "on" } else { "" } } } }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn proposals_card(view: &Agenda) -> Element {
    let n = view.review.len();
    rsx! {
        if n > 0 {
            div { class: "card", id: "deadline-proposals", style: "margin-bottom:16px;border-color:#bfe3de",
                div { class: "card-head", h2 { "Needs review" }
                    span { class: "sub", {format!("{n} date{} Navigator found in new documents", if n == 1 { "" } else { "s" })} " (Deadline Proposals). Nothing reaches the calendar until a lawyer accepts it." }
                }
                for (code, matter, title, id) in &view.review {
                    div { class: "item prop", style: "cursor:default",
                        span { class: "type-dot", style: "background:var(--t-deadline)" }
                        div { class: "what", b { "{title}" } span { span { class: "code", "{code}" } "{matter}" } }
                        div { class: "end",
                            a { class: "btn sm primary", href: "/app/projects/{code}/deadlines?review=court-dates&proposal={id}", {ic("check")} "Review" }
                        }
                    }
                }
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Each tile reads a separately scoped count."
)]
fn stats(
    view: &Agenda,
    scoped: &[&Entry],
    n: usize,
    assignee_query: &str,
    firm_query: &str,
) -> Element {
    let today = view.today;
    let overdue = scoped.iter().filter(|e| e.overdue).count();
    let week: Vec<_> = scoped
        .iter()
        .filter(|e| {
            e.kind == "Deadline"
                && e.state == "open"
                && e.date
                    .is_some_and(|d| d >= today && d < today + Days::new(7))
        })
        .collect();
    let hard = week.iter().filter(|e| is_hard(e)).count();
    let court = |all: bool| {
        view.entries
            .iter()
            .filter(|e| all || e.mine)
            .filter(|e| {
                item_type(e).0 == "hearing"
                    && !done(e)
                    && e.date
                        .is_some_and(|d| d >= today && d < today + Days::new(14))
            })
            .count()
    };
    let tasks: Vec<_> = scoped
        .iter()
        .filter(|e| e.kind == "Task" && e.state != "done")
        .collect();
    let tasks_due = tasks
        .iter()
        .filter(|e| e.date.is_some_and(|d| d <= today))
        .count();
    let matters = view.matter_rows.len();
    rsx! {
        div { class: if n == 3 { "stats three" } else { "stats" },
            a { class: "card stat", href: "/app/deadlines?status=overdue{assignee_query}{firm_query}",
                span { class: "label", i { style: "background:var(--t-deadline)" } "Overdue" }
                span { class: "v", style: if overdue > 0 { "color:var(--red)" } else { "" }, "{overdue}" }
                span { class: if overdue > 0 { "s bad" } else { "s" }, if overdue > 0 { "Needs attention" } else { "Nothing overdue" } }
            }
            a { class: "card stat", href: "/app/deadlines?status=week{assignee_query}{firm_query}",
                span { class: "label", i { style: "background:var(--t-deadline)" } "Due this week" }
                span { class: "v", "{week.len()}" }
                span { class: "s", "{hard} hard · {week.len() - hard} soft" }
            }
            a { class: "card stat", href: "/app/calendar?{firm_query}",
                span { class: "label", i { style: "background:var(--t-hearing)" } "Court Dates" }
                span { class: "v", "{court(false)}" small { " / {court(true)} firm" } }
                span { class: "s", "Next 14 days" }
            }
            if n > 3 {
                a { class: "card stat", href: "/app/tasks?{firm_query}",
                    span { class: "label", i { style: "background:var(--t-task)" } "My open tasks" }
                    span { class: "v", "{tasks.len()}" }
                    span { class: if tasks_due > 0 { "s bad" } else { "s" }, "{tasks_due} due today or earlier" }
                }
                a { class: "card stat", href: "{crate::app_chrome::APP_PROJECTS_HREF}?{firm_query}",
                    span { class: "label", i { style: "background:var(--accent)" } "My active matters" }
                    span { class: "v", "{matters}" }
                    span { class: "s", "Matters you work on" }
                }
            }
        }
    }
}

/// The prototype's month card (`miniCal`).
fn mini_cal(view: &Agenda, scoped: &[&Entry], carry: &Carry) -> Element {
    let cursor = view.filters.day.unwrap_or(view.today);
    let first = cursor.with_day(1).unwrap_or(cursor);
    let start = first - Days::new(u64::from(first.weekday().num_days_from_sunday()));
    let prev = (first - Days::new(1)).with_day(1).unwrap_or(first);
    let next = (first + Days::new(32)).with_day(1).unwrap_or(first);
    let hidden = carry.hidden("day");
    let mut cells = Vec::new();
    for k in 0..42u64 {
        let d = start + Days::new(k);
        if k == 35 && d.month() != first.month() {
            break;
        }
        let mut types: Vec<&str> = Vec::new();
        for e in scoped
            .iter()
            .filter(|e| e.mine && e.date == Some(d) && !done(e))
        {
            let t = item_type(e).0;
            if !types.contains(&t) {
                types.push(t);
            }
        }
        types.truncate(3);
        cells.push((d, types));
    }
    let title = first.format("%B %Y").to_string();
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "{title}" }
                form { class: "right", method: "get", action: "/app/home",
                    for (key, value) in hidden { input { r#type: "hidden", name: key, value: "{value}" } }
                    button { class: "icon-btn", style: "width:28px;height:28px", name: "day", value: "{prev}", "aria-label": "Previous month", {ic("left")} }
                    button { class: "icon-btn", style: "width:28px;height:28px", name: "day", value: "{next}", "aria-label": "Next month", {ic("right")} }
                }
            }
            div { class: "mini", form { class: "mini-grid", method: "get", action: "/app/calendar",
                input { r#type: "hidden", name: "mode", value: "week" }
                for x in ["S", "M", "T", "W", "T", "F", "S"] { span { class: "dow", "{x}" } }
                for (d, types) in cells {
                    button {
                        class: format!("{} {}", if d.month() == first.month() { "" } else { "out" }, if d == view.today { "today" } else { "" }),
                        name: "day",
                        value: "{d}",
                        "{d.day()}"
                        span { class: "dots", for t in types { i { style: "background:{type_color(t)}" } } }
                    }
                }
            } }
        }
    }
}

fn court_card(view: &Agenda) -> Element {
    let today = view.today;
    let mut court: Vec<&Entry> = view
        .entries
        .iter()
        .filter(|e| {
            item_type(e).0 == "hearing"
                && !done(e)
                && e.date
                    .is_some_and(|d| d >= today && d < today + Days::new(14))
        })
        .collect();
    court.sort_by_key(|e| e.date);
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Court Dates" } span { class: "sub", "Next 14 days · firm" } }
            if court.is_empty() { div { class: "empty", "No court dates." } }
            for e in court.into_iter().take(6) {
                a { class: "item", style: "grid-template-columns:44px minmax(0,1fr) auto", href: "{e.href}", "data-facts": entry_facts(e),
                    div { style: "text-align:center;line-height:1.1",
                        div { class: "label", style: "color:var(--t-hearing)", {e.date.map(|d| d.format("%b").to_string())} }
                        div { style: "font-size:18px;font-weight:650", {e.date.map(|d| d.day().to_string())} }
                    }
                    div { class: "what", b { "{e.title}" } span { if let Some(code) = code_of(e) { span { class: "code", "{code}" } } } }
                    if let Some(owner) = owner_name(e) { span { class: "avatar sm", title: "{owner}", "{initials(owner)}" } } else { span {} }
                }
            }
        }
    }
}

fn connected_card(view: &Agenda) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Connected" } span { class: "sub", "Navigator’s automations, unchanged" } }
            if view.receipts.is_empty() { div { class: "empty", "No integration activity recorded for this scope." } }
            else {
                ul { class: "feed",
                    for (source, recorded) in &view.receipts {
                        li { span { class: "ic", {ic("sync")} }
                            div { "{source}"
                                div { class: "meta", time { datetime: recorded.to_rfc3339(), {recorded.format("Last run %b %-d, %H:%M UTC").to_string()} } }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn greeting(name: &str) -> String {
    // The server renders a neutral greeting; navigator-redesign.js swaps in the viewer's local time of day.
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.is_empty() {
        "Hello".into()
    } else {
        format!("Hello, {first}")
    }
}

/// The home page body: Focused (the default) or Detailed.
pub(super) fn home(view: &Agenda, mode: &str, everyone: bool, range: u64, kind: &str) -> Element {
    let scoped: Vec<&Entry> = view.entries.iter().filter(|e| everyone || e.mine).collect();
    let detailed = mode == "detailed";
    let carry = Carry {
        firm: view.firm.map(|f| f.to_string()),
        mode: if detailed { "detailed" } else { "focused" },
        assignee: if everyone { "everyone" } else { "mine" },
        range: if detailed {
            range.to_string()
        } else {
            String::new()
        },
        kind: if detailed { kind } else { "" },
        day: view.filters.day.map(|d| d.to_string()),
    };
    let assignee_query = if everyone { "" } else { "&assignee=mine" };
    let firm_query = view
        .firm
        .map_or_else(String::new, |id| format!("&firm={id}"));
    let name = view.shell_person.as_ref().map_or("", |p| p.name.as_str());
    let first = name.split_whitespace().next().unwrap_or("");
    rsx! {
        div { class: "page-head",
            div {
                h1 { "data-greet-name": "{first}", "{greeting(name)}" }
                p { time { datetime: "{view.today}", {view.today.format("%A, %B %-d").to_string()} } }
            }
            div { class: "actions",
                {seg("home-mode", "mode", &[("focused", "Focused"), ("detailed", "Detailed")], carry.mode, &carry)}
                button { class: "btn primary", r#type: "button", "data-pop": "new-deadline-menu", "popovertarget": "new-deadline-menu", "aria-haspopup": "menu", {ic("plus")} "New deadline" }
                div { id: "new-deadline-menu", class: "pop-source", "popover": "manual",
                    for m in &view.matter_rows { a { class: "mi", href: "/app/projects/{m.code}/deadlines", "{m.name}" } }
                }
            }
        }
        {proposals_card(view)}
        {stats(view, &scoped, if detailed { 5 } else { 3 }, assignee_query, &firm_query)}
        div { class: "hub",
            if detailed {
                div { class: "stack",
                    {agenda_card(view, &scoped, false, everyone, range, kind, &carry)}
                    {my_matters_card(view, &scoped)}
                }
                div { class: "stack",
                    {mini_cal(view, &scoped, &carry)}
                    {court_card(view)}
                    {connected_card(view)}
                }
            } else {
                div { class: "stack", {agenda_card(view, &scoped, true, everyone, range, kind, &carry)} }
                div { class: "stack", {my_matters_card(view, &scoped)} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Slot;
    use super::*;

    fn entry(kind: &str, category: Option<&str>, href: &str) -> Entry {
        Entry {
            slot: Slot::default(),
            mine: true,
            overdue: false,
            date: None,
            kind: kind.into(),
            tone: String::new(),
            deadline: None,
            category: category.map(Into::into),
            title: "t".into(),
            project: "p".into(),
            href: href.into(),
            state: "open".into(),
            done_href: None,
            time: None,
            when: None,
            owner: None,
        }
    }

    #[test]
    fn a_deadline_takes_the_kind_the_store_gave_it() {
        let mut ordered = entry("Deadline", Some("court"), "/app/projects/a");
        ordered.tone = "court".into();
        assert_eq!(item_type(&ordered).0, "court");
        assert_eq!(
            item_type(&entry("Deadline", Some("court"), "/app/projects/a")).0,
            "filing"
        );
        assert_eq!(
            item_type(&entry("Deadline", Some("deposition"), "/app/projects/a")).0,
            "discovery"
        );
        assert_eq!(
            item_type(&entry("Deadline", Some("call"), "/app/projects/a")).0,
            "meeting"
        );
    }

    /// The portal's kinds are the store's, so a color on the calendar is the color on Google.
    #[cfg(feature = "server")]
    #[test]
    fn the_portal_kinds_are_the_google_kinds() {
        let store: Vec<_> = store::deadline_calendar::ItemKind::ALL
            .iter()
            .map(|kind| (kind.slug(), kind.label()))
            .collect();
        assert_eq!(store, KINDS.to_vec());
    }

    #[test]
    fn court_dates_and_hearing_deadlines_share_the_court_colour() {
        assert_eq!(
            item_type(&entry("Court date", None, "/app/projects/a")).0,
            "hearing"
        );
        assert_eq!(
            item_type(&entry("Deadline", Some("hearing"), "/app/projects/a")).0,
            "hearing"
        );
        assert_eq!(item_type(&entry("Task", None, "/app/projects/a")).0, "task");
        assert_eq!(
            item_type(&entry("Project Calendar", None, "/app/projects/a")).0,
            "meeting"
        );
    }

    #[test]
    fn the_matter_code_comes_from_the_entry_link() {
        assert_eq!(
            code_of(&entry("Task", None, "/app/projects/iep-x/tasks")),
            Some("iep-x")
        );
        assert_eq!(
            code_of(&entry("Task", None, "/app/projects/iep-x")),
            Some("iep-x")
        );
        assert_eq!(code_of(&entry("Task", None, "/elsewhere")), None);
    }

    #[test]
    fn filter_forms_carry_every_value_but_their_own() {
        let carry = Carry {
            firm: Some("f".into()),
            mode: "detailed",
            assignee: "mine",
            range: "14".into(),
            kind: "",
            day: None,
        };
        let keys: Vec<_> = carry
            .hidden("assignee")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["firm", "mode", "range"]);
    }

    #[test]
    fn a_task_past_its_due_day_shows_under_overdue() {
        let mut task = entry("Task", None, "/app/projects/a/tasks");
        task.date = NaiveDate::from_ymd_opt(2026, 12, 1);
        task.title = "Send the hearing checklist".into();
        let mut view = crate::workspace_agenda::tests::sample_agenda();
        view.today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        view.entries = vec![task];
        let scoped: Vec<&Entry> = view.entries.iter().collect();
        let carry = Carry {
            firm: None,
            mode: "focused",
            assignee: "mine",
            range: String::new(),
            kind: "",
            day: None,
        };
        let html =
            dioxus_ssr::render_element(agenda_card(&view, &scoped, true, false, 7, "", &carry));
        assert!(
            html.contains("Overdue") && html.contains("Send the hearing checklist"),
            "{html}"
        );
    }

    #[test]
    fn two_dates_on_one_day_share_its_heading_and_show_their_times() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut timed = entry("Deadline", Some("court"), "/app/projects/a");
        timed.date = today.checked_add_days(Days::new(1));
        timed.time = Some("09:30".into());
        timed.title = "File the synthetic brief".into();
        let mut all_day = entry("Deadline", Some("court"), "/app/projects/a");
        all_day.date = timed.date;
        all_day.title = "Serve the synthetic notice".into();
        let mut view = crate::workspace_agenda::tests::sample_agenda();
        view.today = today;
        view.entries = vec![timed, all_day];
        let scoped: Vec<&Entry> = view.entries.iter().collect();
        let carry = Carry {
            firm: None,
            mode: "focused",
            assignee: "mine",
            range: String::new(),
            kind: "",
            day: Some("2026-12-03".into()),
        };
        assert!(carry.hidden("mode").contains(&("day", "2026-12-03".into())));
        let html =
            dioxus_ssr::render_element(agenda_card(&view, &scoped, true, false, 7, "", &carry));
        assert!(
            html.contains("File the synthetic brief")
                && html.contains("Serve the synthetic notice"),
            "{html}"
        );
        assert!(
            html.contains("9:30 AM") && html.contains("All day"),
            "{html}"
        );
    }
}
