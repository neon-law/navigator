//! Tasks on the matter's own Google Calendar (Waleed, 2026-12-05). A dated, open task appears as a Free all-day event
//! in the task color (Graphite), titled `{matter}: TASK – {title}`, beside the matter's deadlines. It sends no invite
//! and no email. Checking the task off, deleting it or clearing its date removes the event; a matter can keep its tasks
//! off its calendar. The deadline mirror runs this after its own pass, so every reconcile (after a write, nightly)
//! covers tasks too.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use chrono::{FixedOffset, TimeZone as _};
use cloud::calendar::{CalendarEvent, CalendarService, EventTiming, StoredEvent, SyncState};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::calendar_links::{self, LinkedItem};
use crate::deadline_calendar::{ItemKind, BODY_SHA_KEY, MARKER_KEY};
use crate::tasks::{ProjectTask, TaskState};

/// The mirror marker a task event carries, beside the deadline mirror's.
pub const TASK_MARKER_VALUE: &str = "task";
/// The private property naming the task an event mirrors.
pub const TASK_ID_KEY: &str = "task_id";

/// What a task pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskMirrorCounts {
    pub upserted: usize,
    pub deleted: usize,
    pub in_sync: usize,
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The event a task renders to, with the reminders chosen for it.
#[must_use]
pub fn task_event(
    task: &ProjectTask,
    project_code: &str,
    reminders: &[i64],
) -> Option<CalendarEvent> {
    let day = task.due_on?;
    let summary = format!("{project_code}: TASK – {}", task.title.trim());
    let mut payload = serde_json::json!({
        "title": task.title,
        "body": task.body,
        "due_on": day,
        "project_code": project_code,
    });
    payload["kind"] = serde_json::json!(ItemKind::Task.slug());
    if !reminders.is_empty() {
        payload["reminders"] = serde_json::json!(reminders);
    }
    let digest = Sha256::digest(payload.to_string().as_bytes());
    let mut sha = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(sha, "{byte:02x}");
    }
    Some(CalendarEvent {
        summary,
        description: task.body.clone(),
        location: None,
        color_id: Some(ItemKind::Task.google_color().to_string()),
        start: FixedOffset::east_opt(0)?.from_utc_datetime(&day.and_hms_opt(0, 0, 0)?),
        timing: EventTiming::AllDay(day),
        sequence: 0,
        cancelled: false,
        reminder_minutes: reminders.to_vec(),
        private_properties: BTreeMap::from([
            (MARKER_KEY.to_string(), TASK_MARKER_VALUE.to_string()),
            (TASK_ID_KEY.to_string(), task.id.to_string()),
            (BODY_SHA_KEY.to_string(), sha),
            (
                crate::reminders::EVENT_KEY.to_string(),
                crate::reminders::recorded(reminders),
            ),
        ]),
    })
}

/// Whether a matter keeps its tasks off its calendar.
///
/// # Errors
/// PostgreSQL refuses the read.
pub async fn opted_out(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_task_calendar_opt_out WHERE project_id=$1)",
    )
    .bind(project_id)
    .fetch_one(pg.pool())
    .await
}

/// Keep a matter's tasks off its calendar, or put them back.
///
/// # Errors
/// PostgreSQL refuses the write.
pub async fn set_on_calendar(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
    on: bool,
    actor: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    if on {
        sqlx::query("DELETE FROM project_task_calendar_opt_out WHERE project_id=$1")
            .bind(project_id)
            .execute(pg.pool())
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO project_task_calendar_opt_out (project_id, actor_person_id) VALUES ($1,$2) \
             ON CONFLICT (project_id) DO NOTHING",
        )
        .bind(project_id)
        .bind(actor)
        .execute(pg.pool())
        .await?;
    }
    Ok(())
}

/// The matter's guest policy and its verified roster, for inviting people to task events.
pub type TaskGuests<'a> = (
    &'a cloud::calendar::ProjectGuestPolicy,
    &'a BTreeMap<Uuid, String>,
    &'a std::collections::BTreeSet<Uuid>,
);

/// The matter calendar the task events live on, and who is invited to them.
#[derive(Clone, Copy)]
pub struct TaskTarget<'a> {
    pub calendar_id: &'a str,
    pub guests: Option<TaskGuests<'a>>,
    /// The matter's calendar zone, for dating a deletion made in Google.
    pub zone: chrono_tz::Tz,
}

