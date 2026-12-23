//! The calendar mirrors when PostgreSQL or Google refuses a step: the pass
//! names what failed, keeps what it cannot settle, and never loses an event
//! or a lawyer's edit. [`FaultyCalendar`] is a [`FakeCalendar`] whose named
//! operations fail.

use std::collections::BTreeSet;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::FixedOffset;
use cloud::calendar::{
    CalendarEventBackup, CalendarMember, CalendarRole, EventStart, FakeCalendar, ProjectCalendar,
    ProjectCalendarEvent, ProjectGuestPolicy, WatchedChannel,
};

use super::*;
use crate::postgres::PostgresDb;
use crate::project_deadlines::NewDeadline;
use crate::tasks::{NewProjectTask, TaskState};
use crate::test_support::{accept_writes, hide_table, refuse_writes, restore_table, with_postgres};

/// A [`FakeCalendar`] that answers 503 for each operation named in `down`,
/// and drops deletions silently while `delete_event` is named in `lost`.
#[derive(Default)]
pub(crate) struct FaultyCalendar {
    pub(crate) inner: FakeCalendar,
    down: Mutex<BTreeSet<&'static str>>,
    lost: Mutex<bool>,
    /// Events that replace the calendar's after its next backup read.
    pub(crate) late: Mutex<Option<Vec<CalendarEventBackup>>>,
}

