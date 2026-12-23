//! The Deadline mirror onto a Project's shared Google Calendar.
//!
//! Each open or completed Deadline renders as one event with its schedule,
//! matter-page link, and configured reminders. Cancelling a Deadline removes
//! the managed event. The ICS feed retains its cancellation.
//!
//! Reconciliation compares the recorded Deadline and current Project roster
//! with the last verified event. Direct calendar edits require review before
//! a write. A closed Project is skipped, and a missing recorded calendar is
//! reported for review.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use chrono::DateTime;
use chrono_tz::Tz;
use cloud::calendar::{CalendarError, CalendarEvent, CalendarService, StoredEvent, SyncState};
use model::project_deadlines::{
    appearance_line, is_appearance, readable_instant, readable_time, submit_by_line, Clocks,
    EventDetails, SchedulingPolicy,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::calendar_links::{self, LinkedItem};
use crate::deadline_clocks::DeadlineClocks;
use crate::project_calendar::{self, CalendarOutcome, ProjectCalendarError};
use crate::project_deadlines::{self, Deadline};
use crate::projects::{self, Project};

/// The private extended property naming the mirror, so one filtered read
/// finds every mirrored event and nothing else on the calendar.
pub const MARKER_KEY: &str = "navigator_mirror";
pub const MARKER_VALUE: &str = "deadline";
/// The private extended property carrying the Deadline's record id.
pub const DEADLINE_ID_KEY: &str = "deadline_id";
/// The private extended property carrying the content sha the event was
/// last written from.
pub const BODY_SHA_KEY: &str = "body_sha";

/// Whether a reconcile pass could act at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirrorOutcome {
    /// The matter is open and the pass ran to its plan, applied or not.
    #[default]
    Mirrored,
    /// The matter is not open: nothing was written and nothing is planned.
    SkippedClosed,
    /// The recorded id cannot be verified as this Project's calendar. A person
    /// decides whether to clear it; the mirror refuses to invent a second
    /// calendar where one was recorded.
    RecordedResourceMissing,
}

impl MirrorOutcome {
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Mirrored => "mirrored",
            Self::SkippedClosed => "skipped_closed",
            Self::RecordedResourceMissing => "recorded_resource_missing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorVerification {
    Verified,
    Unverified,
    Edited,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorEventReview {
    pub event_id: String,
    pub deadline_id: Option<Uuid>,
    pub deadline_status: Option<String>,
    pub verification: MirrorVerification,
    pub managed_guest_copies: usize,
}

/// What one reconcile pass did for a Project's mirror, as a closed report a
/// workflow journals and a door returns. It names deadline ids and event
/// ids, never client matter content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorReport {
    pub outcome: MirrorOutcome,
    /// Provider verification detail for a recorded calendar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_problem: Option<String>,
    /// The pass reported a plan instead of writing it.
    pub dry_run: bool,
    /// The pass would create or adopt the Project's calendar before writing.
    pub creates_calendar: bool,
    /// Deadlines whose event was inserted, updated, or is planned to be.
    pub upserted: Vec<Uuid>,
    /// Calendar event ids deleted, or planned to be, because their Deadline
    /// row is gone.
    pub deleted: Vec<String>,
    /// Deadlines whose event already matched the row.
    pub in_sync: usize,
    /// Calendar event ids left exactly as they are because they hold someone else's meeting material (a conference
    /// link, attachments, outside guests), which Navigator never writes over or removes. Not a failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
    /// One line per row that could not be mirrored, naming the deadline id
    /// and cause; the pass continues past a bad row.
    pub failures: Vec<String>,
    /// Organizer records and the managed invitation counts observed on this pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_review: Vec<MirrorEventReview>,
    /// The matter's task events, mirrored after its deadlines ([`crate::task_calendar`]).
    #[serde(default)]
    pub tasks: crate::task_calendar::TaskMirrorCounts,
}

#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    #[error("no matter with that id")]
    NotFound,
    #[error("database: {0}")]
    Db(String),
    #[error("calendar: {0}")]
    Calendar(#[from] CalendarError),
    #[error("deadline {0} is not mirrorable: {1}")]
    InvalidDeadline(Uuid, String),
}

/// IDs and codes of open Projects in stable directory order for the scheduled mirror.
pub async fn open_projects() -> Result<Vec<(Uuid, String)>, MirrorError> {
    let pg = crate::postgres::PostgresDb::application()
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    sqlx::query_as("SELECT id, code FROM project WHERE status = 'open' ORDER BY name, id")
        .fetch_all(pg.pool())
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))
}

/// Reconcile the Project's mirrored events to its Deadline rows.
///
/// The applied pass ensures the Project's calendar exists and is shared
/// before mirroring, so a verb or schedule can call this alone. The dry run
/// writes nothing: with a recorded, existing calendar it plans the same
/// writes from a read-only diff; with no usable calendar it plans the
/// inserts a first pass would make and names the calendar it would create.
///
/// # Errors
/// A store failure, a calendar failure outside a single row, or a Project
/// that does not exist.
pub async fn reconcile(
    application_store: &ApplicationStore,
    calendar: &dyn CalendarService,
    project_id: Uuid,
    base_url: Option<&str>,
    dry_run: bool,
) -> Result<MirrorReport, MirrorError> {
    let project = find_project(application_store, project_id).await?;
    if project.status != "open" {
        return Ok(MirrorReport {
            outcome: MirrorOutcome::SkippedClosed,
            ..MirrorReport::empty(MirrorOutcome::SkippedClosed, dry_run)
        });
    }
    let recorded = recorded_calendar_id(&project);
    if dry_run {
        return if let Some(calendar_id) = recorded {
            if let Some(problem) = calendar
                .recorded_calendar_problem(&project.code, &calendar_id)
                .await?
            {
                Ok(MirrorReport {
                    calendar_problem: Some(problem.into()),
                    ..MirrorReport::empty(MirrorOutcome::RecordedResourceMissing, dry_run)
                })
            } else {
                reconcile_rows(
                    application_store,
                    calendar,
                    &calendar_id,
                    &project,
                    base_url,
                    dry_run,
                )
                .await
            }
        } else {
            // Check the same provider lookup that an applied pass uses before provisioning.
            let _ = calendar.find_calendar(&project.code).await?;
            let mut report = MirrorReport::empty(MirrorOutcome::Mirrored, dry_run);
            report.creates_calendar = true;
            plan_rows(application_store, &project, base_url, &mut report).await?;
            Ok(report)
        };
    }
    let ensured = ensure_calendar(application_store, project_id, calendar).await?;
    if ensured.outcome == CalendarOutcome::RecordedResourceMissing {
        return Ok(MirrorReport::empty(
            MirrorOutcome::RecordedResourceMissing,
            dry_run,
        ));
    }
    // The calendar pass recorded the id before sharing; read it back.
    let project = find_project(application_store, project_id).await?;
    let Some(calendar_id) = recorded_calendar_id(&project) else {
        return Err(MirrorError::Db(format!(
            "matter {project_id} has no calendar id after the calendar pass"
        )));
    };
    reconcile_rows(
        application_store,
        calendar,
        &calendar_id,
        &project,
        base_url,
        dry_run,
    )
    .await
}

/// The diff half of a pass, shared by the applied and dry-run paths: read
/// the rows and the mirrored events, then write (or plan) the difference.
#[allow(clippy::too_many_lines)]
async fn reconcile_rows(
    application_store: &ApplicationStore,
    calendar: &dyn CalendarService,
    calendar_id: &str,
    project: &Project,
    base_url: Option<&str>,
    dry_run: bool,
) -> Result<MirrorReport, MirrorError> {
    let mut report = MirrorReport::empty(MirrorOutcome::Mirrored, dry_run);
    if !dry_run {
        report.failures.extend(
            project_deadlines::settle_saved_all_day(application_store, project.id)
                .await
                .map_err(|error| MirrorError::Db(error.to_string()))?,
        );
    }
    let mut rows = project_deadlines::list(application_store, project.id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    let mut stored = calendar
        .mirrored_events(calendar_id, MARKER_KEY, MARKER_VALUE)
        .await?;
    let policy = project_deadlines::scheduling_policy(project.firm_id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|e| MirrorError::Db(e.to_string()))?;
    let zone = projects::calendar_timezone(application_store, project)
        .await
        .unwrap_or(chrono_tz::America::New_York);
    // The sync runs both ways (Waleed, 2026-12-08). Where an event and its deadline differ, the later edit wins: a
    // date, time, title or note changed in Google is applied to the deadline, and a description the lawyer rewrote in
    // Google stays on the event as written (Rule 1). An event deleted in Google cancels its deadline, with a note
    // saying so. A dry run settles the same way without changing any deadline, so it plans the writes an applied
    // pass makes.
    let (changed, edited_descriptions) = settle_google_changes(
        application_store,
        project,
        &rows,
        &mut stored,
        policy,
        &mut report,
    )
    .await;
    if !dry_run {
        let target = Mirror {
            calendar,
            calendar_id,
            db: &db,
            zone,
        };
        let deleted = apply_google_deletions(
            application_store,
            &target,
            project,
            &rows,
            &stored,
            &mut report,
        )
        .await;
        if changed || deleted {
            rows = project_deadlines::list(application_store, project.id)
                .await
                .map_err(|error| MirrorError::Db(error.to_string()))?;
        }
        for event in &stored {
            let Some(id) = source_id(event).filter(|id| rows.iter().any(|row| row.id == *id))
            else {
                continue;
            };
            if let Err(error) = calendar_links::record(
                &db,
                project.id,
                calendar_id,
                &event.id,
                LinkedItem::Deadline(id),
            )
            .await
            {
                report.failures.push(format!("event {}: {error}", event.id));
            }
        }
    }
    let mut by_deadline: BTreeMap<Uuid, Vec<&StoredEvent>> = BTreeMap::new();
    for event in &stored {
        if let Some(id) = source_id(event) {
            by_deadline.entry(id).or_default().push(event);
        }
    }
    report.event_review = describe_copies(&stored, &rows, &by_deadline);
    // An open Deadline takes precedence over a completed one at the same slot.
    // Prefer the row already linked to the provider to keep its event identity.
    rows.sort_by_key(|row| {
        (
            row.status != project_deadlines::STATUS_OPEN,
            !by_deadline.contains_key(&row.id),
        )
    });
    let mut chosen_reminders = crate::reminders::for_project_deadlines(project.id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    // Reminders a lawyer changed in Google Calendar become the deadline's own before the pass writes anything, so
    // Navigator never overwrites them (Waleed, 2026-12-05).
    for row in rows
        .iter()
        .filter(|row| row.status == project_deadlines::STATUS_OPEN && !row.calendar_review_pending)
    {
        let Some([event]) = by_deadline.get(&row.id).map(Vec::as_slice) else {
            continue;
        };
        let Some(google) = crate::reminders::changed_in_google(event) else {
            continue;
        };
        if !dry_run {
            if let Err(error) =
                crate::reminders::set_for_deadline(row.id, Some(&google), None).await
            {
                report.failures.push(format!(
                    "deadline {}: reminders from Google: {error}",
                    row.id
                ));
                continue;
            }
        }
        chosen_reminders.insert(row.id, google);
    }
    let document_names = source_document_names(application_store, &rows).await?;
    let clocks = DeadlineClocks::for_project(application_store, project, zone, &rows)
        .await
        .map_err(MirrorError::Db)?;
    let mut slots = BTreeSet::new();
    let mut live: BTreeSet<String> = BTreeSet::new();
    let invitations = project_calendar::invitation_policy(&db, project)
        .await
        .map_err(|e| MirrorError::Db(e.to_string()))?;
    let roster = if invitations.invite_participants
        || !invitations.matter_invitees.is_empty()
        || invitations
            .overrides
            .values()
            .any(|participants| !participants.is_empty())
    {
        project_calendar::deadline_guests(project, calendar_id, calendar).await
    } else {
        Ok(project_calendar::GuestRoster::default())
    };
    for deadline in rows
        .iter()
        .filter(|row| row.status != project_deadlines::STATUS_CANCELLED)
    {
        let id = deadline.id.to_string();
        if deadline.calendar_review_pending {
            live.insert(id);
            continue;
        }
        let existing = match by_deadline.get(&deadline.id).map(Vec::as_slice) {
            Some([event]) => Some(*event),
            Some(_) => {
                live.insert(id);
                report.failures.push(format!(
                    "deadline {} has ambiguous calendar copies",
                    deadline.id
                ));
                continue;
            }
            None => None,
        };
        let upcoming = deadline.due_on.as_ref().map_or_else(
            || {
                DateTime::parse_from_rfc3339(&deadline.due_at)
                    .is_ok_and(|at| at >= chrono::Utc::now())
            },
            |day| day.date >= chrono::Utc::now().with_timezone(&day.timezone).date_naive(),
        );
        let guests = if upcoming && deadline.status == project_deadlines::STATUS_OPEN {
            match &roster {
                Ok(roster) => {
                    let invited = cloud::calendar::event_project_guests(
                        &invitations,
                        existing.map(|stored| stored.id.as_str()),
                        &roster.eligible,
                        existing.map(|stored| &stored.private_properties),
                        &roster.assigned,
                    );
                    for (person, reason) in &roster.gaps {
                        if invited.contains_key(person) && !roster.eligible.contains_key(person) {
                            report
                                .failures
                                .push(format!("deadline {}: {reason}", deadline.id));
                        }
                    }
                    invited
                }
                Err(error) => {
                    live.insert(id);
                    report
                        .failures
                        .push(format!("deadline {}: {error}", deadline.id));
                    continue;
                }
            }
        } else {
            BTreeMap::new()
        };
        let invitation =
            !guests.is_empty() || existing.is_some_and(StoredEvent::has_project_guests);
        let document = document_names
            .get(&deadline.source_document_id.unwrap_or_default())
            .map(String::as_str);
        let mut event = match event_with_policy(
            deadline,
            &project.code,
            base_url,
            policy,
            chosen_reminders.get(&deadline.id).map(Vec::as_slice),
            document,
            clocks.zone(deadline),
        ) {
            Ok(event) => event,
            Err(error) => {
                live.insert(id);
                report.failures.push(error.to_string());
                continue;
            }
        };
        let edited = edited_descriptions.get(&deadline.id).map(String::as_str);
        let former = edited
            .and_then(|_| former_description(deadline, &project.code, base_url, policy, document));
        keep_lawyer_description(&mut event, deadline, existing, edited, former.as_deref());
        keep_lawyer_look(
            &mut event,
            existing,
            edited_descriptions.contains_key(&deadline.id),
        );
        if !slots.insert(slot_key(&event, deadline, &project.code)) {
            continue;
        }
        live.insert(id);
        if !upcoming {
            if let Some(previous) = existing {
                previous.copy_guest_policy(&mut event);
            }
        } else if invitation {
            event.set_project_guests(
                guests
                    .iter()
                    .map(|(person, email)| (person.simple(), email.as_str())),
            );
            if deadline.status != project_deadlines::STATUS_OPEN {
                event.close_project_guests();
            }
        }
        let adopted = if existing.is_none() {
            match calendar.deadline_slot_match(calendar_id, &event).await {
                Ok(row) => row,
                Err(error) => {
                    report
                        .failures
                        .push(format!("deadline {}: {error}", deadline.id));
                    continue;
                }
            }
        } else {
            None
        };
        let existing = existing.or(adopted.as_ref());
        if let Some(written) = reconcile_event(
            calendar,
            calendar_id,
            deadline.id,
            &event,
            existing,
            &mut report,
        )
        .await
        {
            if let Err(error) = calendar_links::record(
                &db,
                project.id,
                calendar_id,
                &written.id,
                LinkedItem::Deadline(deadline.id),
            )
            .await
            {
                report
                    .failures
                    .push(format!("event {}: {error}", written.id));
            }
        }
    }
    let retired_internal: BTreeSet<_> = rows
        .iter()
        .filter(|row| {
            row.status == project_deadlines::STATUS_CANCELLED
                && row.authority_kind == "internal"
                && row.hearing.is_none()
                && matches!(row.category.as_deref(), None | Some("internal" | "tickler"))
                && row.calendar_role == "firm"
                && row.source_document_id.is_none()
                && row.client_lead_days.is_none()
                && !row.calendar_review_pending
        })
        .map(|row| row.id)
        .collect();
    remove_stale_events(
        calendar,
        &db,
        calendar_id,
        stored,
        &live,
        &retired_internal,
        &mut report,
    )
    .await;
    if !dry_run && !report.deleted.is_empty() {
        let remaining = calendar
            .mirrored_events(calendar_id, MARKER_KEY, MARKER_VALUE)
            .await?;
        report.deleted.retain(|id| {
            if remaining.iter().any(|event| event.id == *id) {
                report
                    .failures
                    .push(format!("event {id}: still present after cancellation"));
                false
            } else {
                true
            }
        });
    }
    // Tasks share the matter's calendar: open, dated tasks as Free all-day events, the rest removed.
    match crate::task_calendar::reconcile(
        &db,
        calendar,
        crate::task_calendar::TaskTarget {
            calendar_id,
            guests: roster
                .as_ref()
                .ok()
                .map(|roster| (&invitations, &roster.eligible, &roster.assigned)),
            zone,
        },
        project.id,
        &project.code,
        dry_run,
        &mut report.failures,
    )
    .await
    {
        Ok(counts) => report.tasks = counts,
        Err(error) => report.failures.push(format!("tasks: {error}")),
    }
    Ok(report)
}

/// The matter calendar a pass writes to.
struct Mirror<'a> {
    calendar: &'a dyn CalendarService,
    calendar_id: &'a str,
    db: &'a crate::postgres::PostgresDb,
    zone: chrono_tz::Tz,
}

/// Settle each event that changed in Google Calendar, or that Navigator wrote before it recorded its writes, against
/// its deadline: the later edit wins (Waleed, 2026-12-08). When Google's is later, its date, time, title and notes are
/// applied to the deadline. Every such event is then claimed, whatever its deadline's state, so the pass updates or
/// removes it instead of refusing it (Rule 1: no sync baseline blocks or strands an attorney's edit). Someone else's
/// meeting material is never written. Returns whether any deadline changed, and the description Google holds for each
/// deadline whose event a lawyer edited there, for [`keep_lawyer_description`].
async fn settle_google_changes(
    application_store: &ApplicationStore,
    project: &Project,
    rows: &[Deadline],
    stored: &mut [StoredEvent],
    policy: SchedulingPolicy,
    report: &mut MirrorReport,
) -> (bool, BTreeMap<Uuid, String>) {
    let mut applied = false;
    let mut descriptions = BTreeMap::new();
    let ambiguous = calendar_links::ambiguous_sources(stored, source_id);
    for event in stored.iter_mut() {
        let state = event.sync_state();
        let source = source_id(event);
        if state == SyncState::Untouched || source.is_some_and(|id| ambiguous.contains(&id)) {
            continue;
        }
        let writable = event.claimed();
        if !writable.can_write() {
            continue;
        }
        let row = source.and_then(|id| rows.iter().find(|row| row.id == id));
        let editable = row.filter(|row| {
            row.status != project_deadlines::STATUS_CANCELLED && !row.calendar_review_pending
        });
        if let (Some(row), Some(current)) = (editable, event.in_google().cloned()) {
            let navigator = DateTime::parse_from_rfc3339(row.updated_at.trim())
                .ok()
                .map(|at| at.to_utc());
            if !report.dry_run && calendar_links::google_is_newer(event.updated(), navigator) {
                let change = GoogleChange {
                    edit: &current,
                    notes: event.google_description().and_then(deadline_notes),
                };
                match apply_google_edit(application_store, project, row, &change, policy).await {
                    Ok(changed) => applied |= changed,
                    Err(error) => {
                        report.failures.push(format!(
                            "deadline {}: change from Google Calendar: {error}",
                            row.id
                        ));
                        continue;
                    }
                }
                if state == SyncState::ChangedInGoogle && event.google_edit().is_none() {
                    descriptions.insert(
                        row.id,
                        event.google_description().unwrap_or_default().to_string(),
                    );
                }
            }
        }
        *event = writable;
    }
    (applied, descriptions)
}

/// What changed on an event in Google Calendar.
struct GoogleChange<'a> {
    edit: &'a cloud::calendar::GoogleEdit,
    /// The notes Google holds.
    notes: Option<String>,
}

