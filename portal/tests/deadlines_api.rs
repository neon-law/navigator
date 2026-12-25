//! Project deadline doors: a participant can create, list, update, and
//! complete; a non-participant is refused; a statute without a citation is
//! refused.

use axum::body::Body;
use axum::http::{header, Request};
use axum::Router;
use portal::api::ApiState;
use serde_json::{json, Value};
use store::persons::{NewPerson, Role};
use store::test_support::with_postgres;
use tower::ServiceExt;
use uuid::Uuid;

#[path = "deadlines_api/attorney_control.rs"]
mod attorney_control;
#[path = "deadlines_api/forgejo.rs"]
mod forgejo;
#[path = "deadlines_api/hearing_brief.rs"]
mod hearing_brief;
#[path = "deadlines_api/item_drawer.rs"]
mod item_drawer;
#[path = "deadlines_api/task_resolution.rs"]
mod task_resolution;

struct Fixture {
    app: Router,
    project_id: Uuid,
    other_project_id: Uuid,
    participant: portal::SessionData,
    outsider: portal::SessionData,
}

impl Fixture {
    /// The same participant signed in as a firm principal (Owner), whom Rule 1 gives unfettered control.
    fn principal(&self) -> portal::SessionData {
        portal::SessionData {
            person_id: self.participant.person_id,
            ..portal::SessionData::fresh("deadline-lawyer@example.com", Role::Owner)
        }
    }
}

async fn fixture() -> Fixture {
    fixture_with_integrations(None).await
}
async fn fixture_with_integrations(mock: Option<&wiremock::MockServer>) -> Fixture {
    fixture_for_calendar(mock, mock.is_some(), None).await
}

async fn fixture_for_calendar(
    mock: Option<&wiremock::MockServer>,
    with_firm: bool,
    calendar: Option<cloud::FakeCalendar>,
) -> Fixture {
    if let Ok(filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_test_writer()
            .try_init();
    }
    let application_store = store::application_store::ApplicationStore::uninitialized();
    let firm = if with_firm {
        store::test_support::seed_compiled_brands_postgres(&application_store).await;
        store::brands::find_by_key(&application_store, "neon")
            .await
            .unwrap()
            .unwrap()
            .firm_id
    } else {
        None
    };
    let project_id =
        store::test_support::seed_project_on_firm(&application_store, firm, "Deadline matter")
            .await
            .id;
    let participant = store::persons::create(
        &application_store,
        &NewPerson::with_role(
            "Synthetic Lawyer",
            "deadline-lawyer@example.com",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    let other_project_id = store::test_support::seed_project_on_firm(
        &application_store,
        None,
        "Other synthetic deadline matter",
    )
    .await
    .id;
    for id in [project_id, other_project_id] {
        store::participation::add_participant(
            &application_store,
            &store::participation::AddParticipantCommand {
                project_id: id,
                person_id: participant.id,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
    }
    let outsider = store::persons::create(
        &application_store,
        &NewPerson::with_role(
            "Other Lawyer",
            "deadline-outsider@example.com",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    let state = portal::test_support::app_state(application_store).await;
    let providers = if mock.is_some() || calendar.is_some() {
        fake_providers(&state.application_store, firm, mock, calendar).await
    } else {
        state.integration_providers.clone()
    };
    let app = portal::api::routes().with_state(ApiState {
        jev: None,
        application_store: state.application_store.clone(),
        email: state.email.clone(),
        bootstrap_owner_email: state.bootstrap_owner_email.clone(),
        bootstrap_company: "Synthetic Firm".into(),
        questionnaire_runtime: state.questionnaire_runtime.clone(),
        storage: state.storage.clone(),
        workflow_runtime: state.workflow_runtime.clone(),
        assets_storage: state.assets_storage.clone(),
        forms_registry: state.forms_registry.clone(),
        signature_provider: state.signature_provider.clone(),
        contract_reviewer: state.contract_reviewer.clone(),
        integration_providers: providers,
        billing_provider: state.billing_provider.clone(),
        canonical_base_url: None,
    });
    Fixture {
        app,
        project_id,
        other_project_id,
        participant: portal::SessionData {
            person_id: Some(participant.id),
            ..portal::SessionData::fresh("deadline-lawyer@example.com", Role::Lawyer)
        },
        outsider: portal::SessionData {
            person_id: Some(outsider.id),
            ..portal::SessionData::fresh("deadline-outsider@example.com", Role::Lawyer)
        },
    }
}

async fn fake_providers(
    application_store: &store::application_store::ApplicationStore,
    firm: Option<Uuid>,
    mock: Option<&wiremock::MockServer>,
    calendar: Option<cloud::FakeCalendar>,
) -> std::sync::Arc<portal::integrations::FakeIntegrations> {
    let mut fake = portal::integrations::FakeIntegrations::new();
    if let Some(mock) = mock {
        let firm = store::firms::find_by_id(application_store, firm.unwrap())
            .await
            .unwrap()
            .unwrap();
        fake.forgejo =
            Some(cloud::ForgejoForge::new(&mock.uri(), &firm.slug, "fixture-secret").unwrap());
    }
    fake.calendar = calendar.unwrap_or_default();
    std::sync::Arc::new(fake)
}

fn body(authority: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "due_at": "2026-11-02T17:00:00-08:00",
        "authority_kind": "contract",
        "authority": authority,
        "calendar_role": "firm",
        "category": "internal",
        "internal_lead_days": 14,
        "client_lead_days": 7
    }))
    .unwrap()
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    session: &portal::SessionData,
    body: Vec<u8>,
) -> (u16, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .extension(session.clone())
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()))
    };
    (status, json)
}

