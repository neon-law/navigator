//! Exercise the PostgreSQL Firm boundary at the mounted Project routes.

use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use http_body_util::BodyExt;
use portal::SessionData;
use serde_json::{json, Value};
use store::{application_store::ApplicationStore, persons::Role, postgres::PostgresDb};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

const LOCAL: &str = "scope-local";
const FOREIGN: &str = "scope-foreign";
const UNOWNED: &str = "scope-unowned";

#[tokio::test]
async fn admin_project_access_follows_current_firm_membership() {
    const CHILD: &str = "NAVIGATOR_ADMIN_PROJECT_SCOPE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let pg = PostgresDb::application().await.unwrap();
        let current: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert_eq!(current, std::env::var("NAVIGATOR_POSTGRES_USER").unwrap());
        walk().await;
        return;
    }

    let forge = MockServer::start().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/repos/synthetic-firm/scope-local"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": LOCAL,
            "html_url": "https://forge.example.test/synthetic-firm/scope-local",
            "private": true,
        })))
        .expect(1)
        .mount(&forge)
        .await;

    store::test_support::with_postgres(run_mounted_regression(CHILD, &forge)).await;
    let calls = forge.received_requests().await.unwrap();
    assert_eq!(
        calls.len(),
        1,
        "only the admitted same-Firm retry calls the forge"
    );
}

async fn run_mounted_regression(child_marker: &str, forge: &MockServer) {
    let admin = PostgresDb::application().await.unwrap();
    let login = format!("navigator_app_test_{}", Uuid::now_v7().simple());
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(admin.pool())
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {login} LOGIN PASSWORD 'synthetic' NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
         GRANT CONNECT ON DATABASE \"{database}\" TO {login};
         GRANT USAGE ON SCHEMA public TO {login};
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {login};
         SELECT protect_database_origin_runtime('{login}'::regrole);"
    )))
    .execute(admin.pool())
    .await
    .unwrap();

    // Dioxus renders in separate tasks, so the application login must be
    // available through the process configuration as well as the route.
    let status = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "admin_project_access_follows_current_firm_membership",
            "--nocapture",
        ])
        .env(child_marker, "1")
        .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
        .env(
            "NAVIGATOR_POSTGRES_PORT",
            store::test_support::postgres_test_port().to_string(),
        )
        .env("NAVIGATOR_POSTGRES_DATABASE", database)
        .env("NAVIGATOR_POSTGRES_USER", &login)
        .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
        .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
        .env_remove("NAVIGATOR_POSTGRES_ROOT_CERT")
        .env("NAVIGATOR_FORGE_BACKEND", "github")
        .env("NAVIGATOR_GCP_PROJECT_ID", "synthetic-test")
        .env("NAVIGATOR_GIT_HOST", "forge.example.test")
        .env("NAVIGATOR_GITHUB_ORG", "synthetic-firm")
        .env("NAVIGATOR_GITHUB_TOKEN", "synthetic")
        .env("NAVIGATOR_GITHUB_API_BASE", forge.uri())
        .env_remove("NAVIGATOR_GITHUB_APP_ID")
        .env_remove("NAVIGATOR_GITHUB_INSTALLATION_ID")
        .env_remove("NAVIGATOR_GITHUB_APP_PRIVATE_KEY")
        .env_remove("NAVIGATOR_DRIVE_NEON_LAW_PROJECTS_DRIVE_ID")
        .status()
        .await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP OWNED BY {login}; DROP ROLE {login};"
    )))
    .execute(admin.pool())
    .await
    .unwrap();
    assert!(status.unwrap().success());
}

struct Projects {
    firm: Uuid,
    foreign_firm: Uuid,
    local: Uuid,
    foreign: Uuid,
    unowned: Uuid,
    admin: Uuid,
}