/// The lawyer's notes in a deadline event's description: every line but the ones Navigator writes itself.
fn deadline_notes(description: &str) -> Option<String> {
    let text = calendar_links::plain_text(description);
    let notes = text
        .lines()
        .filter(|line| !navigator_line(line.trim_start()))
        .map(|line| line.strip_prefix("Notes: ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let notes = notes.trim();
    (!notes.is_empty()).then(|| notes.to_string())
}

/// A line of a deadline event's description that Navigator writes itself.
fn navigator_line(line: &str) -> bool {
    const OWN: [&str; 8] = [
        "What: ",
        "Binds: ",
        "Context: ",
        "Due: ",
        "Source document: ",
        "Matter page: ",
        "Hearing: ",
        "Deadline: ",
    ];
    if OWN.iter().any(|own| line.starts_with(own)) || retired_line(line) {
        return true;
    }
    if line.starts_with("Submit by: ") {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Submit by ") {
        return rest.starts_with(|c: char| c.is_ascii_digit());
    }
    line.starts_with("Starts ") && line.contains(". Busy from ")
}

/// A line Navigator once wrote and no longer does: the generated catch-up prompt (LAW-736). Events written before it
/// was retired still carry it, so it is never read as a lawyer's notes nor kept on an event.
fn retired_line(line: &str) -> bool {
    line.trim_start()
        .starts_with("Catch up (paste into Claude):")
}

/// The fingerprint [`cloud::calendar::KEPT_DESCRIPTION`] records: the deadline's notes when the lawyer's description
/// was kept.
fn notes_fingerprint(deadline: &Deadline) -> String {
    use sha2::Digest as _;
    let notes = deadline.description.as_deref().map_or("", str::trim);
    sha2::Sha256::digest(notes.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The description lines that carry meaning: trimmed, without blanks.
fn meaningful_lines(description: &str) -> Vec<String> {
    calendar_links::plain_text(description)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether two descriptions say the same thing, whatever the order of their lines.
fn same_lines(one: &str, other: &str) -> bool {
    let sorted = |text| {
        let mut lines = meaningful_lines(text);
        lines.sort();
        lines
    };
    sorted(one) == sorted(other)
}

/// A description without the label Navigator puts before notes: a lawyer types a note without it.
fn unlabeled(description: &str) -> String {
    calendar_links::plain_text(description)
        .lines()
        .map(|line| line.strip_prefix("Notes: ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keep the description a lawyer wrote in Google Calendar on the event (Rule 1: an attorney can always edit anything).
/// A fresh edit that reads differently from Navigator's rendering of the updated deadline, in any order (the lawyer
/// changed or removed Navigator's own lines, not only the notes) is kept as written, and stays kept on later passes until the
/// deadline's notes change in Navigator: then the later edit, Navigator's, wins. A line Navigator retired is dropped.
/// `former` is the same deadline in Navigator's earlier wording, from [`former_description`].
fn keep_lawyer_description(
    event: &mut CalendarEvent,
    deadline: &Deadline,
    existing: Option<&StoredEvent>,
    edited: Option<&str>,
    former: Option<&str>,
) {
    let notes = notes_fingerprint(deadline);
    let rendered = event.description.as_deref().unwrap_or_default();
    let kept = match edited {
        Some(google) => (!same_lines(google, rendered)
            && former.is_none_or(|former| !same_lines(&unlabeled(google), &unlabeled(former))))
        .then_some(google),
        None => existing
            .filter(|stored| {
                stored
                    .private_properties
                    .get(cloud::calendar::KEPT_DESCRIPTION)
                    == Some(&notes)
            })
            .and_then(StoredEvent::google_description),
    };
    let Some(kept) = kept else {
        return;
    };
    let kept = if meaningful_lines(kept).iter().any(|line| retired_line(line)) {
        meaningful_lines(kept)
            .into_iter()
            .filter(|line| !retired_line(line))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        kept.to_string()
    };
    event.description = Some(kept);
    event
        .private_properties
        .insert(cloud::calendar::KEPT_DESCRIPTION.into(), notes);
}

/// Keep a location or color a lawyer set on the event in Google Calendar (Rule 1). A fresh edit that differs from what
/// Navigator would write is kept, and stays kept on later passes until Navigator's own value changes: then the later
/// edit, Navigator's, wins. The marker records Navigator's value at the time.
fn keep_lawyer_look(event: &mut CalendarEvent, existing: Option<&StoredEvent>, edited: bool) {
    use cloud::calendar::{KEPT_COLOR, KEPT_LOCATION};
    let Some(stored) = existing else {
        return;
    };
    for (key, ours, google) in [
        (KEPT_LOCATION, &mut event.location, stored.google_location()),
        (KEPT_COLOR, &mut event.color_id, stored.google_color()),
    ] {
        let marker = ours.clone().unwrap_or_default();
        let keep = if edited {
            google != ours.as_deref()
        } else {
            stored.private_properties.get(key) == Some(&marker)
        };
        if keep {
            *ours = google.map(str::to_owned);
            event.private_properties.insert(key.into(), marker);
        }
    }
}

/// Apply a date, time, title or notes changed in Google Calendar, on an event written before Navigator recorded its
/// writes as on any other. A timed event keeps the offset between its start and the deadline's own time (a hearing's
/// travel buffer); a hearing moved to another day keeps its time of day. Returns whether the deadline changed.
async fn apply_google_edit(
    application_store: &ApplicationStore,
    project: &Project,
    row: &Deadline,
    change: &GoogleChange<'_>,
    policy: SchedulingPolicy,
) -> Result<bool, String> {
    use chrono::TimeZone as _;
    use cloud::calendar::{EventStart, EventTiming};
    use project_deadlines::{DeadlineIdentity, DeadlinePatch};

    let edit = change.edit;
    let zone = projects::calendar_timezone(application_store, project)
        .await
        .map_err(|e| e.to_string())?;
    let rendered = event_with_policy(row, &project.code, None, policy, None, None, zone)
        .map_err(|e| e.to_string())?;
    let due_at = DateTime::parse_from_rfc3339(row.due_at.trim()).map_err(|e| e.to_string())?;
    let category = row.category.as_deref().and_then(|value| value.parse().ok());
    let mut patch = DeadlinePatch::default();
    if edit.summary.trim() != rendered.summary.trim() {
        let prefix = format!("{}:", project.code);
        let title = edit.summary.trim();
        let title = title.strip_prefix(&prefix).unwrap_or(title).trim();
        let title = title.strip_suffix(" (complete)").unwrap_or(title).trim();
        if !title.is_empty() && Some(title) != row.title.as_deref() {
            patch.title = Some(Some(title.to_string()));
        }
    }
    let saved = row
        .description
        .as_deref()
        .map(str::trim)
        .filter(|notes| !notes.is_empty());
    if change.notes.as_deref() != saved {
        patch.description = Some(change.notes.clone());
    }
    let due = {
        match &edit.start {
            EventStart::Date(day) if rendered.timing != EventTiming::AllDay(*day) => {
                if is_appearance(&row.calendar_role, category) {
                    let time = due_at.with_timezone(&zone).time();
                    let at = zone
                        .from_local_datetime(&day.and_time(time))
                        .earliest()
                        .ok_or("that time does not exist on the new day")?;
                    Some((Some(at.to_rfc3339()), None))
                } else {
                    Some((
                        None,
                        Some(model::project_deadlines::DueOnInput {
                            date: *day,
                            timezone: row.due_on.as_ref().map(|on| on.timezone),
                            cutoff: row.due_on.as_ref().and_then(|on| on.cutoff),
                        }),
                    ))
                }
            }
            EventStart::Time(start) if *start != rendered.start => Some((
                Some((*start + (due_at - rendered.start)).to_rfc3339()),
                None,
            )),
            _ => None,
        }
    };
    if let Some((at, on)) = due {
        let (at, on) = project_deadlines::resolve_due(
            application_store,
            project.id,
            DeadlineIdentity::Id(row.id),
            at.as_deref(),
            on,
        )
        .await
        .map_err(|e| e.to_string())?;
        patch.due_at = Some(at);
        patch.due_on = on;
    }
    if patch.title.is_none() && patch.due_at.is_none() && patch.description.is_none() {
        return Ok(false);
    }
    project_deadlines::update_by_lawyer(application_store, project.id, row.id, &patch)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(error) = project_deadlines::mark_latest_event_google(row.id).await {
        tracing::warn!(%error, deadline_id = %row.id, "deadline history left without its Google source");
    }
    Ok(true)
}

/// Cancel each open deadline whose event a lawyer deleted in Google Calendar, with a note saying so (Waleed,
/// 2026-12-08). An event Navigator removed itself was forgotten when it did, so only a deletion made in Google is
/// found here. A deadline changed in Navigator after the deletion is newer and keeps its place: the pass writes a new
/// event. Returns whether any changed.
async fn apply_google_deletions(
    application_store: &ApplicationStore,
    target: &Mirror<'_>,
    project: &Project,
    rows: &[Deadline],
    stored: &[StoredEvent],
    report: &mut MirrorReport,
) -> bool {
    let links = match calendar_links::for_calendar(target.db, target.calendar_id, true).await {
        Ok(links) => links,
        Err(error) => {
            report.failures.push(format!("calendar links: {error}"));
            return false;
        }
    };
    let mut applied = false;
    for link in links {
        if stored.iter().any(|event| event.id == link.event_id) {
            continue;
        }
        let LinkedItem::Deadline(id) = link.item else {
            continue;
        };
        let row = rows.iter().find(|row| row.id == id);
        let Some(row) = row.filter(|row| {
            row.status == project_deadlines::STATUS_OPEN && !row.calendar_review_pending
        }) else {
            forget_link(target, &link.event_id, report).await;
            continue;
        };
        let deleted_at = match target
            .calendar
            .event(target.calendar_id, &link.event_id)
            .await
        {
            Err(error) => {
                report
                    .failures
                    .push(format!("event {}: {error}", link.event_id));
                continue;
            }
            // Still there, but no longer marked as this mirror's: it is the lawyer's own event now.
            Ok(Some(event)) if !event.is_cancelled() => None,
            Ok(event) => Some(
                event
                    .and_then(|event| event.updated())
                    .unwrap_or_else(chrono::Utc::now),
            ),
        };
        let navigator = DateTime::parse_from_rfc3339(row.updated_at.trim())
            .ok()
            .map(|at| at.to_utc());
        if let Some(at) =
            deleted_at.filter(|at| calendar_links::google_is_newer(Some(*at), navigator))
        {
            if let Err(error) =
                cancel_from_google(application_store, project, row, at, target.zone).await
            {
                report.failures.push(format!(
                    "deadline {}: deletion in Google Calendar: {error}",
                    row.id
                ));
                continue;
            }
            applied = true;
        }
        forget_link(target, &link.event_id, report).await;
    }
    applied
}

async fn cancel_from_google(
    application_store: &ApplicationStore,
    project: &Project,
    row: &Deadline,
    at: DateTime<chrono::Utc>,
    zone: chrono_tz::Tz,
) -> Result<(), String> {
    let note = calendar_links::deleted_note(at, zone);
    let patch = project_deadlines::DeadlinePatch {
        description: Some(Some(calendar_links::with_note(
            row.description.as_deref(),
            &note,
        ))),
        ..project_deadlines::DeadlinePatch::default()
    };
    project_deadlines::update_by_lawyer(application_store, project.id, row.id, &patch)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(error) = project_deadlines::mark_latest_event_google(row.id).await {
        tracing::warn!(%error, deadline_id = %row.id, "deadline history left without its Google source");
    }
    project_deadlines::cancel(application_store, project.id, row.id)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(error) = project_deadlines::mark_latest_event_google(row.id).await {
        tracing::warn!(%error, deadline_id = %row.id, "deadline history left without its Google source");
    }
    Ok(())
}

async fn forget_link(target: &Mirror<'_>, event_id: &str, report: &mut MirrorReport) {
    if let Err(error) = calendar_links::forget(target.db, target.calendar_id, event_id).await {
        report.failures.push(format!("event {event_id}: {error}"));
    }
}

fn source_id(event: &StoredEvent) -> Option<Uuid> {
    event.private_properties.get(DEADLINE_ID_KEY)?.parse().ok()
}

fn describe_copies(
    stored: &[StoredEvent],
    rows: &[Deadline],
    by_deadline: &BTreeMap<Uuid, Vec<&StoredEvent>>,
) -> Vec<MirrorEventReview> {
    let statuses: BTreeMap<_, _> = rows
        .iter()
        .map(|row| (row.id, row.status.as_str()))
        .collect();
    stored
        .iter()
        .map(|event| {
            let deadline_id = source_id(event);
            let status = deadline_id.and_then(|id| statuses.get(&id)).copied();
            let multiple = deadline_id
                .and_then(|id| by_deadline.get(&id))
                .is_some_and(|copies| copies.len() > 1);
            let verification = if multiple {
                MirrorVerification::Ambiguous
            } else if status.is_none() {
                MirrorVerification::Unverified
            } else if event.can_write() {
                MirrorVerification::Verified
            } else if event.has_baseline() {
                MirrorVerification::Edited
            } else {
                MirrorVerification::Unverified
            };
            MirrorEventReview {
                event_id: event.id.clone(),
                deadline_id,
                deadline_status: status.map(str::to_owned),
                verification,
                managed_guest_copies: event.managed_guest_count(),
            }
        })
        .collect()
}

async fn remove_stale_events(
    calendar: &dyn CalendarService,
    db: &crate::postgres::PostgresDb,
    calendar_id: &str,
    stored: Vec<StoredEvent>,
    live: &BTreeSet<String>,
    retired_internal: &BTreeSet<Uuid>,
    report: &mut MirrorReport,
) {
    let complete = report.failures.is_empty();
    let ambiguous: BTreeSet<_> = report
        .event_review
        .iter()
        .filter(|copy| copy.verification == MirrorVerification::Ambiguous)
        .filter_map(|copy| copy.deadline_id)
        .collect();
    for event in stored {
        let Some(deadline_id) = event.private_properties.get(DEADLINE_ID_KEY) else {
            continue;
        };
        let Some(source) = source_id(&event) else {
            continue;
        };
        if live.contains(deadline_id) || (!complete && !retired_internal.contains(&source)) {
            continue;
        }
        if ambiguous.contains(&source) {
            report
                .failures
                .push(format!("event {}: ambiguous calendar copies", event.id));
        } else if !event.can_write() {
            report.kept.push(event.id.clone());
        } else if report.dry_run {
            report.deleted.push(event.id.clone());
        } else if let Err(error) = calendar.delete_event(calendar_id, &event).await {
            report.failures.push(format!("event {}: {error}", event.id));
        } else {
            // Navigator removed it; a later pass must not read its absence as a deletion in Google.
            if let Err(error) = calendar_links::forget(db, calendar_id, &event.id).await {
                report.failures.push(format!("event {}: {error}", event.id));
            }
            report.deleted.push(event.id.clone());
        }
    }
}

/// Write one deadline's event. Returns the event written, when the pass wrote one.
async fn reconcile_event(
    calendar: &dyn CalendarService,
    calendar_id: &str,
    deadline_id: Uuid,
    event: &CalendarEvent,
    existing: Option<&StoredEvent>,
    report: &mut MirrorReport,
) -> Option<StoredEvent> {
    if let Some(stored) = existing {
        let unchanged = matches_source(stored, event)
            && stored.matches_project_guests(event)
            && [
                cloud::calendar::KEPT_DESCRIPTION,
                cloud::calendar::KEPT_LOCATION,
                cloud::calendar::KEPT_COLOR,
            ]
            .iter()
            .all(|key| stored.private_properties.get(*key) == event.private_properties.get(*key));
        if unchanged {
            report.in_sync += 1;
            return None;
        }
        if !stored.can_write() {
            // Someone else's meeting material, which Navigator never writes over: the event stays as it is.
            report.kept.push(stored.id.clone());
            return None;
        }
    }
    let written = if report.dry_run {
        None
    } else {
        let result = match existing {
            Some(stored) => calendar.patch_event(calendar_id, stored, event).await,
            None => calendar.insert_event(calendar_id, event).await,
        };
        match result {
            Ok(written) => Some(written),
            Err(error) => {
                report
                    .failures
                    .push(format!("deadline {deadline_id}: {error}"));
                return None;
            }
        }
    };
    report.upserted.push(deadline_id);
    written
}

fn matches_source(stored: &StoredEvent, event: &CalendarEvent) -> bool {
    stored
        .private_properties
        .get(BODY_SHA_KEY)
        .is_some_and(|recorded| Some(recorded) == event.private_properties.get(BODY_SHA_KEY))
}

/// The plan a first pass would make, before the Project has a calendar.
async fn plan_rows(
    application_store: &ApplicationStore,
    project: &Project,
    base_url: Option<&str>,
    report: &mut MirrorReport,
) -> Result<(), MirrorError> {
    let mut rows = project_deadlines::list(application_store, project.id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    let policy = project_deadlines::scheduling_policy(project.firm_id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    rows.sort_by_key(|row| row.status != project_deadlines::STATUS_OPEN);
    let chosen_reminders = crate::reminders::for_project_deadlines(project.id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?;
    let mut slots = BTreeSet::new();
    for deadline in rows.iter().filter(|row| {
        !row.calendar_review_pending && row.status != project_deadlines::STATUS_CANCELLED
    }) {
        match event_with_policy(
            deadline,
            &project.code,
            base_url,
            policy,
            chosen_reminders.get(&deadline.id).map(Vec::as_slice),
            None,
            projects::FIRM_CLOCK,
        ) {
            Ok(event) if slots.insert(slot_key(&event, deadline, &project.code)) => {
                report.upserted.push(deadline.id);
            }
            Ok(_) => {}
            Err(error) => report.failures.push(error.to_string()),
        }
    }
    Ok(())
}

/// Duplicate rows for one appearance share its timed slot. All-day items on
/// the same date are distinct unless their titles also match.
fn slot_key(
    event: &CalendarEvent,
    deadline: &Deadline,
    code: &str,
) -> (cloud::calendar::CalendarSlot, Option<String>) {
    let slot = event.slot();
    let summary = matches!(slot, cloud::calendar::CalendarSlot::AllDay(_))
        .then(|| event_summary(deadline, code));
    (slot, summary)
}

/// Ensure the Project's calendar exists before mirroring events.
async fn ensure_calendar(
    application_store: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<project_calendar::CalendarReport, MirrorError> {
    project_calendar::ensure(application_store, project_id, calendar)
        .await
        .map_err(|error| match error {
            ProjectCalendarError::Calendar(calendar_error)
            | ProjectCalendarError::Participant {
                source: calendar_error,
                ..
            } => MirrorError::Calendar(calendar_error),
            ProjectCalendarError::NotFound => MirrorError::NotFound,
            ProjectCalendarError::Command(command) => MirrorError::Db(command.to_string()),
            ProjectCalendarError::Db(message) => MirrorError::Db(message),
            ProjectCalendarError::IneligibleGuest { reason, .. } => MirrorError::Db(reason),
        })
}

async fn find_project(
    application_store: &ApplicationStore,
    project_id: Uuid,
) -> Result<Project, MirrorError> {
    projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?
        .ok_or(MirrorError::NotFound)
}

fn recorded_calendar_id(project: &Project) -> Option<String> {
    project
        .calendar_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

impl MirrorReport {
    fn empty(outcome: MirrorOutcome, dry_run: bool) -> Self {
        Self {
            outcome,
            calendar_problem: None,
            dry_run,
            creates_calendar: false,
            upserted: Vec::new(),
            deleted: Vec::new(),
            in_sync: 0,
            kept: Vec::new(),
            failures: Vec::new(),
            event_review: Vec::new(),
            tasks: crate::task_calendar::TaskMirrorCounts::default(),
        }
    }
}

/// The one line a door reports and the nightly workflow journals for one
/// matter's pass: the outcome and its counts, never matter content.
#[must_use]
pub fn report_line(report: &MirrorReport) -> String {
    let mut line = format!(
        "{} upserted={} in_sync={} deleted={}",
        report.outcome.slug(),
        report.upserted.len(),
        report.in_sync,
        report.deleted.len(),
    );
    if !report.kept.is_empty() {
        let _ = write!(line, " kept={}", report.kept.len());
    }
    if let Some(problem) = &report.calendar_problem {
        let _ = write!(line, " {problem}");
    }
    if !report.failures.is_empty() {
        let _ = write!(line, " failed={}", report.failures.len());
    }
    if report.dry_run {
        line.push_str(" (dry run)");
    }
    line
}

/// The six kinds of item the firm colors, the same on Google Calendar and in the portal (Waleed, 2026-12-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A deadline to file or serve something, set by a court rule: Tomato (red).
    Filing,
    /// Any other court deadline: a court-ordered date, a statute of limitations: Tangerine (orange).
    CourtDate,
    /// A hearing or a trial day: Grape (purple).
    Hearing,
    /// Discovery and depositions: Basil (dark green).
    Discovery,
    /// A meeting, call, consult or conference: Peacock (blue).
    Meeting,
    /// A task: Graphite (gray).
    Task,
}

impl ItemKind {
    /// Every kind, in the order the calendar's filters list them.
    pub const ALL: [Self; 6] = [
        Self::Filing,
        Self::CourtDate,
        Self::Hearing,
        Self::Discovery,
        Self::Meeting,
        Self::Task,
    ];

    /// The kind a deadline's category and authority give it. A court deadline is a filing deadline when a court rule
    /// sets it, and another court deadline when an order, a statute, case law or a contract does. The task-like
    /// categories ("internal", "tickler") are tasks.
    #[must_use]
    pub fn of_deadline(category: Option<&str>, authority_kind: &str) -> Self {
        match category {
            Some("hearing" | "status_conference" | "trial_day") => Self::Hearing,
            Some("discovery" | "deposition") => Self::Discovery,
            Some("conference" | "consult" | "call") => Self::Meeting,
            Some("internal" | "tickler") => Self::Task,
            _ if authority_kind == "internal" => Self::Task,
            _ if authority_kind == "court_rule" => Self::Filing,
            _ => Self::CourtDate,
        }
    }

    /// The Google Calendar event color id.
    #[must_use]
    pub const fn google_color(self) -> &'static str {
        match self {
            Self::Filing => "11",    // Tomato.
            Self::CourtDate => "6",  // Tangerine.
            Self::Hearing => "3",    // Grape.
            Self::Discovery => "10", // Basil.
            Self::Meeting => "7",    // Peacock.
            Self::Task => "8",       // Graphite.
        }
    }

    /// The reminders, in minutes before, an item of this kind gets until a lawyer sets its own
    /// ([`model::project_deadlines::default_reminder_minutes`]); a task has none.
    #[must_use]
    pub const fn default_reminders(self) -> &'static [i64] {
        match self {
            Self::Filing | Self::CourtDate | Self::Discovery => &[10_080, 5_760, 1_440],
            Self::Hearing => &[1_440, 300],
            Self::Meeting => &[300],
            Self::Task => &[],
        }
    }

    /// The short name the portal's styles and filters use.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Filing => "filing",
            Self::CourtDate => "court",
            Self::Hearing => "hearing",
            Self::Discovery => "discovery",
            Self::Meeting => "meeting",
            Self::Task => "task",
        }
    }

    /// The kind a slug names, if any.
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.slug() == slug)
    }

    /// The plural label on the calendar's filter chips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Filing => "Filing deadlines",
            Self::CourtDate => "Court deadlines",
            Self::Hearing => "Court Dates",
            Self::Discovery => "Discovery",
            Self::Meeting => "Meetings",
            Self::Task => "Tasks",
        }
    }
}

/// The Google Calendar color for a deadline: every matter calendar renders the same kind in the same color, the one
/// the portal uses (see [`ItemKind`]).
#[must_use]
pub fn category_color(category: Option<&str>, authority_kind: &str) -> &'static str {
    ItemKind::of_deadline(category, authority_kind).google_color()
}

/// Each source document's path in the matter folder, by document id: what a calendar event names instead of an id.
///
/// # Errors
/// The document read fails.
pub async fn source_document_names(
    application_store: &ApplicationStore,
    rows: &[Deadline],
) -> Result<BTreeMap<Uuid, String>, MirrorError> {
    let ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| row.source_document_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(crate::assets::find_by_ids(application_store, &ids)
        .await
        .map_err(|error| MirrorError::Db(error.to_string()))?
        .into_iter()
        .map(|asset| (asset.id, asset.documents_path()))
        .filter(|(_, path)| !path.is_empty())
        .collect())
}

/// The event a Deadline renders to, on the ICS feed's field basis. `zone` governs its times; see
/// [`DeadlineClocks::zone`].
///
/// # Errors
/// A row whose due instant or sequence cannot be carried by an event.
pub fn deadline_event(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    zone: Tz,
) -> Result<CalendarEvent, MirrorError> {
    event_with_policy(
        deadline,
        project_code,
        base_url,
        SchedulingPolicy::default(),
        None,
        None,
        zone,
    )
}

/// `document` is the source document's path in the matter folder, from [`source_document_names`].
fn event_with_policy(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    policy: SchedulingPolicy,
    chosen: Option<&[i64]>,
    document: Option<&str>,
    zone: Tz,
) -> Result<CalendarEvent, MirrorError> {
    let start = DateTime::parse_from_rfc3339(deadline.due_at.trim()).map_err(|error| {
        MirrorError::InvalidDeadline(deadline.id, format!("unreadable due_at: {error}"))
    })?;
    let times = event_times(deadline, start, policy);
    let clocks = Clocks::with_firm(Some(zone));
    // Every guest is a firm member working the matter, so an invitation carries the full event (Waleed,
    // 2026-12-06): the hearing's name, notes and courtroom, not a redacted stand-in.
    let summary = event_summary(deadline, project_code);
    let description = timed_description(deadline, project_code, base_url, document, &times, clocks);
    let mut reminders = reminder_minutes(deadline, chosen)?;
    if times.submit_by.is_some() && deadline.due_on.is_none() {
        reminders.push(policy.buffer_minutes());
    }
    let window = times.window;
    Ok(CalendarEvent {
        summary,
        description: Some(description),
        location: deadline
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.location.clone()),
        color_id: Some(
            category_color(deadline.category.as_deref(), &deadline.authority_kind).to_string(),
        ),
        start: window.map_or(start, |(from, _)| from),
        timing: if let Some((from, until)) = window {
            cloud::calendar::EventTiming::Hearing(
                u32::try_from((until - from).num_minutes()).map_err(|error| {
                    MirrorError::InvalidDeadline(deadline.id, error.to_string())
                })?,
            )
        } else if let Some(day) = &deadline.due_on {
            cloud::calendar::EventTiming::AllDay(day.date)
        } else if deadline.status == project_deadlines::STATUS_OPEN {
            cloud::calendar::EventTiming::Due
        } else {
            cloud::calendar::EventTiming::Instant
        },
        sequence: event_sequence(deadline)?,
        cancelled: deadline.status == project_deadlines::STATUS_CANCELLED,
        reminder_minutes: reminders.clone(),
        private_properties: BTreeMap::from([
            (MARKER_KEY.to_string(), MARKER_VALUE.to_string()),
            (DEADLINE_ID_KEY.to_string(), deadline.id.to_string()),
            (
                BODY_SHA_KEY.to_string(),
                body_sha_with_policy(
                    deadline,
                    project_code,
                    base_url,
                    policy,
                    chosen,
                    document,
                    zone,
                ),
            ),
            (
                crate::reminders::EVENT_KEY.to_string(),
                crate::reminders::recorded(&reminders),
            ),
        ]),
    })
}

/// The times an open Deadline's event names besides its due date.
struct EventTimes {
    start: DateTime<chrono::FixedOffset>,
    /// An appearance's Busy window.
    window: Option<(DateTime<chrono::FixedOffset>, DateTime<chrono::FixedOffset>)>,
    /// Any other Deadline's internal submit-by target.
    submit_by: Option<DateTime<chrono::FixedOffset>>,
}

fn event_times(
    deadline: &Deadline,
    start: DateTime<chrono::FixedOffset>,
    policy: SchedulingPolicy,
) -> EventTimes {
    let category = deadline
        .category
        .as_deref()
        .and_then(|value| value.parse().ok());
    let appearance = is_appearance(&deadline.calendar_role, category);
    let open = deadline.status == project_deadlines::STATUS_OPEN;
    EventTimes {
        start,
        window: (appearance && open)
            .then(|| deadline.appearance_window(start, policy))
            .flatten(),
        submit_by: (!appearance && open)
            .then(|| policy.submit_by(start, deadline.due_on.as_ref()))
            .flatten(),
    }
}

/// [`event_description`] with the line naming the event's Busy time or submit-by target.
fn timed_description(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    document: Option<&str>,
    times: &EventTimes,
    clocks: Clocks,
) -> String {
    let mut description = event_description(deadline, project_code, base_url, document, clocks);
    if let Some((from, until)) = times.window {
        push_line(
            &mut description,
            &appearance_line(times.start, from, until, clocks),
        );
    }
    if let Some(target) = times.submit_by {
        push_line(&mut description, &submit_by_line(target, clocks));
    }
    description
}

/// The description as events written before times carried New York's beside them hold it: a stored instant in UTC, a
/// civil date on its own clock alone, and Busy hours without a zone. A lawyer who added only a note to such an event
/// left Navigator's lines as they were, so those lines are Navigator's to rewrite, not wording to keep.
fn former_description(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    policy: SchedulingPolicy,
    document: Option<&str>,
) -> Option<String> {
    let start = DateTime::parse_from_rfc3339(deadline.due_at.trim()).ok()?;
    let zone = deadline
        .due_on
        .as_ref()
        .map_or(chrono_tz::UTC, |on| on.timezone);
    let times = event_times(deadline, start, policy);
    let clocks = Clocks::alone(zone);
    let Some((from, until)) = times.window else {
        return Some(timed_description(
            deadline,
            project_code,
            base_url,
            document,
            &times,
            clocks,
        ));
    };
    let time = |at: DateTime<chrono::FixedOffset>| {
        let local = at.with_timezone(&zone);
        if local.date_naive() == start.with_timezone(&zone).date_naive() {
            readable_time(local.time())
        } else {
            readable_instant(at, Some(zone))
        }
    };
    let mut description = event_description(deadline, project_code, base_url, document, clocks);
    push_line(
        &mut description,
        &format!(
            "Starts {}. Busy from {} until {}.",
            readable_instant(start, Some(zone)),
            time(from),
            time(until)
        ),
    );
    Some(description)
}

/// The summary the ICS feed renders: the title, or the fallback by calendar
/// role and authority kind, prefixed by the Project code.
#[must_use]
pub fn event_summary(deadline: &Deadline, project_code: &str) -> String {
    model::project_deadlines::calendar_summary(
        project_code,
        deadline.title.as_deref().unwrap_or_default(),
        &deadline.calendar_role,
        &deadline.authority_kind,
        deadline
            .category
            .as_deref()
            .and_then(|value| value.parse().ok()),
        &deadline.status,
    )
}

/// The description Google Calendar renders; see
/// [`model::project_deadlines::EventDetails::description`].
#[must_use]
pub fn event_description(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    document: Option<&str>,
    clocks: Clocks,
) -> String {
    event_details(
        deadline,
        project_code,
        base_url,
        document,
        clocks,
        |details| {
            let mut description = details.description();
            if let Some(link) = hearing_page_url(deadline, base_url) {
                push_line(&mut description, &format!("Hearing: {link}"));
            }
            description
        },
    )
}

fn hearing_page_url(deadline: &Deadline, base_url: Option<&str>) -> Option<String> {
    if !deadline.is_court_hearing() || deadline.due_on.is_some() {
        return None;
    }
    let origin = calendar_origin(base_url)?;
    Some(format!(
        "{origin}{}",
        model::hearing_coverage::hearing_href(deadline.id)
    ))
}

/// Borrow a stored row as the shared event details. `document` is the source document's path in the matter folder;
/// without it the event names no source document, never a bare id.
pub fn event_details<T>(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    document: Option<&str>,
    clocks: Clocks,
    render: impl FnOnce(&EventDetails<'_>) -> T,
) -> T {
    let document = document.filter(|_| deadline.source_document_id.is_some());
    let origin = calendar_origin(base_url);
    let due_at = DateTime::parse_from_rfc3339(deadline.due_at.trim()).unwrap_or_default();
    render(&EventDetails {
        project_code,
        title: deadline.title.as_deref(),
        authority_kind: &deadline.authority_kind,
        authority: &deadline.authority,
        due_at,
        due_on: deadline.due_on.as_ref(),
        clocks,
        notes: deadline.description.as_deref(),
        source_document: document,
        origin: origin.as_deref(),
    })
}

fn calendar_origin(base: Option<&str>) -> Option<String> {
    let base = base?.trim();
    let url = if base.contains("://") {
        url::Url::parse(base)
    } else {
        url::Url::parse(&format!("https://{base}"))
    }
    .ok()?;
    (matches!(url.scheme(), "https" | "http") && url.has_host())
        .then(|| url.origin().ascii_serialization())
}

fn push_line(description: &mut String, line: &str) {
    if !description.is_empty() {
        description.push('\n');
    }
    description.push_str(line);
}

/// The row's sequence, with the ICS's fallback for rows written before
/// sequences were recorded: the updated instant, else the first write.
fn event_sequence(deadline: &Deadline) -> Result<i32, MirrorError> {
    let fallback = || {
        DateTime::parse_from_rfc3339(&deadline.updated_at)
            .map_or(0, |updated| updated.timestamp().max(0))
    };
    let sequence = deadline.calendar_sequence.unwrap_or_else(fallback);
    i32::try_from(sequence).map_err(|_| {
        MirrorError::InvalidDeadline(
            deadline.id,
            format!("calendar_sequence {sequence} is outside the RFC 5545 integer range"),
        )
    })
}

/// An open Deadline's popup reminders: the ones a lawyer chose, exactly; otherwise its kind's defaults with its
/// explicit internal lead. A completed or cancelled Deadline reminds no one.
fn reminder_minutes(deadline: &Deadline, chosen: Option<&[i64]>) -> Result<Vec<i64>, MirrorError> {
    if deadline.status != project_deadlines::STATUS_OPEN {
        return Ok(Vec::new());
    }
    if let Some(chosen) = chosen {
        return Ok(chosen.to_vec());
    }
    model::project_deadlines::default_reminders(
        &deadline.status,
        deadline.category.as_deref().and_then(|s| s.parse().ok()),
        &deadline.authority_kind,
        deadline.internal_lead_days,
    )
    .ok_or_else(|| {
        MirrorError::InvalidDeadline(
            deadline.id,
            format!(
                "internal_lead_days {} is too large for a reminder",
                deadline.internal_lead_days.unwrap_or_default()
            ),
        )
    })
}

/// The sha256 over the row content an event renders, hex-encoded. The
/// reconcile compares it against the recorded sha to tell drift from a
/// stale cache.
#[must_use]
pub fn body_sha(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    document: Option<&str>,
    zone: Tz,
) -> String {
    body_sha_with_policy(
        deadline,
        project_code,
        base_url,
        SchedulingPolicy::default(),
        None,
        document,
        zone,
    )
}

fn body_sha_with_policy(
    deadline: &Deadline,
    project_code: &str,
    base_url: Option<&str>,
    policy: SchedulingPolicy,
    chosen: Option<&[i64]>,
    document: Option<&str>,
    zone: Tz,
) -> String {
    let mut payload = serde_json::json!({
        "title": deadline.title,
        "description": deadline.description,
        "due_at": deadline.due_at,
        "authority_kind": deadline.authority_kind,
        "authority": deadline.authority,
        "calendar_role": deadline.calendar_role,
        "category": deadline.category,
        "status": deadline.status,
        "source_document_id": deadline.source_document_id.map(|id| id.to_string()),
        "internal_lead_days": deadline.internal_lead_days,
        "project_code": project_code,
        "base_url": calendar_origin(base_url),
        "source_document": document,
        // Every time names its governing zone with New York's time beside it: every event rewrites once.
        "description_template": 3,
        "zone": zone,
    });
    if let Some(link) = hearing_page_url(deadline, base_url) {
        payload["hearing_page"] = serde_json::json!(link);
    }
    // Reformatting a title alone must not trigger a full rewrite of existing Google events.
    if let Some(date) = &deadline.due_on {
        payload["due_on"] = serde_json::json!(date);
    }
    if let Some(hearing) = &deadline.hearing {
        payload["hearing"] = serde_json::json!(hearing);
    }
    // Open timed Deadlines hold Busy time; the key rewrites events mirrored while they showed as Free.
    if deadline.due_on.is_none() && deadline.status == project_deadlines::STATUS_OPEN {
        payload["busy"] = serde_json::json!(true);
    }
    if deadline.status == project_deadlines::STATUS_OPEN {
        payload["deadline_buffer_minutes"] = serde_json::json!(policy);
    }
    // The kind's color (2026-12-05 scheme): recoloring rewrites each event once, so Google matches the portal.
    payload["color"] = serde_json::json!(category_color(
        deadline.category.as_deref(),
        &deadline.authority_kind
    ));
    // The reminders the event carries (2026-12-05: per-kind defaults, or the lawyer's own), so a change rewrites it.
    payload["reminders"] =
        serde_json::json!(reminder_minutes(deadline, chosen).unwrap_or_default());
    let digest = Sha256::digest(payload.to_string().as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
pub(crate) mod fault_tests;

#[cfg(test)]
mod tests {
    use super::{
        body_sha, category_color, deadline_event, event_sequence, event_summary, reconcile,
        report_line, ItemKind, MirrorOutcome, BODY_SHA_KEY, DEADLINE_ID_KEY, MARKER_KEY,
        MARKER_VALUE,
    };
    use crate::application_store::ApplicationStore;
    use crate::project_deadlines::{self, NewDeadline};
    use crate::projects::FIRM_CLOCK;
    use chrono::{DateTime, TimeZone};
    use cloud::calendar::{CalendarService, FakeCalendar};
    use model::project_deadlines::Clocks;
    use uuid::Uuid;

    fn sample(project_id: Uuid) -> NewDeadline {
        NewDeadline {
            project_id,
            title: Some("Answering brief due".into()),
            description: None,
            hearing: None,
            effort_minutes: None,
            due_on: None,
            due_at: "2026-11-02T17:00:00-08:00".into(),
            authority_kind: "court_order".into(),
            authority: "Order setting briefing".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: None,
            calendar_role: "firm".into(),
            category: Some("court".into()),
            internal_lead_days: Some(7),
            client_lead_days: None,
            replay_key: None,
            filing: None,
        }
    }

    fn internal_task(project_id: Uuid) -> NewDeadline {
        NewDeadline {
            title: Some("Review the intake checklist".into()),
            authority_kind: "internal".into(),
            authority: "Matter work plan".into(),
            category: Some("internal".into()),
            ..sample(project_id)
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn shared_deadlines_reconcile_the_project_roster_without_duplicate_events() {
        use crate::firms::{self, FirmMembership, NewPersonFirmRole};
        use crate::participation::{
            add_participant, remove_participant, AddParticipantCommand, DriActor, DriRequest,
        };
        use crate::persons::{self, NewPerson, Role};

        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (project_id, firm_id) = crate::test_support::seed_calendar_project().await;
            firms::set_calendar_owner(&db, Role::Owner, None, firm_id, cloud::calendar::FAKE_CALENDAR_OWNER).await.unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let other: Uuid = sqlx::query_scalar("INSERT INTO project (code, name, status, brand, entity_id, firm_id)
                SELECT 'another-calendar', 'Another calendar', 'open', brand, entity_id, firm_id FROM project WHERE id=$1 RETURNING id")
                .bind(project_id).fetch_one(pg.pool()).await.unwrap();
            super::project_calendar::set_invite_participants(&pg, project_id, true).await.unwrap();
            let mut departing = Uuid::nil();
            let mut joining = Uuid::nil();
            for (name, role, membership, confirmed, projects) in [
                ("lawyer", Role::Lawyer, Some(FirmMembership::Lawyer), true, vec![project_id, other]),
                ("clerk", Role::Clerk, Some(FirmMembership::Clerk), true, vec![project_id]),
                ("admin", Role::Admin, Some(FirmMembership::Admin), true, vec![project_id]),
                ("owner", Role::Owner, Some(FirmMembership::Admin), true, vec![project_id]),
                ("unconfirmed", Role::Lawyer, Some(FirmMembership::Lawyer), false, vec![project_id]),
                ("client", Role::Client, None, true, vec![project_id]),
                ("unassigned", Role::Lawyer, Some(FirmMembership::Lawyer), true, vec![]),
                ("elsewhere", Role::Lawyer, Some(FirmMembership::Lawyer), true, vec![other]),
            ] {
                let person = persons::create(&db, &NewPerson::with_role(name, format!("{name}@calendar.test"), role)).await.unwrap();
                if name == "unconfirmed" { joining = person.id; }
                if confirmed { persons::set_email_confirmed(&db, person.id, true).await.unwrap(); }
                if let Some(membership) = membership {
                    firms::add_membership(&db, &NewPersonFirmRole { person_id: person.id, firm_id, membership, is_dri: false }).await.unwrap();
                }
                for id in projects {
                    let dri = match name {
                        "lawyer" => DriRequest::Designate(crate::projects::DriSide::Lawyer),
                        "client" => DriRequest::Designate(crate::projects::DriSide::Client),
                        _ => DriRequest::Unchanged,
                    };
                    let assignment = add_participant(&db, &AddParticipantCommand { project_id: id, person_id: person.id, dri, actor: DriActor::System }).await.unwrap();
                    if name == "admin" { departing = assignment.id; }
                }
            }

            let appearance = NewDeadline {
                due_at: "2099-11-02T17:00:00-08:00".into(),
                title: Some("Synthetic private title".into()),
                description: Some("Synthetic private note".into()),
                category: Some("call".into()),
                ..internal_task(project_id)
            };
            let row = project_deadlines::create(&db, &appearance).await.unwrap();
            let civil_date = model::project_deadlines::DueOn {
                date: "2099-11-03".parse().unwrap(), timezone: chrono_tz::UTC, cutoff: None,
            };
            let all_day = previously_published(&db, &NewDeadline {
                due_at: civil_date.instant().unwrap().to_rfc3339(),
                due_on: Some(civil_date),
                ..sample(project_id)
            }).await;
            let other_row = project_deadlines::create(&db, &NewDeadline { project_id: other, ..appearance }).await.unwrap();
            let calendar = FakeCalendar::default();
            super::project_calendar::ensure(&db, project_id, &calendar).await.unwrap();
            let first_id = super::find_project(&db, project_id).await.unwrap().calendar_id.unwrap();
            let base = Some("https://firm.example.test");
            let project = super::find_project(&db, project_id).await.unwrap();
            let without_guests = deadline_event(&all_day, &project.code, base, FIRM_CLOCK).unwrap();
            let previous = calendar.insert_event(&first_id, &without_guests).await.unwrap();

            let sync = |id| reconcile(&db, &calendar, id, base, false);
            assert_eq!(sync(project_id).await.unwrap().upserted.len(), 2);
            assert_eq!(sync(other).await.unwrap().upserted, [other_row.id]);
            let second_id = super::find_project(&db, other).await.unwrap().calendar_id.unwrap();
            let saved = |calendar_id, id: Uuid| calendar.events(calendar_id).into_iter()
                .find(|event| event.private_properties.get(DEADLINE_ID_KEY) == Some(&id.to_string())).unwrap();
            let guests = |event: &cloud::calendar::StoredEvent| event.private_properties.iter()
                .filter(|(key, _)| key.starts_with("nv_invited_")).map(|(_, email)| email.clone())
                .collect::<std::collections::BTreeSet<_>>();
            let before = saved(&first_id, row.id);
            assert_eq!(guests(&before), ["admin", "clerk", "lawyer", "owner"].map(|name| format!("{name}@calendar.test")).into());
            let all_day_event = saved(&first_id, all_day.id);
            assert_eq!(all_day_event.id, previous.id);
            assert_eq!(guests(&all_day_event), guests(&before));
            let events = calendar.events_in_window(
                &first_id,
                DateTime::parse_from_rfc3339("2099-11-01T00:00:00Z").unwrap(),
                DateTime::parse_from_rfc3339("2099-11-04T00:00:00Z").unwrap(),
            ).await.unwrap();
            let all_day_entry = events.iter().find(|event| event.id == all_day_event.id).unwrap();
            assert_eq!(all_day_entry.transparency.as_deref(), Some("transparent"));
            // Guests are firm members on the matter, so the invitation carries the deadline's own title.
            assert!(all_day_entry.summary.as_deref().unwrap().contains("Answering brief due"));
            assert!(guests(&saved(&second_id, other_row.id)).is_empty());
            assert_eq!(sync(project_id).await.unwrap().in_sync, 2);

            remove_participant(&db, project_id, departing, DriActor::System).await.unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar).await.unwrap();
            assert!(!guests(&saved(&first_id, row.id)).contains("admin@calendar.test"));
            assert_eq!(sync(project_id).await.unwrap().in_sync, 2);
            assert!(!guests(&saved(&first_id, all_day.id)).contains("admin@calendar.test"));

            persons::set_email_confirmed(&db, joining, true).await.unwrap();
            let preview = reconcile(&db, &calendar, project_id, Some("https://firm.example.test"), true).await.unwrap();
            assert_eq!(preview.upserted.len(), 2);
            assert!(!guests(&saved(&first_id, all_day.id)).contains("unconfirmed@calendar.test"));
            assert_eq!(sync(project_id).await.unwrap().upserted.len(), 2);
            let updated_all_day = saved(&first_id, all_day.id);
            assert_eq!(updated_all_day.id, all_day_event.id);
            assert!(guests(&updated_all_day).contains("unconfirmed@calendar.test"));
            assert_eq!(sync(project_id).await.unwrap().in_sync, 2);

            let lawyer: Uuid = sqlx::query_scalar("SELECT id FROM person WHERE email=$1")
                .bind("lawyer@calendar.test").fetch_one(pg.pool()).await.unwrap();
            let direct = deadline_event(&row, &project.code, base, FIRM_CLOCK).unwrap();
            let mut direct = direct;
            direct.private_properties.clear();
            let mut past = direct.clone();
            past.start = "2001-11-01T10:00:00Z".parse().unwrap();
            past.set_project_guests([("old", "old@calendar.test")]);
            calendar.put_event(&first_id, "past", past);
            calendar.put_event(&first_id, "direct", direct.clone());
            calendar.put_event(&second_id, "direct", direct.clone());
            calendar.put_event(&first_id, "lawyer-only", direct.clone());
            calendar.put_event(&first_id, "no-guests", direct);
            for (event, participants) in [("lawyer-only",vec![lawyer]),("no-guests",vec![])] {
                super::project_calendar::set_guest_override(&pg, &project, event, Some(&participants)).await.unwrap();
            }
            for id in [project_id, other, project_id] {
                super::project_calendar::sync_membership(&db,id,&calendar).await.unwrap();
            }
            let direct_guests = |cal: &str, id: &str| guests(&calendar.events(cal).into_iter().find(|e| e.id == id).unwrap());
            assert_eq!(direct_guests(&first_id,"direct"), guests(&updated_all_day));
            assert!(direct_guests(&second_id,"direct").is_empty());
            assert_eq!(direct_guests(&first_id,"past"), ["old@calendar.test".into()].into());
            assert_eq!(direct_guests(&first_id,"lawyer-only"), ["lawyer@calendar.test".into()].into());
            assert!(direct_guests(&first_id,"no-guests").is_empty());
            let booking_calendar = calendar.create_calendar("Availability", "UTC").await.unwrap().id;
            for source in [&first_id, &second_id] {
                let busy = calendar.events_in_window(source,
                    DateTime::parse_from_rfc3339("2099-11-02T00:00:00-08:00").unwrap(),
                    DateTime::parse_from_rfc3339("2099-11-04T00:00:00-08:00").unwrap()).await.unwrap();
                assert_eq!(crate::attorney_calendars::booking::reconcile(&calendar, &booking_calendar, busy, true).await.unwrap(), 1);
                assert_eq!(calendar.events(&booking_calendar).len(), 1);
            }
            super::project_calendar::set_invite_participants(&pg, project_id, false).await.unwrap();
            super::project_calendar::sync_membership(&db,project_id,&calendar).await.unwrap();
            assert!(direct_guests(&first_id,"direct").is_empty());
            assert_eq!(direct_guests(&first_id,"lawyer-only"), ["lawyer@calendar.test".into()].into());

            project_deadlines::update(&db, project_id, row.id, &project_deadlines::DeadlinePatch {
                due_at: Some("2099-11-09T17:00:00-08:00".into()), ..Default::default()
            }).await.unwrap();
            assert_eq!(sync(project_id).await.unwrap().upserted, [row.id]);
            let moved = saved(&first_id, row.id);
            assert_eq!(moved.id, before.id);
            assert!(!guests(&moved).contains("admin@calendar.test"));
            project_deadlines::cancel(&db, project_id, row.id).await.unwrap();
            assert_eq!(sync(project_id).await.unwrap().deleted, [before.id]);
            super::project_calendar::set_guest_override(&pg, &project, &all_day_event.id, Some(&[lawyer])).await.unwrap();
            assert_eq!(sync(project_id).await.unwrap().upserted, [all_day.id]);
            super::project_calendar::sync_membership(&db, project_id, &calendar).await.unwrap();
            let overridden = saved(&first_id, all_day.id);
            assert_eq!(overridden.id, all_day_event.id);
            assert_eq!(guests(&overridden), ["lawyer@calendar.test".into()].into());
            super::project_calendar::set_guest_override(&pg, &project, &all_day_event.id, None).await.unwrap();
            assert_eq!(sync(project_id).await.unwrap().upserted, [all_day.id]);
            assert!(guests(&saved(&first_id, all_day.id)).is_empty());

        }).await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn an_assigned_guest_who_becomes_ineligible_stays_on_an_open_deadline() {
        use crate::firms::{self, FirmEdit, FirmMembership, NewPersonFirmRole};
        use crate::participation::{
            add_participant, remove_participant, AddParticipantCommand, DriActor, DriRequest,
        };
        use crate::persons::{self, NewPerson, Role};

        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (project_id, firm_id) = crate::test_support::seed_calendar_project().await;
            firms::set_calendar_owner(
                &db,
                Role::Owner,
                None,
                firm_id,
                cloud::calendar::FAKE_CALENDAR_OWNER,
            )
            .await
            .unwrap();
            let lawyer = persons::create(
                &db,
                &NewPerson::with_role("dri", "lawyer@firm-b.test", Role::Lawyer),
            )
            .await
            .unwrap();
            persons::set_email_confirmed(&db, lawyer.id, true)
                .await
                .unwrap();
            firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: lawyer.id,
                    firm_id,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            let assignment = add_participant(
                &db,
                &AddParticipantCommand {
                    project_id,
                    person_id: lawyer.id,
                    dri: DriRequest::Unchanged,
                    actor: DriActor::System,
                },
            )
            .await
            .unwrap();
            firms::update(
                &db,
                Role::Owner,
                None,
                firm_id,
                &FirmEdit {
                    approved_email_domain: Some("firm-b.test".into()),
                    ..FirmEdit::default()
                },
            )
            .await
            .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            super::project_calendar::set_invite_participants(&pg, project_id, true)
                .await
                .unwrap();
            let hearing = previously_published(
                &db,
                &NewDeadline {
                    due_at: "2099-11-02T17:00:00-08:00".into(),
                    title: Some("Hearing".into()),
                    ..sample(project_id)
                },
            )
            .await;
            let calendar = FakeCalendar::default();
            super::project_calendar::ensure(&db, project_id, &calendar)
                .await
                .unwrap();
            let calendar_id = super::find_project(&db, project_id)
                .await
                .unwrap()
                .calendar_id
                .unwrap();
            reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap();
            let guests = |event: &cloud::calendar::StoredEvent| {
                event
                    .private_properties
                    .iter()
                    .filter(|(key, _)| key.starts_with("nv_invited_"))
                    .map(|(_, email)| email.clone())
                    .collect::<std::collections::BTreeSet<_>>()
            };
            let saved = || {
                calendar
                    .events(&calendar_id)
                    .into_iter()
                    .find(|event| {
                        event.private_properties.get(DEADLINE_ID_KEY)
                            == Some(&hearing.id.to_string())
                    })
                    .unwrap()
            };
            assert!(guests(&saved()).contains("lawyer@firm-b.test"));

            sqlx::query("UPDATE person SET email = $2, email_confirmed = false WHERE id = $1")
                .bind(lawyer.id)
                .bind("lawyer@calendar.test")
                .execute(pg.pool())
                .await
                .unwrap();
            let report = reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap();
            assert!(
                guests(&saved()).contains("lawyer@firm-b.test"),
                "open hearing guests: {:?}",
                guests(&saved())
            );
            assert!(
                report
                    .failures
                    .iter()
                    .any(|line| line.contains("unverified_address")
                        || line.contains("outside_firm_workspace")),
                "{:?}",
                report.failures
            );

            sqlx::query("UPDATE person SET email = $2, email_confirmed = true WHERE id = $1")
                .bind(lawyer.id)
                .bind("lawyer@calendar.test")
                .execute(pg.pool())
                .await
                .unwrap();
            reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap();
            assert!(guests(&saved()).contains("lawyer@calendar.test"));

            sqlx::query("UPDATE person SET email = $2, email_confirmed = true WHERE id = $1")
                .bind(lawyer.id)
                .bind("lawyer@other.test")
                .execute(pg.pool())
                .await
                .unwrap();
            reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap();
            assert!(
                guests(&saved()).contains("lawyer@calendar.test")
                    || guests(&saved()).contains("lawyer@other.test"),
                "ineligible assigned guest stays: {:?}",
                guests(&saved())
            );

            remove_participant(&db, project_id, assignment.id, DriActor::System)
                .await
                .unwrap();
            reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            super::project_calendar::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap();
            assert!(guests(&saved()).is_empty(), "{:?}", guests(&saved()));
        })
        .await;
    }

    /// A court date published before the review gate was introduced.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_person_who_wants_every_matter_event_gets_calls_deadlines_and_tasks_in_full() {
        use crate::firms::{self, FirmMembership, NewPersonFirmRole};
        use crate::participation::{add_participant, AddParticipantCommand, DriActor, DriRequest};
        use crate::persons::{self, NewPerson, Role};

        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (project_id, firm_id) = crate::test_support::seed_calendar_project().await;
            firms::set_calendar_owner(
                &db,
                Role::Owner,
                None,
                firm_id,
                cloud::calendar::FAKE_CALENDAR_OWNER,
            )
            .await
            .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let mut people = std::collections::BTreeMap::new();
            for name in ["wants", "declines"] {
                let person = persons::create(
                    &db,
                    &NewPerson::with_role(name, format!("{name}@calendar.test"), Role::Lawyer),
                )
                .await
                .unwrap();
                persons::set_email_confirmed(&db, person.id, true)
                    .await
                    .unwrap();
                firms::add_membership(
                    &db,
                    &NewPersonFirmRole {
                        person_id: person.id,
                        firm_id,
                        membership: FirmMembership::Lawyer,
                        is_dri: false,
                    },
                )
                .await
                .unwrap();
                add_participant(
                    &db,
                    &AddParticipantCommand {
                        project_id,
                        person_id: person.id,
                        dri: DriRequest::Unchanged,
                        actor: DriActor::System,
                    },
                )
                .await
                .unwrap();
                people.insert(name, person.id);
            }
            super::project_calendar::set_matter_invites(&pg, people["wants"], true)
                .await
                .unwrap();
            assert!(
                super::project_calendar::matter_invites(&pg, people["wants"])
                    .await
                    .unwrap()
            );
            assert!(
                !super::project_calendar::matter_invites(&pg, people["declines"])
                    .await
                    .unwrap()
            );
            assert_eq!(
                super::project_calendar::open_calendar_matters(&pg, people["wants"])
                    .await
                    .unwrap(),
                Vec::<Uuid>::new(),
                "no calendar recorded yet"
            );

            let call = project_deadlines::create(
                &db,
                &NewDeadline {
                    due_at: "2099-11-02T17:00:00-08:00".into(),
                    title: Some("Status call".into()),
                    category: Some("call".into()),
                    ..internal_task(project_id)
                },
            )
            .await
            .unwrap();
            assert!(call.due_on.is_none(), "a call keeps its time");
            let civil_date = model::project_deadlines::DueOn {
                date: "2099-11-03".parse().unwrap(),
                timezone: chrono_tz::UTC,
                cutoff: None,
            };
            let all_day = previously_published(
                &db,
                &NewDeadline {
                    due_at: civil_date.instant().unwrap().to_rfc3339(),
                    due_on: Some(civil_date),
                    ..sample(project_id)
                },
            )
            .await;
            assert!(all_day.due_on.is_some());
            let task = crate::tasks::create(
                &pg,
                project_id,
                people["declines"],
                &crate::tasks::NewProjectTask {
                    title: "Draft the reply outline".into(),
                    body: None,
                    assignee_id: None,
                    due_on: "2099-11-04".parse().ok(),
                    filing: None,
                },
            )
            .await
            .unwrap();

            let calendar = FakeCalendar::default();
            super::project_calendar::ensure(&db, project_id, &calendar)
                .await
                .unwrap();
            let calendar_id = super::find_project(&db, project_id)
                .await
                .unwrap()
                .calendar_id
                .unwrap();
            assert_eq!(
                super::project_calendar::open_calendar_matters(&pg, people["wants"])
                    .await
                    .unwrap(),
                [project_id]
            );
            let report = reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(report.upserted.len(), 2, "{report:?}");
            assert_eq!(report.tasks.upserted, 1, "{report:?}");
            let event = |key: &str, id: Uuid| {
                calendar
                    .events(&calendar_id)
                    .into_iter()
                    .find(|event| event.private_properties.get(key) == Some(&id.to_string()))
                    .unwrap()
            };
            let guests = |key: &str, id: Uuid| {
                event(key, id)
                    .private_properties
                    .into_iter()
                    .filter(|(key, _)| key.starts_with("nv_invited_"))
                    .map(|(_, email)| email)
                    .collect::<Vec<_>>()
            };
            let task_key = crate::task_calendar::TASK_ID_KEY;
            for (key, id) in [
                (DEADLINE_ID_KEY, call.id),
                (DEADLINE_ID_KEY, all_day.id),
                (task_key, task.id),
            ] {
                assert_eq!(guests(key, id), ["wants@calendar.test"], "{key} {id}");
            }
            // An invited event carries the full details, not a redacted stand-in.
            let rendered = calendar
                .events_in_window(
                    &calendar_id,
                    DateTime::parse_from_rfc3339("2099-11-02T00:00:00Z").unwrap(),
                    DateTime::parse_from_rfc3339("2099-11-04T00:00:00Z").unwrap(),
                )
                .await
                .unwrap();
            let call_event = rendered
                .iter()
                .find(|entry| entry.id == event(DEADLINE_ID_KEY, call.id).id)
                .unwrap();
            assert!(
                call_event
                    .summary
                    .as_deref()
                    .unwrap()
                    .contains("Status call"),
                "{call_event:?}"
            );
            // A second pass changes nothing.
            let again = reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            assert_eq!(
                (again.upserted.len(), again.tasks.upserted),
                (0, 0),
                "{again:?}"
            );

            // Turning it off takes them off the next pass.
            super::project_calendar::set_matter_invites(&pg, people["wants"], false)
                .await
                .unwrap();
            reconcile(
                &db,
                &calendar,
                project_id,
                Some("https://firm.example.test"),
                false,
            )
            .await
            .unwrap();
            for (key, id) in [
                (DEADLINE_ID_KEY, call.id),
                (DEADLINE_ID_KEY, all_day.id),
                (task_key, task.id),
            ] {
                assert!(guests(key, id).is_empty(), "{key} {id}");
            }
        })
        .await;
    }

    async fn previously_published(
        db: &ApplicationStore,
        input: &NewDeadline,
    ) -> project_deadlines::Deadline {
        let row = project_deadlines::create(db, input).await.unwrap();
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        sqlx::query("UPDATE project_deadlines SET calendar_review_pending=false WHERE id=$1")
            .bind(row.id)
            .execute(pg.pool())
            .await
            .unwrap();
        project_deadlines::find(db, row.project_id, row.id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn with_project(test: impl AsyncFnOnce(&ApplicationStore, Uuid)) {
        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            test(&db, project_id).await;
        })
        .await;
    }

    #[tokio::test]
    async fn mirror_resumes_after_calendar_and_event_writes_with_lost_responses() {
        for count in [0, 1, 3] {
            with_project(async |db, project_id| {
                let calendar = FakeCalendar::default();
                super::ensure_calendar(db, project_id, &calendar)
                    .await
                    .unwrap();
                let recorded = super::find_project(db, project_id)
                    .await
                    .unwrap()
                    .calendar_id
                    .unwrap();
                let sharing = calendar.sharing(&recorded);
                let mut existing_ids = Vec::new();
                for index in 0..count {
                    let mut input = internal_task(project_id);
                    input.title = Some(format!("Synthetic task {index}"));
                    input.due_at = format!("2026-11-02T17:{index:02}:00-08:00");
                    project_deadlines::create(db, &input).await.unwrap();
                    if index == 0 && count > 1 {
                        reconcile(db, &calendar, project_id, None, false)
                            .await
                            .unwrap();
                        existing_ids
                            .extend(calendar.events(&recorded).into_iter().map(|event| event.id));
                    }
                }

                let preview = reconcile(db, &calendar, project_id, None, true)
                    .await
                    .unwrap();
                assert!(!preview.creates_calendar);
                assert_eq!(preview.upserted.len(), count - existing_ids.len());
                assert_eq!(calendar.events(&recorded).len(), existing_ids.len());
                let retry = reconcile(db, &calendar, project_id, None, false)
                    .await
                    .unwrap();
                assert!(retry.failures.is_empty());
                assert_eq!(retry.upserted, preview.upserted);
                let verified = reconcile(db, &calendar, project_id, None, true)
                    .await
                    .unwrap();
                assert!(verified.upserted.is_empty() && verified.deleted.is_empty());
                assert_eq!(verified.in_sync, count);
                let events = calendar.events(&recorded);
                assert_eq!(events.len(), count);
                assert!(existing_ids
                    .iter()
                    .all(|id| events.iter().any(|event| &event.id == id)));
                assert_eq!(calendar.sharing(&recorded), sharing);
                assert_eq!(calendar.created(), 1);
            })
            .await;
        }
    }

    #[tokio::test]
    async fn mirror_roster_returns_only_open_projects_in_directory_order() {
        crate::test_support::with_postgres(async {
            let (seed, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            for (code, name, status) in [
                ("second-project", "Aardvark", "open"),
                ("closed-project", "Closed project", "closed"),
                ("archived-project", "Archived project", "archived"),
            ] {
                sqlx::query(
                    "INSERT INTO project (code, name, status, entity_id)
                     SELECT $1, $2, $3, entity_id FROM project WHERE id = $4",
                )
                .bind(code)
                .bind(name)
                .bind(status)
                .bind(seed)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let rows = super::open_projects().await.unwrap();
            let codes: Vec<_> = rows.iter().map(|(_, code)| code.as_str()).collect();
            assert_eq!(codes, ["second-project", "calendar-test"]);
            assert_eq!(rows[1].0, seed);
        })
        .await;
    }

    #[test]
    fn each_kind_has_its_fixed_color() {
        assert_eq!(category_color(Some("court"), "court_rule"), "11");
        assert_eq!(category_color(Some("court"), "court_order"), "6");
        assert_eq!(category_color(Some("court"), "statute"), "6");
        assert_eq!(category_color(Some("hearing"), "court_order"), "3");
        assert_eq!(category_color(Some("trial_day"), "court_order"), "3");
        assert_eq!(category_color(Some("discovery"), "court_rule"), "10");
        assert_eq!(category_color(Some("deposition"), "court_rule"), "10");
        assert_eq!(category_color(Some("call"), "internal"), "7");
        assert_eq!(category_color(Some("consult"), "contract"), "7");
        assert_eq!(category_color(Some("internal"), "internal"), "8");
        assert_eq!(category_color(Some("tickler"), "internal"), "8");
        assert_eq!(category_color(None, "court_rule"), "11");
        assert_eq!(category_color(None, "internal"), "8");
        let mut labels = std::collections::BTreeSet::new();
        for kind in ItemKind::ALL {
            assert_eq!(ItemKind::from_slug(kind.slug()), Some(kind));
            assert!(
                labels.insert(kind.label()),
                "each filter chip has its own label"
            );
        }
        assert_eq!(ItemKind::from_slug("unknown"), None);
    }

    #[tokio::test]
    async fn a_mirrored_event_carries_its_category_color() {
        with_project(async |db, project_id| {
            let created = project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            let event = deadline_event(&created, "mirror-code", None, FIRM_CLOCK).unwrap();
            // A court-ordered date: Tangerine.
            assert_eq!(event.color_id.as_deref(), Some("6"));

            // A row whose category is cleared still takes its kind from its authority.
            let cleared = project_deadlines::update(
                db,
                project_id,
                created.id,
                &project_deadlines::DeadlinePatch {
                    category: Some(None),
                    ..project_deadlines::DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            let event = deadline_event(&cleared, "mirror-code", None, FIRM_CLOCK).unwrap();
            assert_eq!(event.color_id.as_deref(), Some("6"));
        })
        .await;
    }

    /// A recorded calendar the provider no longer holds is named, never silently recreated, by a dry run or a pass.
    #[tokio::test]
    async fn a_missing_recorded_calendar_is_reported_not_mirrored() {
        with_project(async |db, project_id| {
            previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            calendar.delete(&project.calendar_id.unwrap());
            let planned = reconcile(db, &calendar, project_id, None, true)
                .await
                .unwrap();
            assert_eq!(planned.outcome, MirrorOutcome::RecordedResourceMissing);
            assert!(planned.calendar_problem.is_some());
            assert!(report_line(&planned).starts_with("recorded_resource_missing upserted=0"));
            let applied = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(applied.outcome, MirrorOutcome::RecordedResourceMissing);
            assert!(applied.upserted.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_date_and_title_changed_in_google_are_applied_to_the_deadline() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            assert!(deadline.due_on.is_some(), "a new deadline is all day");
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.clone().unwrap();
            let event = calendar.events(&calendar_id).remove(0);
            let moved = chrono::NaiveDate::from_ymd_opt(2026, 11, 5).unwrap();
            calendar.edit_event(
                &calendar_id,
                &event.id,
                cloud::calendar::EventStart::Date(moved),
                Some(&format!("{}: Opening brief due", project.code)),
            );
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(
                report.upserted,
                vec![deadline.id],
                "Navigator writes its rendering back"
            );
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.due_on.as_ref().map(|on| on.date), Some(moved));
            assert_eq!(
                row.due_on.as_ref().and_then(|on| on.cutoff),
                deadline.due_on.as_ref().and_then(|on| on.cutoff)
            );
            assert_eq!(row.title.as_deref(), Some("Opening brief due"));
            let history = project_deadlines::history(db, deadline.id).await.unwrap();
            assert_eq!(
                history.last().and_then(|e| e.source.as_deref()),
                Some("google"),
                "{history:?}"
            );
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event.can_write() && event.google_edit().is_none());
            assert!(event
                .google_description()
                .is_some_and(|description| description.starts_with("What: Opening brief due")));
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(
                again.upserted.is_empty() && again.failures.is_empty(),
                "{again:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_appointment_moved_in_google_keeps_its_clock_time() {
        with_project(async |db, project_id| {
            let call = NewDeadline {
                due_at: "2099-11-02T17:00:00-08:00".into(),
                category: Some("call".into()),
                ..internal_task(project_id)
            };
            let deadline = previously_published(db, &call).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            let due_at = async || {
                let row = project_deadlines::find(db, project_id, deadline.id).await;
                DateTime::parse_from_rfc3339(&row.unwrap().unwrap().due_at).unwrap()
            };

            // The event may begin ahead of the appointment; a move keeps that lead.
            let shown = match event.in_google().map(|edit| edit.start) {
                Some(cloud::calendar::EventStart::Time(at)) => at,
                other => panic!("an appointment is a timed event: {other:?}"),
            };
            let lead = due_at().await - shown;

            // Dragged to another hour: the appointment follows the event.
            let later = DateTime::parse_from_rfc3339("2099-11-03T09:30:00-08:00").unwrap();
            let start = cloud::calendar::EventStart::Time(later);
            calendar.edit_event(&calendar_id, &event.id, start, None);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(due_at().await, later + lead);

            // Dropped on another day's all-day row: the day moves and the hour stays.
            let day = chrono::NaiveDate::from_ymd_opt(2099, 11, 5).unwrap();
            let start = cloud::calendar::EventStart::Date(day);
            calendar.edit_event(&calendar_id, &event.id, start, None);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(due_at().await, later + lead + chrono::Duration::days(2));
        })
        .await;
    }

    /// The matter's calendar id and its one event, after a first pass.
    async fn first_pass(
        db: &ApplicationStore,
        calendar: &FakeCalendar,
        project_id: Uuid,
    ) -> (String, String, cloud::calendar::StoredEvent) {
        reconcile(db, calendar, project_id, None, false)
            .await
            .unwrap();
        let project = crate::projects::find_by_id(db, project_id)
            .await
            .unwrap()
            .unwrap();
        let calendar_id = project.calendar_id.clone().unwrap();
        let event = calendar.events(&calendar_id).remove(0);
        (project.code, calendar_id, event)
    }

    #[tokio::test]
    async fn notes_edited_in_google_become_the_deadlines_notes() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (code, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            let mut description = event.google_description().unwrap().to_string();
            description.push_str("\nNotes: Call the clerk<br>about the hearing");
            calendar.set_event_description(&calendar_id, &event.id, &description);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                row.description.as_deref(),
                Some("Call the clerk\nabout the hearing")
            );
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event.can_write());
            assert!(event
                .google_description()
                .unwrap()
                .contains("Notes: Call the clerk\nabout the hearing"));
            assert!(event.in_google().unwrap().summary.starts_with(&code));
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(
                again.upserted.is_empty() && again.failures.is_empty(),
                "{again:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_event_written_before_the_baseline_follows_a_later_navigator_change() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            calendar.forget_baseline(&calendar_id, &event.id);
            project_deadlines::update(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    title: Some(Some("Reply brief due".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(report.upserted, vec![deadline.id]);
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event.can_write());
            assert!(event
                .in_google()
                .unwrap()
                .summary
                .ends_with("Reply brief due"));
        })
        .await;
    }

    #[tokio::test]
    async fn an_event_written_before_the_baseline_gives_up_its_date_and_title() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (code, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            calendar.forget_baseline(&calendar_id, &event.id);
            let moved = chrono::NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
            calendar.edit_event(
                &calendar_id,
                &event.id,
                cloud::calendar::EventStart::Date(moved),
                Some(&format!("{code}: Something else")),
            );
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.due_on.as_ref().map(|on| on.date), Some(moved));
            assert_eq!(
                row.title.as_deref(),
                Some("Something else"),
                "a lawyer's title edit holds on an event from before the baseline too"
            );
            assert!(calendar.events(&calendar_id).remove(0).can_write());
        })
        .await;
    }

    #[tokio::test]
    async fn an_event_deleted_in_google_cancels_its_deadline_with_a_note() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            calendar.remove_event(&calendar_id, &event.id);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert!(report.upserted.is_empty(), "the event is not recreated");
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, project_deadlines::STATUS_CANCELLED);
            assert!(
                row.description
                    .as_deref()
                    .is_some_and(|notes| notes.contains("Deleted in Google Calendar on ")),
                "{:?}",
                row.description
            );
            let history = project_deadlines::history(db, deadline.id).await.unwrap();
            assert_eq!(
                history.last().and_then(|e| e.source.as_deref()),
                Some("google")
            );
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(again.failures.is_empty(), "{again:?}");
            assert!(calendar.events(&calendar_id).is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_deadline_changed_after_its_event_was_deleted_gets_a_new_event() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            calendar.remove_event(&calendar_id, &event.id);
            project_deadlines::update(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    title: Some(Some("Opening brief due".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(report.upserted, vec![deadline.id]);
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, project_deadlines::STATUS_OPEN);
            assert_eq!(calendar.events(&calendar_id).len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn a_deadline_saved_before_all_day_dates_becomes_all_day_on_the_next_pass() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let hearing = previously_published(
                db,
                &NewDeadline {
                    title: Some("Status hearing".into()),
                    category: Some("hearing".into()),
                    calendar_role: "hearing".into(),
                    due_at: "2026-11-03T09:00:00-08:00".into(),
                    ..sample(project_id)
                },
            )
            .await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            // As saved before all-day dates: an instant with no civil date, and no recorded history.
            sqlx::query("UPDATE project_deadlines SET due_on=NULL WHERE project_id=$1")
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let timed = previously_published(
                db,
                &NewDeadline {
                    title: Some("Call opposing counsel".into()),
                    ..internal_task(project_id)
                },
            )
            .await;
            sqlx::query(
                "DELETE FROM project_deadline_events WHERE deadline_id IN \
                 (SELECT id FROM project_deadlines WHERE project_id=$1 AND id<>$2)",
            )
            .bind(project_id)
            .bind(timed.id)
            .execute(pg.pool())
            .await
            .unwrap();
            // A lawyer sets this one at a time; it has history, so it stays timed.
            sqlx::query("UPDATE project_deadlines SET due_on=NULL WHERE id=$1")
                .bind(timed.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                row.due_on.as_ref().map(|on| on.date.to_string()).as_deref(),
                Some("2026-11-02")
            );
            assert_eq!(
                chrono::DateTime::parse_from_rfc3339(&row.due_at).unwrap(),
                chrono::DateTime::parse_from_rfc3339(&deadline.due_at).unwrap(),
                "the instant is unchanged"
            );
            let hearing = project_deadlines::find(db, project_id, hearing.id)
                .await
                .unwrap()
                .unwrap();
            assert!(hearing.due_on.is_none(), "an appearance keeps its time");
            let timed = project_deadlines::find(db, project_id, timed.id)
                .await
                .unwrap()
                .unwrap();
            assert!(
                timed.due_on.is_none(),
                "a deadline a lawyer set at a time stays timed"
            );
            // A second pass has nothing left to settle.
            assert!(project_deadlines::settle_saved_all_day(db, project_id)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn reminders_changed_in_google_become_the_deadlines_own() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let calendar_id = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap()
                .calendar_id
                .unwrap();
            let event = calendar.events(&calendar_id).remove(0);
            let written = event.reminders.clone().unwrap();
            assert_eq!(
                event.private_properties.get(crate::reminders::EVENT_KEY),
                Some(&crate::reminders::recorded(&written))
            );
            // A lawyer changes the reminders in Google Calendar: one day and two hours before.
            calendar.set_event_reminders(&calendar_id, &event.id, vec![120, 1_440]);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(
                crate::reminders::for_deadline(deadline.id).await.unwrap(),
                Some(vec![1_440, 120])
            );
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event.can_write());
            assert_eq!(event.reminders, Some(vec![1_440, 120]));
            assert_eq!(
                event.private_properties.get(crate::reminders::EVENT_KEY),
                Some(&"1440,120".to_string())
            );
            // The next pass leaves the event alone.
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.upserted.is_empty() && report.failures.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_fresh_project_inserts_one_event_per_deadline() {
        with_project(async |db, project_id| {
            let first = previously_published(db, &sample(project_id)).await;
            let mut hearing = sample(project_id);
            hearing.title = None;
            hearing.calendar_role = "hearing".into();
            hearing.internal_lead_days = None;
            let second = previously_published(db, &hearing).await;
            let calendar = FakeCalendar::default();
            let report = reconcile(db, &calendar, project_id, Some("https://law.test"), false)
                .await
                .unwrap();
            assert_eq!(report.outcome.slug(), "mirrored");
            assert!(!report.dry_run);
            assert_eq!(report.upserted, vec![first.id, second.id]);
            assert!(report.deleted.is_empty());
            assert_eq!(report.in_sync, 0);
            assert!(report.failures.is_empty());
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.unwrap();
            let events = calendar.events(&calendar_id);
            assert_eq!(events.len(), 2);
            assert!(events
                .iter()
                .all(|event| event.private_properties.get(MARKER_KEY)
                    == Some(&MARKER_VALUE.to_string())));
        })
        .await;
    }

    #[tokio::test]
    async fn a_mirrored_event_names_its_source_document_by_its_matter_folder_path() {
        with_project(async |db, project_id| {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let document: Uuid = sqlx::query_scalar(
                "INSERT INTO asset(project_id,filename,kind,source,storage_key,content_type,byte_size,sha256_hex)
                 VALUES ($1,'synthetic-briefing-order.pdf','court_order','uploaded','synthetic','application/pdf',1,repeat('0',64))
                 RETURNING id",
            )
            .bind(project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let mut ordered = sample(project_id);
            ordered.source_document_id = Some(document);
            previously_published(db, &ordered).await;
            let calendar = FakeCalendar::default();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let events = calendar.events(&project.calendar_id.unwrap());
            assert_eq!(events.len(), 1);
            let description = events[0].google_description().unwrap_or_default();
            assert!(
                description.contains("synthetic-briefing-order.pdf"),
                "{description}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_pending_court_date_neither_creates_an_event_nor_deletes_a_previous_mirror() {
        with_project(async |db, project_id| {
            let row = project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            assert!(row.calendar_review_pending);
            let calendar = FakeCalendar::default();
            for dry_run in [true, false] {
                let report = reconcile(db, &calendar, project_id, None, dry_run)
                    .await
                    .unwrap();
                assert!(
                    report.upserted.is_empty()
                        && report.deleted.is_empty()
                        && report.failures.is_empty()
                );
            }
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.unwrap();
            assert!(calendar.events(&calendar_id).is_empty());
            // Protect an already published provider copy during review even when its source changed.
            let mut prior = deadline_event(&row, &project.code, None, FIRM_CLOCK).unwrap();
            prior.summary = "calendar-test: Previously published court date".into();
            prior
                .private_properties
                .insert(BODY_SHA_KEY.into(), "prior-source-digest".into());
            let previous = calendar.insert_event(&calendar_id, &prior).await.unwrap();
            for dry_run in [true, false] {
                let report = reconcile(db, &calendar, project_id, None, dry_run)
                    .await
                    .unwrap();
                assert!(
                    report.upserted.is_empty()
                        && report.deleted.is_empty()
                        && report.failures.is_empty()
                );
            }
            assert_eq!(calendar.events(&calendar_id), [previous]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_second_pass_finds_everything_in_sync() {
        with_project(async |db, project_id| {
            previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let first = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(first.upserted.len(), 1);
            let second = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(second.outcome.slug(), "mirrored");
            assert!(second.upserted.is_empty());
            assert_eq!(second.in_sync, 1);
            assert!(second.deleted.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn shared_hearing_reuses_the_existing_slot_across_duplicate_deadline_rows() {
        with_project(async |db, project_id| {
            let calendar = FakeCalendar::default();
            super::ensure_calendar(db, project_id, &calendar)
                .await
                .unwrap();
            let project = super::find_project(db, project_id).await.unwrap();
            let target = project.calendar_id.as_deref().unwrap();
            let input = NewDeadline {
                title: Some("Hearing".into()),
                calendar_role: "hearing".into(),
                category: Some("hearing".into()),
                ..sample(project_id)
            };
            let row = previously_published(db, &input).await;
            let expected = super::deadline_event(&row, &project.code, None, FIRM_CLOCK).unwrap();
            assert_eq!(expected.summary, format!("{}: Hearing", project.code));
            let mut manual = expected.clone();
            manual.summary = "Hearing".into();
            manual.description = None;
            manual.private_properties.clear();
            calendar.put_event(target, "original", manual);
            previously_published(db, &input).await;
            for _ in 0..2 {
                let result = reconcile(db, &calendar, project_id, None, false)
                    .await
                    .unwrap();
                assert!(result.failures.is_empty(), "{:?}", result.failures);
                let events = calendar.events(target);
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].id, "original");
                let window = calendar
                    .events_in_window(
                        target,
                        expected.start,
                        expected.start + chrono::Duration::hours(3),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    window[0].summary.as_deref(),
                    Some(expected.summary.as_str())
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn an_edited_row_updates_its_event() {
        with_project(async |db, project_id| {
            let created = project_deadlines::create(db, &internal_task(project_id))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            project_deadlines::update(
                db,
                project_id,
                created.id,
                &project_deadlines::DeadlinePatch {
                    due_at: Some("2026-12-01T09:00:00-08:00".into()),
                    ..project_deadlines::DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(report.upserted, vec![created.id]);
            assert_eq!(report.in_sync, 0);
        })
        .await;
    }

    async fn seed_verified_minute_copy(
        calendar: &FakeCalendar,
        source: &str,
        code: &str,
        row: &project_deadlines::Deadline,
        duplicate: bool,
    ) -> cloud::calendar::StoredEvent {
        use cloud::calendar::EventTiming;

        let stored = calendar
            .events(source)
            .into_iter()
            .find(|event| super::source_id(event) == Some(row.id))
            .unwrap();
        let mut minute = deadline_event(row, code, None, FIRM_CLOCK).unwrap();
        minute.start = DateTime::parse_from_rfc3339(&row.due_at).unwrap();
        minute.timing = EventTiming::BusyUntil(minute.start + chrono::TimeDelta::minutes(1));
        // A historical Navigator write carries its own verified provider baseline.
        let saved = calendar
            .patch_event(source, &stored, &minute)
            .await
            .unwrap();
        assert!(saved.can_write());
        if duplicate {
            let second = calendar.insert_event(source, &minute).await.unwrap();
            assert!(second.can_write());
        }
        saved
    }

    #[tokio::test]
    async fn verified_retired_copies_release_booking_time_and_ambiguous_copies_stay() {
        use crate::attorney_calendars::booking;
        with_project(async |db, project_id| {
            let retired = project_deadlines::create(
                db,
                &NewDeadline {
                    title: Some("Retired one-minute reminder".into()),
                    due_at: "2099-11-03T09:00:00-08:00".into(),
                    ..internal_task(project_id)
                },
            )
            .await
            .unwrap();
            let ambiguous = project_deadlines::create(
                db,
                &NewDeadline {
                    title: Some("Ambiguous reminder".into()),
                    due_at: "2099-11-05T09:00:00-08:00".into(),
                    ..internal_task(project_id)
                },
            )
            .await
            .unwrap();
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = super::find_project(db, project_id).await.unwrap();
            let source = project.calendar_id.as_deref().unwrap();
            let booking_target = calendar.create_calendar("Booking", "UTC").await.unwrap().id;
            let mut retired_event_id = String::new();
            for row in [&retired, &ambiguous] {
                let copy = seed_verified_minute_copy(
                    &calendar,
                    source,
                    &project.code,
                    row,
                    row.id == ambiguous.id,
                )
                .await;
                if row.id == retired.id {
                    retired_event_id = copy.id;
                }
                project_deadlines::cancel(db, project_id, row.id)
                    .await
                    .unwrap();
            }
            let begin = DateTime::parse_from_rfc3339(&retired.due_at).unwrap();
            let end = begin + chrono::TimeDelta::minutes(2);
            let snapshot = || calendar.events_in_window(source, begin, end);
            assert_eq!(
                booking::reconcile(&calendar, &booking_target, snapshot().await.unwrap(), true)
                    .await
                    .unwrap(),
                1
            );
            let preview = reconcile(db, &calendar, project_id, None, true)
                .await
                .unwrap();
            assert_eq!(preview.deleted, [retired_event_id.clone()], "{preview:?}");
            assert_eq!(calendar.events(&booking_target).len(), 1);
            let applied = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(applied.deleted, [retired_event_id]);
            let retained = calendar.events(source);
            assert_eq!(retained.len(), 2);
            assert!(retained
                .iter()
                .all(|event| super::source_id(event) == Some(ambiguous.id)));
            assert_eq!(
                applied
                    .event_review
                    .iter()
                    .filter(|event| event.verification == super::MirrorVerification::Ambiguous)
                    .count(),
                2
            );
            assert_eq!(
                booking::reconcile(&calendar, &booking_target, snapshot().await.unwrap(), true)
                    .await
                    .unwrap(),
                0
            );
            assert!(calendar.events(&booking_target).is_empty());
            let replay = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(replay.upserted.is_empty() && replay.deleted.is_empty());
            assert_eq!(calendar.events(source), retained);
        })
        .await;
    }

    #[tokio::test]
    async fn a_navigator_change_after_a_google_edit_wins_and_manual_meetings_survive() {
        with_project(async |db, project_id| {
            let row = project_deadlines::create(db, &internal_task(project_id))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.as_ref().unwrap();
            let stored = calendar.events(calendar_id).pop().unwrap();
            let mut direct = deadline_event(&row, &project.code, None, FIRM_CLOCK).unwrap();
            direct.private_properties = stored.private_properties.clone();
            direct.description = Some("Recording and attorney notes".into());
            calendar.put_event(calendar_id, &stored.id, direct.clone());
            direct.private_properties.clear();
            direct.summary = "calendar-test: Client call".into();
            calendar.put_event(calendar_id, "manual-call", direct);
            // The lawyer then moves the deadline in Navigator: the later edit, so it wins.
            project_deadlines::update(
                db,
                project_id,
                row.id,
                &project_deadlines::DeadlinePatch {
                    due_at: Some("2026-12-01T09:00:00-08:00".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            for dry_run in [true, false] {
                let report = reconcile(db, &calendar, project_id, None, dry_run)
                    .await
                    .unwrap();
                assert!(report.failures.is_empty(), "{:?}", report.failures);
                assert_eq!(report.upserted, vec![row.id]);
            }
            let saved = project_deadlines::find(db, project_id, row.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                saved.description, row.description,
                "Google's older notes are not applied"
            );
            let event = calendar
                .events(calendar_id)
                .into_iter()
                .find(|event| event.id == stored.id)
                .unwrap();
            assert!(event.can_write());
            assert_ne!(
                event.google_description(),
                Some("Recording and attorney notes")
            );
            // Cancelled in Navigator: the internal task's event goes, and the lawyer's own meeting stays.
            project_deadlines::cancel(db, project_id, row.id)
                .await
                .unwrap();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(report.deleted, vec![stored.id.clone()]);
            let left = calendar.events(calendar_id);
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].id, "manual-call");
            // Navigator removed that event itself, so the next pass does not read it as deleted in Google.
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(again.failures.is_empty(), "{:?}", again.failures);
            let saved = project_deadlines::find(db, project_id, row.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.description, row.description);
        })
        .await;
    }

    #[tokio::test]
    async fn legacy_events_are_settled_when_the_source_changes() {
        with_project(async |db, project_id| {
            let row = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.as_ref().unwrap();
            let id = calendar.events(calendar_id).pop().unwrap().id;
            calendar.put_event(
                calendar_id,
                &id,
                deadline_event(&row, &project.code, None, FIRM_CLOCK).unwrap(),
            );
            let no_change = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(no_change.failures.is_empty() && no_change.upserted.is_empty());
            project_deadlines::cancel(db, project_id, row.id)
                .await
                .unwrap();
            let changed = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(changed.failures.is_empty(), "{:?}", changed.failures);
            assert_eq!(changed.deleted, vec![id]);
            assert!(calendar.events(calendar_id).is_empty());
        })
        .await;
    }

    /// Rule 1: a description the lawyer rewrote in Google Calendar is what the event shows, through later passes and
    /// later Navigator changes to other fields, until the lawyer changes the notes in Navigator.
    #[tokio::test]
    async fn a_description_rewritten_in_google_stays_on_the_event() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            let mine = "Bring the binder.\nConfirm the courtroom the day before.";
            calendar.set_event_description(&calendar_id, &event.id, mine);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let row = project_deadlines::find(db, project_id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.description.as_deref(), Some(mine));
            let shown = || {
                calendar
                    .events(&calendar_id)
                    .remove(0)
                    .google_description()
                    .map(str::to_owned)
            };
            assert_eq!(shown().as_deref(), Some(mine));
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(
                again.upserted.is_empty() && again.failures.is_empty(),
                "{again:?}"
            );
            assert_eq!(shown().as_deref(), Some(mine));
            // A later Navigator change to another field leaves the lawyer's description alone.
            project_deadlines::update_by_lawyer(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    title: Some(Some("Reply brief due".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let retitled = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(retitled.upserted, vec![deadline.id]);
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event
                .in_google()
                .unwrap()
                .summary
                .ends_with("Reply brief due"));
            assert_eq!(event.google_description(), Some(mine));
            // The lawyer then changes the notes in Navigator: the later edit wins.
            project_deadlines::update_by_lawyer(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    description: Some(Some("Binder filed.".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let renoted = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(renoted.failures.is_empty(), "{:?}", renoted.failures);
            let shown = shown().unwrap();
            assert!(shown.contains("Notes: Binder filed."), "{shown}");
            assert!(shown.starts_with("What: Reply brief due"), "{shown}");
        })
        .await;
    }

    /// A hearing at 10 a.m. in Los Angeles, stored in UTC, on a matter whose calendar keeps New York's clock.
    async fn pacific_hearing(
        db: &ApplicationStore,
        project_id: Uuid,
    ) -> project_deadlines::Deadline {
        crate::projects::update_project(
            db,
            project_id,
            &crate::projects::UpdateProjectCommand {
                calendar_timezone: Some("America/New_York".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        crate::cases::open_case(
            db,
            &crate::cases::NewCase {
                project_id,
                caption: "Sample",
                forum: None,
                jurisdiction: Some("CA"),
                docket_number: None,
                judge: None,
                posture: "plaintiff",
            },
        )
        .await
        .unwrap();
        previously_published(
            db,
            &NewDeadline {
                title: Some("Hearing".into()),
                calendar_role: "hearing".into(),
                category: Some("hearing".into()),
                due_at: "2026-12-22T10:00:00-08:00".into(),
                ..sample(project_id)
            },
        )
        .await
    }

    const PACIFIC_TIMES: [&str; 2] = [
        "Due: Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time)",
        "Starts Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time). Busy from 9:30 a.m. until \
         11:30 a.m. Pacific Time (12:30 p.m. until 2:30 p.m. Eastern Time).",
    ];

    #[tokio::test]
    async fn a_hearing_reads_on_its_courts_clock_until_a_lawyer_records_another() {
        with_project(async |db, project_id| {
            let row = pacific_hearing(db, project_id).await;
            assert!(row.due_at.ends_with("+00:00"), "{}", row.due_at);
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            let shown = event.google_description().unwrap();
            for line in PACIFIC_TIMES {
                assert!(shown.lines().any(|own| own == line), "{shown}");
            }
            // Every line Navigator wrote is its own, never a lawyer's note.
            assert_eq!(super::deadline_notes(shown), None);
            let updated = project_deadlines::update_by_lawyer(
                db,
                project_id,
                row.id,
                &project_deadlines::DeadlinePatch {
                    hearing: Some(project_deadlines::Hearing {
                        timezone: Some(chrono_tz::America::Denver),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(updated.due_at, row.due_at);
            assert!(updated.due_on.is_none());
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(report.upserted, vec![row.id], "{:?}", report.failures);
            let after = calendar.events(&calendar_id).remove(0);
            assert!(after
                .google_description()
                .unwrap()
                .contains("at 11 a.m. Mountain Time (1 p.m. Eastern Time)")); // pii-scan: allow (time zone names)
            assert_eq!(
                after.in_google().unwrap().start,
                event.in_google().unwrap().start
            );
        })
        .await;
    }

    /// The event as it stood before times carried New York's beside them.
    async fn write_former_wording(
        db: &ApplicationStore,
        calendar: &FakeCalendar,
        project_id: Uuid,
        row: &project_deadlines::Deadline,
    ) -> (String, String, String) {
        let (code, calendar_id, stored) = first_pass(db, calendar, project_id).await;
        let former = super::former_description(
            row,
            &code,
            None,
            project_deadlines::SchedulingPolicy::default(),
            None,
        )
        .unwrap();
        let mut event = deadline_event(row, &code, None, FIRM_CLOCK).unwrap();
        event.description = Some(former.clone());
        event
            .private_properties
            .insert(BODY_SHA_KEY.into(), "former-digest".into());
        calendar
            .patch_event(&calendar_id, &stored, &event)
            .await
            .unwrap();
        (calendar_id, stored.id, former)
    }

    #[tokio::test]
    async fn an_event_in_the_former_wording_takes_the_new_times_and_keeps_its_notes() {
        for note in [None, Some("Call chambers first.")] {
            with_project(async |db, project_id| {
                let row = pacific_hearing(db, project_id).await;
                let calendar = FakeCalendar::default();
                let (calendar_id, event_id, former) =
                    write_former_wording(db, &calendar, project_id, &row).await;
                assert!(
                    former.ends_with(
                        "Due: Tuesday, December 22, 2026 at 6 p.m. UTC\nStarts Tuesday, December 22, 2026 at 6 p.m. \
                         UTC. Busy from 5:30 p.m. until 7:30 p.m.."
                    ),
                    "{former}"
                );
                if let Some(note) = note {
                    let edited = format!("{former}\n{note}");
                    calendar.set_event_description(&calendar_id, &event_id, &edited);
                }
                let report = reconcile(db, &calendar, project_id, None, false)
                    .await
                    .unwrap();
                assert_eq!(report.upserted, vec![row.id], "{:?}", report.failures);
                let event = calendar.events(&calendar_id).remove(0);
                let shown = event.google_description().unwrap();
                assert!(!shown.contains("UTC"), "{shown}");
                assert_eq!(shown.matches("Starts ").count(), 1, "{shown}");
                assert_eq!(shown.matches("Due: ").count(), 1, "{shown}");
                for line in PACIFIC_TIMES {
                    assert!(shown.lines().any(|own| own == line), "{shown}");
                }
                let saved = project_deadlines::find(db, project_id, row.id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(saved.description.as_deref(), note);
                assert_eq!(saved.due_at, row.due_at);
                let again = reconcile(db, &calendar, project_id, None, false)
                    .await
                    .unwrap();
                assert!(again.upserted.is_empty(), "{again:?}");
            })
            .await;
        }
    }

    /// Rule 1: a lawyer who corrected Navigator's own lines by hand keeps that wording through the change.
    #[tokio::test]
    async fn times_a_lawyer_corrected_by_hand_stay_as_written() {
        with_project(async |db, project_id| {
            let row = pacific_hearing(db, project_id).await;
            let calendar = FakeCalendar::default();
            let (calendar_id, event_id, former) =
                write_former_wording(db, &calendar, project_id, &row).await;
            let mine = former.replace("at 6 p.m. UTC", "at 10 a.m. PT / 1 p.m. ET");
            calendar.set_event_description(&calendar_id, &event_id, &mine);
            for _ in 0..2 {
                let report = reconcile(db, &calendar, project_id, None, false)
                    .await
                    .unwrap();
                assert!(report.failures.is_empty(), "{:?}", report.failures);
                let event = calendar.events(&calendar_id).remove(0);
                assert_eq!(event.google_description(), Some(mine.as_str()));
            }
            let saved = project_deadlines::find(db, project_id, row.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.due_at, row.due_at);
        })
        .await;
    }

    #[test]
    fn a_former_busy_time_past_utc_midnight_names_its_day() {
        let mut row = stored(NewDeadline {
            calendar_role: "hearing".into(),
            category: Some("hearing".into()),
            ..sample(Uuid::now_v7())
        });
        row.due_at = "2026-12-22T23:30:00+00:00".into();
        let policy = project_deadlines::SchedulingPolicy::default();
        let former = super::former_description(&row, "ACME", None, policy, None).unwrap();
        assert!(
            former.ends_with("Busy from 11 p.m. until Wednesday, December 23, 2026 at 1 a.m. UTC."),
            "{former}"
        );
        row.due_at = "not a time".into();
        assert!(super::former_description(&row, "ACME", None, policy, None).is_none());
    }

    #[test]
    fn navigator_recognizes_its_own_time_lines() {
        let new = "Due: Tuesday, December 22, 2026 at 5 p.m. Pacific Time (8 p.m. Eastern Time)\n\
                   Submit by: Tuesday, December 22, 2026 at 4:45 p.m. Pacific Time (7:45 p.m. Eastern Time)";
        for own in [new, PACIFIC_TIMES[0], PACIFIC_TIMES[1]] {
            assert_eq!(super::deadline_notes(own), None);
            assert_eq!(
                super::deadline_notes(&format!("{own}\nBring the binder.")).as_deref(),
                Some("Bring the binder.")
            );
        }
        // A lawyer's own sentence that starts the same way stays a note.
        assert_eq!(
            super::deadline_notes("Starts late if the judge is in trial.").as_deref(),
            Some("Starts late if the judge is in trial.")
        );
    }

    /// A notes-only edit made in Google reads the same as Navigator's rendering of the updated deadline, so the
    /// event keeps following the deadline instead of freezing its old facts.
    #[tokio::test]
    async fn a_notes_only_edit_in_google_keeps_the_event_following_the_deadline() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            let description = event
                .google_description()
                .unwrap()
                .lines()
                .flat_map(|line| {
                    if line.starts_with("Due: ") {
                        vec![line, "Notes: Call chambers first."]
                    } else {
                        vec![line]
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            calendar.set_event_description(&calendar_id, &event.id, &description);
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let event = calendar.events(&calendar_id).remove(0);
            assert!(!event
                .private_properties
                .contains_key(cloud::calendar::KEPT_DESCRIPTION));
            project_deadlines::update_by_lawyer(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    title: Some(Some("Reply brief due".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let shown = calendar.events(&calendar_id).remove(0);
            let shown = shown.google_description().unwrap();
            assert!(shown.starts_with("What: Reply brief due"), "{shown}");
            assert!(shown.contains("Notes: Call chambers first."), "{shown}");
        })
        .await;
    }

    /// Rule 1: a location or color the lawyer set in Google Calendar stays on the event through later passes and
    /// Navigator changes to other fields.
    #[tokio::test]
    async fn a_location_and_color_set_in_google_stay_on_the_event() {
        with_project(async |db, project_id| {
            let deadline = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let (_, calendar_id, event) = first_pass(db, &calendar, project_id).await;
            calendar.set_event_look(
                &calendar_id,
                &event.id,
                Some("Dept. 5, second floor"),
                Some("2"),
            );
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            project_deadlines::update_by_lawyer(
                db,
                project_id,
                deadline.id,
                &project_deadlines::DeadlinePatch {
                    title: Some(Some("Reply brief due".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let retitled = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(retitled.upserted, vec![deadline.id]);
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event
                .in_google()
                .unwrap()
                .summary
                .ends_with("Reply brief due"));
            assert_eq!(event.google_location(), Some("Dept. 5, second floor"));
            assert_eq!(event.google_color(), Some("2"));
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(
                again.upserted.is_empty() && again.failures.is_empty(),
                "{again:?}"
            );
        })
        .await;
    }

    /// Rule 1: an event the lawyer edited is settled whatever its deadline's state. A completed deadline takes the
    /// edit; a cancelled one loses its event. Neither is refused, and the pass reports no failure.
    #[tokio::test]
    async fn edited_events_of_finished_deadlines_are_settled_not_refused() {
        with_project(async |db, project_id| {
            let done = previously_published(db, &sample(project_id)).await;
            let dropped = previously_published(db, &internal_task(project_id)).await;
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let calendar_id = project.calendar_id.clone().unwrap();
            project_deadlines::complete(db, project_id, done.id)
                .await
                .unwrap();
            project_deadlines::cancel(db, project_id, dropped.id)
                .await
                .unwrap();
            for event in calendar.events(&calendar_id) {
                calendar.set_event_description(&calendar_id, &event.id, "Edited by hand.");
            }
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            let left = calendar.events(&calendar_id);
            assert_eq!(left.len(), 1, "the cancelled deadline's event is removed");
            assert_eq!(left[0].google_description(), Some("Edited by hand."));
            let row = project_deadlines::find(db, project_id, done.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.description.as_deref(), Some("Edited by hand."));
            let again = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert!(
                again.failures.is_empty() && again.upserted.is_empty(),
                "{again:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn cancelled_deadlines_converge_before_and_after_publication() {
        with_project(async |db, project_id| {
            let calendar = FakeCalendar::default();
            let open = previously_published(db, &internal_task(project_id)).await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project_deadlines SET due_on = NULL WHERE id = $1")
                .bind(open.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let booking = calendar.create_calendar("Booking", "UTC").await.unwrap().id;
            let early = previously_published(db, &sample(project_id)).await;
            project_deadlines::cancel(db, project_id, early.id)
                .await
                .unwrap();
            for dry_run in [true, false] {
                let pass = reconcile(db, &calendar, project_id, None, dry_run)
                    .await
                    .unwrap();
                assert_eq!(pass.upserted, [open.id]);
            }
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let id = project.calendar_id.unwrap();
            let start = "2026-01-01T00:00:00Z".parse().unwrap();
            let end = "2027-01-01T00:00:00Z".parse().unwrap();
            let sources = calendar.events_in_window(&id, start, end).await.unwrap();
            assert_eq!(
                crate::attorney_calendars::booking::reconcile(&calendar, &booking, sources, true)
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(calendar.events(&booking).len(), 1);
            project_deadlines::cancel(db, project_id, open.id)
                .await
                .unwrap();
            for dry_run in [true, false] {
                let pass = reconcile(db, &calendar, project_id, None, dry_run)
                    .await
                    .unwrap();
                assert!(pass.upserted.is_empty());
                assert_eq!(pass.deleted.len(), 1);
                assert_eq!(pass.event_review[0].deadline_id, Some(open.id));
                assert_eq!(
                    pass.event_review[0].verification,
                    super::MirrorVerification::Verified
                );
            }
            let pass = reconcile(db, &calendar, project_id, None, true)
                .await
                .unwrap();
            assert!(pass.upserted.is_empty() && pass.deleted.is_empty());
            let sources = calendar.events_in_window(&id, start, end).await.unwrap();
            assert!(sources.is_empty());
            assert_eq!(
                crate::attorney_calendars::booking::reconcile(&calendar, &booking, sources, true)
                    .await
                    .unwrap(),
                0
            );
            assert!(calendar.events(&booking).is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_row_deleted_from_the_store_deletes_its_event() {
        with_project(async |db, project_id| {
            let created = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("DELETE FROM project_deadlines WHERE id = $1")
                .bind(created.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(report.deleted.len(), 1);
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            assert!(calendar.events(&project.calendar_id.unwrap()).is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_dry_run_plans_writes_and_writes_nothing() {
        with_project(async |db, project_id| {
            let created = previously_published(db, &sample(project_id)).await;
            let calendar = FakeCalendar::default();
            let report = reconcile(db, &calendar, project_id, None, true)
                .await
                .unwrap();
            assert!(report.dry_run);
            assert!(report.creates_calendar);
            assert_eq!(report.upserted, vec![created.id]);
            assert!(
                calendar.events("").is_empty(),
                "no calendar was created, so no events exist anywhere"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_dry_run_over_an_existing_mirror_plans_the_same_diff() {
        with_project(async |db, project_id| {
            let created = project_deadlines::create(db, &internal_task(project_id))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            project_deadlines::update(
                db,
                project_id,
                created.id,
                &project_deadlines::DeadlinePatch {
                    due_at: Some("2026-12-15T09:00:00-08:00".into()),
                    ..project_deadlines::DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            let report = reconcile(db, &calendar, project_id, None, true)
                .await
                .unwrap();
            assert!(report.dry_run);
            assert!(!report.creates_calendar);
            assert_eq!(report.upserted, vec![created.id]);
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                calendar.events(&project.calendar_id.unwrap()).len(),
                1,
                "the dry run wrote nothing"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_closed_matter_is_skipped_without_writing() {
        with_project(async |db, project_id| {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(report.outcome.slug(), "skipped_closed");
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            assert!(project.calendar_id.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn a_recorded_but_gone_calendar_is_reported_not_replaced() {
        with_project(async |db, project_id| {
            project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            let created = calendar
                .create_calendar("mirror-dead", "UTC")
                .await
                .unwrap();
            crate::projects::set_calendar_id(db, project_id, &created.id)
                .await
                .unwrap();
            calendar.delete(&created.id);
            let report = reconcile(db, &calendar, project_id, None, false)
                .await
                .unwrap();
            assert_eq!(report.outcome.slug(), "recorded_resource_missing");
            assert!(report.upserted.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn calendar_sequence_increments_on_rapid_updates_and_cancellation() {
        with_project(async |db, project_id| {
            let row = project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            assert_eq!(row.calendar_sequence, Some(0));
            for sequence in 1..=3 {
                let patch = project_deadlines::DeadlinePatch {
                    title: Some(Some(format!("Updated deadline {sequence}"))),
                    ..Default::default()
                };
                let updated = project_deadlines::update(db, project_id, row.id, &patch)
                    .await
                    .unwrap();
                assert_eq!(updated.id, row.id);
                assert_eq!(updated.calendar_sequence, Some(sequence));
                let replay = project_deadlines::update(db, project_id, row.id, &patch)
                    .await
                    .unwrap();
                assert_eq!(replay.calendar_sequence, Some(sequence));
            }
            let cancelled = project_deadlines::cancel(db, project_id, row.id)
                .await
                .unwrap();
            assert_eq!(cancelled.id, row.id);
            assert_eq!(cancelled.calendar_sequence, Some(4));
        })
        .await;
    }

    #[tokio::test]
    async fn historical_calendar_versions_never_regress_and_overflow_is_refused() {
        with_project(async |db, project_id| {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let row = project_deadlines::create(db, &sample(project_id)).await.unwrap();
            sqlx::query("UPDATE project_deadlines SET calendar_sequence = NULL, updated_at = '2026-10-26T00:00:00Z' WHERE id = $1")
                .bind(row.id).execute(pg.pool()).await.unwrap();
            let patch = project_deadlines::DeadlinePatch {
                title: Some(Some("Updated historical deadline".into())),
                ..Default::default()
            };
            let updated = project_deadlines::update(db, project_id, row.id, &patch).await.unwrap();
            assert_eq!(updated.calendar_sequence, Some(1_792_972_801));
            sqlx::query("UPDATE project_deadlines SET calendar_sequence = 2147483647 WHERE id = $1")
                .bind(row.id).execute(pg.pool()).await.unwrap();
            assert!(project_deadlines::cancel(db, project_id, row.id).await.is_err());
            assert_eq!(project_deadlines::find(db, project_id, row.id).await.unwrap().unwrap().calendar_sequence, Some(2_147_483_647));
        }).await;
    }

    #[tokio::test]
    async fn the_schema_refuses_sequence_values_beyond_the_i32_range() {
        with_project(async |db, project_id| {
            let created = project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let rejected = sqlx::query(
                "UPDATE project_deadlines SET calendar_sequence = 3000000000 WHERE id = $1",
            )
            .bind(created.id)
            .execute(pg.pool())
            .await;
            assert!(rejected.is_err(), "the schema must cap calendar_sequence");
        })
        .await;
    }

    #[test]
    fn event_sequence_refuses_values_outside_the_rfc5545_range() {
        let mut over = stored(sample(Uuid::nil()));
        over.calendar_sequence = Some(3_000_000_000);
        let refused = event_sequence(&over).unwrap_err().to_string();
        assert!(refused.contains("outside the RFC 5545 integer range"));
        let mut at_cap = stored(sample(Uuid::nil()));
        at_cap.calendar_sequence = Some(2_147_483_647);
        assert_eq!(event_sequence(&at_cap).unwrap(), 2_147_483_647);
    }

    #[tokio::test]
    async fn the_summary_fallback_matches_the_ics_feed() {
        with_project(async |db, project_id| {
            let project = crate::projects::find_by_id(db, project_id)
                .await
                .unwrap()
                .unwrap();
            let titled = project_deadlines::create(db, &sample(project.id))
                .await
                .unwrap();
            assert_eq!(
                event_summary(&titled, &project.code),
                format!("{}: Answering brief due", project.code)
            );
            let mut hearing = sample(project.id);
            hearing.title = None;
            hearing.calendar_role = "hearing".into();
            let hearing = project_deadlines::create(db, &hearing).await.unwrap();
            assert_eq!(
                event_summary(&hearing, &project.code),
                format!("{}: HEARING – Hearing", project.code)
            );
            let mut opponent = sample(project.id);
            opponent.title = None;
            opponent.calendar_role = "opponent".into();
            opponent.authority_kind = "statute".into();
            let opponent = project_deadlines::create(db, &opponent).await.unwrap();
            assert_eq!(
                event_summary(&opponent, &project.code),
                format!("{}: DEADLINE – Statutory deadline (opponent)", project.code)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_event_carries_the_ics_basis_and_its_identity() {
        with_project(async |db, project_id| {
            let created = project_deadlines::create(db, &sample(project_id))
                .await
                .unwrap();
            let event = deadline_event(
                &created,
                "mirror-code",
                Some("https://law.test/"),
                FIRM_CLOCK,
            )
            .unwrap();
            assert_eq!(event.summary, "mirror-code: Answering brief due");
            assert_eq!(
                event.start,
                chrono::FixedOffset::east_opt(-8 * 3600)
                    .unwrap()
                    .with_ymd_and_hms(2026, 11, 2, 17, 0, 0)
                    .unwrap()
            );
            assert_eq!(event.sequence, 0);
            assert!(!event.cancelled);
            // A non-appearance is an all-day item; the cutoff lives in the description.
            assert!(matches!(
                event.timing,
                cloud::calendar::EventTiming::AllDay(_)
            ));
            // A filing deadline's defaults: 1 week, 4 days and 1 day before.
            assert_eq!(event.reminder_minutes, vec![10080, 5760, 1440]);
            let description = event.description.as_deref().unwrap();
            let (details, target) = description.rsplit_once("\nSubmit by: ").unwrap();
            assert!(
                details.starts_with("What: Answering brief due\nBinds: Hard"),
                "{details}"
            );
            assert!(details.ends_with("\nMatter page: https://law.test/app/projects/mirror-code"));
            assert!(
                !description.contains(&created.id.to_string()),
                "{description}"
            );
            // The submit-by target reads in the matter's own time zone (New York here).
            assert_eq!(target, "Monday, November 2, 2026 at 7:45 p.m. Eastern Time");
            assert_eq!(
                event.private_properties.get(MARKER_KEY),
                Some(&MARKER_VALUE.to_string())
            );
            assert_eq!(
                event.private_properties.get(DEADLINE_ID_KEY),
                Some(&created.id.to_string())
            );
            assert_eq!(
                event.private_properties.get(BODY_SHA_KEY),
                Some(&body_sha(
                    &created,
                    "mirror-code",
                    Some("https://law.test/"),
                    None,
                    FIRM_CLOCK
                ))
            );
        })
        .await;
    }

    #[test]
    fn a_report_line_names_the_outcome_and_its_counts() {
        use crate::deadline_calendar::{MirrorOutcome, MirrorReport};
        let mut report = MirrorReport {
            upserted: vec![Uuid::now_v7(), Uuid::now_v7()],
            in_sync: 3,
            ..Default::default()
        };
        assert_eq!(
            report_line(&report),
            "mirrored upserted=2 in_sync=3 deleted=0"
        );
        report.failures = vec!["deadline …".into()];
        assert_eq!(
            report_line(&report),
            "mirrored upserted=2 in_sync=3 deleted=0 failed=1"
        );
        report.dry_run = true;
        report.outcome = MirrorOutcome::SkippedClosed;
        assert_eq!(
            report_line(&report),
            "skipped_closed upserted=2 in_sync=3 deleted=0 failed=1 (dry run)"
        );
    }

    #[test]
    fn a_cancelled_row_renders_a_cancelled_event_without_a_reminder() {
        let mut deadline = stored(sample(Uuid::now_v7()));
        deadline.status = project_deadlines::STATUS_CANCELLED.into();
        deadline.internal_lead_days = Some(7);
        let event = deadline_event(&deadline, "mirror-code", None, FIRM_CLOCK).unwrap();
        assert!(event.cancelled);
        assert!(event.reminder_minutes.is_empty());
    }

    #[test]
    fn an_open_timed_deadline_holds_busy_time_and_a_completed_one_does_not() {
        let mut deadline = stored(sample(Uuid::now_v7()));
        let open = deadline_event(&deadline, "mirror-code", None, FIRM_CLOCK).unwrap();
        assert_eq!(open.timing, cloud::calendar::EventTiming::Due);
        deadline.status = project_deadlines::STATUS_COMPLETE.into();
        let done = deadline_event(&deadline, "mirror-code", None, FIRM_CLOCK).unwrap();
        assert_eq!(done.timing, cloud::calendar::EventTiming::Instant);
    }

    #[test]
    fn a_completed_row_stays_on_the_calendar_as_confirmed() {
        let mut deadline = stored(sample(Uuid::now_v7()));
        deadline.status = project_deadlines::STATUS_COMPLETE.into();
        let event = deadline_event(&deadline, "mirror-code", None, FIRM_CLOCK).unwrap();
        assert!(!event.cancelled);
        assert!(event.summary.ends_with(" (complete)"));
        assert!(event.reminder_minutes.is_empty());
    }

    /// A stored-shaped row: the store's own normalization applied to a
    /// sample, for tests that need the row the store would read back.
    fn stored(deadline: NewDeadline) -> crate::project_deadlines::Deadline {
        crate::project_deadlines::Deadline {
            id: Uuid::now_v7(),
            project_id: deadline.project_id,
            title: deadline.title,
            description: deadline.description,
            due_at: deadline.due_at.clone(),
            due_on: deadline.due_on.clone(),
            hearing: deadline.hearing.clone(),
            effort_minutes: deadline.effort_minutes.unwrap_or_default(),
            effort_source: None,
            authority_kind: deadline.authority_kind.clone(),
            authority: deadline.authority.clone(),
            source: deadline.source.clone(),
            source_document_id: deadline.source_document_id,
            owner_person_id: deadline.owner_person_id,
            status: project_deadlines::STATUS_OPEN.into(),
            calendar_role: deadline.calendar_role.clone(),
            category: deadline.category.clone(),
            internal_lead_days: deadline.internal_lead_days,
            client_lead_days: deadline.client_lead_days,
            replay_key: deadline.replay_key,
            inserted_at: "2026-10-30T00:00:00+00:00".into(),
            updated_at: "2026-10-30T00:00:00+00:00".into(),
            calendar_sequence: Some(0),
            calendar_review_pending: false,
            satisfied_by_efiling_id: None,
            filing: None,
        }
    }

    use super::MirrorReport;
    use super::{event_description, recorded_calendar_id};

    #[test]
    fn a_lawyers_notes_are_every_line_navigator_did_not_write() {
        use super::{deadline_notes, navigator_line, retired_line};
        for own in [
            "What: Answering brief",
            "Binds: Order setting briefing",
            "Due: Monday",
            "Submit by: 5:00 PM",
            "Submit by 4:00 PM Friday",
            "Starts 9:00 AM. Busy from 8:30 AM",
            "Catch up (paste into Claude): summarize",
        ] {
            assert!(navigator_line(own), "{own}");
        }
        for lawyer in [
            "Submit by courier",
            "Starts after lunch",
            "Bring the exhibit binder",
        ] {
            assert!(!navigator_line(lawyer), "{lawyer}");
        }
        assert!(retired_line("   Catch up (paste into Claude): old prompt"));
        assert_eq!(
            deadline_notes(
                "What: Answering brief\nNotes: Bring the binder\n  Due: Monday\nCall chambers first"
            )
            .as_deref(),
            Some("Bring the binder\nCall chambers first")
        );
        assert_eq!(
            deadline_notes("<p>What: Answering brief</p><p>Notes: Bring the binder</p>").as_deref(),
            Some("Bring the binder")
        );
        assert_eq!(deadline_notes("What: Answering brief\n\n"), None);
    }

    #[test]
    fn descriptions_match_whatever_the_order_and_blank_lines() {
        use super::{meaningful_lines, same_lines};
        assert_eq!(
            meaningful_lines("  first  \r\n\n second\n"),
            vec!["first".to_owned(), "second".to_owned()]
        );
        assert!(same_lines("one\ntwo", "two\n\n one "));
        assert!(!same_lines("one\ntwo", "one"));
    }

    #[test]
    fn a_fresh_google_description_that_differs_is_kept_without_retired_lines() {
        use super::{keep_lawyer_description, notes_fingerprint};
        use cloud::calendar::KEPT_DESCRIPTION;
        let row = stored(sample(Uuid::now_v7()));
        let rendered = deadline_event(&row, "sample-matter", None, FIRM_CLOCK).unwrap();
        let ours = rendered.description.clone().unwrap();

        let mut unchanged = rendered.clone();
        let reordered = ours.lines().rev().collect::<Vec<_>>().join("\n");
        keep_lawyer_description(&mut unchanged, &row, None, Some(&reordered), None);
        assert_eq!(unchanged.description.as_deref(), Some(ours.as_str()));
        assert!(!unchanged.private_properties.contains_key(KEPT_DESCRIPTION));

        let mut edited = rendered.clone();
        keep_lawyer_description(
            &mut edited,
            &row,
            None,
            Some("Lawyer wording\nCatch up (paste into Claude): retired prompt"),
            None,
        );
        assert_eq!(edited.description.as_deref(), Some("Lawyer wording"));
        assert_eq!(
            edited.private_properties.get(KEPT_DESCRIPTION),
            Some(&notes_fingerprint(&row))
        );

        let mut kept_as_written = rendered.clone();
        keep_lawyer_description(
            &mut kept_as_written,
            &row,
            None,
            Some("Only my words"),
            None,
        );
        assert_eq!(
            kept_as_written.description.as_deref(),
            Some("Only my words")
        );

        let mut nothing_stored = rendered;
        keep_lawyer_description(&mut nothing_stored, &row, None, None, None);
        assert_eq!(nothing_stored.description.as_deref(), Some(ours.as_str()));
    }

    #[test]
    fn the_notes_fingerprint_ignores_surrounding_space_and_tracks_the_text() {
        use super::notes_fingerprint;
        let mut row = stored(sample(Uuid::now_v7()));
        let empty = notes_fingerprint(&row);
        assert_eq!(empty.len(), 64);
        row.description = Some("  ".into());
        assert_eq!(notes_fingerprint(&row), empty);
        row.description = Some(" Bring the binder ".into());
        let padded = notes_fingerprint(&row);
        row.description = Some("Bring the binder".into());
        assert_eq!(notes_fingerprint(&row), padded);
        assert_ne!(padded, empty);
    }

    /// Every event reads in one fixed order: what, why it binds, when, notes,
    /// source document and matter page.
    #[test]
    fn event_description_reads_in_one_fixed_order_about_the_deadline() {
        let mut row = stored(sample(Uuid::now_v7()));
        row.title = Some("Answering brief".into());
        row.description = Some("Briefing schedule attached.".into());
        row.source_document_id = Some(Uuid::now_v7());
        let description = event_description(
            &row,
            "ACME",
            Some("https://www.example.com/"),
            Some("Docket Filings/2026.10.01_order-setting-briefing.pdf"),
            Clocks::with_firm(Some(FIRM_CLOCK)),
        );
        assert_eq!(
            event_description(
                &row,
                "ACME",
                Some("www.example.com"),
                Some("Docket Filings/2026.10.01_order-setting-briefing.pdf"),
                Clocks::with_firm(Some(FIRM_CLOCK))
            ),
            description
        );
        assert_eq!(
            body_sha(&row, "ACME", Some("www.example.com"), None, FIRM_CLOCK),
            body_sha(
                &row,
                "ACME",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            )
        );
        let lines: Vec<&str> = description.lines().collect();
        assert_eq!(lines[0], "What: Answering brief");
        assert_eq!(
            lines[1],
            format!(
                "Binds: Hard — {}: Order setting briefing",
                row.authority_kind.replace('_', " ")
            )
        );
        assert!(lines[2].starts_with("Due: "), "{description}");
        assert_eq!(lines[3], "Notes: Briefing schedule attached.");
        assert_eq!(
            lines[4],
            "Source document: Docket Filings/2026.10.01_order-setting-briefing.pdf"
        );
        assert_eq!(
            lines[5],
            "Matter page: https://www.example.com/app/projects/ACME"
        );
        assert_eq!(lines.len(), 6, "{description}");
        assert!(!description.contains(&row.id.to_string()), "{description}");
        assert!(!description.contains("Catch up"), "{description}");
        let without_base = event_description(
            &row,
            "ACME",
            None,
            None,
            Clocks::with_firm(Some(FIRM_CLOCK)),
        );
        assert!(!without_base.contains("Matter page:"));
        assert!(
            !without_base.contains("Source document:")
                && !without_base.contains(&row.source_document_id.unwrap().to_string()),
            "a source document with no name in the matter folder is left out, never shown as an id"
        );
        assert_eq!(
            event_description(
                &row,
                "ACME",
                Some("   "),
                None,
                Clocks::with_firm(Some(FIRM_CLOCK))
            ),
            without_base
        );
        let mut bare = stored(sample(Uuid::now_v7()));
        bare.title = None;
        bare.description = None;
        bare.authority = String::new();
        bare.authority_kind = "internal".into();
        let bare = event_description(
            &bare,
            "ACME",
            None,
            None,
            Clocks::with_firm(Some(FIRM_CLOCK)),
        );
        assert!(bare.starts_with("What: Matter deadline\nBinds: Soft — internal target\nDue: "));
        assert!(!bare.contains("Notes:") && !bare.contains("Context:"));
    }

    #[test]
    fn a_timed_court_hearing_links_its_page_from_calendar() {
        let mut row = stored(sample(Uuid::now_v7()));
        row.calendar_role = "hearing".into();
        row.category = Some("hearing".into());
        let description = event_description(
            &row,
            "ACME",
            Some("https://example.test"),
            None,
            Clocks::with_firm(Some(FIRM_CLOCK)),
        );
        assert!(description.contains(&format!(
            "Hearing: https://example.test/app/hearings/{}",
            row.id
        )));
        assert!(!event_description(
            &row,
            "ACME",
            None,
            None,
            Clocks::with_firm(Some(FIRM_CLOCK))
        )
        .contains("Hearing:"));
    }

    /// A Project row with only its calendar id varied — the one field
    /// `recorded_calendar_id` reads.
    fn project_row(calendar_id: Option<&str>) -> crate::projects::Project {
        crate::projects::Project {
            id: Uuid::now_v7(),
            code: "ACME".into(),
            name: "Mirror matter".into(),
            status: "open".into(),
            brand: "neon".into(),
            entity_id: Uuid::now_v7(),
            firm_id: None,
            jurisdiction_id: None,
            onboarding_jurisdiction: None,
            client_dri_person_id: None,
            description: None,
            drive_folder_id: None,
            repository_url: None,
            git_initialized_at: None,
            forge_provisioned_at: None,
            closed_at: None,
            closure_reason: None,
            internal_slack_channel_url: None,
            external_slack_channel_url: None,
            internal_slack_channel_id: None,
            private_notion_page_url: None,
            shared_notion_page_url: None,
            calendar_id: calendar_id.map(str::to_string),
            calendar_timezone: None,
            booking_url: None,
            legal_plan_id: None,
            plan_member_id: None,
            plan_case_number: None,
            benefit_code: None,
            plan_matter_type: None,
            plan_state: None,
            plan_assigned_on: None,
            plan_accepted_on: None,
            plan_closed_on: None,
            kit_version: None,
            inserted_at: "2026-10-30T00:00:00+00:00".into(),
            updated_at: "2026-10-30T00:00:00+00:00".into(),
        }
    }

    /// A Project's recorded calendar id is read back only when it names a
    /// real calendar: unset stays unset and whitespace is not a calendar.
    #[test]
    fn recorded_calendar_id_refuses_blank_ids() {
        assert_eq!(
            recorded_calendar_id(&project_row(Some("  cal-123  "))).as_deref(),
            Some("cal-123")
        );
        assert_eq!(recorded_calendar_id(&project_row(Some("   "))), None);
        assert_eq!(recorded_calendar_id(&project_row(None)), None);
    }

    /// The door's one journal line reports counts, never matter content;
    /// failures and dry runs change the line's shape.
    #[test]
    fn report_line_reports_counts_and_flags_without_matter_content() {
        let mut report = MirrorReport::empty(MirrorOutcome::Mirrored, false);
        report.upserted.push(Uuid::now_v7());
        report.in_sync = 2;
        report.deleted.push("calendar-event-1".into());
        assert_eq!(
            report_line(&report),
            "mirrored upserted=1 in_sync=2 deleted=1"
        );

        report.failures.push("opaque-failure".into());
        assert!(report_line(&report).ends_with(" failed=1"));
        assert!(!report_line(&report).contains("opaque-failure"));

        let dry = MirrorReport::empty(MirrorOutcome::SkippedClosed, true);
        assert_eq!(
            report_line(&dry),
            "skipped_closed upserted=0 in_sync=0 deleted=0 (dry run)"
        );
    }

    /// An open deadline carries its kind's default reminders plus its internal lead days as a popup; a closed or
    /// cancelled row stays silent, and an oversized lead fails the mirror rather than overflowing. Reminders a
    /// lawyer chose replace the defaults exactly and change the event's fingerprint.
    #[test]
    fn reminder_minutes_follow_the_rows_status_and_limits() {
        let mut row = stored(sample(Uuid::now_v7()));
        row.internal_lead_days = Some(3);
        let event = super::deadline_event(&row, "ACME", None, FIRM_CLOCK).unwrap();
        assert_eq!(event.reminder_minutes, vec![10080, 5760, 4320, 1440, 15]);
        let chosen = super::event_with_policy(
            &row,
            "ACME",
            None,
            model::project_deadlines::SchedulingPolicy::default(),
            Some(&[1440]),
            None,
            FIRM_CLOCK,
        )
        .unwrap();
        assert_eq!(chosen.reminder_minutes, vec![1440, 15]);
        assert_ne!(
            chosen.private_properties[super::BODY_SHA_KEY],
            event.private_properties[super::BODY_SHA_KEY]
        );
        // Every category's default is its kind's, so the portal, Google and the ICS export agree.
        for category in model::project_deadlines::CATEGORIES {
            for authority in ["court_rule", "court_order", "internal"] {
                assert_eq!(
                    model::project_deadlines::default_reminder_minutes(
                        category.parse().ok(),
                        authority
                    ),
                    super::ItemKind::of_deadline(Some(category), authority).default_reminders(),
                    "{category} {authority}"
                );
            }
        }

        row.status = project_deadlines::STATUS_COMPLETE.into();
        assert_eq!(
            super::deadline_event(&row, "ACME", None, FIRM_CLOCK)
                .unwrap()
                .reminder_minutes,
            Vec::<i64>::new()
        );

        row.status = project_deadlines::STATUS_OPEN.into();
        row.internal_lead_days = Some(i64::MAX);
        assert!(super::deadline_event(&row, "ACME", None, FIRM_CLOCK)
            .unwrap_err()
            .to_string()
            .contains("too large"));
    }

    /// A row written before sequences were recorded falls back to its updated
    /// instant, and a sequence outside the RFC 5545 integer range fails the
    /// mirror instead of wrapping.
    #[test]
    fn event_sequence_falls_back_to_the_updated_instant_and_rejects_overflow() {
        let mut row = stored(sample(Uuid::now_v7()));
        row.calendar_sequence = Some(7);
        assert_eq!(event_sequence(&row).unwrap(), 7);

        row.calendar_sequence = None;
        row.updated_at = "2026-10-30T00:00:30Z".into();
        let expected = chrono::DateTime::parse_from_rfc3339("2026-10-30T00:00:30Z")
            .unwrap()
            .timestamp();
        assert_eq!(
            event_sequence(&row).unwrap(),
            i32::try_from(expected).unwrap()
        );

        // An unparseable updated_at falls back to the ICS default of 0.
        row.updated_at = "not-a-timestamp".into();
        assert_eq!(event_sequence(&row).unwrap(), 0);

        row.calendar_sequence = Some(i64::MAX);
        assert!(event_sequence(&row)
            .unwrap_err()
            .to_string()
            .contains("outside the RFC 5545"));
    }

    /// The content digest covers exactly what the event renders — the same
    /// row renders the same sha, and any rendered field moves it.
    #[test]
    fn body_sha_changes_with_any_rendered_field_and_ignores_a_blank_base_url() {
        let row = stored(sample(Uuid::now_v7()));
        let base = body_sha(
            &row,
            "ACME",
            Some("https://www.example.com"),
            None,
            FIRM_CLOCK,
        );
        assert_ne!(
            base,
            body_sha(
                &row,
                "ACME",
                Some("https://www.example.com"),
                None,
                chrono_tz::America::Los_Angeles
            )
        );
        assert_eq!(
            base,
            body_sha(
                &row,
                "ACME",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            )
        );
        // A real base URL is part of the digest; a blank one normalizes to
        // the unset case.
        assert_eq!(
            body_sha(&row, "ACME", Some("  "), None, FIRM_CLOCK),
            body_sha(&row, "ACME", None, None, FIRM_CLOCK)
        );
        assert_ne!(base, body_sha(&row, "ACME", None, None, FIRM_CLOCK));

        let mut retitled = stored(sample(Uuid::now_v7()));
        retitled.id = row.id;
        retitled.title = Some("Reply brief due".into());
        assert_ne!(
            body_sha(
                &retitled,
                "ACME",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            ),
            base
        );

        // A different matter code changes the digest.
        assert_ne!(
            body_sha(
                &row,
                "OTHER",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            ),
            base
        );
        // A timed court hearing links its hearing page, which only a real base URL can name.
        let mut hearing = stored(sample(Uuid::now_v7()));
        hearing.id = row.id;
        hearing.calendar_role = "hearing".into();
        hearing.category = None;
        hearing.due_on = None;
        assert!(hearing.is_court_hearing());
        let mut deadline = hearing.clone();
        deadline.calendar_role = "deadline".into();
        assert_ne!(
            body_sha(
                &hearing,
                "ACME",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            ),
            body_sha(
                &deadline,
                "ACME",
                Some("https://www.example.com"),
                None,
                FIRM_CLOCK
            )
        );
        // The digest is a 64-character lowercase hex string.
        assert_eq!(base.len(), 64);
        assert!(base
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    }
}
