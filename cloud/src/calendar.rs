//! A Project's shared Google Calendar on the Firm's Workspace.
//!
//! One secondary calendar per Project, named for the Project code, holds the
//! matter's events. A [`CalendarService`] creates or finds that calendar,
//! manages who it is shared with, and writes the events Navigator mirrors
//! onto it. What an event means — a mirrored Deadline, a scheduled call — is
//! the caller's concern; the mirror's own identity travels in private
//! extended properties.
//!
//! The Calendar API has no resource for appointment schedules, so a client
//! booking page cannot be provisioned here. A lawyer makes one on the Project
//! calendar in the Google web UI and records its address on the Project.
//!
//! Authentication reuses the Workspace service account Drive uses
//! ([`crate::drive::DriveWorkspaceConfig`]): a dedicated delegated user owns the
//! calendars, and the account's domain-wide delegation must also grant the
//! calendar scope.

mod caldav;
pub use caldav::CalendarEventBackup;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

const CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar";
/// Busy time for calendars the Firm may read. Event details stay out of this scope.
pub const CALENDAR_FREEBUSY_SCOPE: &str = "https://www.googleapis.com/auth/calendar.freebusy";
/// Event details for the signed-in attorney's own calendar.
pub const CALENDAR_EVENTS_SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";
const CALENDAR_BASE_URL: &str = "https://www.googleapis.com/calendar/v3";

/// Workspace mailbox that owns Guieb & Shook's Project Calendars.
pub const CALENDAR_OWNER_ENV: &str = "NAVIGATOR_CALENDAR_NEON_LAW_OWNER";
/// Calendar uses its own Workspace subject and the deployment's keyless signing account.
pub const CALENDAR_CONFIGURATION_KEYS: [&str; 2] = [
    CALENDAR_OWNER_ENV,
    crate::workspace::NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT,
];

/// A Project's calendar, by its Calendar API id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCalendar {
    pub id: String,
    /// The Project code the calendar is named for.
    pub summary: String,
}

/// A calendar access role. Reconciliation preserves existing owner grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
pub enum CalendarRole {
    FreeBusyReader,
    Reader,
    Writer,
    Owner,
}

impl CalendarRole {
    const fn api_value(self) -> &'static str {
        match self {
            Self::FreeBusyReader => "freeBusyReader",
            Self::Reader => "reader",
            Self::Writer => "writer",
            Self::Owner => "owner",
        }
    }

    fn from_api(value: &str) -> Option<Self> {
        match value {
            "freeBusyReader" => Some(Self::FreeBusyReader),
            "reader" => Some(Self::Reader),
            "writer" | "writerWithoutPrivateAccess" => Some(Self::Writer),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }
}

/// One person a calendar is shared with. The address is never attached to a
/// tracing span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarMember {
    pub email: String,
    pub role: CalendarRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventTiming {
    /// A one-minute Free marker for a timed Deadline that is no longer open.
    Instant,
    /// A one-minute Busy marker for an open timed Deadline, so booking links skip it.
    Due,
    Hearing(u32),
    AllDay(chrono::NaiveDate),
    /// A private hold on an attorney's booking calendar.
    BusyUntil(DateTime<FixedOffset>),
}

/// One event on a Project calendar, as Navigator writes it.
///
/// Civil dates display as Free all-day events. A hearing and an open timed
/// Deadline hold Busy time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    pub summary: String,
    pub description: Option<String>,
    pub location: Option<String>,
    /// The Calendar API color id an event renders in, from Navigator's fixed
    /// category map. `None` leaves the calendar's default color.
    pub color_id: Option<String>,
    /// The instant the event marks, with its own offset.
    pub start: DateTime<FixedOffset>,
    pub timing: EventTiming,
    /// RFC 5545 `SEQUENCE`, raised on every update.
    pub sequence: i32,
    /// A cancelled event keeps its place on the calendar with
    /// `status: cancelled`, the way the ICS feed renders a cancelled row.
    pub cancelled: bool,
    /// Display reminder minutes before `start`. An empty list writes no reminder and
    /// suppresses the calendar's defaults, so an event without a reminder
    /// stays silent.
    pub reminder_minutes: Vec<i64>,
    /// Private extended properties carrying the mirror's identity: the source
    /// row's record id and the body sha a reconcile compares against the row
    /// it now reads. Only Navigator reads these.
    pub private_properties: BTreeMap<String, String>,
}

const INVITED_GUEST_PREFIX: &str = "nv_invited_";
const PROJECT_GUESTS: &str = "nv_project_guests";
/// Marks an event whose description is the lawyer's own text from Google Calendar, kept as written: its value is a
/// fingerprint of the item's notes when the lawyer wrote it. The mirrors keep that text until the notes change in
/// Navigator, so a lawyer's edit is never written over (Rule 1: an attorney can always edit anything).
pub const KEPT_DESCRIPTION: &str = "nv_description_kept";
/// Marks an event whose location a lawyer set in Google Calendar: its value is what Navigator would write there. The
/// mirrors keep the lawyer's location until Navigator's own changes (Rule 1).
pub const KEPT_LOCATION: &str = "nv_location_kept";
/// Marks an event whose color a lawyer set in Google Calendar, as [`KEPT_LOCATION`] does for its location.
pub const KEPT_COLOR: &str = "nv_color_kept";

/// A missing event entry inherits the Project setting. A present, empty entry suppresses participant invitations.
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct ProjectGuestPolicy {
    pub invite_participants: bool,
    pub overrides: BTreeMap<String, Vec<uuid::Uuid>>,
    /// Participants who asked, on their own profile, for invitations to every event on their matters, timed and
    /// all-day, tasks included.
    #[serde(default)]
    pub matter_invitees: BTreeSet<uuid::Uuid>,
}

impl ProjectGuestPolicy {
    #[must_use]
    pub fn guests<'a>(
        &self,
        event_id: Option<&str>,
        eligible: &'a BTreeMap<uuid::Uuid, String>,
    ) -> BTreeMap<uuid::Uuid, &'a str> {
        // An event's own choice wins; otherwise the Project setting, plus anyone who wants every event.
        let selected = event_id.and_then(|id| self.overrides.get(id));
        eligible
            .iter()
            .filter(|(id, _)| {
                selected.map_or(
                    self.invite_participants || self.matter_invitees.contains(id),
                    |ids| ids.contains(id),
                )
            })
            .map(|(id, email)| (*id, email.as_str()))
            .collect()
    }
}

/// Keep a managed guest who is still assigned to the Project after they become ineligible.
pub fn retain_assigned_project_guests(
    desired: &mut BTreeMap<uuid::Uuid, String>,
    private: &BTreeMap<String, String>,
    eligible: &BTreeMap<uuid::Uuid, String>,
    assigned: &BTreeSet<uuid::Uuid>,
) {
    for (key, email) in private {
        let Some(raw) = key.strip_prefix(INVITED_GUEST_PREFIX) else {
            continue;
        };
        let Ok(person) = uuid::Uuid::parse_str(raw) else {
            continue;
        };
        if assigned.contains(&person)
            && !eligible.contains_key(&person)
            && !desired.contains_key(&person)
        {
            desired.insert(person, email.clone());
        }
    }
}

/// The guests an event should carry: currently eligible choices, plus assigned people already invited.
#[must_use]
pub fn event_project_guests(
    policy: &ProjectGuestPolicy,
    event_id: Option<&str>,
    eligible: &BTreeMap<uuid::Uuid, String>,
    existing: Option<&BTreeMap<String, String>>,
    assigned: &BTreeSet<uuid::Uuid>,
) -> BTreeMap<uuid::Uuid, String> {
    let mut desired = policy
        .guests(event_id, eligible)
        .into_iter()
        .map(|(id, email)| (id, email.to_owned()))
        .collect();
    if let Some(private) = existing {
        retain_assigned_project_guests(&mut desired, private, eligible, assigned);
    }
    desired
}

impl CalendarEvent {
    /// Record the verified Project roster on a Deadline event.
    pub fn set_project_guests<'a, K: std::fmt::Display>(
        &mut self,
        guests: impl IntoIterator<Item = (K, &'a str)>,
    ) {
        self.private_properties
            .insert(PROJECT_GUESTS.into(), "open".into());
        self.private_properties.extend(
            guests
                .into_iter()
                .map(|(key, email)| (format!("{INVITED_GUEST_PREFIX}{key}"), email.to_owned())),
        );
    }
    /// Keep a completed mirror redacted and suppress membership invitations.
    pub fn close_project_guests(&mut self) {
        self.private_properties
            .retain(|key, _| !key.starts_with(INVITED_GUEST_PREFIX));
        self.private_properties
            .insert(PROJECT_GUESTS.into(), "closed".into());
    }
}

fn invited_guests(properties: &BTreeMap<String, String>) -> BTreeSet<&str> {
    properties
        .iter()
        .filter_map(|(key, email)| {
            key.starts_with(INVITED_GUEST_PREFIX)
                .then_some(email.as_str())
        })
        .collect()
}

fn send_updates(has_guests: bool) -> &'static str {
    if has_guests {
        "all"
    } else {
        "none"
    }
}

/// An event as the calendar holds it: the Calendar API's own id and the
/// private extended properties it was last written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub id: String,
    pub html_link: Option<String>,
    /// Present only when the event still matches Navigator’s last confirmed write.
    writable_etag: Option<String>,
    attendees: Vec<serde_json::Value>,
    pub private_properties: BTreeMap<String, String>,
    /// The event's own reminders as Google holds them, in minutes before, largest first; `None` when the event
    /// follows the calendar's default notifications. A lawyer can change these in Google Calendar, and the deadline
    /// and task mirrors adopt the change (Waleed, 2026-12-05).
    pub reminders: Option<Vec<i64>>,
    /// A change a person made in Google Calendar to the event's date, time or title alone, which the deadline and task
    /// mirrors apply to the item (Waleed, 2026-12-05: Google edits are applied, not queued). Any other hand edit leaves
    /// this empty and the event held.
    google_edit: Option<GoogleEdit>,
    /// The event's version when it carries a [`GoogleEdit`], so the mirror can write its own rendering back once the
    /// edit is applied.
    edited_etag: Option<String>,
    /// The event's current version, whoever wrote it last. The two-way sync claims the event at this version once it
    /// has decided which side's change stands (Waleed, 2026-12-08).
    etag: Option<String>,
    /// When the event last changed in Google, by anyone.
    updated: Option<DateTime<chrono::Utc>>,
    /// The event's date, time and title as Google holds them now.
    current: Option<GoogleEdit>,
    /// The event's description as Google holds it now.
    description: Option<String>,
    /// The event's location as Google holds it now.
    location: Option<String>,
    /// The event's color id as Google holds it now.
    color_id: Option<String>,
    /// Meeting material on an unstamped event may belong to someone else.
    meeting_material: bool,
    /// Google reports the event deleted.
    cancelled: bool,
}

/// Whether an event still holds what Navigator last wrote to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// Unchanged since Navigator's last write.
    Untouched,
    /// Changed in Google since Navigator's last write.
    ChangedInGoogle,
    /// Written before Navigator recorded what it wrote, so no one can say who changed it last.
    Unknown,
}

/// When an event starts, as Google holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStart {
    /// An all-day event's day.
    Date(chrono::NaiveDate),
    /// A timed event's start.
    Time(DateTime<FixedOffset>),
}

/// The date, time and title of an event a person changed in Google Calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleEdit {
    pub start: EventStart,
    pub summary: String,
}

impl StoredEvent {
    /// True when this event names a guest other than its organizer.
    #[must_use]
    pub fn has_guests(&self) -> bool {
        self.attendees
            .iter()
            .any(|attendee| attendee["organizer"] != true)
    }

    /// Whether the event still holds Navigator's last write.
    #[must_use]
    pub fn sync_state(&self) -> SyncState {
        if self.writable_etag.is_some() {
            SyncState::Untouched
        } else if self.has_baseline() {
            SyncState::ChangedInGoogle
        } else {
            SyncState::Unknown
        }
    }

    /// The event's date, time and title as Google holds them now.
    #[must_use]
    pub fn in_google(&self) -> Option<&GoogleEdit> {
        self.current.as_ref()
    }

    /// The event's description as Google holds it now.
    #[must_use]
    pub fn google_description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The event's location as Google holds it now.
    #[must_use]
    pub fn google_location(&self) -> Option<&str> {
        self.location.as_deref()
    }

    /// The event's color id as Google holds it now.
    #[must_use]
    pub fn google_color(&self) -> Option<&str> {
        self.color_id.as_deref()
    }

    /// When the event last changed in Google.
    #[must_use]
    pub fn updated(&self) -> Option<DateTime<chrono::Utc>> {
        self.updated
    }

    /// Google reports the event deleted.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// The event as Navigator may write it once the sync has settled which side's change stands: writable at its
    /// current version, so a change made in Google meanwhile still refuses the write. Meeting material on an event
    /// Navigator never stamped stays unwritable.
    #[must_use]
    pub fn claimed(&self) -> Self {
        let mut event = self.clone();
        if event.writable_etag.is_none() && !event.meeting_material && !event.cancelled {
            event.writable_etag.clone_from(&event.etag);
        }
        event.google_edit = None;
        event
    }

    /// A date, time or title change made in Google Calendar, and nothing else.
    #[must_use]
    pub fn google_edit(&self) -> Option<&GoogleEdit> {
        self.google_edit.as_ref()
    }

    /// The event as Navigator may write it once its [`GoogleEdit`] is applied: writable at the edited version, so a
    /// later change in Google still refuses the write.
    #[must_use]
    pub fn taken_over(&self) -> Self {
        let mut event = self.clone();
        if event.writable_etag.is_none() {
            event.writable_etag.clone_from(&event.edited_etag);
        }
        event.google_edit = None;
        event
    }

    pub fn copy_guest_policy(&self, event: &mut CalendarEvent) {
        event.private_properties.extend(
            self.private_properties
                .iter()
                .filter(|(key, _)| {
                    key.as_str() == PROJECT_GUESTS || key.starts_with(INVITED_GUEST_PREFIX)
                })
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }

    #[must_use]
    pub fn has_project_guests(&self) -> bool {
        self.private_properties.contains_key(PROJECT_GUESTS)
    }

    #[must_use]
    pub fn matches_project_guests(&self, event: &CalendarEvent) -> bool {
        let guest_property = |(key, _): &(&String, &String)| {
            key.as_str() == PROJECT_GUESTS || key.starts_with(INVITED_GUEST_PREFIX)
        };
        self.private_properties
            .iter()
            .filter(guest_property)
            .eq(event.private_properties.iter().filter(guest_property))
    }

    /// Count the invited copies previously written by Navigator.
    #[must_use]
    pub fn managed_guest_count(&self) -> usize {
        invited_guests(&self.private_properties).len()
    }

    /// A source update or cancellation can be applied at this exact version.
    #[must_use]
    pub fn can_write(&self) -> bool {
        self.writable_etag.is_some()
    }

    /// Legacy events can still be left in place when their source is unchanged.
    #[must_use]
    pub fn has_baseline(&self) -> bool {
        self.private_properties.contains_key(BASELINE)
    }
}

/// An event returned by an authorized Project Calendar read.
#[derive(Debug, Deserialize, Serialize)]
pub struct ProjectCalendarEvent {
    #[serde(default, skip_serializing)]
    locked: bool,
    pub id: String,
    #[serde(rename = "iCalUID", skip_serializing)]
    pub ical_uid: Option<String>,
    #[serde(flatten, skip_serializing)]
    invitation: InvitationEventFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparency: Option<String>,
    pub summary: Option<String>,
    pub start: ProjectCalendarEventTime,
    pub end: ProjectCalendarEventTime,
    #[serde(skip_serializing)]
    pub visibility: Option<String>,
    #[serde(default, skip_serializing)]
    attendees: Vec<CalendarEventAttendee>,
    #[serde(default, skip_serializing)]
    organizer: Option<CalendarEventOrganizer>,
    #[serde(default, skip_serializing)]
    status: Option<String>,
    #[serde(default, skip_serializing)]
    created: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, rename = "extendedProperties", skip_serializing)]
    extended_properties: EventExtendedProperties,
}

#[derive(Debug, Deserialize)]
struct CalendarEventAttendee {
    email: Option<String>,
    #[serde(rename = "responseStatus")]
    response_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CalendarEventOrganizer {
    #[serde(default, rename = "self")]
    own_calendar: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InvitationEventFields {
    original_start_time: Option<ProjectCalendarEventTime>,
    sequence: Option<u32>,
    reminders: Option<InvitationReminders>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct InvitationReminders {
    use_default: bool,
    #[serde(default)]
    default_resolved: bool,
    #[serde(default)]
    overrides: Vec<InvitationReminder>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct InvitationReminder {
    minutes: u32,
}

impl ProjectCalendarEvent {
    #[must_use]
    pub fn can_choose_guests<T: chrono::TimeZone>(&self, now: &chrono::DateTime<T>) -> bool {
        !self.locked
            && self.organizer.as_ref().is_some_and(|org| org.own_calendar)
            && self.status.as_deref() != Some("cancelled")
            && (self
                .end
                .date_time
                .as_deref()
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .is_some_and(|end| end > *now)
                || self
                    .end
                    .date
                    .as_deref()
                    .and_then(|d| d.parse::<chrono::NaiveDate>().ok())
                    .is_some_and(|end| end > now.date_naive()))
    }

    /// Private comparison data for a matching invitation on the caller's own Calendar.
    #[must_use]
    pub fn invitation_evidence(&self) -> serde_json::Value {
        serde_json::json!({
            "event_id": self.id,
            "uid": self.ical_uid,
            "original_start": self.invitation.original_start_time,
            "start": self.start,
            "end": self.end,
            "sequence": self.invitation.sequence,
            "status": self.status,
            "reminders": self.invitation.reminders,
        })
    }

    /// Whether this calendar's organizer has a confirmed event with the exact attendee.
    #[must_use]
    pub fn is_own_confirmed_event_for(
        &self,
        email: &str,
        created_since: chrono::DateTime<chrono::Utc>,
    ) -> bool {
        self.status.as_deref() == Some("confirmed")
            && self.created.is_some_and(|created| created >= created_since)
            && self
                .organizer
                .as_ref()
                .is_some_and(|organizer| organizer.own_calendar)
            && self.attendees.iter().any(|attendee| {
                attendee.response_status.as_deref() != Some("declined")
                    && attendee
                        .email
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(email))
            })
    }

    #[must_use]
    pub fn private_property(&self, key: &str) -> Option<&str> {
        self.extended_properties
            .private
            .get(key)
            .map(String::as_str)
    }
}

/// Google Calendar uses a civil date for all-day events and RFC 3339 for timed events.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCalendarEventTime {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_time: Option<String>,
}

#[derive(Debug, Error)]
pub enum CalendarError {
    #[error("missing required Calendar configuration: {0}")]
    MissingConfig(String),
    #[error("Calendar authentication failed")]
    Authentication,
    #[error("Calendar request failed while {action}")]
    Request {
        action: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("Calendar API returned {status} while {action}")]
    Api { action: &'static str, status: u16 },
    #[error("Calendar API returned an invalid response while {action}")]
    Response {
        action: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("CalDAV returned an incomplete event backup")]
    InvalidEventBackup,
    #[error("Calendar API response while creating a calendar did not include an id")]
    MissingCalendarId,
    #[error("could not verify the managed Project Calendar metadata")]
    UnverifiedCalendarMetadata,
    #[error("the participant's calendar list did not confirm the recorded Project Calendar ID")]
    UnverifiedCalendarListEntry,
    #[error("Calendar API response while writing an event did not include an id")]
    MissingEventId,
    #[error("calendar event was edited directly or has no verified mirror baseline")]
    UnverifiedEvent,
    #[error("Calendar found {count} calendars for one project code; refusing to guess")]
    AmbiguousSummary { count: usize },
}

impl CalendarError {
    fn request(action: &'static str) -> impl FnOnce(reqwest::Error) -> Self {
        move |source| Self::Request { action, source }
    }

    fn response(action: &'static str) -> impl FnOnce(reqwest::Error) -> Self {
        move |source| Self::Response { action, source }
    }
}

/// Create, find, and share a Project calendar.
#[async_trait]
pub trait CalendarService: Send + Sync {
    /// The delegated user's own calendar named `summary`, if exactly one.
    async fn find_calendar(&self, summary: &str) -> Result<Option<ProjectCalendar>, CalendarError>;
    async fn create_calendar(
        &self,
        summary: &str,
        timezone: &str,
    ) -> Result<ProjectCalendar, CalendarError>;
    /// Apply the Project zone to its recorded, deployment-managed calendar.
    async fn reconcile_calendar_timezone(
        &self,
        code: &str,
        id: &str,
        timezone: &str,
    ) -> Result<(), CalendarError>;
    /// Whether a calendar with this id still exists. Checked by id, never by
    /// name, so a renamed calendar is still the recorded one.
    async fn calendar_exists(&self, calendar_id: &str) -> Result<bool, CalendarError>;
    /// Verify a recorded calendar against the Project code and its owning account.
    async fn recorded_calendar_matches(&self, code: &str, id: &str) -> Result<bool, CalendarError> {
        Ok(self.recorded_calendar_problem(code, id).await?.is_none())
    }

    /// Read-only explanation when the recorded calendar cannot be verified.
    async fn recorded_calendar_problem(
        &self,
        code: &str,
        id: &str,
    ) -> Result<Option<&'static str>, CalendarError> {
        let calendar = self.find_calendar(code).await?;
        Ok(calendar
            .is_none_or(|calendar| calendar.id != id)
            .then_some("The provider could not verify the recorded calendar."))
    }

    /// Version of the calendar resource itself, or absence after a completed deletion.
    async fn calendar_etag(&self, calendar_id: &str) -> Result<Option<String>, CalendarError>;
    /// Remove a closed Project's secondary calendar at the verified resource version.
    async fn delete_calendar(&self, calendar_id: &str, etag: &str) -> Result<(), CalendarError>;

    /// Require the selected owner to be the only identity able to change events at retirement.
    async fn verify_retirement_acl(&self, id: &str, owner: &str) -> Result<(), CalendarError>;

    /// Owned secondary calendar IDs and Project codes that can be checked for availability.
    async fn owned_calendar_codes(&self) -> Result<BTreeMap<String, String>, CalendarError>;

    /// Every person the calendar is shared with, owner included.
    async fn members(&self, calendar_id: &str) -> Result<Vec<CalendarMember>, CalendarError>;
    /// Share the calendar with `email` at `role`, without a notification
    /// email. Re-sharing at another role changes the role.
    async fn set_member_role(
        &self,
        calendar_id: &str,
        email: &str,
        role: CalendarRole,
    ) -> Result<(), CalendarError>;

    /// Insert a reader grant without a sharing email. A conflict
    /// is read-only and means a grant already exists.
    async fn grant_reader(&self, calendar_id: &str, email: &str) -> Result<bool, CalendarError>;

    /// Remove a direct reader grant without modifying elevated grants.
    async fn revoke_reader(&self, calendar_id: &str, email: &str) -> Result<(), CalendarError>;

    /// Reject calendars with public or domain access before automated sharing.
    async fn verify_private_acl(&self, calendar_id: &str) -> Result<(), CalendarError>;

    /// Verify that the Firm's delegation can act as this Workspace member.
    async fn verify_workspace_member(&self, email: &str) -> Result<(), CalendarError>;

    /// Verify event access as the participant and add a missing calendar to their list.
    async fn ensure_reader_calendar(
        &self,
        calendar_id: &str,
        email: &str,
    ) -> Result<bool, CalendarError>;

    /// Reconcile upcoming organizer events against the verified roster and saved guest choices.
    /// `assigned` is every firm-side Project participant, including those who are currently ineligible.
    async fn reconcile_project_events(
        &self,
        calendar_id: &str,
        open_project_code: Option<&str>,
        members: &BTreeMap<uuid::Uuid, String>,
        assigned: &BTreeSet<uuid::Uuid>,
        policy: &ProjectGuestPolicy,
    ) -> Result<(), CalendarError>;

    /// Read the complete iCalendar resources on a verified private calendar.
    async fn event_backups(
        &self,
        calendar_id: &str,
    ) -> Result<Vec<CalendarEventBackup>, CalendarError>;

    /// Read a Project Calendar only when its recorded id agrees with the
    /// calendar the deployment owns under the Project code.
    async fn project_events(
        &self,
        project_code: &str,
        recorded_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Option<Vec<ProjectCalendarEvent>>, CalendarError> {
        if !self
            .recorded_calendar_matches(project_code, recorded_id)
            .await?
        {
            return Ok(None);
        }
        self.events_in_window(recorded_id, start, end)
            .await
            .map(Some)
    }

    /// List the events overlapping the bounded half-open window.
    async fn events_in_window(
        &self,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<ProjectCalendarEvent>, CalendarError>;

    /// Find a writable, unclaimed event for this Project and exact calendar slot.
    async fn deadline_slot_match(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<Option<StoredEvent>, CalendarError>;

    /// Insert the event and read back its stored identity.
    async fn insert_event(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError>;

    /// Insert a private solo work block under a caller-chosen Calendar event ID.
    async fn insert_named_work_block(
        &self,
        _calendar_id: &str,
        _event_id: &str,
        _event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        Err(CalendarError::UnverifiedEvent)
    }

    /// Update a verified mirror at its last observed version.
    async fn patch_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError>;

    /// Delete an event. Deleting one already gone succeeds: the desired end
    /// state is what the mirror reconciles to.
    async fn delete_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
    ) -> Result<(), CalendarError>;

    /// Every event on the calendar whose private extended property `key`
    /// carries `value`. The mirror's marker property finds its events in one
    /// paginated read.
    async fn mirrored_events(
        &self,
        calendar_id: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<StoredEvent>, CalendarError>;

    /// One event by its id, including one Google reports deleted. `None` when Google no longer has it at all.
    async fn event(
        &self,
        calendar_id: &str,
        event_id: &str,
    ) -> Result<Option<StoredEvent>, CalendarError>;

    /// Ask Google to post to `address` whenever an event on the calendar changes, naming `channel_id` and `token`.
    async fn watch_events(
        &self,
        calendar_id: &str,
        channel_id: &str,
        address: &str,
        token: &str,
    ) -> Result<WatchedChannel, CalendarError>;

    /// Stop a push channel. Stopping one already gone succeeds.
    async fn stop_channel(&self, channel_id: &str, resource_id: &str) -> Result<(), CalendarError>;
}

/// A push channel Google opened on a calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedChannel {
    /// Google's id for the watched resource, needed to stop the channel.
    pub resource_id: String,
    pub expires_at: DateTime<chrono::Utc>,
}

/// How long a push channel is asked to live; Google may grant less.
const WATCH_TTL_SECONDS: &str = "604800";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchResponse {
    resource_id: String,
    /// Milliseconds since the epoch, as a string.
    expiration: Option<String>,
}

/// Calendar v3 client authenticated as the Workspace service account with
/// domain-wide delegation.
pub struct GoogleCalendar {
    token_source: Arc<dyn google_cloud_token::TokenSource>,
    http: reqwest::Client,
    base_url: String,
    namespace: Option<&'static str>,
    delegated_user: String,
}

impl GoogleCalendar {
    /// Build a client that acts as `delegation.delegated_user`.
    ///
    /// # Errors
    /// [`CalendarError::Authentication`] when no runtime credential exists.
    pub async fn new(
        delegation: &crate::delegation::WorkspaceDelegation,
    ) -> Result<Self, CalendarError> {
        let token_source = delegation
            .token_source(&[CALENDAR_SCOPE])
            .await
            .map_err(|_| CalendarError::Authentication)?;
        Ok(Self::from_parts(
            token_source,
            CALENDAR_BASE_URL,
            &delegation.delegated_user,
        ))
    }

    /// Build from [`CALENDAR_CONFIGURATION_KEYS`], naming every missing key.
    ///
    /// # Errors
    /// [`CalendarError::MissingConfig`] or an authentication failure.
    pub async fn from_env() -> Result<Self, CalendarError> {
        Self::from_lookup(|key| std::env::var(key).ok()).await
    }

    /// Use the Firm's mailbox with the deployment's keyless signing account and naming rules.
    pub async fn for_owner(owner: &str) -> Result<Self, CalendarError> {
        Self::from_lookup(|key| {
            if key == CALENDAR_OWNER_ENV {
                Some(owner.to_owned())
            } else {
                std::env::var(key).ok()
            }
        })
        .await
    }

    /// Verify an explicitly registered private secondary calendar under the attorney's account.
    pub async fn verify_booking_calendar(&self, id: &str) -> Result<(), CalendarError> {
        if !id.ends_with("@group.calendar.google.com") {
            return Err(CalendarError::UnverifiedCalendarMetadata);
        }
        let action = "verifying the attorney's booking calendar";
        let marker = format!(
            "Navigator Booking Availability ({})",
            self.namespace.unwrap_or("production")
        );
        let body = Self::checked(
            self.http
                .get(self.url(&["calendars", id]))
                .bearer_auth(self.token().await?)
                .query(&[("fields", "id,dataOwner,description")])
                .send()
                .await,
            action,
        )?
        .json::<CalendarResource>()
        .await
        .map_err(CalendarError::response(action))?;
        if body.id.as_deref() != Some(id)
            || body.description.as_deref() != Some(marker.as_str())
            || !body
                .data_owner
                .as_deref()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&self.delegated_user))
        {
            return Err(CalendarError::UnverifiedCalendarMetadata);
        }
        self.verify_private_acl(id).await
    }

    async fn from_lookup<F>(get: F) -> Result<Self, CalendarError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let [owner_key, account_key] = CALENDAR_CONFIGURATION_KEYS;
        let value = |key| get(key).filter(|value| !value.trim().is_empty());
        let owner = value(owner_key);
        let account = value(account_key);
        let (delegated_user, service_account) = match (owner, account) {
            (Some(owner), Some(account)) => (owner, account),
            (owner, account) => {
                let missing = [
                    (owner_key, owner.is_none()),
                    (account_key, account.is_none()),
                ]
                .into_iter()
                .filter_map(|(key, missing)| missing.then_some(key))
                .collect::<Vec<_>>()
                .join(" and ");
                return Err(CalendarError::MissingConfig(missing));
            }
        };
        let mut calendar = Self::new(&crate::delegation::WorkspaceDelegation {
            service_account,
            delegated_user,
        })
        .await?;
        calendar.namespace = Some(
            if get("NAVIGATOR_SIMULATED_MATTERS").as_deref() == Some("true") {
                "staging"
            } else {
                "production"
            },
        );
        Ok(calendar)
    }

    async fn is_listed(&self, id: &str, token: &str) -> Result<bool, CalendarError> {
        let action = "checking the participant's calendar list";
        let response = self
            .http
            .get(self.url(&["users", "me", "calendarList", id]))
            .bearer_auth(token)
            .query(&[("fields", "id")])
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let entry = Self::checked(Ok(response), action)?
            .json::<serde_json::Value>()
            .await
            .map_err(CalendarError::response(action))?;
        if entry["id"].as_str() != Some(id) {
            return Err(CalendarError::UnverifiedCalendarListEntry);
        }
        Ok(true)
    }

    async fn ensure_listed(&self, id: &str) -> Result<(), CalendarError> {
        let token = self.token().await?;
        if self.is_listed(id, &token).await? {
            return Ok(());
        }
        let action = "adding the Project Calendar to the participant's list";
        let response = self
            .http
            .post(self.url(&["users", "me", "calendarList"]))
            .bearer_auth(&token)
            .json(&serde_json::json!({"id": id, "selected": true}))
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if response.status() != reqwest::StatusCode::CONFLICT {
            Self::checked(Ok(response), action)?;
        }
        if !self.is_listed(id, &token).await? {
            return Err(CalendarError::UnverifiedCalendarListEntry);
        }
        Ok(())
    }

    async fn owned_entries(
        &self,
        include_hidden: bool,
    ) -> Result<Vec<CalendarListEntry>, CalendarError> {
        let action = "listing calendars";
        let mut found = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let token = self.token().await?;
            let mut query = vec![("minAccessRole", "owner".to_string())];
            if include_hidden {
                query.push(("showHidden", "true".into()));
            }
            if let Some(page) = &page_token {
                query.push(("pageToken", page.clone()));
            }
            let page = Self::checked(
                self.http
                    .get(self.url(&["users", "me", "calendarList"]))
                    .bearer_auth(token)
                    .query(&query)
                    .send()
                    .await,
                action,
            )?
            .json::<CalendarListPage>()
            .await
            .map_err(CalendarError::response(action))?;
            found.extend(page.items);
            page_token = page.next_page_token;
            if page_token.is_none() {
                break;
            }
        }
        Ok(found)
    }

    fn other_namespace(&self, entry: &CalendarListEntry) -> bool {
        entry.description.as_deref().is_some_and(|description| {
            description.starts_with("Navigator Project Calendar (")
                && Some(description) != self.ownership_marker().as_deref()
        })
    }

    fn project_summary<'a>(&self, code: &'a str) -> std::borrow::Cow<'a, str> {
        if self.namespace == Some("staging") {
            format!("staging-{code}").into()
        } else {
            code.into()
        }
    }

    fn ownership_marker(&self) -> Option<String> {
        self.namespace
            .map(|environment| format!("Navigator Project Calendar ({environment})"))
    }

    fn from_parts(
        token_source: Arc<dyn google_cloud_token::TokenSource>,
        base_url: &str,
        delegated_user: &str,
    ) -> Self {
        Self {
            token_source,
            http: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            namespace: None,
            delegated_user: delegated_user.to_owned(),
        }
    }

    async fn token(&self) -> Result<String, CalendarError> {
        let raw = self
            .token_source
            .token()
            .await
            .map_err(|_| CalendarError::Authentication)?;
        Ok(raw.strip_prefix("Bearer ").unwrap_or(&raw).to_string())
    }

    /// `base/<segments...>`, each segment percent-encoded, so an id can never
    /// change the path it is placed in.
    fn url(&self, segments: &[&str]) -> String {
        let mut url = url::Url::parse(&self.base_url).expect("calendar base URL parses");
        url.path_segments_mut()
            .expect("calendar base URL has a path")
            .pop_if_empty()
            .extend(segments);
        url.to_string()
    }

    fn checked(
        response: Result<reqwest::Response, reqwest::Error>,
        action: &'static str,
    ) -> Result<reqwest::Response, CalendarError> {
        let response = response.map_err(CalendarError::request(action))?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(CalendarError::Api {
                action,
                status: response.status().as_u16(),
            })
        }
    }

    /// Stamp the exact representation returned by our write. A concurrent edit
    /// invalidates this precondition and can never become the mirror baseline.
    async fn baseline_event(
        &self,
        calendar_id: &str,
        resource: serde_json::Value,
    ) -> Result<StoredEvent, CalendarError> {
        let action = "recording the event mirror baseline";
        let id = resource["id"]
            .as_str()
            .ok_or(CalendarError::MissingEventId)?;
        let etag = event_etag(&resource).ok_or(CalendarError::UnverifiedEvent)?;
        if resource["summary"].as_str().is_none()
            || resource["start"].is_null()
            || resource["end"].is_null()
        {
            return Err(CalendarError::UnverifiedEvent);
        }
        let sha = event_fingerprint(&resource);
        let content = content_fingerprint(&resource);
        let patch = serde_json::json!({"extendedProperties":{"private":{(BASELINE):sha,(CONTENT_BASELINE):content}}});
        let confirmed = Self::checked(
            self.http
                .patch(self.url(&["calendars", calendar_id, "events", id]))
                .bearer_auth(self.token().await?)
                .header(reqwest::header::IF_MATCH, etag)
                .query(&[
                    ("sendUpdates", "none"),
                    ("supportsAttachments", "true"),
                    ("conferenceDataVersion", "1"),
                ])
                .json(&patch)
                .send()
                .await,
            action,
        )?
        .json::<serde_json::Value>()
        .await
        .map_err(CalendarError::response(action))?;
        if confirmed["id"] != resource["id"]
            || confirmed["extendedProperties"]["private"][BASELINE] != sha
        {
            return Err(CalendarError::UnverifiedEvent);
        }
        // The baseline stamp changes the ETag. Verify Google's complete response too.
        let stored = stored_event(&confirmed)?;
        stored
            .writable_etag
            .as_ref()
            .ok_or(CalendarError::UnverifiedEvent)?;
        Ok(stored)
    }

    async fn insert(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
        event_id: Option<&str>,
    ) -> Result<StoredEvent, CalendarError> {
        let action = "inserting an event";
        let token = self.token().await?;
        let guests = invited_guests(&event.private_properties);
        let mut body = serde_json::json!(event_body(event));
        if let Some(id) = event_id {
            body["id"] = id.into();
        }
        let stored = Self::checked(
            self.http
                .post(self.url(&["calendars", calendar_id, "events"]))
                .bearer_auth(token)
                .query(&[("sendUpdates", send_updates(!guests.is_empty()))])
                .json(&body)
                .send()
                .await,
            action,
        )?
        .json::<serde_json::Value>()
        .await
        .map_err(CalendarError::response(action))?;
        if event_id.is_some_and(|id| stored["id"] != id) {
            return Err(CalendarError::UnverifiedEvent);
        }
        verify_guest_write(&stored, &event.private_properties)?;
        self.baseline_event(calendar_id, stored).await
    }

    async fn event_resource(
        &self,
        calendar_id: &str,
        event_id: &str,
    ) -> Result<Option<serde_json::Value>, CalendarError> {
        let action = "reading an event";
        let token = self.token().await?;
        let response = self
            .http
            .get(self.url(&["calendars", calendar_id, "events", event_id]))
            .bearer_auth(token)
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        match response.status().as_u16() {
            404 | 410 => Ok(None),
            status if (200..300).contains(&status) => response
                .json()
                .await
                .map(Some)
                .map_err(CalendarError::response(action)),
            status => Err(CalendarError::Api { action, status }),
        }
    }

    async fn list_events<T: serde::de::DeserializeOwned>(
        &self,
        calendar_id: &str,
        action: &'static str,
        options: &[(&str, &str)],
    ) -> Result<Vec<T>, CalendarError> {
        self.list_event_resources(&["calendars", calendar_id, "events"], action, options)
            .await
    }

    async fn list_event_resources<T: serde::de::DeserializeOwned>(
        &self,
        path: &[&str],
        action: &'static str,
        options: &[(&str, &str)],
    ) -> Result<Vec<T>, CalendarError> {
        let mut events = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let token = self.token().await?;
            let mut query = options.to_vec();
            if let Some(page) = &page_token {
                query.push(("pageToken", page));
            }
            let page = Self::checked(
                self.http
                    .get(self.url(path))
                    .bearer_auth(token)
                    .query(&query)
                    .send()
                    .await,
                action,
            )?
            .json::<EventPage<T>>()
            .await
            .map_err(CalendarError::response(action))?;
            events.extend(page.items);
            page_token = page.next_page_token;
            if page_token.is_none() {
                return Ok(events);
            }
        }
    }

    async fn acl_rules(&self, calendar_id: &str) -> Result<Vec<AclRule>, CalendarError> {
        let action = "listing calendar sharing";
        let mut rules = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let token = self.token().await?;
            let mut query = Vec::new();
            if let Some(page) = &page_token {
                query.push(("pageToken", page.clone()));
            }
            let page = Self::checked(
                self.http
                    .get(self.url(&["calendars", calendar_id, "acl"]))
                    .bearer_auth(token)
                    .query(&query)
                    .send()
                    .await,
                action,
            )?
            .json::<AclPage>()
            .await
            .map_err(CalendarError::response(action))?;
            rules.extend(page.items);
            page_token = page.next_page_token;
            if page_token.is_none() {
                return Ok(rules);
            }
        }
    }
    async fn user_acl_rules(&self, calendar_id: &str) -> Result<Vec<AclRule>, CalendarError> {
        Ok(self
            .acl_rules(calendar_id)
            .await?
            .into_iter()
            .filter(|rule| rule.scope.kind == "user")
            .collect())
    }
}

