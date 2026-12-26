//! Read projection over timed Deadlines, pending proposals and Project Calendar events.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_resolves_a_conflict_without_hiding_it() {
        let lawyer = Uuid::new_v4();
        let substitute = Uuid::new_v4();
        let mut first = row("2030-05-01T08:00:00-07:00", lawyer);
        let second = row("2030-05-01T10:30:00-05:00", lawyer);
        let unrecorded = Row {
            deadline_id: None,
            ..row("2030-05-02T10:00:00-05:00", lawyer)
        };
        let in_person = Row {
            mode: Mode::InPerson,
            ..row("2030-05-04T08:00:00-07:00", lawyer)
        };
        let now = "2030-05-01T15:00:00Z".parse().unwrap();
        let policy = SchedulingPolicy::default();
        let rows = board(
            vec![first.clone(), second.clone(), unrecorded, in_person],
            policy,
        );
        assert_eq!(rows[0].flags, [Flag::Overlap, Flag::Uncovered]);
        assert_eq!(rows[1].flags, [Flag::Overlap, Flag::Uncovered]);
        assert_eq!(rows[2].flags, [Flag::Unrecorded]);
        assert!(rows[3].readiness_gap(now));
        first.covering = Some(substitute);
        first.coverage_accepted = true;
        let rows = board(vec![first, second], policy);
        assert_eq!(rows[0].flags, [Flag::Overlap]);
        assert_eq!(rows[1].flags, [Flag::Overlap]);
    }

    #[test]
    fn a_linked_calendar_row_opens_its_unverified_review_proposal() {
        let proposal = Uuid::new_v4();
        let pending = Row {
            project: "synthetic-matter".into(),
            proposal_id: Some(proposal),
            deadline_id: None,
            linked_calendar_event: true,
            unverified: true,
            ..row("2030-05-01T08:00:00-07:00", Uuid::new_v4())
        };
        let rows = board(vec![pending], SchedulingPolicy::default());
        assert_eq!(rows[0].flags, [Flag::Unrecorded, Flag::Unverified]);
        assert_eq!(
            rows[0].href().unwrap(),
            format!(
                "/app/projects/synthetic-matter/deadlines?review=court-dates&proposal={proposal}"
            )
        );
    }

    #[test]
    fn default_window_uses_the_court_local_day() {
        let now = "2030-05-02T02:00:00Z".parse().unwrap();
        let lawyer = Uuid::new_v4();
        let filter = Filter::default();
        assert!(filter.includes_date(&row("2030-05-14T23:30:00-07:00", lawyer), now));
        assert!(!filter.includes_date(&row("2030-05-15T00:00:00-07:00", lawyer), now));
        assert!(!filter.includes_date(&row("2030-05-01T18:59:00-07:00", lawyer), now));
    }

    #[test]
    fn a_requested_remote_appearance_stays_unapproved() {
        let mut hearing = Hearing {
            attendance: Some(HearingAttendance {
                remote_requested_at: Some("2030-05-01T16:00:00Z".parse().unwrap()),
                ..HearingAttendance::default()
            }),
            ..Hearing::default()
        };
        assert_eq!(Mode::from_hearing(Some(&hearing)), Mode::RemoteRequested);
        hearing.attendance.as_mut().unwrap().remote_allowed = Some(true);
        assert_eq!(Mode::from_hearing(Some(&hearing)), Mode::RemoteApproved);
    }

    #[test]
    fn readiness_coverage_and_filters_read_the_row() {
        let lawyer = Uuid::from_u128(1);
        let substitute = Uuid::from_u128(2);
        let mut hearing = row("2030-05-01T08:00:00-07:00", lawyer);
        hearing.state = Some("NV".into());
        assert_eq!(
            hearing.readiness(),
            [
                ("Objectives", "Pending"),
                ("Papers File-Ready", "Unverified"),
                ("Client confirmed", "Unverified"),
                ("Remote request on time", "Unverified"),
            ]
        );
        hearing.objectives_missing = true;
        hearing.papers_ready = Some(true);
        hearing.client_confirmed = Some(false);
        hearing.mode = Mode::InPerson;
        assert_eq!(hearing.readiness()[0].1, "Missing");
        assert_eq!(hearing.readiness()[1].1, "Yes");
        assert_eq!(hearing.readiness()[2].1, "No");
        assert_eq!(hearing.readiness()[3].1, "Not applicable");
        hearing.objectives_written = true;
        assert_eq!(hearing.readiness()[0].1, "Written");
        assert!(hearing.attendance().is_none());
        assert_eq!(
            hearing.href().unwrap(),
            format!(
                "/app/projects/{}/deadlines#deadline-{}",
                hearing.project,
                hearing.deadline_id.unwrap()
            )
        );

        assert_eq!(hearing.coverage_status(), "None needed");
        hearing.flags = vec![Flag::Uncovered];
        assert_eq!(hearing.coverage_status(), "Needed");
        hearing.covering = Some(substitute);
        assert_eq!(hearing.coverage_status(), "Proposed");
        hearing.coverage_accepted = true;
        assert_eq!(hearing.coverage_status(), "Accepted");

        let filter = Filter {
            lawyer: Some(substitute),
            state: Some("nv".into()),
            mode: Some(Mode::InPerson),
            needs_coverage: true,
            ..Filter::default()
        };
        assert!(filter.includes(&hearing));
        assert!(!Filter {
            state: Some("CA".into()),
            ..Filter::default()
        }
        .includes(&hearing));
        assert!(!Filter {
            lawyer: Some(Uuid::from_u128(3)),
            ..Filter::default()
        }
        .includes(&hearing));
        assert_eq!(Mode::from_hearing(None), Mode::Unknown);
    }

    #[test]
    fn a_hearing_without_a_lawyer_is_never_an_overlap() {
        let lawyer = Uuid::new_v4();
        let mut unassigned = row("2030-01-02T10:00:00-08:00", lawyer);
        unassigned.responsible = None;
        let rows = vec![unassigned, row("2030-01-02T10:00:00-08:00", lawyer)];
        let rows = board(rows, SchedulingPolicy::default());
        assert!(rows.iter().all(|row| !row.flags.contains(&Flag::Overlap)));
    }

    #[test]
    fn a_hearing_at_the_end_of_representable_time_overlaps_nothing() {
        let lawyer = Uuid::new_v4();
        let unbounded = || Row {
            starts_at: DateTime::<Utc>::MAX_UTC.fixed_offset(),
            ..row("2030-01-02T10:00:00-08:00", lawyer)
        };
        let ordinary = row("2030-01-02T10:00:00-08:00", lawyer);
        let rows = board(
            vec![unbounded(), ordinary, unbounded()],
            SchedulingPolicy::default(),
        );
        assert!(rows.iter().all(|row| row.flags.is_empty()));
    }

    #[test]
    fn each_flag_and_appearance_mode_reads_in_plain_words() {
        assert_eq!(
            [
                Flag::Overlap,
                Flag::Uncovered,
                Flag::Unrecorded,
                Flag::Unverified
            ]
            .map(Flag::label),
            ["Overlap", "Uncovered", "Unrecorded", "Unverified"]
        );
        let mode = |attendance: serde_json::Value| {
            let hearing = Hearing {
                attendance: Some(serde_json::from_value(attendance).unwrap()),
                ..Hearing::default()
            };
            Mode::from_hearing(Some(&hearing)).label()
        };
        assert_eq!(mode(serde_json::json!({"mode":"in_person"})), "In person");
        assert_eq!(mode(serde_json::json!({})), "Unknown");
        assert_eq!(
            [Mode::RemoteApproved, Mode::RemoteRequested].map(Mode::label),
            ["Remote approved", "Remote requested"]
        );
    }

    fn row(start: &str, lawyer: Uuid) -> Row {
        Row {
            deadline_id: Some(Uuid::new_v4()),
            project: String::new(),
            title: "Synthetic hearing".into(),
            starts_at: start.parse().unwrap(),
            responsible: Some(lawyer),
            duration_minutes: Some(30),
            ..Row::default()
        }
    }
}
use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::project_deadlines::{Hearing, HearingAttendance, HearingMode, SchedulingPolicy};

