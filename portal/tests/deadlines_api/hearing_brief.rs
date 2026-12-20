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

pub(super) async fn covered_hearing_outcome_stages_next_date(
    fixture: &Fixture,
    pg: &store::postgres::PostgresDb,
    hearing_id: Uuid,
    substitute: Uuid,
) {
    let next = "2030-07-16T17:30:00-04:00".parse().unwrap();
    let filed = "2030-07-16T15:30:00Z".parse().unwrap();
    let report = store::hearing_work::report(
        pg,
        fixture.project_id,
        hearing_id,
        substitute,
        model::hearing_work::ReportInput {
            mode: model::project_deadlines::HearingMode::InPerson,
            appearances: "The covering lawyer appeared".into(),
            results: Vec::new(),
            order: "The court continued the hearing".into(),
            next_at: Some(next),
        },
        chrono_tz::America::New_York,
        filed,
        false,
    )
    .await
    .unwrap()
    .report
    .unwrap();
    let id = report.next_proposal_id.unwrap();
    let proposal = store::deadline_proposals::get(pg, fixture.project_id, id)
        .await
        .unwrap()
        .unwrap();
    assert!(proposal.deadline_id.is_none());
    assert_eq!(proposal.status, model::deadline_proposals::Status::Pending);
    let uri = format!(
        "{}?from=2030-07-16&through=2030-07-16",
        model::hearing_coverage::API_PATH
    );
    let (status, board) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
    assert_eq!(status, 200, "{board}");
    let rows = board["rows"].as_array().unwrap();
    let pending = rows
        .iter()
        .find(|row| row["proposal_id"] == json!(id))
        .unwrap();
    assert!(pending["deadline_id"].is_null());
    assert_eq!(pending["flags"], json!(["unverified"]));
}