#[async_trait]
impl CalendarService for GoogleCalendar {
    async fn reconcile_project_events(
        &self,
        calendar_id: &str,
        open_project_code: Option<&str>,
        members: &BTreeMap<uuid::Uuid, String>,
        assigned: &BTreeSet<uuid::Uuid>,
        policy: &ProjectGuestPolicy,
    ) -> Result<(), CalendarError> {
        let now = chrono::Utc::now();
        let from = now.to_rfc3339();
        let fields = "nextPageToken,items(id,etag,summary,organizer(email,self),status,locked,recurrence,attendees,attendeesOmitted,extendedProperties/private)";
        let read = "reading upcoming Project Calendar events";
        let upcoming = self
            .list_events::<MembershipEvent>(
                calendar_id,
                read,
                &[("fields", fields), ("timeMin", &from)],
            )
            .await?;
        let mut events = BTreeMap::new();
        for event in upcoming {
            if event.recurrence.is_empty() {
                events.insert(event.id.clone(), event);
                continue;
            }
            // A master patch would also change past occurrences. Read finite series to their
            // end, and advance a rolling window on each pass for rules that repeat forever.
            let until = (now + chrono::Duration::days(366)).to_rfc3339();
            let mut options = vec![("fields", fields), ("timeMin", &from[..])];
            if event.recurrence.iter().any(|rule| {
                rule.starts_with("RRULE:") && !rule.contains("UNTIL=") && !rule.contains("COUNT=")
            }) {
                options.push(("timeMax", &until));
            }
            let path = ["calendars", calendar_id, "events", &event.id, "instances"];
            for instance in self
                .list_event_resources::<MembershipEvent>(&path, read, &options)
                .await?
            {
                events.insert(instance.id.clone(), instance);
            }
        }
        let mut incomplete = None;
        for event in events.into_values() {
            let desired = event_project_guests(
                policy,
                Some(&event.id),
                members,
                Some(&event.extended_properties.private),
                assigned,
            );
            let desired_refs: BTreeMap<_, _> = desired
                .iter()
                .map(|(id, email)| (*id, email.as_str()))
                .collect();
            let patch = match event.membership_patch(open_project_code, &desired_refs) {
                Ok(Some(patch)) => patch,
                Ok(None) => continue,
                Err(error) => {
                    incomplete = Some(error);
                    continue;
                }
            };
            let marked = invited_guests(&event.extended_properties.private);
            let notify = patch.get("attendees").is_some()
                && event.attendees.iter().all(|guest| {
                    guest["organizer"] == true
                        || guest["email"]
                            .as_str()
                            .is_some_and(|email| marked.contains(email))
                });
            Self::checked(
                self.http
                    .patch(self.url(&["calendars", calendar_id, "events", &event.id]))
                    .bearer_auth(self.token().await?)
                    .header(reqwest::header::IF_MATCH, event.etag)
                    .query(&[
                        ("sendUpdates", send_updates(notify)),
                        ("supportsAttachments", "true"),
                        ("conferenceDataVersion", "1"),
                    ])
                    .json(&patch)
                    .send()
                    .await,
                "updating a Project Calendar event",
            )?;
        }
        incomplete.map_or(Ok(()), Err)
    }

    async fn event_backups(
        &self,
        calendar_id: &str,
    ) -> Result<Vec<CalendarEventBackup>, CalendarError> {
        self.caldav_events(calendar_id).await
    }

    async fn events_in_window(
        &self,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<ProjectCalendarEvent>, CalendarError> {
        let start = start.to_rfc3339();
        let end = end.to_rfc3339();
        self.list_events(
            calendar_id,
            "listing project calendar events",
            &[
                ("timeMin", &start),
                ("timeMax", &end),
                ("singleEvents", "true"),
                ("orderBy", "startTime"),
                (
                    "fields",
                    "nextPageToken,items(id,iCalUID,summary,start,end,transparency,visibility,organizer/self,status,locked,extendedProperties/private)",
                ),
            ],
        )
        .await
    }
    async fn find_calendar(&self, summary: &str) -> Result<Option<ProjectCalendar>, CalendarError> {
        let summary = self.project_summary(summary);
        let marker = self.ownership_marker();
        let found: Vec<_> = self
            .owned_entries(false)
            .await?
            .into_iter()
            .filter(|entry| {
                entry.summary.as_deref() == Some(summary.as_ref())
                    && marker
                        .as_ref()
                        .is_none_or(|expected| entry.description.as_ref() == Some(expected))
            })
            .map(|entry| ProjectCalendar {
                id: entry.id,
                summary: summary.to_string(),
            })
            .collect();
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            count => Err(CalendarError::AmbiguousSummary { count }),
        }
    }

    async fn create_calendar(
        &self,
        summary: &str,
        timezone: &str,
    ) -> Result<ProjectCalendar, CalendarError> {
        let summary = self.project_summary(summary);
        let mut body = serde_json::json!({ "summary": summary.as_ref(), "timeZone": timezone });
        if let Some(marker) = self.ownership_marker() {
            body["description"] = marker.into();
        }
        let action = "creating a calendar";
        let token = self.token().await?;
        let created = Self::checked(
            self.http
                .post(self.url(&["calendars"]))
                .bearer_auth(token)
                .json(&body)
                .send()
                .await,
            action,
        )?
        .json::<CalendarResource>()
        .await
        .map_err(CalendarError::response(action))?;
        let id = created
            .id
            .filter(|id| !id.is_empty())
            .ok_or(CalendarError::MissingCalendarId)?;
        tracing::info!(
            project_code = summary.as_ref(),
            outcome = "created",
            "Project calendar provisioning completed"
        );
        Ok(ProjectCalendar {
            id,
            summary: summary.to_string(),
        })
    }

