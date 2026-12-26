//! Cucumber runner for `features/deadline_reminders.feature`.
//!
//! Seeds a synthetic Project and Deadlines in PostgreSQL, then runs the same
//! reminder delivery the DBOS sweep uses and reads the captured Slack posts.

// Cucumber's step-attribute macros require `async fn`, so assertion
// steps that don't await anything still have to be declared async.
#![allow(clippy::unused_async)]

use std::sync::Arc;

use chrono::{Timelike, Utc};
use cucumber::{given, then, when, World};
use portal::hosting::deadline_slack;
use portal::hosting::firm_slack::SharedSlackBot;
use store::application_store::ApplicationStore;
use store::postgres::PostgresDb;
use store::project_deadlines::{self, DueOn, NewDeadline};
use store::projects::{self, CalendarZone};
use store::test_support::{open_native_scenario, seed_firm_with_new_brand, seed_project_on_firm};
use uuid::Uuid;
use workflows::CapturingSlackBot;

#[derive(Default, World)]
struct ReminderWorld {
    fixture: Option<store::test_support::PostgresFixture>,
    pg: Option<PostgresDb>,
    store: Option<ApplicationStore>,
    lawyer_id: Option<Uuid>,
    project_id: Option<Uuid>,
    deadline_ids: Vec<Uuid>,
    slack: Option<Arc<CapturingSlackBot>>,
    posts_before: usize,
}

impl std::fmt::Debug for ReminderWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReminderWorld")
            .field("deadlines", &self.deadline_ids.len())
            .finish_non_exhaustive()
    }
}

impl ReminderWorld {
    fn store(&self) -> ApplicationStore {
        self.store.clone().expect("scenario store")
    }

    fn pg(&self) -> PostgresDb {
        self.pg.clone().expect("scenario database")
    }

    fn project_id(&self) -> Uuid {
        self.project_id.expect("open Project")
    }

    fn lawyer_id(&self) -> Uuid {
        self.lawyer_id.expect("lawyer")
    }

    fn slack(&self) -> &CapturingSlackBot {
        self.slack.as_ref().expect("capturing Slack bot")
    }

    async fn in_store<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        PostgresDb::with_application_db(self.pg(), work)
            .await
            .expect("admit scenario database")
    }
}

fn noon_zone(now: chrono::DateTime<Utc>) -> CalendarZone {
    let west = i64::from(now.hour()) - 12;
    format!("Etc/GMT{west:+}").parse().expect("noon zone")
}

fn due_today(
    project_id: Uuid,
    owner: Uuid,
    title: &str,
    category: &str,
    authority_kind: &str,
) -> NewDeadline {
    let zone = noon_zone(Utc::now());
    let on = DueOn {
        date: Utc::now().with_timezone(&zone).date_naive(),
        timezone: zone,
        cutoff: None,
    };
    NewDeadline {
        project_id,
        title: Some(title.into()),
        description: None,
        due_at: on.instant().expect("due instant").to_rfc3339(),
        due_on: Some(on),
        hearing: None,
        effort_minutes: None,
        authority_kind: authority_kind.into(),
        authority: "Synthetic authority".into(),
        source: "lawyer".into(),
        source_document_id: None,
        owner_person_id: Some(owner),
        calendar_role: "firm".into(),
        category: Some(category.into()),
        internal_lead_days: None,
        client_lead_days: None,
        replay_key: None,
        filing: None,
    }
}

#[given("an open Project with a private channel")]
async fn open_project(world: &mut ReminderWorld) {
    let (fixture, store) = open_native_scenario().await;
    let pg = fixture.postgres().clone();
    let (lawyer_id, project_id) = PostgresDb::with_application_db(pg.clone(), async {
        let (firm_id, lawyer_id) = seed_firm_with_new_brand(&store, "deadline-reminders").await;
        let project =
            seed_project_on_firm(&store, Some(firm_id), "Deadline reminder fixture").await;
        projects::set_internal_slack_channel_id(&store, project.id, "CPRIVATE")
            .await
            .expect("private channel");
        (lawyer_id, project.id)
    })
    .await
    .expect("admit scenario database");
    world.fixture = Some(fixture);
    world.pg = Some(pg);
    world.store = Some(store);
    world.lawyer_id = Some(lawyer_id);
    world.project_id = Some(project_id);
    world.slack = Some(Arc::new(CapturingSlackBot::new()));
}

#[given("a confirmed court Deadline due today")]
async fn court_deadline(world: &mut ReminderWorld) {
    let deadline = world
        .in_store(project_deadlines::create_reviewed(
            &world.store(),
            &due_today(
                world.project_id(),
                world.lawyer_id(),
                "File response",
                "court",
                "court_order",
            ),
            Some(world.lawyer_id()),
            true,
        ))
        .await
        .expect("confirmed court Deadline");
    assert!(!deadline.calendar_review_pending);
    world.deadline_ids.push(deadline.id);
}

