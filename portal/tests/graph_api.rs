//! The read-only relationship-graph doors, through the full router and the
//! embedded Rego policy. The AGE-backed neighborhood content itself is proven
//! against a real graph in `store/src/postgres_graph_views_tests.rs`; here the
//! router contract is what's under test: lawyer tier at admission, the
//! server-side depth cap, the non-disclosing 404 for anything out of scope,
//! and the 503 contract when no PostgreSQL graph is configured.

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use portal::session::SessionStore;
use store::firms::FirmMembership;
use store::persons::{NewPerson, Role};
use tower::ServiceExt;
use uuid::Uuid;

/// A router with the embedded policy, as every `/app/api` door sees it.
async fn graph_app(db: store::application_store::ApplicationStore) -> axum::Router {
    let mut state = portal::test_support::app_state(db).await;
    state.policy = portal::policy::PolicyClient::embedded().expect("embedded policy compiles");
    portal::router(state)
}

/// A lawyer-tier bearer token for `person_id`.
fn bearer(person_id: Uuid, role: Role) -> String {
    let mut session = portal::SessionData::fresh("graph-actor", role);
    session.person_id = Some(person_id);
    format!(
        "Bearer {}",
        SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session)
    )
}

async fn get(app: &axum::Router, path: &str, bearer: &str) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header(header::AUTHORIZATION, bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

async fn lawyer(
    db: &store::application_store::ApplicationStore,
    name: &str,
) -> store::persons::Person {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    store::persons::create(db, &NewPerson::with_role(name, &email, Role::Lawyer))
        .await
        .unwrap()
}

async fn admin(
    db: &store::application_store::ApplicationStore,
    name: &str,
) -> store::persons::Person {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    store::persons::create(db, &NewPerson::with_role(name, &email, Role::Admin))
        .await
        .unwrap()
}

async fn seed_firm(
    db: &store::application_store::ApplicationStore,
    name: &str,
    admin_dri: Uuid,
) -> store::firms::Firm {
    store::firms::create(
        db,
        &store::firms::NewFirm {
            name: name.to_string(),
            status: "active".into(),
            entity_id: store::test_support::seed_entity(db).await,
            admin_dri_person_id: admin_dri,
        },
    )
    .await
    .unwrap()
}

async fn seed_matter(db: &store::application_store::ApplicationStore, code: &str) -> Uuid {
    store::test_support::seed_compiled_brands_postgres(db).await;
    store::projects::create(
        db,
        &store::projects::NewProject {
            code: code.into(),
            name: code.to_string(),
            status: "open".into(),
            entity_id: store::test_support::seed_entity(db).await,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .id
}

#[tokio::test]
async fn graph_depth_above_the_ceiling_is_a_client_error() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let lawyer = lawyer(&db, "Depth Lawyer").await;
        let app = graph_app(db).await;
        let bearer = bearer(lawyer.id, Role::Lawyer);
        let seed = Uuid::now_v7();

        // The cap is enforced before any store read: even an out-of-scope seed
        // gets the validation error, never a tenancy signal.
        for (query, expected) in [
            ("?depth=4", "depth_out_of_range"),
            ("?depth=0", "depth_out_of_range"),
            ("?depth=abc", "invalid_depth"),
            ("?depth=", "invalid_depth"),
        ] {
            let (status, body) = get(
                &app,
                &format!("/app/api/graph/project/{seed}{query}"),
                &bearer,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body:?}");
            assert_eq!(body["error"], expected, "{query}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_matter_outside_the_callers_scope_is_a_bare_404() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let outsider = lawyer(&db, "Outsider Lawyer").await;
        let matter = seed_matter(&db, "outgraph").await;
        let app = graph_app(db).await;
        let bearer = bearer(outsider.id, Role::Lawyer);

        let (status, body) = get(&app, &format!("/app/api/graph/project/{matter}"), &bearer).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
        assert_eq!(body["error"], "not_found");
    })
    .await;
}

#[tokio::test]
async fn reference_changes_require_firm_side_project_participation() {
    use store::project_references::{reference, Party};

    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let insider = lawyer(&db, "Reference Lawyer").await;
        let outsider = lawyer(&db, "Unrelated Lawyer").await;
        let (firm, _) =
            store::test_support::seed_firm_with_new_brand(&db, "reference-synthetic").await;
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Reference").await;
        store::projects::add_participation(&db, project.id, insider.id, "lawyer")
            .await
            .unwrap();
        let party = store::test_support::seed_entity(&db).await;
        reference(&db, project.id, Party::entity(party), "counterparty_entity")
            .await
            .unwrap();
        let app = graph_app(db).await;
        let path = format!("/app/api/projects/{}/references", project.id);
        let body = serde_json::json!({
            "party": {"kind": "entity", "id": party},
            "reason": "counterparty_entity",
            "change": {"operation": "remove"},
        });

        for (person, expected) in [
            (outsider.id, StatusCode::NOT_FOUND),
            (insider.id, StatusCode::OK),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::patch(&path)
                        .header(header::AUTHORIZATION, bearer(person, Role::Lawyer))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
        let (status, body) = get(&app, &path, &bearer(insider.id, Role::Lawyer)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, serde_json::json!([]));
    })
    .await;
}

#[tokio::test]
async fn a_firm_view_outside_the_callers_directory_is_a_bare_404() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        // The firm's admin DRI holds the membership; the caller holds none.
        let member = admin(&db, "Firm Member").await;
        let firm = seed_firm(&db, "Out of Reach Firm", member.id).await;
        let outsider = lawyer(&db, "Firm Outsider").await;
        let app = graph_app(db).await;
        let bearer = bearer(outsider.id, Role::Lawyer);

        let (status, body) = get(&app, &format!("/app/api/graph/firm/{}", firm.id), &bearer).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
        assert_eq!(body["error"], "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_lawyer_view_of_another_firms_person_is_a_bare_404() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let member = admin(&db, "Directed Admin").await;
        let target = lawyer(&db, "Directed Target").await;
        let firm = seed_firm(&db, "Directed Firm", member.id).await;
        store::firms::add_membership(
            &db,
            &store::firms::NewPersonFirmRole {
                person_id: target.id,
                firm_id: firm.id,
                membership: FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        // The caller belongs to a different firm with no directory reach into
        // the target's.
        let other_member = admin(&db, "Other Firm Admin").await;
        let other_firm = seed_firm(&db, "Other Firm", other_member.id).await;
        let caller = lawyer(&db, "Unrelated Caller").await;
        store::firms::add_membership(
            &db,
            &store::firms::NewPersonFirmRole {
                person_id: caller.id,
                firm_id: other_firm.id,
                membership: FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        let app = graph_app(db).await;
        let bearer = bearer(caller.id, Role::Lawyer);

        let (status, body) = get(
            &app,
            &format!("/app/api/graph/lawyer/{}", target.id),
            &bearer,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
        assert_eq!(body["error"], "not_found");
    })
    .await;
}

/// The 200 path needs a configured PostgreSQL graph; without one the door
/// reports 503 `graph_requires_postgresql` rather than an empty neighborhood.
async fn assert_view_or_unconfigured(app: &axum::Router, path: &str, bearer: &str) {
    let (status, body) = get(app, path, bearer).await;
    // No PostgreSQL configured: the honest answer is 503, not 404 — the
    // caller was authorized; the store just is not there.
    if store::postgres::PostgresDb::from_env().await.is_err() {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
        assert!(body.is_null());
    } else {
        assert!(status.is_success(), "{body:?}");
        assert!(body["nodes"].is_array(), "{body:?}");
        assert!(body["edges"].is_array(), "{body:?}");
    }
}

#[tokio::test]
async fn a_lawyer_reads_their_own_neighborhood() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let lawyer = lawyer(&db, "Self View Lawyer").await;
        let app = graph_app(db).await;
        let bearer = bearer(lawyer.id, Role::Lawyer);

        assert_view_or_unconfigured(
            &app,
            &format!("/app/api/graph/lawyer/{}", lawyer.id),
            &bearer,
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn a_directory_authorized_caller_reads_a_firm_view() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let admin = admin(&db, "Firm Admin").await;
        let firm = seed_firm(&db, "Readable Firm", admin.id).await;
        let app = graph_app(db).await;
        let bearer = bearer(admin.id, Role::Admin);

        assert_view_or_unconfigured(&app, &format!("/app/api/graph/firm/{}", firm.id), &bearer)
            .await;
    })
    .await;
}

#[tokio::test]
async fn an_unauthenticated_or_client_caller_is_refused_before_scope() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let matter = seed_matter(&db, "nograph").await;
        let client = store::persons::create(
            &db,
            &NewPerson::with_role("Graph Client", "graph-client@example.com", Role::Client),
        )
        .await
        .unwrap();
        let app = graph_app(db.clone()).await;

        let (status, body) = get(&app, &format!("/app/api/graph/project/{matter}"), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body:?}");

        let (status, body) = get(
            &app,
            &format!("/app/api/graph/project/{matter}"),
            &bearer(client.id, Role::Client),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body:?}");
    })
    .await;
}

