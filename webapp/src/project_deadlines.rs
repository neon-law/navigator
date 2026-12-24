//! The matter page's Deadlines panel — open Project Deadlines, soonest first,
//! with completed and cancelled rows in a collapsed past section.
//!
//! The rows are a view of `project_deadlines`; nothing here derives a date.
//! The firm lens sees every open row. The client lens sees only a row that
//! carries a client lead time, because an unset client lead means the client
//! is never warned about that date — the panel follows the same rule rather
//! than inventing a visibility flag of its own.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One deadline as the panel renders it. Every field is display-ready, so
/// the wasm client build never needs the `store` row or a date library.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadlineRow {
    pub id: String,
    #[serde(default)]
    pub hearing_href: Option<String>,
    /// What is due; empty for a row recorded without a title.
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The e-filing system, filing code, and court-filing skill, joined; empty without a filing record.
    #[serde(default)]
    pub filing: String,
    #[serde(default)]
    pub visibility: String,
    /// The stored due instant with weekday and its original offset.
    pub due: String,
    /// Whose date it is, in plain words.
    pub role: String,
    /// What kind of date it is, in plain words; empty on a row recorded
    /// before categories existed.
    pub category: String,
    /// The full citation, left empty when the row has no citation.
    pub authority: String,
    /// Short text shown before the citation is expanded.
    pub authority_preview: String,
    /// Why the date binds, as a chip label.
    pub authority_kind: String,
    /// Stored status: `open`, `complete`, or `cancelled`.
    pub status: String,
    /// `Overdue`, `Due soon`, `Upcoming`, `Complete`, or `Cancelled`.
    pub state: String,
    pub overdue: bool,
    /// The due day as `yyyy-mm-dd` (the civil date, or the instant's date in its own offset); empty when unknown.
    #[serde(default)]
    pub date: String,
    /// The time of day, `HH:MM`, on the deadline's own clock, for a deadline with a cutoff or a timed appearance;
    /// empty for an all-day date.
    #[serde(default)]
    pub time: String,
    /// The zone `time` reads in, abbreviated (`PT`); empty for an all-day date.
    #[serde(default)]
    pub zone: String,
    /// The same moment on the Firm's New York clock (`1 PM ET`, with the day when it differs); empty when `zone` is
    /// already Eastern or the date is all day.
    #[serde(default)]
    pub firm_time: String,
}

/// A row's time of day as the matter's lists show it, always with its zone: `10 AM PT (1 PM ET)`; empty for an
/// all-day date.
#[must_use]
pub fn when_label(row: &DeadlineRow) -> String {
    clock_label(&row.time, &row.zone, &row.firm_time)
}

/// `10 AM PT (1 PM ET)` from `10:00`, `PT` and `1 PM ET`; empty without a time.
fn clock_label(time: &str, zone: &str, firm_time: &str) -> String {
    let time = crate::matter_redesign::time_label(time);
    match (time.is_empty(), zone.is_empty(), firm_time.is_empty()) {
        (true, _, _) => String::new(),
        (false, true, _) => time,
        (false, false, true) => format!("{time} {zone}"),
        (false, false, false) => format!("{time} {zone} ({firm_time})"),
    }
}

/// A local moment as the lists show it, always with its zone: `10 AM PT (1 PM ET)`.
#[cfg(feature = "server")]
#[must_use]
pub fn moment_label(local: chrono::DateTime<store::projects::CalendarZone>) -> String {
    let When {
        time,
        zone,
        firm_time,
        ..
    } = timed(local);
    clock_label(&time, &zone, &firm_time)
}

/// What follows a local time to name its zone: `PT (1 PM ET)`, or `ET` on the Firm's own clock.
#[cfg(feature = "server")]
#[must_use]
pub fn zone_suffix(local: chrono::DateTime<store::projects::CalendarZone>) -> String {
    let When {
        zone, firm_time, ..
    } = timed(local);
    if firm_time.is_empty() {
        zone
    } else {
        format!("{zone} ({firm_time})")
    }
}

/// The panel heading.
pub const HEADING: &str = "Deadlines";

/// What the panel says when no open deadline is visible to this viewer.
pub const EMPTY_MESSAGE: &str = "No open deadlines on this project.";

/// Open and historical rows after applying the viewer's visibility lens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeadlineGroups {
    pub open: Vec<DeadlineRow>,
    pub past: Vec<DeadlineRow>,
}

/// The open deadlines `rows` a viewer may see, soonest first.
///
/// `client_lens` keeps only the rows with a client lead time, and measures
/// "due soon" against that lead; the firm measures it against the internal
/// lead. A complete or cancelled row is history, not a deadline to meet, so it
/// drops out. A row whose stored instant does not parse is still shown, never
/// silently hidden, and is never called overdue.
#[cfg(feature = "server")]
#[must_use]
pub fn deadline_rows(
    rows: &[store::project_deadlines::Deadline],
    now: chrono::DateTime<chrono::Utc>,
    client_lens: bool,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
) -> Vec<DeadlineRow> {
    deadline_groups(rows, now, client_lens, clocks).open
}