#[given("an internal follow-up Deadline due today")]
async fn internal_deadline(world: &mut ReminderWorld) {
    let deadline = world
        .in_store(project_deadlines::create_reviewed(
            &world.store(),
            &due_today(
                world.project_id(),
                world.lawyer_id(),
                "Call the clerk",
                "internal",
                "internal",
            ),
            Some(world.lawyer_id()),
            true,
        ))
        .await
        .expect("internal follow-up Deadline");
    world.deadline_ids.push(deadline.id);
}

#[when("the Deadline reminder sweep runs")]
async fn run_sweep(world: &mut ReminderWorld) {
    world.posts_before = world.slack().posted_messages().len();
    let store = world.store();
    let bots = Arc::new(SharedSlackBot(
        world.slack.clone().expect("capturing Slack bot"),
    ));
    world
        .in_store(deadline_slack::deliver_due(
            store,
            bots,
            Some("https://example.test".into()),
            Utc::now(),
        ))
        .await
        .expect("deliver Deadline reminders");
}

#[when("the lawyer completes the Deadline")]
async fn complete_deadline(world: &mut ReminderWorld) {
    let id = *world.deadline_ids.last().expect("Deadline");
    world
        .in_store(project_deadlines::complete(
            &world.store(),
            world.project_id(),
            id,
        ))
        .await
        .expect("complete Deadline");
}

#[when("the lawyer cancels the Deadline")]
async fn cancel_deadline(world: &mut ReminderWorld) {
    let id = *world.deadline_ids.last().expect("Deadline");
    world
        .in_store(project_deadlines::cancel(
            &world.store(),
            world.project_id(),
            id,
        ))
        .await
        .expect("cancel Deadline");
}

#[when("the lawyer moves the Deadline three days later")]
async fn move_deadline(world: &mut ReminderWorld) {
    let id = *world.deadline_ids.last().expect("Deadline");
    let store = world.store();
    let project_id = world.project_id();
    world
        .in_store(async move {
            let current = project_deadlines::find(&store, project_id, id)
                .await
                .expect("read Deadline")
                .expect("Deadline");
            let moved_on = DueOn {
                date: current.due_on.as_ref().expect("civil date").date + chrono::Days::new(3),
                timezone: current.due_on.as_ref().expect("civil date").timezone,
                cutoff: None,
            };
            project_deadlines::update_by_lawyer(
                &store,
                project_id,
                id,
                &project_deadlines::DeadlinePatch {
                    due_at: Some(moved_on.instant().expect("moved instant").to_rfc3339()),
                    due_on: Some(moved_on),
                    ..Default::default()
                },
            )
            .await
            .expect("move Deadline");
        })
        .await;
}

#[then("the Project private channel receives a reminder for each open Deadline")]
async fn reminded_each(world: &mut ReminderWorld) {
    let posted = world.slack().posted_messages();
    assert_eq!(posted.len(), world.deadline_ids.len(), "{posted:#?}");
    for (channel, text) in &posted {
        assert_eq!(channel, "CPRIVATE");
        assert!(
            world
                .deadline_ids
                .iter()
                .any(|id| text.contains(&id.to_string())),
            "reminder names the Deadline id: {text}"
        );
    }
}

#[then("the Project private channel receives no further reminder")]
async fn no_further(world: &mut ReminderWorld) {
    assert_eq!(world.slack().posted_messages().len(), world.posts_before);
}

#[then("the moved Deadline is not due for a reminder today")]
async fn moved_not_due(world: &mut ReminderWorld) {
    let id = *world.deadline_ids.last().expect("Deadline");
    let store = world.store();
    let project_id = world.project_id();
    let deadline = world
        .in_store(async move {
            project_deadlines::find(&store, project_id, id)
                .await
                .expect("read Deadline")
                .expect("Deadline")
        })
        .await;
    let today = Utc::now()
        .with_timezone(&deadline.due_on.as_ref().expect("civil date").timezone)
        .date_naive();
    assert_ne!(deadline.due_on.as_ref().expect("civil date").date, today);
}

#[tokio::main]
async fn main() {
    ReminderWorld::cucumber()
        .fail_on_skipped()
        .after(|_feature, _rule, _scenario, _ev, world| {
            Box::pin(async move {
                if let Some(world) = world {
                    if let Some(fixture) = world.fixture.take() {
                        fixture.close().await.expect("close scenario fixture");
                    }
                }
            })
        })
        .run_and_exit("tests/features/deadline_reminders.feature")
        .await;
}