impl FaultyCalendar {
    /// Fail exactly these operations from now on.
    pub(crate) fn fail(&self, operations: &[&'static str]) {
        *self.down.lock().unwrap() = operations.iter().copied().collect();
    }

    fn check(&self, action: &'static str) -> Result<(), CalendarError> {
        if self.down.lock().unwrap().contains(action) {
            return Err(CalendarError::Api {
                action,
                status: 503,
            });
        }
        Ok(())
    }
}

// One line for each delegated operation keeps the double readable.
#[rustfmt::skip]
#[async_trait]
impl CalendarService for FaultyCalendar {
    async fn find_calendar(&self, summary: &str) -> Result<Option<ProjectCalendar>, CalendarError> { self.check("find_calendar")?; self.inner.find_calendar(summary).await }
    async fn create_calendar(&self, summary: &str, timezone: &str) -> Result<ProjectCalendar, CalendarError> { self.check("create_calendar")?; self.inner.create_calendar(summary, timezone).await }
    async fn reconcile_calendar_timezone(&self, code: &str, id: &str, timezone: &str) -> Result<(), CalendarError> { self.check("reconcile_calendar_timezone")?; self.inner.reconcile_calendar_timezone(code, id, timezone).await }
    async fn calendar_exists(&self, id: &str) -> Result<bool, CalendarError> { self.check("calendar_exists")?; self.inner.calendar_exists(id).await }
    async fn calendar_etag(&self, id: &str) -> Result<Option<String>, CalendarError> { self.check("calendar_etag")?; self.inner.calendar_etag(id).await }
    async fn delete_calendar(&self, id: &str, etag: &str) -> Result<(), CalendarError> { self.check("delete_calendar")?; self.inner.delete_calendar(id, etag).await }
    async fn verify_retirement_acl(&self, id: &str, owner: &str) -> Result<(), CalendarError> { self.check("verify_retirement_acl")?; self.inner.verify_retirement_acl(id, owner).await }
    async fn owned_calendar_codes(&self) -> Result<BTreeMap<String, String>, CalendarError> { self.check("owned_calendar_codes")?; self.inner.owned_calendar_codes().await }
    async fn members(&self, id: &str) -> Result<Vec<CalendarMember>, CalendarError> { self.check("members")?; self.inner.members(id).await }
    async fn set_member_role(&self, id: &str, email: &str, role: CalendarRole) -> Result<(), CalendarError> { self.check("set_member_role")?; self.inner.set_member_role(id, email, role).await }
    async fn grant_reader(&self, id: &str, email: &str) -> Result<bool, CalendarError> { self.check("grant_reader")?; self.inner.grant_reader(id, email).await }
    async fn revoke_reader(&self, id: &str, email: &str) -> Result<(), CalendarError> { self.check("revoke_reader")?; self.inner.revoke_reader(id, email).await }
    async fn verify_private_acl(&self, id: &str) -> Result<(), CalendarError> { self.check("verify_private_acl")?; self.inner.verify_private_acl(id).await }
    async fn verify_workspace_member(&self, email: &str) -> Result<(), CalendarError> { self.check("verify_workspace_member")?; self.inner.verify_workspace_member(email).await }
    async fn ensure_reader_calendar(&self, id: &str, email: &str) -> Result<bool, CalendarError> { self.check("ensure_reader_calendar")?; self.inner.ensure_reader_calendar(id, email).await }
    async fn reconcile_project_events(&self, id: &str, code: Option<&str>, members: &BTreeMap<Uuid, String>, assigned: &BTreeSet<Uuid>, policy: &ProjectGuestPolicy) -> Result<(), CalendarError> { self.check("reconcile_project_events")?; self.inner.reconcile_project_events(id, code, members, assigned, policy).await }
    async fn event_backups(&self, id: &str) -> Result<Vec<CalendarEventBackup>, CalendarError> {
        self.check("event_backups")?;
        let read = self.inner.event_backups(id).await;
        if let Some(late) = self.late.lock().unwrap().take() { self.inner.set_event_backups(id, late); }
        read
    }
    async fn events_in_window(&self, id: &str, start: DateTime<FixedOffset>, end: DateTime<FixedOffset>) -> Result<Vec<ProjectCalendarEvent>, CalendarError> { self.check("events_in_window")?; self.inner.events_in_window(id, start, end).await }
    async fn deadline_slot_match(&self, id: &str, event: &CalendarEvent) -> Result<Option<StoredEvent>, CalendarError> { self.check("deadline_slot_match")?; self.inner.deadline_slot_match(id, event).await }
    async fn insert_event(&self, id: &str, event: &CalendarEvent) -> Result<StoredEvent, CalendarError> { self.check("insert_event")?; self.inner.insert_event(id, event).await }
    async fn patch_event(&self, id: &str, previous: &StoredEvent, event: &CalendarEvent) -> Result<StoredEvent, CalendarError> { self.check("patch_event")?; self.inner.patch_event(id, previous, event).await }
    async fn delete_event(&self, id: &str, previous: &StoredEvent) -> Result<(), CalendarError> {
        self.check("delete_event")?;
        if *self.lost.lock().unwrap() { return Ok(()); }
        self.inner.delete_event(id, previous).await
    }
    async fn mirrored_events(&self, id: &str, key: &str, value: &str) -> Result<Vec<StoredEvent>, CalendarError> { self.check("mirrored_events")?; self.inner.mirrored_events(id, key, value).await }
    async fn event(&self, id: &str, event_id: &str) -> Result<Option<StoredEvent>, CalendarError> { self.check("event")?; self.inner.event(id, event_id).await }
    async fn watch_events(&self, id: &str, channel: &str, address: &str, token: &str) -> Result<WatchedChannel, CalendarError> { self.check("watch_events")?; self.inner.watch_events(id, channel, address, token).await }
    async fn stop_channel(&self, channel: &str, resource: &str) -> Result<(), CalendarError> { self.check("stop_channel")?; self.inner.stop_channel(channel, resource).await }
}

pub(crate) struct Matter {
    pub(crate) db: ApplicationStore,
    pub(crate) pg: PostgresDb,
    pub(crate) calendar: FaultyCalendar,
    pub(crate) project: Uuid,
}

impl Matter {
    pub(crate) async fn open() -> Self {
        let (project, _) = crate::test_support::seed_calendar_project().await;
        Self {
            db: ApplicationStore::uninitialized(),
            pg: PostgresDb::application().await.unwrap(),
            calendar: FaultyCalendar::default(),
            project,
        }
    }

    async fn reconcile(&self, dry_run: bool) -> Result<MirrorReport, MirrorError> {
        reconcile(&self.db, &self.calendar, self.project, None, dry_run).await
    }

    async fn pass_error(&self) -> MirrorError {
        self.reconcile(false).await.unwrap_err()
    }

