//! The project calendar — the dated view of matter appearances, shared by the
//! lawyer workbench (`/app/lawyer`, across the caller's visible open matters) and
//! the matter workbench (`/app/projects/{code}`, scoped to one).
//!
//! Rows come from docket appearances: a hearing or trial's current
//! `scheduled_on`, following a continuance chain to the entry no later entry
//! supersedes. A document, a participation, and a notation are not scheduled
//! events. Deadlines stay on their own module — an appearance is a fact the
//! docket records, not a derived obligation.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One sortable column: its `?sort=` key and its header label.
pub type CalendarColumn = (&'static str, &'static str);

/// The lawyer workbench's columns, in render order. Visible open matters share
/// one calendar, so each row identifies the matter and its entity.
pub const WORKBENCH_COLUMNS: &[CalendarColumn] = &[
    ("date", "Date"),
    ("project", "Project"),
    ("entity", "Entity"),
    ("status", "Status"),
];

/// The matter workbench's columns. The matter and its entity are the page
/// itself, so both drop out; what one matter's calendar has to name instead is
/// the event.
pub const MATTER_COLUMNS: &[CalendarColumn] =
    &[("date", "Date"), ("event", "Event"), ("status", "Status")];

/// One appearance the calendar can render.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub date: String,
    /// Machine-sortable date or instant. Compact display dates are ambiguous
    /// across centuries (`3 Nov 99`), so sorting retains the source value.
    pub sort_date: Option<String>,
    pub event: String,
    pub status: String,
    pub project: String,
    pub entity: String,
}

impl CalendarEvent {
    fn cell(&self, column: &str) -> &str {
        match column {
            "date" => &self.date,
            "event" => &self.event,
            "status" => &self.status,
            "project" => &self.project,
            "entity" => &self.entity,
            _ => "",
        }
    }
}

/// The `?sort=`/`?dir=` pair every calendar reads. Both are lenient — an
/// unrecognised value falls back to the default rather than refusing the
/// request, which is why neither page carries a `400`-on-bad-sort pre-handler.
#[derive(serde::Deserialize, Default)]
pub struct CalendarQuery {
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
}

/// Normalise `?sort=` to one of `columns`, defaulting to the first — the
/// leftmost column is the one the calendar is ordered by until asked otherwise.
#[must_use]
pub fn sort_field(raw: Option<&str>, columns: &[CalendarColumn]) -> String {
    let default = columns.first().map_or("date", |(key, _)| *key);
    match raw {
        Some(value) if columns.iter().any(|(key, _)| *key == value) => value.to_string(),
        _ => default.to_string(),
    }
}

/// Normalise `?dir=` to `asc` / `desc`, defaulting to `asc`.
#[must_use]
pub fn sort_dir(raw: Option<&str>) -> String {
    if raw == Some("desc") {
        "desc".to_string()
    } else {
        "asc".to_string()
    }
}

