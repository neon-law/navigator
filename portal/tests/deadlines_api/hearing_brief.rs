use super::*;

const HEARING_START: &str = "2030-07-16T10:00:00-04:00";

#[tokio::test]
async fn the_responsible_lawyer_records_a_brief_against_the_current_setting() {
    with_postgres(async {
        let fixture = fixture_for_calendar(None, true, None).await;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let project = format!("/app/api/projects/{}", fixture.project_id);
        let order = file_synthetic_order(&fixture, &project).await;
        let draft = json!({
            "request_id":Uuid::new_v4(),
            "draft":{"kind":"signed_order","title":"Synthetic brief hearing",
              "calendar_role":"hearing","category":"hearing","due_at":HEARING_START,
              "timezone":"America/Los_Angeles","evidence":[order]}
        });
        approve_setting(&fixture, &pg, &format!("{project}/court-date-proposals"), &draft).await;
        let (_, rows) = send(&fixture.app, "GET", &format!("{project}/deadlines"), &fixture.participant, Vec::new()).await;
        let deadline = &rows[0];
        let route = format!("{project}/hearings/{}/work", deadline["id"].as_str().unwrap());
        let foreign = file_synthetic_order(&fixture, &format!("/app/api/projects/{}", fixture.other_project_id)).await;
        let mut brief = json!({
            "action":"brief",
            "revision":{"starts_at":HEARING_START,"calendar_sequence":deadline["calendar_sequence"]},
            "brief":{"source_document_id":foreign["id"],"department":" Department A ","client_confirmed":true}
        });
        let post = |body: &Value| send(&fixture.app, "POST", &route, &fixture.participant, serde_json::to_vec(body).unwrap());
        let (status, _) = post(&brief).await;
        assert_eq!(status, 400);

        brief["brief"]["source_document_id"] = order["id"].clone();
        brief["brief"]["paper_ids"] = json!([order["id"]]);
        let (status, _) = post(&brief).await;
        assert_eq!(status, 400, "a source alone is not a File-Ready paper");
        let db = store::application_store::ApplicationStore::uninitialized();
        let id = serde_json::from_value(order["id"].clone()).unwrap();
        assert_eq!(store::assets::set_folder(&db, fixture.project_id, id, Some("Pretrial/File-Ready")).await.unwrap(), Some(true));

        let (status, saved) = post(&brief).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["brief"]["details"]["department"], "Department A");
        assert_eq!(saved["brief"]["details"]["paper_ids"], json!([id]));
        let (status, replay) = post(&brief).await;
        assert_eq!(status, 200, "{replay}");
        assert_eq!(saved, replay);
        let hearing_id = deadline["id"].as_str().unwrap();
        let board = hearing_board_row(&fixture, &fixture.participant, hearing_id).await.unwrap();
        assert_eq!(board["zone"], "America/Los_Angeles");
        assert_eq!(board["starts_at"], "2030-07-16T07:00:00-07:00");
        assert_eq!(board["papers_ready"], true);
        assert_eq!(board["client_confirmed"], true);

        assert_eq!(store::assets::set_folder(&db, fixture.project_id, id, Some("Pretrial/Drafts")).await.unwrap(), Some(true));
        let board = hearing_board_row(&fixture, &fixture.participant, hearing_id).await.unwrap();
        assert_eq!(board["papers_ready"], false);

        brief["revision"]["starts_at"] = json!("2030-07-17T10:00:00-04:00");
        let (status, _) = post(&brief).await;
        assert_eq!(status, 400);
    }).await;
}