async fn seed(pg: &PostgresDb) -> Projects {
    let entity: Uuid = sqlx::query_scalar(
        "WITH jurisdiction AS (INSERT INTO jurisdiction(name) VALUES ('Synthetic Jurisdiction') RETURNING id),
              kind AS (INSERT INTO entity_type(name) VALUES ('Synthetic Entity Type') RETURNING id)
         INSERT INTO entity(name, entity_type_id, jurisdiction_id)
         SELECT 'Synthetic Entity', kind.id, jurisdiction.id FROM kind, jurisdiction RETURNING id",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let firms: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO firm(name, slug, status, entity_id) VALUES
            ('Synthetic Local Firm', 'synthetic-local-firm', 'active', $1),
            ('Synthetic Foreign Firm', 'synthetic-foreign-firm', 'active', NULL) RETURNING id",
    )
    .bind(entity)
    .fetch_all(pg.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO brand(brand_key, name) VALUES ('neon', 'Synthetic Brand'), ('foreign-brand', 'Synthetic Foreign Brand')")
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO firm_brand(firm_id, brand_key) VALUES ($1, 'neon'), ($2, 'foreign-brand')",
    )
    .bind(firms[0])
    .bind(firms[1])
    .execute(pg.pool())
    .await
    .unwrap();
    let projects: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO project(code, name, status, entity_id, brand, firm_id)
         VALUES ($2, 'Scope Local', 'open', $1, 'neon', $5),
                ($3, 'Scope Foreign', 'open', $1, 'foreign-brand', $6),
                ($4, 'Scope Unowned', 'open', $1, 'neon', NULL) RETURNING id",
    )
    .bind(entity)
    .bind(LOCAL)
    .bind(FOREIGN)
    .bind(UNOWNED)
    .bind(firms[0])
    .bind(firms[1])
    .fetch_all(pg.pool())
    .await
    .unwrap();
    let admin: Uuid = sqlx::query_scalar(
        "INSERT INTO person(name, email, role) VALUES ('Synthetic Admin', 'admin@example.test', 'admin') RETURNING id",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role(person_id, firm_id, membership)
         VALUES ($1, $2, 'admin'), ($1, $3, 'lawyer')",
    )
    .bind(admin)
    .bind(firms[0])
    .bind(firms[1])
    .execute(pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_project_role(person_id, project_id, participation, is_lawyer_dri)
         VALUES ($1, $2, 'admin', true), ($1, $3, 'admin', false)",
    )
    .bind(admin)
    .bind(projects[1])
    .bind(projects[2])
    .execute(pg.pool())
    .await
    .unwrap();
    Projects {
        firm: firms[0],
        foreign_firm: firms[1],
        local: projects[0],
        foreign: projects[1],
        unowned: projects[2],
        admin,
    }
}

async fn request(app: &axum::Router, method: &str, path: &str, session: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {session}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn inventory(app: &axum::Router, session: &str) -> (Vec<Value>, Vec<Value>) {
    async fn get_json(app: &axum::Router, session: &str, path: &str) -> Value {
        let response = request(app, "GET", path, session).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }
    let reconciled = get_json(app, session, "/app/api/project-repositories").await;
    let lifecycle = get_json(app, session, "/app/api/project-lifecycle").await;
    (
        reconciled["project_codes"].as_array().unwrap().clone(),
        lifecycle
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["code"].clone())
            .collect(),
    )
}