    async fn reconcile_calendar_timezone(
        &self,
        code: &str,
        id: &str,
        timezone: &str,
    ) -> Result<(), CalendarError> {
        let Some(marker) = self.ownership_marker() else {
            return Ok(());
        };
        let action = "reading the managed Project Calendar time zone";
        let token = self.token().await?;
        let url = self.url(&["calendars", id]);
        let resource = Self::checked(
            self.http
                .get(&url)
                .bearer_auth(&token)
                .query(&[("fields", "id,etag,summary,description,dataOwner,timeZone")])
                .send()
                .await,
            action,
        )?
        .json::<CalendarResource>()
        .await
        .map_err(CalendarError::response(action))?;
        if resource.id.as_deref() != Some(id)
            || resource.summary.as_deref() != Some(self.project_summary(code).as_ref())
        {
            return Err(CalendarError::UnverifiedCalendarMetadata);
        }
        // A hand-built calendar can be explicitly linked and remains user-managed.
        if resource.description.as_deref() != Some(marker.as_str()) {
            return Ok(());
        }
        if !resource
            .data_owner
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(&self.delegated_user))
        {
            return Err(CalendarError::UnverifiedCalendarMetadata);
        }
        if resource.time_zone.as_deref() == Some(timezone) {
            return Ok(());
        }
        let version = resource
            .etag
            .filter(|etag| !etag.is_empty())
            .ok_or(CalendarError::UnverifiedCalendarMetadata)?;
        Self::checked(
            self.http
                .patch(url)
                .bearer_auth(token)
                .header(reqwest::header::IF_MATCH, version)
                .json(&serde_json::json!({"timeZone":timezone}))
                .send()
                .await,
            "setting the managed Project Calendar time zone",
        )?;
        Ok(())
    }

    async fn calendar_exists(&self, calendar_id: &str) -> Result<bool, CalendarError> {
        let action = "reading a calendar";
        let token = self.token().await?;
        let response = self
            .http
            .get(self.url(&["calendars", calendar_id]))
            .bearer_auth(token)
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        match response.status().as_u16() {
            status if (200..300).contains(&status) => {
                let Some(marker) = self.ownership_marker() else {
                    return Ok(true);
                };
                let calendar: CalendarListEntry = response
                    .json()
                    .await
                    .map_err(CalendarError::response(action))?;
                Ok(calendar.description.as_deref() == Some(marker.as_str()))
            }
            404 | 410 => Ok(false),
            status => Err(CalendarError::Api { action, status }),
        }
    }

    async fn recorded_calendar_problem(
        &self,
        code: &str,
        id: &str,
    ) -> Result<Option<&'static str>, CalendarError> {
        let action = "verifying the recorded Project Calendar owner and name";
        let response = self
            .http
            .get(self.url(&["users", "me", "calendarList", id]))
            .bearer_auth(self.token().await?)
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if matches!(response.status().as_u16(), 404 | 410) {
            let resource = self
                .http
                .get(self.url(&["calendars", id]))
                .bearer_auth(self.token().await?)
                .send()
                .await
                .map_err(CalendarError::request(action))?;
            return Ok(Some(match resource.status().as_u16() {
                200..=299 => "The calendar exists but is absent from the delegated owner's calendar list.",
                403 => "The delegated account cannot access the recorded calendar.",
                410 => "The provider reports that the recorded calendar was deleted.",
                404 => "The calendar is missing or hidden from the delegated account. Confirm with its owner.",
                status => return Err(CalendarError::Api { action, status }),
            }));
        }
        let entry = Self::checked(Ok(response), action)?
            .json::<CalendarListEntry>()
            .await
            .map_err(CalendarError::response(action))?;
        // A manually linked calendar can lack a Navigator marker. An explicit
        // marker for another deployment can never be adopted.
        Ok(if entry.id != id {
            Some("The provider returned a different calendar ID.")
        } else if entry.primary {
            Some("A primary calendar cannot be a Project Calendar.")
        } else if self.other_namespace(&entry) {
            Some("The recorded calendar belongs to another deployment.")
        } else if entry.access_role.as_deref() != Some("owner") {
            Some("The delegated account does not own the recorded calendar.")
        } else if entry.summary.as_deref() != Some(self.project_summary(code).as_ref()) {
            Some("The recorded calendar name differs from the expected Project calendar name.")
        } else {
            None
        })
    }

    async fn calendar_etag(&self, id: &str) -> Result<Option<String>, CalendarError> {
        let action = "reading the calendar version";
        let response = self
            .http
            .get(self.url(&["calendars", id]))
            .bearer_auth(self.token().await?)
            .query(&[("fields", "id,etag")])
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if matches!(response.status().as_u16(), 404 | 410) {
            return Ok(None);
        }
        let resource = Self::checked(Ok(response), action)?
            .json::<CalendarResource>()
            .await
            .map_err(CalendarError::response(action))?;
        if resource.id.as_deref() != Some(id) {
            return Err(CalendarError::InvalidEventBackup);
        }
        resource
            .etag
            .filter(|etag| !etag.is_empty())
            .map(Some)
            .ok_or(CalendarError::InvalidEventBackup)
    }

    async fn delete_calendar(&self, id: &str, etag: &str) -> Result<(), CalendarError> {
        let action = "deleting the archived secondary calendar";
        Self::checked(
            self.http
                .delete(self.url(&["calendars", id]))
                .bearer_auth(self.token().await?)
                .header(reqwest::header::IF_MATCH, etag)
                .send()
                .await,
            action,
        )?;
        Ok(())
    }

    async fn verify_retirement_acl(&self, id: &str, owner: &str) -> Result<(), CalendarError> {
        let mut owner_found = false;
        for rule in self.acl_rules(id).await? {
            if rule.role == "owner"
                && rule.scope.kind == "user"
                && rule
                    .scope
                    .value
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(owner))
            {
                owner_found = true;
            } else if !matches!(rule.role.as_str(), "none" | "freeBusyReader" | "reader") {
                return Err(CalendarError::Api {
                    action: "verifying the closed calendar has a single writer",
                    status: 409,
                });
            }
        }
        if !owner_found {
            return Err(CalendarError::Api {
                action: "verifying the closed calendar owner",
                status: 403,
            });
        }
        Ok(())
    }

    async fn owned_calendar_codes(&self) -> Result<BTreeMap<String, String>, CalendarError> {
        let mut codes = BTreeMap::new();
        for entry in self.owned_entries(true).await? {
            if entry.primary
                || self.other_namespace(&entry)
                || entry.access_role.as_deref() != Some("owner")
            {
                continue;
            }
            if let Some(summary) = entry.summary {
                let code = if self.namespace == Some("staging") {
                    let Some(code) = summary.strip_prefix("staging-") else {
                        continue;
                    };
                    code.to_owned()
                } else {
                    summary
                };
                codes.insert(entry.id, code);
            }
        }
        Ok(codes)
    }

    async fn members(&self, calendar_id: &str) -> Result<Vec<CalendarMember>, CalendarError> {
        Ok(self
            .user_acl_rules(calendar_id)
            .await?
            .into_iter()
            .filter_map(|rule| {
                Some(CalendarMember {
                    email: rule.scope.value?,
                    role: CalendarRole::from_api(&rule.role)?,
                })
            })
            .collect())
    }

    async fn grant_reader(&self, calendar_id: &str, email: &str) -> Result<bool, CalendarError> {
        let token = self.token().await?;
        let action = "granting calendar access";
        let response = self
            .http
            .post(self.url(&["calendars", calendar_id, "acl"]))
            .bearer_auth(token)
            .query(&[("sendNotifications", "false")])
            .json(&serde_json::json!({
                "role": "reader",
                "scope": { "type": "user", "value": email },
            }))
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if response.status().as_u16() == 409 {
            return Ok(false);
        }
        Self::checked(Ok(response), action)?;
        Ok(true)
    }

    async fn revoke_reader(&self, calendar_id: &str, email: &str) -> Result<(), CalendarError> {
        let action = "revoking a calendar reader";
        let Some(rule) = self
            .user_acl_rules(calendar_id)
            .await?
            .into_iter()
            .find(|rule| {
                rule.role == "reader"
                    && rule
                        .scope
                        .value
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(email))
            })
        else {
            return Ok(());
        };
        let id = rule.id.ok_or(CalendarError::Api {
            action,
            status: 409,
        })?;
        let mut request = self
            .http
            .delete(self.url(&["calendars", calendar_id, "acl", &id]))
            .bearer_auth(self.token().await?);
        if let Some(etag) = rule.etag {
            request = request.header(reqwest::header::IF_MATCH, etag);
        }
        let response = request
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if !matches!(response.status().as_u16(), 404 | 410) {
            Self::checked(Ok(response), action)?;
        }
        if self.members(calendar_id).await?.iter().any(|member| {
            member.role == CalendarRole::Reader && member.email.eq_ignore_ascii_case(email)
        }) {
            return Err(CalendarError::Api {
                action,
                status: 409,
            });
        }
        Ok(())
    }

    async fn verify_private_acl(&self, calendar_id: &str) -> Result<(), CalendarError> {
        if self.acl_rules(calendar_id).await?.iter().any(|rule| {
            matches!(rule.scope.kind.as_str(), "default" | "domain") && rule.role != "none"
        }) {
            return Err(CalendarError::Api {
                action: "Project Calendar has public or domain access",
                status: 403,
            });
        }
        Ok(())
    }

    async fn verify_workspace_member(&self, email: &str) -> Result<(), CalendarError> {
        Self::for_owner(email).await?.token().await.map(|_| ())
    }

    async fn ensure_reader_calendar(
        &self,
        calendar_id: &str,
        email: &str,
    ) -> Result<bool, CalendarError> {
        let participant = Self::for_owner(email).await?;
        let action = "reading Project Calendar as the assigned participant";
        let response = participant
            .http
            .get(participant.url(&["calendars", calendar_id, "events"]))
            .bearer_auth(participant.token().await?)
            .query(&[("maxResults", "1"), ("fields", "accessRole")])
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if matches!(response.status().as_u16(), 403 | 404) {
            return Ok(false);
        }
        let list = Self::checked(Ok(response), action)?
            .json::<serde_json::Value>()
            .await
            .map_err(CalendarError::response(action))?;
        let readable = matches!(
            CalendarRole::from_api(list["accessRole"].as_str().unwrap_or_default()),
            Some(CalendarRole::Reader | CalendarRole::Writer | CalendarRole::Owner)
        );
        if readable {
            participant.ensure_listed(calendar_id).await?;
        }
        Ok(readable)
    }

    async fn set_member_role(
        &self,
        calendar_id: &str,
        email: &str,
        role: CalendarRole,
    ) -> Result<(), CalendarError> {
        let token = self.token().await?;
        let action = "sharing a calendar";
        let response = self
            .http
            .post(self.url(&["calendars", calendar_id, "acl"]))
            .bearer_auth(&token)
            .query(&[("sendNotifications", "false")])
            .json(&serde_json::json!({
                "role": role.api_value(),
                "scope": { "type": "user", "value": email },
            }))
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            let existing = self
                .user_acl_rules(calendar_id)
                .await?
                .into_iter()
                .find(|rule| {
                    rule.scope
                        .value
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(email))
                })
                .ok_or(CalendarError::Api {
                    action,
                    status: 409,
                })?;
            if existing.role == "owner" {
                return Ok(());
            }
            let rule_id = existing.id.ok_or(CalendarError::Api {
                action,
                status: 409,
            })?;
            Self::checked(
                self.http
                    .patch(self.url(&["calendars", calendar_id, "acl", &rule_id]))
                    .bearer_auth(token)
                    .query(&[("sendNotifications", "false")])
                    .json(&serde_json::json!({ "role": role.api_value() }))
                    .send()
                    .await,
                action,
            )?;
        } else {
            Self::checked(Ok(response), action)?;
        }
        tracing::info!(
            role = role.api_value(),
            outcome = "shared",
            "Project calendar sharing reconciliation completed"
        );
        Ok(())
    }

    async fn deadline_slot_match(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<Option<StoredEvent>, CalendarError> {
        // Civil dates can start on a different UTC day in the calendar's zone.
        let padding = if matches!(event.timing, EventTiming::AllDay(_)) {
            chrono::TimeDelta::days(2)
        } else {
            chrono::TimeDelta::seconds(1)
        };
        let start = (event.start - padding).to_rfc3339();
        let end = (event.start + padding).to_rfc3339();
        let rows = self
            .list_events::<serde_json::Value>(
                calendar_id,
                "checking existing events",
                &[
                    ("timeMin", &start),
                    ("timeMax", &end),
                    ("singleEvents", "true"),
                ],
            )
            .await?;
        deadline_slot_match(rows, event, calendar_id == "primary")
    }

    async fn insert_event(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        self.insert(calendar_id, event, None).await
    }

    async fn insert_named_work_block(
        &self,
        calendar_id: &str,
        event_id: &str,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        match self.insert(calendar_id, event, Some(event_id)).await {
            Err(CalendarError::Api {
                action: "inserting an event",
                status: 409,
            }) => {
                let resource = self
                    .event_resource(calendar_id, event_id)
                    .await?
                    .ok_or(CalendarError::UnverifiedEvent)?;
                let stored = stored_event(&resource)?;
                if stored.id != event_id || !matches_named_work_block(&resource, &stored, event) {
                    return Err(CalendarError::UnverifiedEvent);
                }
                if stored.has_baseline() {
                    return Ok(stored);
                }
                self.baseline_event(calendar_id, resource).await
            }
            result => result,
        }
    }

    async fn patch_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        let action = "updating an event";
        let etag = previous
            .writable_etag
            .as_deref()
            .ok_or(CalendarError::UnverifiedEvent)?;
        let token = self.token().await?;
        let mut body = serde_json::json!(event_body(event));
        let before = invited_guests(&previous.private_properties);
        let after = invited_guests(&event.private_properties);
        if before == after {
            // Leave the provider's existing attendee objects, including RSVPs, intact.
            if let Some(body) = body.as_object_mut() {
                body.remove("attendees");
            }
        } else {
            let mut attendees = previous.attendees.clone();
            attendees.retain(|guest| {
                guest["resource"] == true
                    || guest["organizer"] == true
                    || guest["email"]
                        .as_str()
                        .is_none_or(|email| !before.contains(email) || after.contains(email))
            });
            for email in after.difference(&before) {
                if !attendees.iter().any(|g| {
                    g["email"]
                        .as_str()
                        .is_some_and(|e| e.eq_ignore_ascii_case(email))
                }) {
                    attendees.push(serde_json::json!({"email":email}));
                }
            }
            body["attendees"] = attendees.into();
        }
        for key in previous.private_properties.keys().filter(|key| {
            key.starts_with(INVITED_GUEST_PREFIX)
                || key.as_str() == PROJECT_GUESTS
                || [KEPT_DESCRIPTION, KEPT_LOCATION, KEPT_COLOR].contains(&key.as_str())
        }) {
            if !event.private_properties.contains_key(key) {
                body["extendedProperties"]["private"][key] = serde_json::Value::Null;
            }
        }
        if event.private_properties.contains_key(PROJECT_GUESTS) {
            body["location"] = "".into();
        }
        let stored = Self::checked(
            self.http
                .patch(self.url(&["calendars", calendar_id, "events", &previous.id]))
                .header(reqwest::header::IF_MATCH, etag)
                .query(&[
                    (
                        "sendUpdates",
                        send_updates(!before.is_empty() || !after.is_empty()),
                    ),
                    ("supportsAttachments", "true"),
                    ("conferenceDataVersion", "1"),
                ])
                .bearer_auth(token)
                .json(&body)
                .send()
                .await,
            action,
        )?
        .json::<serde_json::Value>()
        .await
        .map_err(CalendarError::response(action))?;
        if stored["id"].as_str() != Some(&previous.id) {
            return Err(CalendarError::UnverifiedEvent);
        }
        verify_guest_write(&stored, &event.private_properties)?;
        self.baseline_event(calendar_id, stored).await
    }

    async fn delete_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
    ) -> Result<(), CalendarError> {
        let action = "deleting an event";
        let etag = previous
            .writable_etag
            .as_deref()
            .ok_or(CalendarError::UnverifiedEvent)?;
        let token = self.token().await?;
        let response = self
            .http
            .delete(self.url(&["calendars", calendar_id, "events", &previous.id]))
            .header(reqwest::header::IF_MATCH, etag)
            .bearer_auth(token)
            .query(&[(
                "sendUpdates",
                send_updates(!invited_guests(&previous.private_properties).is_empty()),
            )])
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        match response.status().as_u16() {
            status if (200..300).contains(&status) => Ok(()),
            // The event a reconcile was about to delete someone else already
            // deleted; the end state is the same.
            404 | 410 => Ok(()),
            status => Err(CalendarError::Api { action, status }),
        }
    }

    async fn mirrored_events(
        &self,
        calendar_id: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<StoredEvent>, CalendarError> {
        let filter = format!("{key}={value}");
        self.list_events::<serde_json::Value>(
            calendar_id,
            "listing mirrored events",
            &[("privateExtendedProperty", &filter), ("maxResults", "250")],
        )
        .await?
        .iter()
        .map(stored_event)
        .collect()
    }

    async fn event(
        &self,
        calendar_id: &str,
        event_id: &str,
    ) -> Result<Option<StoredEvent>, CalendarError> {
        self.event_resource(calendar_id, event_id)
            .await?
            .as_ref()
            .map(stored_event)
            .transpose()
    }

    async fn watch_events(
        &self,
        calendar_id: &str,
        channel_id: &str,
        address: &str,
        token: &str,
    ) -> Result<WatchedChannel, CalendarError> {
        let action = "opening a calendar push channel";
        let bearer = self.token().await?;
        let response = Self::checked(
            self.http
                .post(self.url(&["calendars", calendar_id, "events", "watch"]))
                .bearer_auth(bearer)
                .json(&serde_json::json!({
                    "id": channel_id,
                    "type": "web_hook",
                    "address": address,
                    "token": token,
                    "params": { "ttl": WATCH_TTL_SECONDS },
                }))
                .send()
                .await,
            action,
        )?
        .json::<WatchResponse>()
        .await
        .map_err(CalendarError::response(action))?;
        let ttl = WATCH_TTL_SECONDS.parse::<i64>().unwrap_or(604_800);
        let expires_at = response
            .expiration
            .and_then(|ms| ms.parse::<i64>().ok())
            .and_then(DateTime::<chrono::Utc>::from_timestamp_millis)
            .unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::seconds(ttl));
        Ok(WatchedChannel {
            resource_id: response.resource_id,
            expires_at,
        })
    }

    async fn stop_channel(&self, channel_id: &str, resource_id: &str) -> Result<(), CalendarError> {
        let action = "stopping a calendar push channel";
        let bearer = self.token().await?;
        let response = self
            .http
            .post(self.url(&["channels", "stop"]))
            .bearer_auth(bearer)
            .json(&serde_json::json!({ "id": channel_id, "resourceId": resource_id }))
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        match response.status().as_u16() {
            status if (200..300).contains(&status) => Ok(()),
            404 | 410 => Ok(()),
            status => Err(CalendarError::Api { action, status }),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarListPage {
    #[serde(default)]
    items: Vec<CalendarListEntry>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarListEntry {
    #[serde(default)]
    primary: bool,
    id: String,
    access_role: Option<String>,
    summary: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarResource {
    summary: Option<String>,
    description: Option<String>,
    data_owner: Option<String>,
    time_zone: Option<String>,
    id: Option<String>,
    etag: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AclPage {
    #[serde(default)]
    items: Vec<AclRule>,
    next_page_token: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct AclRule {
    etag: Option<String>,
    id: Option<String>,
    role: String,
    scope: AclScope,
}

#[derive(Deserialize, Serialize)]
struct AclScope {
    #[serde(rename = "type")]
    kind: String,
    value: Option<String>,
}

/// One page of a filtered events read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: Deserialize<'de>"))]
struct EventPage<T> {
    items: Vec<T>,
    next_page_token: Option<String>,
    default_reminders: Option<Vec<InvitationReminder>>,
}

#[derive(Deserialize)]
struct EventOrganizer {
    #[serde(rename = "self", default)]
    owns_event: bool,
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MembershipEvent {
    id: String,
    etag: String,
    #[serde(default)]
    recurrence: Vec<String>,
    summary: Option<String>,
    organizer: Option<EventOrganizer>,
    status: Option<String>,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    attendees: Vec<serde_json::Value>,
    #[serde(default)]
    attendees_omitted: bool,
    #[serde(default)]
    extended_properties: EventExtendedProperties,
}

impl MembershipEvent {
    fn membership_patch(
        &self,
        code: Option<&str>,
        desired: &BTreeMap<uuid::Uuid, &str>,
    ) -> Result<Option<serde_json::Value>, CalendarError> {
        let Some(organizer) = self
            .organizer
            .as_ref()
            .filter(|organizer| organizer.owns_event)
        else {
            return Ok(None);
        };
        if self.status.as_deref() == Some("cancelled") {
            return Ok(None);
        }
        let mut patch = serde_json::Map::new();
        if let Some(code) = code.filter(|_| !self.locked) {
            let title = model::projects::calendar_event_title(
                code,
                self.summary.as_deref().unwrap_or_default(),
            );
            if self.summary.as_deref() != Some(&title) {
                patch.insert("summary".into(), title.into());
            }
        }
        let attendees_writable = !self.attendees_omitted && !self.locked;
        let person_address = |guest: &serde_json::Value| {
            if guest["organizer"].as_bool() == Some(true)
                || guest["resource"].as_bool() == Some(true)
            {
                return None;
            }
            let email = guest["email"].as_str()?.trim().to_ascii_lowercase();
            (!organizer
                .email
                .as_ref()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&email)))
            .then_some(email)
        };
        let private = &self.extended_properties.private;
        // The mirror redacts source details before enabling guest invitations.
        let invite = private
            .get("navigator_mirror")
            .is_none_or(|kind| kind != "deadline")
            || private
                .get(PROJECT_GUESTS)
                .is_some_and(|value| value == "open");
        let wanted: BTreeSet<_> = desired.values().copied().collect();
        let mut markers = serde_json::Map::new();
        let mut removed = BTreeSet::new();
        for (key, email) in private {
            if key.starts_with(INVITED_GUEST_PREFIX) && !wanted.contains(email.as_str()) {
                removed.insert(email.to_ascii_lowercase());
                markers.insert(key.clone(), serde_json::Value::Null);
            }
        }
        let mut guests: Vec<_> = self
            .attendees
            .iter()
            .filter(|guest| !person_address(guest).is_some_and(|email| removed.contains(&email)))
            .cloned()
            .collect();
        let mut present: BTreeSet<_> = guests
            .iter()
            .filter_map(|g| g["email"].as_str())
            .chain(organizer.email.as_deref())
            .map(str::to_ascii_lowercase)
            .collect();
        if invite {
            for (id, email) in desired {
                if present.insert(email.to_ascii_lowercase()) {
                    guests.push(serde_json::json!({"email":email}));
                    markers.insert(
                        format!("{INVITED_GUEST_PREFIX}{}", id.simple()),
                        (*email).into(),
                    );
                }
            }
        }
        if guests != self.attendees {
            patch.insert("attendees".into(), serde_json::Value::Array(guests));
        }
        if !attendees_writable
            && (!markers.is_empty() || (self.attendees_omitted && !wanted.is_empty()))
        {
            return Err(CalendarError::Api {
                action: "verifying Project event guests",
                status: 409,
            });
        }
        if !markers.is_empty() {
            patch.insert(
                "extendedProperties".into(),
                serde_json::json!({"private":markers}),
            );
        }
        Ok((!patch.is_empty()).then_some(serde_json::Value::Object(patch)))
    }
}

/// The `extendedProperties` object; only the `private` map is ours.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct EventExtendedProperties {
    #[serde(default)]
    private: BTreeMap<String, String>,
}

/// The event body Navigator writes. `end` is one minute after `start`: a
/// zero-length event vanishes from most calendar views, so every Deadline
/// holds at least a one-minute block.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventBody<'a> {
    summary: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    visibility: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_id: Option<&'a str>,
    start: EventTime,
    end: EventTime,
    status: &'static str,
    transparency: &'static str,
    sequence: i32,
    reminders: EventReminders,
    #[serde(skip_serializing_if = "Option::is_none")]
    attendees: Option<Vec<EventGuest<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    guests_can_invite_others: Option<bool>,
    extended_properties: EventExtendedProperties,
}

#[derive(Serialize)]
struct EventGuest<'a> {
    email: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum EventTime {
    DateTime(String),
    Date(chrono::NaiveDate),
}

impl From<EventTime> for ProjectCalendarEventTime {
    fn from(time: EventTime) -> Self {
        match time {
            EventTime::DateTime(value) => Self {
                date_time: Some(value),
                date: None,
            },
            EventTime::Date(value) => Self {
                date: Some(value.to_string()),
                date_time: None,
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventReminders {
    use_default: bool,
    overrides: Vec<EventReminder>,
}

#[derive(Serialize)]
struct EventReminder {
    method: &'static str,
    minutes: i64,
}

/// Calendar identity within one Project. Timed slots compare instants across UTC offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CalendarSlot {
    Timed(DateTime<FixedOffset>, DateTime<FixedOffset>),
    AllDay(chrono::NaiveDate),
}

impl CalendarEvent {
    #[must_use]
    pub fn upcoming(&self) -> bool {
        let now = chrono::Utc::now();
        match self.slot() {
            CalendarSlot::Timed(_, end) => end > now,
            CalendarSlot::AllDay(date) => {
                date >= now.with_timezone(self.start.offset()).date_naive()
            }
        }
    }

    #[must_use]
    pub fn slot(&self) -> CalendarSlot {
        match self.timing {
            EventTiming::AllDay(day) => CalendarSlot::AllDay(day),
            EventTiming::BusyUntil(end) => CalendarSlot::Timed(self.start, end),
            timing => {
                let minutes = if let EventTiming::Hearing(minutes) = timing {
                    i64::from(minutes)
                } else {
                    1
                };
                CalendarSlot::Timed(self.start, self.start + chrono::Duration::minutes(minutes))
            }
        }
    }
}

impl CalendarSlot {
    fn matches(self, row: &serde_json::Value) -> bool {
        match self {
            Self::Timed(start, end) => {
                let instant = |key: &str| {
                    row[key]["dateTime"]
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                };
                instant("start") == Some(start) && instant("end") == Some(end)
            }
            Self::AllDay(day) => {
                let date = |key: &str| {
                    row[key]["date"]
                        .as_str()
                        .and_then(|s| s.parse::<chrono::NaiveDate>().ok())
                };
                date("start") == Some(day) && date("end") == day.succ_opt()
            }
        }
    }
}

fn event_body(event: &CalendarEvent) -> EventBody<'_> {
    let (start, end) = match event.slot() {
        CalendarSlot::AllDay(day) => (
            EventTime::Date(day),
            EventTime::Date(day.succ_opt().unwrap_or(day)),
        ),
        CalendarSlot::Timed(start, end) => (
            EventTime::DateTime(start.to_rfc3339()),
            EventTime::DateTime(end.to_rfc3339()),
        ),
    };
    let guests = invited_guests(&event.private_properties);
    let is_invitation = !guests.is_empty();
    EventBody {
        summary: &event.summary,
        visibility: matches!(event.timing, EventTiming::BusyUntil(_)).then_some("private"),
        description: event.description.as_deref(),
        location: event.location.as_deref(),
        color_id: event.color_id.as_deref(),
        start,
        end,
        status: if event.cancelled {
            "cancelled"
        } else {
            "confirmed"
        },
        transparency: if matches!(
            event.timing,
            EventTiming::Due | EventTiming::Hearing(_) | EventTiming::BusyUntil(_)
        ) {
            "opaque"
        } else {
            "transparent"
        },
        sequence: event.sequence,
        reminders: EventReminders {
            use_default: false,
            overrides: event
                .reminder_minutes
                .iter()
                .copied()
                // Google accepts popup offsets of up to four weeks. Longer internal leads remain on the Deadline.
                .filter(|minutes| (0..=40_320).contains(minutes))
                .map(|minutes| EventReminder {
                    method: "popup",
                    minutes,
                })
                .collect(),
        },
        attendees: is_invitation.then(|| {
            guests
                .into_iter()
                .map(|email| EventGuest { email })
                .collect()
        }),
        guests_can_invite_others: event
            .private_properties
            .contains_key(PROJECT_GUESTS)
            .then_some(false),
        extended_properties: EventExtendedProperties {
            private: event.private_properties.clone(),
        },
    }
}

const BASELINE: &str = "navigator_event_baseline_v1";
/// [`content_fingerprint`] at Navigator's last write, stamped beside [`BASELINE`].
const CONTENT_BASELINE: &str = "navigator_event_content_v1";
pub const BOOKING_MARKER: &str = "navigator_booking_availability";
pub const BOOKING_VERSION: &str = "v1";
pub const BOOKING_INTERVAL: &str = "navigator_booking_interval";

fn event_etag(resource: &serde_json::Value) -> Option<&str> {
    resource["etag"]
        .as_str()
        .map(str::trim)
        .filter(|etag| !etag.is_empty() && *etag != "*")
}

/// Hash Google's own complete response, including the event ID, meeting data and unknown
/// fields. Only the baseline stamp and Google's write bookkeeping may change on our stamp.
fn event_fingerprint(resource: &serde_json::Value) -> String {
    fingerprint_of(resource, &["reminders"])
}

/// Everything but the date, time, title and reminders a lawyer may change in Google Calendar. When only those changed,
/// the deadline and task mirrors apply the change (Waleed, 2026-12-05).
fn content_fingerprint(resource: &serde_json::Value) -> String {
    fingerprint_of(resource, &["reminders", "start", "end", "summary"])
}

/// The fingerprint before 2026-12-05, which also covered the reminders. Baselines stamped then still match it until
/// Navigator next writes the event.
fn legacy_event_fingerprint(resource: &serde_json::Value) -> String {
    fingerprint_of(resource, &[])
}

/// Reminders are left out (2026-12-05): a lawyer may change them in Google Calendar, and the deadline and task
/// mirrors adopt that change instead of treating the event as edited by hand.
fn fingerprint_of(resource: &serde_json::Value, left_out: &[&str]) -> String {
    let mut content = resource.clone();
    let managed_guests = matches!(
        resource["extendedProperties"]["private"][PROJECT_GUESTS].as_str(),
        Some("1" | "open")
    );
    if let Some(object) = content.as_object_mut() {
        for field in ["etag", "updated", "sequence"] {
            object.remove(field);
        }
        for field in left_out {
            object.remove(*field);
        }
        if managed_guests {
            // Guest RSVPs and the Project offboarding job change these fields independently.
            object.remove("attendees");
        }
    }
    if let Some(props) = content
        .pointer_mut("/extendedProperties/private")
        .and_then(serde_json::Value::as_object_mut)
    {
        props.remove(BASELINE);
        props.remove(CONTENT_BASELINE);
        if managed_guests {
            props.retain(|key, _| !key.starts_with(INVITED_GUEST_PREFIX));
        }
    }
    for key in ["start", "end"] {
        if let Some(instant) = content[key]["dateTime"]
            .as_str()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        {
            // Google can render the same instant in the query's or calendar's time zone.
            content[key]["dateTime"] = instant.to_utc().to_rfc3339().into();
        }
    }
    content.sort_all_objects();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(content.to_string().as_bytes()))
}

/// A provider can add conferencing or a recording even to a Navigator-created event.
fn contains_meeting_material(resource: &serde_json::Value) -> bool {
    let private = &resource["extendedProperties"]["private"];
    let unsafe_guests = if matches!(private[PROJECT_GUESTS].as_str(), Some("1" | "open")) {
        let marked = private
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| {
                key.starts_with(INVITED_GUEST_PREFIX)
                    .then(|| value.as_str())
                    .flatten()
            })
            .collect();
        attendee_addresses(resource).as_ref() != Some(&marked)
    } else {
        resource["attendees"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty())
    };
    unsafe_guests
        || resource["attachments"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty())
        || ["conferenceData", "hangoutLink"]
            .iter()
            .any(|field| !resource[*field].is_null())
        || resource["attendeesOmitted"].as_bool() == Some(true)
        || resource["locked"].as_bool() == Some(true)
}

fn attendee_addresses(resource: &serde_json::Value) -> Option<BTreeSet<&str>> {
    let markers = resource["extendedProperties"]["private"].as_object();
    resource["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|guest| {
            guest["organizer"] != true
                || markers.is_some_and(|markers| {
                    markers.iter().any(|(key, email)| {
                        key.starts_with(INVITED_GUEST_PREFIX) && *email == guest["email"]
                    })
                })
        })
        .map(|guest| guest["email"].as_str())
        .collect()
}

fn verify_guest_write(
    resource: &serde_json::Value,
    expected: &BTreeMap<String, String>,
) -> Result<(), CalendarError> {
    let guests = invited_guests(expected);
    let private = &resource["extendedProperties"]["private"];
    if expected.contains_key(PROJECT_GUESTS)
        && (attendee_addresses(resource).as_ref() != Some(&guests)
            || expected.iter().any(|(key, value)| {
                (key == PROJECT_GUESTS || key.starts_with(INVITED_GUEST_PREFIX))
                    && private[key].as_str() != Some(value)
            }))
    {
        return Err(CalendarError::UnverifiedEvent);
    }
    Ok(())
}

// A Google insert can succeed before its ETag baseline is stamped. Recover
// only the canonical guest-free hold that this reconcile owns.
fn unstamped_booking_hold(
    resource: &serde_json::Value,
    properties: &BTreeMap<String, String>,
) -> bool {
    if properties.get(BOOKING_MARKER).map(String::as_str) != Some(BOOKING_VERSION)
        || properties.len() != 2
        || resource["summary"] != "Busy"
        || resource["visibility"] != "private"
        || resource["status"] != "confirmed"
        || resource["transparency"]
            .as_str()
            .is_some_and(|value| value != "opaque")
        || resource["reminders"]["useDefault"] != false
        || resource["reminders"]["overrides"]
            .as_array()
            .is_some_and(|values| !values.is_empty())
        || [
            "description",
            "location",
            "colorId",
            "recurrence",
            "recurringEventId",
        ]
        .iter()
        .any(|key| !resource[*key].is_null())
    {
        return false;
    }
    let time = |field: &str| {
        resource[field]["dateTime"]
            .as_str()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
    };
    let (Some(start), Some(end)) = (time("start"), time("end")) else {
        return false;
    };
    start < end
        && properties.get(BOOKING_INTERVAL)
            == Some(&format!(
                "{}/{}",
                start.to_utc().to_rfc3339(),
                end.to_utc().to_rfc3339()
            ))
}

fn matches_named_work_block(
    resource: &serde_json::Value,
    stored: &StoredEvent,
    event: &CalendarEvent,
) -> bool {
    let markers_match = stored
        .private_properties
        .iter()
        .filter(|(key, _)| ![BASELINE, CONTENT_BASELINE].contains(&key.as_str()))
        .eq(event.private_properties.iter());
    markers_match
        && (!stored.has_baseline() || stored.can_write())
        && !contains_meeting_material(resource)
        && resource["status"] == "confirmed"
        && resource["visibility"] == "private"
        && resource["transparency"].as_str().unwrap_or("opaque") == "opaque"
        && resource["summary"].as_str() == Some(event.summary.as_str())
        && resource["description"].as_str() == event.description.as_deref()
        && resource["location"].as_str() == event.location.as_deref()
        && resource["colorId"].as_str() == event.color_id.as_deref()
        && resource["recurrence"].is_null()
        && resource["recurringEventId"].is_null()
        && event.slot().matches(resource)
        && event_reminders(resource).as_ref() == Some(&event.reminder_minutes)
}

fn stored_event(resource: &serde_json::Value) -> Result<StoredEvent, CalendarError> {
    let id = resource["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or(CalendarError::MissingEventId)?;
    let private_properties: BTreeMap<String, String> = resource["extendedProperties"]["private"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|v| (key.clone(), v.to_string())))
        .collect();
    let stamped = private_properties.contains_key(BASELINE);
    let foreign_material = !stamped && contains_meeting_material(resource);
    let writable_etag = event_etag(resource)
        .filter(|_| !foreign_material)
        .filter(|_| {
            private_properties.get(BASELINE).map_or_else(
                || unstamped_booking_hold(resource, &private_properties),
                |saved| {
                    saved == &event_fingerprint(resource)
                        || saved == &legacy_event_fingerprint(resource)
                },
            )
        })
        .map(str::to_owned);
    let google_edit = if writable_etag.is_none()
        && stamped
        && private_properties.get(CONTENT_BASELINE) == Some(&content_fingerprint(resource))
    {
        google_edit_of(resource)
    } else {
        None
    };
    let edited_etag = google_edit
        .as_ref()
        .and_then(|_| event_etag(resource))
        .map(str::to_owned);
    Ok(StoredEvent {
        id: id.to_string(),
        html_link: resource["htmlLink"]
            .as_str()
            .filter(|link| link.starts_with("https://"))
            .map(str::to_owned),
        private_properties,
        writable_etag,
        reminders: event_reminders(resource),
        google_edit,
        edited_etag,
        etag: event_etag(resource).map(str::to_owned),
        updated: resource["updated"]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.to_utc()),
        current: google_edit_of(resource),
        description: resource["description"].as_str().map(str::to_owned),
        location: resource["location"]
            .as_str()
            .filter(|location| !location.is_empty())
            .map(str::to_owned),
        color_id: resource["colorId"].as_str().map(str::to_owned),
        meeting_material: foreign_material,
        cancelled: resource["status"] == "cancelled",
        attendees: resource["attendees"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    })
}

/// The start and title of an event, read as a [`GoogleEdit`].
fn google_edit_of(resource: &serde_json::Value) -> Option<GoogleEdit> {
    let start = if let Some(day) = resource["start"]["date"].as_str() {
        EventStart::Date(day.parse().ok()?)
    } else {
        EventStart::Time(
            DateTime::parse_from_rfc3339(resource["start"]["dateTime"].as_str()?).ok()?,
        )
    };
    Some(GoogleEdit {
        start,
        summary: resource["summary"].as_str()?.to_string(),
    })
}

/// The minutes before the event of each of its own reminders, largest first. Google's reminder methods (popup or
/// email) are not told apart: Navigator writes popups.
fn event_reminders(resource: &serde_json::Value) -> Option<Vec<i64>> {
    if resource["reminders"]["useDefault"] != false {
        return None;
    }
    let mut minutes: Vec<i64> = resource["reminders"]["overrides"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["minutes"].as_i64())
        .collect();
    minutes.sort_unstable_by(|a, b| b.cmp(a));
    minutes.dedup();
    Some(minutes)
}

fn deadline_slot_match(
    rows: Vec<serde_json::Value>,
    event: &CalendarEvent,
    personal: bool,
) -> Result<Option<StoredEvent>, CalendarError> {
    let mut candidate = None;
    let slot = event.slot();
    for row in rows {
        let summary = row["summary"].as_str();
        if !slot.matches(&row)
            || (personal
                && !summary.is_some_and(|s| {
                    s == event.summary
                        || event
                            .summary
                            .split_once(": ")
                            .is_some_and(|(_, title)| title == s)
                }))
            || row["status"] == "cancelled"
            || row
                .pointer("/extendedProperties/private/deadline_id")
                .is_some()
        {
            continue;
        }
        if candidate.is_some()
            || row["organizer"]["self"] != true
            || row["locked"] == true
            || contains_meeting_material(&row)
            || [
                "recurringEventId",
                "recurrence",
                "extendedProperties",
                "description",
                "location",
            ]
            .iter()
            .any(|key| !row[*key].is_null())
            || row["eventType"]
                .as_str()
                .is_some_and(|kind| kind != "default")
        {
            return Err(CalendarError::UnverifiedEvent);
        }
        let mut previous = stored_event(&row)?;
        previous.writable_etag = Some(
            event_etag(&row)
                .ok_or(CalendarError::UnverifiedEvent)?
                .to_owned(),
        );
        candidate = Some(previous);
    }
    Ok(candidate)
}

fn fake_event_resource(id: &str, event: &CalendarEvent) -> serde_json::Value {
    let mut resource = serde_json::json!(event_body(event));
    resource["id"] = id.into();
    resource["htmlLink"] = format!("https://calendar.example.test/event/{id}").into();
    resource["etag"] = event_fingerprint(&resource).into();
    resource
}

fn fake_mirror_write(id: &str, mut event: CalendarEvent) -> (CalendarEvent, StoredEvent) {
    let resource = fake_event_resource(id, &event);
    event
        .private_properties
        .insert(BASELINE.into(), event_fingerprint(&resource));
    event
        .private_properties
        .insert(CONTENT_BASELINE.into(), content_fingerprint(&resource));
    let stored = stored_event(&fake_event_resource(id, &event)).expect("fixture event has ID");
    (event, stored)
}

fn verify_fake_version(
    previous: &StoredEvent,
    existing: &CalendarEvent,
) -> Result<(), CalendarError> {
    let etag = previous
        .writable_etag
        .as_deref()
        .ok_or(CalendarError::UnverifiedEvent)?;
    if fake_event_resource(&previous.id, existing)["etag"] != etag {
        return Err(CalendarError::Api {
            action: "checking event version",
            status: 412,
        });
    }
    Ok(())
}

/// In-memory calendars for store and door tests. The delegated user is
/// `owner@calendar.test`, shared as `Owner` on every calendar it creates.
#[derive(Clone, Debug, Default)]
pub struct FakeCalendar {
    state: Arc<Mutex<FakeCalendarState>>,
}

#[derive(Debug, Default)]
struct FakeCalendarState {
    calendars: BTreeMap<String, FakeCalendarEntry>,
    events: BTreeMap<String, BTreeMap<String, CalendarEvent>>,
    next_id: usize,
    created: usize,
    channels: BTreeMap<String, FakeChannel>,
    /// When each event last changed, by event id, as Google's `updated`.
    touched: BTreeMap<String, DateTime<chrono::Utc>>,
    /// Events deleted outside Navigator, by calendar and id, with when.
    deleted: BTreeMap<(String, String), (CalendarEvent, DateTime<chrono::Utc>)>,
}

/// The fixture's clock for `updated`: strictly increasing, so the latest edit is always later.
fn fake_now(state: &FakeCalendarState) -> DateTime<chrono::Utc> {
    let latest = state.touched.values().max().copied();
    let now = chrono::Utc::now();
    latest.map_or(now, |latest| {
        now.max(latest + chrono::Duration::milliseconds(1))
    })
}

fn insert_fake_event(
    state: &mut FakeCalendarState,
    calendar_id: &str,
    event_id: Option<&str>,
    event: &CalendarEvent,
) -> Result<StoredEvent, CalendarError> {
    let action = "inserting an event";
    if calendar_id != "primary" && !state.calendars.contains_key(calendar_id) {
        return Err(CalendarError::Api {
            action,
            status: 404,
        });
    }
    let id = event_id.map_or_else(
        || {
            state.next_id += 1;
            format!("e_{}", state.next_id)
        },
        str::to_owned,
    );
    if state
        .events
        .get(calendar_id)
        .is_some_and(|events| events.contains_key(&id))
    {
        return Err(CalendarError::Api {
            action,
            status: 409,
        });
    }
    let (event, mut stored) = fake_mirror_write(&id, event.clone());
    let now = fake_now(state);
    state.touched.insert(id.clone(), now);
    stored.updated = Some(now);
    state
        .events
        .entry(calendar_id.to_string())
        .or_default()
        .insert(id, event);
    Ok(stored)
}

fn fake_stored(state: &FakeCalendarState, id: &str, event: &CalendarEvent) -> StoredEvent {
    let mut resource = fake_event_resource(id, event);
    if let Some(at) = state.touched.get(id) {
        resource["updated"] = at.to_rfc3339().into();
    }
    stored_event(&resource).expect("fixture event has ID")
}

/// A push channel open on a [`FakeCalendar`] calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeChannel {
    pub calendar_id: String,
    pub address: String,
    pub token: String,
}

#[derive(Debug)]
struct FakeCalendarEntry {
    timezone: String,
    backups: Vec<CalendarEventBackup>,
    summary: String,
    members: BTreeMap<String, CalendarRole>,
}

/// The delegated user that owns every [`FakeCalendar`] calendar.
pub const FAKE_CALENDAR_OWNER: &str = "owner@calendar.test";

impl FakeCalendar {
    /// The push channels open now, by channel id.
    #[must_use]
    pub fn channels(&self) -> BTreeMap<String, FakeChannel> {
        self.state
            .lock()
            .expect("fake calendar mutex poisoned")
            .channels
            .clone()
    }

    /// How many calendars [`CalendarService::create_calendar`] made.
    #[must_use]
    pub fn created(&self) -> usize {
        self.state
            .lock()
            .expect("fake calendar mutex poisoned")
            .created
    }

    /// Supply the `CalDAV` resources returned by a simulated calendar.
    pub fn set_event_backups(&self, id: &str, backups: Vec<CalendarEventBackup>) {
        self.state
            .lock()
            .expect("fake calendar mutex poisoned")
            .calendars
            .get_mut(id)
            .expect("fixture calendar exists")
            .backups = backups;
    }

    /// Every calendar's id and summary, in id order.
    #[must_use]
    pub fn calendars(&self) -> Vec<ProjectCalendar> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        state
            .calendars
            .iter()
            .map(|(id, entry)| ProjectCalendar {
                id: id.clone(),
                summary: entry.summary.clone(),
            })
            .collect()
    }

    /// The zone recorded on a simulated calendar.
    #[must_use]
    pub fn timezone(&self, calendar_id: &str) -> Option<String> {
        self.state
            .lock()
            .expect("fake calendar mutex poisoned")
            .calendars
            .get(calendar_id)
            .map(|entry| entry.timezone.clone())
    }

    /// Who a calendar is shared with, by email.
    #[must_use]
    pub fn sharing(&self, calendar_id: &str) -> BTreeMap<String, CalendarRole> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        state
            .calendars
            .get(calendar_id)
            .map(|entry| entry.members.clone())
            .unwrap_or_default()
    }

    /// Delete a calendar outside Navigator, as a person could in Google.
    pub fn delete(&self, calendar_id: &str) {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        state.calendars.remove(calendar_id);
        state.events.remove(calendar_id);
    }

    /// Every event a calendar holds, in id order.
    #[must_use]
    pub fn events(&self, calendar_id: &str) -> Vec<StoredEvent> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        state
            .events
            .get(calendar_id)
            .map(|events| {
                events
                    .iter()
                    .map(|(id, event)| fake_stored(&state, id, event))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Delete an event outside Navigator, as a person could in Google.
    pub fn remove_event(&self, calendar_id: &str, event_id: &str) {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        let now = fake_now(&state);
        let removed = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.remove(event_id));
        if let Some(event) = removed {
            state.touched.insert(event_id.to_string(), now);
            state.deleted.insert(
                (calendar_id.to_string(), event_id.to_string()),
                (event, now),
            );
        }
    }

    /// Change an event's description outside Navigator, as a lawyer could in Google Calendar.
    pub fn set_event_description(&self, calendar_id: &str, event_id: &str, description: &str) {
        let mut guard = self.state.lock().expect("fake calendar mutex poisoned");
        let state = &mut *guard;
        let now = fake_now(state);
        if let Some(event) = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(event_id))
        {
            event.description = Some(description.to_string());
            state.touched.insert(event_id.to_string(), now);
        }
    }

    /// Change an event's location and color outside Navigator, as a lawyer could in Google Calendar.
    pub fn set_event_look(
        &self,
        calendar_id: &str,
        event_id: &str,
        location: Option<&str>,
        color_id: Option<&str>,
    ) {
        let mut guard = self.state.lock().expect("fake calendar mutex poisoned");
        let state = &mut *guard;
        let now = fake_now(state);
        if let Some(event) = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(event_id))
        {
            event.location = location.map(str::to_owned);
            event.color_id = color_id.map(str::to_owned);
            state.touched.insert(event_id.to_string(), now);
        }
    }

    /// Strip the stamp Navigator writes, as on an event written before Navigator recorded what it wrote.
    pub fn forget_baseline(&self, calendar_id: &str, event_id: &str) {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if let Some(event) = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(event_id))
        {
            event.private_properties.remove(BASELINE);
            event.private_properties.remove(CONTENT_BASELINE);
        }
    }

    /// Move or retitle an event outside Navigator, as a lawyer could in Google Calendar.
    pub fn edit_event(
        &self,
        calendar_id: &str,
        event_id: &str,
        start: EventStart,
        summary: Option<&str>,
    ) {
        let mut guard = self.state.lock().expect("fake calendar mutex poisoned");
        let state = &mut *guard;
        let now = fake_now(state);
        if let Some(event) = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(event_id))
        {
            state.touched.insert(event_id.to_string(), now);
            match start {
                EventStart::Date(day) => {
                    event.timing = EventTiming::AllDay(day);
                    if let Some(midnight) = day.and_hms_opt(0, 0, 0) {
                        event.start = midnight.and_utc().fixed_offset();
                    }
                }
                EventStart::Time(at) => {
                    if matches!(event.timing, EventTiming::AllDay(_)) {
                        event.timing = EventTiming::Due;
                    }
                    event.start = at;
                }
            }
            if let Some(summary) = summary {
                event.summary = summary.to_string();
            }
        }
    }

    /// Change an event's reminders outside Navigator, as a lawyer could in Google Calendar.
    pub fn set_event_reminders(&self, calendar_id: &str, event_id: &str, minutes: Vec<i64>) {
        let mut guard = self.state.lock().expect("fake calendar mutex poisoned");
        let state = &mut *guard;
        let now = fake_now(state);
        if let Some(event) = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(event_id))
        {
            state.touched.insert(event_id.to_string(), now);
            event.reminder_minutes = minutes;
        }
    }

    /// Overwrite an event outside Navigator, as a person could in Google.
    pub fn put_event(&self, calendar_id: &str, event_id: &str, event: CalendarEvent) {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if calendar_id == "primary" || state.calendars.contains_key(calendar_id) {
            let now = fake_now(&state);
            state.touched.insert(event_id.to_string(), now);
            state
                .events
                .entry(calendar_id.to_string())
                .or_default()
                .insert(event_id.to_string(), event);
        }
    }
}

