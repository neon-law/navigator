//! The firm-wide Deadlines page in the prototype's layout (`deadlinesView`, `deadlineTable` in
//! `guieb-shook/navigator/v1/app.js`): the four tabs with counts, search and the owner, category and matter filters,
//! and every deadline grouped Overdue, This week, Next week and Later.
//!
//! Navigator's own controls carry over beside the prototype's: the Due by date, Deadline Proposals awaiting review,
//! the source document of each deadline, and paging for a long list. Checking a row off completes it in place
//! (`navigator-redesign.js`), with the same Undo as everywhere else.

use std::collections::BTreeSet;

use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;

use super::home::{code_of, done, due_tag, is_hard, owner_name};
use super::{Agenda, Entry};
use crate::redesign::{ic, initials};

/// Rows on one page; a longer list pages, as Navigator's list did.
const PAGE: usize = 25;

/// The four tabs (`dlTab`), their query value and label.
const TABS: [(&str, &str); 4] = [
    ("overdue", "Overdue"),
    ("week", "Next 7 days"),
    ("open", "All open"),
    ("complete", "Completed"),
];

/// The filters this page reads, from the query string.
struct Query {
    status: String,
    term: String,
    owner: String,
    category: String,
    matter: String,
    due_by: Option<NaiveDate>,
    firm: Option<uuid::Uuid>,
}

impl Query {
    fn from(view: &Agenda) -> Self {
        let status = view.filters.status.as_deref().unwrap_or("open");
        Self {
            status: if TABS.iter().any(|(k, _)| *k == status) {
                status
            } else {
                "open"
            }
            .into(),
            term: view
                .filters
                .term
                .clone()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            // Home's "assigned to me" links arrive as `assignee=mine`: the signed-in person's own deadlines.
            owner: view
                .filters
                .owner
                .clone()
                .filter(|o| !o.is_empty())
                .or_else(|| {
                    (view.filters.assignee.as_deref() == Some("mine"))
                        .then(|| view.shell_person.as_ref().map(|p| p.name.clone()))
                        .flatten()
                })
                .unwrap_or_default(),
            category: view.filters.category.clone().unwrap_or_default(),
            matter: view.filters.matter.clone().unwrap_or_default(),
            due_by: view.filters.due_by,
            firm: view.firm,
        }
    }

    /// This page's filters with `status` changed and every other filter kept, as query pairs.
    fn pairs(&self, status: &str) -> Vec<(String, String)> {
        let mut pairs = vec![("status".to_string(), status.to_string())];
        for (key, value) in [
            ("term", self.term.as_str()),
            ("owner", self.owner.as_str()),
            ("category", self.category.as_str()),
            ("matter", self.matter.as_str()),
        ] {
            if !value.is_empty() {
                pairs.push((key.to_string(), value.to_string()));
            }
        }
        if let Some(date) = self.due_by {
            pairs.push(("due_by".to_string(), date.to_string()));
        }
        if let Some(firm) = self.firm {
            pairs.push(("firm".to_string(), firm.to_string()));
        }
        pairs
    }

    /// This page's address, on its first page, with `status` changed and every other filter kept.
    fn href(&self, status: &str) -> String {
        let query: Vec<String> = self
            .pairs(status)
            .into_iter()
            .map(|(key, value)| format!("{key}={}", super::calendar::enc(&value)))
            .collect();
        format!("/app/deadlines?{}", query.join("&"))
    }
}

/// Whether `e` belongs under the tab `status`, before the other filters.
fn in_tab(e: &Entry, status: &str, today: NaiveDate) -> bool {
    match status {
        "overdue" => e.overdue,
        "week" => {
            e.state == "open"
                && e.date
                    .is_some_and(|d| d >= today && d < today + Days::new(7))
        }
        "complete" => e.state == "complete",
        _ => e.state == "open",
    }
}

/// The tabs a row counts toward, so a check-off can lower each tab's number in place.
fn tabs_of(e: &Entry, today: NaiveDate) -> String {
    TABS.iter()
        .filter(|(k, _)| *k != "complete" && in_tab(e, k, today))
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The prototype's group for a row: by weeks that start on Sunday.
fn group(e: &Entry, today: NaiveDate, completed: bool) -> &'static str {
    if completed {
        return "Completed";
    }
    let n = e.date.map_or(0, |d| (d - today).num_days());
    let left = 6 - i64::from(today.weekday().num_days_from_sunday());
    match n {
        n if n < 0 || e.overdue => "Overdue",
        n if n <= left => "This week",
        n if n <= left + 7 => "Next week",
        _ => "Later",
    }
}

