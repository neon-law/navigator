//! The deadline and task drawer (Waleed, 2026-12-05): clicking a deadline or a task on Home, Calendar, Deadlines,
//! Tasks or a matter's tabs opens the whole item over the page it was clicked on. The drawer shows the full title and
//! description, the date (all day or at a time), the matter, the source document, the owner and effort, check-off
//! and reopen, an edit form (saved straight to Google Calendar through the deadline mirror), delete, a link to the
//! matter's Google Calendar on that day, and the item's history.
//!
//! The portal serves the drawer as an HTML fragment at `GET /app/items/{deadline|task}/{id}`; the shell script opens
//! it with its own `?item=` address, so Back closes it and a link can open it.
use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// The fragment's address for one item.
#[must_use]
pub fn href(kind: &str, id: &str) -> String {
    format!("/app/items/{kind}/{id}")
}

/// The `?item=` value a row carries, so the shell script can open its drawer.
#[must_use]
pub fn item_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// The `data-facts` a row carries when its item has no page of its own (a docket court date, a Google Calendar
/// meeting, an invoice, an expense): the shell script shows them in the drawer, with a link to the row's own address.
#[must_use]
pub fn facts(tag: &str, title: &str, rows: &[(&str, &str)], open: &str) -> String {
    let rows: Vec<_> = rows.iter().filter(|(_, value)| !value.is_empty()).collect();
    serde_json::json!({ "tag": tag, "title": title, "rows": rows, "open": open }).to_string()
}

/// One item as the drawer shows it.
#[allow(clippy::struct_excessive_bools)] // Independent facts about one item: all day, done, deleted, own reminders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDrawerView {
    /// `deadline` or `task`.
    pub kind: String,
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// One of the six colored kinds (`filing`, `court`, `hearing`, `discovery`, `meeting`, `task`).
    pub tone: String,
    /// The tag beside the title: "Filing", "Hearing", "Task".
    pub kind_label: String,
    pub date: Option<NaiveDate>,
    /// No time of day: the item takes the whole day, on the calendar and on Google.
    pub all_day: bool,
    /// `HH:MM`, when the item has a time.
    pub time: Option<String>,
    /// The zone the edit form's time is in and saves in (`ET`); empty when unknown.
    #[serde(default)]
    pub time_zone: String,
    /// The date as read: "Tuesday, December 8, 2026 · 9:30 AM".
    pub when: String,
    pub matter_code: String,
    pub matter_name: String,
    pub owner: Option<String>,
    /// The owner's id, and everyone the edit form offers as owner: the firm's people on the matter.
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub team: Vec<(String, String)>,
    /// What a deadline rests on, as stored; empty for a task.
    #[serde(default)]
    pub authority_kind: String,
    #[serde(default)]
    pub authority_text: String,
    pub effort: Option<String>,
    pub authority: Option<String>,
    pub source_href: Option<String>,
    /// A timed court date's own page, with its preparation, coverage and outcome.
    #[serde(default)]
    pub court_page: Option<String>,
    /// Where an appearance is held: a courtroom, an address or a remote link.
    #[serde(default)]
    pub location: Option<String>,
    /// How long an appearance holds the calendar, in minutes; empty when it is not recorded.
    #[serde(default)]
    pub duration: String,
    /// The category the edit form offers to change; empty for a task, a trial day or a deposition, whose kinds carry
    /// details of their own.
    #[serde(default)]
    pub category: String,
    pub done: bool,
    pub deleted: bool,
    /// Where the check-off posts, and the hidden fields it carries.
    pub complete: Option<Action>,
    /// Where reopening posts.
    pub reopen: Option<Action>,
    pub google_href: Option<String>,
    /// What happened, oldest first: when, and what changed.
    pub history: Vec<(String, String)>,
    pub csrf: String,
    /// The reminders the item carries now, as read: "1 week, 4 days and 1 day before" (Waleed, 2026-12-05). They
    /// are written to its Google Calendar event, and a change a lawyer makes there comes back here.
    #[serde(default)]
    pub reminders_text: String,
    /// What the edit form offers: each reminder's minutes, its label and whether the item carries it.
    #[serde(default)]
    pub reminder_choices: Vec<(i64, String, bool)>,
    /// A deadline's kind's default reminders, as read; `None` for a task, which has none until one is chosen.
    #[serde(default)]
    pub default_reminders_text: Option<String>,
    /// The deadline carries reminders of its own rather than its kind's default.
    #[serde(default)]
    pub own_reminders: bool,
    /// A hearing or other appearance: it always has a time, so the drawer offers no all-day choice.
    #[serde(default)]
    pub needs_time: bool,
    /// A deadline's effort in hours as the edit form shows it ("4", "0.5"); `None` for a task, which has none.
    #[serde(default)]
    pub effort_hours: Option<String>,
}