    async fn pass(&self) -> MirrorReport {
        self.reconcile(false).await.unwrap()
    }

    pub(crate) async fn calendar_id(&self) -> String {
        let project = find_project(&self.db, self.project).await.unwrap();
        project.calendar_id.unwrap()
    }

    async fn events(&self) -> Vec<StoredEvent> {
        self.calendar.inner.events(&self.calendar_id().await)
    }

    /// The one event mirroring `id`, a deadline's or a task's.
    async fn event_of(&self, id: Uuid) -> StoredEvent {
        let mut events = self.events().await;
        events.retain(|event| {
            event
                .private_properties
                .values()
                .any(|v| *v == id.to_string())
        });
        assert_eq!(events.len(), 1);
        events.remove(0)
    }

    /// A reviewed deadline, due 2099 so it stays upcoming.
    async fn deadline(&self, title: &str, category: &str) -> Deadline {
        let row = project_deadlines::create(
            &self.db,
            &NewDeadline {
                project_id: self.project,
                title: Some(title.into()),
                description: Some("Sample notes.".into()),
                hearing: None,
                effort_minutes: None,
                due_on: None,
                due_at: "2099-11-02T17:00:00-08:00".into(),
                authority_kind: "internal".into(),
                authority: "Matter work plan".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: None,
                calendar_role: "firm".into(),
                category: Some(category.into()),
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
                filing: None,
            },
        )
        .await
        .unwrap();
        self.reload(row.id).await
    }

    async fn reload(&self, id: Uuid) -> Deadline {
        let row = project_deadlines::find(&self.db, self.project, id).await;
        row.unwrap().unwrap()
    }

    async fn task(&self, title: &str) -> crate::tasks::ProjectTask {
        let task = NewProjectTask {
            title: title.into(),
            body: None,
            assignee_id: None,
            due_on: "2099-12-09".parse().ok(),
            filing: None,
        };
        crate::tasks::create(&self.pg, self.project, self.lawyer().await, &task)
            .await
            .unwrap()
    }

    /// The matter's one Lawyer, admitted to its Firm and confirmed.
    pub(crate) async fn lawyer(&self) -> Uuid {
        sqlx::query_scalar(
            "WITH p AS (INSERT INTO person (name,email,role,email_confirmed) VALUES \
             ('Sample Lawyer','sample@calendar.test','lawyer',true) \
             ON CONFLICT DO NOTHING RETURNING id), \
             r AS (INSERT INTO person_project_role (person_id,project_id,participation) \
             SELECT id,$1,'lawyer' FROM p), \
             f AS (INSERT INTO person_firm_role (person_id,firm_id,membership) \
             SELECT p.id,j.firm_id,'lawyer' FROM p, project j WHERE j.id=$1) \
             SELECT id FROM p UNION ALL SELECT id FROM person WHERE email='sample@calendar.test'",
        )
        .bind(self.project)
        .fetch_one(self.pg.pool())
        .await
        .unwrap()
    }

    pub(crate) async fn execute(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(self.pg.pool()).await.unwrap();
    }

    async fn links(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM project_calendar_event_link")
            .fetch_one(self.pg.pool())
            .await
            .unwrap()
    }