/// The deadlines under the chosen tab that pass every filter, unsorted.
fn matching<'a>(all: &[&'a Entry], q: &Query, today: NaiveDate) -> Vec<&'a Entry> {
    let term = q.term.to_lowercase();
    all.iter()
        .copied()
        .filter(|e| in_tab(e, &q.status, today))
        .filter(|e| q.owner.is_empty() || owner_name(e) == Some(q.owner.as_str()))
        .filter(|e| q.category.is_empty() || e.category.as_deref() == Some(q.category.as_str()))
        .filter(|e| q.matter.is_empty() || code_of(e) == Some(q.matter.as_str()))
        .filter(|e| {
            q.due_by
                .is_none_or(|cutoff| e.date.is_some_and(|d| d <= cutoff))
        })
        .filter(|e| {
            term.is_empty()
                || format!(
                    "{} {} {} {}",
                    e.title,
                    e.project,
                    code_of(e).unwrap_or_default(),
                    e.deadline.as_ref().map_or("", |d| d.authority.as_str())
                )
                .to_lowercase()
                .contains(&term)
        })
        .collect()
}

/// The tabs with their counts, then search and the owner, category, matter and Due by filters.
fn filter_bar(
    view: &Agenda,
    q: &Query,
    counts: &[usize],
    owners: &BTreeSet<&str>,
    categories: &BTreeSet<&str>,
) -> Element {
    rsx! {
        form { class: "filters", method: "get", action: "/app/deadlines", id: "deadline-filters",
            input { r#type: "hidden", name: "status", value: "{q.status}" }
            if let Some(firm) = q.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
            div { class: "seg",
                for ((k, label), n) in TABS.iter().zip(counts.iter()) {
                    a { class: if q.status == *k { "on" } else { "" }, href: "{q.href(k)}",
                        "{label}\u{a0}" span { class: "muted", "data-dl-count": "{k}", "{n}" }
                    }
                }
            }
            span { class: "grow" }
            input { class: "field search-in", style: "width:150px", name: "term", placeholder: "Search deadlines", "aria-label": "Search deadlines", value: "{q.term}" }
            select { class: "field", name: "owner", "data-matter-switch": "true", "aria-label": "Owner",
                option { value: "", "Everyone" }
                for name in owners { option { value: "{name}", selected: q.owner == *name, "{name}" } }
            }
            select { class: "field", name: "category", "data-matter-switch": "true", "aria-label": "Category",
                option { value: "", "All categories" }
                for c in categories { option { value: "{c}", selected: q.category == *c, {crate::project_deadlines::category_label(c)} } }
            }
            select { class: "field hide-sm", style: "max-width:140px", name: "matter", "data-matter-switch": "true", "aria-label": "Matter",
                option { value: "", "All matters" }
                for (code, _) in &view.matters { option { value: "{code}", selected: q.matter == *code, "{code}" } }
            }
            input { class: "field hide-sm", style: "width:136px", r#type: "date", name: "due_by", "aria-label": "Due by", title: "Due by", "data-matter-switch": "true",
                value: q.due_by.map(|d| d.to_string()) }
            noscript { button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Apply" } }
        }
    }
}

pub(super) fn deadlines(view: &Agenda) -> Element {
    let q = Query::from(view);
    let today = view.today;
    let all: Vec<&Entry> = view
        .entries
        .iter()
        .filter(|e| e.kind == "Deadline" && e.state != "cancelled")
        .collect();
    let counts: Vec<usize> = TABS
        .iter()
        .map(|(k, _)| all.iter().filter(|e| in_tab(e, k, today)).count())
        .collect();
    let mut owners: BTreeSet<&str> = all.iter().filter_map(|e| owner_name(e)).collect();
    // The person the page is filtered to is always offered, even before they own a deadline; otherwise the select
    // would read Everyone while the list shows only theirs.
    if !q.owner.is_empty() {
        owners.insert(q.owner.as_str());
    }
    let categories: BTreeSet<&str> = all
        .iter()
        .filter_map(|e| e.category.as_deref())
        .filter(|c| !c.is_empty())
        .collect();
    let mut rows = matching(&all, &q, today);
    let completed = q.status == "complete";
    rows.sort_by(|a, b| {
        let key = |e: &Entry| (e.date, e.time.clone());
        if completed {
            key(b).cmp(&key(a))
        } else {
            key(a).cmp(&key(b))
        }
    });
    let (offset, page, pages) = crate::components::pagination::position(
        view.filters.offset.unwrap_or(0),
        u64::try_from(PAGE).unwrap_or(u64::MAX),
        u64::try_from(rows.len()).unwrap_or(u64::MAX),
    );
    let start = usize::try_from(offset).unwrap_or(0);
    let shown = &rows[start..(start + PAGE).min(rows.len())];
    let mut groups: Vec<(&'static str, Vec<&Entry>)> = Vec::new();
    for e in shown {
        let g = group(e, today, completed);
        match groups.last_mut() {
            Some((name, rows)) if *name == g => rows.push(e),
            _ => groups.push((g, vec![*e])),
        }
    }
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Deadlines" }
                p { "Every deadline and court date across the firm. Changes sync to Google Calendar and to each matter’s Slack reminders." }
            }
        }
        {super::home::proposals_card(view)}
        {filter_bar(view, &q, &counts, &owners, &categories)}
        if !q.matter.is_empty() {
            div { class: "callout accent", style: "margin-bottom:12px;display:flex;align-items:center;gap:10px",
                "Showing {q.matter} only."
                a { class: "btn sm", style: "margin-left:auto", href: "/app/projects/{q.matter}/matter-timeline", {ic("layers")} "Case timeline" }
                a { class: "btn sm primary", href: "/app/projects/{q.matter}/deadlines", {ic("flag")} "Open this matter’s deadlines" }
            }
        }
        div { class: "card table-wrap",
            if shown.is_empty() {
                div { class: "empty", "No deadlines match." }
            } else {
                table { class: "table",
                    thead { tr {
                        th { style: "width:36px" }
                        th { "Due" } th { "Deadline" } th { "Matter" }
                        th { class: "hide-sm", "Category" } th { class: "hide-sm", "Authority" }
                        th { "Owner" } th { class: "hide-sm", "Reminders" }
                    } }
                    tbody {
                        for (g, list) in &groups {
                            tr { class: "grp", td { colspan: "8", "{g} " span { class: "muted", "{list.len()}" } } }
                            for e in list { {row(e, today, &view.csrf)} }
                        }
                    }
                }
            }
        }
        if !rows.is_empty() {
            crate::components::Pagination {
                current: u32::try_from(page).unwrap_or(u32::MAX),
                total: u32::try_from(pages).unwrap_or(u32::MAX),
                page_size: u32::try_from(PAGE).unwrap_or(u32::MAX),
                base_path: "/app/deadlines".to_string(),
                extra_query: q.pairs(&q.status),
            }
        }
    }
}

