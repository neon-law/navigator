//! Rule 1, end to end: a principal's edits through the API and in Google Calendar take effect, reach the calendar,
//! and survive every later sync. Each test replays, with synthetic data, a way Navigator used to stand in the way.
use super::{body, fixture_for_calendar, send, Fixture};
use serde_json::{json, Value};
use store::test_support::with_postgres;
use uuid::Uuid;

const BASE: &str = "https://law.test/";
const DOCUMENT: &str = "Docket Filings/2026.10.01_order-setting-briefing.pdf";

/// A filed order in the matter folder, for a Deadline to name as its source.
async fn filed_order(project_id: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    sqlx::query(
        "INSERT INTO asset (id,storage_key,content_type,byte_size,sha256_hex,project_id,slug,kind)
         VALUES ($1,'blobs/synthetic','application/pdf',1,'synthetic',$2,$3,'docket')",
    )
    .bind(id)
    .bind(project_id)
    .bind(DOCUMENT)
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

async fn create(fixture: &Fixture, input: &Value) -> (u16, Value) {
    let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
    send(
        &fixture.app,
        "POST",
        &uri,
        &fixture.principal(),
        serde_json::to_vec(input).unwrap(),
    )
    .await
}

async fn patch(fixture: &Fixture, id: &str, input: &Value) -> (u16, Value) {
    let uri = format!("/app/api/projects/{}/deadlines/{id}", fixture.project_id);
    send(
        &fixture.app,
        "PATCH",
        &uri,
        &fixture.principal(),
        serde_json::to_vec(input).unwrap(),
    )
    .await
}

async fn read(fixture: &Fixture, id: &str) -> Value {
    let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
    let (_, rows) = send(&fixture.app, "GET", &uri, &fixture.principal(), Vec::new()).await;
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone()
}

/// One calendar pass, as the immediate sync after a write or the nightly pass runs it.
async fn sync(
    calendar: &cloud::FakeCalendar,
    project_id: Uuid,
) -> store::deadline_calendar::MirrorReport {
    let db = store::application_store::ApplicationStore::uninitialized();
    let report = store::deadline_calendar::reconcile(&db, calendar, project_id, Some(BASE), false)
        .await
        .unwrap();
    assert!(
        report.failures.is_empty(),
        "the sync refused an event: {report:?}"
    );
    report
}

async fn the_event(
    calendar: &cloud::FakeCalendar,
    project_id: Uuid,
) -> (String, cloud::calendar::StoredEvent) {
    let db = store::application_store::ApplicationStore::uninitialized();
    let project = store::projects::find_by_id(&db, project_id)
        .await
        .unwrap()
        .unwrap();
    let calendar_id = project.calendar_id.unwrap();
    let mut events = calendar.events(&calendar_id);
    assert_eq!(events.len(), 1, "{events:?}");
    (calendar_id, events.remove(0))
}

/// The day the event sits on in Google Calendar (a filing deadline is an all-day event).
fn day(event: &cloud::calendar::StoredEvent) -> String {
    match event.in_google().unwrap().start {
        cloud::calendar::EventStart::Time(at) => at.date_naive().to_string(),
        cloud::calendar::EventStart::Date(day) => day.to_string(),
    }
}

fn court_order(source: Uuid) -> Value {
    let mut input: Value = serde_json::from_slice(&body("Order setting briefing ¶ 3")).unwrap();
    input["authority_kind"] = json!("court_order");
    input["title"] = json!("Opening brief due");
    input["source_document_id"] = json!(source);
    input
}

/// A principal enters a court date and moves it, even to a date that looks wrong, with no review queue.
#[tokio::test]
async fn an_attorney_enters_and_moves_a_court_date_directly() {
    with_postgres(async {
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar.clone())).await;
        let source = filed_order(fixture.project_id).await;
        let (status, created) = create(&fixture, &court_order(source)).await;
        assert_eq!(
            status, 201,
            "an attorney's court date was refused: {created}"
        );
        let id = created["id"].as_str().unwrap();
        for due in ["2026-11-09T17:00:00-08:00", "2019-01-01T09:00:00-08:00"] {
            let (status, moved) = patch(&fixture, id, &json!({"due_at": due})).await;
            assert_eq!(
                status, 200,
                "an attorney's change to a court date was refused: {moved}"
            );
            assert_eq!(
                chrono::DateTime::parse_from_rfc3339(moved["due_at"].as_str().unwrap()).unwrap(),
                chrono::DateTime::parse_from_rfc3339(due).unwrap()
            );
        }
        sync(&calendar, fixture.project_id).await;
        let (_, event) = the_event(&calendar, fixture.project_id).await;
        assert_eq!(day(&event), "2019-01-01");
    })
    .await;
}

