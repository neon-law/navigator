//! Native PostgreSQL acceptance for roster reconciliation and actual notice delivery.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeDelta, Utc};
use store::application_store::ApplicationStore;
use uuid::Uuid;
use workflows::{CapturingSlackBot, SlackBot, SlackBotError, SlackChannel, SlackMessageReceipt};
use workflows_service::nightly_project_update::{membership, repository::RepositoryForge, slack};

#[path = "support/native_project.rs"]
mod native_project;

/// The existing capture transport plus the roster state its API does not model.
#[derive(Default)]
struct RosterSlack {
    capture: CapturingSlackBot,
    members: Mutex<BTreeMap<String, BTreeSet<String>>>,
    removed: Mutex<Vec<(String, String)>>,
    looked_up: Mutex<Vec<String>>,
}

#[async_trait]
impl SlackBot for RosterSlack {
    async fn create_private_channel(&self, name: &str) -> Result<SlackChannel, SlackBotError> {
        self.capture.create_private_channel(name).await
    }

    async fn post_message(&self, channel: &str, text: &str) -> Result<(), SlackBotError> {
        self.capture.post_message(channel, text).await
    }

    async fn post_message_with_receipt(
        &self,
        channel: &str,
        text: &str,
        correlation: Option<&str>,
    ) -> Result<SlackMessageReceipt, SlackBotError> {
        self.capture
            .post_message_with_receipt(channel, text, correlation)
            .await
    }

    async fn message_receipt_by_correlation(
        &self,
        channel: &str,
        correlation: &str,
    ) -> Result<Option<SlackMessageReceipt>, SlackBotError> {
        self.capture
            .message_receipt_by_correlation(channel, correlation)
            .await
    }

    async fn user_id_by_email(&self, email: &str) -> Result<Option<String>, SlackBotError> {
        self.looked_up.lock().unwrap().push(email.to_owned());
        Ok(None)
    }

    async fn channel_member_ids(&self, channel: &str) -> Result<Vec<String>, SlackBotError> {
        Ok(self
            .members
            .lock()
            .unwrap()
            .get(channel)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect())
    }

    async fn invite_to_channel(
        &self,
        channel: &str,
        users: &[String],
    ) -> Result<(), SlackBotError> {
        self.members
            .lock()
            .unwrap()
            .entry(channel.to_owned())
            .or_default()
            .extend(users.iter().cloned());
        Ok(())
    }

    async fn remove_from_channel(&self, channel: &str, user: &str) -> Result<bool, SlackBotError> {
        let removed = self
            .members
            .lock()
            .unwrap()
            .entry(channel.to_owned())
            .or_default()
            .remove(user);
        if removed {
            self.removed
                .lock()
                .unwrap()
                .push((channel.to_owned(), user.to_owned()));
        }
        Ok(removed)
    }
}

