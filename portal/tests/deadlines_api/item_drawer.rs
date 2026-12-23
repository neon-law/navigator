//! The calendar drawer's edit and delete forms refuse what they cannot read and keep a lawyer on the page they came from.

use super::*;

async fn drawer_form(
    fixture: &Fixture,
    session: &portal::SessionData,
    path: &str,
    referer: Option<&str>,
    body: &str,
) -> (u16, String) {
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .extension(session.clone());
    if let Some(referer) = referer {
        request = request.header(header::REFERER, referer);
    }
    let response = fixture
        .app
        .clone()
        .oneshot(
            request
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
async fn the_drawer_refuses_unreadable_edits_and_returns_to_its_page() {
    with_postgres(async {
        let fixture = fixture().await;
        let deadlines = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let create = |title: &str| {
            json!({
                "title": title,
                "due_on": {"date": "2031-03-03", "timezone": "America/New_York"},
                "authority_kind": "contract", "calendar_role": "firm", "category": "internal",
                "authority": "Synthetic agreement § 2",
            })
        };
        let (status, created) = send(&fixture.app, "POST", &deadlines, &fixture.participant,
            serde_json::to_vec(&create("Synthetic drawer review")).unwrap()).await;
        assert_eq!(status, 201, "{created}");
        let item = format!("/app/items/deadline/{}", created["id"].as_str().unwrap());
        let edit = format!("{item}/edit");
        let lawyer = &fixture.participant;
        let page = Some("https://navigator.example/app/calendar?date=2031-03-03&item=deadline:x");

        let (status, _) = drawer_form(&fixture, lawyer, &format!("/app/items/memo/{}/edit", Uuid::new_v4()), page, "title=Synthetic").await;
        assert_eq!(status, 404, "only deadlines and tasks have drawers");
        for refused in [
            "title=+&date=2031-03-04",
            "title=Synthetic&date=03/04/2031",
            "title=Synthetic&date=",
            "title=Synthetic&date=2031-03-04&time=noon",
            "title=Synthetic&date=2031-03-04&effort_hours=lots",
            "title=Synthetic&date=2031-03-04&reminders_shown=1&reminder=soon",
            "title=Synthetic&date=2031-03-04&reminders_shown=1&reminder_amount=many&reminder_unit=hours",
            "title=Synthetic&date=2031-03-04&reminders_shown=1&reminder_amount=2&reminder_unit=fortnights",
        ] {
            let (status, _) = drawer_form(&fixture, lawyer, &edit, page, refused).await;
            assert_eq!(status, 400, "{refused}");
        }

        let (status, location) = drawer_form(&fixture, lawyer, &edit, page,
            "title=Synthetic+drawer+review&description=+&date=2031-03-04&time=17:00&all_day=on&reminders_shown=1&reminders_reset=1").await;
        assert_eq!(status, 303);
        assert_eq!(location, "/app/calendar?date=2031-03-03&item=deadline:x");
        let (status, location) = drawer_form(&fixture, lawyer, &edit, Some("https://elsewhere.example/outside"),
            "title=Synthetic+drawer+review&date=2031-03-05&time=16:30").await;
        assert_eq!((status, location.as_str()), (303, "/app/home"), "a foreign return address is not followed");
        let (_, listed) = send(&fixture.app, "GET", &deadlines, lawyer, Vec::new()).await;
        assert_eq!(listed[0]["due_on"]["date"], "2031-03-05", "{listed}");

        let (status, location) = drawer_form(&fixture, lawyer, &format!("{item}/delete"), page, "").await;
        assert_eq!((status, location.as_str()), (303, "/app/calendar?date=2031-03-03"));
        let (status, location) = drawer_form(&fixture, lawyer, &format!("{item}/delete"), None, "").await;
        assert_eq!((status, location.as_str()), (303, "/app/home"), "deleting twice keeps the one cancellation");
        let (status, _) = drawer_form(&fixture, &fixture.outsider, &format!("{item}/delete"), page, "").await;
        assert_eq!(status, 404);

        let (status, consult) = send(&fixture.app, "POST", &deadlines, lawyer,
            serde_json::to_vec(&json!({
                "title": "Synthetic drawer consultation",
                "due_at": "2031-03-10T09:00:00-05:00",
                "authority_kind": "internal", "calendar_role": "firm", "category": "consult",
            })).unwrap()).await;
        assert_eq!(status, 201, "{consult}");
        let consult_edit = format!("/app/items/deadline/{}/edit", consult["id"].as_str().unwrap());
        let (status, _) = drawer_form(&fixture, lawyer, &consult_edit, page, "title=Synthetic+drawer+consultation&date=2031-03-11").await;
        assert_eq!(status, 400, "an appearance needs a time");
        let (status, _) = drawer_form(&fixture, lawyer, &consult_edit, page, "title=Synthetic+drawer+consultation&date=2031-03-11&time=10:15").await;
        assert_eq!(status, 303);
    }).await;
}

/// A matter on New York's calendar with a California court: the drawer reads the court's time with New York's beside
/// it, and saving the time the form shows never moves the date.
#[tokio::test]
async fn a_california_court_date_reads_in_both_zones_and_saves_where_it_was() {
    with_postgres(async {
        let fixture = fixture().await;
        let db = store::test_support::uninitialized_store();
        store::cases::open_case(
            &db,
            &store::cases::NewCase {
                project_id: fixture.project_id,
                caption: "Example v. Sample",
                forum: Some(
                    "SUPERIOR COURT OF THE STATE OF CALIFORNIA, COUNTY OF LOS ANGELES - UNLIMITED JURISDICTION",
                ),
                jurisdiction: None,
                docket_number: None,
                judge: None,
                posture: "Plaintiff",
            },
        )
        .await
        .unwrap();
        let lawyer = &fixture.participant;
        for (category, due_at) in [
            ("court", "2031-01-14T16:30:00Z"),
            ("hearing", "2031-01-15T16:30:00Z"),
        ] {
            let id = store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: fixture.project_id,
                    title: Some("Synthetic court date".into()),
                    description: None,
                    due_at: due_at.into(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "court_order".into(),
                    authority: "Synthetic setting".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: None,
                    calendar_role: "hearing".into(),
                    category: Some(category.into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap()
            .id;
            let item = format!("/app/items/deadline/{id}");
            let request = Request::get(&item)
                .extension(lawyer.clone())
                .body(Body::empty())
                .unwrap();
            let response = fixture.app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), 200, "the drawer opens");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains("8:30 AM"), "{category}: {html}");
            assert!(html.contains("PT (11:30 AM ET)"), "{category}: {html}");
            assert!(html.contains("Time (ET)"), "{category}: {html}");
            assert!(html.contains(r#"value="11:30""#), "{category}: {html}");

            let form = format!(
                "title=Synthetic+court+date&date={}&time=11:30&category={category}",
                &due_at[..10]
            );
            let (status, _) =
                drawer_form(&fixture, lawyer, &format!("{item}/edit"), None, &form).await;
            assert_eq!(status, 303);
            let saved = store::project_deadlines::find_by_id(&db, id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                chrono::DateTime::parse_from_rfc3339(&saved.due_at).unwrap(),
                chrono::DateTime::parse_from_rfc3339(due_at).unwrap(),
                "{category}"
            );
        }
    })
    .await;
}
