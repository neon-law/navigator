//! Native logged-call mapping and client-visibility regression (LAW-424).
use super::*;

#[tokio::test]
async fn a_logged_call_carries_its_direction_and_role_at_the_top_level() {
    crate::test_support::with_postgres(async {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let (_, notation_id, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
        let project_id: uuid::Uuid =
            sqlx::query_scalar("SELECT project_id FROM notation WHERE id=$1")
                .bind(notation_id)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        let application_store = crate::application_store::ApplicationStore::uninitialized();

        let call = record_call(
            &application_store,
            &NewCall {
                project_id,
                counterparty: "client@example.com".into(),
                body: "Discussed the engagement.".into(),
                at: "2026-10-09T15:00:00-07:00".into(),
                call: CallDetails {
                    direction: "inbound".into(),
                    counterparty_role: "client".into(),
                    duration_minutes: Some(20),
                    recorded: "none".into(),
                    meet_and_confer: None,
                    client_visible: false,
                },
                agreements: vec![],
                ..NewCall::default()
            },
        )
        .await
        .expect("log the call");
        assert_eq!(call.direction, "inbound");
        assert_eq!(call.counterparty_role.as_deref(), Some("client"));
        assert_eq!(call.call.as_ref().unwrap().direction, "inbound");

        // The firm kept the note internal, so the client lens hides it.
        assert!(for_project_client_visible(&application_store, project_id)
            .await
            .unwrap()
            .is_empty());
        let persisted = for_project(&application_store, project_id).await.unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].id, call.id);
        assert_eq!(persisted[0].direction, "inbound");
        assert_eq!(persisted[0].counterparty_role.as_deref(), Some("client"));
        assert_eq!(persisted[0].call.as_ref().unwrap().direction, "inbound");
    })
    .await;
}

/// LAW-587: a manually logged text keeps its counterparty role and its own
/// direction in the channel, while the row stays firm-internal and off the
/// client lens. An unknown role or a non-SMS channel is refused.
#[tokio::test]
async fn a_logged_text_keeps_its_role_and_stays_off_the_client_lens() {
    crate::test_support::with_postgres(async {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let (_, notation_id, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
        let project_id: uuid::Uuid =
            sqlx::query_scalar("SELECT project_id FROM notation WHERE id=$1")
                .bind(notation_id)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let args = |channel| IngestArgs {
            project_id,
            channel,
            direction: direction::INTERNAL,
            author_person_id: None,
            counterparty: Some("+15555550100"),
            subject: None,
            body: "Running ten minutes late.",
            source_ref: None,
            asset_id: None,
            occurred_at: "2026-10-09T15:00:00-07:00",
        };

        let ingested = ingest_sms(
            &application_store,
            &args(channel::SMS_OUTBOUND),
            Some("client"),
        )
        .await
        .expect("log the text");
        let row = find(&application_store, project_id, ingested.communication_id)
            .await
            .unwrap()
            .expect("the text reads back");
        assert_eq!(row.channel, channel::SMS_OUTBOUND);
        assert_eq!(row.counterparty_role.as_deref(), Some("client"));
        assert_eq!(row.direction, direction::INTERNAL);
        assert!(for_project_client_visible(&application_store, project_id)
            .await
            .unwrap()
            .is_empty());

        assert!(ingest_sms(
            &application_store,
            &args(channel::SMS_INBOUND),
            Some("landlord")
        )
        .await
        .is_err());
        assert!(
            ingest_sms(&application_store, &args(channel::EMAIL_INBOUND), None)
                .await
                .is_err()
        );
    })
    .await;
}
