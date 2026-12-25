//! Post Task and Deadline changes and filed Hearing outcomes to the Project's private Slack channel.
//!
//! The database writes an audit row for every Task and Deadline change, whatever surface made it, and a change made on
//! a mirrored Project Calendar event is reconciled back into its Deadline or Task. A DBOS sweep reads those rows each
//! minute and starts one notice workflow per row, keyed by the row's id, so a change is posted once. The post runs
//! after the change has committed, so it never blocks or rolls the change back. A Project with no recorded channel, or
//! whose Firm has not connected Slack, posts nothing; the notice workflow's recorded outcome says why.

use std::{fmt::Write, sync::Arc, time::Duration};

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use chrono_tz::Tz;
use dbos::{StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use store::application_store::ApplicationStore;
use store::postgres::PostgresDb;
use store::project_changes::{self, ChangedItem, ProjectChange};
use store::project_deadlines::DueOn;
use store::{persons, projects};
use uuid::Uuid;
use workflows::dbos_engine::ScheduleStarter;

use crate::deadline_slack::slack_timed;
use crate::firm_slack::{post_once, ProjectSlackBots};
use crate::nightly_project_update::slack::{item_link, slack_plain_text};
use crate::project_slack::LaneError;

/// How far back each sweep reads. A change older than this when the worker first sees it is not posted.
const LOOKBACK: chrono::TimeDelta = chrono::TimeDelta::minutes(30);

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
enum NoticeError {
    #[error("the Project change notice could not be delivered")]
    Delivery,
    #[error("Project changes could not be read")]
    Read,
}

/// Which change a notice names. Changes outside this list (a Task started, a reassignment) post nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    TaskCreated,
    TaskCompleted,
    TaskReopened,
    TaskCancelled,
    TaskRescheduled,
    DeadlineCreated,
    DeadlineUpdated,
    DeadlineRescheduled,
    DeadlineCompleted,
    DeadlineCancelled,
    DeadlineReopened,
    HearingOutcomeFiled,
}

impl Change {
    const fn label(self) -> &'static str {
        match self {
            Self::TaskCreated => "Task created",
            Self::TaskCompleted => "Task completed",
            Self::TaskReopened => "Task reopened",
            Self::TaskCancelled => "Task cancelled",
            Self::TaskRescheduled => "Task rescheduled",
            Self::DeadlineCreated => "Deadline created",
            Self::DeadlineUpdated => "Deadline updated",
            Self::DeadlineRescheduled => "Deadline rescheduled",
            Self::DeadlineCompleted => "Deadline completed",
            Self::DeadlineCancelled => "Deadline cancelled",
            Self::DeadlineReopened => "Deadline reopened",
            Self::HearingOutcomeFiled => "Hearing outcome filed",
        }
    }
}

fn text<'a>(state: &'a Value, key: &str) -> Option<&'a str> {
    state.get(key).and_then(Value::as_str)
}

fn changed(before: &Value, after: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| before.get(key) != after.get(key))
}

fn classify(change: &ProjectChange) -> Option<Change> {
    let after = &change.after;
    match change.item {
        ChangedItem::HearingOutcome => Some(Change::HearingOutcomeFiled),
        ChangedItem::Task => {
            let before = change.before.as_ref();
            match change.event_kind.as_deref()? {
                "created" => Some(Change::TaskCreated),
                "deleted" => Some(Change::TaskCancelled),
                "state_changed" => {
                    if text(after, "state") == Some("done") {
                        Some(Change::TaskCompleted)
                    } else if before.and_then(|state| text(state, "state")) == Some("done") {
                        Some(Change::TaskReopened)
                    } else {
                        None
                    }
                }
                "details_changed" => before
                    .is_some_and(|before| changed(before, after, &["due_on", "due_at"]))
                    .then_some(Change::TaskRescheduled),
                _ => None,
            }
        }
        ChangedItem::Deadline => {
            let Some(before) = change.before.as_ref() else {
                return Some(Change::DeadlineCreated);
            };
            if changed(before, after, &["status"]) {
                return Some(match text(after, "status") {
                    Some(store::project_deadlines::STATUS_COMPLETE) => Change::DeadlineCompleted,
                    Some(store::project_deadlines::STATUS_CANCELLED) => Change::DeadlineCancelled,
                    _ => Change::DeadlineReopened,
                });
            }
            Some(if changed(before, after, &["due_at", "due_on"]) {
                Change::DeadlineRescheduled
            } else {
                Change::DeadlineUpdated
            })
        }
    }
}

