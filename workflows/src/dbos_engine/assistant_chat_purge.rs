//! The daily hard deletion of expired Assistant Chats and their turns.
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
            dbos::step("purge-expired-chats", move || {
                let pg = pg.clone();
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
            .await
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

    #[tokio::test]
    async fn scheduled_purge_is_registered_and_manual_replay_joins_the_same_run() {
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
        let pg = fixture.postgres();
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

        let url = format!(
            "postgres://postgres:synthetic@127.0.0.1:{port}/{}",
            fixture.database()
        );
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
        assert!(store::assistant_chat::get_for(pg, person, younger.id)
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