/// The same guests as the matter's other events: anyone who asked for every event on their matters, the matter's own
/// switch, or the event's own choice. A roster that could not be read keeps the guests the event had.
fn invite(
    event: &mut CalendarEvent,
    existing: Option<&cloud::calendar::StoredEvent>,
    guests: Option<TaskGuests<'_>>,
) {
    match guests {
        Some((policy, roster, assigned)) => {
            let invited = cloud::calendar::event_project_guests(
                policy,
                existing.map(|stored| stored.id.as_str()),
                roster,
                existing.map(|stored| &stored.private_properties),
                assigned,
            );
            if !invited.is_empty() {
                event.set_project_guests(
                    invited
                        .iter()
                        .map(|(id, email)| (id.simple(), email.as_str())),
                );
            }
        }
        None => {
            if let Some(previous) = existing {
                previous.copy_guest_policy(event);
            }
        }
    }
}

/// Bring a matter calendar's task events in line with its tasks. Failures are named per task and the pass goes on.
///
/// # Errors
/// The task read or the calendar listing fails.
// One pass in reading order: settle Google's side, then reminders, writes and removals, as the deadline mirror does.
#[allow(clippy::too_many_lines)]
pub async fn reconcile(
    pg: &crate::postgres::PostgresDb,
    calendar: &dyn CalendarService,
    target: TaskTarget<'_>,
    project_id: Uuid,
    project_code: &str,
    dry_run: bool,
    failures: &mut Vec<String>,
) -> Result<TaskMirrorCounts, String> {
    let calendar_id = target.calendar_id;
    let mut counts = TaskMirrorCounts::default();
    let off = opted_out(pg, project_id).await.map_err(text)?;
    let tasks = if off {
        Vec::new()
    } else {
        crate::tasks::list_for_project(pg, project_id)
            .await
            .map_err(text)?
    };
    let mut reminders = crate::reminders::for_project_tasks(pg, project_id)
        .await
        .map_err(text)?;
    let mut stored = calendar
        .mirrored_events(calendar_id, MARKER_KEY, TASK_MARKER_VALUE)
        .await
        .map_err(text)?;
    let mut tasks = tasks;
    // Both ways, the later edit winning, as for deadlines (Waleed, 2026-12-08).
    if !dry_run {
        let changed =
            settle_google_changes(pg, project_id, project_code, &tasks, &mut stored, failures)
                .await;
        let deleted = !off
            && apply_google_deletions(pg, calendar, target, project_id, &tasks, &stored, failures)
                .await;
        if changed || deleted {
            tasks = crate::tasks::list_for_project(pg, project_id)
                .await
                .map_err(text)?;
        }
        for event in &stored {
            let Some(id) = task_id(event).filter(|id| tasks.iter().any(|task| task.id == *id))
            else {
                continue;
            };
            if let Err(error) =
                calendar_links::record(pg, project_id, calendar_id, &event.id, LinkedItem::Task(id))
                    .await
            {
                failures.push(format!("task event {}: {error}", event.id));
            }
        }
    }
    let mut by_task: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for event in &stored {
        if let Some(id) = event.private_properties.get(TASK_ID_KEY) {
            by_task.entry(id.clone()).or_default().push(event);
        }
    }
    // Reminders a lawyer changed on the task's event in Google Calendar become the task's own first.
    for task in tasks.iter().filter(|task| task.state != TaskState::Done) {
        let Some([event]) = by_task.get(&task.id.to_string()).map(Vec::as_slice) else {
            continue;
        };
        let Some(google) = crate::reminders::changed_in_google(event) else {
            continue;
        };
        if !dry_run {
            if let Err(error) = crate::reminders::set_for_task(pg, task.id, &google, None).await {
                failures.push(format!("task {}: reminders from Google: {error}", task.id));
                continue;
            }
        }
        reminders.insert(task.id, google);
    }
    let mut live = BTreeSet::new();
    for task in tasks.iter().filter(|task| task.state != TaskState::Done) {
        let chosen = reminders.get(&task.id).map_or(&[][..], Vec::as_slice);
        let Some(mut event) = task_event(task, project_code, chosen) else {
            continue;
        };
        let id = task.id.to_string();
        live.insert(id.clone());
        let existing = match by_task.get(&id).map(Vec::as_slice) {
            Some([stored]) => Some(*stored),
            Some(_) => {
                failures.push(format!("task {} has ambiguous calendar copies", task.id));
                continue;
            }
            None => None,
        };
        invite(&mut event, existing, target.guests);
        if let Some(stored) = existing {
            if stored.private_properties.get(BODY_SHA_KEY)
                == event.private_properties.get(BODY_SHA_KEY)
                && stored.matches_project_guests(&event)
            {
                counts.in_sync += 1;
                continue;
            }
            if !stored.can_write() {
                // Someone else's meeting material, which Navigator never writes over: the event stays as it is.
                continue;
            }
        }
        if !dry_run {
            let result = match existing {
                Some(stored) => calendar.patch_event(calendar_id, stored, &event).await,
                None => calendar.insert_event(calendar_id, &event).await,
            };
            match result {
                Ok(written) => {
                    if let Err(error) = calendar_links::record(
                        pg,
                        project_id,
                        calendar_id,
                        &written.id,
                        LinkedItem::Task(task.id),
                    )
                    .await
                    {
                        failures.push(format!("task event {}: {error}", written.id));
                    }
                }
                Err(error) => {
                    failures.push(format!("task {id}: {error}"));
                    continue;
                }
            }
        }
        counts.upserted += 1;
    }
    for event in &stored {
        let Some(id) = event.private_properties.get(TASK_ID_KEY) else {
            continue;
        };
        if live.contains(id) {
            continue;
        }
        if by_task.get(id).is_some_and(|copies| copies.len() > 1) || !event.can_write() {
            // Someone else's meeting material, which Navigator never removes: the event stays as it is.
            continue;
        }
        if !dry_run {
            if let Err(error) = calendar.delete_event(calendar_id, event).await {
                failures.push(format!("task event {}: {error}", event.id));
                continue;
            }
            // Navigator removed it; a later pass must not read its absence as a deletion in Google.
            if let Err(error) = calendar_links::forget(pg, calendar_id, &event.id).await {
                failures.push(format!("task event {}: {error}", event.id));
            }
        }
        counts.deleted += 1;
    }
    Ok(counts)
}