/// The due date or start time as the notice shows it, always naming its time zone.
fn when(change: &ProjectChange, zone: Tz) -> Option<String> {
    let after = &change.after;
    let instant = |raw: &str| DateTime::parse_from_rfc3339(raw).ok();
    let timed = |at: DateTime<FixedOffset>| slack_timed(at.with_timezone(&zone).fixed_offset());
    match change.item {
        ChangedItem::HearingOutcome => text(after, "due_at").and_then(instant).map(timed),
        ChangedItem::Deadline => {
            if let Some(on) = after
                .get("due_on")
                .filter(|on| !on.is_null())
                .and_then(|on| serde_json::from_value::<DueOn>(on.clone()).ok())
            {
                return Some(match (on.cutoff, on.instant()) {
                    (Some(_), Ok(at)) => slack_timed(at),
                    _ => format!(
                        "{} ({})",
                        on.display_date(),
                        store::project_deadlines::zone_name(on.timezone)
                    ),
                });
            }
            text(after, "due_at").and_then(instant).map(timed)
        }
        ChangedItem::Task => {
            if let Some(at) = text(after, "due_at").and_then(instant) {
                return Some(timed(at));
            }
            text(after, "due_on")
                .and_then(|on| on.parse::<NaiveDate>().ok())
                .map(|on| {
                    format!(
                        "{} ({})",
                        store::project_deadlines::readable_date(on),
                        store::project_deadlines::zone_name(zone)
                    )
                })
        }
    }
}

fn assignee_id(change: &ProjectChange) -> Option<Uuid> {
    let key = match change.item {
        ChangedItem::Task => "assignee_id",
        ChangedItem::Deadline => "owner_person_id",
        ChangedItem::HearingOutcome => "filed_by",
    };
    // A cancelled Task drops its assignee; name who held it.
    [Some(&change.after), change.before.as_ref()]
        .into_iter()
        .flatten()
        .find_map(|state| text(state, key)?.parse().ok())
}

fn message(
    change: Change,
    title: &str,
    when: Option<&str>,
    assignee: Option<&str>,
    from_google: bool,
    link: &str,
) -> String {
    let mut post = format!("*{}* — {}", change.label(), slack_plain_text(title));
    if from_google {
        post.push_str(" _(changed on the Project Calendar)_");
    }
    let mut details = Vec::new();
    if let Some(when) = when {
        details.push(format!("When: {when}"));
    }
    if let Some(assignee) = assignee {
        let role = if change == Change::HearingOutcomeFiled {
            "Filed by"
        } else {
            "Assigned"
        };
        details.push(format!("{role}: {}", slack_plain_text(assignee)));
    }
    if !details.is_empty() {
        let _ = write!(post, "\n{}", details.join(" · "));
    }
    let _ = write!(post, "\n<{link}|Open in Navigator>");
    post
}

/// What one notice workflow did, recorded as its DBOS output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Posted,
    /// The change is not one the channel hears of.
    NotNoticed,
    /// The Project has no recorded private channel.
    NoChannel,
    /// The Project's Firm has not connected Slack.
    SlackNotConnected,
    /// The change, its record, or its Project no longer exists.
    Gone,
}

/// Identifiers only, so nothing a lawyer wrote is journaled.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Notice {
    item: ChangedItem,
    event_id: Uuid,
}