/// When a row falls: its day (`YYYY-MM-DD`), time of day (`HH:MM`), that time's zone in words, and the same moment
/// on the Firm's clock. All but the day are empty for an all-day date.
#[cfg(feature = "server")]
#[derive(Default)]
struct When {
    date: String,
    time: String,
    zone: String,
    firm_time: String,
}

/// When a moment on a matter's clock falls, with the same moment on the Firm's clock when the zones differ.
#[cfg(feature = "server")]
fn timed(local: chrono::DateTime<store::projects::CalendarZone>) -> When {
    let firm = local.with_timezone(&store::projects::FIRM_CLOCK);
    let firm_zone = model::project_deadlines::zone_abbreviation(&firm);
    let zone = model::project_deadlines::zone_abbreviation(&local);
    let firm_time = if zone == firm_zone {
        String::new()
    } else {
        let time = crate::matter_redesign::time_label(&firm.format("%H:%M").to_string());
        if firm.date_naive() == local.date_naive() {
            format!("{time} {firm_zone}")
        } else {
            format!("{time} {firm_zone}, {}", firm.format("%a, %b %-d"))
        }
    };
    When {
        date: local.format("%Y-%m-%d").to_string(),
        time: local.format("%H:%M").to_string(),
        zone,
        firm_time,
    }
}

/// A dated deadline's cutoff on its own clock; `None` when it runs all day.
#[cfg(feature = "server")]
fn cutoff(
    on: &store::project_deadlines::DueOn,
) -> Option<chrono::DateTime<store::projects::CalendarZone>> {
    use chrono::TimeZone;
    on.timezone
        .from_local_datetime(&on.date.and_time(on.cutoff?))
        .earliest()
}

/// `local` on the clock a page shows, unless that clock is already on another day: a row never leaves its own date.
#[cfg(feature = "server")]
fn on_shown_clock(
    local: chrono::DateTime<store::projects::CalendarZone>,
    shown: Option<store::projects::CalendarZone>,
) -> chrono::DateTime<store::projects::CalendarZone> {
    shown
        .map(|zone| local.with_timezone(&zone))
        .filter(|there| there.date_naive() == local.date_naive())
        .unwrap_or(local)
}

/// The moment a timed deadline falls, on the clock a page shows it in: a dated one's cutoff, else the stored instant,
/// which is UTC and is never read in the offset it was loaded with. `None` all day, or for an instant without clocks.
#[cfg(feature = "server")]
#[must_use]
pub fn local_moment(
    row: &store::project_deadlines::Deadline,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
) -> Option<chrono::DateTime<store::projects::CalendarZone>> {
    let local = match &row.due_on {
        Some(on) => cutoff(on)?,
        None => chrono::DateTime::parse_from_rfc3339(&row.due_at)
            .ok()?
            .with_timezone(&clocks?.calendar()),
    };
    Some(on_shown_clock(
        local,
        clocks.map(|clocks| clocks.shown(row)),
    ))
}

/// When a deadline falls, from its [`local_moment`]; an all-day one has only its civil date.
#[cfg(feature = "server")]
fn when(
    due_on: Option<&store::project_deadlines::DueOn>,
    due_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    local: Option<chrono::DateTime<store::projects::CalendarZone>>,
) -> When {
    match (local, due_on, due_at) {
        (Some(local), _, _) => timed(local),
        (None, Some(on), _) => When {
            date: on.date.format("%Y-%m-%d").to_string(),
            ..When::default()
        },
        (None, None, Some(at)) => When {
            date: at.format("%Y-%m-%d").to_string(),
            time: at.format("%H:%M").to_string(),
            zone: format!("UTC{}", at.format("%:z")),
            firm_time: String::new(),
        },
        (None, None, None) => When::default(),
    }
}

/// The due date in words, with New York's time beside another zone's: the [`local_moment`], else the civil date, else
/// the stored text.
#[cfg(feature = "server")]
fn due_label(
    row: &store::project_deadlines::Deadline,
    due_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    local: Option<chrono::DateTime<store::projects::CalendarZone>>,
) -> String {
    match (local, &row.due_on, due_at) {
        (Some(local), _, _) => {
            let label = model::project_deadlines::readable_instant(
                local.fixed_offset(),
                Some(local.timezone()),
            );
            let firm_time = timed(local).firm_time;
            if firm_time.is_empty() {
                label
            } else {
                format!("{label} ({firm_time})")
            }
        }
        (None, Some(on), _) => on.display_date(),
        (None, None, Some(due)) => model::project_deadlines::readable_instant(due, None),
        (None, None, None) => row.due_at.clone(),
    }
}