/// A separate process guarantees no application PostgreSQL configuration or
/// inherited task-local pool, even when the parent runs the native fixtures.
#[tokio::test]
async fn unavailable_identity_store_refuses_graph_reads() {
    const CHILD: &str = "NAV_GRAPH_UNAVAILABLE_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "unavailable_identity_store_refuses_graph_reads",
            "--nocapture",
        ]);
        child.env(CHILD, "1");
        for key in [
            "NAVIGATOR_POSTGRES_HOST",
            "NAVIGATOR_POSTGRES_PORT",
            "NAVIGATOR_POSTGRES_USER",
            "NAVIGATOR_POSTGRES_PASSWORD",
            "NAVIGATOR_POSTGRES_DATABASE",
            "NAVIGATOR_POSTGRES_SSLMODE",
            "NAVIGATOR_POSTGRES_ROOT_CERT",
        ] {
            child.env_remove(key);
        }
        assert!(child.status().unwrap().success());
        return;
    }
    let actor = Uuid::now_v7();
    let app = graph_app(store::application_store::ApplicationStore::uninitialized()).await;
    let (status, body) = get(
        &app,
        &format!("/app/api/graph/lawyer/{actor}"),
        &bearer(actor, Role::Lawyer),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
    assert!(body.is_null());
}

