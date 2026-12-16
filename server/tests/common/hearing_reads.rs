use super::{build_fixture, create_read_test_hearing, get, response_text, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;

#[tokio::test]
async fn hearing_board_and_details_respect_participation_and_client_visibility() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let lawyer = store::persons::find_by_email_ci(&fx.application_store, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        let start = chrono::Utc::now() + chrono::Days::new(7);
        let shared =
            create_read_test_hearing(&fx, "Shared synthetic hearing", lawyer.id, Some(1), start)
                .await;
        let internal =
            create_read_test_hearing(&fx, "Internal synthetic hearing", lawyer.id, None, start)
                .await;

        let board = get(&fx, "/app/api/lawyer/hearings", Some(&fx.lawyer)).await;
        assert_eq!(board.status(), StatusCode::OK);
        let body = board.into_body().collect().await.unwrap().to_bytes();
        let board: Value = serde_json::from_slice(&body).unwrap();
        let rows = board["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for deadline in [&shared, &internal] {
            let row = rows
                .iter()
                .find(|row| row["deadline_id"] == deadline.id.to_string())
                .unwrap();
            assert_eq!(row["project"], fx.project_code);
            assert_eq!(row["responsible_name"], lawyer.name);
            assert_eq!(row["duration_minutes"], 30);
            assert_eq!(row["setting_evidence"], "Synthetic court setting");
        }

        let empty = get(
            &fx,
            "/app/api/lawyer/hearings?mode=in_person",
            Some(&fx.lawyer),
        )
        .await;
        assert_eq!(empty.status(), StatusCode::OK);
        let empty: Value = serde_json::from_str(&response_text(empty).await).unwrap();
        assert_eq!(empty["rows"], serde_json::json!([]));

        let board_page = get(&fx, "/app/lawyer/hearings", Some(&fx.lawyer)).await;
        assert_eq!(board_page.status(), StatusCode::OK);
        let board_html = response_text(board_page).await;
        assert!(board_html.contains("Shared synthetic hearing"));
        assert!(board_html.contains(&format!("/app/hearings/{}", shared.id)));

        let shared_path = format!("/app/hearings/{}", shared.id);
        let lawyer_page = get(&fx, &shared_path, Some(&fx.lawyer)).await;
        assert_eq!(lawyer_page.status(), StatusCode::OK);
        let lawyer_html = response_text(lawyer_page).await;
        assert!(lawyer_html.contains("Shared synthetic hearing"));
        assert!(lawyer_html.contains("File-Ready papers and exhibits"));

        let client_page = get(&fx, &shared_path, Some(&fx.client)).await;
        assert_eq!(client_page.status(), StatusCode::OK);
        let client_html = response_text(client_page).await;
        assert!(client_html.contains("Example courtroom"));
        assert!(client_html.contains("What to bring and how to attend"));
        assert!(!client_html.contains("File-Ready papers and exhibits"));

        let internal_path = format!("/app/hearings/{}", internal.id);
        assert_eq!(
            get(&fx, &internal_path, Some(&fx.client)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, &shared_path, Some(&fx.outsider)).await.status(),
            StatusCode::NOT_FOUND
        );
    })
    .await;
}

