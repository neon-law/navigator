use super::*;

#[tokio::test]
async fn meeting_reimport_preserves_identity_and_keeps_client_summary_separate() {
    crate::test_support::with_required_postgres(async {
        let db = crate::test_support::uninitialized_store();
        let project = crate::test_support::seed_project_on_firm(&db, None, "Conference fixture")
            .await
            .id;
        let other =
            crate::test_support::seed_project_on_firm(&db, None, "Other conference fixture")
                .await
                .id;
        let mut meeting = cloud::notion::Meeting {
            id: Uuid::now_v7(),
            title: "Private conference".into(),
            occurred_at: "2026-01-01T12:00:00Z".into(),
            edited_at: "2026-01-01T13:00:00Z".into(),
        };
        import_notion_meetings(project, None, std::slice::from_ref(&meeting))
            .await
            .unwrap();
        let original = for_project(&db, project).await.unwrap().pop().unwrap();
        assert!(for_project_client_visible(&db, project)
            .await
            .unwrap()
            .is_empty());
        assert!(
            import_notion_meetings(other, None, std::slice::from_ref(&meeting))
                .await
                .is_err()
        );
        let source = original.id.to_string();
        let args = IngestArgs {
            project_id: project,
            channel: channel::MEETING_SUMMARY,
            direction: direction::OUTBOUND,
            author_person_id: None,
            counterparty: None,
            subject: None,
            body: "Reviewed summary",
            source_ref: Some(&source),
            asset_id: None,
            occurred_at: &original.occurred_at,
        };
        ingest(&db, &args).await.unwrap();
        assert!(ingest(&db, &args).await.unwrap().deduped);
        meeting.title = "Revised private conference".into();
        meeting.edited_at = "2026-01-02T12:00:00Z".into();
        import_notion_meetings(project, None, std::slice::from_ref(&meeting))
            .await
            .unwrap();
        meeting.title = "Stale title".into();
        meeting.edited_at = "2026-01-01T13:00:00Z".into();
        import_notion_meetings(project, None, std::slice::from_ref(&meeting))
            .await
            .unwrap();
        let rows = for_project(&db, project).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .any(|r| r.id == original.id
                && r.subject.as_deref() == Some("Revised private conference")));
        assert_eq!(
            shared_meeting_summaries(project).await.unwrap(),
            ["Reviewed summary"]
        );
        assert_eq!(
            for_project_client_visible(&db, project)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(shared_meeting_summaries(other).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_email_original_can_be_filed_and_replayed_in_two_projects() {
    crate::test_support::with_required_postgres(async {
        let db = crate::test_support::uninitialized_store();
        let first = crate::test_support::seed_project_on_firm(&db, None, "First filing")
            .await
            .id;
        let second = crate::test_support::seed_project_on_firm(&db, None, "Second filing")
            .await
            .id;
        let args = IngestArgs {
            project_id: first,
            channel: channel::EMAIL_INBOUND,
            direction: direction::INBOUND,
            author_person_id: None,
            counterparty: Some("sender@example.test"),
            subject: Some("Filing notice"),
            body: "A filing was accepted.",
            source_ref: Some("eml:notice@example.test"),
            asset_id: None,
            occurred_at: "2026-01-01T13:00:00Z",
        };
        let first_filing = ingest_email(&db, &args, EmailDetails::default())
            .await
            .unwrap();
        let second_args = IngestArgs {
            project_id: second,
            ..args
        };
        let (second_filing, replay) = tokio::join!(
            ingest_email(&db, &second_args, EmailDetails::default()),
            ingest_email(&db, &second_args, EmailDetails::default()),
        );
        let second_filing = second_filing.unwrap();
        let replay = replay.unwrap();
        assert_eq!(second_filing.communication_id, replay.communication_id);
        assert_ne!(second_filing.deduped, replay.deduped);
        assert_ne!(
            first_filing.communication_id,
            second_filing.communication_id
        );
        assert!(find(&db, first, second_filing.communication_id)
            .await
            .unwrap()
            .is_none());
        assert!(find(&db, second, first_filing.communication_id)
            .await
            .unwrap()
            .is_none());
    })
    .await;
}
