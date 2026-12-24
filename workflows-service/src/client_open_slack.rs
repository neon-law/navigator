//! Post a notice to the Project's private Slack channel when a client opens the Project's matter page.
//!
//! The portal records each open in `client_project_open`, whose unique key keeps one row per client, Project and UTC
//! day. A DBOS sweep reads recent rows each minute and starts one notice workflow per row, keyed by the row's id, so an
//! open is posted once. The notice names only the mechanism and the time: no name, email, or document title. A Person
//! who is not a client posts nothing. A Project with no recorded private channel posts nothing and records one
//! telemetry event; there is no fallback channel.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use dbos::{StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use store::client_project_opens::{self, ClientProjectOpen};
use store::postgres::PostgresDb;
use store::{persons, projects};
use uuid::Uuid;
use workflows::dbos_engine::ScheduleStarter;

use crate::deadline_slack::slack_timed;
use crate::firm_slack::{post_once, ProjectSlackBots};
use crate::project_slack::LaneError;

/// How far back each sweep reads. An open older than this when the worker first sees it is not posted.
const LOOKBACK: chrono::TimeDelta = chrono::TimeDelta::minutes(30);

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
enum NoticeError {
    #[error("the client open notice could not be delivered")]
    Delivery,
    #[error("client opens could not be read")]
    Read,
}

/// The notice, naming only how it happened and when.
fn message(open: &ClientProjectOpen, zone: Tz) -> String {
    let when = slack_timed(open.opened_at.with_timezone(&zone).fixed_offset());
    if open.first_open {
        format!("*Client opened the matter page* (first sign-in)\nWhen: {when}")
    } else {
        format!("*Client opened the matter page*\nWhen: {when}")
    }
}

/// What one notice workflow did, recorded as its DBOS output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Posted,
    /// The Person who opened the page is not a client.
    NotClient,
    /// The Project has no recorded private channel.
    NoChannel,
    /// The Project's Firm has not connected Slack.
    SlackNotConnected,
    /// The open, its Person, or its Project no longer exists.
    Gone,
}

/// Identifiers only, so nothing about the client is journaled.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Notice {
    open_id: Uuid,
}

impl Notice {
    fn key(&self) -> String {
        format!("ClientProjectOpenNotice:{}", self.open_id)
    }
}

#[derive(Clone)]
struct Delivery {
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
}

impl Delivery {
    async fn send(&self, pg: &PostgresDb, notice: &Notice) -> Result<Outcome, NoticeError> {
        let Some(open) = client_project_opens::find(pg, notice.open_id)
            .await
            .map_err(|_| NoticeError::Delivery)?
        else {
            return Ok(Outcome::Gone);
        };
        let Some(person) = persons::find_by_id(&self.store, open.person_id)
            .await
            .map_err(|_| NoticeError::Delivery)?
        else {
            return Ok(Outcome::Gone);
        };
        if person.role != persons::Role::Client {
            return Ok(Outcome::NotClient);
        }
        let Some(project) = projects::find_by_id(&self.store, open.project_id)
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
            tracing::info!(
                event.name = "client_project_open.no_channel",
                project_id = %project.id,
                open_id = %open.id,
                "Project has no private Slack channel; the client open notice was not posted"
            );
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
        post_once(
            slack.as_ref(),
            channel,
            &notice.key(),
            &message(&open, zone),
        )
        .await
        .map_err(|_| NoticeError::Delivery)?;
        Ok(Outcome::Posted)
    }
}

async fn candidates(pg: &PostgresDb, now: DateTime<Utc>) -> Result<Vec<Notice>, NoticeError> {
    Ok(client_project_opens::since(pg, now - LOOKBACK)
        .await
        .map_err(|_| NoticeError::Read)?
        .iter()
        .map(|open| Notice { open_id: open.id })
        .collect())
}