#[tokio::test]
async fn a_work_block_needs_the_deadline_owner_and_a_registered_private_calendar() {
    with_postgres(async {
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar)).await;
        let deadlines = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic agreement § 1")).unwrap();
        input["owner_person_id"] = json!(fixture.participant.person_id);
        let (status, created) = send(
            &fixture.app,
            "POST",
            &deadlines,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        let request = || {
            serde_json::to_vec(&json!({
                "start": "2031-03-09T00:30:00-08:00",
                "timezone": "America/Los_Angeles",
                "minutes": 120,
                "dry_run": true,
            }))
            .unwrap()
        };
        let route = format!("{deadlines}/{id}/work-block");
        let (status, _) = send(&fixture.app, "POST", &route, &fixture.outsider, request()).await;
        assert_eq!(status, 404);
        let (status, _) = send(
            &fixture.app,
            "POST",
            &format!(
                "/app/api/projects/{}/deadlines/{id}/work-block",
                fixture.other_project_id
            ),
            &fixture.participant,
            request(),
        )
        .await;
        assert_eq!(status, 404);
        let (status, response) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.participant,
            request(),
        )
        .await;
        assert_eq!(status, 400, "{response}");
        assert!(response
            .to_string()
            .contains("register a private booking calendar"));
        let (status, listed) = send(
            &fixture.app,
            "GET",
            &deadlines,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{listed}");
        assert_eq!(listed[0]["due_at"], created["due_at"]);
    })
    .await;
}

#[tokio::test]
async fn deferring_an_overdue_contract_is_confirmed_and_replay_keeps_one_history_change() {
    with_postgres(async {
        let fixture = fixture().await;
        let deadlines = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let create = json!({
            "title":"Synthetic review",
            "due_on":{"date":"2001-01-01","timezone":"America/New_York"},
            "authority_kind":"contract","calendar_role":"firm","category":"internal",
            "replay_key":"sample-overdue"
        });
        let bytes = |value: &Value| serde_json::to_vec(value).unwrap();
        let (status, original) = send(&fixture.app,"POST",&deadlines,&fixture.participant,bytes(&create)).await;
        assert_eq!(status,201,"{original}");
        let id = original["id"].as_str().unwrap();
        let triage = format!("{deadlines}/{id}/triage");
        let future = chrono::Utc::now().date_naive().checked_add_days(chrono::Days::new(14)).unwrap();
        let mut request = json!({"action":"defer","target_due_on":future,"expected_due_at":original["due_at"]});
        let (status, refused) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&request)).await;
        assert_eq!(status,400,"{refused}");
        assert_eq!(refused["message"],"confirm before moving a court or contract Deadline");
        request["confirmed"] = json!(true);
        let (status, saved) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&request)).await;
        assert_eq!(status,200,"{saved}");
        assert_eq!(saved["id"],original["id"]);
        assert_eq!(saved["replay_key"],"sample-overdue");
        assert_eq!(saved["due_on"]["date"],json!(future));
        let (status, reapplied) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&request)).await;
        assert_eq!(status,200,"{reapplied}");
        assert_eq!(reapplied["calendar_sequence"],saved["calendar_sequence"]);
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let changes: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM project_deadline_events WHERE deadline_id=$1 AND before_state IS NOT NULL",
        ).bind(id.parse::<Uuid>().unwrap()).fetch_one(pg.pool()).await.unwrap();
        assert_eq!(changes,1);
        request["target_due_on"] = json!(future.checked_add_days(chrono::Days::new(1)).unwrap());
        let (status, _) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&request)).await;
        assert_eq!(status,409);
    }).await;
}

#[tokio::test]
async fn timed_deferral_preview_preserves_the_local_start_and_does_not_write() {
    with_postgres(async {
        let fixture = fixture().await;
        let deadlines = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let create = json!({
            "title":"Synthetic consultation",
            "due_at":"2001-01-01T10:00:00-05:00",
            "authority_kind":"internal","calendar_role":"firm","category":"consult",
            "replay_key":"sample-timed-overdue"
        });
        let bytes = |value: &Value| serde_json::to_vec(value).unwrap();
        let (status, original) = send(&fixture.app,"POST",&deadlines,&fixture.participant,bytes(&create)).await;
        assert_eq!(status,201,"{original}");
        let id = original["id"].as_str().unwrap();
        let triage = format!("{deadlines}/{id}/triage");
        let body = json!({"action":"defer","relative_days":5,"expected_due_at":original["due_at"],"preview":true});
        let (status, plan) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&body)).await;
        assert_eq!(status,200,"{plan}");
        let target = chrono::DateTime::parse_from_rfc3339(plan["target_due_at"].as_str().unwrap()).unwrap();
        assert_eq!(target.format("%H:%M").to_string(),"10:00");
        let (_, latest) = send(&fixture.app,"GET",&deadlines,&fixture.participant,Vec::new()).await;
        assert_eq!(latest[0]["due_at"],original["due_at"]);
        let body = json!({"action":"defer","target_due_on":plan["target_due_on"],"expected_due_at":original["due_at"]});
        let (status, moved) = send(&fixture.app,"POST",&triage,&fixture.participant,bytes(&body)).await;
        assert_eq!(status,200,"{moved}");
        assert!(moved["due_on"].is_null());
        assert_eq!(chrono::DateTime::parse_from_rfc3339(moved["due_at"].as_str().unwrap()).unwrap(),target);
    }).await;
}

#[tokio::test]
async fn calendar_sync_names_the_owning_firm_only_for_an_authorized_project() {
    with_postgres(async {
        let fixture = fixture_for_calendar(None, true, None).await;
        let db = store::application_store::ApplicationStore::uninitialized();
        let pg = store::postgres::PostgresDb::from_env().await.unwrap();
        let project = store::projects::find_by_id(&db, fixture.project_id)
            .await.unwrap().unwrap();
        let firm = store::firms::find_by_id(&db, project.firm_id.unwrap())
            .await.unwrap().unwrap();
        for session in [&fixture.participant, &fixture.outsider] {
            sqlx::query("INSERT INTO person_firm_role(person_id, firm_id, membership) VALUES ($1, $2, 'lawyer') ON CONFLICT DO NOTHING")
                .bind(session.person_id.unwrap()).bind(firm.id).execute(pg.pool()).await.unwrap();
        }
        let request = json!({"project_code": project.code, "dry_run": true});
        let uri = "/app/api/integrations/calendar/deadline-mirror";
        let (status, result) = send(&fixture.app, "POST", uri, &fixture.participant, request.to_string().into_bytes()).await;
        assert_eq!(status, 422, "{result}");
        assert_eq!(result["error"], "calendar_owner_missing");
        assert!(result["message"].as_str().unwrap().contains(&firm.name));
        let (status, result) = send(&fixture.app, "POST", uri, &fixture.outsider, request.to_string().into_bytes()).await;
        assert_eq!(status, 404, "{result}");
        assert!(!result.to_string().contains(&firm.name));
    }).await;
}