#[tokio::test]
async fn the_board_applies_coverage_after_the_substitute_accepts() {
    use super::calendar_item_form;
    use uuid::Uuid;

    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let lawyer = store::persons::find_by_email_ci(db, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        let substitute = store::persons::find_by_email_ci(db, "seated-admin@example.com")
            .await
            .unwrap()
            .unwrap();
        let start = chrono::Utc::now() + chrono::Days::new(7);
        let hearing =
            create_read_test_hearing(&fx, "Coverage test hearing", lawyer.id, None, start).await;
        let hearing_path = format!("/app/hearings/{}", hearing.id);
        let work_path = format!("{hearing_path}/work");
        let referer = format!("https://www.neonlaw.com{hearing_path}");
        let objective = "Resolve the disputed date";
        let objectives = calendar_item_form(
            &fx,
            &fx.lawyer,
            &work_path,
            &referer,
            &[("action", "objectives"), ("objective1", objective)],
        )
        .await;
        assert_eq!(objectives.status(), StatusCode::SEE_OTHER);
        assert_eq!(objectives.headers()["location"], hearing_path);

        let offer_id = Uuid::new_v4().to_string();
        let substitute_id = substitute.id.to_string();
        let offer = calendar_item_form(
            &fx,
            &fx.lawyer,
            &work_path,
            &referer,
            &[
                ("action", "offer_coverage"),
                ("offer_id", &offer_id),
                ("substitute", &substitute_id),
            ],
        )
        .await;
        assert_eq!(offer.status(), StatusCode::SEE_OTHER);

        let filter = format!("/app/api/lawyer/hearings?lawyer={substitute_id}");
        let proposed = get(&fx, &filter, Some(&fx.lawyer)).await;
        assert_eq!(proposed.status(), StatusCode::OK);
        let proposed: Value = serde_json::from_str(&response_text(proposed).await).unwrap();
        assert_eq!(proposed["rows"][0]["covering"], substitute_id);
        assert_eq!(proposed["rows"][0]["coverage_accepted"], false);

        let acceptance = [("action", "accept_coverage"), ("offer_id", &offer_id)];
        assert_eq!(
            calendar_item_form(&fx, &fx.lawyer, &work_path, &referer, &acceptance)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        let substitute_page = get(&fx, &hearing_path, Some(&fx.participating_admin)).await;
        assert_eq!(substitute_page.status(), StatusCode::OK);
        let substitute_html = response_text(substitute_page).await;
        assert!(substitute_html.contains("accept_coverage"));
        assert!(substitute_html.contains(objective));
        assert_eq!(
            calendar_item_form(
                &fx,
                &fx.participating_admin,
                &work_path,
                &referer,
                &acceptance
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );

        let accepted = get(&fx, &filter, Some(&fx.lawyer)).await;
        assert_eq!(accepted.status(), StatusCode::OK);
        let accepted: Value = serde_json::from_str(&response_text(accepted).await).unwrap();
        assert_eq!(accepted["rows"][0]["coverage_accepted"], true);
        assert_eq!(accepted["rows"][0]["covering_name"], substitute.name);
        assert_eq!(accepted["rows"][0]["objectives_written"], true);
    })
    .await;
}

#[tokio::test]
async fn an_outcome_report_preserves_the_hearing_and_stages_the_next_date_for_review() {
    use super::calendar_item_form;

    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let lawyer = store::persons::find_by_email_ci(&fx.application_store, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        let now = chrono::Utc::now();
        let hearing = create_read_test_hearing(
            &fx,
            "Completed synthetic hearing",
            lawyer.id,
            Some(1),
            now - chrono::Days::new(1),
        )
        .await;

        let hearing_path = format!("/app/hearings/{}", hearing.id);
        let work_path = format!("{hearing_path}/work");
        let referer = format!("https://www.neonlaw.com{hearing_path}");
        let next = (now + chrono::Days::new(7)).to_rfc3339();
        let order = "Set a further hearing";
        let report = calendar_item_form(
            &fx,
            &fx.lawyer,
            &work_path,
            &referer,
            &[
                ("action", "report"),
                ("appeared", "true"),
                ("mode", "in_person"),
                ("appearances", "Assigned counsel appeared"),
                ("order", order),
                ("next_at", &next),
            ],
        )
        .await;
        assert_eq!(report.status(), StatusCode::SEE_OTHER);

        let page = get(&fx, &hearing_path, Some(&fx.lawyer)).await;
        assert_eq!(page.status(), StatusCode::OK);
        let html = response_text(page).await;
        assert!(html.contains(order));
        assert!(html.contains("Next date stated in court"));
        assert!(!html.contains(&format!("action=\"{work_path}\"")));

        let next_board = get(&fx, "/app/api/lawyer/hearings", Some(&fx.lawyer)).await;
        assert_eq!(next_board.status(), StatusCode::OK);
        let board: Value = serde_json::from_str(&response_text(next_board).await).unwrap();
        let rows = board["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["proposal_id"].is_string());
        assert!(rows[0]["deadline_id"].is_null());
        assert_eq!(rows[0]["unverified"], true);
    })
    .await;
}

#[tokio::test]
async fn the_hearing_board_distinguishes_calendar_only_events_from_mirrored_deadlines() {
    use cloud::calendar::{CalendarEvent, CalendarService, EventTiming};
    use std::sync::Arc;

    store::test_support::with_postgres(async {
        let integrations = portal::integrations::FakeIntegrations::new();
        let calendar = integrations.calendar.clone();
        let fx = super::build_fixture_with(|state| {
            state.integration_providers = Arc::new(integrations);
        })
        .await;
        let db = &fx.application_store;
        let project_calendar = calendar
            .create_calendar(&fx.project_code, "America/Los_Angeles")
            .await
            .unwrap();
        store::projects::set_calendar_id(db, fx.project_id, &project_calendar.id)
            .await
            .unwrap();
        let lawyer = store::persons::find_by_email_ci(db, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        let start = chrono::Utc::now() + chrono::Days::new(7);
        let deadline =
            create_read_test_hearing(&fx, "Reviewed hearing", lawyer.id, None, start).await;
        let event = CalendarEvent {
            summary: "Calendar-only hearing".into(),
            description: None,
            location: None,
            color_id: None,
            start: start.fixed_offset(),
            timing: EventTiming::Hearing(45),
            sequence: 0,
            cancelled: false,
            reminder_minutes: Vec::new(),
            private_properties: std::collections::BTreeMap::new(),
        };
        let mut mirror = event.clone();
        mirror.summary = "Mirrored hearing".into();
        mirror.private_properties.insert(
            store::deadline_calendar::DEADLINE_ID_KEY.into(),
            deadline.id.to_string(),
        );
        let prep = CalendarEvent {
            summary: "Hearing preparation".into(),
            ..event.clone()
        };
        for (id, event) in [("calendar-only", event), ("mirror", mirror), ("prep", prep)] {
            calendar.put_event(&project_calendar.id, id, event);
        }

        let response = get(&fx, "/app/api/lawyer/hearings", Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let board: Value = serde_json::from_str(&response_text(response).await).unwrap();
        assert_eq!(board["unreadable_calendars"], serde_json::json!([]));
        let rows = board["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let unrecorded = rows
            .iter()
            .find(|row| row["deadline_id"].is_null())
            .unwrap();
        assert_eq!(unrecorded["title"], "Calendar-only hearing");
        assert_eq!(unrecorded["duration_minutes"], 45);
        assert!(unrecorded["flags"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("unrecorded")));
        let reviewed = rows
            .iter()
            .find(|row| row["deadline_id"] == deadline.id.to_string())
            .unwrap();
        assert_eq!(reviewed["title"], "Reviewed hearing");
    })
    .await;
}