#[async_trait]
impl CalendarService for FakeCalendar {
    async fn reconcile_project_events(
        &self,
        calendar_id: &str,
        open_project_code: Option<&str>,
        members: &BTreeMap<uuid::Uuid, String>,
        assigned: &BTreeSet<uuid::Uuid>,
        policy: &ProjectGuestPolicy,
    ) -> Result<(), CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if let Some(events) = state.events.get_mut(calendar_id) {
            for (id, event) in events
                .iter_mut()
                .filter(|(_, event)| !event.cancelled && event.upcoming())
            {
                if let Some(code) = open_project_code {
                    event.summary = model::projects::calendar_event_title(code, &event.summary);
                }
                let desired = event_project_guests(
                    policy,
                    Some(id),
                    members,
                    Some(&event.private_properties),
                    assigned,
                );
                if event
                    .private_properties
                    .get("navigator_mirror")
                    .is_none_or(|kind| kind != "deadline")
                    || event
                        .private_properties
                        .get(PROJECT_GUESTS)
                        .is_some_and(|value| value == "open")
                {
                    event
                        .private_properties
                        .retain(|key, _| !key.starts_with(INVITED_GUEST_PREFIX));
                    for (id, email) in desired {
                        event
                            .private_properties
                            .insert(format!("{INVITED_GUEST_PREFIX}{}", id.simple()), email);
                    }
                }
            }
        }
        Ok(())
    }

    async fn event_backups(
        &self,
        calendar_id: &str,
    ) -> Result<Vec<CalendarEventBackup>, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        let calendar = state
            .calendars
            .get(calendar_id)
            .ok_or(CalendarError::InvalidEventBackup)?;
        Ok(calendar.backups.clone())
    }

    async fn events_in_window(
        &self,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<ProjectCalendarEvent>, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        let mut events = Vec::new();
        for (id, event) in state.events.get(calendar_id).into_iter().flatten() {
            if event.cancelled {
                continue;
            }
            let body = event_body(event);
            let in_window = match event.timing {
                EventTiming::AllDay(day) => day >= start.date_naive() && day <= end.date_naive(),
                EventTiming::Hearing(minutes) => {
                    event.start < end
                        && event.start + chrono::Duration::minutes(i64::from(minutes)) > start
                }
                EventTiming::BusyUntil(ends_at) => event.start < end && ends_at > start,
                EventTiming::Instant | EventTiming::Due => {
                    event.start < end && event.start + chrono::Duration::minutes(1) > start
                }
            };
            if in_window {
                events.push((
                    event.start,
                    ProjectCalendarEvent {
                        locked: false,
                        id: id.clone(),
                        ical_uid: None,
                        invitation: InvitationEventFields::default(),
                        transparency: Some(body.transparency.into()),
                        summary: Some(event.summary.clone()),
                        start: body.start.into(),
                        end: body.end.into(),
                        visibility: None,
                        attendees: Vec::new(),
                        organizer: Some(CalendarEventOrganizer { own_calendar: true }),
                        status: None,
                        created: None,
                        extended_properties: EventExtendedProperties {
                            private: event.private_properties.clone(),
                        },
                    },
                ));
            }
        }
        events.sort_by(|(a, left), (b, right)| (a, &left.id).cmp(&(b, &right.id)));
        Ok(events.into_iter().map(|(_, event)| event).collect())
    }

    async fn find_calendar(&self, summary: &str) -> Result<Option<ProjectCalendar>, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        let found: Vec<_> = state
            .calendars
            .iter()
            .filter(|(_, entry)| entry.summary == summary)
            .map(|(id, _)| ProjectCalendar {
                id: id.clone(),
                summary: summary.to_string(),
            })
            .collect();
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            count => Err(CalendarError::AmbiguousSummary { count }),
        }
    }

    async fn create_calendar(
        &self,
        summary: &str,
        timezone: &str,
    ) -> Result<ProjectCalendar, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        state.next_id += 1;
        state.created += 1;
        let id = format!("c_{}@group.calendar.test", state.next_id);
        state.calendars.insert(
            id.clone(),
            FakeCalendarEntry {
                timezone: timezone.to_owned(),
                backups: Vec::new(),
                summary: summary.to_string(),
                members: BTreeMap::from([(FAKE_CALENDAR_OWNER.to_string(), CalendarRole::Owner)]),
            },
        );
        Ok(ProjectCalendar {
            id,
            summary: summary.to_string(),
        })
    }

    async fn reconcile_calendar_timezone(
        &self,
        code: &str,
        id: &str,
        timezone: &str,
    ) -> Result<(), CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        let entry = state
            .calendars
            .get_mut(id)
            .ok_or(CalendarError::UnverifiedCalendarMetadata)?;
        if entry.summary != code
            || entry.members.get(FAKE_CALENDAR_OWNER) != Some(&CalendarRole::Owner)
        {
            return Err(CalendarError::UnverifiedCalendarMetadata);
        }
        timezone.clone_into(&mut entry.timezone);
        Ok(())
    }

    async fn calendar_exists(&self, calendar_id: &str) -> Result<bool, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        Ok(state.calendars.contains_key(calendar_id))
    }

    async fn calendar_etag(&self, id: &str) -> Result<Option<String>, CalendarError> {
        Ok(self.calendar_exists(id).await?.then(|| id.to_owned()))
    }
    async fn delete_calendar(&self, id: &str, etag: &str) -> Result<(), CalendarError> {
        if self.calendar_etag(id).await?.as_deref() != Some(etag) {
            return Err(CalendarError::Api {
                action: "conditional calendar deletion",
                status: 412,
            });
        }
        self.delete(id);
        Ok(())
    }

    async fn verify_retirement_acl(&self, id: &str, owner: &str) -> Result<(), CalendarError> {
        let sharing = self.sharing(id);
        if sharing.get(owner) == Some(&CalendarRole::Owner)
            && !sharing.iter().any(|(email, role)| {
                email != owner && matches!(role, CalendarRole::Owner | CalendarRole::Writer)
            })
        {
            return Ok(());
        }
        Err(CalendarError::Api {
            action: "verifying retirement access",
            status: 409,
        })
    }

    async fn owned_calendar_codes(&self) -> Result<BTreeMap<String, String>, CalendarError> {
        Ok(self
            .calendars()
            .into_iter()
            .map(|c| (c.id, c.summary))
            .collect())
    }

    async fn members(&self, calendar_id: &str) -> Result<Vec<CalendarMember>, CalendarError> {
        Ok(self
            .sharing(calendar_id)
            .into_iter()
            .map(|(email, role)| CalendarMember { email, role })
            .collect())
    }

    async fn grant_reader(&self, calendar_id: &str, email: &str) -> Result<bool, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        let entry = state
            .calendars
            .get_mut(calendar_id)
            .ok_or(CalendarError::Api {
                action: "granting calendar access",
                status: 404,
            })?;
        if entry.members.contains_key(email) {
            return Ok(false);
        }
        entry.members.insert(email.into(), CalendarRole::Reader);
        Ok(true)
    }

    async fn revoke_reader(&self, calendar_id: &str, email: &str) -> Result<(), CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if let Some(entry) = state.calendars.get_mut(calendar_id) {
            if entry.members.get(email) == Some(&CalendarRole::Reader) {
                entry.members.remove(email);
            }
        }
        Ok(())
    }

    async fn verify_private_acl(&self, _calendar_id: &str) -> Result<(), CalendarError> {
        Ok(())
    }

    async fn verify_workspace_member(&self, _email: &str) -> Result<(), CalendarError> {
        Ok(())
    }

    async fn ensure_reader_calendar(
        &self,
        calendar_id: &str,
        email: &str,
    ) -> Result<bool, CalendarError> {
        Ok(self
            .sharing(calendar_id)
            .get(email)
            .is_some_and(|role| *role != CalendarRole::FreeBusyReader))
    }

    async fn set_member_role(
        &self,
        calendar_id: &str,
        email: &str,
        role: CalendarRole,
    ) -> Result<(), CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        match state.calendars.get_mut(calendar_id) {
            Some(entry) => {
                entry.members.insert(email.to_string(), role);
                Ok(())
            }
            None => Err(CalendarError::Api {
                action: "sharing a calendar",
                status: 404,
            }),
        }
    }

    async fn deadline_slot_match(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<Option<StoredEvent>, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        let rows = state
            .events
            .get(calendar_id)
            .into_iter()
            .flatten()
            .map(|(id, e)| {
                let mut row = fake_event_resource(id, e);
                row["organizer"] = serde_json::json!({"self":true});
                if e.private_properties.is_empty() {
                    row.as_object_mut().unwrap().remove("extendedProperties");
                }
                row
            })
            .collect();
        deadline_slot_match(rows, event, calendar_id == "primary")
    }

    async fn insert_event(
        &self,
        calendar_id: &str,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        insert_fake_event(&mut state, calendar_id, None, event)
    }

    async fn insert_named_work_block(
        &self,
        calendar_id: &str,
        event_id: &str,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        insert_fake_event(&mut state, calendar_id, Some(event_id), event)
    }

    async fn patch_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
        event: &CalendarEvent,
    ) -> Result<StoredEvent, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        let existing = state
            .events
            .get_mut(calendar_id)
            .and_then(|events| events.get_mut(&previous.id))
            .ok_or(CalendarError::Api {
                action: "updating an event",
                status: 404,
            })?;
        verify_fake_version(previous, existing)?;
        let (updated, mut stored) = fake_mirror_write(&previous.id, event.clone());
        *existing = updated;
        let now = fake_now(&state);
        state.touched.insert(previous.id.clone(), now);
        stored.updated = Some(now);
        Ok(stored)
    }

    async fn delete_event(
        &self,
        calendar_id: &str,
        previous: &StoredEvent,
    ) -> Result<(), CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if let Some(events) = state.events.get_mut(calendar_id) {
            if let Some(existing) = events.get(&previous.id) {
                verify_fake_version(previous, existing)?;
                events.remove(&previous.id);
            }
        }
        Ok(())
    }

    async fn mirrored_events(
        &self,
        calendar_id: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<StoredEvent>, CalendarError> {
        Ok(self
            .events(calendar_id)
            .into_iter()
            .filter(|stored| {
                stored
                    .private_properties
                    .get(key)
                    .is_some_and(|v| v == value)
            })
            .collect())
    }

    async fn event(
        &self,
        calendar_id: &str,
        event_id: &str,
    ) -> Result<Option<StoredEvent>, CalendarError> {
        let state = self.state.lock().expect("fake calendar mutex poisoned");
        if let Some(event) = state
            .events
            .get(calendar_id)
            .and_then(|events| events.get(event_id))
        {
            return Ok(Some(fake_stored(&state, event_id, event)));
        }
        Ok(state
            .deleted
            .get(&(calendar_id.to_string(), event_id.to_string()))
            .map(|(event, at)| {
                let mut resource = fake_event_resource(event_id, event);
                resource["status"] = "cancelled".into();
                resource["updated"] = at.to_rfc3339().into();
                stored_event(&resource).expect("fixture event has ID")
            }))
    }

    async fn watch_events(
        &self,
        calendar_id: &str,
        channel_id: &str,
        address: &str,
        token: &str,
    ) -> Result<WatchedChannel, CalendarError> {
        let mut state = self.state.lock().expect("fake calendar mutex poisoned");
        if !state.calendars.contains_key(calendar_id) {
            return Err(CalendarError::Api {
                action: "opening a calendar push channel",
                status: 404,
            });
        }
        let resource_id = format!("resource-{calendar_id}");
        state.channels.insert(
            channel_id.to_string(),
            FakeChannel {
                calendar_id: calendar_id.to_string(),
                address: address.to_string(),
                token: token.to_string(),
            },
        );
        Ok(WatchedChannel {
            resource_id,
            expires_at: chrono::Utc::now() + chrono::Duration::days(7),
        })
    }

    async fn stop_channel(
        &self,
        channel_id: &str,
        _resource_id: &str,
    ) -> Result<(), CalendarError> {
        self.state
            .lock()
            .expect("fake calendar mutex poisoned")
            .channels
            .remove(channel_id);
        Ok(())
    }
}

/// Why a calendar cannot be read. A gap is never an empty busy list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarGap {
    /// The calendar is outside the sharing arrangement.
    Share,
    /// The Workspace grant does not include the scope this read needs.
    Scope,
    /// The provider returned incomplete or invalid availability.
    InvalidResponse,
}

/// One busy interval on a calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeBusyBlock {
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
}

/// Free/busy for one calendar in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarWindow {
    pub calendar_id: String,
    pub busy: Vec<FreeBusyBlock>,
    pub gap: Option<CalendarGap>,
}

/// The signed-in attorney's events, or the gap that blocked the read.
#[derive(Debug)]
pub enum EventRead {
    Events(Vec<ProjectCalendarEvent>),
    Gap(CalendarGap),
}

/// Read attorney calendars through Workspace delegation.
///
/// Free/busy uses [`CALENDAR_FREEBUSY_SCOPE`] and returns no event details.
/// Event details use [`CALENDAR_EVENTS_SCOPE`] and only for the attorney the
/// caller names, which the portal limits to the signed-in Person.
#[async_trait]
pub trait AttorneyCalendars: Send + Sync {
    async fn free_busy(
        &self,
        attorney_email: &str,
        calendar_ids: &[String],
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<CalendarWindow>, CalendarError>;

    async fn events(
        &self,
        attorney_email: &str,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<EventRead, CalendarError>;

    /// Read a bounded set of exact iCalendar UID matches on the caller's calendar.
    async fn events_by_uid(
        &self,
        _attorney_email: &str,
        _calendar_id: &str,
        _uid: &str,
    ) -> Result<EventRead, CalendarError> {
        Ok(EventRead::Gap(CalendarGap::InvalidResponse))
    }
}

/// Calendar v3 free/busy and event reads, acting as one Workspace user at a time.
pub struct GoogleAttorneyCalendars {
    service_account: String,
    base_url: String,
    identity: crate::delegation::Endpoints,
}

impl GoogleAttorneyCalendars {
    /// Build from the Workspace delegation keys.
    ///
    /// # Errors
    /// [`CalendarError::MissingConfig`] when a key is absent.
    pub fn from_env() -> Result<Self, CalendarError> {
        let account_key = CALENDAR_CONFIGURATION_KEYS[1];
        let service_account = std::env::var(account_key)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CalendarError::MissingConfig(account_key.to_owned()))?;
        Ok(Self {
            service_account,
            base_url: CALENDAR_BASE_URL.to_owned(),
            identity: crate::delegation::Endpoints::google(),
        })
    }

    async fn token(&self, attorney_email: &str, scope: &str) -> Result<String, CalendarError> {
        let delegation = crate::delegation::WorkspaceDelegation {
            service_account: self.service_account.clone(),
            delegated_user: attorney_email.to_string(),
        };
        let source = delegation
            .token_source_at(&[scope], &self.identity)
            .await
            .map_err(|_| CalendarError::Authentication)?;
        let raw = source
            .token()
            .await
            .map_err(|_| CalendarError::Authentication)?;
        Ok(raw.strip_prefix("Bearer ").unwrap_or(&raw).to_string())
    }
}

#[async_trait]
impl AttorneyCalendars for GoogleAttorneyCalendars {
    async fn free_busy(
        &self,
        attorney_email: &str,
        calendar_ids: &[String],
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<CalendarWindow>, CalendarError> {
        if calendar_ids.is_empty() {
            return Ok(Vec::new());
        }
        let token = match self.token(attorney_email, CALENDAR_FREEBUSY_SCOPE).await {
            Ok(token) => token,
            Err(CalendarError::Authentication) => {
                return Ok(scope_gaps(calendar_ids));
            }
            Err(error) => return Err(error),
        };
        let action = "reading free/busy";
        let response = reqwest::Client::new()
            .post(format!(
                "{}/freeBusy",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "timeMin": start.to_rfc3339(),
                "timeMax": end.to_rfc3339(),
                "items": calendar_ids.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>(),
            }))
            .send()
            .await
            .map_err(CalendarError::request(action))?;
        let status = response.status().as_u16();
        if matches!(status, 401 | 403) {
            return Ok(scope_gaps(calendar_ids));
        }
        if !(200..300).contains(&status) {
            return Err(CalendarError::Api { action, status });
        }
        let body = response
            .text()
            .await
            .map_err(CalendarError::response(action))?;
        parse_free_busy(&body, calendar_ids)
    }

