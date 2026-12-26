#![allow(clippy::doc_markdown)]
//! `/app/mcp` reads answer through the caller's own lens.
//!
//! Two things had to be true for that, and this drives the composed
//! router rather than either one alone, because either one alone is
//! silently useless:
//!
//! 1. `/app/mcp` has to resolve the `navigator` CLI's own credential — the
//!    HMAC-signed `SessionData` blob `cli_auth` mints — so there is an
//!    identity to scope by. The A2A rpc route already carried
//!    `inject_bearer_session`; `/app/mcp` did not, so `inject_principal`
//!    found no session to read an email from and every read answered as
//!    the deployment.
//! 2. `list_projects` has to scope on that identity: participation
//!    for a firm or client participant, the oversight directory for an
//!    owner or admin.
//!
//! A regression in the layer looks exactly like a regression in the
//! scope — an unscoped list — so the assertions are on what came back,
//! not on the hand-offs.
//!
//! What this fixture cannot show is the endpoint's Rego gate:
//! `test_support::app_state` disables auth and policy enforcement so
//! handler tests can address handlers. That gate is the outer refusal and
//! its matrix lives in `navigator_test.rego`. Everything asserted below
//! therefore holds *with the gate switched off* — which is the stronger
//! claim for a read scope, since a misconfigured policy must not turn a
//! participant into someone who sees every matter.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use portal::{AppState, SessionData, SessionStore};
use serde_json::{json, Value};
use store::persons::Role;
use tower::ServiceExt;
use uuid::Uuid;

const KEY: &[u8] = b"mcp-read-scope-test-key-0123456789";

async fn build_app() -> (axum::Router, store::application_store::ApplicationStore) {
    let application_store = store::application_store::ApplicationStore::uninitialized();
    store::test_support::seed_firm_with_new_brand(&application_store, "neon").await;
    let state = AppState {
        sessions: SessionStore::new(KEY),
        ..portal::test_support::app_state(application_store.clone()).await
    };
    (
        portal::test_support::on_neon_host(server::neon_router(
            state,
            std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
        )),
        application_store,
    )
}

/// Mint the credential `site login` writes to `~/.navigator.json`, and
/// the `persons` row the read resolves it against.
async fn cli_bearer(
    application_store: &store::application_store::ApplicationStore,
    email: &str,
    role: Role,
) -> (String, Uuid) {
    let person = store::persons::create(
        application_store,
        &store::persons::NewPerson::with_role(email, email, role),
    )
    .await
    .unwrap();
    store::mcp_authorization_codes::set_access(person.id, true)
        .await
        .unwrap();
    let mut session = SessionData::fresh(email, role);
    session.person_id = Some(person.id);
    session.email = Some(email.to_string());
    session.source = portal::SessionSource::Cli;
    (
        format!("Bearer {}", SessionStore::new(KEY).encode(&session)),
        person.id,
    )
}

async fn seed_matter(
    application_store: &store::application_store::ApplicationStore,
    name: &str,
) -> Uuid {
    let entity_id = store::test_support::seed_entity_with_parents(application_store).await;
    store::projects::create(
        application_store,
        &store::projects::NewProject {
            code: format!("m-{}", Uuid::now_v7().simple()),
            name: name.into(),
            status: "open".into(),
            entity_id,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id
}

async fn put_on_matter(
    application_store: &store::application_store::ApplicationStore,
    person_id: Uuid,
    project_id: Uuid,
    dri: store::participation::DriRequest,
) {
    store::participation::add_participant(
        application_store,
        &store::participation::AddParticipantCommand {
            project_id,
            person_id,
            dri,
            actor: store::participation::DriActor::System,
        },
    )
    .await
    .unwrap();
}

/// Call `list_projects` over `/app/mcp` and return `structuredContent`.
async fn list_projects(app: &axum::Router, bearer: &str) -> Value {
    list_projects_with_args(app, bearer, json!({})).await
}

async fn list_projects_with_args(app: &axum::Router, bearer: &str, arguments: Value) -> Value {
    list_projects_at(app, "/app/mcp", bearer, arguments).await
}

async fn list_projects_at(app: &axum::Router, path: &str, bearer: &str, arguments: Value) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "list_projects", "arguments": arguments }
    });
    let builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", bearer);
    let resp = app
        .clone()
        .oneshot(
            builder
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "a resolved CLI bearer must not be redirected or refused at the transport"
    );
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        envelope.get("error").is_none(),
        "unexpected JSON-RPC error: {envelope}"
    );
    envelope["result"]["structuredContent"].clone()
}