/// The event says what the deadline is in plain English: no paste-into-Claude prompt and no bare ids.
#[tokio::test]
async fn a_deadline_event_reads_as_plain_english() {
    with_postgres(async {
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar.clone())).await;
        let source = filed_order(fixture.project_id).await;
        let mut input: Value = serde_json::from_slice(&body("Synthetic agreement § 4")).unwrap();
        input["title"] = json!("Reply to counterparty");
        input["source_document_id"] = json!(source);
        let (status, created) = create(&fixture, &input).await;
        assert_eq!(status, 201, "{created}");
        sync(&calendar, fixture.project_id).await;
        let (_, event) = the_event(&calendar, fixture.project_id).await;
        let description = event.google_description().unwrap();
        assert!(!description.contains("Catch up"), "{description}");
        assert!(!description.contains("paste into Claude"), "{description}");
        assert!(
            !description.contains(created["id"].as_str().unwrap()),
            "{description}"
        );
        assert!(!description.contains(&source.to_string()), "{description}");
        assert!(
            description.contains(&format!("Source document: {DOCUMENT}")),
            "{description}"
        );
        assert!(
            description.contains("Due: Monday, November 2, 2026 at 8 p.m. Eastern Time"),
            "{description}"
        );
    })
    .await;
}

/// What an attorney changes in Google Calendar reaches the deadline, stays on the event through the nightly
/// pass, and is never overwritten by a later Navigator change to another field.
#[tokio::test]
async fn edits_made_in_google_calendar_stay() {
    with_postgres(async {
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar.clone())).await;
        let (status, created) = create(
            &fixture,
            &serde_json::from_slice(&body("Synthetic agreement § 2")).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        sync(&calendar, fixture.project_id).await;
        let (calendar_id, event) = the_event(&calendar, fixture.project_id).await;
        let code = event
            .in_google()
            .unwrap()
            .summary
            .split(':')
            .next()
            .unwrap()
            .to_string();

        // The attorney moves the event, retitles it, rewrites its description, and sets a location in Google.
        let moved = chrono::DateTime::parse_from_rfc3339("2026-11-05T15:00:00-08:00").unwrap();
        calendar.edit_event(
            &calendar_id,
            &event.id,
            cloud::calendar::EventStart::Time(moved),
            Some(&format!("{code}: Send the counteroffer")),
        );
        let written =
            "Counteroffer goes out by Thursday.\nConfirm the number with the client first.";
        calendar.set_event_description(&calendar_id, &event.id, written);
        calendar.set_event_look(&calendar_id, &event.id, Some("Conference room B"), None);
        sync(&calendar, fixture.project_id).await;

        let row = read(&fixture, id).await;
        assert_eq!(row["title"], "Send the counteroffer");
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(row["due_at"].as_str().unwrap()).unwrap(),
            moved
        );

        // The nightly pass changes nothing the attorney wrote.
        let nightly = sync(&calendar, fixture.project_id).await;
        assert!(nightly.upserted.is_empty(), "{nightly:?}");
        let (_, event) = the_event(&calendar, fixture.project_id).await;
        assert_eq!(event.google_description(), Some(written));
        assert_eq!(event.google_location(), Some("Conference room B"));

        // A later Navigator change to the date moves the event and leaves the attorney's text and location.
        let (status, _) = patch(
            &fixture,
            id,
            &json!({"due_at": "2026-11-06T12:00:00-08:00"}),
        )
        .await;
        assert_eq!(status, 200);
        sync(&calendar, fixture.project_id).await;
        let (_, event) = the_event(&calendar, fixture.project_id).await;
        assert_eq!(day(&event), "2026-11-06");
        assert_eq!(event.google_description(), Some(written));
        assert_eq!(event.google_location(), Some("Conference room B"));
    })
    .await;
}