/// Order appearances by the active column. Unknown columns fall back to date.
pub fn sort_events(events: &mut [CalendarEvent], sort: &str, dir: &str) {
    let descending = dir == "desc";
    events.sort_by(|left, right| {
        let left_value = left.cell(sort);
        let right_value = right.cell(sort);
        let ordering = if sort == "date" {
            left.sort_date
                .as_deref()
                .unwrap_or(left_value)
                .cmp(right.sort_date.as_deref().unwrap_or(right_value))
        } else {
            left_value.cmp(right_value)
        };
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
}

/// The calendar: a heading over a table of sortable headers and either the
/// current appearances or one row saying none are scheduled.
///
/// `path` and `query_prefix` build the header links. `query_prefix` is whatever
/// the host page must carry through a re-sort, already `k=v&`-joined and
/// `&`-terminated (the workbench carries its list's status; a matter carries
/// nothing), so re-sorting the calendar never resets its neighbours.
#[component]
pub fn ProjectCalendar(
    section_class: String,
    heading: String,
    empty_message: String,
    columns: Vec<CalendarColumn>,
    path: String,
    query_prefix: String,
    sort: String,
    dir: String,
    events: Vec<CalendarEvent>,
) -> Element {
    let span = columns.len().to_string();
    let mut events = events;
    sort_events(&mut events, &sort, &dir);

    rsx! {
        section { class: "{section_class}",
            h2 { "{heading}" }
            div { class: "nav-table-wrap",
                table { class: "nav-table",
                    thead {
                        tr {
                            for (key , label) in columns.iter() {
                                th { scope: "col",
                                    CalendarSortLink {
                                        label: (*label).to_string(),
                                        field: (*key).to_string(),
                                        path: path.clone(),
                                        query_prefix: query_prefix.clone(),
                                        sort: sort.clone(),
                                        dir: dir.clone(),
                                    }
                                }
                            }
                        }
                    }
                    tbody {
                        if events.is_empty() {
                            tr {
                                td { colspan: "{span}", class: "nav-muted", "{empty_message}" }
                            }
                        } else {
                            for event in events.iter() {
                                tr {
                                    for (key , _) in columns.iter() {
                                        td { "{event.cell(key)}" }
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

/// One calendar header link. Toggles direction on the active column and carries
/// the host page's own query state, so re-sorting the calendar does not reset
/// the controls beside it — they share one query string. Page is intentionally
/// dropped: a new sort starts at page 1.
#[component]
fn CalendarSortLink(
    label: String,
    field: String,
    path: String,
    query_prefix: String,
    sort: String,
    dir: String,
) -> Element {
    let is_current = sort == field;
    let next_dir = if is_current && dir == "asc" {
        "desc"
    } else {
        "asc"
    };
    let marker = if is_current {
        format!(" ({dir})")
    } else {
        String::new()
    };
    let href = format!("{path}?{query_prefix}sort={field}&dir={next_dir}");

    rsx! {
        a { href: "{href}", "{label}{marker}" }
    }
}

/// The Project Calendar's events for the next 30 days, read on the server
/// through the same authorized read as `POST /app/api/calendars/events`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScheduledEvents {
    Listed(Vec<ScheduledEvent>),
    /// The calendar is recorded but could not be read.
    Unavailable,
}

/// One Project Calendar event as the matter's Calendar tab shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledEvent {
    /// The event's own start, as Google Calendar returned it.
    pub datetime: String,
    pub when: String,
    pub summary: String,
}

/// The server-side Project Calendar read. `portal` supplies it as a request
/// extension, because only `portal` holds the Firm's calendar credentials.
/// `None` means the reader may not see this Project's calendar, or it has none.
#[cfg(feature = "server")]
pub struct ScheduledEventsReader {
    #[allow(clippy::type_complexity)]
    pub read: Box<
        dyn Fn(
                Option<uuid::Uuid>,
                store::persons::Role,
                String,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Option<Result<Vec<cloud::ProjectCalendarEvent>, ()>>,
                        > + Send,
                >,
            > + Send
            + Sync,
    >,
}

/// Shape the events the reader returned for display, each on the zone `zone` names for the Deadline it mirrors (or
/// for no Deadline) with New York's time beside it.
#[cfg(feature = "server")]
#[must_use]
pub fn scheduled_events(
    read: Result<Vec<cloud::ProjectCalendarEvent>, ()>,
    zone: impl Fn(Option<uuid::Uuid>) -> store::projects::CalendarZone,
) -> ScheduledEvents {
    let Ok(events) = read else {
        return ScheduledEvents::Unavailable;
    };
    ScheduledEvents::Listed(
        events
            .into_iter()
            .filter_map(|event| {
                let deadline = event
                    .private_property(store::deadline_calendar::DEADLINE_ID_KEY)
                    .and_then(|id| id.parse().ok());
                let (datetime, when) = match (event.start.date_time, event.start.date) {
                    (Some(at), _) => {
                        let when = chrono::DateTime::parse_from_rfc3339(&at).map_or_else(
                            |_| at.clone(),
                            |parsed| {
                                let local = parsed.with_timezone(&zone(deadline));
                                format!(
                                    "{}, {}",
                                    local.format("%a, %b %-d, %Y"),
                                    crate::project_deadlines::moment_label(local)
                                )
                            },
                        );
                        (at, when)
                    }
                    (None, Some(day)) => {
                        let when = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").map_or_else(
                            |_| day.clone(),
                            |d| d.format("%a, %b %-d, %Y").to_string(),
                        );
                        (day, when)
                    }
                    (None, None) => return None,
                };
                Some(ScheduledEvent {
                    datetime,
                    when,
                    summary: event.summary.unwrap_or_else(|| "Calendar event".into()),
                })
            })
            .collect(),
    )
}

/// The Calendar tab's list of Project Calendar events, rendered on the server.
#[component]
pub fn ScheduledEventsList(events: ScheduledEvents, calendar_url: Option<String>) -> Element {
    rsx! {
        section { class: "lawyer-detail__section", "aria-labelledby": "scheduled-events-heading",
            h2 { id: "scheduled-events-heading", "Scheduled events · next 30 days" }
            if let Some(url) = calendar_url {
                a { class: "nav-link", href: "{url}", "Open Google Calendar" }
            }
            match events {
                ScheduledEvents::Unavailable => rsx! { p { role: "status", "Scheduled events are unavailable." } },
                ScheduledEvents::Listed(list) if list.is_empty() => rsx! { p { "No scheduled events in the next 30 days." } },
                ScheduledEvents::Listed(list) => rsx! {
                    ul {
                        for event in list {
                            li { time { datetime: "{event.datetime}", "{event.when}" } " · {event.summary}" }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unread_calendar_and_an_empty_one_say_different_things() {
        let list = |events| {
            dioxus_ssr::render_element(rsx! {
                ScheduledEventsList { events, calendar_url: None }
            })
        };
        let unavailable = list(ScheduledEvents::Unavailable);
        assert!(
            unavailable.contains("Scheduled events are unavailable."),
            "{unavailable}"
        );
        let empty = list(ScheduledEvents::Listed(Vec::new()));
        assert!(
            empty.contains("No scheduled events in the next 30 days."),
            "{empty}"
        );
        assert!(
            !empty.contains("unavailable") && !empty.contains("<ul>"),
            "{empty}"
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_scheduled_event_reads_on_its_deadlines_clock_with_new_yorks_beside_it() {
        let court = uuid::Uuid::now_v7();
        let event = |start: serde_json::Value, private: serde_json::Value| {
            serde_json::from_value::<cloud::ProjectCalendarEvent>(serde_json::json!({
                "id": "one", "summary": "Hearing", "start": start, "end": {},
                "extendedProperties": {"private": private},
            }))
            .unwrap()
        };
        let timed = serde_json::json!({"dateTime": "2026-12-22T13:00:00-05:00"});
        let clock = |deadline| {
            if deadline == Some(court) {
                store::projects::CalendarZone::America__Los_Angeles
            } else {
                store::projects::FIRM_CLOCK
            }
        };
        let shown = scheduled_events(
            Ok(vec![
                event(timed.clone(), serde_json::json!({"deadline_id": court})),
                event(timed, serde_json::json!({})),
                event(
                    serde_json::json!({"date": "2026-12-24"}),
                    serde_json::json!({}),
                ),
            ]),
            clock,
        );
        let list = listed(shown).expect("events were read");
        assert_eq!(
            list.iter()
                .map(|event| event.when.as_str())
                .collect::<Vec<_>>(),
            [
                "Tue, Dec 22, 2026, 10 AM PT (1 PM ET)",
                "Tue, Dec 22, 2026, 1 PM ET",
                "Thu, Dec 24, 2026",
            ]
        );
        assert_eq!(
            scheduled_events(Err(()), clock),
            ScheduledEvents::Unavailable
        );
        assert!(listed(scheduled_events(Err(()), clock)).is_none());
    }

    #[cfg(feature = "server")]
    fn listed(shown: ScheduledEvents) -> Option<Vec<super::ScheduledEvent>> {
        match shown {
            ScheduledEvents::Listed(list) => Some(list),
            ScheduledEvents::Unavailable => None,
        }
    }

    /// A synthetic empty-state message: the test exercises whatever text the
    /// caller passes through, not any particular page's real copy.
    const EMPTY_MESSAGE: &str = "No calendar events scheduled for this project.";

    fn matter_calendar(sort: &str, dir: &str) -> Element {
        rsx! {
            ProjectCalendar {
                section_class: "lawyer-detail__section project-calendar".to_string(),
                heading: "Calendar".to_string(),
                empty_message: EMPTY_MESSAGE.to_string(),
                columns: MATTER_COLUMNS.to_vec(),
                path: "/app/projects/sample-litigation".to_string(),
                query_prefix: String::new(),
                sort: sort.to_string(),
                dir: dir.to_string(),
                events: Vec::new(),
            }
        }
    }

    #[test]
    fn every_column_renders_and_the_body_stays_empty() {
        let html = dioxus_ssr::render_element(matter_calendar("date", "asc"));
        for (_, label) in MATTER_COLUMNS {
            assert!(html.contains(label), "{label}: {html}");
        }
        assert!(html.contains(EMPTY_MESSAGE), "{html}");
        // The empty row must span the whole table, whatever the column set is.
        assert!(html.contains("colspan=\"3\""), "{html}");
    }

    #[test]
    fn the_active_column_shows_its_direction_and_offers_the_reverse() {
        let html = dioxus_ssr::render_element(matter_calendar("event", "asc"));
        assert!(html.contains("Event (asc)"), "{html}");
        assert!(
            html.contains("/app/projects/sample-litigation?sort=event&#38;dir=desc"),
            "{html}"
        );
        // An inactive column offers ascending and carries no marker.
        assert!(
            html.contains("/app/projects/sample-litigation?sort=date&#38;dir=asc"),
            "{html}"
        );
        assert!(!html.contains("Date ("), "{html}");
    }

    #[test]
    fn the_query_prefix_rides_through_every_header_link() {
        let html = dioxus_ssr::render_element(rsx! {
            ProjectCalendar {
                section_class: "lawyer-project-calendar".to_string(),
                heading: "Project calendar".to_string(),
                empty_message: "No project calendar events scheduled.".to_string(),
                columns: WORKBENCH_COLUMNS.to_vec(),
                path: "/app/lawyer".to_string(),
                query_prefix: "status=closed&".to_string(),
                sort: "date".to_string(),
                dir: "asc".to_string(),
                events: Vec::new(),
            }
        });
        assert!(
            html.contains("/app/lawyer?status=closed&#38;sort=entity&#38;dir=asc"),
            "{html}"
        );
        assert!(html.contains("colspan=\"4\""), "{html}");
    }

    #[test]
    fn an_unadvertised_sort_falls_back_to_the_leftmost_column() {
        assert_eq!(sort_field(Some("event"), MATTER_COLUMNS), "event");
        assert_eq!(sort_field(Some("entity"), MATTER_COLUMNS), "date");
        assert_eq!(sort_field(None, MATTER_COLUMNS), "date");
        // The matter calendar drops `project`; the workbench still advertises it.
        assert_eq!(sort_field(Some("project"), MATTER_COLUMNS), "date");
        assert_eq!(sort_field(Some("project"), WORKBENCH_COLUMNS), "project");
    }

    #[test]
    fn only_desc_reverses_the_sort() {
        assert_eq!(sort_dir(Some("desc")), "desc");
        assert_eq!(sort_dir(Some("asc")), "asc");
        assert_eq!(sort_dir(Some("sideways")), "asc");
        assert_eq!(sort_dir(None), "asc");
    }

    #[test]
    fn date_sort_compares_calendar_dates_instead_of_display_text() {
        let mut events = vec![
            CalendarEvent {
                date: "3 Nov 99 01:00 UTC".to_string(),
                sort_date: Some("2099-11-03T01:00:00Z".to_string()),
                event: "Deadline".to_string(),
                ..CalendarEvent::default()
            },
            CalendarEvent {
                date: "4 Mar 26".to_string(),
                sort_date: Some("2026-03-04T00:00:00Z".to_string()),
                event: "Filing".to_string(),
                ..CalendarEvent::default()
            },
            CalendarEvent {
                date: "2027-04-12 09:00 UTC".to_string(),
                sort_date: Some("2027-04-12T09:00:00Z".to_string()),
                event: "Hearing".to_string(),
                ..CalendarEvent::default()
            },
        ];

        sort_events(&mut events, "date", "asc");
        assert_eq!(
            events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            ["Filing", "Hearing", "Deadline"]
        );

        sort_events(&mut events, "date", "desc");
        assert_eq!(
            events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            ["Deadline", "Hearing", "Filing"]
        );
    }

    #[test]
    fn a_continuance_chain_lists_one_row_with_the_later_date() {
        let html = dioxus_ssr::render_element(rsx! {
            ProjectCalendar {
                section_class: "lawyer-detail__section project-calendar".to_string(),
                heading: "Calendar".to_string(),
                empty_message: EMPTY_MESSAGE.to_string(),
                columns: MATTER_COLUMNS.to_vec(),
                path: "/app/projects/sample-litigation".to_string(),
                query_prefix: String::new(),
                sort: "date".to_string(),
                dir: "asc".to_string(),
                events: vec![CalendarEvent {
                    date: "2027-04-12 09:00 UTC".to_string(),
                    sort_date: Some("2027-04-12T09:00:00Z".to_string()),
                    event: "Motion hearing (continued)".to_string(),
                    status: "Hearing".to_string(),
                    project: "Cruller v. Prine".to_string(),
                    entity: "Cruller".to_string(),
                }],
            }
        });
        assert!(html.contains("Motion hearing (continued)"), "{html}");
        assert!(html.contains("2027-04-12 09:00 UTC"), "{html}");
        assert!(html.contains("Hearing"), "{html}");
        assert!(!html.contains(EMPTY_MESSAGE), "{html}");
        assert_eq!(
            html.matches("<tr>").count(),
            2,
            "header plus one appearance: {html}"
        );
    }

    #[test]
    fn appearances_sort_by_any_column_and_an_unknown_column_keeps_their_order() {
        let event = |project: &str, entity: &str| CalendarEvent {
            project: project.to_string(),
            entity: entity.to_string(),
            ..CalendarEvent::default()
        };
        let mut events = vec![event("Beta", "Able"), event("Alpha", "Zed")];
        sort_events(&mut events, "project", "asc");
        assert_eq!(events[0].project, "Alpha");
        sort_events(&mut events, "entity", "asc");
        assert_eq!(events[0].entity, "Able");
        sort_events(&mut events, "entity", "desc");
        assert_eq!(events[0].entity, "Zed");
        sort_events(&mut events, "unknown", "asc");
        assert_eq!(events[0].entity, "Zed");
    }

    /// An event Google sends with an unreadable time keeps that text, and one with no start is left out.
    #[cfg(feature = "server")]
    #[test]
    fn an_event_keeps_an_unreadable_time_and_a_startless_one_is_left_out() {
        let event = |start: serde_json::Value| {
            serde_json::from_value::<cloud::ProjectCalendarEvent>(
                serde_json::json!({"id": "one", "start": start, "end": {}}),
            )
            .unwrap()
        };
        let shown = scheduled_events(
            Ok(vec![
                event(serde_json::json!({"dateTime": "after lunch"})),
                event(serde_json::json!({"date": "some day"})),
                event(serde_json::json!({})),
            ]),
            |_| store::projects::FIRM_CLOCK,
        );
        let list = listed(shown).expect("events were read");
        let read: Vec<_> = list
            .iter()
            .map(|event| (event.when.as_str(), event.summary.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("after lunch", "Calendar event"),
                ("some day", "Calendar event")
            ]
        );
    }
}
