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
    pub(crate) async fn deadline(&self, title: &str, category: &str) -> Deadline {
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
async fn a_writer_without_named_event_support_does_not_insert_a_work_block() {
    let calendar = FaultyCalendar::default();
    let start = "2099-12-01T10:00:00-08:00"
        .parse::<DateTime<FixedOffset>>()
        .unwrap();
    let block = CalendarEvent {
        summary: "Synthetic work block".into(),
        description: None,
        location: None,
        color_id: None,
        start,
        timing: cloud::calendar::EventTiming::BusyUntil(start + chrono::TimeDelta::hours(1)),
        sequence: 0,
        cancelled: false,
        reminder_minutes: Vec::new(),
        private_properties: BTreeMap::new(),
    };
    assert!(matches!(
        calendar
            .insert_named_work_block("primary", "focus42", &block)
            .await,
        Err(CalendarError::UnverifiedEvent)
    ));
    assert!(calendar.inner.events("primary").is_empty());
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

#[test]
fn a_mirror_error_keeps_what_the_calendar_pass_reported() {
    let refused = || CalendarError::Api {
        action: "list",
        status: 503,
    };
    let person_id = Uuid::nil();
    for (error, expected) in [
        (ProjectCalendarError::NotFound, "no matter with that id"),
        (
            ProjectCalendarError::Db("unavailable".into()),
            "database: unavailable",
        ),
        (
            ProjectCalendarError::IneligibleGuest {
                person_id,
                reason: "outside_firm_workspace".into(),
            },
            "database: outside_firm_workspace",
        ),
    ] {
        assert_eq!(MirrorError::from(error).to_string(), expected);
    }
    let participant = ProjectCalendarError::Participant {
        person_id,
        source: refused(),
    };
    for error in [ProjectCalendarError::Calendar(refused()), participant] {
        assert!(matches!(
            MirrorError::from(error),
            MirrorError::Calendar(CalendarError::Api { status: 503, .. })
        ));
    }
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

        // An appointment longer than a calendar event can say is refused, not cut short.
        let mut endless = matter.reload(row.id).await;
        endless.calendar_sequence = Some(0);
        endless.hearing =
            serde_json::from_value(serde_json::json!({"duration_minutes": u32::MAX})).unwrap();
        let error = deadline_event(&endless, "calendar-test", None, projects::FIRM_CLOCK);
        assert!(error.unwrap_err().to_string().contains("not mirrorable"));
    })
    .await;
}

impl Matter {
    /// Give the matter's Firm a Workspace calendar owner. Answers the Firm.
    async fn own_calendar(&self) -> Uuid {
        let project = find_project(&self.db, self.project).await.unwrap();
        let firm = project.firm_id.unwrap();
        crate::firms::set_calendar_owner(
            &self.db,
            crate::persons::Role::Owner,
            None,
            firm,
            cloud::calendar::FAKE_CALENDAR_OWNER,
        )
        .await
        .unwrap();
        firm
    }

    /// Refuse each statement of `run` in turn, after `before` puts the matter
    /// back. Answers the statements whose refusal went unreported.
    async fn sweep<Run: std::future::Future<Output = bool> + 'static>(
        self: &std::sync::Arc<Self>,
        before: &'static str,
        run: impl Fn(std::sync::Arc<Self>) -> Run + Copy + 'static,
    ) -> Vec<String> {
        crate::faulty_postgres::unreported_failures(&self.pg, &mut |_, _| {
            let matter = std::sync::Arc::clone(self);
            Box::pin(async move {
                matter.execute(before).await;
                run(matter).await
            })
        })
        .await
    }
}

