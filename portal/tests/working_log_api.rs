//! Mounted Working Log API operations with embedded authorization and PostgreSQL backing.

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    Router,
};
use portal::{
    session::{DocumentScope, SessionScope, SessionSource, SessionStore},
    SessionData,
};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    firms::{FirmMembership, NewPersonFirmRole},
    persons::{NewPerson, Role},
    projects::Project,
    test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres},
};
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    app: Router,
    db: ApplicationStore,
    project: Project,
    other_project: Project,
    firm: Uuid,
    lawyer: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = seed_firm_with_new_brand(&db, "synthetic-working-log").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic working log").await;
        let other_project =
            seed_project_on_firm(&db, Some(firm), "Synthetic other working log").await;
        let lawyer = make_person(&db, "working-log-lawyer", Role::Lawyer).await;
        add_lawyer(&db, lawyer, firm).await;
        store::projects::add_participation(&db, project.id, lawyer, "lawyer")
            .await
            .unwrap();
        store::projects::add_participation(&db, other_project.id, lawyer, "lawyer")
            .await
            .unwrap();
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.policy = portal::policy::PolicyClient::embedded().unwrap();
        Self {
            db,
            app: portal::router(state),
            project,
            other_project,
            firm,
            lawyer,
        }
    }

    async fn send(
        &self,
        method: Method,
        uri: String,
        actor: Option<&SessionData>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(actor) = actor {
            let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(actor);
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = match body {
            Some(payload) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn log_uri(&self, project_id: Uuid, query: &str) -> String {
        format!("/app/api/projects/{project_id}/working-log{query}")
    }
}

async fn make_person(db: &ApplicationStore, label: &str, role: Role) -> Uuid {
    store::persons::create(
        db,
        &NewPerson::with_role(
            "Synthetic participant",
            format!("{label}@example.test"),
            role,
        ),
    )
    .await
    .unwrap()
    .id
}

async fn add_lawyer(db: &ApplicationStore, person: Uuid, firm: Uuid) {
    store::firms::add_membership(
        db,
        &NewPersonFirmRole {
            person_id: person,
            firm_id: firm,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
}

fn session(person: Option<Uuid>, role: Role) -> SessionData {
    let mut session = SessionData::fresh("synthetic-working-log", role);
    session.person_id = person;
    session.source = SessionSource::Cli;
    session
}

#[tokio::test]
async fn working_log_is_firm_internal_privileged_newest_first_and_append_only() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let (other_firm, _) = seed_firm_with_new_brand(&f.db, "other-working-log-firm").await;
        let other_firm_lawyer = make_person(&f.db, "other-firm-lawyer", Role::Lawyer).await;
        add_lawyer(&f.db, other_firm_lawyer, other_firm).await;
        store::projects::add_participation(&f.db, f.project.id, other_firm_lawyer, "lawyer")
            .await
            .unwrap();
        let unassigned = make_person(&f.db, "unassigned-lawyer", Role::Lawyer).await;
        add_lawyer(&f.db, unassigned, f.firm).await;
        let client = make_person(&f.db, "working-log-client", Role::Client).await;
        store::projects::add_participation(&f.db, f.project.id, client, "client")
            .await
            .unwrap();

        // Unauthenticated requests are rejected.
        assert_eq!(
            f.send(Method::GET, f.log_uri(f.project.id, ""), None, None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            f.send(
                Method::POST,
                f.log_uri(f.project.id, ""),
                None,
                Some(json!({ "body": "unauthenticated" })),
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        // Unauthorized callers never read or write entries.
        let mut ci = session(Some(f.lawyer), Role::Lawyer);
        ci.source = SessionSource::Ci;
        ci.scope = Some(SessionScope::Document(DocumentScope {
            project_id: f.project.id,
            project_code: f.project.code.clone(),
        }));
        for (label, actor, expected_get, expected_post) in [
            (
                "no-person-id",
                session(None, Role::Lawyer),
                StatusCode::UNAUTHORIZED,
                StatusCode::UNAUTHORIZED,
            ),
            (
                "other-firm-lawyer",
                session(Some(other_firm_lawyer), Role::Lawyer),
                StatusCode::NOT_FOUND,
                StatusCode::NOT_FOUND,
            ),
            (
                "unassigned-lawyer",
                session(Some(unassigned), Role::Lawyer),
                StatusCode::NOT_FOUND,
                StatusCode::NOT_FOUND,
            ),
            (
                "client",
                session(Some(client), Role::Client),
                StatusCode::NOT_FOUND,
                StatusCode::FORBIDDEN,
            ),
            ("ci", ci, StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
        ] {
            let (get_status, get_body) = f
                .send(Method::GET, f.log_uri(f.project.id, ""), Some(&actor), None)
                .await;
            assert_eq!(get_status, expected_get, "{label} GET: {get_body}");
            let (post_status, post_body) = f
                .send(
                    Method::POST,
                    f.log_uri(f.project.id, ""),
                    Some(&actor),
                    Some(json!({ "body": "privileged session log" })),
                )
                .await;
            assert_eq!(post_status, expected_post, "{label} POST: {post_body}");
        }

        let lawyer = session(Some(f.lawyer), Role::Lawyer);

        // Empty at start; invalid inputs return 400.
        let (status, body) = f
            .send(
                Method::GET,
                f.log_uri(f.project.id, ""),
                Some(&lawyer),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!([]));

        let (status, _) = f
            .send(
                Method::POST,
                f.log_uri(f.project.id, ""),
                Some(&lawyer),
                Some(json!({ "body": "   " })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _) = f
            .send(
                Method::GET,
                f.log_uri(f.project.id, "?last=0"),
                Some(&lawyer),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Prepend two entries on this Project and one on another Project.
        let (status, first) = f
            .send(
                Method::POST,
                f.log_uri(f.project.id, ""),
                Some(&lawyer),
                Some(json!({ "body": "Session 1: reviewed discovery timeline." })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let first_id = first["id"].as_str().unwrap().to_string();
        assert_eq!(first["project_id"], f.project.id.to_string());
        assert_eq!(first["author_person_id"], f.lawyer.to_string());

        let (status, _) = f
            .send(
                Method::POST,
                f.log_uri(f.other_project.id, ""),
                Some(&lawyer),
                Some(json!({ "body": "Other Project entry must stay isolated." })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, second) = f
            .send(
                Method::POST,
                f.log_uri(f.project.id, ""),
                Some(&lawyer),
                Some(json!({ "body": "Session 2: lawyer approved filing strategy." })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let second_id = second["id"].as_str().unwrap().to_string();

        // Reads return newest first and honor `?last=N`.
        let (status, all_val) = f
            .send(
                Method::GET,
                f.log_uri(f.project.id, ""),
                Some(&lawyer),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let all = all_val.as_array().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["id"], second_id);
        assert_eq!(all[1]["id"], first_id);

        let (status, top_val) = f
            .send(
                Method::GET,
                f.log_uri(f.project.id, "?last=1"),
                Some(&lawyer),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let top = top_val.as_array().unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0]["id"], second_id);

        // No edit or delete path exists on the API.
        for (method, uri) in [
            (Method::PUT, f.log_uri(f.project.id, "")),
            (Method::PATCH, f.log_uri(f.project.id, "")),
            (Method::DELETE, f.log_uri(f.project.id, "")),
            (
                Method::PATCH,
                f.log_uri(f.project.id, &format!("/{first_id}")),
            ),
            (
                Method::DELETE,
                f.log_uri(f.project.id, &format!("/{first_id}")),
            ),
        ] {
            let (status, _) = f.send(method, uri, Some(&lawyer), None).await;
            assert!(
                matches!(
                    status,
                    StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                ),
                "expected 403, 404, or 405 for mutation attempt, got {status}"
            );
        }
    })
    .await;
}
