//! Project selection for invitation reconciliation through the mounted API.

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use portal::session::{SessionData, SessionSource, SessionStore};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    firms::{FirmMembership, NewPersonFirmRole},
    persons::{NewPerson, Role},
    test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres},
};
use tower::ServiceExt;

async fn compare(app: &Router, actor: &SessionData, body: Value) -> (StatusCode, Value) {
    let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(actor);
    let response = app
        .clone()
        .oneshot(
            Request::post("/app/api/calendars/invitation-check")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn an_invitation_matches_only_a_project_the_signed_in_lawyer_can_read() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = seed_firm_with_new_brand(&db, "invitation-matching").await;
        let (other_firm, _) = seed_firm_with_new_brand(&db, "invitation-other-firm").await;
        let matter = seed_project_on_firm(&db, Some(firm), "First invitation Project").await;
        let ambiguous = seed_project_on_firm(&db, Some(firm), "Second invitation Project").await;
        let hidden = seed_project_on_firm(&db, Some(other_firm), "Outside invitation Project").await;
        let lawyer = store::persons::create(&db, &NewPerson::with_role("Synthetic Lawyer", "lawyer@example.test", Role::Lawyer)).await.unwrap();
        let client = store::persons::create(&db, &NewPerson::with_role("Synthetic Client", "client@example.test", Role::Client)).await.unwrap();
        store::persons::add_alias(&db, client.id, "alias@example.test").await.unwrap();
        store::firms::add_membership(&db, &NewPersonFirmRole {
            person_id: lawyer.id, firm_id: firm, membership: FirmMembership::Lawyer, is_dri: false,
        }).await.unwrap();
        for project in [&matter, &ambiguous, &hidden] {
            store::projects::add_participation(&db, project.id, lawyer.id, "lawyer").await.unwrap();
        }
        for project in [&matter, &hidden] {
            store::projects::add_participation(&db, project.id, client.id, "client").await.unwrap();
        }
        let app = portal::router(portal::test_support::app_state(db.clone()).await);
        let mut actor = SessionData::fresh("synthetic-invitation", Role::Lawyer);
        actor.person_id = Some(lawyer.id);
        actor.email = Some("lawyer@example.test".into());
        actor.email_verified = true;
        actor.source = SessionSource::Cli;
        let request = json!({
            "uid":"fixture@example.test", "start":"2030-06-01T09:00:00Z", "end":"2030-06-01T17:00:00Z",
            "participants":["lawyer@example.test", "ALIAS@EXAMPLE.TEST"]
        });
        let (status, response) = compare(&app, &actor, request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["project_code"], matter.code);
        assert_eq!(response["comparison"]["coverage"], "agenda_unverified");

        let mut contradiction = request.clone();
        contradiction["project_hint"] = json!(ambiguous.code);
        let (_, response) = compare(&app, &actor, contradiction).await;
        assert_eq!(response["comparison"], json!({"coverage":"project_unmatched"}));

        store::projects::add_participation(&db, ambiguous.id, client.id, "client").await.unwrap();
        let (status, response) = compare(&app, &actor, request.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response["project_code"].is_null());
        assert_eq!(response["comparison"], json!({"coverage":"project_ambiguous"}));

        let mut hinted = request.clone();
        hinted["project_hint"] = json!(matter.code);
        let (_, response) = compare(&app, &actor, hinted).await;
        assert_eq!(response["project_code"], matter.code);

        let mut outside_hint = request.clone();
        outside_hint["project_hint"] = json!(hidden.code);
        let (_, response) = compare(&app, &actor, outside_hint).await;
        assert_eq!(response["comparison"], json!({"coverage":"project_ambiguous"}));

        let mut unknown = request.clone();
        unknown["participants"] = json!(["lawyer@example.test", "organizer@example.test"]);
        let (_, response) = compare(&app, &actor, unknown).await;
        assert_eq!(response["comparison"], json!({"coverage":"project_unmatched"}));

        let mut uninvited = request.clone();
        uninvited["participants"] = json!(["client@example.test"]);
        let (_, response) = compare(&app, &actor, uninvited).await;
        assert_eq!(response["comparison"], json!({"coverage":"participant_unverified"}));

        let mut explicit = request;
        explicit["project_code"] = json!(matter.code);
        let (_, response) = compare(&app, &actor, explicit).await;
        assert_eq!(response["project_code"], matter.code);

        let mut cancellation = json!({
            "project_code": matter.code, "uid": "fixture@example.test",
            "participants": ["lawyer@example.test", "client@example.test"],
        });
        let (status, _) = compare(&app, &actor, cancellation.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        cancellation["cancelled_without_start"] = json!(true);
        let postgres = store::attorney_calendars::postgres().await.unwrap();
        store::attorney_calendars::register(
            &postgres, lawyer.id, "lawyer@example.test",
            store::attorney_calendars::CalendarKind::Primary,
        ).await.unwrap();
        let (status, response) = compare(&app, &actor, cancellation.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response["project_code"], matter.code);
        assert_eq!(response["comparison"], json!({"coverage": "agenda_unverified"}));

        cancellation["participants"] = json!(["client@example.test"]);
        let (_, response) = compare(&app, &actor, cancellation).await;
        assert_eq!(response["comparison"], json!({"coverage": "participant_unverified"}));
    }).await;
}