async fn post(
    app: &axum::Router,
    path: &str,
    token: &str,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header(header::AUTHORIZATION, token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn mailbox_lawyer(
    db: &store::application_store::ApplicationStore,
    name: &str,
    brand: &str,
) -> (store::persons::Person, Uuid) {
    let person = lawyer(db, name).await;
    let (firm, _) = store::test_support::seed_firm_with_new_brand(db, brand).await;
    store::firms::add_membership(
        db,
        &store::firms::NewPersonFirmRole {
            person_id: person.id,
            firm_id: firm,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    (person, firm)
}

#[tokio::test]
async fn lawyer_asserted_secondary_email_resolves_without_changing_primary() {
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let primary = "primary@example.com";
        let secondary = "secondary@example.com";
        let contact = store::persons::create(
            &db,
            &NewPerson::with_role("Synthetic Contact", primary, Role::Client),
        )
        .await
        .unwrap();
        let (actor, firm) = mailbox_lawyer(&db, "Mailbox Lawyer", "mailbox-synthetic").await;
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Contact Project")
                .await;
        store::projects::add_participation(&db, project.id, contact.id, "client")
            .await
            .unwrap();
        store::projects::add_participation(&db, project.id, actor.id, "lawyer")
            .await
            .unwrap();

        let (stranger, _) =
            mailbox_lawyer(&db, "Unrelated Mailbox Lawyer", "other-mailbox-synthetic").await;
        let claimed_email = "taken@example.com";
        store::persons::create(&db, &NewPerson::new("Existing Contact", claimed_email))
            .await
            .unwrap();

        let app = graph_app(db.clone()).await;
        let token = bearer(actor.id, Role::Lawyer);
        let unrelated = bearer(stranger.id, Role::Lawyer);
        let add = format!("/app/api/people/{}/emails", contact.id);
        let lookup = "/app/api/people/resolve";
        let address = serde_json::json!({"email": secondary});
        assert_eq!(
            post(&app, &add, &unrelated, &address).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post(&app, lookup, &token, &address).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post(
                &app,
                &add,
                &token,
                &serde_json::json!({"email": claimed_email})
            )
            .await
            .0,
            StatusCode::CONFLICT
        );

        for _ in 0..2 {
            let (status, body) = post(&app, &add, &token, &address).await;
            assert_eq!(status, StatusCode::OK, "{body:?}");
            assert_eq!(body["email"], primary);
            assert_eq!(body["secondary_emails"], serde_json::json!([secondary]));
        }
        for email in [primary, "SECONDARY@example.com"] {
            let request = serde_json::json!({"email": email});
            let (status, body) = post(&app, lookup, &token, &request).await;
            assert_eq!(status, StatusCode::OK, "{body:?}");
            assert_eq!(body["id"], serde_json::json!(contact.id));
            assert_eq!(body["email"], primary);
            assert_eq!(
                post(&app, lookup, &unrelated, &request).await.0,
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(
            store::persons::find_by_id(&db, contact.id)
                .await
                .unwrap()
                .unwrap()
                .email,
            primary
        );
    })
    .await;
}

async fn seed_synthetic_entity(
    db: &store::application_store::ApplicationStore,
    name: &str,
) -> Uuid {
    let kind = store::entity_types::find_or_create(db, "Synthetic graph write entity")
        .await
        .unwrap();
    let jurisdiction = store::jurisdictions::find_or_create(
        db,
        &store::jurisdictions::NewJurisdiction::new("Synthetic graph write state", "SG", "state"),
    )
    .await
    .unwrap();
    store::entities::create(
        db,
        &store::entities::NewEntity {
            name: name.into(),
            entity_type_id: kind.id,
            jurisdiction_id: jurisdiction.id,
            phone: None,
            url: None,
            accounting_contact_id: None,
            firm_anchor_key: None,
        },
    )
    .await
    .unwrap()
    .id
}

struct GraphWriteFixture {
    actor: Uuid,
    firm: Uuid,
    other_firm: Uuid,
    homeless: Uuid,
    client: Uuid,
    analyst: Uuid,
    manager: Uuid,
    employer: Uuid,
    creditor: Uuid,
    project: Uuid,
    token: String,
    unrelated: String,
}

async fn seed_graph_write_fixture(
    db: &store::application_store::ApplicationStore,
) -> GraphWriteFixture {
    let (actor, firm) = mailbox_lawyer(db, "Graph Write Lawyer", "graph-write-a").await;
    let (stranger, other_firm) =
        mailbox_lawyer(db, "Unrelated Graph Lawyer", "graph-write-b").await;
    let homeless = lawyer(db, "No Firm Lawyer").await;
    let client = store::persons::create(
        db,
        &NewPerson::with_role("Synthetic Client", "gw-client@example.com", Role::Client),
    )
    .await
    .unwrap();
    let analyst = store::persons::create(
        db,
        &NewPerson::new("Synthetic Analyst", "gw-analyst@example.com"),
    )
    .await
    .unwrap();
    let manager = store::persons::create(
        db,
        &NewPerson::new("Synthetic Manager", "gw-manager@example.com"),
    )
    .await
    .unwrap();
    let employer = seed_synthetic_entity(db, "Synthetic Collection Agency LLC").await;
    let creditor = seed_synthetic_entity(db, "Synthetic Creditor Corp").await;
    let project =
        store::test_support::seed_project_on_firm(db, Some(firm), "Synthetic Graph Matter").await;
    store::projects::add_participation(db, project.id, actor.id, "lawyer")
        .await
        .unwrap();
    GraphWriteFixture {
        actor: actor.id,
        firm,
        other_firm,
        homeless: homeless.id,
        client: client.id,
        analyst: analyst.id,
        manager: manager.id,
        employer,
        creditor,
        project: project.id,
        token: bearer(actor.id, Role::Lawyer),
        unrelated: bearer(stranger.id, Role::Lawyer),
    }
}

async fn assert_valid_edge_and_role_writes(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    f: &GraphWriteFixture,
) {
    let edges_url = "/app/api/graph/relationships";
    let roles_url = "/app/api/graph/entity-roles";
    let employs_req = Uuid::now_v7();
    let employs_body = serde_json::json!({
        "request_id": employs_req, "from": "entity", "from_id": f.employer, "to": "person",
        "to_id": f.analyst, "kind": "employs", "project_id": f.project, "detail": "  verified employment  "
    });
    let (status, first) = post(app, edges_url, &f.token, &employs_body).await;
    assert_eq!(status, StatusCode::CREATED, "{first:?}");
    assert_eq!(first["id"], serde_json::json!(employs_req));
    assert_eq!(first["kind"], "employs");
    assert_eq!(first["source_kind"], "manual");
    assert_eq!(first["confidence_pct"], 100);
    assert_eq!(first["detail"], "verified employment");

    // Retrying with the same request_id and payload is idempotent; reusing it for another edge is 409.
    let (status, retried) = post(app, edges_url, &f.token, &employs_body).await;
    assert_eq!(status, StatusCode::CREATED, "{retried:?}");
    assert_eq!(retried["inserted_at"], first["inserted_at"]);
    let (status, conflict) = post(
        app,
        edges_url,
        &f.token,
        &serde_json::json!({
            "request_id": employs_req, "from": "entity", "from_id": f.employer,
            "to": "entity", "to_id": f.creditor, "kind": "agent_of", "project_id": f.project
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict:?}");
    assert_eq!(conflict["error"], "relationship_request_conflict");

    let (status, body) = post(
        app,
        edges_url,
        &f.token,
        &serde_json::json!({
            "request_id": Uuid::now_v7(), "from": "entity", "from_id": f.employer,
            "to": "entity", "to_id": f.creditor, "kind": "agent_of", "detail": "   "
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["kind"], "agent_of");
    assert!(body["detail"].is_null());

    for payload in [
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "person", "from_id": f.analyst, "to": "person", "to_id": f.manager, "kind": "reports_to", "firm_id": f.firm}),
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "person", "from_id": f.manager, "to": "entity", "to_id": f.employer, "kind": "of_counsel_to", "firm_id": f.firm}),
    ] {
        assert_eq!(
            post(app, edges_url, &f.token, &payload).await.0,
            StatusCode::CREATED
        );
    }

    let role_body = serde_json::json!({
        "person_id": f.manager, "entity_id": f.creditor, "role": "officer", "project_id": f.project
    });
    for _ in 0..2 {
        let (status, body) = post(app, roles_url, &f.token, &role_body).await;
        assert_eq!(status, StatusCode::CREATED, "{body:?}");
        assert_eq!(body["person_id"], serde_json::json!(f.manager));
        assert_eq!(body["entity_id"], serde_json::json!(f.creditor));
        assert_eq!(body["role"], "officer");
    }

    // An unattributed (NULL firm_id) role is left unchanged and returns the same 409 as another Firm's role.
    store::entity_roles::grant(db, f.analyst, f.creditor, "member")
        .await
        .unwrap();
    let (status, unattributed_conflict) = post(
        app,
        roles_url,
        &f.token,
        &serde_json::json!({"person_id": f.analyst, "entity_id": f.creditor, "role": "member", "firm_id": f.firm}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{unattributed_conflict:?}");
    assert_eq!(unattributed_conflict["error"], "entity_role_conflict");
    assert_eq!(
        store::entity_roles::for_firms(&[f.firm])
            .await
            .unwrap()
            .len(),
        1
    );

    // A role held by another Firm returns the identical 409 without revealing the other Firm or overwriting it.
    let (status, body) = post(
        app,
        roles_url,
        &f.unrelated,
        &serde_json::json!({"person_id": f.manager, "entity_id": f.creditor, "role": "officer", "firm_id": f.other_firm}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body:?}");
    assert_eq!(body, unattributed_conflict);
    assert!(!body.to_string().contains(&f.firm.to_string()));
    assert!(store::entity_roles::for_firms(&[f.other_firm])
        .await
        .unwrap()
        .is_empty());
}

async fn assert_validation_and_missing_id_rejection(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    f: &GraphWriteFixture,
) {
    let edges_url = "/app/api/graph/relationships";
    let roles_url = "/app/api/graph/entity-roles";
    for bad_kind in ["officer", "manages", "unknown"] {
        let (status, body) = post(
            app,
            edges_url,
            &f.token,
            &serde_json::json!({"request_id": Uuid::now_v7(), "from": "entity", "from_id": f.employer, "to": "person", "to_id": f.analyst, "kind": bad_kind}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_kind}: {body:?}");
        assert_eq!(body["error"], "invalid_relationship_kind");
    }
    for bad_endpoints in [
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "person", "from_id": f.analyst, "to": "entity", "to_id": f.employer, "kind": "employs"}),
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "entity", "from_id": f.employer, "to": "person", "to_id": f.analyst, "kind": "reports_to"}),
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "person", "from_id": f.analyst, "to": "person", "to_id": f.manager, "kind": "of_counsel_to"}),
        serde_json::json!({"request_id": Uuid::now_v7(), "from": "person", "from_id": f.analyst, "to": "person", "to_id": f.analyst, "kind": "related_party"}),
    ] {
        let (status, body) = post(app, edges_url, &f.token, &bad_endpoints).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(body["error"], "invalid_relationship_endpoints");
    }
    let (status, body) = post(
        app,
        edges_url,
        &f.token,
        &serde_json::json!({"request_id": Uuid::now_v7(), "from": "entity", "from_id": f.employer, "to": "person", "to_id": f.analyst, "kind": "employs", "detail": "x".repeat(8193)}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(body["error"], "invalid_relationship_detail");

    for bad_role in ["employs", "manages", "unknown"] {
        let (status, body) = post(
            app,
            roles_url,
            &f.token,
            &serde_json::json!({"person_id": f.manager, "entity_id": f.creditor, "role": bad_role}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_role}: {body:?}");
        assert_eq!(body["error"], "invalid_entity_role");
    }

    let entities_before = store::entities::all(db).await.unwrap().len();
    let missing = Uuid::now_v7();
    assert_eq!(
        post(
            app,
            edges_url,
            &f.token,
            &serde_json::json!({"request_id": Uuid::now_v7(), "from": "entity", "from_id": missing, "to": "person", "to_id": f.analyst, "kind": "employs"}),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(
            app,
            roles_url,
            &f.token,
            &serde_json::json!({"person_id": missing, "entity_id": f.creditor, "role": "officer"}),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert!(store::persons::find_by_id(db, missing)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store::entities::all(db).await.unwrap().len(),
        entities_before
    );
}

async fn assert_scope_and_auth_boundaries(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    f: &GraphWriteFixture,
) {
    let edges_url = "/app/api/graph/relationships";
    let roles_url = "/app/api/graph/entity-roles";
    let role_body = serde_json::json!({
        "person_id": f.manager, "entity_id": f.creditor, "role": "officer", "project_id": f.project
    });
    assert_eq!(
        post(app, roles_url, "", &role_body).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(app, roles_url, &bearer(f.client, Role::Client), &role_body)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(app, roles_url, &f.unrelated, &role_body).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(
            app,
            roles_url,
            &f.token,
            &serde_json::json!({"person_id": f.manager, "entity_id": f.creditor, "role": "officer", "firm_id": f.other_firm}),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = post(
        app,
        roles_url,
        &f.token,
        &serde_json::json!({"person_id": f.manager, "entity_id": f.creditor, "role": "officer", "project_id": f.project, "firm_id": f.other_firm}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(body["error"], "invalid_relationship_scope");
    assert_eq!(
        post(
            app,
            roles_url,
            &bearer(f.homeless, Role::Lawyer),
            &serde_json::json!({"person_id": f.manager, "entity_id": f.creditor, "role": "officer"}),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    store::firms::add_membership(
        db,
        &store::firms::NewPersonFirmRole {
            person_id: f.actor,
            firm_id: f.other_firm,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    let (status, body) = post(
        app,
        edges_url,
        &f.token,
        &serde_json::json!({"request_id": Uuid::now_v7(), "from": "entity", "from_id": f.employer, "to": "person", "to_id": f.analyst, "kind": "employs"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(body["error"], "ambiguous_firm");
}

#[tokio::test]
async fn explicit_relationship_edge_and_entity_role_writes_land_attributed_and_enforce_boundaries()
{
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let fixture = seed_graph_write_fixture(&db).await;
        let app = graph_app(db.clone()).await;
        assert_valid_edge_and_role_writes(&app, &db, &fixture).await;
        assert_validation_and_missing_id_rejection(&app, &db, &fixture).await;
        assert_scope_and_auth_boundaries(&app, &db, &fixture).await;
    })
    .await;
}