async fn assert_scope(
    app: &axum::Router,
    db: &ApplicationStore,
    admin: Uuid,
    session: &str,
    expected: &[&str],
) {
    let (repositories, lifecycle) = inventory(app, session).await;
    let codes = expected.iter().map(|code| json!(code)).collect::<Vec<_>>();
    assert_eq!(repositories, codes);
    assert_eq!(lifecycle, codes);
    let page = request(app, "GET", "/app/admin/projects", session).await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(
        page.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    for code in [LOCAL, FOREIGN, UNOWNED] {
        assert_eq!(
            html.contains(code),
            expected.contains(&code),
            "directory entry for {code}"
        );
    }
    let directory = store::projects::matter_directory_for(db, Role::Admin, Some(admin))
        .await
        .unwrap();
    assert_eq!(
        directory
            .iter()
            .map(|row| row.code.as_str())
            .collect::<Vec<_>>(),
        expected
    );
}

async fn assert_project_denied(
    app: &axum::Router,
    db: &ApplicationStore,
    admin: Uuid,
    session: &str,
    id: Uuid,
    code: &str,
) {
    use store::projects::{administrative_project, ProjectLookup};

    assert!(
        administrative_project(Role::Admin, Some(admin), ProjectLookup::Code(code))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store::access::visible_firm_project_by_code(db, admin, Role::Admin, code)
            .await
            .unwrap()
            .is_none()
    );
    let handles = format!("/app/api/project-surfaces/{id}");
    for method in ["GET", "POST"] {
        assert_eq!(
            request(app, method, &handles, session).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        request(app, "GET", &format!("/app/api/projects/{id}"), session)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(app, "GET", &format!("/app/projects/{code}"), session)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

async fn assert_access_after_project_grant(
    app: &axum::Router,
    pg: &PostgresDb,
    admin: Uuid,
    project: Uuid,
    session: &str,
) {
    let local_content = format!("/app/api/projects/{project}");
    assert_eq!(
        request(app, "GET", &local_content, session).await.status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query(
        "INSERT INTO person_project_role(person_id, project_id, participation) VALUES ($1, $2, 'admin')",
    )
    .bind(admin)
    .bind(project)
    .execute(pg.pool())
    .await
    .unwrap();
    assert_eq!(
        request(app, "GET", &local_content, session).await.status(),
        StatusCode::OK
    );
}

async fn walk() {
    let pg = PostgresDb::application().await.unwrap();
    let fx = seed(&pg).await;
    let db = ApplicationStore::from(pg.clone());
    let state = portal::test_support::app_state(db.clone()).await;
    let owner_id: Uuid = sqlx::query_scalar(
        "INSERT INTO person(name,email,role) VALUES ('Synthetic Owner','owner@example.test','owner') RETURNING id",
    ).fetch_one(pg.pool()).await.unwrap();
    let signed_session = |subject, person, role| {
        let mut session = SessionData::fresh(subject, role);
        session.person_id = Some(person);
        state.sessions.encode(&session)
    };
    let admin = signed_session("admin@example.test", fx.admin, Role::Admin);
    let owner = signed_session("owner@example.test", owner_id, Role::Owner);
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let contact = store::persons::create(
        &db,
        &store::persons::NewPerson::new("Synthetic Contact", "contact@example.test"),
    )
    .await
    .unwrap();
    store::projects::add_participation(&db, fx.local, contact.id, "client")
        .await
        .unwrap();
    let address = store::addresses::create(
        &db,
        &store::addresses::NewAddress {
            person_id: Some(contact.id),
            line1: "23 Private Fixture Lane".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::addresses::record_point(
        &address,
        store::addresses::AddressPoint::new(-115.0, 36.0).unwrap(),
    )
    .await
    .unwrap();
    let contacts = request(
        &app,
        "GET",
        &format!("/app/projects/{LOCAL}/contacts"),
        &admin,
    )
    .await;
    assert_eq!(contacts.status(), StatusCode::NOT_FOUND);
    let body = contacts.into_body().collect().await.unwrap().to_bytes();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(!html.contains("23 Private Fixture Lane"));
    assert!(!html.contains("postal-address__map"));

    assert_scope(&app, &db, fx.admin, &admin, &[LOCAL]).await;
    let all = vec![json!(FOREIGN), json!(LOCAL), json!(UNOWNED)];
    assert_eq!(inventory(&app, &owner).await, (all.clone(), all));

    let local_handles = format!("/app/api/project-surfaces/{}", fx.local);
    assert_eq!(
        request(&app, "POST", &local_handles, &admin).await.status(),
        StatusCode::OK
    );
    assert_access_after_project_grant(&app, &pg, fx.admin, fx.local, &admin).await;

    for (id, code) in [(fx.foreign, FOREIGN), (fx.unowned, UNOWNED)] {
        assert_project_denied(&app, &db, fx.admin, &admin, id, code).await;
    }

    sqlx::query("DELETE FROM person_firm_role WHERE person_id = $1 AND firm_id = $2")
        .bind(fx.admin)
        .bind(fx.firm)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_scope(&app, &db, fx.admin, &admin, &[]).await;
    assert_project_denied(&app, &db, fx.admin, &admin, fx.local, LOCAL).await;

    sqlx::query(
        "UPDATE person_firm_role SET membership = 'admin' WHERE person_id = $1 AND firm_id = $2",
    )
    .bind(fx.admin)
    .bind(fx.foreign_firm)
    .execute(pg.pool())
    .await
    .unwrap();
    assert_scope(&app, &db, fx.admin, &admin, &[FOREIGN]).await;
    let directory = store::projects::matter_directory_for(&db, Role::Admin, Some(fx.admin))
        .await
        .unwrap();
    assert_eq!(directory[0].lawyer_dris, ["Synthetic Admin"]);
}
