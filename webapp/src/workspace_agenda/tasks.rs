//! The firm-wide Tasks page in the prototype's layout (`tasksView`, `taskList` and `quickTask` in
//! `guieb-shook/navigator/v1/app.js`): every task across the viewer's matters, grouped Overdue, Today, This week,
//! Later and No due date, with Completed folded away below, a quick-add row and a Mine / Everyone switch.
//!
//! Checking a task off completes it in place (`navigator-redesign.js`), with the same Undo as everywhere else. The
//! quick-add posts to the chosen matter's own task form, which checks the viewer's access to that matter and comes
//! back here.

use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;

use super::home::{code_of, due_tag};
use super::{Agenda, Entry};
use crate::redesign::{ic, initials};

/// The groups of open tasks (`g(...)` in `tasksView`), in order.
const GROUPS: [&str; 5] = ["Overdue", "Today", "This week", "Later", "No due date"];

/// Which group an open task falls in. The week ends on Saturday, as the prototype's does.
pub(super) fn group(date: Option<NaiveDate>, today: NaiveDate) -> &'static str {
    let end_of_week = today + Days::new(u64::from(6 - today.weekday().num_days_from_sunday()));
    match date {
        None => "No due date",
        Some(d) if d < today => "Overdue",
        Some(d) if d == today => "Today",
        Some(d) if d <= end_of_week => "This week",
        Some(_) => "Later",
    }
}

/// The Mine / Everyone switch reads `assignee`; the page shows the viewer's own tasks unless asked for everyone's.
fn everyone(view: &Agenda) -> bool {
    view.filters.assignee.as_deref() == Some("everyone")
}

fn href(view: &Agenda, everyone: bool) -> String {
    let scope = if everyone { "everyone" } else { "mine" };
    match view.firm {
        Some(firm) => format!("/app/tasks?assignee={scope}&firm={firm}"),
        None => format!("/app/tasks?assignee={scope}"),
    }
}

pub(super) fn tasks(view: &Agenda) -> Element {
    let today = view.today;
    let all = everyone(view);
    let mut list: Vec<&Entry> = view
        .entries
        .iter()
        .filter(|e| e.kind == "Task" && (all || e.mine))
        .collect();
    list.sort_by(|a, b| {
        (a.date.is_none(), a.date, &a.title).cmp(&(b.date.is_none(), b.date, &b.title))
    });
    let (done, open): (Vec<&Entry>, Vec<&Entry>) =
        list.into_iter().partition(|e| e.state == "done");
    let here = href(view, all);
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Tasks" }
                p { "{open.len()} open · tasks with a due date also show on the calendar" }
            }
            div { class: "actions",
                div { class: "seg",
                    a { class: if all { "" } else { "on" }, href: "{href(view, false)}", "Mine" }
                    a { class: if all { "on" } else { "" }, href: "{href(view, true)}", "Everyone" }
                }
            }
        }
        if let Some(error) = &view.filters.error {
            div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" }
        }
        div { class: "card",
            {quick_add(view, &here)}
            for name in GROUPS {
                {day_group(name, &open.iter().copied().filter(|e| group(e.date, today) == name).collect::<Vec<_>>(), today, &view.csrf, &here)}
            }
            if open.is_empty() { div { class: "empty", "All done." } }
            details {
                summary { class: "day-label", style: "cursor:pointer", b { "Completed" } span { "{done.len()}" } }
                {task_list(&done, today, &view.csrf, &here)}
            }
        }
    }
}

fn day_group(name: &str, rows: &[&Entry], today: NaiveDate, csrf: &str, here: &str) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    let class = match name {
        "Overdue" => "day-label overdue",
        "Today" => "day-label today",
        _ => "day-label",
    };
    rsx! {
        div { class: "agenda-day",
            div { class, b { "{name}" } span { "{rows.len()}" } }
            {task_list(rows, today, csrf, here)}
        }
    }
}

/// The prototype's `taskList`: a check, the title with its matter and date, and the assignee with a due tag.
fn task_list(rows: &[&Entry], today: NaiveDate, csrf: &str, here: &str) -> Element {
    if rows.is_empty() {
        return rsx! { div { class: "empty", "No tasks." } };
    }
    rsx! {
        for entry in rows.iter() {
            {task_row(entry, today, csrf, here)}
        }
    }
}