pub const API_PATH: &str = "/app/api/lawyer/hearings";
pub const SHOW_PATH: &str = "/app/hearings/{id}";

#[must_use]
pub fn hearing_href(id: impl std::fmt::Display) -> String {
    format!("/app/hearings/{id}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    Overlap,
    Uncovered,
    Unrecorded,
    Unverified,
}

impl Flag {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overlap => "Overlap",
            Self::Uncovered => "Uncovered",
            Self::Unrecorded => "Unrecorded",
            Self::Unverified => "Unverified",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    RemoteApproved,
    RemoteRequested,
    InPerson,
    #[default]
    Unknown,
}

impl Mode {
    #[must_use]
    pub fn from_hearing(hearing: Option<&Hearing>) -> Self {
        match hearing.and_then(|details| details.attendance.as_ref()) {
            Some(attendance) => match attendance.mode() {
                HearingMode::Remote if attendance.remote_allowed == Some(true) => {
                    Self::RemoteApproved
                }
                HearingMode::InPerson => Self::InPerson,
                _ if attendance.remote_requested_at.is_some() => Self::RemoteRequested,
                _ => Self::Unknown,
            },
            None => Self::Unknown,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RemoteApproved => "Remote approved",
            Self::RemoteRequested => "Remote requested",
            Self::InPerson => "In person",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[allow(clippy::struct_excessive_bools)] // These fields expose coverage, verification, and readiness in the read response.
pub struct Row {
    pub deadline_id: Option<Uuid>,
    pub proposal_id: Option<Uuid>,
    pub project: String,
    #[serde(default)]
    pub matter_name: String,
    pub title: String,
    pub starts_at: DateTime<FixedOffset>,
    pub zone: Option<String>,
    pub court: Option<String>,
    pub judicial_officer: Option<String>,
    pub state: Option<String>,
    pub duration_minutes: Option<u32>,
    pub mode: Mode,
    pub travel_minutes: Option<u16>,
    pub responsible: Option<Uuid>,
    pub responsible_name: Option<String>,
    pub covering: Option<Uuid>,
    pub covering_name: Option<String>,
    pub coverage_accepted: bool,
    pub coverage_status: String,
    #[serde(default)]
    pub setting_evidence: Option<String>,
    #[serde(default)]
    pub linked_calendar_event: bool,
    pub unverified: bool,
    pub objectives_written: bool,
    pub objectives_missing: bool,
    pub papers_ready: Option<bool>,
    pub client_confirmed: Option<bool>,
    pub remote_request_on_time: Option<bool>,
    pub flags: Vec<Flag>,
    #[serde(skip)]
    pub details: Option<Hearing>,
}

impl Row {
    #[must_use]
    pub fn href(&self) -> Option<String> {
        let drawer = |id| format!("/app/projects/{}/deadlines#deadline-{id}", self.project);
        self.deadline_id.map(drawer).or_else(|| {
            self.proposal_id.map(|proposal| {
                format!(
                    "/app/projects/{}/deadlines?review=court-dates&proposal={proposal}",
                    self.project
                )
            })
        })
    }

    /// The court date's zone as the lists write it beside a time: `ET`, `PT`; empty when it has none.
    #[must_use]
    pub fn zone_label(&self) -> String {
        self.zone
            .as_deref()
            .and_then(|zone| zone.parse::<chrono_tz::Tz>().ok())
            .map(|zone| {
                crate::project_deadlines::zone_abbreviation(&self.starts_at.with_timezone(&zone))
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub fn coverage_status(&self) -> &'static str {
        match (self.covering, self.coverage_accepted) {
            (Some(_), true) => "Accepted",
            (Some(_), false) => "Proposed",
            _ if self.flags.contains(&Flag::Uncovered) => "Needed",
            _ => "None needed",
        }
    }

    #[must_use]
    pub fn readiness_gap(&self, now: DateTime<Utc>) -> bool {
        !self.objectives_written
            && self.starts_at.date_naive()
                <= now.with_timezone(self.starts_at.offset()).date_naive() + TimeDelta::days(3)
    }

    #[must_use]
    pub fn readiness(&self) -> [(&'static str, &'static str); 4] {
        let label = |value| match value {
            Some(true) => "Yes",
            Some(false) => "No",
            None => "Unverified",
        };
        let objectives = if self.objectives_written {
            "Written"
        } else if self.objectives_missing {
            "Missing"
        } else {
            "Pending"
        };
        [
            ("Objectives", objectives),
            ("Papers File-Ready", label(self.papers_ready)),
            ("Client confirmed", label(self.client_confirmed)),
            (
                "Remote request on time",
                if self.mode == Mode::InPerson {
                    "Not applicable"
                } else {
                    label(self.remote_request_on_time)
                },
            ),
        ]
    }

    #[must_use]
    pub fn attendance(&self) -> Option<&HearingAttendance> {
        self.details.as_ref()?.attendance.as_ref()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Filter {
    pub from: Option<NaiveDate>,
    pub through: Option<NaiveDate>,
    pub lawyer: Option<Uuid>,
    pub state: Option<String>,
    pub mode: Option<Mode>,
    #[serde(default)]
    pub needs_coverage: bool,
}

impl Filter {
    #[must_use]
    pub fn includes_date(&self, row: &Row, now: DateTime<Utc>) -> bool {
        let day = row.starts_at.date_naive();
        let today = now.with_timezone(row.starts_at.offset()).date_naive();
        self.from.map_or(row.starts_at >= now, |from| day >= from)
            && day <= self.through.unwrap_or(today + TimeDelta::days(13))
    }

    #[must_use]
    pub fn includes(&self, row: &Row) -> bool {
        self.lawyer
            .is_none_or(|id| [row.responsible, row.covering].contains(&Some(id)))
            && self.state.as_ref().is_none_or(|state| {
                row.state
                    .as_ref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(state))
            })
            && self.mode.is_none_or(|mode| row.mode == mode)
            && (!self.needs_coverage || row.flags.contains(&Flag::Uncovered))
    }
}

/// The calendars sync hourly, so one this old has missed a run.
pub const CALENDAR_STALE_AFTER: chrono::TimeDelta = chrono::TimeDelta::hours(2);

/// Where the Court Dates page asks for a calendar sync now.
pub const SYNC_PATH: &str = "/app/lawyer/hearings/sync";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Board {
    pub filter: Filter,
    pub rows: Vec<Row>,
    /// Matters whose calendar has no sync within [`CALENDAR_STALE_AFTER`].
    pub unreadable_calendars: Vec<String>,
    /// When the calendars shown were last read from Google: the oldest of the current ones, or the newest when none is.
    #[serde(default)]
    pub calendars_synced_at: Option<DateTime<Utc>>,
    /// The lawyers and states among these dates before the other filters, for the filters to offer.
    #[serde(default)]
    pub lawyers: Vec<(Uuid, String)>,
    #[serde(default)]
    pub states: Vec<String>,
}

impl Board {
    /// The "last synced at" time, on the Firm's Pacific clock.
    #[must_use]
    pub fn synced_label(&self) -> String {
        self.calendars_synced_at.map_or_else(
            || "not synced yet".into(),
            |at| {
                at.with_timezone(&chrono_tz::America::Los_Angeles)
                    .format("%-I:%M %p PT, %b %-d, %Y")
                    .to_string()
            },
        )
    }
}

fn appearance_lawyer(row: &Row) -> Option<Uuid> {
    if row.coverage_accepted {
        row.covering.or(row.responsible)
    } else {
        row.responsible
    }
}

#[must_use]
pub fn board(mut rows: Vec<Row>, policy: SchedulingPolicy) -> Vec<Row> {
    let windows: Vec<_> = rows
        .iter()
        .map(|row| policy.hearing(row.starts_at, row.details.as_ref()))
        .collect();
    let mut overlap = vec![false; rows.len()];
    let mut uncovered = vec![false; rows.len()];
    for (index, first) in rows.iter().enumerate() {
        if first.responsible.is_none() {
            continue;
        }
        let Some((first_start, first_end)) = windows[index] else {
            continue;
        };
        for (offset, other) in rows[index + 1..].iter().enumerate() {
            let other_index = index + 1 + offset;
            let Some((other_start, other_end)) = windows[other_index] else {
                continue;
            };
            if first_start >= other_end || other_start >= first_end {
                continue;
            }
            if first.responsible == other.responsible {
                overlap[index] = true;
                overlap[other_index] = true;
            }
            if appearance_lawyer(first) == appearance_lawyer(other) {
                overlap[index] = true;
                overlap[other_index] = true;
                uncovered[index] |= !first.coverage_accepted;
                uncovered[other_index] |= !other.coverage_accepted;
            }
        }
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row.flags = [
            (overlap[index], Flag::Overlap),
            (uncovered[index], Flag::Uncovered),
            (
                row.deadline_id.is_none()
                    && (row.proposal_id.is_none() || row.linked_calendar_event),
                Flag::Unrecorded,
            ),
            (row.unverified, Flag::Unverified),
        ]
        .into_iter()
        .filter_map(|(show, flag)| show.then_some(flag))
        .collect();
        row.coverage_status = row.coverage_status().into();
    }
    rows.sort_by_key(|row| {
        (
            row.starts_at.date_naive(),
            row.flags.is_empty(),
            row.starts_at.naive_local(),
        )
    });
    rows
}