    async fn events(
        &self,
        attorney_email: &str,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<EventRead, CalendarError> {
        self.read_events(
            attorney_email,
            calendar_id,
            &[
                ("timeMin", &start.to_rfc3339()),
                ("timeMax", &end.to_rfc3339()),
                ("singleEvents", "true"),
                ("orderBy", "startTime"),
            ],
            true,
        )
        .await
    }

    async fn events_by_uid(
        &self,
        attorney_email: &str,
        calendar_id: &str,
        uid: &str,
    ) -> Result<EventRead, CalendarError> {
        let read = self
            .read_events(
                attorney_email,
                calendar_id,
                &[
                    ("iCalUID", uid),
                    ("showDeleted", "true"),
                    ("maxResults", "32"),
                ],
                false,
            )
            .await?;
        match read {
            EventRead::Events(rows)
                if rows.iter().any(|row| row.ical_uid.as_deref() != Some(uid)) =>
            {
                Ok(EventRead::Gap(CalendarGap::InvalidResponse))
            }
            other => Ok(other),
        }
    }
}

impl GoogleAttorneyCalendars {
    async fn read_events(
        &self,
        attorney_email: &str,
        calendar_id: &str,
        parameters: &[(&str, &str)],
        paginate: bool,
    ) -> Result<EventRead, CalendarError> {
        let Ok(token) = self.token(attorney_email, CALENDAR_EVENTS_SCOPE).await else {
            return Ok(EventRead::Gap(CalendarGap::Scope));
        };
        let action = "listing attorney events";
        let url = format!(
            "{}/calendars/{}/events",
            self.base_url.trim_end_matches('/'),
            urlencoding_path(calendar_id)
        );
        let mut page_token = None;
        let mut items = Vec::new();
        loop {
            let mut query = parameters.to_vec();
            query.push(("fields", "nextPageToken,defaultReminders,items(id,iCalUID,summary,start,end,originalStartTime,sequence,status,reminders)"));
            if let Some(page) = page_token.as_deref() {
                query.push(("pageToken", page));
            }
            let response = reqwest::Client::new()
                .get(&url)
                .bearer_auth(&token)
                .query(&query)
                .send()
                .await
                .map_err(CalendarError::request(action))?;
            let status = response.status().as_u16();
            if matches!(status, 401 | 403) {
                return Ok(EventRead::Gap(CalendarGap::Scope));
            }
            if matches!(status, 404 | 410) {
                return Ok(EventRead::Gap(CalendarGap::Share));
            }
            if !(200..300).contains(&status) {
                return Err(CalendarError::Api { action, status });
            }
            let mut page = response
                .json::<EventPage<ProjectCalendarEvent>>()
                .await
                .map_err(CalendarError::response(action))?;
            if let Some(defaults) = page.default_reminders {
                for event in &mut page.items {
                    if let Some(reminders) = event
                        .invitation
                        .reminders
                        .as_mut()
                        .filter(|value| value.use_default)
                    {
                        reminders.overrides.clone_from(&defaults);
                        reminders.default_resolved = true;
                    }
                }
            }
            items.extend(page.items);
            page_token = page.next_page_token;
            if page_token.is_none() {
                break;
            }
            if !paginate {
                return Ok(EventRead::Gap(CalendarGap::InvalidResponse));
            }
        }
        Ok(EventRead::Events(items))
    }
}

fn scope_gaps(calendar_ids: &[String]) -> Vec<CalendarWindow> {
    calendar_ids
        .iter()
        .map(|calendar_id| CalendarWindow {
            calendar_id: calendar_id.clone(),
            busy: Vec::new(),
            gap: Some(CalendarGap::Scope),
        })
        .collect()
}

fn urlencoding_path(segment: &str) -> String {
    let mut url = url::Url::parse("https://calendar.example/").expect("base parses");
    url.path_segments_mut()
        .expect("base has a path")
        .push(segment);
    url.path().trim_start_matches('/').to_string()
}

/// Parse a Calendar API freeBusy body. A calendar with an error is a gap.
///
/// # Errors
/// [`CalendarError::Response`] when the body is not the freeBusy document.
pub fn parse_free_busy(
    body: &str,
    requested: &[String],
) -> Result<Vec<CalendarWindow>, CalendarError> {
    let parsed: FreeBusyResponse = serde_json::from_str(body).map_err(|_| CalendarError::Api {
        action: "reading free/busy",
        status: 200,
    })?;
    Ok(requested
        .iter()
        .map(|calendar_id| {
            let Some(entry) = parsed.calendars.get(calendar_id) else {
                return CalendarWindow {
                    calendar_id: calendar_id.clone(),
                    busy: Vec::new(),
                    gap: Some(CalendarGap::Share),
                };
            };
            if !entry.errors.is_empty() {
                let scope = entry.errors.iter().any(|error| {
                    matches!(
                        error.reason.as_deref(),
                        Some("forbidden" | "insufficientPermissions" | "authError")
                    )
                });
                return CalendarWindow {
                    calendar_id: calendar_id.clone(),
                    busy: Vec::new(),
                    gap: Some(if scope {
                        CalendarGap::Scope
                    } else {
                        CalendarGap::Share
                    }),
                };
            }
            let busy = entry.busy.as_ref().and_then(|blocks| {
                blocks
                    .iter()
                    .map(FreeBusyInstant::interval)
                    .collect::<Option<Vec<_>>>()
            });
            CalendarWindow {
                calendar_id: calendar_id.clone(),
                gap: busy.is_none().then_some(CalendarGap::InvalidResponse),
                busy: busy.unwrap_or_default(),
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct FreeBusyResponse {
    #[serde(default)]
    calendars: BTreeMap<String, FreeBusyEntry>,
}

#[derive(Deserialize)]
struct FreeBusyEntry {
    busy: Option<Vec<FreeBusyInstant>>,
    #[serde(default)]
    errors: Vec<FreeBusyReason>,
}

#[derive(Deserialize)]
struct FreeBusyInstant {
    start: String,
    end: String,
}

impl FreeBusyInstant {
    fn interval(&self) -> Option<FreeBusyBlock> {
        let start = DateTime::parse_from_rfc3339(&self.start).ok()?;
        let end = DateTime::parse_from_rfc3339(&self.end).ok()?;
        (start < end).then_some(FreeBusyBlock { start, end })
    }
}

#[derive(Deserialize)]
struct FreeBusyReason {
    reason: Option<String>,
}

#[derive(Debug, Clone)]
struct SyntheticBusy {
    calendar_id: String,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
    summary: Option<String>,
}

/// In-memory attorney calendars for tests. A hidden calendar is a missing
/// share. An email on the scope-denied set fails every read for that person.
#[derive(Clone, Debug, Default)]
pub struct FakeAttorneyCalendars {
    rows: Arc<Mutex<Vec<SyntheticBusy>>>,
    hidden: Arc<Mutex<BTreeSet<String>>>,
    scope_denied: Arc<Mutex<BTreeSet<String>>>,
}

impl FakeAttorneyCalendars {
    /// Record a busy interval. `summary` is returned only by [`AttorneyCalendars::events`].
    pub fn record(
        &self,
        calendar_id: impl Into<String>,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
        summary: Option<&str>,
    ) {
        self.rows
            .lock()
            .expect("fake attorney calendars poisoned")
            .push(SyntheticBusy {
                calendar_id: calendar_id.into(),
                start,
                end,
                summary: summary.map(str::to_string),
            });
    }

    /// The calendar is outside the sharing arrangement.
    pub fn hide(&self, calendar_id: impl Into<String>) {
        self.hidden
            .lock()
            .expect("fake attorney calendars poisoned")
            .insert(calendar_id.into());
    }

    /// Delegation for this attorney lacks the calendar scope.
    pub fn deny_scope(&self, email: impl Into<String>) {
        self.scope_denied
            .lock()
            .expect("fake attorney calendars poisoned")
            .insert(email.into().to_ascii_lowercase());
    }

    fn denied(&self, email: &str) -> bool {
        self.scope_denied
            .lock()
            .expect("fake attorney calendars poisoned")
            .contains(&email.to_ascii_lowercase())
    }

    fn hidden_id(&self, calendar_id: &str) -> bool {
        self.hidden
            .lock()
            .expect("fake attorney calendars poisoned")
            .contains(calendar_id)
    }
}

#[async_trait]
impl AttorneyCalendars for FakeAttorneyCalendars {
    async fn free_busy(
        &self,
        attorney_email: &str,
        calendar_ids: &[String],
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<Vec<CalendarWindow>, CalendarError> {
        let rows = self.rows.lock().expect("fake attorney calendars poisoned");
        Ok(calendar_ids
            .iter()
            .map(|calendar_id| {
                if self.denied(attorney_email) {
                    return CalendarWindow {
                        calendar_id: calendar_id.clone(),
                        busy: Vec::new(),
                        gap: Some(CalendarGap::Scope),
                    };
                }
                if self.hidden_id(calendar_id) {
                    return CalendarWindow {
                        calendar_id: calendar_id.clone(),
                        busy: Vec::new(),
                        gap: Some(CalendarGap::Share),
                    };
                }
                let busy = rows
                    .iter()
                    .filter(|row| {
                        row.calendar_id == *calendar_id && overlaps(row.start, row.end, start, end)
                    })
                    .map(|row| FreeBusyBlock {
                        start: row.start,
                        end: row.end,
                    })
                    .collect();
                CalendarWindow {
                    calendar_id: calendar_id.clone(),
                    busy,
                    gap: None,
                }
            })
            .collect())
    }

    async fn events(
        &self,
        attorney_email: &str,
        calendar_id: &str,
        start: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
    ) -> Result<EventRead, CalendarError> {
        if self.denied(attorney_email) {
            return Ok(EventRead::Gap(CalendarGap::Scope));
        }
        if self.hidden_id(calendar_id) {
            return Ok(EventRead::Gap(CalendarGap::Share));
        }
        let rows = self.rows.lock().expect("fake attorney calendars poisoned");
        let events = rows
            .iter()
            .filter(|row| {
                row.calendar_id == calendar_id && overlaps(row.start, row.end, start, end)
            })
            .enumerate()
            .map(|(index, row)| ProjectCalendarEvent {
                locked: false,
                id: format!("synthetic-{index}"),
                ical_uid: None,
                invitation: InvitationEventFields::default(),
                transparency: None,
                summary: row.summary.clone(),
                visibility: None,
                attendees: Vec::new(),
                organizer: None,
                status: None,
                created: None,
                extended_properties: EventExtendedProperties::default(),
                start: ProjectCalendarEventTime {
                    date: None,
                    date_time: Some(row.start.to_rfc3339()),
                },
                end: ProjectCalendarEventTime {
                    date: None,
                    date_time: Some(row.end.to_rfc3339()),
                },
            })
            .collect();
        Ok(EventRead::Events(events))
    }
}

fn overlaps(
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
    window_start: DateTime<FixedOffset>,
    window_end: DateTime<FixedOffset>,
) -> bool {
    if end <= start {
        window_start <= start && start < window_end
    } else {
        start < window_end && window_start < end
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use async_trait::async_trait;
    use wiremock::matchers::{body_json, body_partial_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{
        event_body, AttorneyCalendars, CalendarError, CalendarEvent, CalendarRole, CalendarService,
        FakeCalendar, GoogleCalendar, ProjectGuestPolicy, StoredEvent,
    };

    #[derive(Debug)]
    struct StaticToken;

    #[async_trait]
    impl google_cloud_token::TokenSource for StaticToken {
        async fn token(&self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
            Ok("Bearer test-token".into())
        }
    }

    fn google(server: &MockServer) -> GoogleCalendar {
        GoogleCalendar::from_parts(Arc::new(StaticToken), &server.uri(), "owner@calendar.test")
    }

    #[tokio::test]
    async fn a_named_work_block_recovers_a_committed_insert_after_its_response_is_lost() {
        let server = MockServer::start().await;
        let calendar = google(&server);
        let id = "focus00000000000000000000000000000042";
        let mut block = event();
        block.timing = super::EventTiming::BusyUntil(block.start + chrono::TimeDelta::hours(1));
        let mut created = serde_json::json!(event_body(&block));
        created["id"] = id.into();
        let booking_request = created.clone();
        created["etag"] = "first".into();
        created["htmlLink"] = "https://calendar.example.test/synthetic".into();
        let mut baselined = created.clone();
        let private = &mut baselined["extendedProperties"]["private"];
        private[super::BASELINE] = super::event_fingerprint(&created).into();
        private[super::CONTENT_BASELINE] = super::content_fingerprint(&created).into();

        for (status, priority) in [(500, 1), (409, 2), (200, 3)] {
            let response = ResponseTemplate::new(status).set_body_json(serde_json::json!({
                "id": "unrelated"
            }));
            Mock::given(method("POST"))
                .and(path("/calendars/cal/events"))
                .and(body_json(&booking_request))
                .and(query_param("sendUpdates", "none"))
                .respond_with(response)
                .with_priority(priority)
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        let event_path = format!("/calendars/cal/events/{id}");
        Mock::given(method("GET"))
            .and(path(&event_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(&created))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&event_path))
            .and(header("if-match", "first"))
            .and(body_json(
                serde_json::json!({"extendedProperties": {"private": {
                    (super::BASELINE): super::event_fingerprint(&created),
                    (super::CONTENT_BASELINE): super::content_fingerprint(&created),
                }}}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(baselined))
            .expect(1)
            .mount(&server)
            .await;

        assert!(matches!(
            calendar.insert_named_work_block("cal", id, &block).await,
            Err(CalendarError::Api { status: 500, .. })
        ));
        let saved = calendar
            .insert_named_work_block("cal", id, &block)
            .await
            .unwrap();
        assert_eq!(saved.id, id);
        assert!(saved.can_write());
        assert_eq!(
            saved.html_link.as_deref(),
            Some("https://calendar.example.test/synthetic")
        );
        assert!(matches!(
            calendar.insert_named_work_block("cal", id, &block).await,
            Err(CalendarError::UnverifiedEvent)
        ));

        created["summary"] = "Lawyer edited".into();
        let edited = super::stored_event(&created).unwrap();
        assert!(!super::matches_named_work_block(&created, &edited, &block));
    }

    #[tokio::test]
    async fn exact_event_reads_distinguish_absence_and_failure_and_keep_guest_evidence() {
        let server = MockServer::start().await;
        let calendar = google(&server);
        for (id, status, body) in [
            ("absent", 404, serde_json::Value::Null),
            ("unavailable", 503, serde_json::Value::Null),
            (
                "host",
                200,
                serde_json::json!({"id":"host", "attendees":[{"organizer":true}]}),
            ),
            (
                "guest",
                200,
                serde_json::json!({"id":"guest", "attendees":[{"email":"guest@example.test"}]}),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/calendars/cal/events/{id}")))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        assert!(calendar.event("cal", "absent").await.unwrap().is_none());
        assert!(matches!(
            calendar.event("cal", "unavailable").await,
            Err(CalendarError::Api { status: 503, .. })
        ));
        for (id, has_guests) in [("host", false), ("guest", true)] {
            let saved = calendar.event("cal", id).await.unwrap().unwrap();
            assert_eq!(saved.has_guests(), has_guests);
        }
    }

    #[tokio::test]
    async fn google_slot_lookup_compares_both_instants_and_protects_guests() {
        let server = MockServer::start().await;
        let mut hearing = event();
        hearing.summary = model::projects::calendar_event_title("sample", "Hearing");
        hearing.timing = super::EventTiming::Hearing(60);
        let row = serde_json::json!({
            "id":"original","etag":"v1","summary":"Hearing","organizer":{"self":true},
            "start":{"dateTime":"2026-11-03T01:00:00Z"},"end":{"dateTime":"2026-11-03T02:00:00Z"}
        });
        let mut shorter = row.clone();
        shorter["end"]["dateTime"] = "2026-11-03T01:30:00Z".into();
        let mut invited = row.clone();
        invited["attendees"] = serde_json::json!([{"email":"guest@example.test"}]);
        for (calendar_id, items) in [("shared", vec![shorter, row]), ("invited", vec![invited])] {
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{calendar_id}/events")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"items":items})),
                )
                .mount(&server)
                .await;
        }
        let google = google(&server);
        assert_eq!(
            google
                .deadline_slot_match("shared", &hearing)
                .await
                .unwrap()
                .unwrap()
                .id,
            "original"
        );
        assert!(matches!(
            google.deadline_slot_match("invited", &hearing).await,
            Err(CalendarError::UnverifiedEvent)
        ));
        assert_eq!(
            model::projects::calendar_event_title("sample", "sample: Call"),
            "sample: Call"
        );
    }

    #[tokio::test]
    async fn missing_configuration_names_every_key() {
        let error = GoogleCalendar::from_lookup(|_| None)
            .await
            .err()
            .expect("missing calendar configuration");
        let message = error.to_string();
        assert!(message.contains(super::CALENDAR_OWNER_ENV), "{message}");
        assert!(
            message.contains("NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn lists_new_project_calendars_and_preserves_existing_display_preferences() {
        let server = MockServer::start().await;
        for (id, response) in [
            (
                "existing",
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"id":"existing","selected":false,"hidden":true}),
                ),
            ),
            ("new", ResponseTemplate::new(404)),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/users/me/calendarList/{id}")))
                .respond_with(response)
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/users/me/calendarList/new"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id":"new"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/users/me/calendarList"))
            .and(body_json(serde_json::json!({"id":"new","selected":true})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let participant = google(&server);
        participant.ensure_listed("existing").await.unwrap();
        participant.ensure_listed("new").await.unwrap();
    }

    #[tokio::test]
    async fn subscription_requires_exact_readback_after_success_or_conflict() {
        let server = MockServer::start().await;
        let calendar = google(&server);
        for (id, insert_status, returned_id) in [
            ("raced", 409, Some("raced")),
            ("wrong", 409, Some("other")),
            ("missing", 200, None),
        ] {
            let entry = format!("/users/me/calendarList/{id}");
            Mock::given(method("GET"))
                .and(path(&entry))
                .respond_with(ResponseTemplate::new(404))
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(&entry))
                .respond_with(match returned_id {
                    Some(id) => {
                        ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": id}))
                    }
                    None => ResponseTemplate::new(404),
                })
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/users/me/calendarList"))
                .and(body_json(serde_json::json!({"id":id,"selected":true})))
                .respond_with(ResponseTemplate::new(insert_status))
                .expect(1)
                .mount(&server)
                .await;
            let result = calendar.ensure_listed(id).await;
            if returned_id == Some(id) {
                result.unwrap();
            } else {
                assert!(matches!(
                    result,
                    Err(CalendarError::UnverifiedCalendarListEntry)
                ));
            }
        }
    }

    #[tokio::test]
    async fn creates_a_calendar_named_for_the_project_code() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars"))
            .and(body_json(
                serde_json::json!({ "summary": "matter-42", "timeZone":"America/Chicago" }),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "id": "c_42@group.calendar.example.com" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let calendar = google(&server)
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        assert_eq!(calendar.id, "c_42@group.calendar.example.com");
        assert_eq!(calendar.summary, "matter-42");
    }

    #[tokio::test]
    async fn timezone_reconcile_changes_only_drifted_managed_calendar_metadata() {
        let server = MockServer::start().await;
        let mut calendar = google(&server);
        calendar.namespace = Some("production");
        let marker = "Navigator Project Calendar (production)";
        let zone = "America/Phoenix";
        for (id, before, description, owner) in [
            ("moved", "UTC", marker, "owner@calendar.test"),
            ("current", zone, marker, "owner@calendar.test"),
            ("manual", "UTC", "", "owner@calendar.test"),
            ("transferred", "UTC", marker, "other@calendar.test"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{id}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id":id,"summary":"sample","description":description,"timeZone":before,
                    "dataOwner":owner,"etag":"version-one"
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("PATCH"))
            .and(path("/calendars/moved"))
            .and(wiremock::matchers::header("if-match", "version-one"))
            .and(body_json(serde_json::json!({"timeZone": zone})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        for id in ["moved", "current", "manual"] {
            calendar
                .reconcile_calendar_timezone("sample", id, zone)
                .await
                .unwrap();
        }
        assert!(matches!(
            calendar
                .reconcile_calendar_timezone("sample", "transferred", zone)
                .await,
            Err(CalendarError::UnverifiedCalendarMetadata)
        ));
    }

    #[tokio::test]
    async fn staging_creates_and_finds_only_its_own_project_calendars() {
        let server = MockServer::start().await;
        let mut calendar = google(&server);
        calendar.namespace = Some("staging");
        let marker = "Navigator Project Calendar (staging)";
        Mock::given(method("POST"))
            .and(path("/calendars"))
            .and(body_json(serde_json::json!({
                "summary": "staging-fixture", "description": marker, "timeZone":"America/New_York"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "staging-id"
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/calendarList"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [
                    {"id": "staging-id", "summary": "staging-fixture", "description": marker},
                    {"id": "production-id", "summary": "staging-fixture", "description": "Navigator Project Calendar (production)"},
                    {"id": "legacy-id", "summary": "staging-fixture"}
                ]
            })))
            .expect(2)
            .mount(&server)
            .await;
        assert_eq!(
            calendar
                .create_calendar("fixture", "America/New_York")
                .await
                .unwrap()
                .summary,
            "staging-fixture"
        );
        assert_eq!(
            calendar.find_calendar("fixture").await.unwrap().unwrap().id,
            "staging-id"
        );
        Mock::given(method("GET"))
            .and(path("/calendars/legacy-id"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "legacy-id", "summary": "staging-fixture"
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert!(!calendar.calendar_exists("legacy-id").await.unwrap());
        calendar.namespace = Some("production");
        assert_eq!(
            calendar
                .find_calendar("staging-fixture")
                .await
                .unwrap()
                .unwrap()
                .id,
            "production-id"
        );
    }

    #[tokio::test]
    async fn finds_an_owned_calendar_by_name_across_pages() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/calendarList"))
            .and(query_param("pageToken", "next"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [{ "id": "c_42@group.calendar.example.com", "summary": "matter-42" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/calendarList"))
            .and(query_param("minAccessRole", "owner"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [{ "id": "c_other@group.calendar.example.com", "summary": "matter-7" }],
                "nextPageToken": "next"
            })))
            .mount(&server)
            .await;
        let found = google(&server).find_calendar("matter-42").await.unwrap();
        assert_eq!(
            found.map(|calendar| calendar.id).as_deref(),
            Some("c_42@group.calendar.example.com")
        );
    }

    #[tokio::test]
    async fn a_missing_calendar_reads_as_absent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/calendars/c_gone@group.calendar.example.com"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(!google(&server)
            .calendar_exists("c_gone@group.calendar.example.com")
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn calendar_list_absence_is_checked_against_the_recorded_resource() {
        let server = MockServer::start().await;
        let calendar = google(&server);
        for (id, status, expected) in [
            (
                "unlisted",
                200,
                "absent from the delegated owner's calendar list",
            ),
            ("hidden", 404, "missing or hidden"),
            ("denied", 403, "cannot access"),
            ("deleted", 410, "was deleted"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/users/me/calendarList/{id}")))
                .respond_with(ResponseTemplate::new(404))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{id}")))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&server)
                .await;
            let detail = calendar
                .recorded_calendar_problem("synthetic", id)
                .await
                .unwrap()
                .unwrap();
            assert!(detail.contains(expected), "{detail}");
        }
    }

    #[tokio::test]
    async fn a_linked_calendar_must_have_the_projects_name_and_be_owned() {
        let server = MockServer::start().await;
        for (id, summary, role) in [
            ("owned", "synthetic", "owner"),
            ("other-project", "different", "owner"),
            ("other-firm", "synthetic", "reader"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/users/me/calendarList/{id}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": id, "summary": summary, "accessRole": role
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        let calendar = google(&server);
        assert!(calendar
            .recorded_calendar_matches("synthetic", "owned")
            .await
            .unwrap());
        assert!(!calendar
            .recorded_calendar_matches("synthetic", "other-project")
            .await
            .unwrap());
        assert!(!calendar
            .recorded_calendar_matches("synthetic", "other-firm")
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn a_domain_grant_blocks_automatic_sharing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/calendars/shared/acl"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [{"role": "reader", "scope": {"type": "domain", "value": "example.com"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            google(&server).verify_private_acl("shared").await,
            Err(CalendarError::Api { status: 403, .. })
        ));
    }

    #[tokio::test]
    async fn title_repair_only_patches_the_summary_of_an_owned_event() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/calendars/shared/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": [
                {"id":"series","etag":"one","organizer":{"self":true},"summary":"Hearing - acme"},
                {"id":"correct","etag":"two","organizer":{"self":true},"summary":"acme: Call"},
                {"id":"external","etag":"three","organizer":{"self":false},"summary":"Meeting"},
                {"id":"locked","etag":"four","organizer":{"self":true},"locked":true}
            ]}))).mount(&server).await;
        Mock::given(method("PATCH"))
            .and(path("/calendars/shared/events/series"))
            .and(query_param("sendUpdates", "none"))
            .and(wiremock::matchers::header("if-match", "one"))
            .and(body_json(serde_json::json!({"summary":"acme: Hearing"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        google(&server)
            .reconcile_project_events(
                "shared",
                Some("acme"),
                &BTreeMap::new(),
                &BTreeSet::new(),
                &ProjectGuestPolicy::default(),
            )
            .await
            .unwrap();
    }

    #[test]
    fn an_existing_manual_guest_is_preserved_on_a_shared_calendar() {
        let event: super::MembershipEvent = serde_json::from_value(serde_json::json!({
            "id":"direct","etag":"one","summary":"sample: Meeting","organizer":{"self":true},
            "attendees":[{"email":"clerk@example.test","responseStatus":"accepted"}]
        }))
        .unwrap();
        assert_eq!(
            event
                .membership_patch(Some("sample"), &BTreeMap::new())
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn bookings_merge_managed_participants_with_approved_guests_and_resources() {
        let server = MockServer::start().await;
        let clerk = uuid::Uuid::from_u128(1);
        let lawyer = uuid::Uuid::from_u128(2);
        let roster = [
            (clerk, "clerk@example.test".into()),
            (lawyer, "lawyer@example.test".into()),
        ]
        .into();
        let booking = serde_json::json!({
            "id":"booking","etag":"one","summary":"sample: Booking","organizer":{"self":true},
            "attendees":[{"email":"guest@outside.test","responseStatus":"accepted"},
                {"email":"room@example.test","resource":true},{"email":"lawyer@example.test","responseStatus":"tentative"}]
        });
        Mock::given(method("GET"))
            .and(path("/calendars/shared/events"))
            .and(wiremock::matchers::query_param_contains("timeMin", "T"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"items":[booking]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH")).and(path("/calendars/shared/events/booking"))
            .and(wiremock::matchers::header("if-match","one"))
            .and(body_json(serde_json::json!({"attendees":[
                {"email":"guest@outside.test","responseStatus":"accepted"},
                {"email":"room@example.test","resource":true},{"email":"lawyer@example.test","responseStatus":"tentative"},
                {"email":"clerk@example.test"}],
                "extendedProperties":{"private":{format!("nv_invited_{}",clerk.simple()):"clerk@example.test"}}
            }))).respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
        google(&server)
            .reconcile_project_events(
                "shared",
                Some("sample"),
                &roster,
                &roster.keys().copied().collect(),
                &ProjectGuestPolicy {
                    invite_participants: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    #[test]
    fn matter_invitees_get_every_event_and_an_events_own_choice_wins() {
        let [nick, waleed] = [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)];
        let roster: BTreeMap<_, String> = [
            (nick, "nick@example.test".into()),
            (waleed, "waleed@example.test".into()),
        ]
        .into();
        let mut policy = ProjectGuestPolicy {
            matter_invitees: [nick].into(),
            ..Default::default()
        };
        let ids = |guests: BTreeMap<uuid::Uuid, &str>| guests.into_keys().collect::<Vec<_>>();
        assert_eq!(ids(policy.guests(Some("hearing"), &roster)), [nick]);
        assert_eq!(ids(policy.guests(None, &roster)), [nick]);
        // The matter's own switch still invites everyone.
        policy.invite_participants = true;
        assert_eq!(ids(policy.guests(None, &roster)), [nick, waleed]);
        // An event's own choice wins over both, including leaving the invitee off.
        policy.overrides.insert("private".into(), vec![waleed]);
        assert_eq!(ids(policy.guests(Some("private"), &roster)), [waleed]);
    }

    #[tokio::test]
    async fn a_recurring_booking_changes_only_upcoming_occurrences() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/calendars/shared/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items":[
                {"id":"series","etag":"master","organizer":{"self":true},"recurrence":["RRULE:FREQ=WEEKLY;COUNT=3"]}
            ]}))).expect(1).mount(&server).await;
        Mock::given(method("GET")).and(path("/calendars/shared/events/series/instances"))
            .and(wiremock::matchers::query_param_contains("timeMin","T"))
            .and(wiremock::matchers::query_param_is_missing("timeMax"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items":[
                {"id":"next","etag":"one","summary":"sample: Booking","organizer":{"self":true}},
                {"id":"private-choice","etag":"two","summary":"sample: Booking","organizer":{"self":true}}
            ]}))).expect(1).mount(&server).await;
        Mock::given(method("PATCH"))
            .and(path("/calendars/shared/events/next"))
            .and(wiremock::matchers::header("if-match", "one"))
            .and(query_param("sendUpdates", "all"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let policy = ProjectGuestPolicy {
            invite_participants: true,
            overrides: [("private-choice".into(), vec![])].into(),
            ..Default::default()
        };
        let members = [(uuid::Uuid::nil(), "lawyer@example.test".into())].into();
        google(&server)
            .reconcile_project_events(
                "shared",
                Some("sample"),
                &members,
                &members.keys().copied().collect(),
                &policy,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unreadable_events_leave_guest_reconciliation_unknown() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/calendars/shared/events"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            google(&server)
                .reconcile_project_events(
                    "shared",
                    Some("sample"),
                    &BTreeMap::new(),
                    &BTreeSet::new(),
                    &ProjectGuestPolicy::default(),
                )
                .await,
            Err(CalendarError::Api { status: 503, .. })
        ));
    }

    #[test]
    fn offboarding_revokes_only_marked_guests_who_lost_calendar_access() {
        let event: super::MembershipEvent = serde_json::from_value(serde_json::json!({
            "id":"series", "etag":"one", "organizer":{"self":true},
            "extendedProperties":{"private":{"nv_invited_old":"old@example.com","nv_invited_current":"current@example.com"}},
            "attendees":[{"email":"old@example.com"},{"email":"manual@example.com"},{"email":"current@example.com","responseStatus":"accepted"}]
        })).unwrap();
        let members = [(uuid::Uuid::nil(), "current@example.com")].into();
        assert_eq!(
            event.membership_patch(None, &members).unwrap(),
            Some(serde_json::json!({
                "attendees":[{"email":"manual@example.com"},{"email":"current@example.com","responseStatus":"accepted"}],
                "extendedProperties":{"private":{"nv_invited_old":null}}
            }))
        );
    }

    #[tokio::test]
    async fn quiet_reader_grant_preserves_an_existing_role() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars/shared/acl"))
            .and(query_param("sendNotifications", "false"))
            .respond_with(ResponseTemplate::new(409))
            .expect(1)
            .mount(&server)
            .await;
        assert!(!google(&server)
            .grant_reader("shared", "clerk@example.com")
            .await
            .unwrap());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn shares_without_a_notification_email() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_42@group.calendar.example.com/acl"))
            .and(query_param("sendNotifications", "false"))
            .and(body_json(serde_json::json!({
                "role": "writer",
                "scope": { "type": "user", "value": "lawyer@example.com" }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&server)
            .await;
        google(&server)
            .set_member_role(
                "c_42@group.calendar.example.com",
                "lawyer@example.com",
                CalendarRole::Writer,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn updates_an_existing_writer_grant_without_notifying() {
        let server = MockServer::start().await;
        let acl = "/calendars/c_42@group.calendar.example.com/acl";
        Mock::given(method("POST"))
            .and(path(acl))
            .and(query_param("sendNotifications", "false"))
            .respond_with(ResponseTemplate::new(409))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(acl))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [{
                    "id": "user:Clerk@example.com",
                    "role": "writer",
                    "scope": { "type": "user", "value": "Clerk@example.com" }
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("{acl}/user:Clerk@example.com")))
            .and(query_param("sendNotifications", "false"))
            .and(body_json(serde_json::json!({ "role": "reader" })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        google(&server)
            .set_member_role(
                "c_42@group.calendar.example.com",
                "clerk@example.com",
                CalendarRole::Reader,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn lists_only_people_from_the_sharing_rules() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/calendars/c_42@group.calendar.example.com/acl"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [
                    { "role": "owner", "scope": { "type": "user", "value": "owner@example.com" } },
                    { "role": "writer", "scope": { "type": "user", "value": "lawyer@example.com" } },
                    { "role": "freeBusyReader", "scope": { "type": "user", "value": "clerk@example.com" } },
                    { "role": "reader", "scope": { "type": "domain", "value": "example.com" } },
                    { "role": "freeBusyReader", "scope": { "type": "default" } }
                ]
            })))
            .mount(&server)
            .await;
        let members = google(&server)
            .members("c_42@group.calendar.example.com")
            .await
            .unwrap();
        let summary: Vec<_> = members
            .iter()
            .map(|member| (member.email.as_str(), member.role))
            .collect();
        assert_eq!(
            summary,
            [
                ("owner@example.com", CalendarRole::Owner),
                ("lawyer@example.com", CalendarRole::Writer),
                ("clerk@example.com", CalendarRole::FreeBusyReader),
            ]
        );
    }

    #[tokio::test]
    async fn an_api_refusal_names_the_action_and_status() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let error = google(&server)
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            CalendarError::Api {
                action: "creating a calendar",
                status: 403
            }
        ));
    }

    #[tokio::test]
    async fn the_fake_shares_and_refuses_an_unknown_calendar() {
        let calendar = FakeCalendar::default();
        let created = calendar
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        calendar
            .set_member_role(&created.id, "lawyer@example.com", CalendarRole::Writer)
            .await
            .unwrap();
        assert_eq!(
            calendar.sharing(&created.id).get("lawyer@example.com"),
            Some(&CalendarRole::Writer)
        );
        assert_eq!(
            calendar.find_calendar("matter-42").await.unwrap(),
            Some(created)
        );
        assert!(calendar
            .set_member_role("c_unknown", "lawyer@example.com", CalendarRole::Writer)
            .await
            .is_err());
    }

    #[test]
    fn civil_date_writes_an_exclusive_date_end_and_hearing_blocks_an_hour() {
        let mut event = event();
        event.timing = super::EventTiming::AllDay("2028-12-31".parse().unwrap());
        let json = serde_json::to_value(super::event_body(&event)).unwrap();
        assert_eq!(json["start"], serde_json::json!({"date":"2028-12-31"}));
        assert_eq!(json["end"], serde_json::json!({"date":"2029-01-01"}));
        assert_eq!(json["transparency"], "transparent");
        event.timing = super::EventTiming::Hearing(60);
        let json = serde_json::to_value(super::event_body(&event)).unwrap();
        assert_eq!(json["transparency"], "opaque");
        assert_eq!(
            json["end"]["dateTime"],
            (event.start + chrono::Duration::hours(1)).to_rfc3339()
        );
    }

    #[test]
    fn an_open_timed_deadline_is_a_busy_minute_and_a_closed_one_is_free() {
        let mut event = event();
        event.timing = super::EventTiming::Due;
        let json = serde_json::to_value(super::event_body(&event)).unwrap();
        assert_eq!(json["transparency"], "opaque");
        assert_eq!(
            json["end"]["dateTime"],
            (event.start + chrono::Duration::minutes(1)).to_rfc3339()
        );
        event.timing = super::EventTiming::Instant;
        let json = serde_json::to_value(super::event_body(&event)).unwrap();
        assert_eq!(json["transparency"], "transparent");
    }

    #[test]
    fn google_omits_an_unsupported_lead_and_preserves_all_three_court_popups() {
        let mut event = event();
        event.reminder_minutes = vec![43_200, 10_080, 4_320, 1_440];
        let body = serde_json::to_value(super::event_body(&event)).unwrap();
        assert_eq!(
            body["reminders"],
            serde_json::json!({
                "useDefault":false, "overrides":[
                    {"method":"popup","minutes":10_080}, {"method":"popup","minutes":4_320},
                    {"method":"popup","minutes":1_440}
                ]
            })
        );
    }

    fn event() -> CalendarEvent {
        CalendarEvent {
            summary: "acme: Court order deadline".into(),
            description: Some("Authority: Order setting briefing".into()),
            location: None,
            color_id: Some("11".into()),
            start: DateTime::parse_from_rfc3339("2026-11-02T17:00:00-08:00").unwrap(),
            sequence: 3,
            cancelled: false,
            timing: super::EventTiming::Instant,
            reminder_minutes: vec![10_080],
            private_properties: BTreeMap::from([
                ("navigator_mirror".to_string(), "deadline".to_string()),
                (
                    "deadline_id".to_string(),
                    "0190a000-0000-7000-8000-000000000001".to_string(),
                ),
                ("body_sha".to_string(), "abc123".to_string()),
            ]),
        }
    }

    #[test]
    fn a_booking_hold_has_no_guests_or_matter_details() {
        let hold = CalendarEvent {
            summary: "Busy".into(),
            description: None,
            location: None,
            color_id: None,
            start: "2026-11-26T12:30:00Z".parse().unwrap(),
            timing: super::EventTiming::BusyUntil("2026-11-26T12:50:15Z".parse().unwrap()),
            sequence: 0,
            cancelled: false,
            reminder_minutes: Vec::new(),
            private_properties: BTreeMap::new(),
        };
        let body = serde_json::to_value(event_body(&hold)).unwrap();
        assert_eq!(body["visibility"], "private");
        assert_eq!(body["transparency"], "opaque");
        assert_eq!(body["end"]["dateTime"], "2026-11-26T12:50:15+00:00");
        for key in ["attendees", "description", "location"] {
            assert!(body.get(key).is_none());
        }
        assert_eq!(body["reminders"]["useDefault"], false);
    }

    #[test]
    fn a_booking_hold_is_recoverable_if_google_created_it_before_the_baseline_stamp() {
        let mut record = serde_json::json!({
            "id": "hold",
            "etag": "one",
            "summary": "Busy",
            "status": "confirmed",
            "visibility": "private",
            "start": {"dateTime": "2026-11-26T07:30:00-05:00"},
            "end": {"dateTime": "2026-11-26T07:45:00-05:00"},
            "reminders": {"useDefault": false},
            "extendedProperties": {"private": {
                (super::BOOKING_MARKER): super::BOOKING_VERSION,
                (super::BOOKING_INTERVAL): "2026-11-26T12:30:00+00:00/2026-11-26T12:45:00+00:00"
            }}
        });
        assert!(super::stored_event(&record).unwrap().can_write());
        record["description"] = "A person's own edit".into();
        assert!(!super::stored_event(&record).unwrap().can_write());
    }

    #[test]
    fn a_date_or_title_changed_in_google_is_offered_and_anything_else_is_held() {
        let mut resource = serde_json::json!({
            "id": "evt",
            "etag": "one",
            "summary": "acme: FILING – Answer due",
            "description": "Navigator's own text",
            "status": "confirmed",
            "start": {"date": "2026-12-10"},
            "end": {"date": "2026-12-11"},
            "reminders": {"useDefault": false, "overrides": []},
            "extendedProperties": {"private": {"navigator": "deadline"}}
        });
        resource["extendedProperties"]["private"][super::BASELINE] =
            super::event_fingerprint(&resource).into();
        resource["extendedProperties"]["private"][super::CONTENT_BASELINE] =
            super::content_fingerprint(&resource).into();
        let stored = super::stored_event(&resource).unwrap();
        assert!(stored.can_write() && stored.google_edit().is_none());
        resource["start"] = serde_json::json!({"date": "2026-12-14"});
        resource["end"] = serde_json::json!({"date": "2026-12-15"});
        resource["summary"] = "acme: FILING – Answer to the amended complaint".into();
        resource["etag"] = "two".into();
        let stored = super::stored_event(&resource).unwrap();
        assert!(
            !stored.can_write(),
            "a hand edit is never overwritten before it is applied"
        );
        let edit = stored.google_edit().unwrap();
        assert_eq!(
            edit.start,
            super::EventStart::Date(chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap())
        );
        assert_eq!(
            edit.summary,
            "acme: FILING – Answer to the amended complaint"
        );
        assert!(stored.taken_over().can_write());
        resource["description"] = "A person's own note".into();
        let stored = super::stored_event(&resource).unwrap();
        assert!(
            stored.google_edit().is_none() && !stored.taken_over().can_write(),
            "other edits stay held"
        );
    }

    #[test]
    fn a_reminder_changed_in_google_is_read_and_keeps_the_event_writable() {
        let mut resource = serde_json::json!({
            "id": "evt",
            "etag": "one",
            "summary": "acme: Answer due",
            "status": "confirmed",
            "start": {"date": "2026-12-10"},
            "end": {"date": "2026-12-11"},
            "reminders": {"useDefault": false, "overrides": [
                {"method": "popup", "minutes": 1440},
                {"method": "popup", "minutes": 10080}
            ]},
            "extendedProperties": {"private": {"navigator": "deadline"}}
        });
        let legacy = super::legacy_event_fingerprint(&resource);
        resource["extendedProperties"]["private"][super::BASELINE] = legacy.into();
        let stored = super::stored_event(&resource).unwrap();
        assert!(
            stored.can_write(),
            "a baseline stamped before reminders were left out still matches"
        );
        assert_eq!(stored.reminders, Some(vec![10_080, 1_440]));
        resource["extendedProperties"]["private"][super::BASELINE] =
            super::event_fingerprint(&resource).into();
        resource["reminders"]["overrides"] = serde_json::json!([{"method": "email", "minutes": 300}, {"method": "popup", "minutes": 300}]);
        let stored = super::stored_event(&resource).unwrap();
        assert!(
            stored.can_write(),
            "a lawyer's reminder change is not a hand edit"
        );
        assert_eq!(stored.reminders, Some(vec![300]));
        resource["reminders"] = serde_json::json!({"useDefault": true});
        assert_eq!(super::stored_event(&resource).unwrap().reminders, None);
        resource["summary"] = "acme: Answer due (moved)".into();
        assert!(!super::stored_event(&resource).unwrap().can_write());
    }

    async fn mock_mirror_write(
        server: &MockServer,
        calendar_id: &str,
        id: &str,
        event: &CalendarEvent,
    ) -> ResponseTemplate {
        let mut resource = serde_json::json!(event_body(event));
        resource["id"] = id.into();
        resource["etag"] = "written".into();
        let written = ResponseTemplate::new(200).set_body_json(&resource);
        let hash = super::event_fingerprint(&resource);
        let content = super::content_fingerprint(&resource);
        resource["extendedProperties"]["private"][super::BASELINE] = hash.clone().into();
        resource["extendedProperties"]["private"][super::CONTENT_BASELINE] = content.clone().into();
        resource["etag"] = "baselined".into();
        Mock::given(method("PATCH"))
            .and(path(format!("/calendars/{calendar_id}/events/{id}")))
            .and(wiremock::matchers::header("if-match", "written"))
            .and(body_json(
                serde_json::json!({"extendedProperties":{"private":{(super::BASELINE):hash,(super::CONTENT_BASELINE):content}}}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(resource))
            .expect(1)
            .mount(server)
            .await;
        written
    }

    fn previous() -> StoredEvent {
        StoredEvent {
            attendees: Vec::new(),
            id: "evt_1".into(),
            html_link: None,
            private_properties: BTreeMap::new(),
            writable_etag: Some("original".into()),
            reminders: None,
            google_edit: None,
            edited_etag: None,
            etag: Some("original".into()),
            updated: None,
            current: None,
            description: None,
            location: None,
            color_id: None,
            meeting_material: false,
            cancelled: false,
        }
    }

    #[tokio::test]
    async fn managed_appearances_notify_on_create_move_and_cancel() {
        use wiremock::matchers::query_param;

        let server = MockServer::start().await;
        let mut appearance = event();
        appearance.timing = super::EventTiming::Hearing(60);
        appearance.set_project_guests([("synthetic", "lawyer@example.test")]);
        let guest = serde_json::json!({"attendees":[{"email":"lawyer@example.test"}],"guestsCanInviteOthers":false});
        Mock::given(method("POST"))
            .and(path("/calendars/cal/events"))
            .and(query_param("sendUpdates", "all"))
            .and(body_partial_json(guest))
            .respond_with(mock_mirror_write(&server, "cal", "evt_1", &appearance).await)
            .expect(1)
            .mount(&server)
            .await;
        let calendar = google(&server);
        let mut saved = calendar.insert_event("cal", &appearance).await.unwrap();
        saved.attendees[0]["responseStatus"] = "accepted".into();
        appearance.set_project_guests([("joining", "clerk@example.test")]);
        appearance.start += chrono::TimeDelta::days(1);
        Mock::given(method("PATCH"))
            .and(path("/calendars/cal/events/evt_1"))
            .and(query_param("sendUpdates", "all"))
            .and(wiremock::matchers::header("if-match", "baselined"))
            .and(body_partial_json(serde_json::json!({"attendees":[
                {"email":"lawyer@example.test","responseStatus":"accepted"},
                {"email":"clerk@example.test"}
            ]})))
            .respond_with(mock_mirror_write(&server, "cal", "evt_1", &appearance).await)
            .expect(1)
            .mount(&server)
            .await;
        let moved = calendar
            .patch_event("cal", &saved, &appearance)
            .await
            .unwrap();

        Mock::given(method("DELETE"))
            .and(path("/calendars/cal/events/evt_1"))
            .and(query_param("sendUpdates", "all"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        calendar.delete_event("cal", &moved).await.unwrap();
    }

    #[tokio::test]
    async fn an_omitted_invitation_is_not_stamped_as_a_successful_mirror() {
        let server = MockServer::start().await;
        let mut appearance = event();
        appearance.timing = super::EventTiming::Hearing(60);
        appearance.set_project_guests([("synthetic", "lawyer@example.test")]);
        let mut response = serde_json::json!(event_body(&appearance));
        response["id"] = "evt_1".into();
        response["etag"] = "written".into();
        response["attendeesOmitted"] = true.into();
        response["attendees"] = serde_json::json!([]);
        Mock::given(method("POST"))
            .and(path("/calendars/cal/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            google(&server).insert_event("cal", &appearance).await,
            Err(CalendarError::UnverifiedEvent)
        ));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[test]
    fn managed_appearance_survives_rsvp_and_offboarding_but_refuses_unsafe_writes() {
        let mut appearance = event();
        appearance.timing = super::EventTiming::Hearing(60);
        appearance.set_project_guests([("synthetic", "lawyer@example.test")]);
        let (_, saved) = super::fake_mirror_write("appearance", appearance.clone());
        let mut resource = super::fake_event_resource("appearance", &appearance);
        resource["extendedProperties"]["private"][super::BASELINE] =
            saved.private_properties[super::BASELINE].clone().into();
        resource["attendees"][0]["responseStatus"] = "accepted".into();
        assert!(super::stored_event(&resource).unwrap().can_write());
        resource["attendees"][0]["organizer"] = true.into();
        assert!(super::stored_event(&resource).unwrap().can_write());
        for field in ["locked", "attendeesOmitted"] {
            let mut refused = resource.clone();
            refused[field] = true.into();
            assert!(!super::stored_event(&refused).unwrap().can_write());
        }
        let mut untracked = resource.clone();
        untracked["attendees"][0]["email"] = "guest@example.test".into();
        // A guest the lawyer added to a stamped event stays writable; Navigator's write keeps attendees it did not invite.
        assert!(super::stored_event(&untracked).unwrap().can_write());
        resource["attendees"] = serde_json::json!([]);
        resource["extendedProperties"]["private"]
            .as_object_mut()
            .unwrap()
            .remove("nv_invited_synthetic");
        assert!(super::stored_event(&resource).unwrap().can_write());
    }

    #[test]
    fn a_colored_event_writes_colorid_and_an_uncolored_one_omits_it() {
        let colored = serde_json::to_value(event_body(&event())).unwrap();
        assert_eq!(colored["colorId"], "11");
        let mut plain = event();
        plain.color_id = None;
        let plain = serde_json::to_value(event_body(&plain)).unwrap();
        assert!(plain.get("colorId").is_none());
    }

    #[tokio::test]
    async fn insert_event_posts_a_one_minute_event_with_its_identity() {
        let server = MockServer::start().await;
        let calendar_id = "c_42@group.calendar.example.com";
        Mock::given(method("POST"))
            .and(path(format!("/calendars/{calendar_id}/events")))
            .and(body_json(serde_json::json!({
                "summary": "acme: Court order deadline",
                "description": "Authority: Order setting briefing",
                "colorId": "11",
                "start": { "dateTime": "2026-11-02T17:00:00-08:00" },
                "end": { "dateTime": "2026-11-02T17:01:00-08:00" },
                "status": "confirmed",
                "transparency": "transparent",
                "sequence": 3,
                "reminders": {
                    "useDefault": false,
                    "overrides": [{ "method": "popup", "minutes": 10_080 }]
                },
                "extendedProperties": { "private": {
                    "navigator_mirror": "deadline",
                    "deadline_id": "0190a000-0000-7000-8000-000000000001",
                    "body_sha": "abc123"
                }}
            })))
            .respond_with(mock_mirror_write(&server, calendar_id, "evt_1", &event()).await)
            .expect(1)
            .mount(&server)
            .await;
        let stored_event = google(&server)
            .insert_event(calendar_id, &event())
            .await
            .unwrap();
        assert_eq!(stored_event.id, "evt_1");
        assert_eq!(stored_event.writable_etag.as_deref(), Some("baselined"));
        assert_eq!(stored_event.private_properties["body_sha"], "abc123");
    }

    #[tokio::test]
    async fn an_all_day_event_without_a_reminder_stays_silent() {
        let server = MockServer::start().await;
        let calendar_id = "c_42@group.calendar.example.com";
        let mut silent = event();
        silent.timing = super::EventTiming::AllDay(silent.start.date_naive());
        silent.reminder_minutes.clear();
        Mock::given(method("POST"))
            .and(path(format!("/calendars/{calendar_id}/events")))
            .and(wiremock::matchers::query_param("sendUpdates", "none"))
            .and(body_partial_json(serde_json::json!({
                "start": { "date": "2026-11-02" },
                "reminders": { "useDefault": false, "overrides": [] }
            })))
            .respond_with(mock_mirror_write(&server, calendar_id, "evt_2", &silent).await)
            .expect(1)
            .mount(&server)
            .await;
        let stored_event = google(&server)
            .insert_event(calendar_id, &silent)
            .await
            .unwrap();
        assert_eq!(stored_event.id, "evt_2");
        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = requests[0].body_json().unwrap();
        assert!(body.get("attendees").is_none());
    }

    #[tokio::test]
    async fn a_patch_overwrites_the_navigator_fields_at_the_same_event() {
        let server = MockServer::start().await;
        let calendar_id = "c_42@group.calendar.example.com";
        let mut moved = event();
        moved.sequence = 4;
        moved
            .private_properties
            .insert("body_sha".into(), "def456".into());
        moved.start = DateTime::parse_from_rfc3339("2026-11-09T17:00:00-08:00").unwrap();
        Mock::given(method("PATCH"))
            .and(wiremock::matchers::header("if-match", "original"))
            .and(path(format!("/calendars/{calendar_id}/events/evt_1")))
            .and(body_partial_json(serde_json::json!({
                "sequence": 4,
                "start": { "dateTime": "2026-11-09T17:00:00-08:00" }
            })))
            .respond_with(mock_mirror_write(&server, calendar_id, "evt_1", &moved).await)
            .expect(1)
            .mount(&server)
            .await;
        let stored_event = google(&server)
            .patch_event(calendar_id, &previous(), &moved)
            .await
            .unwrap();
        assert_eq!(
            stored_event.private_properties.get("body_sha"),
            Some(&"def456".to_string())
        );
    }

    #[tokio::test]
    async fn a_racing_edit_blocks_the_patch_and_delete() {
        let server = MockServer::start().await;
        for verb in ["PATCH", "DELETE"] {
            Mock::given(method(verb))
                .and(path("/calendars/cal/events/evt_1"))
                .and(wiremock::matchers::header("if-match", "original"))
                .respond_with(ResponseTemplate::new(412))
                .expect(1)
                .mount(&server)
                .await;
        }
        let calendar = google(&server);
        assert!(matches!(
            calendar.patch_event("cal", &previous(), &event()).await,
            Err(CalendarError::Api { status: 412, .. })
        ));
        assert!(matches!(
            calendar.delete_event("cal", &previous()).await,
            Err(CalendarError::Api { status: 412, .. })
        ));
    }

    #[tokio::test]
    async fn a_racing_edit_cannot_be_adopted_as_the_initial_baseline() {
        let server = MockServer::start().await;
        let mut inserted = serde_json::json!(event_body(&event()));
        inserted["id"] = "evt_1".into();
        inserted["etag"] = "insert-version".into();
        Mock::given(method("POST"))
            .and(path("/calendars/cal/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(inserted))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/calendars/cal/events/evt_1"))
            .and(wiremock::matchers::header("if-match", "insert-version"))
            .respond_with(ResponseTemplate::new(412))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            google(&server).insert_event("cal", &event()).await,
            Err(CalendarError::Api {
                action: "recording the event mirror baseline",
                status: 412
            })
        ));
    }

    #[test]
    fn a_lawyers_call_link_on_a_mirrored_event_is_settled_not_refused() {
        let mut resource = super::fake_event_resource("evt", &event());
        resource["extendedProperties"]["private"][super::BASELINE] =
            super::event_fingerprint(&resource).into();
        resource["summary"] = "CODE: Moved by the lawyer".into();
        resource["conferenceData"] = serde_json::json!({"conferenceId":"test-meet"});
        let stored = super::stored_event(&resource).unwrap();
        assert_eq!(stored.sync_state(), super::SyncState::ChangedInGoogle);
        assert_eq!(
            stored.in_google().map(|edit| edit.summary.as_str()),
            Some("CODE: Moved by the lawyer")
        );
        assert!(stored.claimed().can_write());
        // Without a stamp, the material may be someone else's meeting: it is never taken over.
        let mut foreign = super::fake_event_resource("evt", &event());
        foreign["conferenceData"] = serde_json::json!({"conferenceId":"test-meet"});
        assert!(!super::stored_event(&foreign).unwrap().claimed().can_write());
    }

    #[test]
    fn edited_meeting_content_and_legacy_events_have_no_writable_version() {
        let mut resource = super::fake_event_resource("evt", &event());
        assert!(super::stored_event(&resource)
            .unwrap()
            .writable_etag
            .is_none());
        resource["extendedProperties"]["private"][super::BASELINE] =
            super::event_fingerprint(&resource).into();
        assert!(super::stored_event(&resource)
            .unwrap()
            .writable_etag
            .is_some());
        for (key, value) in [
            ("summary", serde_json::json!("New hearing name")),
            ("description", serde_json::json!("Call notes")),
            (
                "attendees",
                serde_json::json!([{"email":"guest@example.test"}]),
            ),
            ("attachments", serde_json::json!([{"fileId":"recording"}])),
            (
                "conferenceData",
                serde_json::json!({"conferenceId":"test-meet"}),
            ),
            ("id", serde_json::json!("manually-copied-event")),
        ] {
            let mut changed = resource.clone();
            changed[key] = value;
            assert!(
                super::stored_event(&changed)
                    .unwrap()
                    .writable_etag
                    .is_none(),
                "{key}"
            );
        }
        resource["start"]["dateTime"] = "2026-11-03T01:00:00Z".into();
        assert!(super::stored_event(&resource)
            .unwrap()
            .writable_etag
            .is_some());
    }

    #[tokio::test]
    async fn deleting_an_event_already_gone_still_succeeds() {
        let server = MockServer::start().await;
        let calendar_id = "c_42@group.calendar.example.com";
        Mock::given(method("DELETE"))
            .and(path(format!("/calendars/{calendar_id}/events/evt_1")))
            .respond_with(ResponseTemplate::new(204))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("/calendars/{calendar_id}/events/evt_1")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let calendar = google(&server);
        calendar
            .delete_event(calendar_id, &previous())
            .await
            .unwrap();
        calendar
            .delete_event(calendar_id, &previous())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn availability_accepts_only_owned_secondary_calendars_in_the_deployment() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/users/me/calendarList"))
            .and(query_param("minAccessRole", "owner")).and(query_param("showHidden", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items":[
                {"id":"matching","summary":"staging-sample","accessRole":"owner"},
                {"id":"foreign","summary":"staging-sample","accessRole":"owner","description":"Navigator Project Calendar (production)"},
                {"id":"primary","summary":"staging-sample","accessRole":"owner","primary":true},
                {"id":"other","summary":"sample","accessRole":"owner"},
                {"id":"reader","summary":"staging-sample","accessRole":"reader"}
            ]}))).expect(1).mount(&server).await;
        let mut calendar = google(&server);
        calendar.namespace = Some("staging");
        assert_eq!(
            calendar.owned_calendar_codes().await.unwrap(),
            [("matching".into(), "sample".into())].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn project_events_only_read_the_verified_owned_calendar() {
        let server = MockServer::start().await;
        for (id, summary) in [
            ("owned", "sample-litigation"),
            ("different", "another-project"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/users/me/calendarList/{id}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": id, "summary": summary, "accessRole": "owner"
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/calendars/different/events"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/calendars/owned/events"))
            .and(query_param("timeMin", "2026-11-01T00:00:00+00:00"))
            .and(query_param("timeMax", "2026-11-02T00:00:00+00:00"))
            .and(query_param("singleEvents", "true"))
            .and(query_param(
                "fields",
                "nextPageToken,items(id,iCalUID,summary,start,end,transparency,visibility,organizer/self,status,locked,extendedProperties/private)",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [{
                    "id": "evt_1", "summary": "Synthetic call", "visibility": "private",
                    "extendedProperties": {"private": {"navigator_mirror": "deadline"}},
                    "start": {"dateTime": "2026-11-01T13:00:00Z"},
                    "end": {"dateTime": "2026-11-01T14:00:00Z"}
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let calendar = google(&server);
        let start = DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-02T00:00:00Z").unwrap();
        assert!(calendar
            .project_events("sample-litigation", "different", start, end)
            .await
            .unwrap()
            .is_none());
        let events = calendar
            .project_events("sample-litigation", "owned", start, end)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events[0].summary.as_deref(), Some("Synthetic call"));
        assert_eq!(events[0].visibility.as_deref(), Some("private"));
        assert_eq!(
            events[0].private_property("navigator_mirror"),
            Some("deadline")
        );
        let response = serde_json::to_value(&events[0]).unwrap();
        assert!(response.get("extendedProperties").is_none());
        assert!(response.get("visibility").is_none());
    }

    #[tokio::test]
    async fn mirrored_events_paginate_and_filter_by_the_marker() {
        let server = MockServer::start().await;
        let calendar_id = "c_42@group.calendar.example.com";
        Mock::given(method("GET"))
            .and(path(format!("/calendars/{calendar_id}/events")))
            .and(query_param(
                "privateExtendedProperty",
                "navigator_mirror=deadline",
            ))
            .and(query_param("pageToken", "next"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [
                    { "id": "evt_2", "extendedProperties": { "private": { "deadline_id": "d2" } } }
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/calendars/{calendar_id}/events")))
            .and(query_param(
                "privateExtendedProperty",
                "navigator_mirror=deadline",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [
                    { "id": "evt_1", "extendedProperties": { "private": { "deadline_id": "d1" } } }
                ],
                "nextPageToken": "next"
            })))
            .mount(&server)
            .await;
        let events = google(&server)
            .mirrored_events(calendar_id, "navigator_mirror", "deadline")
            .await
            .unwrap();
        let ids: Vec<_> = events.iter().map(|event| event.id.as_str()).collect();
        assert_eq!(ids, ["evt_1", "evt_2"]);
        assert_eq!(
            events[0].private_properties.get("deadline_id"),
            Some(&"d1".to_string())
        );
    }

    #[tokio::test]
    async fn an_event_refusal_names_its_action() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_42@group.calendar.example.com/events"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let error = google(&server)
            .insert_event("c_42@group.calendar.example.com", &event())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            CalendarError::Api {
                action: "inserting an event",
                status: 403
            }
        ));
    }

    #[tokio::test]
    async fn an_unreachable_calendar_service_names_the_call_that_failed() {
        let calendar = GoogleCalendar::from_parts(
            Arc::new(StaticToken),
            "http://127.0.0.1:1",
            "owner@calendar.test",
        );
        assert!(matches!(
            calendar.calendar_exists("cal").await,
            Err(CalendarError::Request { action, .. }) if action == "reading a calendar"
        ));
        assert!(matches!(
            calendar.recorded_calendar_problem("acme", "cal").await,
            Err(CalendarError::Request { action, .. })
                if action == "verifying the recorded Project Calendar owner and name"
        ));
        assert!(matches!(
            calendar.calendar_etag("cal").await,
            Err(CalendarError::Request { action, .. }) if action == "reading the calendar version"
        ));
        assert!(matches!(
            calendar.grant_reader("cal", "reader@example.com").await,
            Err(CalendarError::Request { action, .. }) if action == "granting calendar access"
        ));
        assert!(matches!(
            calendar
                .set_member_role("cal", "reader@example.com", CalendarRole::Writer)
                .await,
            Err(CalendarError::Request { action, .. }) if action == "sharing a calendar"
        ));
        assert!(matches!(
            calendar.delete_event("cal", &previous()).await,
            Err(CalendarError::Request { action, .. }) if action == "deleting an event"
        ));
        assert!(matches!(
            calendar.event("cal", "evt_1").await,
            Err(CalendarError::Request { action, .. }) if action == "reading an event"
        ));
        assert!(matches!(
            calendar.stop_channel("channel", "resource").await,
            Err(CalendarError::Request { action, .. })
                if action == "stopping a calendar push channel"
        ));
    }

    #[tokio::test]
    async fn an_unreadable_calendar_reply_names_the_call_that_read_it() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_string("not a calendar document"))
            .mount(&server)
            .await;
        let mut calendar = google(&server);
        assert!(matches!(
            calendar.create_calendar("acme", "America/Chicago").await,
            Err(CalendarError::Response { action, .. }) if action == "creating a calendar"
        ));
        assert!(matches!(
            calendar.recorded_calendar_problem("acme", "cal").await,
            Err(CalendarError::Response { action, .. })
                if action == "verifying the recorded Project Calendar owner and name"
        ));
        assert!(matches!(
            calendar.calendar_etag("cal").await,
            Err(CalendarError::Response { action, .. }) if action == "reading the calendar version"
        ));
        assert!(matches!(
            calendar.insert_event("cal", &event()).await,
            Err(CalendarError::Response { action, .. }) if action == "inserting an event"
        ));
        assert!(matches!(
            calendar.patch_event("cal", &previous(), &event()).await,
            Err(CalendarError::Response { action, .. }) if action == "updating an event"
        ));
        assert!(matches!(
            calendar.event("cal", "evt_1").await,
            Err(CalendarError::Response { action, .. }) if action == "reading an event"
        ));
        assert!(matches!(
            calendar
                .watch_events("cal", "channel", "https://example.com/hook", "opaque")
                .await,
            Err(CalendarError::Response { action, .. })
                if action == "opening a calendar push channel"
        ));
        // Only a deployment that marks its calendars reads the resource body.
        assert!(calendar.calendar_exists("cal").await.unwrap());
        calendar.namespace = Some("staging");
        assert!(matches!(
            calendar.calendar_exists("cal").await,
            Err(CalendarError::Response { action, .. }) if action == "reading a calendar"
        ));
        assert!(matches!(
            calendar
                .reconcile_calendar_timezone("acme", "cal", "America/Chicago")
                .await,
            Err(CalendarError::Response { action, .. })
                if action == "reading the managed Project Calendar time zone"
        ));
    }

    #[test]
    fn an_all_day_event_is_upcoming_through_its_own_date_and_reads_back_as_a_civil_date() {
        let mut all_day = event();
        let today = chrono::Utc::now()
            .with_timezone(all_day.start.offset())
            .date_naive();
        all_day.timing = super::EventTiming::AllDay(today + chrono::Days::new(1));
        assert!(all_day.upcoming());
        all_day.timing = super::EventTiming::AllDay(today - chrono::Days::new(2));
        assert!(!all_day.upcoming());
        let read = super::ProjectCalendarEventTime::from(super::EventTime::Date(today));
        assert_eq!(read.date, Some(today.to_string()));
        assert_eq!(read.date_time, None);
    }

    #[tokio::test]
    async fn a_refused_calendar_read_reports_the_status_of_each_lookup() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let calendar = google(&server);
        // The booking check accepts only ids on Google's group-calendar host.
        let booking = ["c_42", "group.calendar.google.com"].join("@");
        assert!(matches!(
            calendar
                .verify_booking_calendar(&booking)
                .await,
            Err(CalendarError::Api { action, status: 500 })
                if action == "verifying the attorney's booking calendar"
        ));
        assert!(matches!(
            calendar.find_calendar("acme").await,
            Err(CalendarError::Api { action, status: 500 }) if action == "listing calendars"
        ));
        assert!(matches!(
            calendar.members("cal").await,
            Err(CalendarError::Api { action, status: 500 }) if action == "listing calendar sharing"
        ));
    }

    #[tokio::test]
    async fn a_written_event_missing_its_fields_or_identity_is_never_the_baseline() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars/bare/events"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": "evt_1", "etag": "written"})),
            )
            .mount(&server)
            .await;
        let calendar = google(&server);
        assert!(matches!(
            calendar.insert_event("bare", &event()).await,
            Err(CalendarError::UnverifiedEvent)
        ));

        let mut inserted = serde_json::json!(event_body(&event()));
        inserted["id"] = "evt_1".into();
        inserted["etag"] = "written".into();
        Mock::given(method("POST"))
            .and(path("/calendars/swapped/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(inserted))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/calendars/swapped/events/evt_1"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "evt_2"})),
            )
            .mount(&server)
            .await;
        assert!(matches!(
            calendar.insert_event("swapped", &event()).await,
            Err(CalendarError::UnverifiedEvent)
        ));

        let mut cancelled = event();
        cancelled.cancelled = true;
        assert_eq!(
            serde_json::json!(event_body(&cancelled))["status"],
            "cancelled"
        );
    }

    #[tokio::test]
    async fn the_fake_finds_patches_and_deletes_mirrored_events() {
        let calendar = FakeCalendar::default();
        let created = calendar
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        let first = calendar.insert_event(&created.id, &event()).await.unwrap();
        let mut second = event();
        second
            .private_properties
            .insert("deadline_id".into(), "d2".into());
        let second_stored = calendar.insert_event(&created.id, &second).await.unwrap();
        assert_eq!(
            calendar
                .mirrored_events(&created.id, "navigator_mirror", "deadline")
                .await
                .unwrap()
                .len(),
            2
        );
        let mut edited = event();
        edited.sequence = 4;
        edited
            .private_properties
            .insert("body_sha".into(), "def456".into());
        let updated = calendar
            .patch_event(&created.id, &first, &edited)
            .await
            .unwrap();
        assert_eq!(
            calendar
                .mirrored_events(&created.id, "body_sha", "def456")
                .await
                .unwrap()[0]
                .id,
            first.id
        );
        calendar.delete_event(&created.id, &updated).await.unwrap();
        calendar.delete_event(&created.id, &updated).await.unwrap();
        assert_eq!(calendar.events(&created.id).len(), 1);
        calendar.remove_event(&created.id, &second_stored.id);
        assert!(calendar.events(&created.id).is_empty());
        assert!(calendar.insert_event("c_unknown", &event()).await.is_err());
    }

    #[tokio::test]
    async fn the_fake_patches_and_refuses_an_unknown_event() {
        let calendar = FakeCalendar::default();
        let created = calendar
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        let inserted = calendar.insert_event(&created.id, &event()).await.unwrap();
        let mut moved = event();
        moved.start = DateTime::parse_from_rfc3339("2026-11-09T17:00:00-08:00").unwrap();
        calendar
            .patch_event(&created.id, &inserted, &moved)
            .await
            .unwrap();
        assert!(calendar
            .patch_event(&created.id, &previous(), &moved)
            .await
            .is_err());
        calendar.put_event(&created.id, &inserted.id, moved);
        assert_eq!(calendar.events(&created.id).len(), 1);
    }

    #[test]
    fn freebusy_requires_a_complete_list_of_valid_intervals() {
        let start = "2026-11-01T15:00:00Z";
        let end = "2026-11-01T16:00:00Z";
        for entry in [
            serde_json::json!({}),
            serde_json::json!({"busy": [{"start": start, "end": "invalid"}]}),
            serde_json::json!({"busy": [{"start": end, "end": start}]}),
            serde_json::json!({"busy": [{"start": start, "end": start}]}),
        ] {
            let body = serde_json::json!({"calendars": {"first": entry, "second": {"busy": []}}});
            let windows =
                super::parse_free_busy(&body.to_string(), &["first".into(), "second".into()])
                    .unwrap();
            assert!(windows[0].gap.is_some(), "{body}");
            assert!(windows[1].gap.is_none());
            assert!(windows[1].busy.is_empty());
        }
    }

    #[test]
    fn freebusy_errors_are_gaps_and_never_an_empty_busy_list() {
        let body = r#"{
            "calendars": {
                "ada@example.com": {"busy": [{"start": "2026-11-01T15:00:00Z", "end": "2026-11-01T16:00:00Z"}]},
                "personal@example.com": {"errors": [{"reason": "notFound"}]},
                "closed@example.com": {"errors": [{"reason": "forbidden"}]}
            }
        }"#;
        let windows = super::parse_free_busy(
            body,
            &[
                "ada@example.com".into(),
                "personal@example.com".into(),
                "closed@example.com".into(),
                "missing@example.com".into(),
            ],
        )
        .unwrap();
        assert!(windows[0].gap.is_none());
        assert_eq!(windows[0].busy.len(), 1);
        assert_eq!(windows[1].gap, Some(super::CalendarGap::Share));
        assert!(windows[1].busy.is_empty());
        assert_eq!(windows[2].gap, Some(super::CalendarGap::Scope));
        assert_eq!(windows[3].gap, Some(super::CalendarGap::Share));
    }

    #[tokio::test]
    async fn a_hidden_calendar_is_a_missing_share() {
        let calendars = super::FakeAttorneyCalendars::default();
        let start = DateTime::parse_from_rfc3339("2026-11-01T15:00:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-01T16:00:00Z").unwrap();
        calendars.record("ada@example.com", start, end, Some("Call"));
        calendars.hide("personal@example.com");
        calendars.deny_scope("blocked@example.com");
        let window_end = DateTime::parse_from_rfc3339("2026-11-01T18:00:00Z").unwrap();
        let windows = calendars
            .free_busy(
                "ada@example.com",
                &["ada@example.com".into(), "personal@example.com".into()],
                start,
                window_end,
            )
            .await
            .unwrap();
        assert!(windows[0].gap.is_none());
        assert_eq!(windows[0].busy.len(), 1);
        assert_eq!(windows[1].gap, Some(super::CalendarGap::Share));
        let denied = calendars
            .free_busy(
                "blocked@example.com",
                &["blocked@example.com".into()],
                start,
                window_end,
            )
            .await
            .unwrap();
        assert_eq!(denied[0].gap, Some(super::CalendarGap::Scope));
        assert!(denied[0].busy.is_empty());
    }

    fn restore_env(keys: &[&str]) -> Vec<(String, Option<String>)> {
        keys.iter()
            .map(|key| {
                let saved = std::env::var(key).ok();
                std::env::set_var(key, " ");
                ((*key).to_string(), saved)
            })
            .collect()
    }

    fn put_env_back(saved: Vec<(String, Option<String>)>) {
        for (key, value) in saved {
            crate::test_http::restore_env(&key, value);
        }
    }

    #[tokio::test]
    async fn calendar_clients_refuse_an_empty_environment() {
        let saved = restore_env(&[
            super::CALENDAR_OWNER_ENV,
            "NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT",
            "NAVIGATOR_DRIVE_NEON_LAW_DELEGATED_USER",
        ]);
        let owner = GoogleCalendar::from_env()
            .await
            .err()
            .expect("missing calendar configuration");
        let attorney = super::GoogleAttorneyCalendars::from_env()
            .err()
            .expect("missing attorney calendar configuration");
        put_env_back(saved);
        for error in [owner, attorney] {
            let message = error.to_string();
            assert!(
                message.contains("NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT"),
                "{message}"
            );
        }
    }

    #[test]
    fn freebusy_rejects_a_bad_document_and_names_each_permission_gap() {
        let error = super::parse_free_busy("{", &["first".into()]).unwrap_err();
        assert!(matches!(
            error,
            CalendarError::Api {
                action: "reading free/busy",
                status: 200
            }
        ));
        let personal = format!("{}@{}", "personal", "example.test");
        let closed = format!("{}@{}", "closed", "example.test");
        let auth = format!("{}@{}", "auth", "example.test");
        let unnamed = format!("{}@{}", "unnamed", "example.test");
        let body = serde_json::json!({
            "calendars": {
                personal.clone(): {"errors": [{"reason": "insufficientPermissions"}]},
                closed.clone(): {"errors": [{"reason": "authError"}, {"reason": "notFound"}]},
                auth.clone(): {"errors": [{}]},
                unnamed.clone(): {"busy": null}
            }
        });
        let windows = super::parse_free_busy(
            &body.to_string(),
            &[
                personal.clone(),
                closed.clone(),
                auth.clone(),
                unnamed.clone(),
            ],
        )
        .unwrap();
        assert_eq!(windows[0].gap, Some(super::CalendarGap::Scope));
        assert_eq!(windows[1].gap, Some(super::CalendarGap::Scope));
        assert_eq!(windows[2].gap, Some(super::CalendarGap::Share));
        assert_eq!(windows[3].gap, Some(super::CalendarGap::InvalidResponse));
        assert!(windows.iter().all(|window| window.busy.is_empty()));
    }

    #[test]
    fn role_names_round_trip_and_an_unknown_role_is_absent() {
        for (role, name) in [
            (CalendarRole::FreeBusyReader, "freeBusyReader"),
            (CalendarRole::Reader, "reader"),
            (CalendarRole::Writer, "writer"),
            (CalendarRole::Owner, "owner"),
        ] {
            assert_eq!(role.api_value(), name);
            assert_eq!(CalendarRole::from_api(name), Some(role));
        }
        assert_eq!(
            CalendarRole::from_api("writerWithoutPrivateAccess"),
            Some(CalendarRole::Writer)
        );
        assert_eq!(CalendarRole::from_api("none"), None);
    }

    #[test]
    fn an_event_without_an_id_or_a_usable_etag_cannot_be_written() {
        assert!(matches!(
            super::stored_event(&serde_json::json!({})),
            Err(CalendarError::MissingEventId)
        ));
        let mut resource = super::fake_event_resource("evt", &event());
        resource["extendedProperties"]["private"][super::BASELINE] =
            super::event_fingerprint(&resource).into();
        for etag in ["", "*", "  "] {
            resource["etag"] = etag.into();
            assert!(super::stored_event(&resource)
                .unwrap()
                .writable_etag
                .is_none());
        }
        resource["etag"] = "one".into();
        resource["hangoutLink"] = "https://meet.example".into();
        assert!(super::stored_event(&resource)
            .unwrap()
            .writable_etag
            .is_none());
        resource["hangoutLink"] = serde_json::Value::Null;
        resource["attendeesOmitted"] = true.into();
        assert!(super::stored_event(&resource)
            .unwrap()
            .writable_etag
            .is_none());
    }

    #[tokio::test]
    async fn a_group_calendar_id_is_required_before_any_booking_read() {
        let server = MockServer::start().await;
        let error = google(&server)
            .verify_booking_calendar("calendar-id")
            .await
            .unwrap_err();
        assert!(matches!(error, CalendarError::UnverifiedCalendarMetadata));
        assert!(server
            .received_requests()
            .await
            .expect("requests")
            .is_empty());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn fake_calendar_mutations_cover_sharing_backups_and_windows() {
        let calendar = FakeCalendar::default();
        assert!(calendar.sharing("missing").is_empty());
        assert!(calendar.timezone("missing").is_none());
        assert!(calendar.calendars().is_empty());
        assert_eq!(calendar.created(), 0);
        let first = calendar
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        let second = calendar
            .create_calendar("matter-42", "America/Denver")
            .await
            .unwrap();
        assert_eq!(calendar.created(), 2);
        assert_eq!(calendar.calendars().len(), 2);
        assert_eq!(
            calendar.timezone(&first.id).as_deref(),
            Some("America/Chicago")
        );
        assert!(matches!(
            calendar.find_calendar("matter-42").await,
            Err(CalendarError::AmbiguousSummary { count: 2 })
        ));
        assert!(matches!(
            calendar.event_backups("missing").await,
            Err(CalendarError::InvalidEventBackup)
        ));
        calendar.set_event_backups(
            &first.id,
            vec![super::CalendarEventBackup {
                href: "/events/1.ics".into(),
                etag: "\"1\"".into(),
                ics: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into(),
            }],
        );
        assert_eq!(calendar.event_backups(&first.id).await.unwrap().len(), 1);

        let lawyer = format!("{}@{}", "lawyer", "example.test");
        let reader = format!("{}@{}", "reader", "example.test");
        calendar
            .set_member_role(&first.id, &lawyer, CalendarRole::Writer)
            .await
            .unwrap();
        assert!(calendar.grant_reader(&first.id, &reader).await.unwrap());
        assert!(!calendar.grant_reader(&first.id, &reader).await.unwrap());
        assert!(calendar
            .ensure_reader_calendar(&first.id, &lawyer)
            .await
            .unwrap());
        assert!(calendar
            .ensure_reader_calendar(&first.id, &reader)
            .await
            .unwrap());
        calendar
            .set_member_role(&first.id, &reader, CalendarRole::FreeBusyReader)
            .await
            .unwrap();
        assert!(!calendar
            .ensure_reader_calendar(&first.id, &reader)
            .await
            .unwrap());
        assert!(calendar
            .ensure_reader_calendar(&first.id, super::FAKE_CALENDAR_OWNER)
            .await
            .unwrap());
        calendar.revoke_reader(&first.id, &reader).await.unwrap();
        calendar
            .revoke_reader(&first.id, super::FAKE_CALENDAR_OWNER)
            .await
            .unwrap();
        assert_eq!(
            calendar.sharing(&first.id).get(&reader),
            Some(&CalendarRole::FreeBusyReader)
        );
        assert_eq!(
            calendar.sharing(&first.id).get(super::FAKE_CALENDAR_OWNER),
            Some(&CalendarRole::Owner)
        );
        assert!(calendar.members(&first.id).await.unwrap().len() >= 2);
        assert!(matches!(
            calendar.grant_reader("missing", &reader).await,
            Err(CalendarError::Api { status: 404, .. })
        ));
        assert!(calendar
            .verify_retirement_acl(&first.id, super::FAKE_CALENDAR_OWNER)
            .await
            .is_err());
        calendar.revoke_reader(&first.id, &lawyer).await.unwrap();
        calendar
            .set_member_role(&first.id, &lawyer, CalendarRole::Reader)
            .await
            .unwrap();
        calendar
            .verify_retirement_acl(&first.id, super::FAKE_CALENDAR_OWNER)
            .await
            .unwrap();

        assert!(matches!(
            calendar
                .reconcile_calendar_timezone("other", &first.id, "UTC")
                .await,
            Err(CalendarError::UnverifiedCalendarMetadata)
        ));
        calendar
            .reconcile_calendar_timezone("matter-42", &first.id, "UTC")
            .await
            .unwrap();
        assert_eq!(calendar.timezone(&first.id).as_deref(), Some("UTC"));
        assert!(calendar.calendar_exists(&first.id).await.unwrap());
        assert_eq!(
            calendar.calendar_etag(&first.id).await.unwrap().as_deref(),
            Some(first.id.as_str())
        );
        assert!(matches!(
            calendar.delete_calendar(&first.id, "stale").await,
            Err(CalendarError::Api { status: 412, .. })
        ));
        calendar
            .delete_calendar(&second.id, &second.id)
            .await
            .unwrap();
        assert!(calendar.find_calendar("matter-42").await.unwrap().is_some());
        calendar.delete(&first.id);
        assert!(calendar.find_calendar("matter-42").await.unwrap().is_none());
        assert_eq!(calendar.owned_calendar_codes().await.unwrap().len(), 0);

        let restored = calendar
            .create_calendar("matter-7", "America/Chicago")
            .await
            .unwrap();
        calendar
            .reconcile_project_events(
                &restored.id,
                None,
                &BTreeMap::new(),
                &BTreeSet::new(),
                &ProjectGuestPolicy::default(),
            )
            .await
            .unwrap();
        let mut held = event();
        held.timing = super::EventTiming::Hearing(60);
        let stored = calendar.insert_event(&restored.id, &held).await.unwrap();
        calendar
            .reconcile_project_events(
                &restored.id,
                Some("matter-7"),
                &BTreeMap::new(),
                &BTreeSet::new(),
                &ProjectGuestPolicy::default(),
            )
            .await
            .unwrap();
        let start = DateTime::parse_from_rfc3339("2026-11-02T16:30:00-08:00").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-02T18:00:00-08:00").unwrap();
        let visible = calendar
            .events_in_window(&restored.id, start, end)
            .await
            .unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].private_property("missing"), None);
        let mut stale = stored.clone();
        stale.writable_etag = Some("stale".into());
        assert!(matches!(
            calendar.patch_event(&restored.id, &stale, &held).await,
            Err(CalendarError::Api { status: 412, .. })
        ));
        let mut cancelled = held.clone();
        cancelled.cancelled = true;
        cancelled.timing = super::EventTiming::AllDay("2026-11-02".parse().unwrap());
        calendar.put_event(&restored.id, &stored.id, cancelled);
        assert!(calendar
            .events_in_window(&restored.id, start, end)
            .await
            .unwrap()
            .is_empty());
        calendar.remove_event(&restored.id, &stored.id);
        calendar.remove_event("missing", &stored.id);
        calendar.put_event("missing", &stored.id, held.clone());
        let mut due = held.clone();
        due.timing = super::EventTiming::Due;
        calendar.insert_event(&restored.id, &due).await.unwrap();
        let mut busy_until = held.clone();
        busy_until.timing = super::EventTiming::BusyUntil(
            DateTime::parse_from_rfc3339("2026-11-02T18:30:00-08:00").unwrap(),
        );
        calendar
            .insert_event(&restored.id, &busy_until)
            .await
            .unwrap();
        assert_eq!(
            calendar
                .events_in_window(&restored.id, start, end)
                .await
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn attorney_fake_reads_events_and_a_zero_length_block() {
        let calendars = super::FakeAttorneyCalendars::default();
        let start = DateTime::parse_from_rfc3339("2026-11-01T15:00:00Z").unwrap();
        let end = start;
        let window_end = DateTime::parse_from_rfc3339("2026-11-01T16:00:00Z").unwrap();
        let calendar_id = format!("{}@{}", "ada", "example.test");
        calendars.record(&calendar_id, start, end, None);
        let windows = calendars
            .free_busy(
                &calendar_id,
                std::slice::from_ref(&calendar_id),
                start,
                window_end,
            )
            .await
            .unwrap();
        assert_eq!(windows[0].busy.len(), 1);
        let read = calendars
            .events(&calendar_id, &calendar_id, start, window_end)
            .await
            .unwrap();
        assert!(matches!(read, super::EventRead::Events(events) if events.len() == 1));
        calendars.hide(&calendar_id);
        assert!(matches!(
            calendars
                .events(&calendar_id, &calendar_id, start, window_end)
                .await
                .unwrap(),
            super::EventRead::Gap(super::CalendarGap::Share)
        ));
        let blocked = format!("{}@{}", "blocked", "example.test");
        calendars.deny_scope(&blocked);
        assert!(matches!(
            calendars
                .events(&blocked, &calendar_id, start, window_end)
                .await
                .unwrap(),
            super::EventRead::Gap(super::CalendarGap::Scope)
        ));
        assert_eq!(super::scope_gaps(&[calendar_id]).len(), 1);
        assert!(super::urlencoding_path("a/b c").contains("a%2F"));
    }

    #[test]
    fn a_locked_membership_patch_cannot_drop_a_marked_guest() {
        let guest = format!("{}@{}", "former", "example.test");
        let event: super::MembershipEvent = serde_json::from_value(serde_json::json!({
            "id": "locked",
            "etag": "one",
            "locked": true,
            "organizer": {"self": true, "email": format!("{}@{}", "owner", "example.test")},
            "extendedProperties": {"private": {"nv_invited_old": guest}},
            "attendees": [{"email": guest}]
        }))
        .expect("membership fixture");
        let error = event
            .membership_patch(Some("sample"), &BTreeMap::new())
            .unwrap_err();
        assert!(matches!(
            error,
            CalendarError::Api {
                action: "verifying Project event guests",
                status: 409
            }
        ));
    }

    /// A booking calendar is used only when it is the attorney's own private secondary calendar marked for this
    /// deployment's bookings.
    #[tokio::test]
    async fn a_booking_calendar_must_be_the_attorneys_marked_private_calendar() {
        let server = MockServer::start().await;
        let group = |name: &str| format!("{name}@{}", "group.calendar.google.com");
        let (id, public, foreign, unmarked) = (
            group("booking"),
            group("public"),
            group("foreign"),
            group("unmarked"),
        );
        let marker = "Navigator Booking Availability (production)";
        for (calendar, description, owner, acl) in [
            (id.as_str(), marker, "OWNER@calendar.test", "user"),
            (public.as_str(), marker, "owner@calendar.test", "default"),
            (foreign.as_str(), marker, "other@calendar.test", "user"),
            (unmarked.as_str(), "Personal", "owner@calendar.test", "user"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{calendar}")))
                .and(query_param("fields", "id,dataOwner,description"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": calendar, "description": description, "dataOwner": owner
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{calendar}/acl")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "items": [{"role": "reader", "scope": {"type": acl, "value": "reader@example.test"}}]
                })))
                .mount(&server)
                .await;
        }
        let google = google(&server);
        google.verify_booking_calendar(&id).await.unwrap();
        assert!(matches!(
            google.verify_booking_calendar(&public).await,
            Err(CalendarError::Api { status: 403, .. })
        ));
        for refused in [foreign.as_str(), unmarked.as_str(), "owner@calendar.test"] {
            let error = google.verify_booking_calendar(refused).await.unwrap_err();
            let unverified = CalendarError::UnverifiedCalendarMetadata;
            assert_eq!(error.to_string(), unverified.to_string(), "{refused}");
        }
    }

    /// A read invitation offers guest choice only on the caller's own live event, matches a confirmed event only
    /// for an attendee who has not declined, and carries its comparison data.
    #[test]
    fn an_invitation_read_decides_guest_choice_and_confirmation_from_the_event() {
        let now = DateTime::parse_from_rfc3339("2026-11-02T12:00:00Z").unwrap();
        let read = |value: serde_json::Value| -> super::ProjectCalendarEvent {
            serde_json::from_value(value).unwrap()
        };
        let own = read(serde_json::json!({
            "id": "evt", "iCalUID": "uid@example.test", "summary": "Consultation",
            "start": {"dateTime": "2026-11-03T17:00:00Z"}, "end": {"dateTime": "2026-11-03T18:00:00Z"},
            "organizer": {"self": true}, "status": "confirmed", "created": "2026-11-01T00:00:00Z",
            "sequence": 2, "reminders": {"useDefault": false, "overrides": [{"minutes": 30}]},
            "attendees": [
                {"email": "Client@Example.com", "responseStatus": "accepted"},
                {"email": "declined@example.com", "responseStatus": "declined"}
            ]
        }));
        assert!(own.can_choose_guests(&now));
        let since = DateTime::parse_from_rfc3339("2026-10-31T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(own.is_own_confirmed_event_for("client@example.com", since));
        assert!(!own.is_own_confirmed_event_for("declined@example.com", since));
        assert!(
            !own.is_own_confirmed_event_for("client@example.com", now.with_timezone(&chrono::Utc))
        );
        let evidence = own.invitation_evidence();
        assert_eq!(evidence["uid"], "uid@example.test");
        assert_eq!(evidence["sequence"], 2);
        assert_eq!(evidence["reminders"]["overrides"][0]["minutes"], 30);

        let all_day = read(serde_json::json!({
            "id": "day", "start": {"date": "2026-11-03"}, "end": {"date": "2026-11-04"},
            "organizer": {"self": true}
        }));
        assert!(all_day.can_choose_guests(&now));
        for refused in [
            serde_json::json!({"id": "locked", "locked": true, "organizer": {"self": true},
                "start": {"date": "2026-11-03"}, "end": {"date": "2026-11-04"}}),
            serde_json::json!({"id": "invited", "organizer": {"self": false},
                "start": {"date": "2026-11-03"}, "end": {"date": "2026-11-04"}}),
            serde_json::json!({"id": "cancelled", "status": "cancelled", "organizer": {"self": true},
                "start": {"date": "2026-11-03"}, "end": {"date": "2026-11-04"}}),
            serde_json::json!({"id": "past", "organizer": {"self": true},
                "start": {"dateTime": "2026-11-01T17:00:00Z"}, "end": {"dateTime": "2026-11-01T18:00:00Z"}}),
        ] {
            assert!(!read(refused).can_choose_guests(&now));
        }
    }

    #[test]
    fn closing_project_guests_drops_every_invited_copy() {
        let mut mirror = event();
        mirror.set_project_guests([("a", "a@example.com"), ("b", "b@example.com")]);
        mirror.close_project_guests();
        assert_eq!(
            mirror
                .private_properties
                .get(super::PROJECT_GUESTS)
                .map(String::as_str),
            Some("closed")
        );
        assert!(!mirror
            .private_properties
            .keys()
            .any(|key| key.starts_with(super::INVITED_GUEST_PREFIX)));
        assert!(mirror.private_properties.contains_key("deadline_id"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn push_channels_open_with_a_ttl_and_stop_idempotently() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_matter/events/watch"))
            .and(body_partial_json(serde_json::json!({
                "id": "channel-1",
                "type": "web_hook",
                "address": "https://push.example.test/hook",
                "token": "synthetic-token",
                "params": {"ttl": "604800"},
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"resourceId": "resource-1", "expiration": "1798761600000"}),
            ))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_noexpiry/events/watch"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"resourceId": "resource-2"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_refused/events/watch"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/calendars/c_garbled/events/watch"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let google = google(&server);
        let watched = google
            .watch_events(
                "c_matter",
                "channel-1",
                "https://push.example.test/hook",
                "synthetic-token",
            )
            .await
            .unwrap();
        assert_eq!(watched.resource_id, "resource-1");
        assert_eq!(watched.expires_at.timestamp_millis(), 1_798_761_600_000);

        let before = chrono::Utc::now();
        let defaulted = google
            .watch_events(
                "c_noexpiry",
                "channel-2",
                "https://push.example.test/hook",
                "t",
            )
            .await
            .unwrap();
        assert_eq!(defaulted.resource_id, "resource-2");
        assert!(defaulted.expires_at >= before + chrono::Duration::days(7));

        assert!(matches!(
            google
                .watch_events(
                    "c_refused",
                    "channel-3",
                    "https://push.example.test/hook",
                    "t"
                )
                .await,
            Err(CalendarError::Api {
                action: "opening a calendar push channel",
                status: 403
            })
        ));
        assert!(matches!(
            google
                .watch_events(
                    "c_garbled",
                    "channel-4",
                    "https://push.example.test/hook",
                    "t"
                )
                .await,
            Err(CalendarError::Response { .. })
        ));

        for (resource, status) in [("live", 204), ("gone", 404), ("expired", 410)] {
            Mock::given(method("POST"))
                .and(path("/channels/stop"))
                .and(body_json(
                    serde_json::json!({"id": "channel-1", "resourceId": resource}),
                ))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
            google.stop_channel("channel-1", resource).await.unwrap();
        }
        Mock::given(method("POST"))
            .and(path("/channels/stop"))
            .and(body_json(
                serde_json::json!({"id": "channel-1", "resourceId": "refused"}),
            ))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        assert!(matches!(
            google.stop_channel("channel-1", "refused").await,
            Err(CalendarError::Api {
                action: "stopping a calendar push channel",
                status: 500
            })
        ));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn google_retirement_reads_the_version_deletes_by_it_and_requires_a_single_writer() {
        let server = MockServer::start().await;
        for (id, status, body) in [
            (
                "c_closed",
                200,
                serde_json::json!({"id": "c_closed", "etag": "\"v7\""}),
            ),
            (
                "c_other",
                200,
                serde_json::json!({"id": "c_elsewhere", "etag": "v1"}),
            ),
            (
                "c_unversioned",
                200,
                serde_json::json!({"id": "c_unversioned", "etag": ""}),
            ),
            ("c_gone", 410, serde_json::json!({})),
            ("c_refused", 500, serde_json::json!({})),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/calendars/{id}")))
                .and(query_param("fields", "id,etag"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
        }
        let google = google(&server);
        assert_eq!(
            google.calendar_etag("c_closed").await.unwrap().as_deref(),
            Some("\"v7\"")
        );
        assert_eq!(google.calendar_etag("c_gone").await.unwrap(), None);
        for id in ["c_other", "c_unversioned"] {
            assert!(matches!(
                google.calendar_etag(id).await,
                Err(CalendarError::InvalidEventBackup)
            ));
        }
        assert!(matches!(
            google.calendar_etag("c_refused").await,
            Err(CalendarError::Api { status: 500, .. })
        ));

        Mock::given(method("DELETE"))
            .and(path("/calendars/c_closed"))
            .and(wiremock::matchers::header("if-match", "\"v7\""))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/calendars/c_closed"))
            .respond_with(ResponseTemplate::new(412))
            .mount(&server)
            .await;
        google.delete_calendar("c_closed", "\"v7\"").await.unwrap();
        assert!(matches!(
            google.delete_calendar("c_closed", "stale").await,
            Err(CalendarError::Api {
                action: "deleting the archived secondary calendar",
                status: 412
            })
        ));

        let owner = serde_json::json!({"role": "owner", "scope": {"type": "user", "value": "Owner@Calendar.test"}});
        let reader = serde_json::json!({"role": "reader", "scope": {"type": "user", "value": "reader@example.test"}});
        let writer = serde_json::json!({"role": "writer", "scope": {"type": "user", "value": "lawyer@example.test"}});
        let hidden = serde_json::json!({"role": "none", "scope": {"type": "default"}});
        for (id, pages) in [
            (
                "c_single",
                vec![vec![owner.clone(), hidden.clone()], vec![reader.clone()]],
            ),
            ("c_shared", vec![vec![owner.clone(), writer]]),
            ("c_orphaned", vec![vec![reader.clone()]]),
        ] {
            let last = pages.len() - 1;
            for (index, items) in pages.into_iter().enumerate() {
                let mut page = serde_json::json!({"items": items});
                if index < last {
                    page["nextPageToken"] = format!("page-{}", index + 1).into();
                }
                let mut mock = Mock::given(method("GET")).and(path(format!("/calendars/{id}/acl")));
                if index > 0 {
                    mock = mock.and(query_param("pageToken", format!("page-{index}")));
                }
                mock.respond_with(ResponseTemplate::new(200).set_body_json(page))
                    .with_priority(if index > 0 { 1 } else { 5 })
                    .mount(&server)
                    .await;
            }
        }
        google
            .verify_retirement_acl("c_single", "owner@calendar.test")
            .await
            .unwrap();
        assert!(matches!(
            google
                .verify_retirement_acl("c_shared", "owner@calendar.test")
                .await,
            Err(CalendarError::Api {
                action: "verifying the closed calendar has a single writer",
                status: 409
            })
        ));
        assert!(matches!(
            google
                .verify_retirement_acl("c_orphaned", "owner@calendar.test")
                .await,
            Err(CalendarError::Api {
                action: "verifying the closed calendar owner",
                status: 403
            })
        ));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn google_reader_revocation_deletes_the_matching_rule_and_confirms_it_is_gone() {
        let server = MockServer::start().await;
        let reader = |id: Option<&str>| {
            let mut rule = serde_json::json!({
                "etag": "\"r1\"",
                "role": "reader",
                "scope": {"type": "user", "value": "Reader@Example.test"}
            });
            if let Some(id) = id {
                rule["id"] = id.into();
            }
            rule
        };
        let owner = serde_json::json!({"id": "user:owner", "role": "owner", "scope": {"type": "user", "value": "owner@calendar.test"}});
        // Revoked: the rule is listed once, deleted, then absent.
        Mock::given(method("GET"))
            .and(path("/calendars/c_revoked/acl"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"items": [owner.clone(), reader(Some("user:reader"))]}),
            ))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/calendars/c_revoked/acl"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"items": [owner.clone()]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/calendars/c_revoked/acl/user:reader"))
            .and(wiremock::matchers::header("if-match", "\"r1\""))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        // Stuck: the delete answers 404 but the reader is still listed.
        Mock::given(method("GET"))
            .and(path("/calendars/c_stuck/acl"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"items": [reader(Some("user:reader"))]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/calendars/c_stuck/acl/user:reader"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        // Unidentified: a reader rule with no id cannot be deleted.
        Mock::given(method("GET"))
            .and(path("/calendars/c_unidentified/acl"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"items": [reader(None)]})),
            )
            .mount(&server)
            .await;
        // Refused: the delete itself fails.
        Mock::given(method("GET"))
            .and(path("/calendars/c_refused/acl"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"items": [reader(Some("user:reader"))]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/calendars/c_refused/acl/user:reader"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        let google = google(&server);
        google
            .revoke_reader("c_revoked", "reader@example.test")
            .await
            .unwrap();
        google
            .revoke_reader("c_revoked", "absent@example.test")
            .await
            .unwrap();
        let conflict = |result: Result<(), CalendarError>| {
            matches!(
                result,
                Err(CalendarError::Api {
                    action: "revoking a calendar reader",
                    status: 409
                })
            )
        };
        assert!(conflict(
            google.revoke_reader("c_stuck", "reader@example.test").await
        ));
        assert!(conflict(
            google
                .revoke_reader("c_unidentified", "reader@example.test")
                .await
        ));
        assert!(matches!(
            google
                .revoke_reader("c_refused", "reader@example.test")
                .await,
            Err(CalendarError::Api {
                action: "revoking a calendar reader",
                status: 403
            })
        ));
    }

    /// An event typed by hand on the deadline's day is adopted by its slot: on the matter's calendar whatever its
    /// title, on the personal calendar only under the deadline's own title. A removed event still reads, cancelled.
    #[tokio::test]
    async fn the_fake_adopts_an_unstamped_all_day_event_by_slot_and_reads_a_removed_one() {
        let calendar = FakeCalendar::default();
        let created = calendar
            .create_calendar("matter-42", "America/Chicago")
            .await
            .unwrap();
        let mut plain = event();
        plain.timing = super::EventTiming::AllDay("2028-12-31".parse().unwrap());
        plain.description = None;
        plain.private_properties.clear();
        calendar.put_event(&created.id, "typed-by-hand", plain.clone());
        let adopted = calendar
            .deadline_slot_match(&created.id, &plain)
            .await
            .unwrap()
            .expect("the same day matches");
        assert_eq!(adopted.id, "typed-by-hand");
        assert_eq!(adopted.sync_state(), super::SyncState::Untouched);
        assert_eq!(adopted.google_color(), Some("11"));
        assert_eq!(adopted.google_description(), None);
        assert_eq!(adopted.google_location(), None);
        assert!(!adopted.is_cancelled());
        let mut later = plain.clone();
        later.timing = super::EventTiming::AllDay("2029-01-02".parse().unwrap());
        let other_day = calendar.deadline_slot_match(&created.id, &later).await;
        assert!(other_day.unwrap().is_none());

        let mut titled = plain.clone();
        titled.summary = "Court order deadline".into();
        calendar.put_event("primary", "personal", titled);
        let personal = calendar.deadline_slot_match("primary", &plain).await;
        assert_eq!(
            personal.unwrap().map(|event| event.id),
            Some("personal".into())
        );
        let mut renamed = plain.clone();
        renamed.summary = "acme: Another title".into();
        let unrelated = calendar.deadline_slot_match("primary", &renamed).await;
        assert!(unrelated.unwrap().is_none());

        calendar.remove_event(&created.id, "typed-by-hand");
        let removed = calendar.event(&created.id, "typed-by-hand").await.unwrap();
        assert!(removed.expect("a removed event still reads").is_cancelled());
        assert!(calendar
            .event(&created.id, "absent")
            .await
            .unwrap()
            .is_none());

        let problem = calendar.recorded_calendar_problem("matter-42", &created.id);
        assert_eq!(problem.await.unwrap(), None);
        let problem = calendar.recorded_calendar_problem("matter-42", "c_other");
        assert!(problem
            .await
            .unwrap()
            .is_some_and(|why| why.contains("could not verify")));

        let address = "https://hooks.example.test/calendar";
        calendar
            .watch_events(&created.id, "channel-1", address, "opaque")
            .await
            .unwrap();
        let channels = calendar.channels();
        assert_eq!(channels["channel-1"].calendar_id, created.id);
        assert_eq!(channels["channel-1"].address, address);
    }

    /// An event open to Project guests is Navigator's to write only while its attendees are exactly the guests
    /// Navigator invited; the organizer counts only when invited too.
    #[test]
    fn an_open_guest_event_is_writable_only_while_its_attendees_are_the_invited_guests() {
        let resource = |attendees: serde_json::Value| {
            let marker = format!("{}client", super::INVITED_GUEST_PREFIX);
            let mut private = serde_json::Map::new();
            private.insert(super::PROJECT_GUESTS.into(), "open".into());
            private.insert(marker, "client@example.test".into());
            serde_json::json!({"extendedProperties": {"private": private}, "attendees": attendees})
        };
        let invited = serde_json::json!([
            {"email": "client@example.test"},
            {"email": "owner@example.test", "organizer": true},
        ]);
        assert!(!super::contains_meeting_material(&resource(invited)));
        let organizer_invited =
            serde_json::json!([{"email": "client@example.test", "organizer": true}]);
        assert!(!super::contains_meeting_material(&resource(
            organizer_invited
        )));
        let stranger = serde_json::json!([{"email": "stranger@example.test"}]);
        assert!(super::contains_meeting_material(&resource(stranger)));
    }

    /// The Firm's calendar acts as the configured owner, or as the owner a caller names, under the deployment's
    /// naming rules.
    #[tokio::test]
    async fn a_configured_calendar_acts_as_its_owner_under_the_deployments_naming_rules() {
        let _identity = crate::delegation::tests::runtime_identity().await;
        let [owner_key, account_key] = super::CALENDAR_CONFIGURATION_KEYS;
        let saved = restore_env(&[owner_key, account_key, "NAVIGATOR_SIMULATED_MATTERS"]);
        let account = "example-calendar@example-project.iam.gserviceaccount.com";
        std::env::set_var(owner_key, "owner@example.test");
        std::env::set_var(account_key, account);
        let configured = GoogleCalendar::from_env().await;
        std::env::set_var("NAVIGATOR_SIMULATED_MATTERS", "true");
        let named = GoogleCalendar::for_owner("lawyer@example.test").await;
        put_env_back(saved);
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        let configured = configured.unwrap();
        assert_eq!(configured.delegated_user, "owner@example.test");
        assert_eq!(configured.namespace, Some("production"));
        let named = named.unwrap();
        assert_eq!(named.delegated_user, "lawyer@example.test");
        assert_eq!(named.namespace, Some("staging"));
    }

    #[tokio::test]
    async fn only_a_complete_configuration_selects_a_calendar_namespace() {
        use crate::test_http::lookup;
        let _identity = crate::delegation::tests::runtime_identity().await;
        let [owner_key, account_key] = super::CALENDAR_CONFIGURATION_KEYS;
        let owner = (owner_key, "owner@example.test");
        let account = "example-calendar@example-project.iam.gserviceaccount.com";
        let account = (account_key, account);
        let simulated = ("NAVIGATOR_SIMULATED_MATTERS", "true");
        let partial = GoogleCalendar::from_lookup(lookup(&[owner])).await;
        let production = GoogleCalendar::from_lookup(lookup(&[owner, account])).await;
        let staging = GoogleCalendar::from_lookup(lookup(&[owner, account, simulated])).await;
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        let missing = partial.err().unwrap().to_string();
        assert!(missing.contains(account_key) && !missing.contains(owner_key));
        assert_eq!(production.unwrap().namespace, Some("production"));
        assert_eq!(staging.unwrap().namespace, Some("staging"));
    }

    /// An event the calendar does not hold cannot be edited, and an answer that is not an event has its own
    /// fingerprint.
    #[test]
    fn only_a_held_event_is_edited_and_an_absent_one_is_not_mistaken_for_empty() {
        let calendar = FakeCalendar::default();
        let start = super::EventStart::Date(chrono::NaiveDate::from_ymd_opt(2026, 11, 3).unwrap());
        calendar.edit_event("cal", "missing", start, Some("Moved"));
        assert!(calendar.state.lock().unwrap().touched.is_empty());
        calendar.put_event("primary", "held", event());
        calendar.edit_event("primary", "held", start, Some("Moved"));
        let held = || calendar.state.lock().unwrap().events["primary"]["held"].clone();
        assert_eq!(held().summary, "Moved");
        assert!(matches!(held().timing, super::EventTiming::AllDay(_)));
        let at = event().start;
        calendar.edit_event("primary", "held", super::EventStart::Time(at), None);
        assert_eq!((held().summary.as_str(), held().start), ("Moved", at));
        assert!(matches!(held().timing, super::EventTiming::Due));
        let absent = super::event_fingerprint(&serde_json::Value::Null);
        assert_ne!(absent, super::event_fingerprint(&serde_json::json!({})));
    }

    /// Attorney calendars whose delegated identity and API both live on `server`.
    async fn attorney_calendars(server: &MockServer) -> super::GoogleAttorneyCalendars {
        Mock::given(method("POST"))
            .and(wiremock::matchers::path_regex(":signJwt$"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"signedJwt": "synthetic-assertion"})),
            )
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "synthetic-delegated", "expires_in": 3600
            })))
            .mount(server)
            .await;
        super::GoogleAttorneyCalendars {
            service_account: "example-calendar@example-project.iam.gserviceaccount.com".into(),
            base_url: server.uri(),
            identity: crate::delegation::Endpoints {
                iam_credentials: server.uri(),
                oauth_token: format!("{}/token", server.uri()),
            },
        }
    }

    #[tokio::test]
    async fn a_delegated_attorney_read_asks_for_the_named_calendars_only() {
        let _identity = crate::delegation::tests::runtime_identity().await;
        let start = DateTime::parse_from_rfc3339("2026-11-01T15:00:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-01T16:00:00Z").unwrap();
        let member = "lawyer@example.test";
        let server = MockServer::start().await;
        let calendars = attorney_calendars(&server).await;
        Mock::given(method("POST"))
            .and(path("/freeBusy"))
            .and(header("authorization", "Bearer synthetic-delegated"))
            .and(body_partial_json(
                serde_json::json!({"items": [{"id": "cal"}]}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "calendars": {"cal": {"busy": [
                    {"start": "2026-11-01T15:10:00Z", "end": "2026-11-01T15:20:00Z"}
                ]}}
            })))
            .mount(&server)
            .await;
        let event = |id: &str| {
            serde_json::json!({
                "id": id, "summary": "Hearing",
                "start": {"dateTime": "2026-11-01T15:00:00Z"},
                "end": {"dateTime": "2026-11-01T15:30:00Z"},
                "reminders": {"useDefault": true}
            })
        };
        Mock::given(method("GET"))
            .and(path("/calendars/cal/events"))
            .and(query_param("pageToken", "second"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"items": [event("two")]})),
            )
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/calendars/cal/events"))
            .and(header("authorization", "Bearer synthetic-delegated"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "items": [event("one")], "nextPageToken": "second",
                "defaultReminders": [{"method": "popup", "minutes": 10}]
            })))
            .mount(&server)
            .await;
        let windows = calendars
            .free_busy(member, &["cal".into()], start, end)
            .await
            .unwrap();
        assert_eq!((windows[0].busy.len(), windows[0].gap), (1, None));
        let read = calendars.events(member, "cal", start, end).await.unwrap();
        assert!(
            matches!(&read, super::EventRead::Events(events)
                if events.len() == 2 && events[0].invitation_evidence()["reminders"]
                    == serde_json::json!({"useDefault": true, "defaultResolved": true, "overrides": [{"minutes": 10}]})),
            "{read:?}"
        );
    }

    #[tokio::test]
    async fn attorney_uid_lookup_refuses_partial_pages_and_mismatched_provider_rows() {
        use wiremock::matchers::query_param;
        let _identity = crate::delegation::tests::runtime_identity().await;
        let uid = "cancel@example.test";
        assert!(matches!(
            super::FakeAttorneyCalendars::default()
                .events_by_uid("lawyer@example.test", "primary", uid)
                .await
                .unwrap(),
            super::EventRead::Gap(super::CalendarGap::InvalidResponse)
        ));
        for (returned, partial) in [(uid, false), (uid, true), ("another@example.test", false)] {
            let server = MockServer::start().await;
            let reader = attorney_calendars(&server).await;
            let mut page = serde_json::json!({"items":[{
                "id":"synthetic", "iCalUID":returned, "status":"cancelled",
                "start":{"dateTime":"2031-02-03T10:00:00Z"},
                "end":{"dateTime":"2031-02-03T11:00:00Z"}
            }]});
            if partial {
                page["nextPageToken"] = "next".into();
            }
            Mock::given(method("GET"))
                .and(path("/calendars/primary/events"))
                .and(query_param("iCalUID", uid))
                .and(query_param("showDeleted", "true"))
                .and(query_param("maxResults", "32"))
                .respond_with(ResponseTemplate::new(200).set_body_json(page))
                .expect(1)
                .mount(&server)
                .await;
            let result = reader
                .events_by_uid("lawyer@example.test", "primary", uid)
                .await
                .unwrap();
            if partial || returned != uid {
                assert!(matches!(
                    result,
                    super::EventRead::Gap(super::CalendarGap::InvalidResponse)
                ));
            } else {
                assert!(matches!(result, super::EventRead::Events(rows)
                    if rows.len() == 1 && rows[0].invitation_evidence()["status"] == "cancelled"));
            }
        }
    }

    /// What Google refuses is a gap in the picture. What it fails to answer is an error.
    #[tokio::test]
    async fn a_refused_attorney_read_is_a_gap_and_a_failed_one_an_error() {
        let _identity = crate::delegation::tests::runtime_identity().await;
        let start = DateTime::parse_from_rfc3339("2026-11-01T15:00:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-01T16:00:00Z").unwrap();
        let member = "lawyer@example.test";
        for (status, gap) in [
            (403, Some(super::CalendarGap::Scope)),
            (404, Some(super::CalendarGap::Share)),
            (500, None),
        ] {
            let server = MockServer::start().await;
            let calendars = attorney_calendars(&server).await;
            for route in ["/freeBusy", "/calendars/cal/events"] {
                Mock::given(path(route))
                    .respond_with(ResponseTemplate::new(status))
                    .mount(&server)
                    .await;
            }
            let events = calendars.events(member, "cal", start, end).await;
            let busy = calendars
                .free_busy(member, &["cal".into()], start, end)
                .await;
            let seen = events.ok().map(|read| format!("{read:?}"));
            let expected = gap.map(|gap| format!("{:?}", super::EventRead::Gap(gap)));
            assert_eq!(seen, expected, "{status}");
            assert_eq!(busy.is_ok(), status == 403, "{status}");
        }
    }

    #[tokio::test]
    async fn unreachable_and_broken_calendar_lists_never_read_as_listed() {
        let dead = GoogleCalendar::from_parts(
            Arc::new(StaticToken),
            crate::test_http::DEAD_ORIGIN,
            "owner@calendar.test",
        );
        assert!(matches!(
            dead.ensure_listed("cal").await,
            Err(CalendarError::Request { action, .. })
                if action == "checking the participant's calendar list"
        ));
        assert!(matches!(
            dead.acl_rules("cal").await,
            Err(CalendarError::Request { action, .. }) if action == "listing calendar sharing"
        ));
        assert!(matches!(
            dead.list_events::<serde_json::Value>("cal", "listing events", &[])
                .await,
            Err(CalendarError::Request { action, .. }) if action == "listing events"
        ));

        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_string("not a calendar document"))
            .mount(&server)
            .await;
        let broken = google(&server);
        assert!(matches!(
            broken.ensure_listed("cal").await,
            Err(CalendarError::Response { action, .. })
                if action == "checking the participant's calendar list"
        ));
        assert!(matches!(
            broken.owned_entries(true).await,
            Err(CalendarError::Response { action, .. }) if action == "listing calendars"
        ));
        assert!(matches!(
            broken.verify_private_acl("cal").await,
            Err(CalendarError::Response { action, .. }) if action == "listing calendar sharing"
        ));
        assert!(matches!(
            broken
                .list_events::<serde_json::Value>("cal", "listing events", &[])
                .await,
            Err(CalendarError::Response { action, .. }) if action == "listing events"
        ));
        assert!(matches!(
            broken
                .verify_booking_calendar(&["c_42", "group.calendar.google.com"].join("@"))
                .await,
            Err(CalendarError::Response { action, .. })
                if action == "verifying the attorney's booking calendar"
        ));
        let written = serde_json::json!({
            "id": "evt", "etag": "one", "summary": "Busy",
            "start": {"date": "2026-12-10"}, "end": {"date": "2026-12-11"}
        });
        assert!(matches!(
            broken.baseline_event("cal", written).await,
            Err(CalendarError::Response { action, .. })
                if action == "recording the event mirror baseline"
        ));
    }