/// The filing record as one line: system, then filing code, then court skill.
#[cfg(feature = "server")]
fn filing_label(filing: &store::project_deadlines::FilingRecord) -> String {
    [
        Some(filing.efiling_system.as_str()),
        filing.filing_code.as_deref(),
        filing.court_skill.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// The open and historical Project Deadlines visible through one lens.
///
/// Client visibility is applied before status grouping so neither open nor
/// historical internal rows can reach a client panel. A row's day is the matter
/// calendar's; its time reads on the court's clock with New York's beside it.
#[cfg(feature = "server")]
#[must_use]
pub fn deadline_groups(
    rows: &[store::project_deadlines::Deadline],
    now: chrono::DateTime<chrono::Utc>,
    client_lens: bool,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
) -> DeadlineGroups {
    use chrono::DateTime;

    let mut visible: Vec<(Option<DateTime<chrono::FixedOffset>>, DeadlineRow)> = rows
        .iter()
        .filter(|row| !client_lens || row.client_lead_days.is_some())
        .map(|row| {
            let due_at = DateTime::parse_from_rfc3339(&row.due_at).ok();
            let lead_days = if client_lens {
                row.client_lead_days
            } else {
                row.internal_lead_days
            };
            let open = row.status == store::project_deadlines::STATUS_OPEN;
            let overdue = open && due_at.is_some_and(|due| due < now);
            let due_soon = open
                && !overdue
                && due_at
                    .zip(lead_days)
                    .is_some_and(|(due, days)| due - chrono::Duration::days(days) <= now);
            let state = if overdue {
                "Overdue"
            } else if due_soon {
                "Due soon"
            } else if row.status == store::project_deadlines::STATUS_COMPLETE {
                "Complete"
            } else if row.status == store::project_deadlines::STATUS_CANCELLED {
                "Cancelled"
            } else {
                "Upcoming"
            };
            let local = local_moment(row, clocks);
            let due = due_label(row, due_at, local);
            let When {
                date,
                time,
                zone: time_zone,
                firm_time,
            } = when(row.due_on.as_ref(), due_at, local);
            let authority = row.authority.clone();
            let authority_kind = authority_kind_label(&row.authority_kind).to_string();
            let authority_preview = if authority.trim().is_empty() {
                authority_kind.clone()
            } else {
                let mut preview: String = authority.chars().take(120).collect();
                if authority.chars().count() > 120 {
                    preview.push('…');
                }
                preview
            };
            (
                due_at,
                DeadlineRow {
                    id: row.id.to_string(),
                    hearing_href: (row.is_court_hearing() && row.due_on.is_none())
                        .then(|| model::hearing_coverage::hearing_href(row.id)),
                    title: row.title.clone().unwrap_or_default(),
                    description: row.description.clone().unwrap_or_default(),
                    filing: row.filing.as_ref().map_or_else(String::new, filing_label),
                    visibility: if row.client_lead_days.is_some() {
                        "Client"
                    } else {
                        "Internal"
                    }
                    .to_string(),
                    due,
                    role: role_label(&row.calendar_role).to_string(),
                    category: category_label(row.category.as_deref().unwrap_or_default())
                        .to_string(),
                    authority,
                    authority_preview,
                    authority_kind,
                    status: row.status.clone(),
                    state: state.to_string(),
                    overdue,
                    date,
                    time,
                    zone: time_zone,
                    firm_time,
                },
            )
        })
        .collect();
    // `None` sorts first.
    visible.sort_by_key(|(due, _)| *due);
    let (mut open, mut past) = (Vec::new(), Vec::new());
    for (_, row) in visible {
        if row.status == store::project_deadlines::STATUS_OPEN {
            open.push(row);
        } else {
            past.push(row);
        }
    }
    DeadlineGroups { open, past }
}

/// `calendar_role` in plain words.
#[must_use]
pub fn role_label(calendar_role: &str) -> &'static str {
    match calendar_role {
        "firm" => "Our deadline",
        "opponent" => "Other side's deadline",
        "hearing" => "Hearing",
        _ => "Deadline",
    }
}

/// `category` in plain words. A row recorded without a category — the
/// historical shape — carries none, and an unknown value names itself.
#[must_use]
pub fn category_label(category: &str) -> &'static str {
    match category {
        "court" => "Court",
        "hearing" => "Hearing",
        "status_conference" => "Status conference",
        "trial_day" => "Trial day",
        "deposition" => "Deposition",
        "conference" => "Conference",
        "consult" => "Consult",
        "call" => "Call",
        "discovery" => "Discovery",
        "internal" => "Internal",
        "tickler" => "Tickler",
        "" => "",
        _ => "Uncategorized",
    }
}