async fn seed_deadlines(source: &ApplicationStore, project_id: Uuid, due: chrono::DateTime<Utc>) {
    for (category, authority, title) in [
        ("court", "court_order", "Synthetic motion"),
        ("internal", "internal", "Synthetic repository update"),
    ] {
        let row = store::project_deadlines::create(
            source,
            &store::project_deadlines::NewDeadline {
                project_id,
                title: Some(title.into()),
                description: None,
                due_at: due.to_rfc3339(),
                due_on: None,
                hearing: None,
                effort_minutes: None,
                authority_kind: authority.into(),
                authority: String::new(),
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
        if category == "court" {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let confirm = concat!(
                "UPDATE project_deadlines ",
                "SET calendar_review_pending=false WHERE id=$1"
            );
            sqlx::query(confirm)
                .bind(row.id)
                .execute(pg.pool())
                .await
                .unwrap();
        }
    }
}

fn assert_court_deadline_notice(message: &str, timestamp: i64) {
    assert!(message.contains("Open deadlines: 2."));
    assert!(message.contains("Synthetic motion"));
    assert!(message.contains(&format!("<!date^{timestamp}^{{date_short}} at {{time}}|")));
    assert!(!message.contains("court_order:"));
    assert!(message.contains("Synthetic repository update"));
    let review_link = "/deadlines?review=court-dates|Review in Navigator";
    assert!(message.contains(review_link));
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Reuse one synthetic roster across repair and delivery checks.
async fn complete_native_roster_removes_only_stale_members_and_notices_mention_recorded_identities()
{
    store::test_support::with_postgres(Box::pin(async {
        let source = ApplicationStore::uninitialized();
        let (project, _) = Box::pin(native_project::matter(&source)).await;
        store::projects::set_internal_slack_channel_id(&source, project.id, "COWNED")
            .await
            .unwrap();
        let person = store::persons::create(
            &source,
            &store::persons::NewPerson::with_role(
                "Synthetic clerk",
                format!("clerk-{}@example.test", Uuid::new_v4()),
                store::persons::Role::Clerk,
            ),
        )
        .await
        .unwrap();
        store::projects::add_participation(&source, project.id, person.id, "clerk")
            .await
            .unwrap();
        store::external_identities::link(
            &source,
            person.id,
            store::external_identities::ExternalSystem::Slack,
            "URECORDED",
            None,
        )
        .await
        .unwrap();
        let provider = Arc::new(RosterSlack {
            members: Mutex::new(BTreeMap::from([
                ("COWNED".into(), BTreeSet::from(["U-STALE".into()])),
                ("COTHER".into(), BTreeSet::from(["U-OTHER".to_owned()])),
            ])),
            ..Default::default()
        });
        let bot: Arc<dyn SlackBot> = provider.clone();
        let report = membership::invite_members(&source, &bot, project.id, "COWNED")
            .await
            .unwrap();
        assert_eq!(
            (report.invited, report.removed, report.unmatched_assignments),
            (1, 1, 0)
        );
        assert_eq!(
            *provider.removed.lock().unwrap(),
            [("COWNED".to_owned(), "U-STALE".to_owned())]
        );
        assert_eq!(
            provider.members.lock().unwrap()["COWNED"],
            BTreeSet::from(["URECORDED".to_owned()])
        );
        assert_eq!(
            provider.members.lock().unwrap()["COTHER"],
            BTreeSet::from(["U-OTHER".to_owned()])
        );
        let replay = membership::invite_members(&source, &bot, project.id, "COWNED")
            .await
            .unwrap();
        assert_eq!(
            (replay.invited, replay.removed, replay.already_members),
            (0, 0, 1)
        );
        let now = Utc::now();
        let due = now - TimeDelta::hours(1);
        seed_deadlines(&source, project.id, due).await;
        assert!(!slack::post_notice(
            &source,
            bot.as_ref(),
            &RepositoryForge::None,
            Some("https://example.test"),
            "2026-11-20",
            project.id
        )
        .await
        .unwrap());
        assert!(provider.capture.posted_messages().is_empty());

        let zone = store::projects::calendar_timezone(&source, &project)
            .await
            .unwrap();
        let today = Utc::now().with_timezone(&zone).date_naive();
        let pg = source.postgres().await.unwrap();
        store::tasks::create(
            &pg,
            project.id,
            person.id,
            &store::tasks::NewProjectTask {
                title: "Draft motion <!channel>".to_owned(),
                body: Some("Synthetic details".to_owned()),
                assignee_id: Some(person.id),
                due_on: Some(today),
                filing: None,
            },
        )
        .await
        .unwrap();
        store::time_entries::create(
            &pg,
            project.id,
            person.id,
            &store::time_entries::NewTimeEntry {
                attorney_id: person.id,
                performed_on: "2026-11-20".parse().unwrap(),
                minutes: 12,
                description: "Synthetic private billing narrative".into(),
                activity: None,
                billable: false,
                rate_cents_per_hour: 0,
                source: store::time_entries::TimeEntrySource::Manual,
            },
        )
        .await
        .unwrap();
        for _ in 0..2 {
            assert!(slack::post_notice(
                &source,
                bot.as_ref(),
                &RepositoryForge::None,
                Some("https://example.test"),
                "2026-11-21",
                project.id
            )
            .await
            .unwrap());
        }
        let posted = provider.capture.posted_messages();
        assert_eq!(
            posted.len(),
            1,
            "the provider receipt joins the repeated notice"
        );
        let (channel, message) = &posted[0];
        assert_eq!(channel, "COWNED");
        assert!(message.starts_with("<@URECORDED> The daily project update"));
        assert!(!message.contains("U-STALE") && !message.contains("U-OTHER"));
        assert!(message.contains("*Tasks due in the next 7 days (1)*"));
        assert!(message.contains("Draft motion &lt;!channel&gt;"));
        assert!(!message.contains("Synthetic details"));
        assert!(message.contains("Manual time entries for 2026-11-20: 1."));
        assert!(!message.contains("Synthetic private billing narrative"));
        assert_court_deadline_notice(message, due.timestamp());
        sqlx::query("UPDATE firm SET slack_project_updates=false WHERE id=$1")
            .bind(project.firm_id.unwrap())
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(!slack::post_notice(
            &source,
            bot.as_ref(),
            &RepositoryForge::None,
            Some("https://example.test"),
            "2026-11-22",
            project.id
        )
        .await
        .unwrap());
        assert_eq!(provider.capture.posted_messages(), posted);
        assert!(
            provider.looked_up.lock().unwrap().is_empty(),
            "recorded identity needs no email lookup"
        );
    }))
    .await;
}

#[tokio::test]
async fn unmatched_and_empty_native_rosters_cannot_remove_channel_members_or_invent_mentions() {
    store::test_support::with_postgres(Box::pin(async {
        let source = ApplicationStore::uninitialized();
        let (project, _) = Box::pin(native_project::matter(&source)).await;
        store::projects::set_internal_slack_channel_id(&source, project.id, "CINCOMPLETE")
            .await
            .unwrap();
        let person = store::persons::create(
            &source,
            &store::persons::NewPerson::with_role(
                "Synthetic unmatched clerk",
                format!("unmatched-{}@example.test", Uuid::new_v4()),
                store::persons::Role::Clerk,
            ),
        )
        .await
        .unwrap();
        let participation =
            store::projects::add_participation(&source, project.id, person.id, "clerk")
                .await
                .unwrap();
        let initial = BTreeSet::from(["U-RETAIN".to_owned(), "U-UNKNOWN".to_owned()]);
        let provider = Arc::new(RosterSlack {
            members: Mutex::new(BTreeMap::from([("CINCOMPLETE".into(), initial.clone())])),
            ..Default::default()
        });
        let bot: Arc<dyn SlackBot> = provider.clone();
        let incomplete = membership::invite_members(&source, &bot, project.id, "CINCOMPLETE")
            .await
            .unwrap();
        assert_eq!(
            (
                incomplete.unmatched_assignments,
                incomplete.removed,
                incomplete.invited
            ),
            (1, 0, 0)
        );
        let zone = store::projects::calendar_timezone(&source, &project)
            .await
            .unwrap();
        let pg = source.postgres().await.unwrap();
        store::tasks::create(
            &pg,
            project.id,
            person.id,
            &store::tasks::NewProjectTask {
                title: "Synthetic outstanding work".into(),
                body: None,
                assignee_id: Some(person.id),
                due_on: Some(Utc::now().with_timezone(&zone).date_naive()),
                filing: None,
            },
        )
        .await
        .unwrap();
        assert!(slack::post_notice(
            &source,
            bot.as_ref(),
            &RepositoryForge::None,
            None,
            "2026-11-21",
            project.id
        )
        .await
        .unwrap());
        let posted = provider.capture.posted_messages();
        assert_eq!(posted.len(), 1);
        assert!(
            !posted[0].1.contains("<@"),
            "unknown memberships cannot supply Person mentions"
        );
        store::projects::remove_participation(&source, participation.id)
            .await
            .unwrap();
        let empty = membership::invite_members(&source, &bot, project.id, "CINCOMPLETE")
            .await
            .unwrap();
        assert_eq!(
            (empty.unmatched_assignments, empty.removed, empty.invited),
            (0, 0, 0)
        );
        assert!(provider.removed.lock().unwrap().is_empty());
        assert_eq!(provider.members.lock().unwrap()["CINCOMPLETE"], initial);
        assert!(provider
            .looked_up
            .lock()
            .unwrap()
            .iter()
            .all(|email| email == &person.email));
    }))
    .await;
}
