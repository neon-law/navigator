use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    response::Response,
    Router,
};
use pdf::acroform::{blank_acroform_with, read_field_value, FieldSpec};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    faulty_postgres::{
        answers_as_the_pool_closes, refused_after_interleaving, refused_while_unavailable,
        unreported_failures,
    },
    firms::{self, FirmMembership, NewFirm, NewPersonFirmRole},
    legal_plan_claim_forms::{self as claim_forms, ApprovedBlank},
    legal_plans::{self, NewLegalPlan},
    participation::{self, AddParticipantCommand, DriActor, DriRequest},
    persons::{self, NewPerson, Role},
    postgres::PostgresDb,
    projects::{self, DriSide, NewProject, PlanColumns},
    test_support::with_postgres,
    time_entries::{self, NewTimeEntry, TimeEntrySource},
};
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    session::{SessionSource, SessionStore, SESSION_COOKIE_NAME},
    test_support::{app_state, TEST_SESSION_KEY},
    SessionData,
};

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    person_id: Uuid,
    role: Role,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let token = SessionStore::new(TEST_SESSION_KEY).encode(&SessionData {
        person_id: Some(person_id),
        source: SessionSource::Cli,
        ..SessionData::fresh("synthetic-claims", role)
    });
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn person(db: &ApplicationStore, email: &str, role: Role) -> Uuid {
    persons::create(
        db,
        &NewPerson::with_role("Synthetic claims actor", email, role),
    )
    .await
    .unwrap()
    .id
}

async fn create_firm(db: &ApplicationStore, entity: Uuid, admin: Uuid) -> Uuid {
    firms::create(
        db,
        &NewFirm {
            name: format!("Synthetic Claim Firm {}", Uuid::now_v7()),
            status: "active".into(),
            entity_id: entity,
            admin_dri_person_id: admin,
        },
    )
    .await
    .unwrap()
    .id
}