/// `authority_kind` in plain words, for a row recorded without a citation.
#[must_use]
pub fn authority_kind_label(authority_kind: &str) -> &'static str {
    match authority_kind {
        "statute" => "Statute",
        "court_rule" => "Court rule",
        "case_law" => "Case law",
        "court_order" => "Court order",
        "court_setting" => "Court setting",
        "contract" => "Contract",
        "internal" => "Internal target",
        _ => "Unstated authority",
    }
}

/// The panel: open deadlines with overdue rows marked and a collapsed history
/// of completed or cancelled deadlines.
#[component]
pub fn ProjectDeadlinesPanel(
    section_class: String,
    rows: Vec<DeadlineRow>,
    past: Vec<DeadlineRow>,
) -> Element {
    let overdue = rows.iter().filter(|row| row.overdue).count();
    rsx! {
        section { class: "{section_class} project-deadlines", id: "deadlines",
            h2 { "{HEADING}" }
            if overdue > 0 {
                p { class: "project-deadlines__alert", role: "alert",
                    if overdue == 1 {
                        "1 deadline is overdue."
                    } else {
                        "{overdue} deadlines are overdue."
                    }
                }
            }
            div { class: "nav-table-wrap",
                table { class: "nav-table",
                    thead {
                        tr {
                            th { scope: "col", "Due" }
                            th { scope: "col", "Deadline" }
                            th { scope: "col", "Authority" }
                            th { scope: "col", "Category" }
                            th { scope: "col", "Status" }
                        }
                    }
                    tbody {
                        if rows.is_empty() {
                            tr {
                                td { colspan: "5", class: "nav-muted", "{EMPTY_MESSAGE}" }
                            }
                        } else {
                            for row in rows.iter() {
                                tr {
                                    key: "{row.id}",
                                    class: if row.overdue { "project-deadlines__row project-deadlines__row--overdue" } else { "project-deadlines__row" },
                                    id: "deadline-{row.id}",
                                    "data-deadline": "{row.id}",
                                    td { "{row.due}" }
                                    td {
                                        if let Some(href) = &row.hearing_href {
                                            a { href, class: "project-deadlines__title", {if row.title.is_empty() { "Hearing" } else { &row.title }} }
                                        } else if !row.title.is_empty() {
                                            strong { class: "project-deadlines__title", "{row.title} " }
                                        }
                                        span { class: "project-deadlines__chip project-deadlines__chip--role status-chip", "{row.role}" }
                                        span { class: "status-chip", "{row.visibility}" }
                                        if !row.description.is_empty() { p { "{row.description}" } }
                                        if !row.filing.is_empty() { p { class: "project-deadlines__filing", "Filing: {row.filing}" } }
                                    }
                                    td {
                                        span { class: "project-deadlines__chip project-deadlines__chip--authority status-chip", "{row.authority_kind}" }
                                        if !row.authority.is_empty() {
                                            details { class: "project-deadlines__authority",
                                                summary { "{row.authority_preview}" }
                                                p { "{row.authority}" }
                                            }
                                        }
                                    }
                                    td {
                                        if !row.category.is_empty() {
                                            span { class: "project-deadlines__chip project-deadlines__chip--category status-chip", "{row.category}" }
                                        }
                                    }
                                    td {
                                        span {
                                            class: if row.overdue { "status-chip status-chip--due project-deadlines__state--overdue" } else if row.state == "Due soon" { "status-chip status-chip--due" } else { "status-chip" },
                                            "{row.state}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !past.is_empty() {
                details { class: "project-deadlines__past",
                    summary { "Past ({past.len()})" }
                    div { class: "nav-table-wrap",
                        table { class: "nav-table",
                            thead { tr {
                                th { scope: "col", "Due" }
                                th { scope: "col", "Deadline" }
                                th { scope: "col", "Authority" }
                                th { scope: "col", "Category" }
                                th { scope: "col", "Status" }
                            } }
                            tbody {
                                for row in past.iter() {
                                    tr {
                                        key: "past-{row.id}",
                                        id: "deadline-{row.id}",
                                        "data-deadline": "{row.id}",
                                        td { "{row.due}" }
                                        td {
                                            if let Some(href) = &row.hearing_href {
                                                a { href, class: "project-deadlines__title", {if row.title.is_empty() { "Hearing" } else { &row.title }} }
                                            } else if !row.title.is_empty() {
                                                strong { class: "project-deadlines__title", "{row.title} " }
                                            }
                                            span { class: "project-deadlines__chip project-deadlines__chip--role status-chip", "{row.role}" }
                                        span { class: "status-chip", "{row.visibility}" }
                                        if !row.description.is_empty() { p { "{row.description}" } }
                                        if !row.filing.is_empty() { p { class: "project-deadlines__filing", "Filing: {row.filing}" } }
                                        }
                                        td {
                                            span { class: "project-deadlines__chip project-deadlines__chip--authority status-chip", "{row.authority_kind}" }
                                            if !row.authority.is_empty() {
                                                details { class: "project-deadlines__authority",
                                                    summary { "{row.authority_preview}" }
                                                    p { "{row.authority}" }
                                                }
                                            }
                                        }
                                        td {
                                            if !row.category.is_empty() {
                                                span { class: "project-deadlines__chip project-deadlines__chip--category status-chip", "{row.category}" }
                                            }
                                        }
                                        td { "{row.state}" }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(rows: Vec<DeadlineRow>) -> String {
        dioxus_ssr::render_element(rsx! {
            ProjectDeadlinesPanel {
                section_class: "lawyer-detail__section".to_string(),
                rows,
                past: Vec::new(),
            }
        })
    }

    fn row(id: &str, state: &str, overdue: bool) -> DeadlineRow {
        DeadlineRow {
            id: id.to_string(),
            title: String::new(),
            description: "Synthetic description".to_string(),
            visibility: "Internal".to_string(),
            due: "2026-11-02 17:00 -08:00".to_string(),
            role: "Our deadline".to_string(),
            category: "Court".to_string(),
            authority: "Order setting briefing schedule".to_string(),
            authority_preview: "Order setting briefing schedule".to_string(),
            authority_kind: "Court order".to_string(),
            status: "open".to_string(),
            state: state.to_string(),
            overdue,
            ..Default::default()
        }
    }

    fn panel_with_past(rows: Vec<DeadlineRow>, past: Vec<DeadlineRow>) -> String {
        dioxus_ssr::render_element(rsx! {
            ProjectDeadlinesPanel {
                section_class: "lawyer-detail__section".to_string(),
                rows,
                past,
            }
        })
    }

    #[test]
    fn the_panel_shows_a_title_only_when_the_row_has_one() {
        let mut titled = row("a", "Upcoming", false);
        titled.title = "Answer to the complaint".to_string();
        let html = panel(vec![titled, row("b", "Upcoming", false)]);
        assert_eq!(
            html.matches("project-deadlines__title").count(),
            1,
            "{html}"
        );
        assert!(html.contains("Answer to the complaint"), "{html}");
    }

    #[test]
    fn panel_renders_a_category_chip_only_when_the_row_has_one() {
        let mut categorized = row("a", "Upcoming", false);
        categorized.category = "Discovery".to_string();
        let html = panel(vec![categorized]);
        assert!(html.contains("project-deadlines__chip--category"), "{html}");
        assert!(html.contains(">Discovery<"), "{html}");
        let mut uncategorized = row("b", "Upcoming", false);
        uncategorized.category = String::new();
        let html = panel(vec![uncategorized]);
        assert!(
            !html.contains("project-deadlines__chip--category"),
            "{html}"
        );
    }

    #[test]
    fn category_labels_cover_every_closed_vocabulary_value() {
        for (category, label) in [
            ("court", "Court"),
            ("hearing", "Hearing"),
            ("discovery", "Discovery"),
            ("internal", "Internal"),
        ] {
            assert_eq!(category_label(category), label);
        }
        assert_eq!(category_label(""), "");
        assert_eq!(category_label("filing"), "Uncategorized");
    }

    #[test]
    fn an_empty_panel_says_none_are_open() {
        let html = panel(Vec::new());
        assert!(html.contains(HEADING), "{html}");
        assert!(html.contains(EMPTY_MESSAGE), "{html}");
        assert!(html.contains("colspan=\"5\""), "{html}");
        assert!(!html.contains("role=\"alert\""), "{html}");
    }

    #[test]
    fn an_overdue_row_is_marked_and_announced() {
        let html = panel(vec![row("a", "Overdue", true), row("b", "Upcoming", false)]);
        assert!(html.contains("project-deadlines__row--overdue"), "{html}");
        assert!(html.contains("1 deadline is overdue."), "{html}");
        assert_eq!(html.matches("data-deadline=").count(), 2, "{html}");
        assert!(html.contains("Order setting briefing schedule"), "{html}");
    }

    #[test]
    fn two_overdue_rows_are_counted() {
        let html = panel(vec![row("a", "Overdue", true), row("b", "Overdue", true)]);
        assert!(html.contains("2 deadlines are overdue."), "{html}");
    }

    #[test]
    fn panel_renders_role_and_authority_chips_with_expandable_authority() {
        let html = panel_with_past(vec![row("a", "Upcoming", false)], Vec::new());

        assert!(html.contains("project-deadlines__chip--role"), "{html}");
        assert!(
            html.contains("project-deadlines__chip--authority"),
            "{html}"
        );
        assert!(
            html.contains("<details class=\"project-deadlines__authority\">"),
            "{html}"
        );
        assert!(html.contains("Order setting briefing schedule"), "{html}");
    }

    #[test]
    fn panel_collapses_completed_and_cancelled_rows_in_the_past_section() {
        let mut complete = row("complete", "Complete", false);
        complete.status = "complete".to_string();
        let mut cancelled = row("cancelled", "Cancelled", false);
        cancelled.status = "cancelled".to_string();
        let html = panel_with_past(Vec::new(), vec![complete, cancelled]);

        assert!(
            html.contains("<details class=\"project-deadlines__past\">"),
            "{html}"
        );
        assert!(html.contains("Past (2)"), "{html}");
        assert!(html.contains("data-deadline=\"complete\""), "{html}");
        assert!(html.contains("data-deadline=\"cancelled\""), "{html}");
        assert!(!html.contains("project-deadlines__past\" open"), "{html}");
    }

    #[test]
    fn labels_cover_every_closed_vocabulary_value() {
        for (role, label) in [
            ("firm", "Our deadline"),
            ("opponent", "Other side's deadline"),
            ("hearing", "Hearing"),
        ] {
            assert_eq!(role_label(role), label);
        }
        for kind in [
            "statute",
            "court_rule",
            "court_order",
            "contract",
            "internal",
        ] {
            assert_ne!(authority_kind_label(kind), "Unstated authority", "{kind}");
        }
    }

    #[cfg(feature = "server")]
    mod rows {
        use super::super::{deadline_groups, deadline_rows};
        use store::project_deadlines::Deadline;
        use uuid::Uuid;

        fn deadline(due_at: &str, status: &str, client_lead: Option<i64>) -> Deadline {
            Deadline {
                id: Uuid::new_v4(),
                project_id: Uuid::nil(),
                title: None,
                description: None,
                hearing: None,
                effort_minutes: 0,
                effort_source: None,
                due_on: None,
                due_at: due_at.to_string(),
                authority_kind: "court_order".to_string(),
                authority: String::new(),
                source: "lawyer".to_string(),
                source_document_id: None,
                owner_person_id: None,
                status: status.to_string(),
                calendar_role: "firm".to_string(),
                category: Some("court".to_string()),
                internal_lead_days: Some(7),
                client_lead_days: client_lead,
                replay_key: None,
                inserted_at: String::new(),
                updated_at: String::new(),
                calendar_sequence: None,
                calendar_review_pending: false,
                satisfied_by_efiling_id: None,
                filing: None,
            }
        }

        fn now() -> chrono::DateTime<chrono::Utc> {
            "2026-10-20T12:00:00Z".parse().unwrap()
        }

        #[test]
        fn open_rows_sort_soonest_first_with_overdue_and_due_soon_marked() {
            let rows = deadline_rows(
                &[
                    deadline("2026-12-01T17:00:00-08:00", "open", None),
                    deadline("2026-10-01T17:00:00-07:00", "open", None),
                    deadline("2026-10-24T17:00:00-07:00", "open", None),
                    deadline("2026-09-01T17:00:00-07:00", "complete", None),
                    deadline("2026-09-02T17:00:00-07:00", "cancelled", None),
                ],
                now(),
                false,
                Some(&store::deadline_clocks::DeadlineClocks::calendar_only(
                    "America/Los_Angeles".parse().unwrap(),
                )),
            );
            let states: Vec<_> = rows.iter().map(|r| r.state.as_str()).collect();
            assert_eq!(states, ["Overdue", "Due soon", "Upcoming"]);
            assert!(rows[0].overdue);
            assert_eq!(
                rows[0].due,
                "Thursday, October 1, 2026 at 5 p.m. Pacific Time (8 PM ET)"
            );
            assert_eq!(rows[0].authority_kind, "Court order");
            assert!(rows[0].filing.is_empty());
        }

        #[test]
        fn a_timed_court_hearing_links_to_its_page() {
            let mut hearing = deadline("2026-12-01T17:00:00-08:00", "open", None);
            hearing.calendar_role = "hearing".into();
            hearing.category = Some("hearing".into());
            let rows = deadline_rows(&[hearing.clone()], now(), false, None);
            assert_eq!(
                rows[0].hearing_href,
                Some(model::hearing_coverage::hearing_href(hearing.id))
            );
        }

        #[test]
        fn a_filing_record_reads_as_system_code_and_skill() {
            let mut row = deadline("2026-10-24T17:00:00-07:00", "open", None);
            row.filing = Some(store::project_deadlines::FilingRecord {
                efiling_system: "efilenv".into(),
                filing_code: Some("MOT".into()),
                court_skill: Some("clark-county-nv-efiling".into()),
            });
            let rows = deadline_rows(&[row], now(), false, None);
            assert_eq!(rows[0].filing, "efilenv · MOT · clark-county-nv-efiling");
        }

        #[test]
        fn the_client_lens_shows_only_rows_with_a_client_lead() {
            let rows = deadline_rows(
                &[
                    deadline("2026-10-24T17:00:00-07:00", "open", None),
                    deadline("2026-10-24T17:00:00-07:00", "open", Some(3)),
                ],
                now(),
                true,
                None,
            );
            assert_eq!(rows.len(), 1);
            // Four days out with a three-day client lead: not yet due soon.
            assert_eq!(rows[0].state, "Upcoming");
        }

        #[test]
        fn client_lens_filters_internal_rows_before_open_and_past_grouping() {
            let groups = deadline_groups(
                &[
                    deadline("2026-10-24T17:00:00-07:00", "open", None),
                    deadline("2026-09-01T17:00:00-07:00", "complete", None),
                    deadline("2026-10-24T17:00:00-07:00", "open", Some(3)),
                    deadline("2026-09-02T17:00:00-07:00", "cancelled", Some(3)),
                ],
                now(),
                true,
                None,
            );

            assert_eq!(groups.open.len(), 1);
            assert_eq!(groups.past.len(), 1);
            assert_eq!(groups.open[0].status, "open");
            assert_eq!(groups.past[0].status, "cancelled");
        }

        #[test]
        fn completed_and_cancelled_rows_are_past_and_never_overdue() {
            let groups = deadline_groups(
                &[
                    deadline("2026-09-01T17:00:00-07:00", "complete", None),
                    deadline("2026-09-02T17:00:00-07:00", "cancelled", None),
                ],
                now(),
                false,
                None,
            );

            assert!(groups.open.is_empty());
            assert_eq!(
                groups
                    .past
                    .iter()
                    .map(|row| row.state.as_str())
                    .collect::<Vec<_>>(),
                ["Complete", "Cancelled"]
            );
            assert!(groups.past.iter().all(|row| !row.overdue));
        }

        #[test]
        fn long_authorities_have_a_bounded_preview_and_keep_the_full_text() {
            let citation = "A".repeat(140);
            let mut row = deadline("2026-12-01T17:00:00-08:00", "open", None);
            row.authority = citation.clone();
            let groups = deadline_groups(&[row], now(), false, None);

            assert_eq!(groups.open[0].authority_preview.chars().count(), 121);
            assert!(groups.open[0].authority_preview.ends_with('…'));
            assert_eq!(groups.open[0].authority, citation);
        }

        #[test]
        fn a_title_reaches_the_row_and_a_missing_one_is_empty() {
            let mut titled = deadline("2026-12-01T17:00:00-08:00", "open", None);
            titled.title = Some("Answer to the complaint".to_string());
            let plain = deadline("2026-12-02T17:00:00-08:00", "open", None);
            let rows = deadline_rows(&[titled, plain], now(), false, None);
            assert_eq!(rows[0].title, "Answer to the complaint");
            assert_eq!(rows[1].title, "");
        }

        /// A hearing is stored as a UTC instant; the row reads it on the matter's clock, never in UTC.
        #[test]
        fn a_utc_instant_reads_on_the_matter_clock_with_its_zone() {
            let clocks = store::deadline_clocks::DeadlineClocks::calendar_only(
                "America/Los_Angeles".parse().unwrap(),
            );
            let pacific = Some(&clocks);
            let rows = deadline_rows(
                &[deadline("2026-12-22T18:00:00Z", "open", None)],
                now(),
                false,
                pacific,
            );
            assert_eq!(
                (
                    rows[0].date.as_str(),
                    rows[0].time.as_str(),
                    rows[0].zone.as_str()
                ),
                ("2026-12-22", "10:00", "PT")
            );
            assert_eq!(
                rows[0].due,
                "Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 PM ET)"
            );
            assert_eq!(super::super::when_label(&rows[0]), "10 AM PT (1 PM ET)");

            // 02:30 UTC on the 23rd is still the evening of the 22nd in Los Angeles.
            let rows = deadline_rows(
                &[deadline("2026-12-23T02:30:00Z", "open", None)],
                now(),
                false,
                pacific,
            );
            assert_eq!(
                (rows[0].date.as_str(), rows[0].time.as_str()),
                ("2026-12-22", "18:30")
            );
            assert_eq!(
                super::super::when_label(&rows[0]),
                "6:30 PM PT (9:30 PM ET)"
            );

            // 11 PM in Los Angeles is already the next day in New York.
            let rows = deadline_rows(
                &[deadline("2026-12-23T07:00:00Z", "open", None)],
                now(),
                false,
                pacific,
            );
            assert_eq!(rows[0].date, "2026-12-22");
            assert_eq!(
                super::super::when_label(&rows[0]),
                "11 PM PT (2 AM ET, Wed, Dec 23)"
            );

            // A dated deadline's cutoff reads on its own zone, with New York's time beside it.
            let mut dated = deadline("2026-12-23T01:00:00Z", "open", None);
            dated.due_on = Some(store::project_deadlines::DueOn {
                date: "2026-12-22".parse().unwrap(),
                timezone: "America/Los_Angeles".parse().unwrap(),
                cutoff: Some("17:00:00".parse().unwrap()),
            });
            let rows = deadline_rows(&[dated], now(), false, pacific);
            assert_eq!(super::super::when_label(&rows[0]), "5 PM PT (8 PM ET)");

            // A matter on New York's clock shows one time.
            let rows = deadline_rows(
                &[deadline("2026-12-22T18:00:00Z", "open", None)],
                now(),
                false,
                Some(&store::deadline_clocks::DeadlineClocks::calendar_only(
                    "America/New_York".parse().unwrap(),
                )),
            );
            assert_eq!(super::super::when_label(&rows[0]), "1 PM ET");
        }

        /// A New York calendar with a California court: the time reads in both zones, on the calendar's own day.
        #[test]
        fn a_california_court_date_on_a_new_york_calendar_reads_in_both_zones() {
            let clocks = store::deadline_clocks::DeadlineClocks::calendar_only(
                "America/New_York".parse().unwrap(),
            );
            let read = |mut row: store::project_deadlines::Deadline| {
                row.hearing = Some(store::project_deadlines::Hearing {
                    timezone: "America/Los_Angeles".parse().ok(),
                    ..Default::default()
                });
                deadline_rows(&[row], now(), false, Some(&clocks)).remove(0)
            };
            let row = read(deadline("2027-01-20T18:15:00Z", "open", None));
            assert_eq!(row.date, "2027-01-20");
            assert_eq!(super::super::when_label(&row), "10:15 AM PT (1:15 PM ET)");
            assert!(
                row.due.ends_with("Pacific Time (1:15 PM ET)"),
                "{}",
                row.due
            );

            // A cutoff recorded in New York reads on the court's clock too.
            let mut dated = deadline("2027-01-08T00:00:00Z", "open", None);
            dated.due_on = Some(store::project_deadlines::DueOn {
                date: "2027-01-07".parse().unwrap(),
                timezone: "America/New_York".parse().unwrap(),
                cutoff: Some("19:00:00".parse().unwrap()),
            });
            let row = read(dated);
            assert_eq!(row.date, "2027-01-07");
            assert_eq!(super::super::when_label(&row), "4 PM PT (7 PM ET)");

            // Midnight in New York is the evening before in Los Angeles; the row keeps the calendar's day and clock.
            let row = read(deadline("2027-01-20T05:30:00Z", "open", None));
            assert_eq!(row.date, "2027-01-20");
            assert_eq!(super::super::when_label(&row), "12:30 AM ET");
        }

        #[test]
        fn an_unparseable_instant_is_shown_and_never_overdue() {
            let rows = deadline_rows(&[deadline("not a date", "open", None)], now(), false, None);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].due, "not a date");
            assert!(!rows[0].overdue);
        }

        #[test]
        fn alaska_hawaii_and_foreign_clocks_name_their_zone() {
            let zone_of = |tz: &str| {
                deadline_rows(
                    &[deadline("2026-12-22T18:00:00Z", "open", None)],
                    now(),
                    false,
                    Some(&store::deadline_clocks::DeadlineClocks::calendar_only(
                        tz.parse().unwrap(),
                    )),
                )[0]
                .zone
                .clone()
            };
            assert_eq!(zone_of("America/Anchorage"), "AKT");
            assert_eq!(zone_of("Pacific/Honolulu"), "HT");
            assert_eq!(zone_of("Europe/London"), "GMT");
        }

        #[test]
        fn an_all_day_date_and_an_unreadable_instant_sort_without_a_clock() {
            let mut civil = deadline("2026-12-22T18:00:00Z", "open", None);
            civil.due_on = Some(store::project_deadlines::DueOn {
                date: chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
                timezone: "America/Los_Angeles"
                    .parse::<store::projects::CalendarZone>()
                    .unwrap(),
                cutoff: None,
            });
            let rows = deadline_rows(
                &[
                    deadline("2026-12-23T18:00:00Z", "open", None),
                    deadline("not a date", "open", None),
                    civil,
                ],
                now(),
                false,
                None,
            );
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].due, "not a date");
            let all_day = rows.iter().find(|row| row.date == "2026-12-24").unwrap();
            assert!(all_day.time.is_empty());
        }
    }

    #[test]
    fn an_unknown_role_or_authority_reads_plainly() {
        assert_eq!(role_label("clerk"), "Deadline");
        assert_eq!(authority_kind_label("rumor"), "Unstated authority");
    }
}