pub(super) async fn coverage_substitute(fixture: &Fixture) -> portal::SessionData {
    let db = store::application_store::ApplicationStore::uninitialized();
    let substitute = store::persons::create(
        &db,
        &NewPerson::with_role(
            "Synthetic Substitute",
            "coverage-substitute@example.test",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    store::participation::add_participant(
        &db,
        &store::participation::AddParticipantCommand {
            project_id: fixture.project_id,
            person_id: substitute.id,
            dri: store::participation::DriRequest::Unchanged,
            actor: store::participation::DriActor::System,
        },
    )
    .await
    .unwrap();
    let mut substitute_session = fixture.participant.clone();
    substitute_session.person_id = Some(substitute.id);
    substitute_session
}

pub(super) async fn seed_hearing_board_conflicts(
    fixture: &Fixture,
    pg: &store::postgres::PostgresDb,
    calendar: &cloud::FakeCalendar,
    order: &Value,
    hearing: &str,
) {
    use cloud::CalendarService as _;
    let db = store::application_store::ApplicationStore::uninitialized();
    let project = store::projects::find_by_id(&db, fixture.project_id)
        .await
        .unwrap()
        .unwrap();
    let target = calendar
        .create_calendar(&project.code, "UTC")
        .await
        .unwrap();
    store::projects::set_calendar_id(&db, project.id, &target.id)
        .await
        .unwrap();
    let start = "2030-07-16T15:00:00-04:00".parse().unwrap();
    calendar
        .insert_event(
            &target.id,
            &cloud::calendar::CalendarEvent {
                summary: "Calendar-only hearing".into(),
                description: None,
                location: None,
                color_id: None,
                start,
                timing: cloud::calendar::EventTiming::BusyUntil(
                    start + chrono::TimeDelta::minutes(30),
                ),
                sequence: 0,
                cancelled: false,
                reminder_minutes: Vec::new(),
                private_properties: std::collections::BTreeMap::new(),
            },
        )
        .await
        .unwrap();
    let draft = json!({
        "request_id":Uuid::new_v4(),
        "draft":{"kind":"signed_order","title":"Synthetic Pacific hearing",
            "calendar_role":"hearing","category":"hearing","due_at":"2030-07-19T08:45:00-07:00",
            "timezone":"America/Los_Angeles","evidence":[order]}
    });
    let staged = approve_setting(
        fixture,
        pg,
        &format!("/app/api/projects/{}/court-date-proposals", project.id),
        &draft,
    )
    .await;
    let proposal = serde_json::from_value(staged["id"].clone()).unwrap();
    let pacific_id = store::deadline_proposals::get(pg, project.id, proposal)
        .await
        .unwrap()
        .unwrap()
        .deadline_id
        .unwrap();
    // A Court can reset a date independently of Navigator's scheduling guard.
    // Seed that already-recorded conflict without weakening the normal write path.
    let revised: chrono::DateTime<chrono::Utc> = "2030-07-16T14:30:00Z".parse().unwrap();
    sqlx::query("UPDATE project_deadlines SET due_at=$2 WHERE id=$1")
        .bind(pacific_id)
        .bind(revised)
        .execute(pg.pool())
        .await
        .unwrap();
    let row = hearing_board_row(fixture, &fixture.participant, hearing)
        .await
        .unwrap();
    assert_eq!(row["flags"], json!(["overlap", "uncovered"]));
    let uri = format!(
        "{}?from=2030-07-16&through=2030-07-16",
        model::hearing_coverage::API_PATH
    );
    let (status, board) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
    assert_eq!(status, 200, "{board}");
    let rows = board["rows"].as_array().unwrap();
    let pacific = rows
        .iter()
        .find(|row| row["title"] == "Synthetic Pacific hearing")
        .unwrap();
    assert_eq!(pacific["zone"], "America/Los_Angeles");
    assert_eq!(pacific["flags"], json!(["overlap", "uncovered"]));
    let calendar = rows
        .iter()
        .find(|row| row["title"] == "Calendar-only hearing")
        .unwrap();
    assert_eq!(calendar["flags"], json!(["unrecorded"]));
}

async fn submit_work_form(
    fixture: &Fixture,
    session: &portal::SessionData,
    hearing: &str,
    body: &str,
) -> (u16, String) {
    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::post(format!("/app/hearings/{hearing}/work"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .extension(session.clone())
                .body(Body::from(format!("_csrf=synthetic&{body}")))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned())
        .unwrap_or_default();
    (status, location)
}

#[tokio::test]
async fn the_hearing_page_forms_save_objectives_coverage_and_brief() {
    with_postgres(async {
        let fixture = fixture_for_calendar(None, true, None).await;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let project = format!("/app/api/projects/{}", fixture.project_id);
        let order = file_synthetic_order(&fixture, &project).await;
        let draft = json!({
            "request_id":Uuid::new_v4(),
            "draft":{"kind":"signed_order","title":"Synthetic form hearing",
              "calendar_role":"hearing","category":"hearing","due_at":HEARING_START,
              "timezone":"America/Los_Angeles","evidence":[order]}
        });
        approve_setting(&fixture, &pg, &format!("{project}/court-date-proposals"), &draft).await;
        let (_, rows) = send(&fixture.app, "GET", &format!("{project}/deadlines"), &fixture.participant, Vec::new()).await;
        let hearing = rows[0]["id"].as_str().unwrap().to_owned();
        let sequence = rows[0]["calendar_sequence"].as_i64().map_or(String::new(), |n| format!("&brief_sequence={n}"));
        let hearing_id: Uuid = hearing.parse().unwrap();
        let expected = model::hearing_coverage::hearing_href(hearing_id);
        let lawyer = &fixture.participant;

        let (status, _) = submit_work_form(&fixture, lawyer, &Uuid::new_v4().to_string(), "action=objectives").await;
        assert_eq!(status, 404, "an unknown hearing is not found");
        for refused in [
            "action=report",
            "action=offer_coverage",
            &format!("action=offer_coverage&offer_id={}", Uuid::new_v4()),
            "action=accept_coverage",
            "action=brief",
            &format!("action=brief&source_document_id={}&client_confirmed=sometimes", order["id"].as_str().unwrap()),
            &format!("action=brief&source_document_id={}&paper_ids=not-an-id", order["id"].as_str().unwrap()),
            &format!("action=brief&source_document_id={}", order["id"].as_str().unwrap()),
            "action=report&appeared=true&next_at=tomorrow",
        ] {
            let (status, _) = submit_work_form(&fixture, lawyer, &hearing, refused).await;
            assert_eq!(status, 400, "{refused}");
        }

        let (status, location) = submit_work_form(
            &fixture, lawyer, &hearing,
            "action=objectives&objective1=Synthetic+first+aim&objective2=+&objective3=Synthetic+third+aim",
        ).await;
        assert_eq!((status, location.as_str()), (303, expected.as_str()));

        let (status, location) = submit_work_form(
            &fixture, lawyer, &hearing,
            &format!(
                "action=brief&source_document_id={}&brief_starts_at={HEARING_START}&department=Department+B&client_confirmed=true&paper_ids={sequence}",
                order["id"].as_str().unwrap()
            ),
        ).await;
        assert_eq!((status, location.as_str()), (303, expected.as_str()));

        let substitute = coverage_substitute(&fixture).await;
        let offer = Uuid::new_v4();
        let (status, _) = submit_work_form(
            &fixture, lawyer, &hearing,
            &format!("action=offer_coverage&offer_id={offer}&substitute={}", substitute.person_id.unwrap()),
        ).await;
        assert_eq!(status, 303);
        let (status, _) = submit_work_form(&fixture, &substitute, &hearing, &format!("action=accept_coverage&offer_id={offer}")).await;
        assert_eq!(status, 303);

        let work = store::hearing_work::read(&pg, &[hearing_id]).await.unwrap().remove(&hearing_id).unwrap();
        assert_eq!(work.objectives, ["Synthetic first aim", "Synthetic third aim"]);
        assert_eq!(work.brief.unwrap().details.department.as_deref(), Some("Department B"));
        assert!(work.coverage[0].accepted_at.is_some());

        let (status, _) = submit_work_form(
            &fixture, &substitute, &hearing,
            "action=report&appeared=true&mode=remote&appearances=Synthetic+appearance&order=Synthetic+order&result1=met&result2=not_met&next_at=",
        ).await;
        assert_eq!(status, 400, "the outcome waits for the hearing to start");
    }).await;
}
