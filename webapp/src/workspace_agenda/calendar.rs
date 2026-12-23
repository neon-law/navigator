//! Calendar, in the redesign's markup (the prototype's `calendarView`, `monthGrid`, `weekGrid` and `calAgenda` in
//! `navigator/v1/app.js`).
//!
//! It reads only what Navigator records: deadlines, court dates from the docket, and tasks with a due date, plus a
//! matter's Google Calendar events when that one matter is chosen. The matter calendars themselves belong to the
//! calendar agent (the Deadline mirror and the membership worker); this page never writes to them. Every control is a
//! link or a GET form, so the page works without JavaScript.
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, Months, NaiveDate};
use dioxus::prelude::*;

use super::home::{code_of, done, entry_facts, item_row, item_type, type_color};
use super::{Agenda, Entry};
use crate::redesign::ic;

/// The four item types, in the prototype's order, with their names in the Show card.
use super::home::KINDS as TYPES;

/// The week grid's first and last hour, and the height of one hour, as in the prototype.
const FIRST_HOUR: u32 = 7;
const LAST_HOUR: u32 = 20;
const HOUR_PX: u32 = 52;

/// The page's query: which view, which day it centres on, and what is switched off.
#[derive(Clone)]
struct Query {
    firm: Option<String>,
    mode: String,
    day: NaiveDate,
    matter: String,
    hide: BTreeSet<String>,
    skip: BTreeSet<String>,
}

/// Percent-encode a query value (letters, digits and `-_.~` stay as they are).
pub(super) fn enc(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn joined(set: &BTreeSet<String>) -> String {
    set.iter().cloned().collect::<Vec<_>>().join(",")
}

impl Query {
    fn href(&self) -> String {
        let mut parts = vec![
            format!("mode={}", enc(&self.mode)),
            format!("day={}", self.day),
        ];
        if let Some(firm) = &self.firm {
            parts.push(format!("firm={}", enc(firm)));
        }
        if !self.matter.is_empty() {
            parts.push(format!("calendar={}", enc(&self.matter)));
        }
        if !self.hide.is_empty() {
            parts.push(format!("hide={}", enc(&joined(&self.hide))));
        }
        if !self.skip.is_empty() {
            parts.push(format!("skip={}", enc(&joined(&self.skip))));
        }
        format!("{}?{}", super::Surface::Calendar.path(), parts.join("&"))
    }

    fn with(&self, change: impl FnOnce(&mut Self)) -> String {
        let mut next = self.clone();
        change(&mut next);
        next.href()
    }

    /// The same view moved one step back (`-1`) or forward (`1`): a day for Day, a week for Week, a month for Month
    /// and Agenda.
    fn step(&self, by: i32) -> String {
        self.with(|q| {
            q.day = if q.mode == "day" {
                if by < 0 {
                    q.day - Days::new(1)
                } else {
                    q.day + Days::new(1)
                }
            } else if q.mode == "week" {
                if by < 0 {
                    q.day - Days::new(7)
                } else {
                    q.day + Days::new(7)
                }
            } else if by < 0 {
                q.day.checked_sub_months(Months::new(1)).unwrap_or(q.day)
            } else {
                q.day.checked_add_months(Months::new(1)).unwrap_or(q.day)
            };
        })
    }
}

fn split(value: Option<&str>) -> BTreeSet<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The Sunday on or before `day`, where the prototype's weeks start.
fn week_start(day: NaiveDate) -> NaiveDate {
    day - Days::new(u64::from(day.weekday().num_days_from_sunday()))
}

/// `9:30am` from `09:30`, as the month grid writes it.
fn short_time(time: &str) -> String {
    super::super::matter_redesign::time_label(time)
        .replace(' ', "")
        .to_lowercase()
}

fn minutes(time: &str) -> Option<u32> {
    let (h, m) = time.split_once(':')?;
    Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
}

/// An item's length on the week grid: an appearance's own length, an hour and a half for a docket court date, three
/// quarters otherwise.
fn span_minutes(e: &Entry) -> u32 {
    if let Some(minutes) = e.slot.minutes {
        minutes.clamp(15, 24 * 60)
    } else if item_type(e).0 == "hearing" {
        90
    } else {
        45
    }
}

/// The items this view shows: dated, not cancelled, of a type switched on, and not owned by someone switched off.
fn visible<'a>(view: &'a Agenda, q: &Query) -> Vec<&'a Entry> {
    view.entries
        .iter()
        .filter(|e| e.date.is_some() && e.state != "cancelled")
        .filter(|e| !q.hide.contains(item_type(e).0))
        .filter(|e| e.owner.as_ref().is_none_or(|o| !q.skip.contains(o)))
        .collect()
}