fn task_id(event: &StoredEvent) -> Option<Uuid> {
    event.private_properties.get(TASK_ID_KEY)?.parse().ok()
}

/// Settle each task event that changed in Google Calendar, or that Navigator wrote before it recorded its writes:
/// the later edit wins (Waleed, 2026-12-08). When Google's is later, its date, title and description (the task's
/// body) are applied to an open task. Every such event is then claimed, a finished task's included, so the pass
/// updates or removes it instead of refusing it (Rule 1: no sync baseline blocks or strands an attorney's edit).
/// Returns whether any task changed.
async fn settle_google_changes(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
    project_code: &str,
    tasks: &[ProjectTask],
    stored: &mut [StoredEvent],
    failures: &mut Vec<String>,
) -> bool {
    use cloud::calendar::EventStart;
    let mut applied = false;
    let ambiguous = calendar_links::ambiguous_sources(stored, task_id);
    for event in stored.iter_mut() {
        let source = task_id(event);
        if event.sync_state() == SyncState::Untouched
            || source.is_some_and(|id| ambiguous.contains(&id))
        {
            continue;
        }
        let writable = event.claimed();
        if !writable.can_write() {
            continue;
        }
        let open = source
            .and_then(|id| tasks.iter().find(|task| task.id == id))
            .filter(|task| task.state != TaskState::Done);
        let (Some(task), Some(current)) = (open, event.in_google().cloned()) else {
            *event = writable;
            continue;
        };
        if calendar_links::google_is_newer(event.updated(), Some(task.updated_at)) {
            let day = match current.start {
                EventStart::Date(day) => day,
                EventStart::Time(at) => at.date_naive(),
            };
            let rendered = format!("{project_code}: TASK – {}", task.title.trim());
            let title = (current.summary.trim() != rendered).then(|| {
                let summary = current.summary.trim();
                let summary = summary
                    .strip_prefix(&format!("{project_code}: TASK – "))
                    .or_else(|| summary.strip_prefix(&format!("{project_code}:")))
                    .unwrap_or(summary);
                summary.trim().to_string()
            });
            let body = Some(
                event
                    .google_description()
                    .map(calendar_links::plain_text)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            )
            .filter(|body| Some(body.as_str()) != task.body.as_deref().map(str::trim).or(Some("")));
            let patch = crate::tasks::TaskUpdate {
                title: title.filter(|t| !t.is_empty() && *t != task.title),
                body,
                due_on: (task.due_on != Some(day)).then_some(day),
                filing: None,
            };
            if patch.title.is_some() || patch.body.is_some() || patch.due_on.is_some() {
                if let Err(error) =
                    crate::tasks::update_from_google(pg, project_id, task.id, &patch).await
                {
                    failures.push(format!(
                        "task {}: change from Google Calendar: {error}",
                        task.id
                    ));
                    continue;
                }
                applied = true;
            }
        }
        *event = writable;
    }
    applied
}