    /// An event carrying this mirror's marker and an outside guest Navigator
    /// never invited: someone else's meeting material.
    async fn put_outside_meeting(&self, event_id: &str, marker: &str, key: &str, id: Uuid) {
        let mut event = CalendarEvent {
            summary: "Outside meeting".into(),
            description: None,
            location: None,
            color_id: None,
            start: DateTime::parse_from_rfc3339("2099-12-01T10:00:00-08:00").unwrap(),
            timing: cloud::calendar::EventTiming::Due,
            sequence: 0,
            cancelled: false,
            reminder_minutes: Vec::new(),
            private_properties: BTreeMap::new(),
        };
        for (key, value) in [
            (MARKER_KEY, marker),
            (key, id.to_string().as_str()),
            ("nv_invited_outside", "outside@example.com"),
        ] {
            event.private_properties.insert(key.into(), value.into());
        }
        let calendar_id = self.calendar_id().await;
        self.calendar.inner.put_event(&calendar_id, event_id, event);
    }
}

fn mentions(failures: &[String], id: Uuid, text: &str) -> bool {
    let id = id.to_string();
    failures.iter().any(|f| f.contains(&id) && f.contains(text))
}

#[tokio::test]
async fn a_store_that_cannot_be_read_stops_the_pass_before_the_calendar_changes() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        // Before the matter has a calendar, a dry run plans from the rows alone.
        for table in [
            "project_deadlines",
            "firm_calendar_settings",
            "project_deadline_reminders",
        ] {
            hide_table(&matter.pg, table).await;
            let planned = matter.reconcile(true).await;
            assert!(matches!(planned, Err(MirrorError::Db(_))));
            restore_table(&matter.pg, table).await;
        }
        assert_eq!(matter.pass().await.upserted, [row.id]);
        let before = matter.events().await;
        for table in [
            "project_deadlines",
            "firm_calendar_settings",
            "project_deadline_reminders",
            "project_calendar_guest_override",
        ] {
            for dry_run in [true, false] {
                hide_table(&matter.pg, table).await;
                let refused = matter.reconcile(dry_run).await;
                assert!(matches!(refused, Err(MirrorError::Db(_))));
                restore_table(&matter.pg, table).await;
            }
        }
        hide_table(&matter.pg, "project").await;
        assert!(matches!(matter.pass_error().await, MirrorError::Db(_)));
        assert!(matches!(open_projects().await, Err(MirrorError::Db(_))));
        restore_table(&matter.pg, "project").await;
        assert_eq!(matter.events().await, before);
        assert_eq!(matter.pass().await.in_sync, 1);

        let unknown = reconcile(&matter.db, &matter.calendar, Uuid::now_v7(), None, false).await;
        assert!(matches!(unknown, Err(MirrorError::NotFound)));
        let unknown = ensure_calendar(&matter.db, Uuid::now_v7(), &matter.calendar).await;
        assert!(matches!(unknown, Err(MirrorError::NotFound)));

        // A named source document that cannot be read is an error, not an unnamed one.
        let mut cited = row;
        cited.source_document_id = Some(Uuid::now_v7());
        hide_table(&matter.pg, "asset").await;
        let names = source_document_names(&matter.db, &[cited]).await;
        assert!(matches!(names, Err(MirrorError::Db(_))));
    })
    .await;
}