#[tokio::test]
async fn overdue_triage_guards_authority_and_reuses_the_original_row_on_retry() {
    with_postgres(async {
        let fixture = fixture().await;
        let creation = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic agreement § 1")).unwrap();
        input["replay_key"] = json!("synthetic-triage");
        let (status, created) = send(
            &fixture.app,
            "POST",
            &creation,
            &fixture.participant,
            input.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        let route = format!("{creation}/{id}/triage");
        let confirmation = json!({"action": "complete", "confirmed": true});
        let (status, _) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.outsider,
            confirmation.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 404);
        let (status, _) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.participant,
            br#"{"action":"complete"}"#.to_vec(),
        )
        .await;
        assert_eq!(status, 400);
        let (status, saved) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.participant,
            confirmation.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["status"], "complete");
        assert_eq!(saved["due_at"], created["due_at"]);
        assert_eq!(saved["replay_key"], "synthetic-triage");
        let (status, replay) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.participant,
            confirmation.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 200, "{replay}");
        assert_eq!(replay["id"], id);
        assert_eq!(replay["updated_at"], saved["updated_at"]);
    })
    .await;
}

#[tokio::test]
async fn overdue_triage_refuses_to_cancel_a_future_deadline() {
    with_postgres(async {
        let fixture = fixture().await;
        let creation = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic agreement § 1")).unwrap();
        input["due_at"] = json!("2099-01-01T00:00:00Z");
        let (status, created) = send(
            &fixture.app,
            "POST",
            &creation,
            &fixture.participant,
            input.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        let (status, refused) = send(
            &fixture.app,
            "POST",
            &format!("{creation}/{id}/triage"),
            &fixture.participant,
            br#"{"action":"cancel","confirmed":true}"#.to_vec(),
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(refused["message"].as_str().unwrap().contains("not overdue"));
    })
    .await;
}

#[tokio::test]
async fn a_participant_creates_lists_updates_and_completes() {
    with_postgres(async {
        let fixture = fixture().await;
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let (status, created) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            body("Synthetic agreement § 1"),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["status"], "open");
        assert_eq!(created["calendar_role"], "firm");
        let id = created["id"].as_str().unwrap();

        let (status, listed) =
            send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
        assert_eq!(status, 200, "{listed}");
        assert_eq!(listed.as_array().unwrap().len(), 1);

        let (status, updated) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(&json!({"calendar_role": "opponent"})).unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{updated}");
        assert_eq!(updated["calendar_role"], "opponent");
        assert_eq!(updated["status"], "open");

        let complete_uri = format!("{uri}/{id}/complete");
        let submit = |session: &portal::SessionData| {
            Request::post(&complete_uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(
                    header::REFERER,
                    "https://navigator.example/app/deadlines?status=overdue",
                )
                .extension(session.clone())
                .body(Body::from("_csrf=synthetic"))
                .unwrap()
        };
        let refused = fixture
            .app
            .clone()
            .oneshot(submit(&fixture.outsider))
            .await
            .unwrap();
        assert_eq!(refused.status(), 404);
        let redirect = fixture
            .app
            .clone()
            .oneshot(submit(&fixture.participant))
            .await
            .unwrap();
        assert_eq!(redirect.status(), 303);
        assert_eq!(
            redirect.headers()[header::LOCATION],
            "/app/deadlines?status=overdue"
        );
        let (_, listed) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
        assert_eq!(listed[0]["status"], "complete");

        let (status, completed) = send(
            &fixture.app,
            "POST",
            &complete_uri,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{completed}");
        assert_eq!(completed["status"], "complete");
        assert_eq!(completed["id"], id);
    })
    .await;
}

/// A court date from anyone but a principal still goes to the review queue.
#[tokio::test]
async fn a_court_date_from_a_non_principal_requires_lawyer_review() {
    with_postgres(async {
        let fixture = fixture().await;
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic order")).unwrap();
        input["authority_kind"] = json!("court_order");
        let (status, refused) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(refused["message"]
            .as_str()
            .unwrap()
            .contains("review queue"));
        let (_, rows) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
        assert!(rows.as_array().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_lawyer_confirms_a_court_hearing_that_overlaps_a_busy_calendar_hold() {
    with_postgres(async {
        use cloud::CalendarService as _;
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar.clone())).await;
        let db = store::application_store::ApplicationStore::uninitialized();
        let project = store::projects::find_by_id(&db, fixture.project_id)
            .await
            .unwrap()
            .unwrap();
        let held = calendar
            .create_calendar(&project.code, "UTC")
            .await
            .unwrap();
        store::projects::set_calendar_id(&db, project.id, &held.id)
            .await
            .unwrap();
        let start = chrono::DateTime::parse_from_rfc3339("2030-07-16T10:00:00-04:00").unwrap();
        calendar
            .insert_event(
                &held.id,
                &cloud::calendar::CalendarEvent {
                    summary: "Hearing hold".into(),
                    description: None,
                    location: None,
                    color_id: None,
                    start,
                    timing: cloud::calendar::EventTiming::BusyUntil(
                        start + chrono::TimeDelta::hours(3),
                    ),
                    sequence: 0,
                    cancelled: false,
                    reminder_minutes: Vec::new(),
                    private_properties: std::collections::BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        let project_url = format!("/app/api/projects/{}", fixture.project_id);
        let queue = format!("{project_url}/court-date-proposals");
        let evidence = file_synthetic_order(&fixture, &project_url).await;
        let submission = json!({
            "request_id": Uuid::new_v4(),
            "draft": {"kind":"signed_order","title":"Due process hearing","category":"hearing",
                "calendar_role":"hearing","due_at":start.to_rfc3339(),"timezone":"America/New_York",
                "hearing":{"duration_minutes":180},"evidence":[evidence]}
        });
        let (status, proposal) = send(
            &fixture.app,
            "POST",
            &queue,
            &fixture.participant,
            serde_json::to_vec(&submission).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{proposal}");
        let (status, confirmed) = send(
            &fixture.app,
            "POST",
            &format!("{queue}/{}/confirm", proposal["id"].as_str().unwrap()),
            &fixture.participant,
            serde_json::to_vec(&json!({"revision":proposal["revision"]})).unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{confirmed}");
        assert_eq!(confirmed["status"], "approved");
    })
    .await;
}

#[tokio::test]
async fn a_non_participant_is_refused() {
    with_postgres(async {
        let fixture = fixture().await;
        let (status, body) = send(
            &fixture.app,
            "POST",
            &format!("/app/api/projects/{}/deadlines", fixture.project_id),
            &fixture.outsider,
            body("Synthetic agreement § 1"),
        )
        .await;
        assert_eq!(status, 404, "{body}");
    })
    .await;
}

#[tokio::test]
async fn civil_dates_survive_readback_and_cannot_be_combined_with_a_due_instant() {
    with_postgres(async {
        let fixture = fixture().await;
        let path = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: serde_json::Value = serde_json::from_slice(&body("Order")).unwrap();
        input["due_on"] = json!({"date":"2028-07-12","timezone":"America/Los_Angeles"});
        let (status, _) = send(
            &fixture.app,
            "POST",
            &path,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 400);
        input.as_object_mut().unwrap().remove("due_at");
        let (status, row) = send(
            &fixture.app,
            "POST",
            &path,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{row}");
        assert_eq!(row["due_on"], input["due_on"]);
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(row["due_at"].as_str().unwrap()).unwrap(),
            chrono::DateTime::parse_from_rfc3339("2028-07-13T00:00:00-07:00").unwrap()
        );
        let (status, inherited) = send(
            &fixture.app,
            "PATCH",
            &format!("{path}/{}", row["id"].as_str().unwrap()),
            &fixture.participant,
            serde_json::to_vec(&json!({"due_on":{"date":"2028-07-14"}})).unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{inherited}");
        assert_eq!(inherited["due_on"]["date"], "2028-07-14");
        assert_eq!(inherited["due_on"]["timezone"], "America/Los_Angeles");
        input["due_on"] = json!({"date":"2028-07-14"});
        let (status, new_row) = send(
            &fixture.app,
            "POST",
            &path,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{new_row}");
        assert_eq!(new_row["due_on"]["timezone"], "America/New_York");
    })
    .await;
}

#[tokio::test]
async fn a_statutory_deadline_without_evidence_is_refused() {
    with_postgres(async {
        let fixture = fixture().await;
        let mut input: Value = serde_json::from_slice(&body("")).unwrap();
        input["authority_kind"] = json!("statute");
        let (status, response) = send(
            &fixture.app,
            "POST",
            &format!("/app/api/projects/{}/deadlines", fixture.project_id),
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 400, "{response}");
        assert_eq!(response["error"], "invalid_request");
    })
    .await;
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn cancelled_replay_requires_explicit_reopen_on_the_same_project() {
    with_postgres(async {
        let fixture = fixture().await;
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic order")).unwrap();
        input["replay_key"] = json!("notice-1");
        let (status, created) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["calendar_sequence"], 0);
        let id = created["id"].as_str().unwrap();
        let (status, cancelled) = send(
            &fixture.app,
            "POST",
            &format!("{uri}/{id}/cancel"),
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{cancelled}");
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["calendar_sequence"], 1);
        input["due_at"] = json!("2026-12-15T12:00:00Z");
        let (status, refused) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(refused.to_string().contains("cancelled"));
        assert!(refused.to_string().contains("reopen"));
        let (_, listed) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
        assert_eq!(listed, json!([cancelled]));
        let reopen = format!("{uri}/{id}/reopen");
        let (status, _) = send(&fixture.app, "POST", &reopen, &fixture.outsider, Vec::new()).await;
        assert_eq!(status, 404);
        let foreign = format!(
            "/app/api/projects/{}/deadlines/{id}/reopen",
            fixture.other_project_id
        );
        let (status, _) = send(
            &fixture.app,
            "POST",
            &foreign,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 404);
        let (status, reopened) = send(
            &fixture.app,
            "POST",
            &reopen,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{reopened}");
        assert_eq!(reopened["calendar_sequence"], 2);
        let mut expected = created.clone();
        expected["calendar_sequence"] = json!(2);
        expected["updated_at"] = reopened["updated_at"].clone();
        assert_eq!(reopened, expected);
        let (status, repeated) = send(
            &fixture.app,
            "POST",
            &reopen,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{repeated}");
        assert_eq!(repeated, reopened);
        let (status, replayed) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{replayed}");
        assert_eq!(replayed["id"], id);
        assert_eq!(replayed["status"], "open");
        assert_eq!(replayed["due_at"], "2026-12-15T12:00:00+00:00");
        let (status, completed) = send(
            &fixture.app,
            "POST",
            &format!("{uri}/{id}/complete"),
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{completed}");
        let (status, mut reopened_after_completion) = send(
            &fixture.app,
            "POST",
            &reopen,
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{reopened_after_completion}");
        assert_eq!(reopened_after_completion["status"], "open");
        assert_eq!(reopened_after_completion["id"], completed["id"]);
        assert_eq!(
            reopened_after_completion
                .as_object_mut()
                .unwrap()
                .remove("work_schedule"),
            Some(json!({"availability": "unverified"}))
        );
        let (_, listed) = send(&fixture.app, "GET", &uri, &fixture.participant, Vec::new()).await;
        assert_eq!(listed, json!([reopened_after_completion]));
    })
    .await;
}

#[tokio::test]
async fn a_title_is_stored_changed_and_cleared() {
    with_postgres(async {
        let fixture = fixture().await;
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic agreement § 1")).unwrap();
        input["title"] = json!("Answer to the complaint");
        let (status, created) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["title"], "Answer to the complaint");
        let id = created["id"].as_str().unwrap();

        let (status, renamed) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(&json!({"title": "Reply brief"})).unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{renamed}");
        assert_eq!(renamed["title"], "Reply brief");

        let (status, cleared) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(&json!({"title": ""})).unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{cleared}");
        assert!(cleared["title"].is_null(), "{cleared}");
    })
    .await;
}

#[tokio::test]
async fn a_lawyer_moves_a_confirmed_court_date_through_the_api() {
    with_postgres(async {
        let fixture = fixture().await;
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let (status, created) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            body("Synthetic scheduling order"),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        let (status, confirmed) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(&json!({"authority_kind": "court_order", "category": "court"}))
                .unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{confirmed}");
        assert_eq!(confirmed["calendar_review_pending"], false, "{confirmed}");

        let (status, moved) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(
                &json!({"due_at": "2026-11-09T17:00:00-08:00", "title": "Opening brief"}),
            )
            .unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{moved}");
        assert_eq!(moved["title"], "Opening brief");
        assert_eq!(moved["calendar_review_pending"], false, "{moved}");
    })
    .await;
}

#[tokio::test]
async fn a_proposal_patch_preserves_existing_deadline_metadata() {
    use base64::Engine as _;
    with_postgres(async {
        let fixture = fixture().await;
        let (status, document) = send(
        &fixture.app,
        "POST",
        &format!("/app/api/projects/{}/documents", fixture.project_id),
        &fixture.participant,
        serde_json::to_vec(&json!({
            "filename":"synthetic-notice.txt", "kind":"unclassified", "content_type":"text/plain",
            "content_base64":base64::engine::general_purpose::STANDARD.encode(b"Synthetic notice")
        }))
        .unwrap(),
    )
    .await;
        assert_eq!(status, 201, "{document}");
        let uri = format!("/app/api/projects/{}/deadlines", fixture.project_id);
        let mut input: Value = serde_json::from_slice(&body("Synthetic Rule 1")).unwrap();
        input["replay_key"] = json!("synthetic-rule-1");
        input["owner_person_id"] = json!(fixture.participant.person_id.unwrap());
        input["source_document_id"] = document["current_version"]["asset_id"].clone();
        input["source"] = json!("synthetic-workflow");
        input["calendar_role"] = json!("opponent");
        let (status, created) = send(
            &fixture.app,
            "POST",
            &uri,
            &fixture.participant,
            serde_json::to_vec(&input).unwrap(),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let id = created["id"].as_str().unwrap();
        let (status, completed) = send(
            &fixture.app,
            "POST",
            &format!("{uri}/{id}/complete"),
            &fixture.participant,
            Vec::new(),
        )
        .await;
        assert_eq!(status, 200, "{completed}");
        let (status, updated) = send(
            &fixture.app,
            "PATCH",
            &format!("{uri}/{id}"),
            &fixture.participant,
            serde_json::to_vec(&json!({
                "title":"Synthetic response", "description":"Synthetic reviewed proposal audit",
                "due_at":"2028-03-01T17:00:00-08:00", "authority_kind":"contract",
                "authority":"Synthetic Rule 2"
            }))
            .unwrap(),
        )
        .await;
        assert_eq!(status, 200, "{updated}");
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(updated["due_at"].as_str().unwrap()).unwrap(),
            chrono::DateTime::parse_from_rfc3339("2028-03-01T17:00:00-08:00").unwrap()
        );
        assert_eq!(updated["authority"], "Synthetic Rule 2");
        for field in [
            "id",
            "owner_person_id",
            "source_document_id",
            "internal_lead_days",
            "client_lead_days",
            "calendar_role",
            "source",
            "replay_key",
            "status",
        ] {
            assert_eq!(
                updated[field], completed[field],
                "proposal PATCH must retain {field}"
            );
        }
    })
    .await;
}

async fn file_synthetic_order(fixture: &Fixture, project_url: &str) -> Value {
    use base64::Engine as _;
    use image::{DynamicImage, ImageFormat};

    let mut original = std::io::Cursor::new(Vec::new());
    DynamicImage::new_rgb8(120, 40)
        .write_to(&mut original, ImageFormat::Png)
        .unwrap();
    let bytes = original.into_inner();
    let upload = json!({
        "filename": "synthetic-entered-order.png",
        "kind": "order",
        "content_type": "image/png",
        "content_base64": base64::engine::general_purpose::STANDARD.encode(&bytes)
    });
    let (status, document) = send(
        &fixture.app,
        "POST",
        &format!("{project_url}/documents"),
        &fixture.participant,
        serde_json::to_vec(&upload).unwrap(),
    )
    .await;
    assert_eq!(status, 201, "{document}");
    json!({
        "role": "signed_order",
        "id": document["current_version"]["asset_id"],
        "sha256_hex": store::assets::sha256_hex(&bytes),
        "page": 1,
        "rects": [{"x":0.1,"y":0.2,"width":0.7,"height":0.2}]
    })
}

async fn file_hearing_record(fixture: &Fixture, kind: &str, role: &str) -> Value {
    use base64::Engine;
    let mut original = std::io::Cursor::new(Vec::new());
    let mut image = image::DynamicImage::new_rgb8(120, 40).into_rgb8();
    image.put_pixel(0, 0, image::Rgb([role.as_bytes()[0], 0, 0]));
    image
        .write_to(&mut original, image::ImageFormat::Png)
        .unwrap();
    let bytes = original.into_inner();
    let upload = json!({
        "filename": format!("synthetic-{role}.png"), "kind":kind, "content_type":"image/png",
        "content_base64":base64::engine::general_purpose::STANDARD.encode(&bytes)
    });
    let (status, saved) = send(
        &fixture.app,
        "POST",
        &format!("/app/api/projects/{}/documents", fixture.project_id),
        &fixture.participant,
        serde_json::to_vec(&upload).unwrap(),
    )
    .await;
    assert_eq!(status, 201, "{saved}");
    json!({
        "role":role,"id":saved["current_version"]["asset_id"],"sha256_hex":store::assets::sha256_hex(&bytes),
        "page":1,"rects":[{"x":0.1,"y":0.2,"width":0.7,"height":0.2}]
    })
}

async fn approve_setting(
    fixture: &Fixture,
    pg: &store::postgres::PostgresDb,
    queue: &str,
    input: &Value,
) -> Value {
    let (status, staged) = send(
        &fixture.app,
        "POST",
        queue,
        &fixture.participant,
        serde_json::to_vec(input).unwrap(),
    )
    .await;
    assert_eq!(status, 201, "{staged}");
    let id = staged["id"].as_str().unwrap();
    let confirm = format!("{queue}/{id}/confirm");
    if input["draft"]["kind"] == "court_setting" {
        let (status, _) = send(
            &fixture.app,
            "POST",
            &confirm,
            &fixture.participant,
            serde_json::to_vec(&json!({"revision":1})).unwrap(),
        )
        .await;
        assert_eq!(status, 400);
    }
    let (status, accepted) = send(
        &fixture.app,
        "POST",
        &confirm,
        &fixture.participant,
        serde_json::to_vec(&json!({"revision":1,"operative_setting":true})).unwrap(),
    )
    .await;
    assert_eq!(status, 200, "{accepted}");
    store::deadline_proposals::publish(
        pg,
        store::deadline_proposals::Job {
            project_id: fixture.project_id,
            id: id.parse().unwrap(),
            revision: 1,
            attempt: 0,
        },
    )
    .await
    .unwrap();
    staged
}

#[tokio::test]
async fn a_reviewed_notice_and_a_filed_clerk_email_set_hearings_and_an_order_supersedes_the_notice()
{
    use base64::Engine;
    with_postgres(async {
        let fixture = fixture().await;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let project_url = format!("/app/api/projects/{}",fixture.project_id);
        let queue = format!("{project_url}/court-date-proposals");
        let notice = file_hearing_record(&fixture,"filing","hearing_notice").await;
        let proof = file_hearing_record(&fixture,"filing","proof_of_service").await;
        let mut submission = json!({
            "request_id":Uuid::new_v4(),
            "draft":{"kind":"court_setting","title":"Synthetic first setting",
              "calendar_role":"hearing","category":"hearing","due_at":"2030-07-16T10:00:00-04:00",
              "evidence":[notice,proof]}
        });
        let mut filing = submission.clone();
        filing["draft"]["calendar_role"] = json!("firm");
        let (status, refused) = send(&fixture.app,"POST",&queue,&fixture.participant,serde_json::to_vec(&filing).unwrap()).await;
        assert_eq!(status,400,"{refused}");
        assert_eq!(refused["message"],"a court setting requires a timed hearing");
        let proposal = approve_setting(&fixture,&pg,&queue,&submission).await;
        let (_, deadlines) = send(&fixture.app,"GET",&format!("{project_url}/deadlines"),&fixture.participant,Vec::new()).await;
        let original = &deadlines[0];
        assert_eq!(original["authority_kind"],"court_setting");
        assert_eq!(original["authority"],"Set by notice");

        let order = file_synthetic_order(&fixture,&project_url).await;
        submission["draft"]["kind"] = json!("signed_order");
        submission["draft"]["evidence"] = json!([order]);
        let id = proposal["id"].as_str().unwrap();
        let (status, pending) = send(&fixture.app,"PATCH",&format!("{queue}/{id}"),&fixture.participant,
            serde_json::to_vec(&json!({"revision":1,"draft":submission["draft"]})).unwrap()).await;
        assert_eq!(status,200,"{pending}");
        assert_eq!(pending["revision"],2);
        let (_, pending_deadlines) = send(&fixture.app,"GET",&format!("{project_url}/deadlines"),&fixture.participant,Vec::new()).await;
        assert_eq!(pending_deadlines[0]["authority"],"Set by notice");
        let (status, reviewed) = send(&fixture.app,"POST",&format!("{queue}/{id}/confirm"),&fixture.participant,
            serde_json::to_vec(&json!({"revision":2})).unwrap()).await;
        assert_eq!(status,200,"{reviewed}");
        store::deadline_proposals::publish(&pg,store::deadline_proposals::Job {
            project_id:fixture.project_id,id:id.parse().unwrap(),revision:2,attempt:0,
        }).await.unwrap();
        let (_, deadlines) = send(&fixture.app,"GET",&format!("{project_url}/deadlines"),&fixture.participant,Vec::new()).await;
        let superseding = &deadlines[0];
        assert_eq!(superseding["id"],original["id"]);
        assert_eq!(superseding["authority_kind"],"court_order");
        assert!(superseding["calendar_sequence"].as_i64().unwrap() > original["calendar_sequence"].as_i64().unwrap());

        let passage = "The hearing is confirmed for July 18 at 10:00 a.m.";
        let raw = format!("From: Clerk <clerk@court.example.test>\r\nTo: lawyer@example.test\r\nDate: Mon, 15 Jul 2030 12:00:00 +0000\r\nMessage-ID: <setting@example.test>\r\nSubject: Hearing setting\r\n\r\n{passage}\r\n");
        let (status, mail) = send(&fixture.app, "POST", &format!("{project_url}/mail/eml"), &fixture.participant,
            serde_json::to_vec(&json!({"raw_base64":base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())})).unwrap(),
        ).await;
        assert_eq!(status,201,"{mail}");
        let id = Uuid::parse_str(mail["communication_id"].as_str().unwrap()).unwrap();
        let asset: Uuid = sqlx::query_scalar("SELECT asset_id FROM communication WHERE id=$1")
            .bind(id).fetch_one(pg.pool()).await.unwrap();
        let email = json!({
            "request_id":Uuid::new_v4(),
            "draft":{"kind":"court_setting","title":"Synthetic clerk setting",
              "calendar_role":"hearing","category":"hearing","due_at":"2030-07-18T10:00:00-04:00",
              "evidence":[{"role":"clerk_confirmation","id":asset,"sha256_hex":store::assets::sha256_hex(raw.as_bytes()),"page":1,"excerpt":passage}]}
        });
        let staged = approve_setting(&fixture,&pg,&queue,&email).await;
        let cite = format!("{queue}/{}/evidence/0?revision=1",staged["id"].as_str().unwrap());
        let (status, citation) = send(&fixture.app,"GET",&cite,&fixture.participant,Vec::new()).await;
        assert_eq!(status,200,"{citation}");
        assert_eq!(citation["excerpt"],passage);
        let (status, _) = send(&fixture.app,"GET",&cite,&fixture.outsider,Vec::new()).await;
        assert_eq!(status,404);
        let (_, deadlines) = send(&fixture.app,"GET",&format!("{project_url}/deadlines"),&fixture.participant,Vec::new()).await;
        assert!(deadlines.as_array().unwrap().iter().any(|row| row["authority"] == "Confirmed by clerk"));
    }).await;
}

async fn hearing_board_row(
    fixture: &Fixture,
    viewer: &portal::SessionData,
    id: &str,
) -> Option<Value> {
    let uri = format!(
        "{}?from=2030-07-16&through=2030-07-16",
        model::hearing_coverage::API_PATH
    );
    let (status, board) = send(&fixture.app, "GET", &uri, viewer, Vec::new()).await;
    assert_eq!(status, 200, "{board}");
    board["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["deadline_id"] == id)
        .cloned()
}

async fn assert_coverage_offer_visible(
    fixture: &Fixture,
    substitute: &portal::SessionData,
    id: &str,
) {
    let row = hearing_board_row(fixture, substitute, id).await.unwrap();
    assert_eq!(row["covering"], json!(substitute.person_id));
    assert_eq!(row["covering_name"], "Synthetic Substitute");
    assert_eq!(row["coverage_status"], "Proposed");
    assert!(hearing_board_row(fixture, &fixture.outsider, id)
        .await
        .is_none());
}

#[tokio::test]
async fn only_the_named_participating_lawyer_can_accept_current_hearing_coverage() {
    with_postgres(async {
        let calendar = cloud::FakeCalendar::default();
        let fixture = fixture_for_calendar(None, true, Some(calendar.clone())).await;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let project_url = format!("/app/api/projects/{}", fixture.project_id);
        let queue = format!("{project_url}/court-date-proposals");
        let order = file_synthetic_order(&fixture, &project_url).await;
        let draft = json!({
            "request_id":Uuid::new_v4(),
            "draft":{"kind":"signed_order","title":"Synthetic coverage hearing",
              "calendar_role":"hearing","category":"hearing","due_at":"2030-07-16T10:00:00-04:00",
              "evidence":[order]}
        });
        approve_setting(&fixture, &pg, &queue, &draft).await;
        let (_, deadlines) = send(
            &fixture.app,
            "GET",
            &format!("{project_url}/deadlines"),
            &fixture.participant,
            Vec::new(),
        )
        .await;
        let id = deadlines[0]["id"].as_str().unwrap();
        hearing_brief::seed_hearing_board_conflicts(&fixture, &pg, &calendar, &order, id).await;
        let route = format!("{project_url}/hearings/{id}/work");
        let substitute_session = hearing_brief::coverage_substitute(&fixture).await;
        let substitute_id = substitute_session.person_id.unwrap();
        let nonce = Uuid::new_v4();
        let bytes = |body: &Value| serde_json::to_vec(body).unwrap();
        let offer = json!({"action":"offer_coverage","offer_id":nonce,"substitute":substitute_id});
        let accept = json!({"action":"accept_coverage","offer_id":nonce});
        let (status, proposed) = send(
            &fixture.app,
            "POST",
            &route,
            &fixture.participant,
            bytes(&offer),
        )
        .await;
        assert_eq!(status, 200, "{proposed}");
        assert_eq!(proposed["coverage"][0]["substitute"], json!(substitute_id));
        assert!(proposed["coverage"][0]["accepted_at"].is_null());
        assert_coverage_offer_visible(&fixture, &substitute_session, id).await;
        for (session, expected) in [(&fixture.participant, 403), (&fixture.outsider, 404)] {
            let (status, _) = send(&fixture.app, "POST", &route, session, bytes(&accept)).await;
            assert_eq!(status, expected);
        }
        let (status, accepted) = send(
            &fixture.app,
            "POST",
            &route,
            &substitute_session,
            bytes(&accept),
        )
        .await;
        assert_eq!(status, 200, "{accepted}");
        assert!(accepted["coverage"][0]["accepted_at"].is_string());
        let row = hearing_board_row(&fixture, &fixture.participant, id)
            .await
            .unwrap();
        assert_eq!(row["responsible"], json!(fixture.participant.person_id));
        assert_eq!(row["covering"], json!(substitute_id));
        assert_eq!(row["coverage_status"], "Accepted");
        assert_eq!(row["flags"], json!(["overlap"]));
        let (status, retried) = send(
            &fixture.app,
            "POST",
            &route,
            &substitute_session,
            bytes(&accept),
        )
        .await;
        assert_eq!(status, 200, "{retried}");
        assert_eq!(retried["coverage"], accepted["coverage"]);
        hearing_brief::covered_hearing_outcome_stages_next_date(
            &fixture,
            &pg,
            id.parse().unwrap(),
            substitute_id,
        )
        .await;
    })
    .await;
}

async fn queue_order(fixture: &Fixture, queue: &str, evidence: &Value, date: &str) -> Value {
    let submission = json!({
        "request_id": Uuid::new_v4(),
        "draft": {"kind":"signed_order","title":"Synthetic response","due_on":date,"evidence":[evidence]}
    });
    let (status, row) = send(
        &fixture.app,
        "POST",
        queue,
        &fixture.participant,
        serde_json::to_vec(&submission).unwrap(),
    )
    .await;
    assert_eq!(status, 201, "{row}");
    row
}

async fn verify_cited_page(fixture: &Fixture, evidence_path: &str, revision: i64) {
    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{evidence_path}?revision={revision}"))
                .extension(fixture.participant.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let png = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    let opener = format!("{evidence_path}/forgejo?revision={revision}");
    for session in [&fixture.participant, &fixture.outsider] {
        let (status, _) = send(&fixture.app, "GET", &opener, session, Vec::new()).await;
        assert_eq!(status, 404);
    }
}

/// Two staged dates stay out of the feed until a participating lawyer releases one revision.
#[tokio::test]
async fn contextual_dates_cannot_replace_the_order_or_bind_the_project() {
    with_postgres(async {
        let fixture = fixture_for_calendar(None, true, None).await;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let project_url = format!("/app/api/projects/{}", fixture.project_id);
        let queue = format!("{project_url}/court-date-proposals");
        let target = json!({
            "title": "Send draft response",
            "due_on": {"date":"2030-07-14", "timezone":"America/New_York"},
            "authority_kind": "internal",
            "category": "internal",
            "calendar_role": "firm"
        });
        let (status, target) = send(
            &fixture.app, "POST", &format!("{project_url}/deadlines"),
            &fixture.participant, serde_json::to_vec(&target).unwrap(),
        ).await;
        assert_eq!(status, 201, "{target}");
        let invitation = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:conflicting-invite@example.test\r\nDTSTART:20300718T160000Z\r\nSUMMARY:Response due\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        sqlx::query(
            "INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics)              SELECT id,firm_id,'synthetic-calendar','/event.ics','1',$2 FROM project WHERE id=$1",
        ).bind(fixture.project_id).bind(invitation).execute(pg.pool()).await.unwrap();
        let evidence = file_synthetic_order(&fixture, &project_url).await;
        let submission = json!({
            "request_id": Uuid::new_v4(),
            "draft": {
                "kind":"signed_order", "title":"File response", "due_on":"2030-07-16",
                "evidence":[evidence],
                "invitation_uid":"conflicting-invite@example.test",
                "internal_target_id":target["id"]
            }
        });
        let response = |body: &Value| serde_json::to_vec(body).unwrap();
        let (status, staged) = send(
            &fixture.app, "POST", &queue, &fixture.participant, response(&submission),
        ).await;
        assert_eq!(status, 201, "{staged}");
        let (_, inventory) = send(
            &fixture.app, "GET", &queue, &fixture.participant, Vec::new(),
        ).await;
        let row = &inventory["proposals"][0];
        assert_eq!(row["scheduling_context"]["invitation"]["summary"], "Response due");
        assert_eq!(row["scheduling_context"]["internal_target"]["title"], "Send draft response");
        assert_eq!(row["evidence"].as_array().unwrap().len(), 1);
        assert_eq!(row["due_on"], "2030-07-16");
        assert!(row["reviewed_at"].is_null());
        sqlx::query("DELETE FROM project_calendar_event_backup WHERE project_id=$1")
            .bind(fixture.project_id).execute(pg.pool()).await.unwrap();
        let (status, retried) = send(
            &fixture.app, "POST", &queue, &fixture.participant, response(&submission),
        ).await;
        assert_eq!(status, 201, "{retried}");
        assert_eq!(retried["id"], staged["id"]);
        let confirm = format!("{queue}/{}/confirm", staged["id"].as_str().unwrap());
        let (status, accepted) = send(
            &fixture.app, "POST", &confirm, &fixture.participant,
            response(&json!({"revision":1})),
        ).await;
        assert_eq!(status, 200, "{accepted}");
        assert_eq!(accepted["reviewer_id"], json!(fixture.participant.person_id));
        assert!(accepted["reviewed_at"].is_string());
        store::deadline_proposals::publish(&pg, store::deadline_proposals::Job {
            project_id: fixture.project_id,
            id: Uuid::parse_str(staged["id"].as_str().unwrap()).unwrap(),
            revision: 1,
            attempt: 0,
        }).await.unwrap();
        let (_, rows) = send(
            &fixture.app, "GET", &format!("{project_url}/deadlines"),
            &fixture.participant, Vec::new(),
        ).await;
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], target["id"]);
        assert_eq!(rows[0]["authority_kind"], "internal");
        assert_eq!(rows[1]["authority_kind"], "court_order");
        assert_eq!(rows[1]["due_on"]["date"], "2030-07-16");

        let mut unmatched = submission;
        unmatched["request_id"] = json!(Uuid::new_v4());
        unmatched["draft"]["internal_target_id"] = json!(Uuid::new_v4());
        let (status, _) = send(
            &fixture.app, "POST", &queue, &fixture.participant, response(&unmatched),
        ).await;
        assert_eq!(status, 400);
    }).await;
}

#[tokio::test]
async fn a_filed_order_controls_which_queued_date_is_published() {
    with_postgres(review_filed_order()).await;
}

async fn review_filed_order() {
    use store::{deadline_proposals, postgres::PostgresDb};

    let fixture = fixture().await;
    let project_url = format!("/app/api/projects/{}", fixture.project_id);
    let queue = format!("{project_url}/court-date-proposals");
    let deadlines = format!("{project_url}/deadlines");
    let evidence = file_synthetic_order(&fixture, &project_url).await;
    let first = queue_order(&fixture, &queue, &evidence, "2030-07-16").await;
    let second = queue_order(&fixture, &queue, &evidence, "2030-08-01").await;
    assert_ne!(first["id"], second["id"]);
    let (status, empty) = send(
        &fixture.app,
        "GET",
        &deadlines,
        &fixture.participant,
        Vec::new(),
    )
    .await;
    assert_eq!((status, empty), (200, json!([])));
    let (_, proposals) = send(
        &fixture.app,
        "GET",
        &queue,
        &fixture.participant,
        Vec::new(),
    )
    .await;
    assert_eq!(
        proposals["proposals"][0]["evidence"][0]["label"],
        "synthetic-entered-order.png"
    );
    let id = first["id"].as_str().unwrap();
    let revision = first["revision"].as_i64().unwrap();
    let confirm = format!("{queue}/{id}/confirm");
    let decision = serde_json::to_vec(&json!({"revision":revision})).unwrap();
    let mut cli_session = fixture.participant.clone();
    cli_session.source = portal::session::SessionSource::Cli;
    for (session, expected) in [(&cli_session, 403), (&fixture.outsider, 404)] {
        let (status, _) = send(&fixture.app, "POST", &confirm, session, decision.clone()).await;
        assert_eq!(status, expected);
    }
    let stale = serde_json::to_vec(&json!({"revision":revision+1})).unwrap();
    let (status, _) = send(&fixture.app, "POST", &confirm, &fixture.participant, stale).await;
    assert_eq!(status, 409);
    verify_cited_page(&fixture, &format!("{queue}/{id}/evidence/0"), revision).await;
    let (status, accepted) = send(
        &fixture.app,
        "POST",
        &confirm,
        &fixture.participant,
        decision.clone(),
    )
    .await;
    assert_eq!(status, 200, "{accepted}");
    assert_eq!(accepted["status"], "approved");
    let pg = PostgresDb::application().await.unwrap();
    let job = deadline_proposals::Job {
        project_id: fixture.project_id,
        id: Uuid::parse_str(id).unwrap(),
        revision,
        attempt: 0,
    };
    deadline_proposals::publish(&pg, job).await.unwrap();
    deadline_proposals::publish(&pg, job).await.unwrap();
    let (status, replayed) = send(
        &fixture.app,
        "POST",
        &confirm,
        &fixture.participant,
        decision,
    )
    .await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["status"], "published");
    let (_, rows) = send(
        &fixture.app,
        "GET",
        &deadlines,
        &fixture.participant,
        Vec::new(),
    )
    .await;
    let dates = rows.as_array().unwrap();
    assert_eq!(dates.len(), 1);
    assert_eq!(dates[0]["id"], replayed["deadline_id"]);
    assert_eq!(dates[0]["due_on"]["date"], "2030-07-16");
}