fn names(content: &Value) -> Vec<String> {
    content["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_lawyer_lists_the_matter_they_are_on_and_not_the_one_they_are_not() {
    store::test_support::with_postgres(async {
        let (app, application_store) = build_app().await;
        let theirs = seed_matter(&application_store, "Matter A").await;
        seed_matter(&application_store, "Matter B").await;
        let (bearer, person_id) =
            cli_bearer(&application_store, "lawyer@neonlaw.com", Role::Lawyer).await;
        put_on_matter(
            &application_store,
            person_id,
            theirs,
            store::participation::DriRequest::Unchanged,
        )
        .await;

        let content = list_projects(&app, &bearer).await;
        assert_eq!(content["lens"], "membership");
        assert_eq!(names(&content), vec!["Matter A"], "got: {content}");
    })
    .await;
}

#[tokio::test]
async fn directory_lists_all_projects_for_owners_and_only_their_firm_for_admins() {
    for role in [Role::Owner, Role::Admin] {
        store::test_support::with_postgres(async {
            let (app, application_store) = build_app().await;
            let firm = store::firms::firm_id_for_brand_key(&application_store, "neon")
                .await
                .unwrap()
                .unwrap();
            let assigned = store::test_support::seed_project_on_firm(
                &application_store,
                Some(firm),
                "Matter A",
            )
            .await
            .id;
            let (other_firm, _) =
                store::test_support::seed_firm_with_new_brand(&application_store, "other").await;
            store::test_support::seed_project_on_firm(
                &application_store,
                Some(other_firm),
                "Matter B",
            )
            .await;
            // A lawyer accountable for one matter, so the directory has a DRI
            // to report and an unassigned matter to report as such.
            let (_, dri_id) = cli_bearer(&application_store, "dri@neonlaw.com", Role::Lawyer).await;
            put_on_matter(
                &application_store,
                dri_id,
                assigned,
                store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
            )
            .await;
            // The oversight caller holds no participation row at all.
            let (bearer, overseer) =
                cli_bearer(&application_store, "overseer@neonlaw.com", role).await;
            if role == Role::Admin {
                store::test_support::grant_project_firm_admin(
                    &application_store,
                    assigned,
                    overseer,
                )
                .await;
            }

            let content = list_projects(&app, &bearer).await;
            assert_eq!(content["lens"], "directory", "{role:?}: {content}");
            let mut listed = names(&content);
            listed.sort();
            let expected = if role == Role::Owner {
                vec!["Matter A", "Matter B"]
            } else {
                vec!["Matter A"]
            };
            assert_eq!(listed, expected, "{role:?}");

            let rows = content["projects"].as_array().unwrap();
            let a = rows.iter().find(|p| p["name"] == "Matter A").unwrap();
            assert_eq!(a["lawyer_dris"][0], "dri@neonlaw.com", "{role:?}");
            assert!(a["code"].is_string(), "{role:?}: the handle is the code");
            // Oversight is not membership: the lens carries no handle a
            // contents read could take.
            assert!(a["id"].is_null(), "{role:?}: no id on the directory lens");
            if role == Role::Owner {
                let b = rows.iter().find(|p| p["name"] == "Matter B").unwrap();
                assert_eq!(b["lawyer_dris"].as_array().unwrap().len(), 0, "{role:?}");
            }

            let args = json!({ "participating_only": true });
            let empty = list_projects_with_args(&app, &bearer, args.clone()).await;
            assert_eq!(empty["lens"], "membership");
            assert!(names(&empty).is_empty());
            put_on_matter(
                &application_store,
                overseer,
                assigned,
                store::participation::DriRequest::Unchanged,
            )
            .await;
            let choices = list_projects_with_args(&app, &bearer, args).await;
            assert_eq!(names(&choices), vec!["Matter A"]);
            assert_eq!(choices["projects"][0]["id"], assigned.to_string());
        })
        .await;
    }
}

#[tokio::test]
async fn a_client_lists_only_their_own_matter() {
    store::test_support::with_postgres(async {
        let (app, application_store) = build_app().await;
        let theirs = seed_matter(&application_store, "Their Matter").await;
        let other = seed_matter(&application_store, "Someone Else").await;
        let (bearer, client_id) =
            cli_bearer(&application_store, "client@example.com", Role::Client).await;
        put_on_matter(
            &application_store,
            client_id,
            theirs,
            store::participation::DriRequest::Unchanged,
        )
        .await;
        let (_, lawyer_id) =
            cli_bearer(&application_store, "lawyer@neonlaw.com", Role::Lawyer).await;
        put_on_matter(
            &application_store,
            lawyer_id,
            other,
            store::participation::DriRequest::Unchanged,
        )
        .await;

        let content = list_projects_at(&app, "/portal/mcp", &bearer, json!({})).await;
        assert_eq!(names(&content), vec!["Their Matter"], "got: {content}");
    })
    .await;
}

#[tokio::test]
async fn an_authenticated_stranger_is_refused_before_project_lookup() {
    store::test_support::with_postgres(async {
        // Sign-in does not create a Person. A signed session whose email has
        // no row is the caller who must reach no matter — fail-closed, with
        // no privileged exception.
        let (app, application_store) = build_app().await;
        seed_matter(&application_store, "Matter A").await;
        let mut session = SessionData::fresh("stranger@example.com", Role::Lawyer);
        session.email = Some("stranger@example.com".to_string());
        session.source = portal::SessionSource::Cli;
        let bearer = format!("Bearer {}", SessionStore::new(KEY).encode(&session));

        let response = app
            .oneshot(
                Request::post("/app/mcp")
                    .header("authorization", bearer)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    })
    .await;
}