#[tokio::test]
async fn a_calendar_that_cannot_be_created_or_recorded_is_an_error() {
    with_postgres(async {
        let matter = Matter::open().await;
        matter.calendar.fail(&["create_calendar"]);
        assert!(matches!(
            matter.pass_error().await,
            MirrorError::Calendar(_)
        ));
        matter.calendar.fail(&[]);
        refuse_writes(&matter.pg, "project").await;
        assert!(matches!(matter.pass_error().await, MirrorError::Db(_)));
        accept_writes(&matter.pg, "project").await;
        // The calendar Google already made is adopted, not duplicated.
        assert_eq!(matter.pass().await.outcome, MirrorOutcome::Mirrored);
        assert_eq!(matter.calendar.inner.created(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_refused_calendar_write_names_the_row_and_the_next_pass_finishes_it() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        matter.calendar.fail(&["insert_event"]);
        let report = matter.pass().await;
        assert!(mentions(&report.failures, task.id, "insert_event"));
        assert!(matter.events().await.is_empty());
        for operation in ["insert_event", "deadline_slot_match"] {
            matter.calendar.fail(&[operation]);
            let report = matter.pass().await;
            assert!(report.upserted.is_empty());
            assert!(mentions(&report.failures, row.id, operation));
            assert!(!matter
                .events()
                .await
                .iter()
                .any(|event| source_id(event) == Some(row.id)));
        }
        matter.calendar.fail(&[]);
        let report = matter.pass().await;
        assert!(report.failures.is_empty());
        assert_eq!(matter.events().await.len(), 2);

        // A changed row whose event cannot be patched keeps its old event.
        let patch = project_deadlines::DeadlinePatch {
            title: Some(Some("Planning call".into())),
            ..Default::default()
        };
        project_deadlines::update(&matter.db, matter.project, row.id, &patch)
            .await
            .unwrap();
        let patch = crate::tasks::TaskUpdate {
            title: Some("Draft the brief".into()),
            ..Default::default()
        };
        let lawyer = matter.lawyer().await;
        crate::tasks::update(&matter.pg, matter.project, task.id, lawyer, &patch)
            .await
            .unwrap();
        let before = matter.events().await;
        matter.calendar.fail(&["patch_event"]);
        let report = matter.pass().await;
        assert!(mentions(&report.failures, row.id, "patch_event"));
        assert!(mentions(&report.failures, task.id, "patch_event"));
        assert_eq!(report.tasks.upserted, 0);
        assert_eq!(matter.events().await, before);
        matter.calendar.fail(&[]);
        let report = matter.pass().await;
        assert_eq!((report.upserted.len(), report.tasks.upserted), (1, 1));

        // A cancelled row whose event cannot be removed says so until it is gone.
        project_deadlines::cancel(&matter.db, matter.project, row.id)
            .await
            .unwrap();
        let event = matter.event_of(row.id).await;
        for state in [TaskState::InProgress, TaskState::Done] {
            let lawyer = matter.lawyer().await;
            crate::tasks::transition(&matter.pg, task.id, lawyer, state)
                .await
                .unwrap();
        }
        matter.calendar.fail(&["delete_event"]);
        let report = matter.pass().await;
        assert!(report.deleted.is_empty());
        assert_eq!(report.tasks.deleted, 0);
        assert_eq!(
            report
                .failures
                .iter()
                .filter(|f| f.contains("delete_event"))
                .count(),
            2
        );
        matter.calendar.fail(&[]);
        *matter.calendar.lost.lock().unwrap() = true;
        let report = matter.pass().await;
        assert!(report.deleted.is_empty());
        let still = format!("event {}: still present after cancellation", event.id);
        assert!(report.failures.contains(&still));
        *matter.calendar.lost.lock().unwrap() = false;
        assert_eq!(matter.pass().await.deleted, [event.id]);
        assert!(matter.events().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn unrecorded_event_links_are_reported_without_stopping_the_pass() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        let links = "project_calendar_event_link";
        hide_table(&matter.pg, links).await;
        let report = matter.pass().await;
        assert_eq!(report.upserted, [row.id]);
        assert_eq!(report.tasks.upserted, 1);
        assert!(report
            .failures
            .iter()
            .any(|f| f.starts_with("calendar links: ")));
        assert!(report
            .failures
            .iter()
            .any(|f| f.starts_with("task calendar links: ")));
        let event = matter.event_of(row.id).await;
        assert!(report
            .failures
            .iter()
            .any(|f| f.starts_with(&format!("event {}: ", event.id))));
        // The events are there; a second pass still cannot record them.
        let report = matter.pass().await;
        assert_eq!((report.in_sync, report.tasks.in_sync), (1, 1));
        let task_event = matter.event_of(task.id).await;
        let named = format!("task event {}: ", task_event.id);
        assert!(report.failures.iter().any(|f| f.starts_with(&named)));
        restore_table(&matter.pg, links).await;
        assert!(matter.pass().await.failures.is_empty());
        assert_eq!(matter.links().await, 2);

        // Navigator removes both events but cannot forget their links.
        project_deadlines::cancel(&matter.db, matter.project, row.id)
            .await
            .unwrap();
        for state in [TaskState::InProgress, TaskState::Done] {
            let lawyer = matter.lawyer().await;
            crate::tasks::transition(&matter.pg, task.id, lawyer, state)
                .await
                .unwrap();
        }
        matter
            .execute(
                "CREATE FUNCTION keep_link() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'synthetic refusal'; END $$; \
                 CREATE TRIGGER keep_link BEFORE DELETE ON project_calendar_event_link \
                 FOR EACH ROW EXECUTE FUNCTION keep_link()",
            )
            .await;
        let report = matter.pass().await;
        assert_eq!(report.deleted, std::slice::from_ref(&event.id));
        assert_eq!(report.tasks.deleted, 1);
        for event in [&event.id, &task_event.id] {
            assert!(report.failures.iter().any(|f| f.contains(event.as_str())));
        }
        // Nor can the next pass, which finds the rows already finished.
        let report = matter.pass().await;
        assert_eq!(report.failures.len(), 2);
        assert_eq!(matter.links().await, 2);
        matter
            .execute("DROP TRIGGER keep_link ON project_calendar_event_link")
            .await;
        assert!(matter.pass().await.failures.is_empty());
        assert_eq!(matter.links().await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_google_edit_the_store_refuses_is_kept_for_the_next_pass() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        matter.pass().await;
        let calendar_id = matter.calendar_id().await;
        let moved = DateTime::parse_from_rfc3339("2099-11-05T10:00:00-08:00").unwrap();
        let edit = async |id: Uuid, title: &str| {
            let event = matter.event_of(id).await.id;
            let title = format!("calendar-test: {title}");
            let start = EventStart::Time(moved);
            matter
                .calendar
                .inner
                .edit_event(&calendar_id, &event, start, Some(&title));
        };
        edit(row.id, "Planning call").await;
        edit(task.id, "Draft the brief").await;
        for table in ["project_deadlines", "project_task"] {
            refuse_writes(&matter.pg, table).await;
        }
        let report = matter.pass().await;
        for id in [row.id, task.id] {
            assert!(mentions(
                &report.failures,
                id,
                "change from Google Calendar"
            ));
        }
        assert_eq!(matter.reload(row.id).await.title, row.title);
        for table in ["project_deadlines", "project_task"] {
            accept_writes(&matter.pg, table).await;
        }
        // History that cannot carry its Google source does not hold the edit back.
        matter
            .execute(
                "CREATE FUNCTION refuse_source() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'synthetic source refusal'; END $$; \
                 CREATE TRIGGER refuse_source BEFORE UPDATE ON project_deadline_events \
                 FOR EACH ROW EXECUTE FUNCTION refuse_source()",
            )
            .await;
        let report = matter.pass().await;
        assert!(report.failures.is_empty());
        assert_eq!(
            matter.reload(row.id).await.title.as_deref(),
            Some("Planning call")
        );
        let task = crate::tasks::find_by_id(&matter.pg, task.id).await.unwrap();
        assert_eq!(task.title, "Draft the brief");
        assert_eq!(task.due_on, Some(moved.date_naive()));

        // The same holds for a deletion made in Google.
        let event = matter.event_of(row.id).await.id;
        matter.calendar.inner.remove_event(&calendar_id, &event);
        matter.pass().await;
        let cancelled = matter.reload(row.id).await;
        assert_eq!(cancelled.status, project_deadlines::STATUS_CANCELLED);
    })
    .await;
}

#[tokio::test]
async fn a_google_deletion_waits_until_google_and_the_store_can_both_answer() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        matter.pass().await;
        let calendar_id = matter.calendar_id().await;
        for id in [row.id, task.id] {
            let event = matter.event_of(id).await.id;
            matter.calendar.inner.remove_event(&calendar_id, &event);
        }
        matter.calendar.fail(&["event", "insert_event"]);
        let report = matter.pass().await;
        assert_eq!(
            report
                .failures
                .iter()
                .filter(|f| f.contains("while event"))
                .count(),
            2
        );
        assert_eq!(matter.links().await, 2);
        assert_eq!(
            matter.reload(row.id).await.status,
            project_deadlines::STATUS_OPEN
        );

        matter.calendar.fail(&["insert_event"]);
        for table in ["project_deadlines", "project_task"] {
            refuse_writes(&matter.pg, table).await;
        }
        let report = matter.pass().await;
        for id in [row.id, task.id] {
            assert!(mentions(
                &report.failures,
                id,
                "deletion in Google Calendar"
            ));
        }
        assert_eq!(matter.links().await, 2);
        for table in ["project_deadlines", "project_task"] {
            accept_writes(&matter.pg, table).await;
        }
        matter.calendar.fail(&[]);
        assert!(matter.pass().await.failures.is_empty());
        assert_eq!(
            matter.reload(row.id).await.status,
            project_deadlines::STATUS_CANCELLED
        );
        let task = crate::tasks::find_by_id(&matter.pg, task.id).await.unwrap();
        assert_eq!(task.state, TaskState::Done);
        assert_eq!(matter.links().await, 0);
        assert!(matter.events().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn google_reminders_the_store_refuses_are_named_and_not_overwritten() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        matter.pass().await;
        let calendar_id = matter.calendar_id().await;
        for id in [row.id, task.id] {
            let event = matter.event_of(id).await.id;
            matter
                .calendar
                .inner
                .set_event_reminders(&calendar_id, &event, vec![45]);
        }
        let planned = matter.reconcile(true).await.unwrap();
        assert!(planned.failures.is_empty());
        for table in ["project_deadline_reminders", "project_task_reminders"] {
            refuse_writes(&matter.pg, table).await;
        }
        let report = matter.pass().await;
        for id in [row.id, task.id] {
            assert!(mentions(&report.failures, id, "reminders from Google"));
        }
        let chosen = crate::reminders::for_project_deadlines(matter.project)
            .await
            .unwrap();
        assert!(chosen.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_unverified_roster_leaves_every_event_as_it_was() {
    with_postgres(async {
        let matter = Matter::open().await;
        matter.lawyer().await;
        let row = matter.deadline("Status call", "call").await;
        let task = matter.task("Draft the reply outline").await;
        crate::project_calendar::set_invite_participants(&matter.pg, matter.project, true)
            .await
            .unwrap();
        crate::firms::set_calendar_owner(
            &matter.db,
            crate::persons::Role::Owner,
            None,
            find_project(&matter.db, matter.project)
                .await
                .unwrap()
                .firm_id
                .unwrap(),
            cloud::calendar::FAKE_CALENDAR_OWNER,
        )
        .await
        .unwrap();
        assert!(matter.pass().await.failures.is_empty());
        for id in [row.id, task.id] {
            assert_eq!(matter.event_of(id).await.managed_guest_count(), 1);
        }
        let before = matter.events().await;
        matter.calendar.fail(&["verify_workspace_member"]);
        let report = matter.pass().await;
        assert!(mentions(
            &report.failures,
            row.id,
            "verify_workspace_member"
        ));
        assert_eq!(report.tasks.in_sync, 1);
        assert_eq!(matter.events().await, before);

        // A finished deadline still ahead keeps its event and drops its guests.
        matter.calendar.fail(&[]);
        project_deadlines::complete(&matter.db, matter.project, row.id)
            .await
            .unwrap();
        assert!(matter.pass().await.failures.is_empty());
        let finished = matter.event_of(row.id).await;
        assert!(finished.has_project_guests());
        assert_eq!(finished.managed_guest_count(), 0);
    })
    .await;
}

#[tokio::test]
async fn tasks_that_cannot_be_read_leave_the_deadline_pass_standing() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        matter.task("Draft the reply outline").await;
        for table in [
            "project_task_calendar_opt_out",
            "project_task",
            "project_task_reminders",
        ] {
            hide_table(&matter.pg, table).await;
            let report = matter.pass().await;
            assert!(report.failures.iter().any(|f| f.starts_with("tasks: ")));
            assert_eq!(report.tasks.upserted, 0);
            restore_table(&matter.pg, table).await;
        }
        assert_eq!(matter.event_of(row.id).await.managed_guest_count(), 0);
        assert_eq!(matter.pass().await.tasks.upserted, 1);
    })
    .await;
}

#[tokio::test]
async fn someone_elses_meeting_material_is_never_written_or_removed() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        let gone = matter.deadline("Planning notes", "internal").await;
        let task = matter.task("Draft the reply outline").await;
        project_deadlines::cancel(&matter.db, matter.project, gone.id)
            .await
            .unwrap();
        ensure_calendar(&matter.db, matter.project, &matter.calendar)
            .await
            .unwrap();
        for (event, id) in [("held-open", row.id), ("held-gone", gone.id)] {
            matter
                .put_outside_meeting(event, MARKER_VALUE, DEADLINE_ID_KEY, id)
                .await;
        }
        let (marker, key) = (
            crate::task_calendar::TASK_MARKER_VALUE,
            crate::task_calendar::TASK_ID_KEY,
        );
        matter
            .put_outside_meeting("held-task", marker, key, task.id)
            .await;
        matter
            .put_outside_meeting("held-former-task", marker, key, Uuid::now_v7())
            .await;
        let before = matter.events().await;
        assert_eq!(before.len(), 4);
        let report = matter.pass().await;
        assert!(report.failures.is_empty());
        assert!(report.upserted.is_empty() && report.deleted.is_empty());
        assert_eq!(report.kept.iter().collect::<BTreeSet<_>>().len(), 2);
        assert_eq!((report.tasks.upserted, report.tasks.deleted), (0, 0));
        assert!(report_line(&report).contains(" kept=2"));
        let reviewed = |id| {
            let copy = report
                .event_review
                .iter()
                .find(|copy| copy.deadline_id == Some(id));
            copy.unwrap().verification
        };
        assert_eq!(reviewed(row.id), MirrorVerification::Unverified);
        assert_eq!(matter.events().await, before);
    })
    .await;
}