async fn billing_page(app: &Router, code: &str, person: Uuid, role: Role) -> (StatusCode, String) {
    let token = SessionStore::new(TEST_SESSION_KEY).encode(&SessionData {
        person_id: Some(person),
        ..SessionData::fresh("synthetic-billing-reader", role)
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/app/projects/{code}/billing"))
                .header(
                    header::COOKIE,
                    format!("{}={token}", crate::session::SESSION_COOKIE_NAME),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let html = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, html)
}

async fn browser_request(
    app: &Router,
    path: &str,
    session: &SessionData,
    form: Option<&str>,
) -> Response {
    let token = SessionStore::new(TEST_SESSION_KEY).encode(session);
    let mut request = Request::builder()
        .uri(path)
        .header(header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}"));
    if form.is_some() {
        request = request
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    }
    app.clone()
        .oneshot(
            request
                .body(form.map_or_else(Body::empty, |body| Body::from(body.to_owned())))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[allow(clippy::too_many_lines)] // Exercise the protected request from entry through replay and review.
async fn check_protected_claim(
    db: &ApplicationStore,
    pg: &PostgresDb,
    firm: Uuid,
    plan: Uuid,
    project: Uuid,
    claim: Uuid,
    [lawyer, admin]: [Uuid; 2],
) {
    let member = person(db, "claim-member@example.com", Role::Client).await;
    participation::add_participant(
        db,
        &AddParticipantCommand {
            project_id: project,
            person_id: member,
            dri: DriRequest::Designate(DriSide::Client),
            actor: DriActor::System,
        },
    )
    .await
    .unwrap();
    let kms = cloud::FakeKms::new("protected-claim-test");
    let mut state = app_state(db.clone()).await;
    state.runtime_kms = std::sync::Arc::new(kms.clone());
    state.policy = crate::policy::PolicyClient::embedded().unwrap();
    let app = crate::router(state);
    let date = format!("/app/api/projects/{project}/claim-member-birth-date");
    let form_path = format!("{date}/form");
    let draft = format!("/app/api/projects/{project}/legal-plan-claims/{claim}/drafts");
    let cli_get = async |path: &str| request(&app, "GET", path, lawyer, Role::Lawyer, None).await;
    let prepare =
        async |body: &Value| request(&app, "POST", &draft, lawyer, Role::Lawyer, Some(body)).await;
    let session = SessionData {
        person_id: Some(lawyer),
        ..SessionData::fresh("synthetic-claim-browser", Role::Lawyer)
    };
    assert_eq!(
        cli_get(&date).await,
        (StatusCode::OK, json!({"present": false, "form": form_path}))
    );
    assert_eq!(cli_get(&form_path).await.0, StatusCode::FORBIDDEN);
    let response = browser_request(&app, &form_path, &session, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let html = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&html).contains("Enter the verified date"));
    assert_eq!(
        browser_request(&app, &form_path, &session, Some("date=1970-05-01"))
            .await
            .status(),
        StatusCode::FORBIDDEN,
    );
    let submission = |date: &str| format!("date={date}&_csrf={}", session.csrf_token);
    for invalid in ["invalid", "1899-12-31", "9999-01-01"] {
        let response =
            browser_request(&app, &form_path, &session, Some(&submission(invalid))).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let synthetic_date = "1970-05-01";
    let save_date = async || {
        browser_request(
            &app,
            &form_path,
            &session,
            Some(&submission(synthetic_date)),
        )
        .await
    };
    kms.set_available(false);
    assert_eq!(save_date().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    kms.set_available(true);
    let saved = save_date().await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(saved.headers()[header::LOCATION], form_path);
    assert_eq!(
        cli_get(&date).await,
        (StatusCode::OK, json!({"present": true, "form": form_path}))
    );
    let response = browser_request(&app, &form_path, &session, None).await;
    let html = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8_lossy(&html);
    assert!(html.contains("A date is on file"));
    assert!(!html.contains(synthetic_date));

    let fields = [
        FieldSpec::Radio {
            name: "service".into(),
            options: vec!["Consultation".into(), "Representation".into()],
        },
        FieldSpec::Text { name: "dob".into() },
        FieldSpec::Text { name: "fee".into() },
        FieldSpec::Text {
            name: "signature".into(),
        },
    ];
    let blank = blank_acroform_with(&fields);
    let approved_mapping = json!([
        {"source":"consultation","field":"service","kind":"button","values":["Consultation"]},
        {"source":"date_of_birth","field":"dob","kind":"text"},
        {"source":"claim_amount","field":"fee","kind":"text"},
        {"source":"signature","field":"signature","kind":"text"}
    ]);
    let checksum = store::assets::sha256_hex(&blank);
    let approved = ApprovedBlank {
        provider_version: "synthetic-claim-v1",
        sha256: &checksum,
        pdf: &blank,
        field_mapping: &approved_mapping,
    };
    let forms = format!("/app/api/firms/{firm}/legal-plans/{plan}/claim-forms");
    let registration = json!({
        "provider_version": approved.provider_version,
        "pdf_base64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &blank),
        "fields": approved_mapping,
    });
    let register = async |path: &str| {
        request(&app, "POST", path, admin, Role::Admin, Some(&registration)).await
    };
    let (status, version) = register(&forms).await;
    assert_eq!(status, StatusCode::CREATED);
    // A retry answers the same version.
    assert_eq!(register(&forms).await, (StatusCode::OK, version.clone()));
    let absent = forms.replace(&plan.to_string(), &Uuid::new_v4().to_string());
    assert_eq!(register(&absent).await.0, StatusCode::NOT_FOUND);
    let form_id = version["id"].as_str().unwrap().to_owned();
    let read = async |path: &str| request(&app, "GET", path, admin, Role::Admin, None).await.0;
    for path in [forms.clone(), format!("{forms}/{form_id}")] {
        assert_eq!(read(&path).await, StatusCode::OK);
    }
    assert_eq!(read(&absent).await, StatusCode::NOT_FOUND);
    for (method, path, body) in [
        ("POST", forms.clone(), Some(&registration)),
        ("GET", forms.clone(), None),
        ("GET", format!("{forms}/{form_id}"), None),
    ] {
        let unavailable = refused_while_unavailable(
            pg,
            Box::pin(async {
                request(&app, method, &path, admin, Role::Admin, body)
                    .await
                    .0
                    == StatusCode::SERVICE_UNAVAILABLE
            }),
        );
        assert!(unavailable.await);
    }
    // The database goes away once the administrator is authorized.
    let cut_off = answers_as_the_pool_closes(pg, &|| {
        Box::pin(async { register(&forms).await.0 == StatusCode::SERVICE_UNAVAILABLE })
    })
    .await;
    assert!(cut_off.contains(&true));
    let payload = json!({"form_id": form_id, "request_id": Uuid::new_v4()});
    let mismatched = json!({"form_id": Uuid::new_v4(), "request_id": payload["request_id"]});
    assert_eq!(prepare(&mismatched).await.0, StatusCode::CONFLICT);
    let (status, prepared) = prepare(&payload).await;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    assert_eq!(prepared["missing_fields"], json!([]));
    assert!(!prepared.to_string().contains(synthetic_date));
    let review = prepared["review"].as_str().unwrap();
    assert_eq!(cli_get(review).await.0, StatusCode::FORBIDDEN);
    let response = browser_request(&app, review, &session, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let filled = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        read_field_value(&filled, "dob").as_deref(),
        Some(synthetic_date)
    );
    assert_eq!(
        read_field_value(&filled, "service").as_deref(),
        Some("Consultation")
    );
    assert_eq!(read_field_value(&filled, "fee").as_deref(), Some("100.00"));
    assert!(read_field_value(&filled, "signature")
        .unwrap_or_default()
        .is_empty());

    let replacement = ApprovedBlank {
        provider_version: "synthetic-claim-v2",
        ..approved
    };
    let (current, _) = claim_forms::register(pg, firm, plan, &replacement)
        .await
        .unwrap();
    let active = json!({"form_id": current.id, "request_id": payload["request_id"]});
    assert_eq!(prepare(&active).await.0, StatusCode::CONFLICT);
    kms.set_available(false);
    assert_eq!(prepare(&payload).await, (StatusCode::OK, prepared.clone()));
    let fresh = json!({"form_id": current.id, "request_id": Uuid::new_v4()});
    assert_eq!(prepare(&fresh).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        browser_request(&app, review, &session, None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    kms.set_available(true);

    // Every read and write a new draft depends on fails the request.
    let current = current.id;
    let prepare_through = |db: ApplicationStore| {
        let (kms, draft) = (kms.clone(), draft.clone());
        async move {
            let mut state = app_state(db).await;
            state.runtime_kms = std::sync::Arc::new(kms);
            state.policy = crate::policy::PolicyClient::embedded().unwrap();
            let app = crate::router(state);
            let body = json!({"form_id": current, "request_id": Uuid::new_v4()});
            let answer = request(&app, "POST", &draft, lawyer, Role::Lawyer, Some(&body)).await;
            answer.0
        }
    };
    let mut unreported = unreported_failures(pg, &mut |db, _| {
        let prepared = prepare_through(db);
        Box::pin(async move { prepared.await != StatusCode::OK })
    })
    .await;
    // Building the router reads the page Brand, which falls back to the compiled one.
    unreported.retain(|sql| !sql.contains("brand_key=$1"));
    assert_eq!(unreported, [""; 0]);
    let cut_off = answers_as_the_pool_closes(pg, &|| {
        let body = json!({"form_id": current, "request_id": Uuid::new_v4()});
        let prepare = &prepare;
        Box::pin(async move { prepare(&body).await.0 == StatusCode::SERVICE_UNAVAILABLE })
    })
    .await;
    assert!(cut_off.contains(&true));

    // A member replaced once the packet names the first never lends their date to it.
    let other = person(db, "replacement-member@example.com", Role::Client).await;
    projects::add_participation(db, project, other, "client")
        .await
        .unwrap();
    let designate = |member: Uuid| {
        format!("UPDATE project SET client_dri_person_id='{member}' WHERE id='{project}'")
    };
    let replaced = refused_after_interleaving(
        pg,
        "AND signing IS NOT NULL",
        &designate(other),
        &mut |db, _| {
            let prepared = prepare_through(db);
            Box::pin(async move { prepared.await == StatusCode::NOT_FOUND })
        },
    )
    .await;
    assert!(replaced);
    sqlx::raw_sql(sqlx::AssertSqlSafe(designate(member)))
        .execute(pg.pool())
        .await
        .unwrap();

    // Only an initial consultation has this form, and the form must say so.
    let consultation = json!({"form_id": current, "request_id": Uuid::new_v4()});
    for (service, code) in [
        ("arag_representation", StatusCode::UNPROCESSABLE_ENTITY),
        ("arag_advice_only", StatusCode::OK),
    ] {
        sqlx::query("UPDATE legal_plan_claim SET state=jsonb_set(state,'{work,service}',to_jsonb($2::text)) WHERE id=$1")
            .bind(claim)
            .bind(service)
            .execute(pg.pool())
            .await
            .unwrap();
        assert_eq!(prepare(&consultation).await.0, code);
    }
    let unsigned = json!([{"source":"signature","field":"signature","kind":"text"}]);
    let incomplete = ApprovedBlank {
        provider_version: "synthetic-claim-v3",
        field_mapping: &unsigned,
        ..replacement
    };
    let (incomplete, _) = claim_forms::register(pg, firm, plan, &incomplete)
        .await
        .unwrap();
    let body = json!({"form_id": incomplete.id, "request_id": Uuid::new_v4()});
    let (status, refused) = prepare(&body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused["error"], "claim_consultation_mapping_invalid");
}

fn claim_row(html: &str, claim_id: Uuid) -> &str {
    html.split_once(&format!(r#"id="claim-{claim_id}""#))
        .expect("the claim has a row")
        .1
        .split_once("</tr>")
        .expect("the row is complete")
        .0
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One authenticated walk proves the life of a claim.
async fn a_closed_project_reconciles_claims_through_the_authenticated_routes() {
    // The renderer spawns its own tasks. Give the child the owned fixture's
    // connection settings so page reads and API writes use the same database.
    if std::env::var_os("NAV_TEST_CLAIM_PAGE_CHILD").is_none() {
        with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let options = pg.pool().connect_options();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "a_closed_project_reconciles_claims_through_the_authenticated_routes",
                    "--nocapture",
                ])
                .env("NAV_TEST_CLAIM_PAGE_CHILD", "1")
                .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
                .env("NAVIGATOR_POSTGRES_PORT", options.get_port().to_string())
                .env(
                    "NAVIGATOR_POSTGRES_DATABASE",
                    options.get_database().unwrap(),
                )
                .env("NAVIGATOR_POSTGRES_USER", "postgres")
                .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
                .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
                .status()
                .unwrap();
            assert!(status.success());
        })
        .await;
        return;
    }
    Box::pin(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let pool = pg.pool();
        sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Brand','neon')")
            .execute(pool).await.unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "WITH kind AS (INSERT INTO entity_type(name) VALUES ('Synthetic Claim Entity Type') RETURNING id),
              place AS (INSERT INTO jurisdiction(name) VALUES ('Synthetic Claim Jurisdiction') RETURNING id)
              INSERT INTO entity(name,entity_type_id,jurisdiction_id)
              SELECT 'Synthetic Claim Entity',kind.id,place.id FROM kind, place RETURNING id",
        ).fetch_one(pool).await.unwrap();
        let foreign_entity: Uuid = sqlx::query_scalar(
            "INSERT INTO entity(name,entity_type_id,jurisdiction_id)
             SELECT 'Second Synthetic Claim Entity',entity_type_id,jurisdiction_id FROM entity WHERE id=$1 RETURNING id",
        ).bind(entity).fetch_one(pool).await.unwrap();
        let admin = person(&db, "claim-admin@example.com", Role::Admin).await;
        let outsider = person(&db, "claim-outsider@example.com", Role::Admin).await;
        let lawyer = person(&db, "claim-lawyer@example.com", Role::Lawyer).await;
        let firm = create_firm(&db, entity, admin).await;
        let foreign = create_firm(&db, foreign_entity, outsider).await;
        firms::ensure_membership(&db, &NewPersonFirmRole {
            person_id: lawyer, firm_id: firm, membership: FirmMembership::Lawyer, is_dri: false,
        }).await.unwrap();
        let plan = legal_plans::create(&pg, firm, &NewLegalPlan {
            name: "ARAG".into(), contact: None, portal: None,
            acceptance_sla_hours: Some(24), turnaround_sla_days: Some(30), reporting_requirements: None,
        }).await.unwrap();
        let project = projects::create(&db, &NewProject {
            code: "synthetic-closed-claim".into(), name: "Synthetic closed claim".into(),
            status: "closed".into(), brand: store::test_support::project_brand_for_firm(&db, firm).await,
                firm_id: Some(firm), entity_id: entity,
            ..Default::default()
        }).await.unwrap();
        participation::add_participant(&db, &AddParticipantCommand {
            project_id: project.id, person_id: lawyer, dri: DriRequest::Unchanged,
            actor: DriActor::System,
        }).await.unwrap();
        assert_eq!(project.status, "closed");
        projects::set_plan_columns(&db, &pg, project.id, &PlanColumns {
            legal_plan_id: Some(plan.id),
            plan_case_number: Some("sample-case".into()),
            ..PlanColumns::default()
        }).await.unwrap().unwrap();
        let entry_id = time_entries::create(&pg, project.id, lawyer, &NewTimeEntry {
            attorney_id: lawyer,
            performed_on: "2026-11-01".parse().unwrap(),
            minutes: 18,
            description: "Synthetic plan advice".into(),
            billable: true,
            rate_cents_per_hour: 10_000,
            source: TimeEntrySource::Manual, activity: None,
        }).await.unwrap().id;

        let app = crate::router(app_state(db.clone()).await);
        let route = format!("/app/api/projects/{}/legal-plan-claims", project.id);
        let project_billing = format!("/app/api/projects/{}/billing", project.id);
        let collections = format!("/app/api/firms/{firm}/legal-plan-collections");
        let foreign_collections = format!("/app/api/firms/{foreign}/legal-plan-collections");
        let totals_route = format!("{collections}?totals_only=true");
        let read = async |uri: &str, person, role| request(&app, "GET", uri, person, role, None).await;
        assert_eq!(read(&route, admin, Role::Admin).await.0, StatusCode::NOT_FOUND);
        assert_eq!(read(&route, outsider, Role::Admin).await.0, StatusCode::NOT_FOUND);
        assert_eq!(read(&project_billing, outsider, Role::Admin).await.0, StatusCode::NOT_FOUND);
        let (status, personal) = read("/app/api/billing", lawyer, Role::Lawyer).await;
        assert_eq!(status, StatusCode::OK, "{personal}");
        assert_eq!(personal["my_time"][0]["id"], json!(entry_id));
        assert!(personal.get("project_time").is_none());
        assert_eq!(read(&foreign_collections, lawyer, Role::Lawyer).await.0, StatusCode::NOT_FOUND);
        assert_eq!(read(&totals_route, lawyer, Role::Lawyer).await.0, StatusCode::NOT_FOUND);
        let (code, report) = read(&collections, lawyer, Role::Lawyer).await;
        assert_eq!(code, StatusCode::OK, "{report}");
        assert_eq!(report["plans"]["ARAG"]["closed_projects_without_claim_count"], 1);
        let billable = format!("/app/api/firms/{firm}/legal-plan-billable");
        let foreign_billable = format!("/app/api/firms/{foreign}/legal-plan-billable");
        assert_eq!(read(&foreign_billable, lawyer, Role::Lawyer).await.0, StatusCode::NOT_FOUND);
        assert_eq!(read(&billable, lawyer, Role::Client).await.0, StatusCode::UNAUTHORIZED);
        let (code, unclaimed) = read(&billable, lawyer, Role::Lawyer).await;
        assert_eq!(code, StatusCode::OK, "{unclaimed}");
        assert_eq!(unclaimed["plans"]["ARAG"]["unconfirmed_matters"], 1);
        let matter = &unclaimed["plans"]["ARAG"]["matters"][0];
        assert_eq!(matter["project"], "synthetic-closed-claim");
        assert_eq!(matter["attorney_minutes"], 18);
        assert!(matter["plan_cents"].is_null());
        assert_eq!(matter["status"], "missing_terms");

        let claim_id = Uuid::new_v4();
        let make_event = |id, event: Value| json!({
            "claim_id": id, "event_id": Uuid::new_v4(), "occurred_on": "2026-11-01", "event": event
        });
        let work = json!({
            "type":"work_recorded", "work": {
                "service":"arag_advice_only", "benefit":"SAMPLE", "performed_on":"2026-11-01",
                "time_entry_ids": [entry_id],
                "authorization": {"type":"fixed_fee", "reference":"sample-benefit", "cents":10000}
            }
        });
        let post = async |body: &Value| request(&app, "POST", &route, lawyer, Role::Lawyer, Some(body)).await;
        let completed = make_event(claim_id, work.clone());
        let (code, state) = post(&completed).await;
        assert_eq!(code, StatusCode::OK, "{state}");
        assert_eq!(state["state"]["work"]["attorney_minutes"], 18);
        let (code, retry) = post(&completed).await;
        assert_eq!(code, StatusCode::OK, "{retry}");
        assert_eq!(retry["evidence"].as_array().unwrap().len(), 1);
        check_protected_claim(&db, &pg, firm, plan.id, project.id, claim_id, [lawyer, admin]).await;
        let (status, html) = billing_page(&app, &project.code, lawyer, Role::Lawyer).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Synthetic plan advice"), "recorded time is visible");
        assert!(html.contains("Legal plan claims"), "the matter shows its carrier claim beside time");
        let claims = claim_row(&html, claim_id);
        for value in ["ARAG", "sample-case", "SAMPLE", "2026-11-01", ">18<", "Completed", "$100.00"] {
            assert!(claims.contains(value), "missing claim value {value}");
        }
        assert_eq!(claims.matches(">18<").count(), 1);
        assert!(!claims.contains(">36<"));
        assert_eq!(html.matches(&format!(r##"href="#claim-{claim_id}""##)).count(), 1);
        assert!(!html.contains("sample-benefit"), "authorization evidence stays off the page");
        assert_eq!(billing_page(&app, &project.code, admin, Role::Admin).await.0, StatusCode::NOT_FOUND);
        participation::add_participant(&db, &AddParticipantCommand {
            project_id: project.id, person_id: outsider, dri: DriRequest::Unchanged,
            actor: DriActor::System,
        }).await.unwrap();
        assert_eq!(billing_page(&app, &project.code, outsider, Role::Admin).await.0, StatusCode::NOT_FOUND);
        let second_id = Uuid::new_v4();
        assert_eq!(post(&make_event(second_id, work.clone())).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        let mut second_work = work;
        second_work["work"]["time_entry_ids"] = json!([]);
        second_work["work"]["attorney_minutes"] = json!(18);
        second_work["work"]["authorization"] = json!({
            "type": "capped_hours", "reference": "sample-capped-benefit",
            "rate_cents_per_hour": 10_000, "covered_minutes": 240, "pending_minutes": 0
        });
        assert_eq!(post(&make_event(second_id, second_work)).await.0, StatusCode::OK);

        let mut attempt = make_event(claim_id, json!({"type":"prepared"}));
        attempt["event_id"] = completed["event_id"].clone();
        assert_eq!(post(&attempt).await.0, StatusCode::CONFLICT);
        assert_eq!(post(&make_event(claim_id, json!({"type":"prepared"}))).await.0, StatusCode::OK);
        assert_eq!(post(&make_event(second_id, json!({"type":"prepared"}))).await.0, StatusCode::OK);

        let case_only = make_event(claim_id, json!({
            "type":"submission", "provider_reference":"sample-case"
        }));
        assert_eq!(post(&case_only).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        let mut submitted = json!({"type":"submission", "provider_reference":"sample-claim", "claimed_cents":9500});
        assert_eq!(post(&make_event(claim_id, submitted.clone())).await.0, StatusCode::OK);
        submitted["claimed_cents"] = json!(3000);
        assert_eq!(post(&make_event(second_id, submitted)).await.0, StatusCode::CONFLICT);
        assert_eq!(post(&make_event(claim_id, json!({
            "type":"correction", "provider_reference":"SAMPLE-CLAIM", "claimed_cents":9000
        }))).await.0, StatusCode::OK);
        assert_eq!(post(&make_event(claim_id, json!({
            "type":"approval", "reference":"sample-approval", "cents":9000
        }))).await.0, StatusCode::OK);

        let payment = make_event(claim_id, json!({
            "type":"payment", "reference":"sample-remittance-a", "cents":3000
        }));
        assert_eq!(post(&payment).await.0, StatusCode::OK);
        assert_eq!(post(&payment).await.0, StatusCode::OK);
        let duplicate_payment = make_event(claim_id, payment["event"].clone());
        assert_eq!(post(&duplicate_payment).await.0, StatusCode::CONFLICT);
        let (status, changed) = post(&make_event(claim_id, json!({
            "type":"payment", "reference":"sample-remittance-b", "cents":2000
        }))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(changed["approved_outstanding_cents"], 4000);
        assert_eq!(changed["state"]["net_cents"], 5000);
        let (_, page) = billing_page(&app, &project.code, lawyer, Role::Lawyer).await;
        // Equal dates and durations do not make the separately attested work a linked entry.
        assert!(!page.contains(&format!(r##"href="#claim-{second_id}""##)));
        let capped = claim_row(&page, second_id);
        assert!(capped.contains(">18<"));
        assert!(capped.contains("$30.00"));
        let row = claim_row(&page, claim_id);
        for value in ["Approved", "$100.00", "$90.00", "$40.00", "$50.00"] {
            assert!(row.contains(value), "missing recorded claim amount or status {value}");
        }
        let (status, report) = read(&collections, lawyer, Role::Lawyer).await;
        assert_eq!(status, StatusCode::OK, "{report}");
        let plan_totals = &report["plans"]["ARAG"];
        assert_eq!(plan_totals["net_collected_per_attorney_hour_cents"], 8333);
        assert_eq!(plan_totals["approved_outstanding_cents"], 4000);
        assert_eq!(plan_totals["eligible_unsubmitted_count"], 1);
        assert_eq!(plan_totals["eligible_unsubmitted_cents"], 3_000);
        let filing_review = report["filing_review"].clone();
        assert_eq!(filing_review["ARAG"]["eligible_unsubmitted_cents"], 3_000);
        assert_eq!(plan_totals["items"].as_array().unwrap().len(), 2);
        let (status, report) = read(&totals_route, admin, Role::Admin).await;
        assert_eq!(status, StatusCode::OK, "{report}");
        assert_eq!(report["filing_review"], filing_review);
        assert_eq!(report["plans"]["ARAG"]["items"], json!([]));
        assert_eq!(report["plans"]["ARAG"]["net_collected_cents"], 5000);
        let (status, history) = read(&route, lawyer, Role::Lawyer).await;
        assert_eq!(status, StatusCode::OK, "{history}");
        assert_eq!(history.as_array().unwrap().len(), 2);
        let (status, billing) = read(&project_billing, lawyer, Role::Lawyer).await;
        assert_eq!(status, StatusCode::OK, "{billing}");
        assert_eq!(billing["project_time"][0]["timekeeper"], json!(lawyer));
        let measured = billing["needs_my_action"].as_array().unwrap().iter()
            .chain(billing["other_claims"].as_array().unwrap())
            .find(|item| item["id"] == json!(claim_id)).unwrap();
        assert_eq!(measured["projected_fee_cents"], 10_000);
        assert_eq!(measured["approved_outstanding_cents"], 4_000);
        assert_eq!(measured["net_cash_received_cents"], 5_000);

        let unverified = Uuid::new_v4();
        let work = json!({"type":"work_recorded", "work": {
            "service":"arag_representation", "benefit":"SAMPLE-UNVERIFIED", "performed_on":"2026-11-01"
        }});
        assert_eq!(post(&make_event(unverified, work)).await.0, StatusCode::OK);
        let (_, html) = billing_page(&app, &project.code, lawyer, Role::Lawyer).await;
        let row = claim_row(&html, unverified);
        assert!(row.contains("Unverified"));
        assert!(!row.contains(">0<"), "unknown minutes stay unrecorded");

        sqlx::query(
            "INSERT INTO legal_plan_filing_rule
             (legal_plan_id, benefit_code, effective_on, trigger, filing_destination, filer)
             VALUES ($1, 'SAMPLE-CAPPED', '2026-10-01', 'hours_exhausted',
                     'https://claims.example.com/', 'Handling lawyer')",
        ).bind(plan.id).execute(pool).await.unwrap();
        let accruing = Uuid::new_v4();
        let mut work = json!({"type": "work_recorded", "work": {
            "service": "arag_representation", "benefit": "SAMPLE-CAPPED",
            "performed_on": "2026-11-01", "attorney_minutes": 18,
            "authorization": {
                "type": "capped_hours", "reference": "synthetic-capped-benefit",
                "rate_cents_per_hour": 10_000, "covered_minutes": 60, "pending_minutes": 0
            }
        }});
        assert_eq!(post(&make_event(accruing, work.clone())).await.0, StatusCode::OK);
        let (_, html) = billing_page(&app, &project.code, lawyer, Role::Lawyer).await;
        let row = claim_row(&html, accruing);
        assert!(row.contains("Accruing"));
        assert!(row.contains("42 remaining"));
        work["work"]["attorney_minutes"] = json!(60);
        assert_eq!(post(&make_event(accruing, work)).await.0, StatusCode::OK);
        let (_, html) = billing_page(&app, &project.code, lawyer, Role::Lawyer).await;
        assert!(claim_row(&html, accruing).contains("Fileable"));
    }).await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One walk from review through a retried receipt.
async fn a_reviewed_claim_files_its_receipt_once_and_completes_its_filing_deadline() {
    use base64::Engine as _;
    with_postgres(Box::pin(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let pool = pg.pool();
        sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Receipt Brand','neon') ON CONFLICT DO NOTHING")
            .execute(pool).await.unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "WITH kind AS (INSERT INTO entity_type(name) VALUES ('Synthetic Receipt Entity Type') RETURNING id),
              place AS (INSERT INTO jurisdiction(name) VALUES ('Synthetic Receipt Jurisdiction') RETURNING id)
              INSERT INTO entity(name,entity_type_id,jurisdiction_id)
              SELECT 'Synthetic Receipt Entity',kind.id,place.id FROM kind, place RETURNING id",
        ).fetch_one(pool).await.unwrap();
        let admin = person(&db, "receipt-admin@example.com", Role::Admin).await;
        let lawyer = person(&db, "receipt-lawyer@example.com", Role::Lawyer).await;
        let firm = create_firm(&db, entity, admin).await;
        firms::ensure_membership(&db, &NewPersonFirmRole {
            person_id: lawyer, firm_id: firm, membership: FirmMembership::Lawyer, is_dri: false,
        }).await.unwrap();
        let plan = legal_plans::create(&pg, firm, &NewLegalPlan {
            name: "ARAG".into(), contact: None, portal: None,
            acceptance_sla_hours: Some(24), turnaround_sla_days: Some(30), reporting_requirements: None,
        }).await.unwrap();
        sqlx::query(
            "INSERT INTO legal_plan_filing_rule
             (legal_plan_id, benefit_code, effective_on, trigger, filing_window_days, filing_destination, filer)
             VALUES ($1, 'SAMPLE', '2026-01-01', 'service_completed', 3650,
                     'https://claims.example.com/', 'Handling lawyer')",
        ).bind(plan.id).execute(pool).await.unwrap();
        let project = projects::create(&db, &NewProject {
            code: "synthetic-receipt-claim".into(), name: "Synthetic receipt claim".into(),
            status: "open".into(), brand: store::test_support::project_brand_for_firm(&db, firm).await,
            firm_id: Some(firm), entity_id: entity,
            ..Default::default()
        }).await.unwrap();
        participation::add_participant(&db, &AddParticipantCommand {
            project_id: project.id, person_id: lawyer, dri: DriRequest::Unchanged,
            actor: DriActor::System,
        }).await.unwrap();
        projects::set_plan_columns(&db, &pg, project.id, &PlanColumns {
            legal_plan_id: Some(plan.id),
            plan_case_number: Some("sample-receipt-case".into()),
            plan_member_id: Some("synthetic-member".into()),
            ..PlanColumns::default()
        }).await.unwrap().unwrap();

        let app = crate::router(app_state(db.clone()).await);
        let route = format!("/app/api/projects/{}/legal-plan-claims", project.id);
        let claim = Uuid::new_v4();
        let event = |event: Value| json!({
            "claim_id": claim, "event_id": Uuid::new_v4(), "occurred_on": "2026-11-01", "event": event
        });
        let post = async |uri: &str, body: &Value| request(&app, "POST", uri, lawyer, Role::Lawyer, Some(body)).await;
        let (status, recorded) = post(&route, &event(json!({"type":"work_recorded","work":{
            "service":"arag_advice_only","benefit":"SAMPLE","performed_on":"2026-11-01",
            "attorney_minutes":30,
            "authorization":{"type":"fixed_fee","reference":"sample-benefit","cents":8000}
        }}))).await;
        assert_eq!(status, StatusCode::OK, "{recorded}");

        let review_route = format!("{route}/{claim}/review");
        let (status, review) = request(&app, "GET", &review_route, lawyer, Role::Lawyer, None).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        assert_eq!(review["verified_cents"], 8000);
        assert_eq!(review["fee"]["shape"], "fixed_fee");
        assert_eq!(review["citation"]["status"], "not_stated");
        let (status, complaint) = request(
            &app, "GET", &format!("{review_route}?by_complaint=true"), lawyer, Role::Lawyer, None,
        ).await;
        assert_eq!(status, StatusCode::OK, "{complaint}");
        assert_eq!(complaint["citation"]["status"], "none_by_complaint");
        assert_eq!(complaint["ready"], false);
        let (status, _) = request(
            &app, "GET", &format!("{review_route}?by_complaint=true&citation=SYN-1"), lawyer, Role::Lawyer, None,
        ).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(post(&route, &event(json!({"type":"prepared"}))).await.0, StatusCode::OK);

        let receipt_route = format!("{route}/{claim}/receipt");
        let original = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 synthetic confirmation");
        let receipt = |reference: &str, cents: i32, content: &str| json!({
            "provider_reference": reference, "filed_on": "2026-11-02", "filed_cents": cents,
            "message_id": null, "filename": "2026.11.02_arag-confirmation.pdf",
            "content_type": "application/pdf", "content_base64": content,
        });
        let (status, missing) = post(&receipt_route, &receipt("sample-claim", 8000, "")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{missing}");
        let (status, filed) = post(&receipt_route, &receipt("sample-claim", 8000, &original)).await;
        assert_eq!(status, StatusCode::OK, "{filed}");
        assert_eq!(filed["claim"]["state"]["stage"], "submitted");
        assert_eq!(filed["claim"]["state"]["submitted_on"], "2026-11-02");
        assert_eq!(filed["claim"]["state"]["claimed_cents"], 8000);
        assert_eq!(filed["claim"]["state"]["receipt_asset_id"], filed["receipt_asset_id"]);
        assert_eq!(filed["filing_deadline"]["status"], "complete");
        assert_eq!(filed["reused"], false);
        let events = filed["claim"]["evidence"].as_array().unwrap().len();

        let resent = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 resaved confirmation");
        let (status, retry) = post(&receipt_route, &receipt("SAMPLE-CLAIM", 8000, &resent)).await;
        assert_eq!(status, StatusCode::OK, "{retry}");
        assert_eq!(retry["reused"], true);
        assert_eq!(retry["receipt_asset_id"], filed["receipt_asset_id"]);
        assert_eq!(retry["claim"]["evidence"].as_array().unwrap().len(), events);
        let receipts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM asset WHERE project_id=$1 AND kind='invoice' AND deleted_at IS NULL",
        ).bind(project.id).fetch_one(pool).await.unwrap();
        assert_eq!(receipts, 1);

        let (status, other) = post(&receipt_route, &receipt("another-claim", 8000, &resent)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{other}");
        assert!(other["error"].as_str().unwrap().contains("reference"));
        let (status, amount) = post(&receipt_route, &json!({
            "provider_reference": "sample-claim-2", "filed_on": "2026-11-02", "filed_cents": 7000,
            "message_id": null, "filename": "x.pdf", "content_type": "application/pdf",
            "content_base64": resent,
        })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{amount}");
        let forged = event(json!({"type":"receipt_filed","asset_id":Uuid::new_v4(),"sha256":"0","provider_reference":"sample-claim"}));
        assert_eq!(post(&route, &forged).await.0, StatusCode::UNPROCESSABLE_ENTITY);

        // The disengagement letter: an unsent draft is not delivery, the
        // edited copy as sent is filed once with its evidence.
        let disengagement = format!("/app/api/projects/{}/legal-plan-disengagement", project.id);
        let (status, unsent) = request(&app, "GET", &disengagement, lawyer, Role::Lawyer, None).await;
        assert_eq!(status, StatusCode::OK, "{unsent}");
        assert_eq!(unsent["delivered"], false);
        assert_eq!(unsent["missing"].as_array().unwrap().len(), 2);
        assert_eq!(unsent["claims"][0]["stage"], "submitted");
        assert_eq!(unsent["project_status"], "open");
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let sent = |message: &str| json!({
            "sent_message_id": message, "delivered_on": "2026-11-03",
            "letter": {"filename": "2026.11.03_disengagement_sent.pdf", "content_type": "application/pdf",
                       "content_base64": encode(b"%PDF-1.4 edited disengagement letter")},
            "delivery": {"filename": "2026.11.03_delivery.eml", "content_type": "message/rfc822",
                         "content_base64": encode(b"Subject: delivered")},
        });
        let (status, filed) = post(&disengagement, &sent("18c0ffee0002")).await;
        assert_eq!(status, StatusCode::OK, "{filed}");
        assert_eq!(filed["delivered"], true);
        assert_eq!(filed["delivered_on"], "2026-11-03");
        assert_eq!(filed["project_status"], "open", "filing never closes the matter");
        let (status, again) = post(&disengagement, &sent("18c0ffee0002")).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["sent_letter"], filed["sent_letter"]);
        assert_eq!(post(&disengagement, &sent("18c0ffee0003")).await.0, StatusCode::CONFLICT);
        let letters: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM asset WHERE project_id=$1 AND kind='offboarding' AND deleted_at IS NULL",
        ).bind(project.id).fetch_one(pool).await.unwrap();
        assert_eq!(letters, 1);
    }))
    .await;
}

#[path = "tests/payments.rs"]
mod payments;
