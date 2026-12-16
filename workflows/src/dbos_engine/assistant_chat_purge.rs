//! The daily hard deletion of expired Assistant Chats and their turns, and of
//! Matter Workspace turns past their 30 days unless a Legal Hold stands on the
//! Project. Returns the rows each run deleted.
use std::time::SystemTime;

use dbos::{ScheduleSpec, ScheduledWorkflowInput, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::postgres::PostgresDb;

pub const WORKFLOW: &str = "AssistantChatPurge";
pub const SCHEDULE: &str = "05 4 * * *";

pub type Input = ScheduledWorkflowInput<()>;
pub type Workflow = WorkflowRef<Input, u64, PurgeError>;

#[derive(Debug, thiserror::Error, Deserialize, Serialize)]
#[error("expired Assistant Chats could not be purged")]
pub struct PurgeError;

pub(super) fn register(dbos: &DBOS, pg: PostgresDb) -> dbos::Result<Workflow> {
    dbos.register_workflow(WORKFLOW, move |input: Input| {
        let pg = pg.clone();
        async move {
            let cutoff = input.scheduled_time.into();
            let chats_pg = pg.clone();
            let chats = dbos::step("purge-expired-chats", move || {
                let pg = chats_pg.clone();
                async move {
                    let removed = store::assistant_chat::purge_expired(&pg, cutoff)
                        .await
                        .map_err(|error| {
                            tracing::error!(%error, "Assistant Chat purge failed");
                            dbos::Error::Application(PurgeError)
                        })?;
                    tracing::info!(removed, "expired Assistant Chats purged");
                    Ok(removed)
                }
            })
            .await?;
            let turns = dbos::step("purge-workspace-transcripts", move || {
                let pg = pg.clone();
                async move {
                    let removed = store::matter_workspace::purge_expired_turns(&pg, cutoff)
                        .await
                        .map_err(|error| {
                            tracing::error!(%error, "Matter Workspace transcript purge failed");
                            dbos::Error::Application(PurgeError)
                        })?;
                    tracing::info!(removed, "expired Matter Workspace turns purged");
                    Ok(removed)
                }
            })
            .await?;
            Ok(chats + turns)
        }
    })
}

pub(super) fn schedule(workflow: &Workflow) -> dbos::Result<ScheduleSpec> {
    ScheduleSpec::new("daily-assistant-chat-purge", workflow, SCHEDULE, &())
}

pub(super) fn manual_input() -> Input {
    Input {
        scheduled_time: SystemTime::now(),
        context: (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::{PgConnectOptions, PgSslMode};
    use store::test_support::{postgres_test_port, PostgresFixture};
    use uuid::Uuid;

    async fn chat_fixture() -> (PostgresFixture, String) {
        let port = postgres_test_port();
        let fixture = PostgresFixture::create_unactivated(
            PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port)
                .username("postgres")
                .password("synthetic")
                .database("smoke")
                .ssl_mode(PgSslMode::Disable),
        )
        .await
        .unwrap();
        let url = format!(
            "postgres://postgres:synthetic@127.0.0.1:{port}/{}",
            fixture.database()
        );
        (fixture, url)
    }

    async fn seed_chats(pg: &PostgresDb) -> (Uuid, Uuid, Uuid) {
        let person = Uuid::now_v7();
        sqlx::query("INSERT INTO person (id, name, email) VALUES ($1, 'Synthetic Person', $2)")
            .bind(person)
            .bind(format!("{person}@example.com"))
            .execute(pg.pool())
            .await
            .unwrap();
        let expired = store::assistant_chat::create(pg, person).await.unwrap();
        let younger = store::assistant_chat::create(pg, person).await.unwrap();
        sqlx::query(
            "UPDATE assistant_chat SET created_at = created_at - interval '744 hours',
                                       expires_at = expires_at - interval '744 hours' WHERE id = $1",
        ).bind(expired.id).execute(pg.pool()).await.unwrap();

        (person, expired.id, younger.id)
    }

    #[tokio::test]
    async fn startup_purges_restored_rows_before_returning_and_refuses_a_failed_purge() {
        let (fixture, url) = chat_fixture().await;
        let pg = fixture.postgres();
        let (_, expired, younger) = seed_chats(pg).await;
        let settings = super::super::config(&url, "synthetic-startup-purge");
        let runtime = DBOS::new(settings.clone());
        let workflow = register(&runtime, pg.clone()).unwrap();
        for chat in [expired, younger] {
            sqlx::query(
                "INSERT INTO assistant_turn (id, person_id, assistant_chat_id, position, kind, content)
                 SELECT $1, person_id, id, 1, 'prompt', 'Synthetic prompt'
                 FROM assistant_chat WHERE id = $2",
            )
            .bind(Uuid::now_v7())
            .bind(chat)
            .execute(pg.pool())
            .await
            .unwrap();
        }

        super::super::launch_with_native_schedules(&runtime, false, Some(&workflow), None)
            .await
            .unwrap();
        let chats: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM assistant_chat")
            .fetch_all(pg.pool())
            .await
            .unwrap();
        let linked_turns: Vec<Uuid> =
            sqlx::query_scalar("SELECT assistant_chat_id FROM assistant_turn")
                .fetch_all(pg.pool())
                .await
                .unwrap();
        assert_eq!(chats, [younger]);
        assert_eq!(linked_turns, [younger]);
        runtime.shutdown().await;

        sqlx::query("ALTER TABLE assistant_chat RENAME TO unavailable_chat")
            .execute(pg.pool())
            .await
            .unwrap();
        let restarted = DBOS::new(settings);
        let workflow = register(&restarted, pg.clone()).unwrap();
        let error =
            super::super::launch_with_native_schedules(&restarted, false, Some(&workflow), None)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("Assistant Chat startup purge"));
        fixture.close().await.unwrap();
    }

    #[tokio::test]
    async fn scheduled_purge_is_registered_and_manual_replay_joins_the_same_run() {
        let (fixture, url) = chat_fixture().await;
        let pg = fixture.postgres();
        let (person, _, younger) = seed_chats(pg).await;
        let runtime = DBOS::new(super::super::config(&url, "synthetic-chat-purge"));
        let workflow = register(&runtime, pg.clone()).unwrap();
        let spec = schedule(&workflow).unwrap();
        assert_eq!(spec.schedule, SCHEDULE);
        runtime.launch().await.unwrap();
        runtime.apply_schedules(&[spec]).await.unwrap();
        let slot = "AssistantChatPurge:manual-synthetic";
        let manual = super::super::ManualSchedules {
            assistant_chat_purge: Some(workflow.clone()),
            ..Default::default()
        };
        assert!(manual.start(WORKFLOW, slot).await.unwrap());
        let first = runtime.retrieve_workflow::<u64, PurgeError>(slot).unwrap();
        assert_eq!(first.result().await.unwrap(), 1);
        assert!(store::assistant_chat::get_for(pg, person, younger)
            .await
            .unwrap()
            .is_some());
        runtime.shutdown().await;

        let resumed = DBOS::new(super::super::config(&url, "synthetic-chat-purge"));
        let workflow = register(&resumed, pg.clone()).unwrap();
        resumed.launch().await.unwrap();
        let replay = workflow
            .start_with(
                manual_input(),
                dbos::StartOptions {
                    workflow_id: Some(slot),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(replay.result().await.unwrap(), 1);
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM assistant_chat")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1);
        resumed.shutdown().await;
        fixture.close().await.unwrap();
    }
}