    #[test]
    fn a_cancelled_event_gains_no_guest_and_a_deadline_mirror_only_once_it_is_open() {
        let member = uuid::Uuid::from_u128(7);
        let members = BTreeMap::from([(member, "clerk@example.test")]);
        let patch = |status: &str, private: serde_json::Value| {
            let event: super::MembershipEvent = serde_json::from_value(serde_json::json!({
                "id": "evt", "etag": "one", "status": status, "organizer": {"self": true},
                "extendedProperties": {"private": private}
            }))
            .unwrap();
            event.membership_patch(None, &members).unwrap()
        };
        assert_eq!(patch("cancelled", serde_json::json!({})), None);
        let mirror = serde_json::json!({"navigator_mirror": "deadline"});
        assert_eq!(patch("confirmed", mirror), None);
        let open = serde_json::json!({
            "navigator_mirror": "deadline", (super::PROJECT_GUESTS): "open"
        });
        assert_eq!(
            patch("confirmed", open).unwrap()["attendees"],
            serde_json::json!([{"email": "clerk@example.test"}])
        );
    }

    #[test]
    fn a_copied_guest_policy_carries_the_invitations_and_nothing_else() {
        let guest = format!("{}one", super::INVITED_GUEST_PREFIX);
        let mut source = previous();
        source.private_properties = BTreeMap::from([
            (super::PROJECT_GUESTS.to_string(), "open".to_string()),
            (guest.clone(), "clerk@example.test".to_string()),
            ("deadline_id".to_string(), "another".to_string()),
        ]);
        let mut target = event();
        source.copy_guest_policy(&mut target);
        assert_eq!(target.private_properties[&guest], "clerk@example.test");
        assert_eq!(target.private_properties[super::PROJECT_GUESTS], "open");
        assert_eq!(
            target.private_properties["deadline_id"],
            event().private_properties["deadline_id"]
        );
    }