impl Notice {
    fn key(&self) -> String {
        match self.item {
            ChangedItem::HearingOutcome => format!("HearingOutcomeNotice:{}", self.event_id),
            _ => format!("ProjectChangeNotice:{}", self.event_id),
        }
    }
}

#[derive(Clone)]
struct Delivery {
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    portal_origin: Option<String>,
}

impl Delivery {
    async fn send(&self, pg: &PostgresDb, notice: &Notice) -> Result<Outcome, NoticeError> {
        let Some(change) = project_changes::find(pg, notice.item, notice.event_id)
            .await
            .map_err(|_| NoticeError::Delivery)?
        else {
            return Ok(Outcome::Gone);
        };
        let Some(kind) = classify(&change) else {
            return Ok(Outcome::NotNoticed);
        };
        let Some(project) = projects::find_by_id(&self.store, change.project_id)
            .await
            .map_err(|_| NoticeError::Delivery)?
        else {
            return Ok(Outcome::Gone);
        };
        let Some(channel) = project
            .internal_slack_channel_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            tracing::info!(project_id = %project.id, event_id = %change.event_id,
                "Project has no private Slack channel; the change notice was not posted");
            return Ok(Outcome::NoChannel);
        };
        let slack = match self.bots.for_project(&self.store, project.id).await {
            Ok(slack) => slack,
            Err(LaneError::Refused(_)) => return Ok(Outcome::SlackNotConnected),
            Err(LaneError::ProjectGone(_)) => return Ok(Outcome::Gone),
            Err(_) => return Err(NoticeError::Delivery),
        };
        let zone = projects::calendar_timezone(&self.store, &project)
            .await
            .unwrap_or(chrono_tz::America::New_York);
        let assignee = match assignee_id(&change) {
            Some(id) => persons::find_by_id(&self.store, id)
                .await
                .map_err(|_| NoticeError::Delivery)?
                .map(|person| person.name),
            None => None,
        };
        let origin = self.portal_origin.as_deref();
        let link = if change.item == ChangedItem::HearingOutcome {
            format!(
                "{}{}",
                origin.unwrap_or_default().trim_end_matches('/'),
                store::hearing_work::hearing_href(change.item_id)
            )
        } else {
            item_link(origin, &project.code, change.item.as_str(), change.item_id)
        };
        let post = message(
            kind,
            text(&change.after, "title")
                .filter(|title| !title.trim().is_empty())
                .unwrap_or("(untitled)"),
            when(&change, zone).as_deref(),
            assignee.as_deref(),
            change.source.as_deref() == Some("google"),
            &link,
        );
        post_once(slack.as_ref(), channel, &notice.key(), &post)
            .await
            .map_err(|_| NoticeError::Delivery)?;
        Ok(Outcome::Posted)
    }
}

async fn candidates(pg: &PostgresDb, now: DateTime<Utc>) -> Result<Vec<Notice>, NoticeError> {
    Ok(project_changes::since(pg, now - LOOKBACK)
        .await
        .map_err(|_| NoticeError::Read)?
        .iter()
        .filter(|change| classify(change).is_some())
        .map(|change| Notice {
            item: change.item,
            event_id: change.event_id,
        })
        .collect())
}

pub(crate) fn register(
    dbos: &DBOS,
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    portal_origin: Option<String>,
) -> dbos::Result<ScheduleStarter> {
    let (_, sweep) = register_workflows(dbos, store, bots, portal_origin)?;
    Ok(Box::new(move |stop| {
        tokio::spawn(crate::sweep_schedule::run(
            sweep,
            Duration::from_mins(1),
            stop,
        ))
    }))
}

/// The per-item workflow and the sweep that starts it.
type Workflows = (
    WorkflowRef<Notice, Outcome, NoticeError>,
    WorkflowRef<DateTime<Utc>, (), NoticeError>,
);