#[tokio::test]
async fn an_event_whose_source_cannot_be_read_and_an_ambiguous_copy_stay_put() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        matter.pass().await;
        let calendar_id = matter.calendar_id().await;
        let copy = deadline_event(&row, "calendar-test", None, projects::FIRM_CLOCK).unwrap();
        matter
            .calendar
            .inner
            .put_event(&calendar_id, "second-copy", copy.clone());
        for (id, value) in [("no-source", None), ("bad-source", Some("not-an-id"))] {
            let mut event = copy.clone();
            event.private_properties.remove(DEADLINE_ID_KEY);
            if let Some(value) = value {
                event
                    .private_properties
                    .insert(DEADLINE_ID_KEY.into(), value.into());
            }
            matter.calendar.inner.put_event(&calendar_id, id, event);
        }
        let report = matter.pass().await;
        assert!(mentions(
            &report.failures,
            row.id,
            "ambiguous calendar copies"
        ));
        assert!(report.upserted.is_empty() && report.deleted.is_empty());
        let kept: BTreeSet<_> = matter
            .events()
            .await
            .into_iter()
            .map(|event| event.id)
            .collect();
        assert_eq!(kept.len(), 4);
    })
    .await;
}

#[tokio::test]
async fn a_row_no_event_can_carry_is_named_in_the_plan_the_pass_and_a_google_edit() {
    with_postgres(async {
        let matter = Matter::open().await;
        let row = matter.deadline("Status call", "call").await;
        matter.pass().await;
        let calendar_id = matter.calendar_id().await;
        let event = matter.event_of(row.id).await.id;
        matter
            .execute(
                "UPDATE project_deadlines SET calendar_sequence=NULL, \
                 updated_at='2099-01-01T00:00:00Z'",
            )
            .await;
        let overflow = matter.reload(row.id).await;
        assert!(event_sequence(&overflow).is_err());
        let report = matter.pass().await;
        assert!(mentions(&report.failures, row.id, "not mirrorable"));
        assert_eq!(matter.event_of(row.id).await.id, event);

        // Without a calendar the plan names the same row, and one slot is planned once.
        matter.calendar.inner.delete(&calendar_id);
        matter.execute("UPDATE project SET calendar_id=NULL").await;
        let mut twins = Vec::new();
        for _ in 0..2 {
            twins.push(matter.deadline("Planning notes", "internal").await.id);
        }
        let planned = matter.reconcile(true).await.unwrap();
        assert!(planned.creates_calendar);
        assert_eq!(planned.upserted.len(), 1);
        assert!(twins.contains(&planned.upserted[0]));
        assert!(mentions(&planned.failures, row.id, "not mirrorable"));

        let mut unreadable = overflow;
        unreadable.due_at = "not a date".into();
        let error = deadline_event(&unreadable, "calendar-test", None, projects::FIRM_CLOCK);
        assert!(error.unwrap_err().to_string().contains("unreadable due_at"));
    })
    .await;
}