    #[test]
    fn an_altered_hold_or_an_event_with_material_is_never_writable() {
        let hold = serde_json::json!({
            "id": "hold", "etag": "one", "summary": "Busy", "status": "confirmed",
            "visibility": "private", "transparency": "opaque",
            "start": {"dateTime": "2026-11-26T07:30:00-05:00"},
            "end": {"dateTime": "2026-11-26T07:45:00-05:00"},
            "reminders": {"useDefault": false, "overrides": []},
            "attachments": [],
            "extendedProperties": {"private": {
                (super::BOOKING_MARKER): super::BOOKING_VERSION,
                (super::BOOKING_INTERVAL): "2026-11-26T12:30:00+00:00/2026-11-26T12:45:00+00:00"
            }}
        });
        assert!(super::stored_event(&hold).unwrap().can_write());
        for (field, value) in [
            ("/transparency", serde_json::json!("transparent")),
            (
                "/reminders/overrides",
                serde_json::json!([{"method": "popup", "minutes": 5}]),
            ),
            ("/end", serde_json::json!({"date": "2026-11-27"})),
            (
                "/attachments",
                serde_json::json!([{"fileUrl": "https://example.test/recording"}]),
            ),
        ] {
            let mut altered = hold.clone();
            *altered.pointer_mut(field).unwrap() = value;
            assert!(!super::stored_event(&altered).unwrap().can_write());
        }
    }

