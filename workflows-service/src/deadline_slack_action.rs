//! Complete a Deadline from its Slack reminder (LAW-714).
//!
//! A confirmed **Mark complete** click on a Deadline reminder in the
//! Project's private channel lands on the portal's Slack interactivity door,
//! which authorizes the clicker and hands this DBOS workflow the action. The
//! workflow completes the Deadline, records the lawyer and Slack as the
//! change's history source, and updates the clicked message in place while
//! preserving its Review in Navigator link. It is idempotent by workflow id:
//! a retried delivery or a second click on the same reminder joins the first
//! run and records one completion.

use std::fmt::Write;
use std::sync::Arc;

use dbos::{StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use uuid::Uuid;

use crate::deadline_slack::review_url;
use crate::firm_slack::ProjectSlackBots;
use crate::nightly_project_update::slack::slack_plain_text;

/// What one action did, recorded as the workflow's output. Identifiers and
/// outcomes only — nothing a lawyer wrote is journaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// The Deadline was completed now and the message was updated.
    Completed,
    /// The reminder is older than the Deadline's latest change, so the click
    /// acted on nothing.
    Stale,
    /// The Deadline or its Project no longer exists.
    Gone,
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub(crate) enum ActionError {
    #[error("the Slack completion could not reach the store")]
    Store,
    #[error("the Slack message could not be updated")]
    Slack,
}

/// The portal door's verified, authorized request: who clicked, on which
/// reminder, on which message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Request {
    pub project_id: Uuid,
    pub deadline_id: Uuid,
    /// The person Navigator resolved the clicking Slack member to.
    pub actor_person_id: Uuid,
    /// The person's Navigator name, shown on the updated message.
    pub actor_name: String,
    pub channel_id: String,
    /// The Slack message timestamp the click arrived on.
    pub message_ts: String,
    /// The Deadline row's `updated_at` when the reminder was posted.
    pub revision: String,
    /// The portal origin the Review in Navigator link is built from.
    pub portal_origin: Option<String>,
    /// The canonical Project code the Review link names.
    pub project_code: String,
}

pub(crate) type Workflow = WorkflowRef<Request, Outcome, ActionError>;

/// One completion per reminder: the workflow id binds the Deadline to the
/// exact revision the clicked reminder was posted against. Derived from the
/// shared helper the portal composes the id with, so the two cannot drift.
#[must_use]
pub(crate) fn workflow_id(request: &Request) -> String {
    workflows::trigger::deadline_slack_action_workflow_id(request.deadline_id, &request.revision)
}

/// The updated reminder text: the completion, the lawyer, and the review
/// link the original message carried.
fn completed_message(request: &Request) -> String {
    let mut text = format!(
        ":white_check_mark: *Deadline completed* — by {}",
        slack_plain_text(&request.actor_name)
    );
    if let Some(url) = review_url(request.portal_origin.as_deref(), &request.project_code) {
        write!(text, " · <{url}|Review in Navigator>").expect("a String write never fails");
    }
    text
}

pub(crate) fn register(
    dbos: &DBOS,
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
) -> dbos::Result<Workflow> {
    dbos.register_workflow("DeadlineSlackAction", move |request: Request| {
        let store = store.clone();
        let bots = bots.clone();
        async move {
            let complete_store = store.clone();
            let complete_request = request.clone();
            let outcome = dbos::step_with(
                "complete-the-deadline",
                StepOptions {
                    max_attempts: 3,
                    ..StepOptions::default()
                },
                move || {
                    let store = complete_store.clone();
                    let request = complete_request.clone();
                    async move { complete(&store, &request).await }
                },
            )
            .await?;
            if outcome != Outcome::Completed {
                return Ok(outcome);
            }
            // The completion is recorded; the message refresh is best-effort.
            let update_store = store.clone();
            let update_bots = bots.clone();
            let update_request = request.clone();
            dbos::step_with(
                "update-the-reminder-message",
                StepOptions {
                    max_attempts: 3,
                    ..StepOptions::default()
                },
                move || {
                    let store = update_store.clone();
                    let bots = update_bots.clone();
                    let request = update_request.clone();
                    async move {
                        update_message(&store, bots.as_ref(), &request).await;
                        Ok::<(), dbos::Error<ActionError>>(())
                    }
                },
            )
            .await?;
            Ok(outcome)
        }
    })
}

/// The guarded completion: the reminder must still match the Deadline's
/// latest state, and the completion stamps the lawyer and Slack into the
/// Deadline's history. Idempotent — an already-completed Deadline keeps its
/// one completion.
async fn complete(
    store: &ApplicationStore,
    request: &Request,
) -> Result<Outcome, dbos::Error<ActionError>> {
    use store::project_deadlines::{complete_from_slack, DeadlineError};
    match complete_from_slack(
        store,
        request.project_id,
        request.deadline_id,
        &request.revision,
        request.actor_person_id,
    )
    .await
    {
        Ok(_) => Ok(Outcome::Completed),
        Err(DeadlineError::NotFound) => Ok(Outcome::Gone),
        Err(DeadlineError::Conflict) => Ok(Outcome::Stale),
        Err(_) => Err(dbos::Error::Application(ActionError::Store)),
    }
}