fn task_row(entry: &Entry, today: NaiveDate, csrf: &str, here: &str) -> Element {
    let is_done = entry.state == "done";
    rsx! {
        div { class: if is_done { "item done" } else { "item" }, style: "grid-template-columns:22px minmax(0,1fr) auto", "data-href": "{entry.href}",
            if is_done {
                span { class: "check on", "aria-hidden": "true" }
            } else if let Some(action) = &entry.done_href {
                {check_off(action, csrf, here, &entry.title)}
            }
            div { class: "what",
                a { href: "{entry.href}", b { "{entry.title}" } }
                span {
                    if entry.state == "in_progress" { span { class: "tag amber", "In progress" } }
                    if let Some(code) = code_of(entry) { span { class: "code", "{code}" } }
                    match entry.date {
                        Some(date) => rsx! { "{date.format(\"%b %-d\")}" },
                        None => rsx! { "No due date" },
                    }
                }
            }
            div { class: "end",
                if let Some(owner) = &entry.owner {
                    span { class: "avatars", span { class: "avatar sm", title: "{owner}", "{initials(owner)}" } }
                }
                if !is_done { if let Some(date) = entry.date { {due_tag(today, date, false)} } }
            }
        }
    }
}

/// The check that finishes a task where it is shown (Tasks, a matter's Tasks tab): it posts the task's transition
/// door, which records each step to done, and `navigator-redesign.js` completes it in place with Undo.
pub(crate) fn check_off(action: &str, csrf: &str, here: &str, title: &str) -> Element {
    rsx! {
        form { method: "post", action: "{action}", style: "display:contents",
            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
            input { r#type: "hidden", name: "next_state", value: "done" }
            input { r#type: "hidden", name: "finish", value: "1" }
            input { r#type: "hidden", name: "return_to", value: "{here}", "data-return-here": "true" }
            button { class: "check", r#type: "submit", "aria-label": "Mark done: {title}", title: "Mark done" }
        }
    }
}

/// The prototype's `quickTask`: a title, the matter, who holds it and a due date (tomorrow unless changed). The form
/// names its matter, so it posts to that matter's own task form, which checks access and returns to this page.
fn quick_add(view: &Agenda, here: &str) -> Element {
    let Some((first, _)) = view.matters.first() else {
        return rsx! {};
    };
    let chosen = view.filters.task_project.as_ref().unwrap_or(first);
    let tomorrow = view.today + Days::new(1);
    rsx! {
        form { class: "filters", method: "post", action: "/app/projects/{chosen}/tasks", "aria-label": "Add a task",
            style: "padding:12px 16px;margin:0;border-bottom:1px solid var(--rule)",
            input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
            input { r#type: "hidden", name: "return_to", value: "{here}" }
            input { class: "field", name: "title", placeholder: "Add a task and press Enter", "aria-label": "Task title",
                style: "flex:1;min-width:200px", required: true }
            select { class: "field", name: "matter", "aria-label": "Matter", style: "width:auto",
                for (code, name) in &view.matters {
                    option { value: "{code}", title: "{name}", selected: code == chosen, "{code}" }
                }
            }
            select { class: "field", name: "assignee_id", "aria-label": "Assignee", style: "width:auto",
                if let Some(me) = view.person { option { value: "{me}", selected: true, "Me" } }
                option { value: "", "Unassigned" }
            }
            input { class: "field", r#type: "date", name: "due_on", "aria-label": "Due date", value: "{tomorrow}", style: "width:auto" }
            button { class: "btn primary", {ic("plus")} "Add" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::group;
    use chrono::NaiveDate;

    #[test]
    fn open_tasks_group_by_the_prototypes_week() {
        // Thursday 2026-12-03; the week ends Saturday 2026-12-05.
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d);
        assert_eq!(group(day(2), today), "Overdue");
        assert_eq!(group(day(3), today), "Today");
        assert_eq!(group(day(5), today), "This week");
        assert_eq!(group(day(6), today), "Later");
        assert_eq!(group(None, today), "No due date");
    }
}