pub(crate) fn register(
    dbos: &DBOS,
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
) -> dbos::Result<ScheduleStarter> {
    let (_, sweep) = register_workflows(dbos, store, bots)?;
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
) -> dbos::Result<Workflows> {
    let delivery = Delivery { store, bots };
    let notice = dbos.register_workflow("ClientProjectOpenNotice", move |request: Notice| {
        let delivery = delivery.clone();
        async move {
            dbos::step_with(
                "post-client-project-open",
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
    let sweep = dbos.register_workflow("ClientProjectOpenSweep", move |slot: DateTime<Utc>| {
        let notice = each.clone();
        async move {
            let notices = dbos::step("select-client-project-opens", move || async move {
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
                    tracing::warn!(workflow_id = %id, "client open notice failed");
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
    async fn a_missing_open_or_an_unavailable_firm_bot_posts_nothing() {
        use store::persons::{NewPerson, Role};
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, _) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Client open refusal").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let client = persons::create(
                &db,
                &NewPerson::with_role(
                    "Synthetic Client",
                    format!("client-refusal-{}@example.test", Uuid::now_v7().simple()),
                    Role::Client,
                ),
            )
            .await
            .unwrap();
            let pg = PostgresDb::application().await.unwrap();
            let open = client_project_opens::record(&pg, project.id, client.id, Utc::now())
                .await
                .unwrap()
                .unwrap();
            let notice = Notice { open_id: open.id };
            let delivery = |error: fn() -> LaneError| Delivery {
                store: db.clone(),
                bots: Arc::new(RefusingBots(error)),
            };
            let refused = delivery(|| LaneError::Refused("no Slack".into()));
            assert_eq!(
                refused
                    .send(
                        &pg,
                        &Notice {
                            open_id: Uuid::now_v7()
                        }
                    )
                    .await
                    .unwrap(),
                Outcome::Gone
            );
            assert_eq!(
                refused.send(&pg, &notice).await.unwrap(),
                Outcome::SlackNotConnected
            );
            assert_eq!(
                delivery(|| LaneError::ProjectGone("gone".into()))
                    .send(&pg, &notice)
                    .await
                    .unwrap(),
                Outcome::Gone
            );
            assert!(matches!(
                delivery(|| LaneError::Store("unavailable".into()))
                    .send(&pg, &notice)
                    .await,
                Err(NoticeError::Delivery)
            ));

            // A Project or a client deleted after the open leaves nothing to say.
            for table in ["project", "person"] {
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "BEGIN; SET LOCAL session_replication_role = replica; \
                     DELETE FROM {table}; COMMIT"
                )))
                .execute(pg.pool())
                .await
                .unwrap();
                assert_eq!(refused.send(&pg, &notice).await.unwrap(), Outcome::Gone);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_client_open_posts_once_a_day_and_firm_users_or_channelless_projects_post_nothing() {
        use crate::firm_slack::SharedSlackBot;
        use store::persons::{NewPerson, Role};
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let with_channel = seed_project_on_firm(&db, Some(firm_id), "Client open notice").await;
            let without_channel =
                seed_project_on_firm(&db, Some(firm_id), "Client open silent notice").await;
            projects::set_internal_slack_channel_id(&db, with_channel.id, "CPRIVATE")
                .await
                .unwrap();
            let client = persons::create(
                &db,
                &NewPerson::with_role(
                    "Synthetic Client",
                    format!("client-open-{}@example.test", Uuid::now_v7().simple()),
                    Role::Client,
                ),
            )
            .await
            .unwrap();
            let pg = PostgresDb::application().await.unwrap();
            let now = Utc::now();
            let recorded = client_project_opens::record(&pg, with_channel.id, client.id, now)
                .await
                .unwrap();
            assert!(recorded.is_some_and(|open| open.first_open));
            assert!(
                client_project_opens::record(&pg, with_channel.id, client.id, now)
                    .await
                    .unwrap()
                    .is_none(),
                "a reload the same day records nothing"
            );
            // A Firm user's read, including a lawyer previewing the client page, never reaches the recorder; the
            // workflow refuses one anyway.
            client_project_opens::record(
                &pg,
                with_channel.id,
                lawyer_id,
                now + chrono::TimeDelta::seconds(1),
            )
            .await
            .unwrap();
            client_project_opens::record(
                &pg,
                without_channel.id,
                client.id,
                now + chrono::TimeDelta::seconds(2),
            )
            .await
            .unwrap();

            let slack = Arc::new(workflows::CapturingSlackBot::new());
            let delivery = Delivery {
                store: db,
                bots: Arc::new(SharedSlackBot(slack.clone())),
            };
            let notices = candidates(&pg, now).await.unwrap();
            assert_eq!(notices.len(), 3);
            let mut outcomes = Vec::new();
            for notice in notices.iter().chain(&notices) {
                outcomes.push(delivery.send(&pg, notice).await.unwrap());
            }
            assert_eq!(
                outcomes,
                [
                    Outcome::Posted,
                    Outcome::NotClient,
                    Outcome::NoChannel,
                    Outcome::Posted,
                    Outcome::NotClient,
                    Outcome::NoChannel,
                ]
            );
            let posted = slack.posted_messages();
            assert_eq!(posted.len(), 1, "{posted:#?}");
            let (channel, text) = &posted[0];
            assert_eq!(channel, "CPRIVATE");
            assert!(
                text.starts_with("*Client opened the matter page* (first sign-in)\nWhen: "),
                "{text}"
            );
            for private in [
                "Synthetic",
                "example.test",
                &with_channel.code,
                &with_channel.name,
            ] {
                assert!(
                    !text.contains(private),
                    "the notice names {private:?}: {text}"
                );
            }
        })
        .await;
    }

    #[test]
    fn a_later_open_is_not_a_first_sign_in() {
        let open = ClientProjectOpen {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            person_id: Uuid::nil(),
            opened_at: DateTime::parse_from_rfc3339("2026-12-15T01:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            first_open: false,
        };
        let text = message(&open, chrono_tz::America::Los_Angeles);
        assert!(
            text.starts_with(
                "*Client opened the matter page*\nWhen: Mon, Dec 14 2026 at 5:00 PM -08:00"
            ),
            "{text}"
        );
    }

    /// The launched schedule starts the minute's sweep, which posts a recent open once, and stops with its token.
    #[tokio::test]
    async fn the_launched_schedule_starts_a_sweep_and_stops_with_its_token() {
        use store::persons::{NewPerson, Role};
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm};

        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let db = ApplicationStore::uninitialized();
            let (firm_id, _) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Client open sweep").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CSWEEP")
                .await
                .unwrap();
            let email = format!("client-sweep-{}@example.test", Uuid::now_v7().simple());
            let client = NewPerson::with_role("Synthetic Client", email, Role::Client);
            let client = persons::create(&db, &client).await.unwrap();
            let opened = client_project_opens::record(&pg, project.id, client.id, Utc::now()).await;
            assert!(opened.unwrap().is_some());
            let dbos = crate::launched_dbos::launch(&pg, "client-open-sweep-test");
            let capturing = Arc::new(workflows::CapturingSlackBot::new());
            let starter = register(
                &dbos,
                ApplicationStore::from(pg.clone()),
                Arc::new(crate::firm_slack::SharedSlackBot(capturing.clone())),
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let stop = dbos::CancellationToken::new();
            let task = starter(stop.clone());
            let posted = tokio::time::timeout(Duration::from_secs(30), async {
                while capturing.posted_messages().is_empty() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            posted.await.expect("the sweep posts the open");
            stop.cancel();
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap();
            crate::launched_dbos::release(dbos).await;
            let posted = capturing.posted_messages();
            assert_eq!(posted.len(), 1, "{posted:#?}");
            assert_eq!(posted[0].0, "CSWEEP");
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
            let (firm_id, _) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Synthetic outage").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let client = persons::create(
                &db,
                &persons::NewPerson::with_role(
                    "Synthetic Client",
                    format!("client-outage-{}@example.test", Uuid::now_v7().simple()),
                    persons::Role::Client,
                ),
            )
            .await
            .unwrap();
            let open = client_project_opens::record(&pg, project.id, client.id, Utc::now())
                .await
                .unwrap()
                .unwrap();
            let first = Notice { open_id: open.id };
            let channelless = seed_project_on_firm(&db, Some(firm_id), "Synthetic silence").await;
            let quiet = client_project_opens::record(&pg, channelless.id, client.id, Utc::now())
                .await
                .unwrap()
                .unwrap();
            let quiet = Notice { open_id: quiet.id };
            let bots = Arc::new(RefusingBots(|| LaneError::Store("unavailable".into())));
            let dbos = crate::launched_dbos::launch(&pg, "client-open-outage-test");
            let (notice, sweep) = register_workflows(&dbos, db, bots).unwrap();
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
            assert!(logs.contains("client open notice failed"), "{logs}");
            assert!(logs.contains(&first.key()), "{logs}");
            let failed = logs
                .lines()
                .filter(|line| line.contains("client open notice failed"));
            assert!(!failed.into_iter().any(|line| line.contains(&quiet.key())));
            crate::launched_dbos::release(dbos).await;
        })
        .await;
    }
}