/// A form the drawer posts: its address and its hidden fields.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub href: String,
    pub fields: Vec<(String, String)>,
}

impl ItemDrawerView {
    fn noun(&self) -> &'static str {
        if self.kind == "task" {
            "task"
        } else {
            "deadline"
        }
    }
}

/// The drawer: the item over the page, with its actions.
pub fn body(view: &ItemDrawerView) -> Element {
    let noun = view.noun();
    let delete = format!("{}/delete", href(&view.kind, &view.id));
    let matter = format!("/app/projects/{}", view.matter_code);
    let status = if view.deleted {
        "Deleted"
    } else if view.done {
        "Done"
    } else {
        "Open"
    };
    rsx! {
        aside { id: "item-drawer", class: "item-drawer", role: "dialog", "aria-modal": "true", "aria-labelledby": "item-drawer-title",
            "data-item": "{item_key(&view.kind, &view.id)}",
            header { class: "item-drawer__head",
                span { class: "tag {view.tone}", "{view.kind_label}" }
                span { class: "tag grey", "{status}" }
                button { class: "nav-btn x", r#type: "button", "data-drawer-close": "true", "aria-label": "Close", "×" }
            }
            div { class: "item-drawer__body",
                h2 { id: "item-drawer-title", "{view.title}" }
                dl { class: "facts",
                    dt { "When" } dd { "{view.when}" }
                    if let Some(place) = &view.location {
                        dt { "Where" }
                        dd {
                            if place.starts_with("https://") { a { class: "link", href: "{place}", target: "_blank", rel: "noopener noreferrer", "{place}" } }
                            else { "{place}" }
                        }
                    }
                    dt { "Matter" } dd { a { class: "link", href: "{matter}", "{view.matter_name}" } " " span { class: "code", "{view.matter_code}" } }
                    if let Some(owner) = &view.owner { dt { if view.kind == "task" { "Assignee" } else { "Owner" } } dd { "{owner}" } }
                    if let Some(effort) = &view.effort { dt { "Effort" } dd { "{effort}" } }
                    if let Some(authority) = &view.authority { dt { "Authority" } dd { "{authority}" } }
                    if let Some(source) = &view.source_href { dt { "Source" } dd { a { class: "link", href: "{source}", "Source document" } } }
                    if !view.done && !view.deleted {
                        dt { "Reminders" }
                        dd {
                            "{view.reminders_text}"
                            if view.default_reminders_text.is_some() && !view.own_reminders { span { class: "muted", " · default" } }
                        }
                    }
                }
                if let Some(text) = view.description.as_deref().filter(|t| !t.trim().is_empty()) {
                    p { class: "item-drawer__description", "{text}" }
                }
                if !view.deleted {
                    div { class: "item-drawer__actions",
                        if let Some(action) = if view.done { view.reopen.as_ref() } else { view.complete.as_ref() } {
                            form { method: "post", action: "{action.href}", "data-drawer-action": "true",
                                input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                                for (name, value) in action.fields.iter() { input { r#type: "hidden", name: "{name}", value: "{value}" } }
                                button { class: "nav-btn nav-btn--primary", r#type: "submit", if view.done { "Reopen" } else { "Mark done" } }
                            }
                        }
                        a { class: "nav-btn", href: "{matter}", "Open matter" }
                        if let Some(google) = &view.google_href {
                            a { class: "nav-btn", href: "{google}", target: "_blank", rel: "noopener", "Open in Google Calendar" }
                        }
                    }
                    {edit_section(view)}
                }
                if let Some(page) = &view.court_page {
                    section { class: "item-drawer__court",
                        h3 { "Court date page" }
                        p { class: "muted small", "Preparation, objectives, coverage and the outcome report." }
                        a { class: "nav-btn", href: "{page}", "data-full-page": "true", "Open court date page" }
                    }
                }
                if !view.history.is_empty() {
                    section { class: "item-drawer__history",
                        h3 { "History" }
                        ul {
                            for (when, what) in view.history.iter() {
                                li { span { class: "muted", "{when}" } " · {what}" }
                            }
                        }
                    }
                }
            }
            if !view.deleted {
                footer { class: "item-drawer__foot",
                    form { method: "post", action: "{delete}", "data-drawer-action": "true", "data-drawer-delete": "true",
                        input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                        button { class: "nav-btn nav-btn--danger", r#type: "button", "data-drawer-confirm": "true", "Delete {noun}" }
                        span { class: "item-drawer__confirm", hidden: true,
                            "Delete this {noun}? It leaves every view and Google Calendar; its history is kept. "
                            button { class: "nav-btn nav-btn--danger", r#type: "submit", "Delete" }
                            button { class: "nav-btn", r#type: "button", "data-drawer-keep": "true", "Keep" }
                        }
                    }
                }
            }
        }
    }
}

/// The edit form: title, description, date and time, and reminders.
fn edit_section(view: &ItemDrawerView) -> Element {
    let edit = format!("{}/edit", href(&view.kind, &view.id));
    let date = view.date.map(|d| d.to_string()).unwrap_or_default();
    let time = view.time.clone().unwrap_or_default();
    rsx! {
        details { class: "item-drawer__edit",
            summary { "Edit" }
            form { method: "post", action: "{edit}", "data-drawer-action": "true",
                input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                label { "Title" input { class: "nav-input", r#type: "text", name: "title", value: "{view.title}", required: true, maxlength: 300 } }
                label { "Description" textarea { class: "nav-input", name: "description", rows: 4, "{view.description.clone().unwrap_or_default()}" } }
                if !view.category.is_empty() {
                    label { "Kind"
                        select { class: "nav-select", name: "category",
                            if !editable_kinds().any(|(value, _)| *value == view.category) {
                                option { value: "{view.category}", selected: true, "{view.kind_label}" }
                            }
                            for (value, label) in editable_kinds() {
                                option { value: "{value}", selected: *value == view.category, "{label}" }
                            }
                        }
                    }
                }
                div { class: "row-2",
                    label { "Date" input { class: "nav-input", r#type: "date", name: "date", value: "{date}", required: view.kind != "task" } }
                    if view.kind != "task" {
                        label { if view.time_zone.is_empty() { "Time" } else { "Time ({view.time_zone})" } input { class: "nav-input", r#type: "time", name: "time", value: "{time}", required: view.needs_time, "data-all-day-time": "true" } }
                    }
                }
                if view.needs_time {
                    div { class: "row-2",
                        label { "Where" input { class: "nav-input", r#type: "text", name: "location", value: "{view.location.clone().unwrap_or_default()}", maxlength: 500, placeholder: "Courtroom, address or remote link" } }
                        label { "Length (minutes)" input { class: "nav-input", r#type: "number", name: "duration", value: "{view.duration}", min: 1, max: 1440, step: 1 } }
                    }
                }
                if view.kind != "task" && !view.needs_time {
                    label { class: "check-label",
                        input { class: "nav-checkbox", r#type: "checkbox", name: "all_day", value: "1", checked: view.all_day, "data-all-day": "true" }
                        " All day"
                    }
                }
                label { if view.kind == "task" { "Assignee" } else { "Owner" }
                    select { class: "nav-select", name: "owner",
                        option { value: "", selected: view.owner_id.is_empty(), "No one" }
                        if !view.owner_id.is_empty() && !view.team.iter().any(|(id, _)| *id == view.owner_id) {
                            option { value: "{view.owner_id}", selected: true, {view.owner.as_deref().unwrap_or("Former owner")} }
                        }
                        for (id, name) in view.team.iter() {
                            option { value: "{id}", selected: *id == view.owner_id, "{name}" }
                        }
                    }
                }
                if !view.authority_kind.is_empty() {
                    div { class: "row-2",
                        label { "Rests on"
                            select { class: "nav-select", name: "authority_kind",
                                if !NEW_AUTHORITY_KINDS.iter().any(|(value, _)| *value == view.authority_kind) {
                                    option { value: "{view.authority_kind}", selected: true, {crate::project_deadlines::authority_kind_label(&view.authority_kind)} }
                                }
                                for (value, label) in NEW_AUTHORITY_KINDS.iter() {
                                    option { value: "{value}", selected: *value == view.authority_kind, "{label}" }
                                }
                            }
                        }
                        label { "Rule, order or source"
                            input { class: "nav-input", r#type: "text", name: "authority", value: "{view.authority_text}" }
                        }
                    }
                }
                if let Some(hours) = &view.effort_hours {
                    label { "Effort (hours)"
                        input { class: "nav-input", r#type: "number", name: "effort_hours", value: "{hours}", min: 0, max: 240, step: 0.25, inputmode: "decimal" }
                    }
                    p { class: "muted small", "Lawyer time to set aside before it’s due. Navigator books it in free hours on the owner’s calendar; 0 for none." }
                }
                {reminders_fieldset(view)}
                p { class: "muted small", "Saving updates the matter’s Google Calendar at once." }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Save" }
            }
        }
    }
}

/// The reminder picks: the quick picks and the item's own, a custom time, and a way back to the default.
fn reminders_fieldset(view: &ItemDrawerView) -> Element {
    rsx! {
        fieldset { class: "item-drawer__reminders",
            legend { "Reminders" }
            input { r#type: "hidden", name: "reminders_shown", value: "1" }
            div { class: "reminder-picks",
                for (minutes, label, on) in view.reminder_choices.iter() {
                    label { class: "check-label",
                        input { class: "nav-checkbox", r#type: "checkbox", name: "reminder", value: "{minutes}", checked: *on }
                        " {label}"
                    }
                }
            }
            div { class: "reminder-custom",
                "Add "
                input { class: "nav-input", r#type: "number", name: "reminder_amount", min: 0, max: 40320, step: 1, "aria-label": "Custom reminder amount", style: "width:5.5em" }
                " "
                select { class: "nav-select", name: "reminder_unit", "aria-label": "Custom reminder unit",
                    option { value: "minutes", "minutes" }
                    option { value: "hours", "hours" }
                    option { value: "days", selected: true, "days" }
                    option { value: "weeks", "weeks" }
                }
                " before"
            }
            if let (Some(defaults), true) = (&view.default_reminders_text, view.own_reminders) {
                label { class: "check-label",
                    input { class: "nav-checkbox", r#type: "checkbox", name: "reminders_reset", value: "1" }
                    " Go back to the default ({defaults})"
                }
            }
            p { class: "muted small", "Up to five, as far as four weeks before. They show in Google Calendar, and a change made there comes back here." }
        }
    }
}

/// The kinds of deadline the calendar creates: the stored category and how the form names it.
pub const NEW_DEADLINE_KINDS: &[(&str, &str)] = &[
    ("conference", "Conference or meeting"),
    ("call", "Call"),
    ("consult", "Consultation"),
    ("court", "Court deadline"),
    ("discovery", "Discovery deadline"),
    ("hearing", "Hearing"),
    ("status_conference", "Status conference"),
    ("deposition", "Deposition"),
    ("trial_day", "Trial day"),
];

/// The kinds a saved deadline can change to. A trial day and a deposition carry details the edit form does not ask for.
pub fn editable_kinds() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    NEW_DEADLINE_KINDS
        .iter()
        .filter(|(value, _)| !matches!(*value, "deposition" | "trial_day"))
}

/// What a new deadline rests on, as the form offers it.
pub const NEW_AUTHORITY_KINDS: &[(&str, &str)] = &[
    ("internal", "Firm’s own date"),
    ("court_rule", "Court rule"),
    ("court_order", "Court order"),
    ("statute", "Statute"),
    ("contract", "Contract"),
    ("case_law", "Case law"),
];

/// The drawer for a new deadline or task, opened from an empty slot on the calendar with its date and time filled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewItemView {
    pub csrf: String,
    /// The lawyer's open matters: code and name.
    pub matters: Vec<(String, String)>,
    /// The matter chosen on the calendar, if one is.
    pub matter: String,
    pub date: String,
    /// `HH:MM` when a timed slot was clicked; empty for a day or the all-day row.
    pub time: String,
}

/// The new-item drawer: deadline or task, matter, title, date and time, and for a deadline its kind and authority.
pub fn new_item(view: &NewItemView) -> Element {
    let all_day = view.time.is_empty();
    rsx! {
        aside { id: "item-drawer", class: "item-drawer", role: "dialog", "aria-modal": "true", "aria-labelledby": "item-drawer-title",
            header { class: "item-drawer__head",
                span { class: "tag grey", "New" }
                button { class: "nav-btn x", r#type: "button", "data-drawer-close": "true", "aria-label": "Close", "×" }
            }
            div { class: "item-drawer__body",
                h2 { id: "item-drawer-title", "New on the calendar" }
                form { method: "post", action: "/app/items/new", "data-drawer-action": "true", "data-drawer-create": "true",
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                    fieldset { class: "item-drawer__choice",
                        legend { "What is it?" }
                        label { class: "check-label",
                            // A time slot starts an appointment, a day a task, as Google Calendar would. Firm-internal dates are tasks
                            // (Waleed, 2026-12-05), so a new deadline is always a real deadline or appointment.
                            input { class: "nav-checkbox", r#type: "radio", name: "kind", value: "deadline", checked: !all_day, "data-new-kind": "true" }
                            " Deadline or event"
                        }
                        label { class: "check-label",
                            input { class: "nav-checkbox", r#type: "radio", name: "kind", value: "task", checked: all_day, "data-new-kind": "true" }
                            " Task"
                        }
                    }
                    label { "Matter"
                        select { class: "nav-select", name: "matter", required: true,
                            option { value: "", disabled: true, selected: view.matter.is_empty(), "Choose a matter" }
                            for (code, name) in view.matters.iter() {
                                option { value: "{code}", selected: *code == view.matter, "{name} · {code}" }
                            }
                        }
                    }
                    label { "Title" input { class: "nav-input", r#type: "text", name: "title", required: true, maxlength: 300, autofocus: true } }
                    div { class: "row-2",
                        label { "Date" input { class: "nav-input", r#type: "date", name: "date", value: "{view.date}", required: true } }
                        label { "data-deadline-only": "true", "Time"
                            input { class: "nav-input", r#type: "time", name: "time", value: "{view.time}", "data-all-day-time": "true" }
                        }
                    }
                    label { class: "check-label", "data-deadline-only": "true",
                        input { class: "nav-checkbox", r#type: "checkbox", name: "all_day", value: "1", checked: all_day, "data-all-day": "true" }
                        " All day"
                    }
                    div { "data-deadline-only": "true",
                        label { "Kind"
                            select { class: "nav-select", name: "category",
                                for (value, label) in NEW_DEADLINE_KINDS.iter() {
                                    option { value: "{value}", selected: *value == if all_day { "court" } else { "conference" }, "{label}" }
                                }
                            }
                        }
                        div { class: "row-2",
                            label { "Rests on"
                                select { class: "nav-select", name: "authority_kind",
                                    for (value, label) in NEW_AUTHORITY_KINDS.iter() {
                                        option { value: "{value}", "{label}" }
                                    }
                                }
                            }
                            label { "Rule, order or source"
                                input { class: "nav-input", r#type: "text", name: "authority", maxlength: 300, placeholder: "e.g. NRCP 33(b)(2)" }
                            }
                        }
                        p { class: "muted small", "A hearing, deposition or trial day needs a time. A court rule, order, statute, contract or case needs its source." }
                    }
                    p { class: "muted small", "Saving adds it to the matter’s Google Calendar at once." }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "Save" }
                }
            }
        }
    }
}

/// The new-item drawer as an HTML string, for the portal's fragment route.
#[cfg(any(test, feature = "server"))]
#[must_use]
pub fn render_new(view: &NewItemView) -> String {
    dioxus_ssr::render_element(new_item(view))
}

/// The drawer as an HTML string, for the portal's fragment route.
#[cfg(any(test, feature = "server"))]
#[must_use]
pub fn render(view: &ItemDrawerView) -> String {
    dioxus_ssr::render_element(body(view))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline() -> ItemDrawerView {
        ItemDrawerView {
            kind: "deadline".into(),
            id: "d1".into(),
            title: "New York attorney oath ceremony, Appellate Division, Third Department".into(),
            description: Some("Bring the admission packet and photo ID.".into()),
            tone: "court".into(),
            kind_label: "Court".into(),
            date: NaiveDate::from_ymd_opt(2026, 11, 5),
            all_day: false,
            time: Some("09:30".into()),
            time_zone: "ET".into(),
            when: "Thursday, November 5, 2026 · 9:30 AM".into(),
            matter_code: "shook-law".into(),
            matter_name: "Shook law".into(),
            owner: Some("Nicholas Shook".into()),
            complete: Some(Action {
                href: "/app/api/projects/p/deadlines/d1/complete".into(),
                fields: vec![],
            }),
            reopen: Some(Action {
                href: "/app/api/projects/p/deadlines/d1/reopen".into(),
                fields: vec![],
            }),
            google_href: Some("https://calendar.google.com/calendar/r/day/2026/11/5?cid=x".into()),
            history: vec![("Nov 1, 2026".into(), "Created".into())],
            csrf: "TOK".into(),
            ..ItemDrawerView::default()
        }
    }

    #[test]
    fn a_rows_facts_leave_out_what_is_blank() {
        let facts: serde_json::Value = serde_json::from_str(&facts(
            "Court date",
            "Status conference",
            &[("When", "March 4"), ("Owner", "")],
            "Open matter",
        ))
        .unwrap();
        assert_eq!(
            facts,
            serde_json::json!({"tag": "Court date", "title": "Status conference", "rows": [["When", "March 4"]], "open": "Open matter"})
        );
    }

    #[test]
    fn the_drawer_shows_the_whole_item_and_its_actions() {
        let html = render(&deadline());
        for expected in [
            "New York attorney oath ceremony, Appellate Division, Third Department",
            "Bring the admission packet and photo ID.",
            "Thursday, November 5, 2026 · 9:30 AM",
            r#"href="/app/projects/shook-law""#,
            "Nicholas Shook",
            r#"action="/app/api/projects/p/deadlines/d1/complete""#,
            "Mark done",
            r#"action="/app/items/deadline/d1/edit""#,
            r#"name="all_day""#,
            r#"action="/app/items/deadline/d1/delete""#,
            "Delete deadline",
            "Open in Google Calendar",
            "History",
            r#"class="tag court""#,
            r#"data-item="deadline:d1""#,
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
    }

    #[test]
    fn the_drawer_shows_and_offers_the_items_reminders() {
        let mut view = deadline();
        view.reminders_text = "1 week, 4 days and 1 day before".into();
        view.default_reminders_text = Some("1 week, 4 days and 1 day before".into());
        view.reminder_choices = vec![
            (10_080, "1 week".into(), true),
            (300, "5 hours".into(), false),
        ];
        let html = render(&view);
        for expected in [
            "1 week, 4 days and 1 day before",
            " · default",
            r#"name="reminders_shown""#,
            r#"value="300""#,
            "5 hours",
            r#"name="reminder_amount""#,
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        assert!(!html.contains("reminders_reset"), "{html}");
        view.own_reminders = true;
        let html = render(&view);
        assert!(
            html.contains("Go back to the default (1 week, 4 days and 1 day before)"),
            "{html}"
        );
    }

    #[test]
    fn a_done_item_offers_reopen_and_a_deleted_one_only_its_record() {
        let mut done = deadline();
        done.done = true;
        let html = render(&done);
        assert!(
            html.contains("Reopen") && !html.contains("Mark done"),
            "{html}"
        );
        let mut deleted = deadline();
        deleted.deleted = true;
        let html = render(&deleted);
        assert!(
            !html.contains("Delete deadline") && !html.contains("/edit"),
            "{html}"
        );
        assert!(
            html.contains("Deleted") && html.contains("History"),
            "{html}"
        );
    }

    #[test]
    fn a_deadline_offers_its_effort_and_a_task_does_not() {
        let html = render(&ItemDrawerView {
            effort_hours: Some("4".into()),
            ..deadline()
        });
        assert!(
            html.contains(r#"name="effort_hours""#) && html.contains(r#"value="4""#),
            "{html}"
        );
        let html = render(&ItemDrawerView {
            kind: "task".into(),
            effort_hours: None,
            ..deadline()
        });
        assert!(!html.contains("effort_hours"));
    }

    #[test]
    fn a_new_item_starts_from_the_clicked_slot() {
        let html = render_new(&NewItemView {
            csrf: "t".into(),
            matters: vec![("sample-litigation".into(), "Cruller v. Prine".into())],
            matter: "sample-litigation".into(),
            date: "2026-12-08".into(),
            time: "09:30".into(),
        });
        assert!(
            html.contains(r#"value="2026-12-08""#) && html.contains(r#"value="09:30""#),
            "{html}"
        );
        assert!(html.contains(r#"action="/app/items/new""#));
        assert!(html.contains("Cruller v. Prine · sample-litigation"));
        assert!(
            !html.contains(r#"name="all_day" value="1" checked"#),
            "a timed slot is not all day"
        );
        assert!(
            html.contains(r#"value="conference" selected"#),
            "a timed slot starts a meeting: {html}"
        );
        let day = render_new(&NewItemView {
            time: String::new(),
            ..NewItemView::default()
        });
        assert!(day.contains("checked"), "a day slot starts all day");
        assert!(
            day.contains(r#"value="task" checked"#),
            "a day slot starts a task: {day}"
        );
        assert!(
            !html.contains("Tickler") && !html.contains("Internal deadline"),
            "firm-internal dates are tasks now"
        );
    }

    #[test]
    fn an_appearance_always_has_a_time() {
        let mut hearing = deadline();
        hearing.needs_time = true;
        hearing.location = Some("Example courtroom".into());
        hearing.duration = "30".into();
        hearing.court_page = Some("/app/hearings/d1".into());
        hearing.owner_id = "p1".into();
        hearing.team = vec![("p1".into(), "Synthetic Lawyer".into())];
        hearing.authority_kind = "court_setting".into();
        hearing.authority_text = "Synthetic order".into();
        let html = render(&hearing);
        for shown in [
            r#"name="location" value="Example courtroom""#,
            r#"name="duration" value="30""#,
            "<dt>Where</dt>",
            "<h3>Court date page</h3>",
            r#"href="/app/hearings/d1" data-full-page="true""#,
            r#"value="p1" selected"#,
            r#"value="court_setting" selected"#,
            r#"value="Synthetic order""#,
        ] {
            assert!(html.contains(shown), "{shown}: {html}");
        }
        assert!(
            !html.contains(r#"name="all_day""#) && html.contains(r#"name="time""#),
            "{html}"
        );
    }

    #[test]
    fn a_task_has_no_time_or_all_day_control() {
        let mut task = deadline();
        task.kind = "task".into();
        let html = render(&task);
        assert!(
            !html.contains(r#"name="all_day""#) && !html.contains(r#"name="time""#),
            "{html}"
        );
        assert!(
            html.contains("Delete task") && html.contains("Assignee"),
            "{html}"
        );
    }

    /// An item keeps the kind and owner it was saved with, even when neither is offered any more.
    #[test]
    fn an_edit_keeps_a_retired_kind_and_a_former_owner_selected() {
        let mut view = deadline();
        view.category = "retired-kind".into();
        view.kind_label = "Retired kind".into();
        view.owner_id = "former".into();
        view.owner = None;
        view.all_day = true;
        let html = render(&view);
        for kept in [
            r#"<option value="retired-kind" selected"#,
            r#"<option value="former" selected"#,
            "Former owner",
        ] {
            assert!(html.contains(kept));
        }
    }
}