/// Check off each open task whose event a lawyer deleted in Google Calendar, with a note saying so (Waleed,
/// 2026-12-08: a task has no cancelled state). A task changed in Navigator after the deletion is newer and keeps its
/// place: the pass writes a new event. Returns whether any changed.
async fn apply_google_deletions(
    pg: &crate::postgres::PostgresDb,
    calendar: &dyn CalendarService,
    target: TaskTarget<'_>,
    project_id: Uuid,
    tasks: &[ProjectTask],
    stored: &[StoredEvent],
    failures: &mut Vec<String>,
) -> bool {
    let calendar_id = target.calendar_id;
    let links = match calendar_links::for_calendar(pg, calendar_id, false).await {
        Ok(links) => links,
        Err(error) => {
            failures.push(format!("task calendar links: {error}"));
            return false;
        }
    };
    let mut applied = false;
    for link in links {
        if stored.iter().any(|event| event.id == link.event_id) {
            continue;
        }
        if let Some(task) = tasks
            .iter()
            .find(|task| link.item == LinkedItem::Task(task.id) && task.state != TaskState::Done)
        {
            let deleted_at = match calendar.event(calendar_id, &link.event_id).await {
                Err(error) => {
                    failures.push(format!("task event {}: {error}", link.event_id));
                    continue;
                }
                Ok(Some(event)) if !event.is_cancelled() => None,
                Ok(event) => Some(
                    event
                        .and_then(|event| event.updated())
                        .unwrap_or_else(chrono::Utc::now),
                ),
            };
            if let Some(at) = deleted_at
                .filter(|at| calendar_links::google_is_newer(Some(*at), Some(task.updated_at)))
            {
                let note = calendar_links::deleted_note(at, target.zone);
                if let Err(error) =
                    crate::tasks::complete_from_google(pg, project_id, task.id, &note).await
                {
                    failures.push(format!(
                        "task {}: deletion in Google Calendar: {error}",
                        task.id
                    ));
                    continue;
                }
                applied = true;
            }
        }
        if let Err(error) = calendar_links::forget(pg, calendar_id, &link.event_id).await {
            failures.push(format!("task event {}: {error}", link.event_id));
        }
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(due: Option<chrono::NaiveDate>) -> ProjectTask {
        ProjectTask {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            title: "Draft the reply outline".into(),
            body: Some("Two pages.".into()),
            assignee_id: None,
            due_on: due,
            due_at: None,
            deadline_id: None,
            state: TaskState::Todo,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            filing: None,
            resolution: None,
            blocker: None,
        }
    }

    #[test]
    fn a_dated_task_is_a_free_all_day_graphite_event() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let event = task_event(&task(Some(day)), "melanye-mera", &[]).unwrap();
        assert_eq!(
            event.summary,
            "melanye-mera: TASK – Draft the reply outline"
        );
        assert_eq!(event.color_id.as_deref(), Some("8"));
        assert_eq!(event.timing, EventTiming::AllDay(day));
        assert!(event.reminder_minutes.is_empty());
        assert_eq!(event.private_properties[MARKER_KEY], TASK_MARKER_VALUE);
        assert!(task_event(&task(None), "melanye-mera", &[]).is_none());
        // A reminder chosen for the task rides on its event and rewrites it once.
        let reminded = task_event(&task(Some(day)), "melanye-mera", &[1_440]).unwrap();
        assert_eq!(reminded.reminder_minutes, vec![1_440]);
        assert_ne!(
            reminded.private_properties[BODY_SHA_KEY],
            event.private_properties[BODY_SHA_KEY]
        );
    }

    #[tokio::test]
    async fn a_date_and_title_changed_in_google_are_applied_to_the_task() {
        use cloud::calendar::{CalendarService, EventStart, FakeCalendar};
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let lawyer = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Lawyer',$2,'lawyer')")
                .bind(lawyer)
                .bind(format!("{lawyer}@example.com"))
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
                .bind(lawyer)
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let due = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
            let task = crate::tasks::create(
                &pg,
                project_id,
                lawyer,
                &crate::tasks::NewProjectTask {
                    title: "Draft the reply outline".into(),
                    body: None,
                    assignee_id: None,
                    due_on: Some(due),
                    filing: None,
                },
            )
            .await
            .unwrap();
            let calendar = FakeCalendar::default();
            let calendar_id = calendar.create_calendar("calendar-test", "America/Los_Angeles").await.unwrap().id;
            let mut failures = Vec::new();
            let pass = async |failures: &mut Vec<String>| {
                reconcile(&pg, &calendar, TaskTarget { calendar_id: &calendar_id, guests: None, zone: chrono_tz::America::Los_Angeles }, project_id, "calendar-test", false, failures)
                    .await
                    .unwrap()
            };
            assert_eq!(pass(&mut failures).await.upserted, 1);
            let event = calendar.events(&calendar_id).remove(0);
            let moved = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
            calendar.edit_event(
                &calendar_id,
                &event.id,
                EventStart::Date(moved),
                Some("calendar-test: TASK – Draft the reply"),
            );
            let counts = pass(&mut failures).await;
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(counts.upserted, 1, "Navigator writes its rendering back");
            let saved = crate::tasks::find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(saved.due_on, Some(moved));
            assert_eq!(saved.title, "Draft the reply");
            let history = crate::tasks::list_events(&pg, task.id).await.unwrap();
            let last = history.last().unwrap();
            assert_eq!(last.source.as_deref(), Some("google"));
            assert_eq!(last.actor_person_id, lawyer, "the creator stands behind an unassigned task's change");
            let event = calendar.events(&calendar_id).remove(0);
            assert!(event.can_write() && event.google_edit().is_none());
            let again = pass(&mut failures).await;
            assert_eq!((again.upserted, failures.len()), (0, 0));
        })
        .await;
    }

    #[tokio::test]
    async fn notes_and_deletion_in_google_reach_the_task_and_navigators_own_removal_does_not() {
        use cloud::calendar::{CalendarService, FakeCalendar};
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let lawyer = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Lawyer',$2,'lawyer')")
                .bind(lawyer)
                .bind(format!("{lawyer}@example.com"))
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
                .bind(lawyer)
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let due = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
            let new_task = |title: &str| crate::tasks::NewProjectTask {
                title: title.into(),
                body: Some("Two pages.".into()),
                assignee_id: None,
                due_on: Some(due),
                filing: None,
            };
            let deleted = crate::tasks::create(&pg, project_id, lawyer, &new_task("Draft the reply outline"))
                .await
                .unwrap();
            let finished = crate::tasks::create(&pg, project_id, lawyer, &new_task("Pull the docket"))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            let calendar_id = calendar.create_calendar("calendar-test", "America/Los_Angeles").await.unwrap().id;
            let mut failures = Vec::new();
            let pass = async |failures: &mut Vec<String>| {
                reconcile(
                    &pg,
                    &calendar,
                    TaskTarget { calendar_id: &calendar_id, guests: None, zone: chrono_tz::America::Los_Angeles },
                    project_id,
                    "calendar-test",
                    false,
                    failures,
                )
                .await
                .unwrap()
            };
            assert_eq!(pass(&mut failures).await.upserted, 2);
            let event_of = |id: Uuid| {
                calendar
                    .events(&calendar_id)
                    .into_iter()
                    .find(|event| event.private_properties[TASK_ID_KEY] == id.to_string())
                    .unwrap()
            };
            // Notes edited in Google become the task's body.
            calendar.set_event_description(&calendar_id, &event_of(deleted.id).id, "Two pages.<br>Cite the order.");
            pass(&mut failures).await;
            assert!(failures.is_empty(), "{failures:?}");
            let saved = crate::tasks::find_by_id(&pg, deleted.id).await.unwrap();
            assert_eq!(saved.body.as_deref(), Some("Two pages.\nCite the order."));
            assert!(event_of(deleted.id).can_write());
            // Checked off in Navigator: Navigator removes the event itself, and nothing reads that as a deletion.
            let actor = lawyer;
            crate::tasks::transition(&pg, finished.id, actor, TaskState::InProgress).await.unwrap();
            crate::tasks::transition(&pg, finished.id, actor, TaskState::Done).await.unwrap();
            assert_eq!(pass(&mut failures).await.deleted, 1);
            // Deleted in Google: the task is checked off with a note.
            calendar.remove_event(&calendar_id, &event_of(deleted.id).id);
            let counts = pass(&mut failures).await;
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(counts.upserted, 0, "the event is not recreated");
            let saved = crate::tasks::find_by_id(&pg, deleted.id).await.unwrap();
            assert_eq!(saved.state, TaskState::Done);
            assert!(saved.body.as_deref().is_some_and(|body| body.starts_with("Two pages.\nCite the order.\n\nDeleted in Google Calendar on ")), "{:?}", saved.body);
            let history = crate::tasks::list_events(&pg, deleted.id).await.unwrap();
            assert_eq!(history.last().unwrap().source.as_deref(), Some("google"));
            let finished = crate::tasks::find_by_id(&pg, finished.id).await.unwrap();
            assert_eq!(finished.body.as_deref(), Some("Two pages."));
            let again = pass(&mut failures).await;
            assert_eq!((again.upserted, again.deleted, failures.len()), (0, 0, 0));
        })
        .await;
    }

    /// A dry run writes nothing; reminders changed in Google become the task's own; a duplicated copy is named and left
    /// alone; a matter that keeps its tasks off its calendar loses their events until it puts them back.
    #[tokio::test]
    async fn dry_runs_google_reminders_duplicates_and_the_opt_out() {
        use cloud::calendar::{CalendarService, FakeCalendar, ProjectGuestPolicy};
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let lawyer = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Lawyer',$2,'lawyer')")
                .bind(lawyer)
                .bind(format!("{lawyer}@example.com"))
                .execute(pg.pool())
                .await
                .unwrap();
            let task = crate::tasks::create(
                &pg,
                project_id,
                lawyer,
                &crate::tasks::NewProjectTask {
                    title: "Calendar the hearing".into(),
                    body: None,
                    assignee_id: None,
                    due_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 9),
                    filing: None,
                },
            )
            .await
            .unwrap();
            let calendar = FakeCalendar::default();
            let calendar_id = calendar.create_calendar("calendar-test", "America/Los_Angeles").await.unwrap().id;
            let policy = ProjectGuestPolicy { invite_participants: true, ..ProjectGuestPolicy::default() };
            let roster = BTreeMap::from([(lawyer, format!("{lawyer}@example.com"))]);
            let mut failures = Vec::new();
            let pass = async |dry_run: bool, failures: &mut Vec<String>| {
                reconcile(
                    &pg,
                    &calendar,
                    TaskTarget { calendar_id: &calendar_id, guests: Some((&policy, &roster, &roster.keys().copied().collect())), zone: chrono_tz::America::Los_Angeles },
                    project_id,
                    "calendar-test",
                    dry_run,
                    failures,
                )
                .await
                .unwrap()
            };
            assert_eq!(pass(true, &mut failures).await.upserted, 1);
            assert!(calendar.events(&calendar_id).is_empty(), "a dry run writes nothing");
            assert_eq!(pass(false, &mut failures).await.upserted, 1);
            assert_eq!(pass(false, &mut failures).await.in_sync, 1);

            let event = calendar.events(&calendar_id).remove(0);
            calendar.set_event_reminders(&calendar_id, &event.id, vec![30]);
            pass(false, &mut failures).await;
            assert!(failures.is_empty(), "{failures:?}");
            let reminders = crate::reminders::for_project_tasks(&pg, project_id).await.unwrap();
            assert_eq!(reminders.get(&task.id), Some(&vec![30]));

            set_on_calendar(&pg, project_id, false, Some(lawyer)).await.unwrap();
            set_on_calendar(&pg, project_id, false, Some(lawyer)).await.unwrap();
            assert!(opted_out(&pg, project_id).await.unwrap());
            assert_eq!(pass(false, &mut failures).await.deleted, 1);
            assert!(calendar.events(&calendar_id).is_empty());
            let saved = crate::tasks::find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(saved.state, TaskState::Todo, "Navigator's own removal checks nothing off");

            set_on_calendar(&pg, project_id, true, None).await.unwrap();
            assert!(!opted_out(&pg, project_id).await.unwrap());
            assert_eq!(pass(false, &mut failures).await.upserted, 1);
            assert!(failures.is_empty(), "{failures:?}");

            let copy = task_event(&task, "calendar-test", &[]).unwrap();
            calendar.put_event(&calendar_id, "duplicate-copy", copy);
            let counts = pass(false, &mut failures).await;
            assert_eq!((counts.upserted, counts.deleted), (0, 0));
            assert!(failures.iter().any(|f| f.contains("ambiguous calendar copies")), "{failures:?}");

        })
        .await;
    }

    /// Rule 1: a finished task's event that a lawyer edited in Google, or one written before Navigator recorded its
    /// writes, is removed on the next pass, never refused.
    #[tokio::test]
    async fn edited_events_of_finished_tasks_are_removed_not_refused() {
        use cloud::calendar::{CalendarService, FakeCalendar};
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let lawyer = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Lawyer',$2,'lawyer')")
                .bind(lawyer)
                .bind(format!("{lawyer}@example.com"))
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
                .bind(lawyer)
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let new_task = |title: &str| crate::tasks::NewProjectTask {
                title: title.into(),
                body: None,
                assignee_id: None,
                due_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 9),
                filing: None,
            };
            let edited = crate::tasks::create(&pg, project_id, lawyer, &new_task("Pull the docket"))
                .await
                .unwrap();
            let legacy = crate::tasks::create(&pg, project_id, lawyer, &new_task("Serve the notice"))
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            let calendar_id = calendar.create_calendar("calendar-test", "America/Los_Angeles").await.unwrap().id;
            let mut failures = Vec::new();
            let pass = async |failures: &mut Vec<String>| {
                reconcile(
                    &pg,
                    &calendar,
                    TaskTarget { calendar_id: &calendar_id, guests: None, zone: chrono_tz::America::Los_Angeles },
                    project_id,
                    "calendar-test",
                    false,
                    failures,
                )
                .await
                .unwrap()
            };
            assert_eq!(pass(&mut failures).await.upserted, 2);
            for task in [&edited, &legacy] {
                crate::tasks::transition(&pg, task.id, lawyer, TaskState::InProgress).await.unwrap();
                crate::tasks::transition(&pg, task.id, lawyer, TaskState::Done).await.unwrap();
            }
            for event in calendar.events(&calendar_id) {
                if event.private_properties[TASK_ID_KEY] == edited.id.to_string() {
                    calendar.set_event_description(&calendar_id, &event.id, "Edited by hand.");
                } else {
                    calendar.forget_baseline(&calendar_id, &event.id);
                }
            }
            let counts = pass(&mut failures).await;
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(counts.deleted, 2);
            assert!(calendar.events(&calendar_id).is_empty());
        })
        .await;
    }
    /// An edit or deletion older than the task, an edit that changes no field Navigator keeps, and an event naming
    /// no task all leave the task as it is.
    #[tokio::test]
    async fn google_changes_that_say_nothing_new_leave_the_task_alone() {
        use crate::deadline_calendar::fault_tests::Matter;
        use cloud::calendar::CalendarService as _;
        crate::test_support::with_postgres(async {
            let m = Matter::open().await;
            let lawyer = m.lawyer().await;
            let new = crate::tasks::NewProjectTask {
                title: "Draft the outline".into(),
                body: None,
                assignee_id: None,
                due_on: chrono::NaiveDate::from_ymd_opt(2099, 12, 9),
                filing: None,
            };
            let task = crate::tasks::create(&m.pg, m.project, lawyer, &new)
                .await
                .unwrap();
            let created = m
                .calendar
                .create_calendar("calendar-test", "America/Los_Angeles")
                .await;
            let calendar_id = created.unwrap().id;
            let google = &m.calendar.inner;
            let pass = async |dry_run: bool| {
                let zone = chrono_tz::America::Los_Angeles;
                let target = TaskTarget {
                    calendar_id: &calendar_id,
                    guests: None,
                    zone,
                };
                let mut failures = Vec::new();
                let pass = reconcile(
                    &m.pg,
                    &m.calendar,
                    target,
                    m.project,
                    "calendar-test",
                    dry_run,
                    &mut failures,
                );
                let counts = pass.await;
                assert_eq!(failures, [""; 0]);
                counts
            };
            let saved = async || crate::tasks::find_by_id(&m.pg, task.id).await.unwrap();
            assert_eq!(pass(false).await.unwrap().upserted, 1);
            let event = google.events(&calendar_id).remove(0);

            google.set_event_look(&calendar_id, &event.id, Some("Room 2"), Some("4"));
            pass(false).await.unwrap();
            assert_eq!(saved().await.updated_at, task.updated_at);

            m.execute(
                "ALTER TABLE project_task DISABLE TRIGGER USER; \
                 UPDATE project_task SET updated_at = now() + interval '1 day'; \
                 ALTER TABLE project_task ENABLE TRIGGER USER",
            )
            .await;
            let day = cloud::calendar::EventStart::Date(new.due_on.unwrap());
            google.edit_event(&calendar_id, &event.id, day, Some("Renamed in Google"));
            pass(false).await.unwrap();
            assert_eq!(saved().await.title, task.title);

            let mut unnamed = task_event(&task, "calendar-test", &[]).unwrap();
            unnamed.private_properties.remove(TASK_ID_KEY);
            google.put_event(&calendar_id, "unnamed", unnamed);
            assert_eq!(pass(false).await.unwrap().deleted, 0);
            assert_eq!(google.events(&calendar_id).len(), 2);

            google.remove_event(&calendar_id, &event.id);
            assert_eq!(pass(false).await.unwrap().upserted, 1);
            assert_eq!(saved().await.state, TaskState::Todo);

            for state in [TaskState::InProgress, TaskState::Done] {
                crate::tasks::transition(&m.pg, task.id, lawyer, state)
                    .await
                    .unwrap();
            }
            assert_eq!(pass(true).await.unwrap().deleted, 1);
            assert_eq!(
                google.events(&calendar_id).len(),
                2,
                "a dry run removes nothing"
            );

            m.calendar.fail(&["mirrored_events"]);
            assert!(pass(false).await.unwrap_err().contains("503"));
        })
        .await;
    }

    /// A pass that cannot read or write the store says so: no failed statement
    /// is reported as a clean pass.
    #[tokio::test]
    async fn a_pass_reports_every_statement_the_database_refuses() {
        use cloud::calendar::{CalendarService as _, EventStart, FakeCalendar};
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let db = crate::application_store::ApplicationStore::uninitialized();
            let lawyer = crate::persons::NewPerson::with_role(
                "Sample Lawyer",
                "task-pass@example.test",
                crate::persons::Role::Lawyer,
            );
            let lawyer = crate::persons::create(&db, &lawyer).await.unwrap().id;
            crate::projects::add_participation(&db, project_id, lawyer, "lawyer")
                .await
                .unwrap();
            let due = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
            let task = crate::tasks::NewProjectTask {
                title: "Draft the reply outline".into(),
                body: None,
                assignee_id: None,
                due_on: Some(due),
                filing: None,
            };
            crate::tasks::create(&pg, project_id, lawyer, &task)
                .await
                .unwrap();
            let calendar = std::sync::Arc::new(FakeCalendar::default());
            let created = calendar.create_calendar("calendar-test", "America/Los_Angeles");
            let calendar_id = created.await.unwrap().id;
            let pass = |pg: crate::postgres::PostgresDb| {
                let (calendar, calendar_id) = (calendar.clone(), calendar_id.clone());
                async move {
                    let target = TaskTarget {
                        calendar_id: &calendar_id,
                        guests: None,
                        zone: chrono_tz::America::Los_Angeles,
                    };
                    let mut failures = Vec::new();
                    let done = reconcile(
                        &pg,
                        calendar.as_ref(),
                        target,
                        project_id,
                        "calendar-test",
                        false,
                        &mut failures,
                    )
                    .await;
                    done.is_err() || !failures.is_empty()
                }
            };
            assert!(!pass(pg.clone()).await);
            let mut moved = due;
            let unreported = crate::faulty_postgres::unreported_failures(&pg, &mut |_, pg| {
                moved = moved.succ_opt().unwrap();
                let event = calendar.events(&calendar_id).remove(0);
                calendar.edit_event(&calendar_id, &event.id, EventStart::Date(moved), None);
                Box::pin(pass(pg))
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }
}