/// Best-effort refresh of the clicked message; the completion is already
/// recorded, so a failed update never rolls it back. A Firm with no usable
/// Slack bot posts nothing and the outcome still stands.
async fn update_message(store: &ApplicationStore, bots: &dyn ProjectSlackBots, request: &Request) {
    let slack = match bots.for_project(store, request.project_id).await {
        Ok(slack) => slack,
        Err(error) => {
            tracing::warn!(
                project_id = %request.project_id,
                deadline_id = %request.deadline_id,
                %error,
                "Deadline Slack completion could not resolve the Firm bot"
            );
            return;
        }
    };
    if let Err(error) = slack
        .update_message(
            &request.channel_id,
            &request.message_ts,
            &completed_message(request),
        )
        .await
    {
        tracing::warn!(
            deadline_id = %request.deadline_id,
            %error,
            "Deadline Slack completion could not update the reminder message"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firm_slack::SharedSlackBot;
    use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

    const REVIEW_LINK: &str = "Review in Navigator";

    fn request(project_id: Uuid, deadline_id: Uuid, actor: Uuid, revision: &str) -> Request {
        Request {
            project_id,
            deadline_id,
            actor_person_id: actor,
            actor_name: "Example Lawyer".into(),
            channel_id: "CPRIVATE".into(),
            message_ts: "1700000000.000100".into(),
            revision: revision.into(),
            portal_origin: Some("https://example.test".into()),
            project_code: "slack-completion-fixture".into(),
        }
    }

    #[test]
    fn the_completed_message_names_the_lawyer_and_keeps_the_review_link() {
        let request = request(
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
            "2026-12-12T18:00:00Z",
        );
        let text = completed_message(&request);
        assert!(text.contains("Example Lawyer"), "{text}");
        assert!(text.contains(REVIEW_LINK), "{text}");
        assert!(
            text.contains("https://example.test/app/projects/slack-completion-fixture/deadlines?review=court-dates")
        );
    }

    #[test]
    fn the_completed_message_without_a_portal_origin_has_no_dead_link() {
        let mut request = request(
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
            "2026-12-12T18:00:00Z",
        );
        request.portal_origin = None;
        assert!(!completed_message(&request).contains(REVIEW_LINK));
    }

    #[test]
    fn the_workflow_id_binds_the_deadline_to_its_reminder_revision() {
        let deadline = Uuid::now_v7();
        let mut first = request(Uuid::now_v7(), deadline, Uuid::now_v7(), "rev-1");
        first.project_code = String::new();
        assert_ne!(
            workflows::trigger::deadline_slack_action_workflow_id(deadline, "rev-1"),
            workflows::trigger::deadline_slack_action_workflow_id(deadline, "rev-2")
        );
        assert_eq!(workflow_id(&first), workflow_id(&first.clone()));
    }

    /// LAW-714: a confirmed click completes the Deadline once, records the
    /// lawyer and Slack as the history source, and an older reminder can no
    /// longer act on a changed or completed Deadline.
    #[tokio::test]
    async fn a_confirmed_click_completes_once_and_records_the_lawyer_and_slack_in_history() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project =
                seed_project_on_firm(&db, Some(firm_id), "Slack completion fixture").await;
            let deadline = store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: project.id,
                    title: Some("Hearing on motion".into()),
                    description: None,
                    due_at: "2026-12-16T09:30:00-08:00".into(),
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
            let request = request(project.id, deadline.id, lawyer_id, &deadline.updated_at);

            assert_eq!(complete(&db, &request).await.unwrap(), Outcome::Completed);
            let completed = store::project_deadlines::find(&db, project.id, deadline.id)
                .await
                .unwrap()
                .expect("the Deadline survives its completion");
            assert_eq!(completed.status, store::project_deadlines::STATUS_COMPLETE);
            let history = store::project_deadlines::history(&db, deadline.id)
                .await
                .unwrap();
            let completions: Vec<_> = history
                .iter()
                .filter(|event| event.changes.iter().any(|change| change == "Completed"))
                .collect();
            assert_eq!(completions.len(), 1, "{history:?}");
            assert_eq!(completions[0].actor_person_id, Some(lawyer_id));
            assert_eq!(completions[0].source.as_deref(), Some("slack"));

            // A second attempt on the same reminder records one completion:
            // the completion changed the row, so the older revision refuses.
            assert_eq!(complete(&db, &request).await.unwrap(), Outcome::Stale);
            let history = store::project_deadlines::history(&db, deadline.id)
                .await
                .unwrap();
            assert_eq!(
                history
                    .iter()
                    .filter(|event| event.changes.iter().any(|change| change == "Completed"))
                    .count(),
                1
            );

            let reopened = store::project_deadlines::reopen(&db, project.id, deadline.id)
                .await
                .unwrap();
            assert_eq!(complete(&db, &request).await.unwrap(), Outcome::Stale);
            let current = store::project_deadlines::find(&db, project.id, deadline.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(current.updated_at, reopened.updated_at);
            assert_eq!(current.status, store::project_deadlines::STATUS_OPEN);
        })
        .await;
    }

    /// LAW-714: the refreshed message goes to the channel and timestamp the
    /// click arrived on, carrying the lawyer's name and the review link.
    #[tokio::test]
    async fn the_refreshed_message_updates_the_clicked_message_in_place() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack refresh fixture").await;
            let request = request(
                project.id,
                Uuid::now_v7(),
                lawyer_id,
                "2026-12-12T18:00:00Z",
            );
            let capturing = Arc::new(workflows::CapturingSlackBot::new());
            update_message(&db, &SharedSlackBot(capturing.clone()), &request).await;
            let updates = capturing.updated_messages();
            assert_eq!(updates.len(), 1, "{updates:?}");
            let (channel, ts, text) = &updates[0];
            assert_eq!(channel, "CPRIVATE");
            assert_eq!(ts, "1700000000.000100");
            assert!(text.contains("Example Lawyer"), "{text}");
            assert!(text.contains(REVIEW_LINK), "{text}");
        })
        .await;
    }

    /// The durable workflow completes the Deadline, refreshes the clicked
    /// message, and a second click on an already-acted reminder is stale.
    #[tokio::test]
    async fn the_registered_workflow_completes_once_and_a_later_click_is_stale() {
        with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let db = ApplicationStore::from(pg.clone());
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack workflow fixture").await;
            let deadline = store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: project.id,
                    title: Some("Status conference".into()),
                    description: None,
                    due_at: "2026-12-16T09:30:00-08:00".into(),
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
            let dbos = crate::launched_dbos::launch(&pg, "deadline-slack-action-test");
            let capturing = Arc::new(workflows::CapturingSlackBot::new());
            let workflow = register(
                &dbos,
                db.clone(),
                Arc::new(SharedSlackBot(capturing.clone())),
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let request = request(project.id, deadline.id, lawyer_id, &deadline.updated_at);
            let id = workflow_id(&request);
            let run = |id: String, request: Request| {
                let workflow = workflow.clone();
                async move {
                    workflow
                        .run_with(
                            request,
                            dbos::RunOptions {
                                workflow_id: Some(&id),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap()
                }
            };
            assert_eq!(run(id, request.clone()).await, Outcome::Completed);
            assert_eq!(capturing.updated_messages().len(), 1);
            assert_eq!(
                run(format!("{}-again", workflow_id(&request)), request).await,
                Outcome::Stale
            );
            assert_eq!(
                capturing.updated_messages().len(),
                1,
                "a stale click updates nothing"
            );
            crate::launched_dbos::release(dbos).await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_missing_deadline_is_gone_and_a_store_failure_is_reported() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "sample-brand").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack gone fixture").await;
            let request = request(
                project.id,
                Uuid::now_v7(),
                lawyer_id,
                "2026-12-12T18:00:00Z",
            );
            assert_eq!(complete(&db, &request).await.unwrap(), Outcome::Gone);
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::test_support::hide_table(&pg, "project_deadlines").await;
            let failed = complete(&db, &request).await;
            store::test_support::restore_table(&pg, "project_deadlines").await;
            assert!(matches!(
                failed,
                Err(dbos::Error::Application(ActionError::Store))
            ));
        })
        .await;
    }

    /// Hands out `bot`, or reports the Firm bot unavailable.
    struct Bots(Option<Arc<dyn workflows::SlackBot>>);

    #[async_trait::async_trait]
    impl ProjectSlackBots for Bots {
        async fn for_project(
            &self,
            _: &ApplicationStore,
            _: Uuid,
        ) -> Result<Arc<dyn workflows::SlackBot>, crate::project_slack::LaneError> {
            self.0
                .clone()
                .ok_or_else(|| crate::project_slack::LaneError::Store("synthetic outage".into()))
        }
    }

    #[tokio::test]
    async fn the_message_updates_when_the_bot_answers_and_an_outage_never_fails_the_click() {
        let db = ApplicationStore::uninitialized();
        let request = request(Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), "rev-1");
        let slack = Arc::new(workflows::CapturingSlackBot::new());
        update_message(&db, &Bots(Some(slack.clone())), &request).await;
        let updated = slack.updated_messages();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].0, "CPRIVATE");

        update_message(&db, &Bots(None), &request).await;
        let refusing = wiremock::MockServer::start().await;
        let bot = workflows::SlackBotClient::with_base_url("synthetic", refusing.uri());
        update_message(&db, &Bots(Some(Arc::new(bot))), &request).await;
        assert_eq!(refusing.received_requests().await.unwrap().len(), 1);
    }
}