/// The people who own anything on the calendar, with the signed-in person first.
fn people(view: &Agenda) -> Vec<String> {
    let me = view.shell_person.as_ref().map(|p| p.name.clone());
    let mut names: Vec<String> = view
        .entries
        .iter()
        .filter_map(|e| e.owner.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if let Some(me) = me {
        names.retain(|n| *n != me);
        names.insert(0, me);
    }
    names
}

/// The calendar page body, inside the shell.
pub(super) fn calendar(view: &Agenda) -> Element {
    let mode = view
        .filters
        .mode
        .as_deref()
        .filter(|m| matches!(*m, "day" | "week" | "agenda"))
        .unwrap_or("month");
    let q = Query {
        firm: view.firm.map(|f| f.to_string()),
        mode: mode.to_owned(),
        day: view.filters.day.unwrap_or(view.today),
        matter: view.filters.calendar.clone().unwrap_or_default(),
        hide: split(view.filters.hide.as_deref()),
        skip: split(view.filters.skip.as_deref()),
    };
    let list = visible(view, &q);
    let title = if mode == "day" {
        q.day.format("%A, %B %-d, %Y").to_string()
    } else if mode == "week" {
        let s = week_start(q.day);
        let e = s + Days::new(6);
        if s.month() == e.month() {
            format!("{} – {}, {}", s.format("%b %-d"), e.format("%-d"), e.year())
        } else {
            format!(
                "{} – {}, {}",
                s.format("%b %-d"),
                e.format("%b %-d"),
                e.year()
            )
        }
    } else {
        q.day.format("%B %Y").to_string()
    };
    rsx! {
        div { class: "cal-bar",
            a { class: "btn", href: "{q.with(|x| x.day = view.today)}", "Today" }
            a { class: "icon-btn", href: "{q.step(-1)}", "aria-label": "Previous", {ic("left")} }
            a { class: "icon-btn", href: "{q.step(1)}", "aria-label": "Next", {ic("right")} }
            h2 { "{title}" }
            div { class: "seg", role: "group", "aria-label": "View",
                for v in ["day", "week", "month", "agenda"] {
                    a { class: if v == mode { "on" } else if v == "week" { "hide-sm" } else { "" },
                        href: "{q.with(|x| x.mode = v.to_owned())}", "aria-current": (v == mode).then_some("page"),
                        {format!("{}{}", v[..1].to_uppercase(), &v[1..])}
                    }
                }
            }
            div { class: "spacer", style: "flex:1" }
            button { class: "btn primary", r#type: "button", "data-pop": "new-menu", "popovertarget": "new-menu", "aria-haspopup": "menu", {ic("plus")} "New" }
        }
        if let Some(settings) = &view.invitations {
            {invitation_forms(settings, &q, &view.csrf)}
        }
        if view.calendar_unavailable {
            div { class: "callout warn", role: "status",
                "This matter’s Google Calendar could not be read just now, so its meetings are missing. Its deadlines, court dates and tasks are all here."
            }
        }
        div { class: "cal-layout",
            {side(view, &q)}
            div { class: "card", style: "overflow:hidden", "data-calendar": "{mode}", "data-csrf": "{view.csrf}",
                "data-matter": "{q.matter}", "data-first-hour": "{FIRST_HOUR}", "data-hour-px": "{HOUR_PX}",
                match mode {
                    "day" => time_grid(view, &list, &[q.day], &q),
                    "week" => {
                        let start = week_start(q.day);
                        let days: Vec<NaiveDate> = (0..7u64).map(|k| start + Days::new(k)).collect();
                        time_grid(view, &list, &days, &q)
                    }
                    "agenda" => agenda(view, &q, &list),
                    _ => month_grid(view, &q, &list),
                }
            }
        }
    }
}

fn invitation_forms(settings: &super::CalendarInvitations, query: &Query, csrf: &str) -> Element {
    let action = "/app/api/calendars/invitations";
    let return_to = query.href();
    rsx! {
        details { class: "card card-body",
            summary { class: "strong", "Staff invitations" }
            p { class: "small muted", "Saved changes apply when Navigator next reconciles the calendar." }
            form { class: "filters", action: "{action}", method: "post",
                input { r#type: "hidden", name: "project_code", value: "{query.matter}" }
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{return_to}" }
                label { class: "stack", "Project Calendar invitations"
                    select { class: "nav-select", name: "mode",
                        option { value: "shared", selected: !settings.invite_participants, "Shared access only" }
                        option { value: "invite", selected: settings.invite_participants, "Invite eligible Project staff" }
                    }
                }
                button { class: "nav-btn", r#type: "submit", "Save Project setting" }
            }
            for (event, title) in &settings.events {
                details {
                    summary { "{title}" }
                    form { class: "filters", action: "{action}", method: "post",
                        input { r#type: "hidden", name: "project_code", value: "{query.matter}" }
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        input { r#type: "hidden", name: "return_to", value: "{return_to}" }
                        input { r#type: "hidden", name: "event", value: "{event}" }
                        input { r#type: "hidden", name: "calendar", value: settings.calendar_id.as_deref().unwrap_or_default() }
                        label { class: "stack", "Event guests"
                            select { class: "nav-select", name: "mode",
                                option { value: "inherit", selected: !settings.overrides.contains_key(event), "Use Project setting" }
                                option { value: "choose", selected: settings.overrides.contains_key(event), "Choose participants" }
                            }
                        }
                        for (id, email) in &settings.participants {
                            label { input { class: "nav-checkbox", r#type: "checkbox", name: "person_{id}", checked: settings.overrides.get(event).is_some_and(|ids| ids.contains(id)) } "{email}" }
                        }
                        button { class: "nav-btn", r#type: "submit", "Save event guests" }
                    }
                }
            }
        }
    }
}

fn toggled(set: &BTreeSet<String>, key: &str) -> BTreeSet<String> {
    let mut next = set.clone();
    if !next.remove(key) {
        next.insert(key.to_owned());
    }
    next
}

fn side(view: &Agenda, q: &Query) -> Element {
    let me = view.shell_person.as_ref().map(|p| p.name.as_str());
    let open_ahead = |kind: &str| {
        view.entries
            .iter()
            .filter(|e| item_type(e).0 == kind && !done(e) && e.state != "cancelled")
            .filter(|e| e.date.is_some_and(|d| d >= view.today))
            .count()
    };
    let palette = [
        "#0f766e", "#7048e8", "#1f6feb", "#b7791f", "#d6453d", "#0e7490",
    ];
    rsx! {
        div { class: "cal-side",
            div { class: "card",
                div { class: "card-head", h2 { "People" } }
                for (n, name) in people(view).into_iter().enumerate() {
                    {
                        let on = !q.skip.contains(&name);
                        let color = palette[n % palette.len()];
                        let href = q.with(|x| x.skip = toggled(&x.skip, &name));
                        rsx! {
                            a { class: "opt", href: "{href}", role: "checkbox", "aria-checked": if on { "true" } else { "false" },
                                span { class: if on { "box on" } else { "box" },
                                    style: if on { format!("border-color:{color};background:{color}") } else { format!("border-color:{color};background:transparent") }
                                }
                                "{name}"
                                if Some(name.as_str()) == me { " " span { class: "muted", "(you)" } }
                            }
                        }
                    }
                }
                div { style: "height:8px" }
            }
            div { class: "card",
                div { class: "card-head", h2 { "Show" } }
                for (kind, label) in TYPES {
                    {
                        let on = !q.hide.contains(kind);
                        let color = type_color(kind);
                        let href = q.with(|x| x.hide = toggled(&x.hide, kind));
                        rsx! {
                            a { class: "opt", href: "{href}", role: "checkbox", "aria-checked": if on { "true" } else { "false" },
                                span { class: if on { "box on" } else { "box" },
                                    style: if on { format!("border-color:{color};background:{color}") } else { format!("border-color:{color};background:transparent") }
                                }
                                "{label}"
                                span { class: "n", "{open_ahead(kind)}" }
                            }
                        }
                    }
                }
                div { style: "height:8px" }
            }
            div { class: "card",
                div { class: "card-head", h2 { "Matter" } }
                div { class: "card-body",
                    form { method: "get", action: super::Surface::Calendar.path(),
                        input { r#type: "hidden", name: "mode", value: "{q.mode}" }
                        input { r#type: "hidden", name: "day", value: "{q.day}" }
                        if let Some(firm) = &q.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
                        if !q.hide.is_empty() { input { r#type: "hidden", name: "hide", value: "{joined(&q.hide)}" } }
                        if !q.skip.is_empty() { input { r#type: "hidden", name: "skip", value: "{joined(&q.skip)}" } }
                        select { class: "field", name: "calendar", "data-matter-switch": "true", "aria-label": "Matter",
                            option { value: "", "All matters" }
                            for (code, _) in &view.matters {
                                option { value: "{code}", selected: *code == q.matter, "{code}" }
                            }
                        }
                        noscript { button { class: "btn sm", r#type: "submit", "Go" } }
                    }
                    if q.matter.is_empty() {
                        p { class: "small muted", style: "margin:8px 0 0", "Choose a matter to add its Google Calendar meetings." }
                    }
                }
            }
            div { class: "callout accent",
                {ic("sync")}
                " Every deadline here is mirrored to its matter’s Google Calendar by the calendar agent (the Deadline mirror), so phones and Outlook stay in step."
            }
        }
    }
}

fn by_day<'a>(list: &[&'a Entry]) -> BTreeMap<NaiveDate, Vec<&'a Entry>> {
    let mut days: BTreeMap<NaiveDate, Vec<&Entry>> = BTreeMap::new();
    for e in list {
        if let Some(d) = e.date {
            days.entry(d).or_default().push(e);
        }
    }
    for items in days.values_mut() {
        items.sort_by(|a, b| (a.time.is_some(), &a.time).cmp(&(b.time.is_some(), &b.time)));
    }
    days
}

/// One coloured chip on the month or week grid; it opens the item on its matter.
fn chip(e: &Entry, timed: bool) -> Element {
    let kind = item_type(e).0;
    let class = if done(e) {
        format!("ev {kind} done")
    } else {
        format!("ev {kind}")
    };
    let code = code_of(e).unwrap_or_default().to_owned();
    rsx! {
        a { class: "{class}", href: "{e.href}", title: "{e.title} · {code}", "data-facts": entry_facts(e),
            "data-move": e.slot.item.clone(), "data-needs-time": e.slot.needs_time.then_some("true"),
            "data-time": if e.slot.all_day { None } else { e.time.clone() },
            draggable: e.slot.item.as_ref().map(|_| "false"),
            if timed {
                if let Some(t) = &e.time { span { class: "t", "{short_time(t)}" } }
            }
            "{e.title}"
            if let Some(coverage) = &e.slot.coverage { span { "{coverage}" } }
        }
    }
}

fn month_grid(view: &Agenda, q: &Query, list: &[&Entry]) -> Element {
    let first = q.day.with_day(1).unwrap_or(q.day);
    let start = week_start(first);
    let days = by_day(list);
    let cells: Vec<NaiveDate> = (0..42u64)
        .map(|k| start + Days::new(k))
        .enumerate()
        .take_while(|(k, d)| *k < 35 || d.month() == first.month())
        .map(|(_, d)| d)
        .collect();
    rsx! {
        div { class: "month",
            for dow in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] { div { class: "dow", "{dow}" } }
            for d in cells {
                {
                    let mut class = String::from("cell");
                    if d.month() != first.month() { class.push_str(" out"); }
                    if d == view.today { class.push_str(" today"); }
                    if d.weekday().num_days_from_monday() >= 5 { class.push_str(" weekend"); }
                    let items = days.get(&d).cloned().unwrap_or_default();
                    let more = items.len().saturating_sub(3);
                    let day_href = q.with(|x| { x.mode = "agenda".into(); x.day = d; });
                    rsx! {
                        div { class: "{class}", "data-day": "{d}",
                            a { class: "n", href: "{day_href}", "aria-label": "{d.format(\"%A, %B %-d\")}", "{d.day()}" }
                            for e in items.iter().take(3) { {chip(e, true)} }
                            if more > 0 { a { class: "more", href: "{day_href}", "+{more} more" } }
                        }
                    }
                }
            }
        }
    }
}

/// Side-by-side lanes for overlapping timed items on one day, as the prototype lays them out: each item's lane and the
/// number of lanes in its cluster.
fn lanes(items: &[&Entry]) -> Vec<(usize, usize)> {
    let spans: Vec<(u32, u32)> = items
        .iter()
        .map(|e| {
            let start = e.time.as_deref().and_then(minutes).unwrap_or(0);
            (start, start + span_minutes(e))
        })
        .collect();
    let mut out = vec![(0, 1); items.len()];
    let mut lane_end: Vec<u32> = Vec::new();
    let mut cluster: Vec<usize> = Vec::new();
    let mut cluster_end = 0;
    for (i, (start, end)) in spans.iter().copied().enumerate() {
        if start >= cluster_end && !cluster.is_empty() {
            for k in cluster.drain(..) {
                out[k].1 = lane_end.len();
            }
            lane_end.clear();
        }
        let lane = lane_end
            .iter()
            .position(|e| *e <= start)
            .unwrap_or_else(|| {
                lane_end.push(0);
                lane_end.len() - 1
            });
        lane_end[lane] = end;
        out[i].0 = lane;
        cluster.push(i);
        cluster_end = cluster_end.max(end);
    }
    for k in cluster {
        out[k].1 = lane_end.len();
    }
    out
}

fn in_hours(e: &Entry) -> bool {
    !e.slot.all_day
        && e.time
            .as_deref()
            .and_then(minutes)
            .is_some_and(|m| (FIRST_HOUR * 60..LAST_HOUR * 60).contains(&m))
}

/// The week (seven days from Sunday) or day (one) grid: an all-day row over the working hours.
fn time_grid(view: &Agenda, list: &[&Entry], days: &[NaiveDate], q: &Query) -> Element {
    let by = by_day(list);
    let height = (LAST_HOUR - FIRST_HOUR) * HOUR_PX;
    let class = if days.len() == 1 {
        "week one-day"
    } else {
        "week"
    };
    rsx! {
        div { class: "{class}",
            div { class: "wh" }
            for d in days.iter().copied() {
                div { class: if d == view.today { "wh today" } else { "wh" }, {d.format("%a").to_string()} b { "{d.day()}" } }
            }
            div { class: "allday-l", "All day" }
            for d in days.iter().copied() {
                {
                    let all: Vec<&Entry> = by.get(&d).map(|v| v.iter().copied().filter(|e| !in_hours(e)).collect()).unwrap_or_default();
                    let more = all.len().saturating_sub(4);
                    let day_href = q.with(|x| { x.mode = "agenda".into(); x.day = d; });
                    rsx! {
                        div { class: "allday", "data-day": "{d}",
                            for e in all.iter().take(4) { {chip(e, true)} }
                            if more > 0 { a { class: "more", href: "{day_href}", "+{more} more" } }
                        }
                    }
                }
            }
            div { class: "hours",
                div {
                    for h in 0..(LAST_HOUR - FIRST_HOUR) {
                        div { class: "hl",
                            if h > 0 { {super::super::matter_redesign::time_label(&format!("{:02}:00", FIRST_HOUR + h))} }
                        }
                    }
                }
                for d in days.iter().copied() {
                    {
                        let timed: Vec<&Entry> = by.get(&d).map(|v| v.iter().copied().filter(|e| in_hours(e)).collect()).unwrap_or_default();
                        let placed = lanes(&timed);
                        rsx! {
                            div { class: "col", style: "height:{height}px", "data-today": (d == view.today).then_some("true"), "data-day": "{d}",
                                "data-first-hour": "{FIRST_HOUR}", "data-hour-px": "{HOUR_PX}",
                                for (e, (lane, width)) in timed.iter().zip(placed) {
                                    {
                                        let start = e.time.as_deref().and_then(minutes).unwrap_or(FIRST_HOUR * 60);
                                        let top = (start - FIRST_HOUR * 60) * HOUR_PX / 60;
                                        let tall = (span_minutes(e) * HOUR_PX / 60).saturating_sub(3).max(24);
                                        let kind = item_type(e).0;
                                        let class = if done(e) { format!("ev {kind} done") } else { format!("ev {kind}") };
                                        let code = code_of(e).unwrap_or_default().to_owned();
                                        let pct = 100.0 / f64::from(u32::try_from(width).unwrap_or(1));
                                        let left = pct * f64::from(u32::try_from(lane).unwrap_or(0));
                                        rsx! {
                                            a { class: "{class}", href: "{e.href}", "data-facts": entry_facts(e),
                                                style: "top:{top}px;height:{tall}px;left:calc({left}% + 2px);right:auto;width:calc({pct}% - 4px)",
                                                "data-move": e.slot.item.clone(), "data-time": e.time.clone(), "data-needs-time": e.slot.needs_time.then_some("true"),
                                                "data-minutes": e.slot.minutes.map(|m| m.to_string()),
                                                draggable: e.slot.item.as_ref().map(|_| "false"),
                                                b { "{e.title}" }
                                                br {}
                                                span { class: "t",
                                                    {super::super::matter_redesign::time_label(e.time.as_deref().unwrap_or_default())}
                                                    if !code.is_empty() { " · {code}" }
                                                }
                                                if e.slot.item.is_some() && e.slot.minutes.is_some() {
                                                    span { class: "resize", "data-resize": "true", "aria-hidden": "true" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// `Monday, December 7` and how far off it is (`Today`, `Tomorrow`, `In 5 days`, `3 days ago`).
fn relative(today: NaiveDate, d: NaiveDate) -> String {
    match (d - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        n if n > 1 => format!("In {n} days"),
        n => format!("{} days ago", -n),
    }
}

fn agenda(view: &Agenda, q: &Query, list: &[&Entry]) -> Element {
    let from = q.day;
    let until = from + Days::new(45);
    let days: Vec<(NaiveDate, Vec<&Entry>)> = by_day(list)
        .into_iter()
        .filter(|(d, _)| *d >= from && *d <= until)
        .collect();
    let here = q.href();
    rsx! {
        if days.is_empty() {
            div { class: "empty", "Nothing in the 45 days from {from.format(\"%B %-d\")}." }
        }
        for (d, items) in days {
            div { class: "agenda-day",
                div { class: if d == view.today { "day-label today" } else { "day-label" },
                    b { {d.format("%A, %B %-d").to_string()} }
                    span { "{relative(view.today, d)}" }
                }
                for e in items { {item_row(e, view.today, false, true, &view.csrf, &here)} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_empty_event_override_remains_selected_in_the_form() {
        let settings = super::super::CalendarInvitations {
            calendar_id: Some("synthetic-calendar".into()),
            invite_participants: true,
            events: vec![("meeting".into(), "Synthetic meeting".into())],
            overrides: [("meeting".into(), vec![])].into(),
            participants: [(uuid::Uuid::nil(), "lawyer@example.test".into())].into(),
        };
        let query = Query {
            firm: None,
            mode: "agenda".into(),
            day: NaiveDate::MIN,
            matter: "synthetic".into(),
            hide: BTreeSet::new(),
            skip: BTreeSet::new(),
        };
        let html = dioxus_ssr::render_element(invitation_forms(&settings, &query, "token"));
        assert!(html.contains("value=\"choose\" selected"), "{html}");
        assert!(html.contains("value=\"invite\" selected"), "{html}");
        assert!(!html.contains(" checked"), "{html}");
        assert!(html.contains("value=\"meeting\""), "{html}");
    }

    #[test]
    fn weeks_start_on_sunday() {
        let wed = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        assert_eq!(
            week_start(wed),
            NaiveDate::from_ymd_opt(2026, 11, 29).unwrap()
        );
    }

    #[test]
    fn a_link_keeps_every_filter_and_encodes_names() {
        let q = Query {
            firm: None,
            mode: "week".into(),
            day: NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            matter: "sample-litigation".into(),
            hide: ["task".to_string()].into(),
            skip: ["Nicholas Shook".to_string()].into(),
        };
        assert_eq!(
            q.href(),
            "/app/calendar?mode=week&day=2026-12-02&calendar=sample-litigation&hide=task&skip=Nicholas%20Shook"
        );
        assert!(q.step(1).contains("day=2026-12-09"));
        let month = Query {
            mode: "month".into(),
            ..q
        };
        assert!(month.step(-1).contains("day=2026-11-02"));
    }

    fn timed(title: &str, kind: &str, day: NaiveDate, time: &str, owner: &str) -> Entry {
        let mut entry = super::super::tests::sample_agenda().entries[0].clone();
        entry.kind = kind.into();
        entry.category = None;
        entry.title = title.into();
        entry.date = Some(day);
        entry.time = Some(time.into());
        entry.owner = Some(owner.into());
        entry.project = "sample-litigation".into();
        entry.href = "/app/projects/sample-litigation/calendar".into();
        entry
    }

    #[test]
    fn a_day_view_places_overlapping_items_side_by_side_under_the_all_day_row() {
        let mut view = super::super::tests::sample_agenda();
        let day = view.today;
        let mut hearing = timed("Synthetic hearing", "Court date", day, "09:00", "Leo Aries");
        hearing.slot.needs_time = true;
        let mut meeting = timed("Synthetic meeting", "Meeting", day, "09:30", "Sam Other");
        meeting.slot.item = Some("task:synthetic".into());
        meeting.slot.minutes = Some(60);
        let later = timed("Later synthetic call", "Meeting", day, "13:00", "Sam Other");
        let evening = timed(
            "Evening synthetic call",
            "Meeting",
            day,
            "21:00",
            "Sam Other",
        );
        let mut cancelled = timed(
            "Cancelled synthetic call",
            "Meeting",
            day,
            "10:00",
            "Sam Other",
        );
        cancelled.state = "cancelled".into();
        view.entries = vec![hearing, meeting, later, evening, cancelled];
        view.shell_person = Some(crate::redesign::ShellPerson {
            name: "Sam Other".into(),
            role: "Lawyer".into(),
            photo: false,
        });
        view.firm = Some(uuid::Uuid::nil());
        view.calendar_unavailable = true;
        view.matters = vec![("sample-litigation".into(), "Sample litigation".into())];
        view.filters.mode = Some("day".into());
        view.filters.calendar = Some("sample-litigation".into());
        view.filters.hide = Some("task".into());
        view.filters.skip = Some("Nobody Here".into());

        let html = dioxus_ssr::render_element(calendar(&view));
        assert!(html.contains("Sunday, November 29, 2026"), "{html}");
        assert!(html.contains("week one-day"), "{html}");
        assert!(html.contains("could not be read just now"), "{html}");
        assert!(html.contains("(you)"), "{html}");
        assert!(
            html.contains("firm=00000000-0000-0000-0000-000000000000"),
            "{html}"
        );
        assert!(html.contains("name=\"hide\" value=\"task\""), "{html}");
        assert!(
            html.contains("name=\"skip\" value=\"Nobody Here\""),
            "{html}"
        );
        assert!(
            html.contains("value=\"sample-litigation\" selected"),
            "{html}"
        );
        assert!(!html.contains("Choose a matter"), "{html}");
        assert!(!html.contains("Cancelled synthetic call"), "{html}");
        // The hearing and the meeting overlap, so each takes half the column; the later call has it to itself.
        assert_eq!(html.matches("width:calc(50% - 4px)").count(), 2, "{html}");
        assert!(html.contains("width:calc(100% - 4px)"), "{html}");
        assert!(html.contains("data-resize=\"true\""), "{html}");
        assert!(html.contains("data-minutes=\"60\""), "{html}");
        // Outside the working hours, an item sits in the all-day row.
        let all_day = html.split("class=\"allday\"").nth(1).unwrap();
        assert!(all_day.contains("Evening synthetic call"), "{html}");
        assert!(
            html.contains("Previous") && html.contains("day=2026-11-28"),
            "{html}"
        );
        assert!(html.contains("day=2026-11-30"), "{html}");
    }

    #[test]
    fn week_and_agenda_views_name_their_span_and_how_far_off_each_day_is() {
        let mut view = super::super::tests::sample_agenda();
        let today = view.today;
        view.entries = [-3i64, -1, 0, 1, 4]
            .into_iter()
            .map(|offset| {
                let day = today + chrono::Duration::days(offset);
                timed(
                    &format!("Synthetic item {offset}"),
                    "Task",
                    day,
                    "08:00",
                    "Leo Aries",
                )
            })
            .collect();
        view.filters.mode = Some("week".into());
        let week = dioxus_ssr::render_element(calendar(&view));
        assert!(week.contains("Nov 29 – Dec 5, 2026"), "{week}");
        assert!(
            week.contains("day=2026-11-22") && week.contains("day=2026-12-06"),
            "{week}"
        );
        view.filters.day = NaiveDate::from_ymd_opt(2026, 11, 18);
        let same_month = dioxus_ssr::render_element(calendar(&view));
        assert!(same_month.contains("Nov 15 – 21, 2026"), "{same_month}");

        view.filters.mode = Some("agenda".into());
        view.filters.day = today.checked_sub_days(Days::new(3));
        let agenda = dioxus_ssr::render_element(calendar(&view));
        for label in ["3 days ago", "Yesterday", "Today", "Tomorrow", "In 4 days"] {
            assert!(agenda.contains(label), "{label}: {agenda}");
        }
        view.filters.day = NaiveDate::from_ymd_opt(2027, 6, 1);
        let empty = dioxus_ssr::render_element(calendar(&view));
        assert!(
            empty.contains("Nothing in the 45 days from June 1."),
            "{empty}"
        );
        assert!(empty.contains("June 2027"), "{empty}");
    }

    #[test]
    fn a_crowded_day_shows_three_chips_and_links_to_the_rest() {
        let mut view = super::super::tests::sample_agenda();
        let today = view.today;
        view.entries = (0..5)
            .map(|n| {
                timed(
                    &format!("Crowded item {n}"),
                    "Meeting",
                    today,
                    &format!("0{n}:15"),
                    "Leo Aries",
                )
            })
            .collect();
        view.filters.mode = None;
        let month = dioxus_ssr::render_element(calendar(&view));
        assert!(month.contains("+2 more"), "{month}");
        assert!(
            month.contains("12:15am") || month.contains("1:15am"),
            "{month}"
        );
        view.filters.mode = Some("week".into());
        let week = dioxus_ssr::render_element(calendar(&view));
        assert!(week.contains("+1 more"), "{week}");
    }

    #[test]
    fn toggling_twice_restores_the_set() {
        let set: BTreeSet<String> = BTreeSet::new();
        assert_eq!(toggled(&toggled(&set, "task"), "task"), set);
    }
}
