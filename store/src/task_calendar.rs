//! Tasks on the matter's own Google Calendar (Waleed, 2026-12-05). A dated, open task appears as a Free all-day event
//! in the task color (Graphite), titled `{matter}: TASK – {title}`, beside the matter's deadlines. It sends no invite
//! and no email. Checking the task off, deleting it or clearing its date removes the event; a matter can keep its tasks
//! off its calendar. The deadline mirror runs this after its own pass, so every reconcile (after a write, nightly)
//! covers tasks too.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use chrono::{FixedOffset, TimeZone as _};
use cloud::calendar::{CalendarEvent, CalendarService, EventTiming};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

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
);

/// The matter calendar the task events live on, and who is invited to them.
#[derive(Clone, Copy)]
pub struct TaskTarget<'a> {
    pub calendar_id: &'a str,
    pub guests: Option<TaskGuests<'a>>,
}

/// The same guests as the matter's other events: anyone who asked for every event on their matters, the matter's own
/// switch, or the event's own choice. A roster that could not be read keeps the guests the event had.
fn invite(
    event: &mut CalendarEvent,
    existing: Option<&cloud::calendar::StoredEvent>,
    guests: Option<TaskGuests<'_>>,
) {
    match guests {
        Some((policy, roster)) => {
            let invited = policy.guests(existing.map(|stored| stored.id.as_str()), roster);
            if !invited.is_empty() {
                event.set_project_guests(invited);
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
    let off = opted_out(pg, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let tasks = if off {
        Vec::new()
    } else {
        crate::tasks::list_for_project(pg, project_id)
            .await
            .map_err(|error| error.to_string())?
    };
    let mut reminders = crate::reminders::for_project_tasks(pg, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let mut stored = calendar
        .mirrored_events(calendar_id, MARKER_KEY, TASK_MARKER_VALUE)
        .await
        .map_err(|error| error.to_string())?;
    let mut tasks = tasks;
    if !dry_run
        && adopt_google_edits(pg, project_id, project_code, &tasks, &mut stored, failures).await
    {
        tasks = crate::tasks::list_for_project(pg, project_id)
            .await
            .map_err(|error| error.to_string())?;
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
        let existing = by_task.get(&id).and_then(|copies| copies.first().copied());
        invite(&mut event, existing, target.guests);
        if let Some(stored) = existing {
            if stored.private_properties.get(BODY_SHA_KEY)
                == event.private_properties.get(BODY_SHA_KEY)
                && stored.matches_project_guests(&event)
            {
                counts.in_sync += 1;
                continue;
            }
        }
        if !dry_run {
            let result = match existing {
                Some(stored) => calendar.patch_event(calendar_id, stored, &event).await,
                None => calendar.insert_event(calendar_id, &event).await,
            };
            if let Err(error) = result {
                failures.push(format!("task {id}: {error}"));
                continue;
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
        if !dry_run {
            if let Err(error) = calendar.delete_event(calendar_id, event).await {
                failures.push(format!("task event {}: {error}", event.id));
                continue;
            }
        }
        counts.deleted += 1;
    }
    Ok(counts)
}

/// Apply a date or title a lawyer changed on a task's event in Google Calendar, and let the pass take the event over
/// (Waleed, 2026-12-05: Google edits are applied, not queued). Returns whether any applied.
async fn adopt_google_edits(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
    project_code: &str,
    tasks: &[ProjectTask],
    stored: &mut [cloud::calendar::StoredEvent],
    failures: &mut Vec<String>,
) -> bool {
    use cloud::calendar::EventStart;
    let mut applied = false;
    for event in stored.iter_mut() {
        let Some(edit) = event.google_edit().cloned() else {
            continue;
        };
        let Some(task) = event
            .private_properties
            .get(TASK_ID_KEY)
            .and_then(|id| tasks.iter().find(|task| task.id.to_string() == *id))
        else {
            continue;
        };
        if task.state == TaskState::Done {
            continue;
        }
        let day = match edit.start {
            EventStart::Date(day) => day,
            EventStart::Time(at) => at.date_naive(),
        };
        let rendered = format!("{project_code}: TASK – {}", task.title.trim());
        let title = (edit.summary.trim() != rendered).then(|| {
            let summary = edit.summary.trim();
            let summary = summary
                .strip_prefix(&format!("{project_code}: TASK – "))
                .or_else(|| summary.strip_prefix(&format!("{project_code}:")))
                .unwrap_or(summary);
            summary.trim().to_string()
        });
        let patch = crate::tasks::TaskUpdate {
            title: title.filter(|t| !t.is_empty() && *t != task.title),
            body: None,
            due_on: (task.due_on != Some(day)).then_some(day),
        };
        if patch.title.is_some() || patch.due_on.is_some() {
            if let Err(error) =
                crate::tasks::update_from_google(pg, project_id, task.id, &patch).await
            {
                failures.push(format!(
                    "task {}: change from Google Calendar: {error}",
                    task.id
                ));
                continue;
            }
        }
        *event = event.taken_over();
        applied = true;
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
            deadline_id: None,
            state: TaskState::Todo,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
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
                },
            )
            .await
            .unwrap();
            let calendar = FakeCalendar::default();
            let calendar_id = calendar.create_calendar("calendar-test", "America/Los_Angeles").await.unwrap().id;
            let mut failures = Vec::new();
            let pass = async |failures: &mut Vec<String>| {
                reconcile(&pg, &calendar, TaskTarget { calendar_id: &calendar_id, guests: None }, project_id, "calendar-test", false, failures)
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
}