    #[test]
    fn a_deadline_adopts_only_an_ordinary_event_in_its_slot() {
        let mut hearing = event();
        hearing.timing = super::EventTiming::Hearing(60);
        let row = |kind: &str| {
            serde_json::json!({
                "id": "found", "etag": "one", "summary": "Hearing", "eventType": kind,
                "organizer": {"self": true},
                "start": {"dateTime": "2026-11-03T01:00:00Z"},
                "end": {"dateTime": "2026-11-03T02:00:00Z"}
            })
        };
        let found = super::deadline_slot_match(vec![row("default")], &hearing, false).unwrap();
        assert_eq!(found.unwrap().id, "found");
        assert!(matches!(
            super::deadline_slot_match(vec![row("focusTime")], &hearing, false),
            Err(CalendarError::UnverifiedEvent)
        ));
    }

    /// No delegated token means every attorney read reports a missing scope. It never reports an open calendar, and
    /// no request reaches Calendar.
    #[tokio::test]
    async fn attorney_reads_without_a_delegated_token_report_a_scope_gap() {
        let refused = crate::test_http::refuse_https();
        let _identity = crate::delegation::tests::runtime_identity().await;
        let account = "example-calendar@example-project.iam.gserviceaccount.com";
        std::env::set_var(super::CALENDAR_CONFIGURATION_KEYS[1], account);
        std::env::set_var(super::CALENDAR_CONFIGURATION_KEYS[0], "owner@example.test");
        let calendars = super::GoogleAttorneyCalendars::from_env().unwrap();
        let start = DateTime::parse_from_rfc3339("2026-11-01T15:00:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-11-01T16:00:00Z").unwrap();
        let member = "lawyer@example.test";
        assert!(calendars
            .free_busy(member, &[], start, end)
            .await
            .unwrap()
            .is_empty());
        let windows = calendars
            .free_busy(member, &["cal".into()], start, end)
            .await
            .unwrap();
        assert_eq!(windows[0].gap, Some(super::CalendarGap::Scope));
        assert!(matches!(
            calendars.events(member, "cal", start, end).await.unwrap(),
            super::EventRead::Gap(super::CalendarGap::Scope)
        ));

        let server = MockServer::start().await;
        let google = google(&server);
        assert!(matches!(
            google.verify_workspace_member(member).await,
            Err(CalendarError::Authentication)
        ));
        assert!(matches!(
            google.ensure_reader_calendar("cal", member).await,
            Err(CalendarError::Authentication)
        ));
        assert!(google.event_backups("cal").await.is_err());
        let hosts = refused.lock().unwrap().clone();
        assert_eq!(hosts.last().unwrap(), "apidata.googleusercontent.com:443");
        assert!(hosts[..hosts.len() - 1]
            .iter()
            .all(|host| host == "iamcredentials.googleapis.com:443"));
    }
}
