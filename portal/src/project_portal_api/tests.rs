//! Mounted REST and Firm MCP checks for client Matter Page reads.

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Extension, Router,
};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    participation::{self, AddParticipantCommand, DriActor, DriRequest},
    persons::{self, NewPerson, Person, Role},
    projects::{self, DriSide, NewProject, Project},
    test_support,
};
use tower::ServiceExt;
use uuid::Uuid;
use views::brand::BrandKey;

use crate::{api, SessionData};

async fn person(db: &ApplicationStore, email: &str, role: Role) -> Person {
    persons::create(db, &NewPerson::with_role("Synthetic person", email, role))
        .await
        .unwrap()
}

async fn project(
    db: &ApplicationStore,
    firm: Uuid,
    brand: BrandKey,
    code: &str,
    status: &str,
) -> Project {
    projects::create(
        db,
        &NewProject {
            code: code.into(),
            name: code.into(),
            status: status.into(),
            brand: brand.as_str().into(),
            entity_id: test_support::seed_entity(db).await,
            firm_id: Some(firm),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn designate(db: &ApplicationStore, project: Uuid, person: Uuid, side: DriSide) {
    participation::add_participant(
        db,
        &AddParticipantCommand {
            project_id: project,
            person_id: person,
            dri: DriRequest::Designate(side),
            actor: DriActor::System,
        },
    )
    .await
    .unwrap();
}

fn session(person: &Person) -> SessionData {
    let mut session = SessionData::fresh(&person.email, person.role);
    session.person_id = Some(person.id);
    session
}

async fn request(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    if !status.is_success() {
        return (status, Value::Null);
    }
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let body = to_bytes(response.into_body(), 32_768).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn portal_request(app: &Router, path: &str, actor: &Person) -> (StatusCode, Value) {
    request(
        app,
        Request::builder()
            .uri(path)
            .header(header::HOST, BrandKey::GuiebShook.canonical_host())
            .extension(session(actor))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

async fn accepted_plan(db: &ApplicationStore, firm: Uuid, project: Uuid) {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let plan = store::legal_plans::create(
        &pg,
        firm,
        &store::legal_plans::NewLegalPlan {
            name: "Synthetic plan".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE project SET legal_plan_id = $1, plan_accepted_on = '2026-12-01' WHERE id = $2",
    )
    .bind(plan.id)
    .bind(project)
    .execute(pg.pool())
    .await
    .unwrap();
    assert!(projects::find_by_id(db, project)
        .await
        .unwrap()
        .unwrap()
        .legal_plan_id
        .is_some());
}

async fn mcp_links(state: mcp::McpState, actor: &Person, firm: Uuid, arguments: Value) -> Value {
    let mut principal = mcp::Principal::new(&actor.email);
    principal.person_id = Some(actor.id);
    principal.firm_id = Some(firm);
    let router = mcp::build_router(state).layer(Extension(principal));
    let response = router
        .oneshot(
            Request::post("/mcp")
                .body(Body::from(
                    json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"project_portal_link", "arguments":arguments}})
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 32_768).await.unwrap()).unwrap()
}

async fn verify_read_admission(
    app: &Router,
    path: &str,
    project: &Project,
    lawyer: &Person,
    outsider: &Person,
    client: &Person,
) {
    assert_eq!(
        portal_request(app, path, outsider).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        portal_request(app, path, client).await.0,
        StatusCode::FORBIDDEN
    );
    let mut scoped = session(lawyer);
    scoped.scope = Some(crate::session::SessionScope::Document(
        crate::session::DocumentScope {
            project_id: project.id,
            project_code: project.code.clone(),
        },
    ));
    let blocked = Request::get(path)
        .extension(scoped)
        .body(Body::empty())
        .unwrap();
    assert_eq!(request(app, blocked).await.0, StatusCode::FORBIDDEN);
    let no_host = Request::get(path)
        .extension(session(lawyer))
        .body(Body::empty())
        .unwrap();
    let (status, links) = request(app, no_host).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(links[0]["host_gap"], "no_serving_host");
    assert_eq!(links[0]["portal_url"], Value::Null);
}

#[tokio::test]
async fn the_cli_door_and_mcp_agree_on_brand_links_and_the_invitation_uses_the_same_url() {
    test_support::with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        test_support::seed_compiled_brands_postgres(&db).await;
        let firm = store::firms::firm_id_for_brand_key(&db, BrandKey::GuiebShook.as_str())
            .await
            .unwrap()
            .unwrap();
        let lawyer = person(&db, "lawyer@example.test", Role::Lawyer).await;
        let outsider = person(&db, "outsider@example.test", Role::Admin).await;
        let client = person(&db, "client@example.test", Role::Client).await;
        let placeholder = person(&db, "client@placeholder.invalid", Role::Client).await;
        store::firms::add_membership(
            &db,
            &store::firms::NewPersonFirmRole {
                person_id: lawyer.id,
                firm_id: firm,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        let open = project(&db, firm, BrandKey::GuiebShook, "sample-open", "open").await;
        let closed = project(&db, firm, BrandKey::Daybridge, "sample-closed", "closed").await;
        for matter in [&open, &closed] {
            designate(&db, matter.id, lawyer.id, DriSide::Lawyer).await;
        }
        designate(&db, open.id, client.id, DriSide::Client).await;
        designate(&db, closed.id, placeholder.id, DriSide::Client).await;
        accepted_plan(&db, firm, open.id).await;

        let state = crate::expense_forms::tests::api_state(db.clone()).await;
        let mut mcp_state = mcp::McpState::new(db.clone(), state.questionnaire_runtime.clone());
        mcp_state.site_origin = BrandKey::GuiebShook.public_home_href();
        let app = api::routes().with_state(state);
        let path = "/app/api/projects/portal-links";
        let (status, links) = portal_request(&app, path, &lawyer).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(links.as_array().unwrap().len(), 2);
        assert_eq!(
            links[0]["portal_url"],
            format!(
                "{}/portal/projects/{}",
                BrandKey::Daybridge.public_home_href(),
                closed.code
            )
        );
        assert_eq!(links[0]["sign_in_email"], placeholder.email);
        assert_eq!(links[0]["placeholder_address"], true);
        assert_eq!(
            links[1]["portal_url"],
            format!(
                "{}/portal/projects/{}",
                BrandKey::GuiebShook.public_home_href(),
                open.code
            )
        );
        assert_eq!(links[1]["sign_in_email"], client.email);
        assert_eq!(links[1]["placeholder_address"], false);

        let single = format!("{path}?project={}", open.code);
        assert_eq!(
            portal_request(&app, &single, &lawyer).await.1,
            json!([links[1]])
        );
        verify_read_admission(&app, &single, &open, &lawyer, &outsider, &client).await;
        let invitation = format!("/app/api/projects/{}/portal-invitation", open.id);
        let (status, invitation) = portal_request(&app, &invitation, &lawyer).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(invitation["portal_url"], links[1]["portal_url"]);

        let payload = mcp_links(mcp_state.clone(), &lawyer, firm, json!({})).await;
        assert_eq!(
            payload["result"]["structuredContent"]["projects"], links,
            "{payload:#}"
        );
        let payload = mcp_links(
            mcp_state.clone(),
            &lawyer,
            firm,
            json!({"project": closed.code}),
        )
        .await;
        assert_eq!(
            payload["result"]["structuredContent"]["projects"],
            json!([links[0]])
        );
        let refused = mcp_links(mcp_state, &lawyer, firm, json!({"project": "unassigned"})).await;
        assert_eq!(refused["result"]["isError"], true, "{refused:#}");
    })
    .await;
}

async fn file_engagement(state: &api::ApiState, project: &Project, visibility: &str) {
    let args = store::documents::IngestArgs {
        project_id: project.id,
        source: "upload",
        filename: "2026.12.01_engagement-letter_signed.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        visibility,
        secondary_storage_key: None,
    };
    let bytes = format!("%PDF-1.4\n% Synthetic {}\n%%EOF", project.code);
    let identity = store::documents::DocumentIdentity {
        slug: (visibility == "client").then_some(args.filename),
        ..Default::default()
    };
    store::documents::ingest_bytes_as(
        &state.application_store,
        &state.storage,
        &args,
        &identity,
        bytes.as_bytes(),
    )
    .await
    .unwrap();
}

async fn record_visible_and_hidden_answers(
    db: &ApplicationStore,
    project: Uuid,
    client: Uuid,
    outsider: Uuid,
) {
    for (person, step, source) in [
        (client, "visible_answer", store::answers::SOURCE_LAWYER),
        (client, "hidden_answer", store::answers::SOURCE_EXTRACTED),
        (outsider, "other_answer", store::answers::SOURCE_LAWYER),
    ] {
        let notation = test_support::seed_project_notation(db, project, person, None).await;
        let question = store::questions::find_or_create(
            db,
            &store::questions::NewQuestion::new(step, "Synthetic question", "text"),
        )
        .await
        .unwrap();
        let answer = store::answers::NewAnswer::new(
            question.id,
            person,
            store::answers::primitive("Synthetic answer"),
        )
        .in_notation(notation, step)
        .authored_by(source, None);
        store::answers::record(db, &answer).await.unwrap();
    }
    assert_eq!(
        store::answers::current_for_respondent(db, project, client)
            .await
            .unwrap()
            .len(),
        1
    );
}

fn assert_readiness_rows(result: &Value, scenarios: &[(&str, Option<&str>)]) {
    let rows = result.as_array().unwrap();
    assert_eq!(rows.len(), scenarios.len());
    for (code, gap) in scenarios.iter().copied() {
        let row = rows.iter().find(|row| row["project_code"] == code).unwrap();
        assert_eq!(row["ready"], gap.is_none(), "{row:#}");
        assert_eq!(
            row["reasons"],
            json!(gap.into_iter().collect::<Vec<_>>()),
            "{row:#}"
        );
        assert_eq!(
            row["page_renders"],
            !matches!(code, "no-client" | "wrong-brand" | "barred-client")
        );
        assert_eq!(row["visible_answers"], usize::from(code == "ready"));
    }
}

#[tokio::test]
async fn portal_readiness_reports_each_gap_and_leaves_client_activity_empty() {
    test_support::with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        test_support::seed_compiled_brands_postgres(&db).await;
        let firm = store::firms::firm_id_for_brand_key(&db, BrandKey::GuiebShook.as_str())
            .await
            .unwrap()
            .unwrap();
        let lawyer = person(&db, "lawyer@example.test", Role::Lawyer).await;
        let client = person(&db, "client@example.test", Role::Client).await;
        let placeholder = person(&db, "client@placeholder.invalid", Role::Client).await;
        let outsider = person(&db, "other@example.test", Role::Client).await;
        let barred = person(&db, "barred@example.test", Role::Client).await;
        let state = crate::expense_forms::tests::api_state(db.clone()).await;
        let scenarios = [
            ("ready", None),
            ("placeholder", Some("placeholder_address")),
            ("no-client", Some("no_client_dri")),
            ("wrong-brand", Some("wrong_brand_host")),
            (
                "internal-letter",
                Some("signed_engagement_letter_not_visible"),
            ),
            ("no-channel", Some("no_private_slack_channel")),
            ("barred-client", Some("client_page_unavailable")),
        ];
        let started = chrono::Utc::now();
        for (code, _) in scenarios {
            let brand = if code == "wrong-brand" {
                BrandKey::Neon
            } else {
                BrandKey::GuiebShook
            };
            let matter = project(&db, firm, brand, code, "open").await;
            designate(&db, matter.id, lawyer.id, DriSide::Lawyer).await;
            if code != "no-client" {
                let id = match code {
                    "placeholder" => placeholder.id,
                    "barred-client" => barred.id,
                    _ => client.id,
                };
                designate(&db, matter.id, id, DriSide::Client).await;
            }
            if code != "no-channel" {
                projects::set_internal_slack_channel_id(&db, matter.id, "CSYNTHETIC")
                    .await
                    .unwrap();
            }
            let visibility = if code == "internal-letter" {
                "internal"
            } else {
                "client"
            };
            file_engagement(&state, &matter, visibility).await;
            if code == "ready" {
                record_visible_and_hidden_answers(&db, matter.id, client.id, outsider.id).await;
            }
        }
        store::persons::set_admitted(&db, barred.id, false)
            .await
            .unwrap();

        let app = api::routes().with_state(state);
        let path = "/app/api/projects/portal-readiness";
        let (status, result) = portal_request(&app, path, &lawyer).await;
        assert_eq!(status, StatusCode::OK);
        assert_readiness_rows(&result, &scenarios);
        let single = format!("{path}?project=ready");
        let (status, ready) = portal_request(&app, &single, &lawyer).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ready.as_array().unwrap().len(), 1);
        assert_eq!(ready[0]["signed_engagement_letter_visible"], true);
        assert_eq!(ready[0]["private_slack_channel_recorded"], true);
        assert_eq!(
            portal_request(&app, &single, &client).await.0,
            StatusCode::FORBIDDEN
        );
        let no_host = Request::get(single.as_str())
            .extension(session(&lawyer))
            .body(Body::empty())
            .unwrap();
        let (status, without_host) = request(&app, no_host).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(without_host[0]["reasons"], json!(["no_serving_host"]));
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        assert!(store::client_project_opens::since(&pg, started)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

#[tokio::test]
async fn unavailable_client_records_do_not_produce_a_readiness_report() {
    test_support::with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        test_support::seed_compiled_brands_postgres(&db).await;
        let firm = store::firms::firm_id_for_brand_key(&db, BrandKey::GuiebShook.as_str())
            .await
            .unwrap()
            .unwrap();
        let lawyer = person(&db, "lawyer@example.test", Role::Lawyer).await;
        let client = person(&db, "client@example.test", Role::Client).await;
        let project = project(
            &db,
            firm,
            BrandKey::GuiebShook,
            "sample-read-failure",
            "open",
        )
        .await;
        designate(&db, project.id, lawyer.id, DriSide::Lawyer).await;
        designate(&db, project.id, client.id, DriSide::Client).await;
        let contact = store::client_portal_read::client_contact(&db, &project)
            .await
            .unwrap()
            .unwrap();
        let pg = store::postgres::PostgresDb::application().await.unwrap();

        test_support::hide_table(&pg, "person_project_role").await;
        assert!(store::client_portal_read::client_contact(&db, &project)
            .await
            .is_err());
        assert!(matches!(
            super::client_can_open(&db, contact.person_id, contact.role, project.id).await,
            Err(api::ApiError::Db(_))
        ));
        test_support::restore_table(&pg, "person_project_role").await;

        test_support::hide_table(&pg, "person").await;
        assert!(store::client_portal_read::client_contact(&db, &project)
            .await
            .is_err());
        test_support::restore_table(&pg, "person").await;

        let state = crate::expense_forms::tests::api_state(db).await;
        let app = api::routes().with_state(state);
        let readiness = format!(
            "/app/api/projects/portal-readiness?project={}",
            project.code
        );
        assert_eq!(
            portal_request(&app, &readiness, &lawyer).await.0,
            StatusCode::OK
        );
        test_support::hide_table(&pg, "answer").await;
        assert_eq!(
            portal_request(&app, &readiness, &lawyer).await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        test_support::restore_table(&pg, "answer").await;
    })
    .await;
}
