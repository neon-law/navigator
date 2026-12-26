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