fn register_workflows(
    dbos: &DBOS,
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    portal_origin: Option<String>,
) -> dbos::Result<Workflows> {
    let delivery = Delivery {
        store,
        bots,
        portal_origin,
    };
    let notice = dbos.register_workflow("ProjectChangeNotice", move |request: Notice| {
        let delivery = delivery.clone();
        async move {
            dbos::step_with(
                "post-project-change",
                StepOptions {
                    max_attempts: 3,
                    ..StepOptions::default()
                },
                move || {
                    let delivery = delivery.clone();
                    let request = request.clone();
                    async move {
                        let pg = PostgresDb::application()
                            .await
                            .map_err(|_| dbos::Error::Application(NoticeError::Delivery))?;
                        delivery
                            .send(&pg, &request)
                            .await
                            .map_err(dbos::Error::Application)
                    }
                },
            )
            .await
        }
    })?;
    let each = notice.clone();
    let sweep = dbos.register_workflow("ProjectChangeSweep", move |slot: DateTime<Utc>| {
        let notice = each.clone();
        async move {
            let notices = dbos::step("select-project-changes", move || async move {
                let pg = PostgresDb::application()
                    .await
                    .map_err(|_| dbos::Error::Application(NoticeError::Read))?;
                candidates(&pg, slot)
                    .await
                    .map_err(dbos::Error::Application)
            })
            .await?;
            for request in notices {
                let id = request.key();
                if notice
                    .run_with(
                        request,
                        dbos::RunOptions {
                            workflow_id: Some(&id),
                            ..Default::default()
                        },
                    )
                    .await
                    .is_err()
                {
                    tracing::warn!(workflow_id = %id, "Project change notice failed");
                }
            }
            dbos::Result::<_, NoticeError>::Ok(())
        }
    })?;
    Ok((notice, sweep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(
        item: ChangedItem,
        kind: Option<&str>,
        before: Option<Value>,
        after: Value,
    ) -> ProjectChange {
        ProjectChange {
            event_id: Uuid::nil(),
            project_id: Uuid::nil(),
            item,
            item_id: Uuid::nil(),
            event_kind: kind.map(str::to_owned),
            source: None,
            before,
            after,
            occurred_at: Utc::now(),
        }
    }

    #[test]
    fn task_changes_post_on_create_complete_reopen_cancel_and_reschedule_only() {
        let task = |kind, before: Option<Value>, after| {
            classify(&change(ChangedItem::Task, Some(kind), before, after))
        };
        let todo = json!({"state": "todo", "due_on": "2026-12-14"});
        let doing = json!({"state": "in_progress", "due_on": "2026-12-14"});
        let done = json!({"state": "done", "due_on": "2026-12-14"});
        assert_eq!(
            task("created", None, todo.clone()),
            Some(Change::TaskCreated)
        );
        assert_eq!(
            task("state_changed", Some(todo.clone()), doing.clone()),
            None
        );
        assert_eq!(
            task("state_changed", Some(doing.clone()), done.clone()),
            Some(Change::TaskCompleted)
        );
        assert_eq!(
            task("state_changed", Some(done.clone()), todo.clone()),
            Some(Change::TaskReopened)
        );
        assert_eq!(
            task("deleted", Some(todo.clone()), todo.clone()),
            Some(Change::TaskCancelled)
        );
        assert_eq!(
            task("assignee_changed", Some(todo.clone()), todo.clone()),
            None
        );
        assert_eq!(
            task(
                "details_changed",
                Some(todo.clone()),
                json!({"state": "todo", "due_on": "2026-12-14", "title": "x"})
            ),
            None
        );
        assert_eq!(
            task(
                "details_changed",
                Some(todo),
                json!({"state": "todo", "due_on": "2026-12-15"})
            ),
            Some(Change::TaskRescheduled)
        );
    }

    #[test]
    fn deadline_changes_name_status_moves_before_other_edits() {
        let deadline = |before: Option<Value>, after| {
            classify(&change(ChangedItem::Deadline, None, before, after))
        };
        let open =
            json!({"status": "open", "due_at": "2026-12-14T17:00:00-08:00", "title": "File"});
        assert_eq!(deadline(None, open.clone()), Some(Change::DeadlineCreated));
        for (status, expected) in [
            ("complete", Change::DeadlineCompleted),
            ("cancelled", Change::DeadlineCancelled),
        ] {
            let mut after = open.clone();
            after["status"] = json!(status);
            assert_eq!(deadline(Some(open.clone()), after.clone()), Some(expected));
            assert_eq!(
                deadline(Some(after), open.clone()),
                Some(Change::DeadlineReopened)
            );
        }
        let mut moved = open.clone();
        moved["due_at"] = json!("2026-12-15T17:00:00-08:00");
        assert_eq!(
            deadline(Some(open.clone()), moved),
            Some(Change::DeadlineRescheduled)
        );
        let mut retitled = open.clone();
        retitled["title"] = json!("File reply");
        assert_eq!(
            deadline(Some(open), retitled),
            Some(Change::DeadlineUpdated)
        );
    }

    #[test]
    fn every_date_names_its_time_zone() {
        let zone = chrono_tz::America::Los_Angeles;
        let timed = change(
            ChangedItem::Task,
            Some("created"),
            None,
            json!({"due_at": "2026-12-15T01:00:00+00:00", "due_on": "2026-12-14"}),
        );
        let shown = when(&timed, zone).unwrap();
        assert!(
            shown.starts_with("Mon, Dec 14 2026 at 5:00 PM -08:00"),
            "{shown}"
        );
        let all_day = change(
            ChangedItem::Task,
            Some("created"),
            None,
            json!({"due_on": "2026-12-14"}),
        );
        assert_eq!(
            when(&all_day, zone).unwrap(),
            "Monday, December 14, 2026 (Pacific Time)"
        );
        let civil = change(
            ChangedItem::Deadline,
            None,
            None,
            json!({"due_at": "2026-12-15T08:00:00+00:00",
                   "due_on": {"date": "2026-12-14", "timezone": "America/Chicago"}}),
        );
        assert_eq!(
            when(&civil, zone).unwrap(),
            "Monday, December 14, 2026 (Central Time)"
        );
        let undated = change(ChangedItem::Task, Some("created"), None, json!({}));
        assert_eq!(when(&undated, zone), None);
    }

    #[test]
    fn a_notice_escapes_what_a_lawyer_typed_and_links_the_record() {
        let id = Uuid::nil();
        let link = item_link(
            Some("https://example.test/"),
            "sample-estate",
            ChangedItem::Deadline.as_str(),
            id,
        );
        assert_eq!(
            link,
            format!("https://example.test/app/projects/sample-estate/deadlines?item=deadline:{id}#deadline-{id}")
        );
        let post = message(
            Change::DeadlineRescheduled,
            "Reply <!channel>",
            Some("Monday, December 14, 2026 (Central Time)"),
            Some("Ada <Lawyer>"),
            true,
            &link,
        );
        assert_eq!(
            post,
            format!(
                "*Deadline rescheduled* — Reply &lt;!channel&gt; _(changed on the Project Calendar)_\n\
                 When: Monday, December 14, 2026 (Central Time) · Assigned: Ada &lt;Lawyer&gt;\n<{link}|Open in Navigator>"
            )
        );
        assert_eq!(
            message(Change::TaskCreated, "Call", None, None, false, "/x"),
            "*Task created* — Call\n</x|Open in Navigator>"
        );
    }

    #[test]
    fn each_noticed_change_heads_its_post_in_plain_words() {
        for (change, heading) in [
            (Change::TaskReopened, "*Task reopened*"),
            (Change::TaskCancelled, "*Task cancelled*"),
            (Change::TaskRescheduled, "*Task rescheduled*"),
            (Change::DeadlineUpdated, "*Deadline updated*"),
            (Change::DeadlineCompleted, "*Deadline completed*"),
            (Change::DeadlineCancelled, "*Deadline cancelled*"),
            (Change::DeadlineReopened, "*Deadline reopened*"),
        ] {
            let post = message(
                change,
                "Answer",
                None,
                Some("Agent Placeholder"),
                false,
                "/x",
            );
            assert!(post.starts_with(&format!("{heading} — Answer\n")), "{post}");
            assert!(post.contains("Assigned: Agent Placeholder"), "{post}");
        }
        let filed = message(
            Change::HearingOutcomeFiled,
            "Status hearing",
            None,
            Some("Agent Placeholder"),
            false,
            "/x",
        );
        assert!(filed.contains("Filed by: Agent Placeholder"), "{filed}");
    }

    #[test]
    fn a_civil_cutoff_shows_its_time_and_a_cancelled_task_names_who_held_it() {
        let cutoff = change(
            ChangedItem::Deadline,
            None,
            None,
            json!({"due_at": "2026-12-15T01:00:00+00:00",
                   "due_on": {"date": "2026-12-14", "timezone": "America/Los_Angeles", "cutoff": "17:00:00"}}),
        );
        let shown = when(&cutoff, chrono_tz::America::Chicago).unwrap();
        assert!(shown.contains("5:00 PM -08:00"), "{shown}");

        let holder = Uuid::now_v7();
        let cancelled = change(
            ChangedItem::Task,
            Some("deleted"),
            Some(json!({"assignee_id": holder.to_string()})),
            json!({"assignee_id": null}),
        );
        assert_eq!(assignee_id(&cancelled), Some(holder));
        let outcome = change(
            ChangedItem::HearingOutcome,
            None,
            None,
            json!({"filed_by": holder.to_string()}),
        );
        assert_eq!(assignee_id(&outcome), Some(holder));
    }

    async fn file_outcome(
        pg: &PostgresDb,
        project: Uuid,
        deadline: Uuid,
        lawyer: Uuid,
        filed_at: DateTime<Utc>,
    ) {
        let input = store::hearing_work::ReportInput {
            mode: store::hearing_work::HearingMode::InPerson,
            appearances: "The responsible lawyer appeared".into(),
            results: Vec::new(),
            order: "The court set a status hearing".into(),
            next_at: None,
        };
        let zone = chrono_tz::America::Los_Angeles;
        let outsider = store::hearing_work::report(
            pg,
            project,
            deadline,
            Uuid::new_v4(),
            input.clone(),
            zone,
            filed_at,
            false,
        )
        .await;
        assert!(matches!(
            outsider,
            Err(store::hearing_work::Error::Forbidden)
        ));
        store::hearing_work::report(
            pg,
            project,
            deadline,
            lawyer,
            input.clone(),
            zone,
            filed_at,
            true,
        )
        .await
        .unwrap();
        assert!(
            project_changes::find(pg, ChangedItem::HearingOutcome, deadline)
                .await
                .unwrap()
                .is_none()
        );
        let report = store::hearing_work::report(
            pg,
            project,
            deadline,
            lawyer,
            input.clone(),
            zone,
            filed_at,
            false,
        )
        .await
        .unwrap();
        let replay = store::hearing_work::report(
            pg, project, deadline, lawyer, input, zone, filed_at, false,
        )
        .await
        .unwrap();
        assert_eq!(report.report, replay.report);
    }

    async fn record_fixture_changes(
        db: &ApplicationStore,
        pg: &PostgresDb,
        project: Uuid,
        lawyer_id: Uuid,
        started: DateTime<Utc>,
    ) {
        use store::tasks::{self, NewProjectTask, TaskState};

        let task = tasks::create(
            pg,
            project,
            lawyer_id,
            &NewProjectTask {
                title: "Call the clerk".into(),
                body: None,
                assignee_id: None,
                due_on: NaiveDate::from_ymd_opt(2026, 12, 14),
                filing: None,
            },
        )
        .await
        .unwrap();
        tasks::transition(pg, task.id, lawyer_id, TaskState::InProgress)
            .await
            .unwrap();
        tasks::transition(pg, task.id, lawyer_id, TaskState::Done)
            .await
            .unwrap();
        let hearing = store::project_deadlines::create(
            db,
            &store::project_deadlines::NewDeadline {
                project_id: project,
                title: Some("Hearing on motion".into()),
                description: None,
                due_at: (started - chrono::TimeDelta::hours(1)).to_rfc3339(),
                due_on: None,
                hearing: None,
                filing: None,
                effort_minutes: None,
                authority_kind: "court_order".into(),
                authority: "Scheduling order".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: Some(lawyer_id),
                calendar_role: "hearing".into(),
                category: Some("hearing".into()),
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
            },
        )
        .await
        .unwrap();
        file_outcome(pg, project, hearing.id, lawyer_id, Utc::now()).await;
    }

    async fn send_all(delivery: &Delivery, pg: &PostgresDb, notices: &[Notice]) -> Vec<Outcome> {
        let mut outcomes = Vec::new();
        for notice in notices {
            outcomes.push(delivery.send(pg, notice).await.unwrap());
        }
        outcomes
    }

    #[tokio::test]
    async fn each_change_posts_once_to_its_project_channel_and_a_project_without_one_posts_nothing()
    {
        use crate::firm_slack::SharedSlackBot;
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let with_channel =
                seed_project_on_firm(&db, Some(firm_id), "Change notice fixture").await;
            let without_channel =
                seed_project_on_firm(&db, Some(firm_id), "Change notice silent fixture").await;
            projects::set_internal_slack_channel_id(&db, with_channel.id, "CPRIVATE")
                .await
                .unwrap();
            let pg = PostgresDb::application().await.unwrap();
            let started = Utc::now();
            for project in [&with_channel, &without_channel] {
                record_fixture_changes(&db, &pg, project.id, lawyer_id, started).await;
            }

            let slack = Arc::new(workflows::CapturingSlackBot::new());
            let delivery = Delivery {
                store: db,
                bots: Arc::new(SharedSlackBot(slack.clone())),
                portal_origin: Some("https://example.test".into()),
            };
            let notices = candidates(&pg, Utc::now()).await.unwrap();
            let mut outcomes = send_all(&delivery, &pg, &notices).await;
            outcomes.extend(send_all(&delivery, &pg, &notices).await);
            let posted = slack.posted_messages();
            let channels: Vec<_> = posted.iter().map(|(channel, _)| channel.as_str()).collect();
            assert_eq!(channels, ["CPRIVATE"; 4], "{posted:#?}");
            assert!(posted[0]
                .1
                .starts_with("*Task created* — Call the clerk\nWhen: Monday, December 14, 2026 ("));
            assert!(posted[1].1.starts_with("*Task completed* — Call the clerk"));
            assert!(posted[2]
                .1
                .starts_with("*Deadline created* — Hearing on motion\nWhen: "));
            assert!(posted[2].1.contains(" · Assigned: "));
            assert!(posted[3].1.starts_with("*Hearing outcome filed*"));
            assert!(posted[3].1.contains("Filed by: "));
            assert!(posted[3].1.contains("https://example.test/app/hearings/"));
            let code = &with_channel.code;
            assert!(posted[0].1.contains(&format!(
                "https://example.test/app/projects/{code}/tasks?item=task:"
            )));
            assert!(posted[2].1.contains(&format!(
                "https://example.test/app/projects/{code}/deadlines?item=deadline:"
            )));
            outcomes.retain(|outcome| *outcome == Outcome::NoChannel);
            assert_eq!(outcomes.len(), 8);
        })
        .await;
    }

    struct RefusingBots(fn() -> LaneError);

    #[async_trait::async_trait]
    impl ProjectSlackBots for RefusingBots {
        async fn for_project(
            &self,
            _: &ApplicationStore,
            _: Uuid,
        ) -> Result<Arc<dyn workflows::SlackBot>, LaneError> {
            Err((self.0)())
        }
    }

    #[tokio::test]
    async fn an_unknown_change_or_an_unavailable_firm_bot_posts_nothing() {
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "sample-brand").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Change refusal").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let pg = PostgresDb::application().await.unwrap();
            let started = Utc::now();
            record_fixture_changes(&db, &pg, project.id, lawyer_id, started).await;
            let notices = candidates(&pg, Utc::now()).await.unwrap();
            let delivery = |error: fn() -> LaneError| Delivery {
                store: db.clone(),
                bots: Arc::new(RefusingBots(error)),
                portal_origin: None,
            };
            let refused = delivery(|| LaneError::Refused("no Slack".into()));
            let unknown = Notice {
                item: ChangedItem::Task,
                event_id: Uuid::now_v7(),
            };
            assert_eq!(refused.send(&pg, &unknown).await.unwrap(), Outcome::Gone);
            let changes = store::project_changes::since(&pg, started - LOOKBACK)
                .await
                .unwrap();
            let quiet = changes
                .iter()
                .find(|change| classify(change).is_none())
                .expect("starting a Task is recorded");
            let quiet = Notice {
                item: quiet.item,
                event_id: quiet.event_id,
            };
            assert_eq!(
                refused.send(&pg, &quiet).await.unwrap(),
                Outcome::NotNoticed
            );
            assert_eq!(
                refused.send(&pg, &notices[0]).await.unwrap(),
                Outcome::SlackNotConnected
            );
            assert_eq!(
                delivery(|| LaneError::ProjectGone("gone".into()))
                    .send(&pg, &notices[0])
                    .await
                    .unwrap(),
                Outcome::Gone
            );
            assert!(matches!(
                delivery(|| LaneError::Store("unavailable".into()))
                    .send(&pg, &notices[0])
                    .await,
                Err(NoticeError::Delivery)
            ));
            sqlx::raw_sql(
                "BEGIN; SET LOCAL session_replication_role = replica; \
                 DELETE FROM project; COMMIT",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            assert_eq!(refused.send(&pg, &notices[0]).await.unwrap(), Outcome::Gone);
        })
        .await;
    }

    /// A run that cannot reach the database fails and names why; a notice
    /// that cannot be posted leaves the sweep to try the others.
    #[tokio::test]
    async fn a_lost_database_fails_the_run_and_a_failed_notice_does_not() {
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let db = ApplicationStore::from(pg.clone());
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Synthetic outage").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let silent = seed_project_on_firm(&db, Some(firm_id), "Synthetic silence").await;
            for project in [project.id, silent.id] {
                let task = store::tasks::NewProjectTask {
                    title: "Call the clerk".into(),
                    body: None,
                    assignee_id: None,
                    due_on: None,
                    filing: None,
                };
                store::tasks::create(&pg, project, lawyer_id, &task)
                    .await
                    .unwrap();
            }
            let mut notices = candidates(&pg, Utc::now()).await.unwrap();
            let (first, quiet) = (notices.remove(0), notices.remove(0));
            let bots = Arc::new(RefusingBots(|| LaneError::Store("unavailable".into())));
            let dbos = crate::launched_dbos::launch(&pg, "project-change-outage-test");
            let (notice, sweep) = register_workflows(&dbos, db, bots, None).unwrap();
            dbos.launch().await.unwrap();

            crate::launched_dbos::lose_database();
            let slot = Utc::now();
            let lost = sweep.run(slot).await.unwrap_err();
            assert!(format!("{lost:?}").contains("Read"), "{lost:?}");
            let lost = notice.run(first.clone()).await.unwrap_err();
            assert!(format!("{lost:?}").contains("Delivery"), "{lost:?}");

            crate::launched_dbos::name_database(&pg);
            let logs = crate::test_logs::capture();
            sweep.run(slot).await.unwrap();
            let logs = logs.text();
            let failed = |key: &str| {
                logs.lines()
                    .any(|line| line.contains("Project change notice failed") && line.contains(key))
            };
            assert!(failed(&first.key()), "{logs}");
            assert!(!failed(&quiet.key()), "{logs}");
            crate::launched_dbos::release(dbos).await;
        })
        .await;
    }
}