/// An effort estimate as the firm says it: whole hours as "3 h est.", anything else in minutes.
fn effort(minutes: i32) -> String {
    if minutes % 60 == 0 {
        format!("{} h est.", minutes / 60)
    } else {
        format!("{minutes} min est.")
    }
}

/// One deadline row (`deadlineTable`). The check completes it in place; the rest of the row opens the matter's
/// Deadlines tab.
fn row(e: &Entry, today: NaiveDate, csrf: &str) -> Element {
    let is_done = done(e);
    let d = e.deadline.as_ref();
    let action = d
        .and_then(|d| d.complete_href.as_deref())
        .filter(|_| !is_done);
    let client = d.and_then(|d| d.client_lead_days).is_some();
    rsx! {
        tr { class: if is_done { "is-done" } else { "" }, "data-href": "{e.href}", "data-tabs": "{tabs_of(e, today)}",
            td {
                if let Some(href) = action {
                    form { method: "post", action: "{href}", style: "display:contents",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        button { class: "check", r#type: "submit", "aria-label": "Mark complete: {e.title}", title: "Mark complete" }
                    }
                } else if is_done {
                    span { class: "check on", "aria-hidden": "true" }
                }
            }
            td { style: "white-space:nowrap", title: d.map(|d| format!("Due {}", d.cutoff)),
                if let Some(date) = e.date {
                    b { style: "font-weight:600", {date.format("%b %-d").to_string()} }
                    if let Some(t) = e.when.clone().or_else(|| e.time.as_deref().map(crate::matter_redesign::time_label)) { " " span { class: "muted", "{t}" } }
                    div { {due_tag(today, date, is_done)} }
                }
            }
            td { class: "m-name",
                b { "{e.title}" }
                span {
                    if is_hard(e) { "Hard" } else { "Soft" }
                    if client { " · client sees it" }
                    if d.is_some_and(|d| d.awaiting_review) { " · Awaiting lawyer review" }
                }
            }
            td { if let Some(code) = code_of(e) { span { class: "code", title: "{e.project}", "{code}" } } }
            td { class: "hide-sm",
                {
                    let (kind, label) = crate::matter_redesign::deadline_tag(
                        e.category.as_deref().map_or("", crate::project_deadlines::category_label),
                    );
                    rsx! { span { class: "tag {kind}", "{label}" } }
                }
            }
            td { class: "hide-sm small",
                if let Some(d) = d {
                    // An untitled deadline already shows its authority as its name; don't say it twice.
                    if !d.authority.trim().starts_with(e.title.trim_end_matches('…')) { "{d.authority}" }
                    div { class: "muted", "{d.authority_kind}"
                        if let Some(src) = &d.source_href { " · " a { href: "{src}", "Source" } }
                    }
                }
            }
            td {
                if let Some(owner) = owner_name(e) {
                    span { class: "avatars", span { class: "avatar sm", title: "{owner}", "{initials(owner)}" } }
                } else {
                    span { class: "small muted", "—" }
                }
            }
            td { class: "hide-sm small muted",
                if let Some(days) = d.and_then(|d| d.internal_lead_days) { "{days} d" }
                if let Some(minutes) = d.map(|d| d.effort_minutes).filter(|m| *m > 0) {
                    div { title: "Estimated effort", style: "white-space:nowrap", {effort(minutes)} }
                }
            }
        }
    }
}