/// Google moved and retitled a deadline and a task and deleted another of
/// each. Whichever statement fails, the pass says so.
#[tokio::test]
async fn every_refused_statement_of_a_two_way_pass_is_named() {
    with_postgres(async {
        let matter = std::sync::Arc::new(Matter::open().await);
        matter.deadline("Status call", "call").await;
        matter.deadline("Removed notes", "internal").await;
        matter.task("Draft the reply outline").await;
        matter.task("Removed outline").await;
        let undated = matter.task("Undated outline").await;
        matter
            .execute(
                "SELECT set_config('navigator.project_task_actor',id::text,true), \
                 set_config('navigator.project_task_event_kind','details_changed',true) \
                 FROM person WHERE email='sample@calendar.test'; \
                 UPDATE project_task SET due_on=NULL WHERE title='Undated outline'",
            )
            .await;
        matter.pass().await;
        let id = matter.calendar_id().await;
        let events = matter.events().await;
        let carries = |event: &StoredEvent, id: Uuid| {
            let id = id.to_string();
            event.private_properties.values().any(|value| *value == id)
        };
        assert!(!events.iter().any(|event| carries(event, undated.id)));
        let unreported = matter
            .sweep(
                "UPDATE project_deadlines SET status='open', updated_at='2020-01-01T00:00:00Z', \
                 title=CASE WHEN title LIKE 'Removed%' THEN title ELSE 'Status call' END; \
                 SELECT set_config('navigator.project_task_actor',id::text,true), \
                 set_config('navigator.project_task_event_kind','details_changed',true) \
                 FROM person WHERE email='sample@calendar.test'; \
                 UPDATE project_task SET state='todo', body=NULL, updated_at='2020-01-01', \
                 title=CASE WHEN due_on IS NULL OR title LIKE 'Removed%' THEN title \
                 ELSE 'Draft the reply outline' END; \
                 DELETE FROM project_calendar_event_link; \
                 INSERT INTO project_calendar_event_link \
                 (project_id,calendar_id,event_id,item_kind,item_id) \
                 SELECT p.id,p.calendar_id,'gone-'||i.id,i.kind,i.id FROM project p JOIN \
                 (SELECT id,project_id,title,'deadline' AS kind FROM project_deadlines UNION ALL \
                 SELECT id,project_id,title,'task' FROM project_task) i ON i.project_id=p.id \
                 WHERE i.title LIKE 'Removed%'",
                |matter| async move {
                    let id = {
                        let calendars = matter.calendar.inner.calendars();
                        calendars[0].id.clone()
                    };
                    let calendar = &matter.calendar.inner;
                    for event in calendar.events(&id) {
                        if event.in_google().unwrap().summary.contains("Removed") {
                            calendar.remove_event(&id, &event.id);
                            continue;
                        }
                        let moved =
                            DateTime::parse_from_rfc3339("2099-11-05T10:00:00-08:00").unwrap();
                        let start = EventStart::Time(moved);
                        let title = format!("calendar-test: Moved {}", Uuid::now_v7());
                        calendar.edit_event(&id, &event.id, start, Some(&title));
                    }
                    let report = matter.reconcile(false).await;
                    report.map_or(true, |report| !report.failures.is_empty())
                },
            )
            .await;
        // A matter without a readable clock is shown in the Firm's, and
        // history left without its Google source is only logged.
        let expected = [
            "calendar_timezone",
            "project_deadline_events",
            "FROM \"case\"",
            // Admission of the history write's own connection.
            "public.database_",
            "mirror_backfill_run",
        ];
        let silent: Vec<_> = unreported
            .iter()
            .filter(|sql| !expected.iter().any(|part| sql.contains(part)))
            .collect();
        assert!(silent.is_empty(), "{silent:#?}");
        let after = matter.calendar.inner.events(&id);
        assert_eq!(after.len(), 2);
        let titles: BTreeSet<String> = sqlx::query_scalar(
            "SELECT title||' '||status FROM project_deadlines UNION ALL \
             SELECT title||' '||state FROM project_task",
        )
        .fetch_all(matter.pg.pool())
        .await
        .unwrap()
        .into_iter()
        .collect();
        assert!(titles.iter().any(|title| title.starts_with("Moved ")));
        for settled in [
            "Removed notes cancelled",
            "Removed outline done",
            "Undated outline todo",
        ] {
            assert!(titles.contains(settled), "{titles:?}");
        }
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn every_refused_statement_of_a_membership_pass_reaches_the_caller() {
    use crate::project_calendar::{backup_events, booking_calendars, ensure, sync_membership};
    with_postgres(async {
        let matter = std::sync::Arc::new(Matter::open().await);
        matter.own_calendar().await;
        matter.lawyer().await;
        // A former participant's managed grant is revoked, the lawyer's is made.
        let before = "UPDATE project SET calendar_id=calendar_id; \
             DELETE FROM project_calendar_grant; \
             INSERT INTO project_calendar_grant (project_id,firm_id,calendar_id,email) \
             SELECT id,firm_id,calendar_id,'former@calendar.test' FROM project \
             WHERE calendar_id IS NOT NULL";
        let unreported = matter
            .sweep(before, |matter| async move {
                if let [calendar] = matter.calendar.inner.calendars().as_slice() {
                    let shared = &matter.calendar.inner;
                    let _ = shared
                        .revoke_reader(&calendar.id, "sample@calendar.test")
                        .await;
                }
                sync_membership(&matter.db, matter.project, &matter.calendar)
                    .await
                    .is_err()
            })
            .await;
        assert_eq!(unreported, [""; 0]);
        let id = matter.calendar_id().await;
        assert!(matter
            .calendar
            .inner
            .sharing(&id)
            .contains_key("sample@calendar.test"));
        let grants: Vec<String> = sqlx::query_scalar("SELECT email FROM project_calendar_grant")
            .fetch_all(matter.pg.pool())
            .await
            .unwrap();
        assert_eq!(grants, ["sample@calendar.test"]);
        let unreported = matter
            .sweep("SELECT 1", |matter| async move {
                backup_events(&matter.db, matter.project, &matter.calendar)
                    .await
                    .is_err()
            })
            .await;
        assert_eq!(unreported, [""; 0]);

        // A closed matter's calendar keeps no managed reader.
        matter.execute("UPDATE project SET status='closed'").await;
        let kept = sync_membership(&matter.db, matter.project, &matter.calendar).await;
        assert!(kept.unwrap().is_empty());
        assert!(!matter
            .calendar
            .inner
            .sharing(&id)
            .contains_key("sample@calendar.test"));
        matter.execute("UPDATE project SET status='open'").await;

        // A role this build does not know is never read as an eligible one.
        let person = matter.lawyer().await;
        matter.execute("UPDATE person SET role='sample-role'").await;
        let refused = |error: ProjectCalendarError| {
            assert!(error.to_string().contains("unknown persisted Person role"));
        };
        let synced = sync_membership(&matter.db, matter.project, &matter.calendar).await;
        refused(synced.unwrap_err());
        let project = find_project(&matter.db, matter.project).await.unwrap();
        let firm = project.firm_id.unwrap();
        refused(
            booking_calendars(&matter.pg, &[firm], person)
                .await
                .err()
                .unwrap(),
        );
        let mut found =
            crate::project_calendar::participant_calendar_assignments(firm, person, None)
                .await
                .unwrap();
        let access = crate::project_calendar::participant_calendar_access(
            firm,
            person,
            found.remove(0),
            None,
            false,
        )
        .await;
        refused(access.err().unwrap());

        // Nor does a matter without a Firm have anyone to share with.
        matter.execute("UPDATE project SET firm_id=NULL").await;
        for refused in [
            sync_membership(&matter.db, matter.project, &matter.calendar)
                .await
                .err(),
            backup_events(&matter.db, matter.project, &matter.calendar)
                .await
                .err(),
        ] {
            assert!(refused.unwrap().to_string().contains("Firm is missing"));
        }
        let unowned = find_project(&matter.db, matter.project).await.unwrap();
        let guests = crate::project_calendar::deadline_guests(&unowned, &id, &matter.calendar)
            .await
            .unwrap();
        assert!(guests.eligible.is_empty() && guests.assigned.is_empty());
        ensure(&matter.db, matter.project, &matter.calendar)
            .await
            .unwrap();
    })
    .await;
}

/// A database rule that drops the recorded id leaves the matter without a
/// calendar, and both passes refuse rather than write to an unrecorded one.
#[tokio::test]
async fn a_calendar_id_that_does_not_stay_recorded_stops_both_passes() {
    with_postgres(async {
        let matter = Matter::open().await;
        matter.own_calendar().await;
        matter
            .execute(
                "CREATE FUNCTION drop_calendar() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN NEW.calendar_id=NULL; RETURN NEW; END $$; \
                 CREATE TRIGGER drop_calendar BEFORE UPDATE ON project \
                 FOR EACH ROW EXECUTE FUNCTION drop_calendar()",
            )
            .await;
        let refused = matter.pass_error().await.to_string();
        assert!(refused.contains("has no calendar id"), "{refused}");
        let refused =
            crate::project_calendar::sync_membership(&matter.db, matter.project, &matter.calendar)
                .await
                .unwrap_err()
                .to_string();
        assert!(refused.contains("calendar is missing"), "{refused}");
    })
    .await;
}

/// The Firm replaces its calendar owner, or the matter reopens, between the
/// closing backup and the deletion: the calendar stays.
#[tokio::test]
async fn a_replaced_calendar_owner_keeps_a_closing_calendar() {
    with_postgres(async {
        let matter = std::sync::Arc::new(Matter::open().await);
        matter.own_calendar().await;
        matter.pass().await;
        matter.execute("UPDATE project SET status='closed'").await;
        let backup =
            || crate::project_calendar::backup_events(&matter.db, matter.project, &matter.calendar);
        backup().await.unwrap();
        let snapshot: String = sqlx::query_scalar("SELECT pg_current_snapshot()::text")
            .fetch_one(matter.pg.pool())
            .await
            .unwrap();
        crate::project_calendar::confirm_archived_calendars(&matter.pg, &snapshot, Uuid::now_v7())
            .await
            .unwrap();
        let owner = "UPDATE firm_calendar_settings SET google_workspace_owner=";
        crate::faulty_postgres::refused_after_interleaving(
            &matter.pg,
            "SELECT google_workspace_owner FROM firm_calendar_settings WHERE firm_id=$1 FOR SHARE",
            &format!("{owner}'replaced@calendar.test'"),
            &mut |_, _| {
                let matter = std::sync::Arc::clone(&matter);
                Box::pin(async move {
                    crate::project_calendar::backup_events(
                        &matter.db,
                        matter.project,
                        &matter.calendar,
                    )
                    .await
                    .unwrap();
                    false
                })
            },
        )
        .await;
        assert_eq!(matter.calendar.inner.calendars().len(), 1);
        assert!(find_project(&matter.db, matter.project)
            .await
            .unwrap()
            .calendar_id
            .is_some());
    })
    .await;
}
