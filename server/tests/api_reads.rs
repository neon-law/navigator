#![allow(clippy::doc_markdown)]
//! PostgreSQL-backed matter reads and People command boundaries mounted by the portal:
//! `GET /app/api/projects`, `/app/api/projects/{id}`,
//! `/app/api/projects/{id}/{participants,notations}`, `/app/api/notations/{id}`,
//! `/app/api/playbooks`, `/app/api/playbooks/{id}`, `/app/api/contract-reviews/{id}`.
//!
//! The read functions are shared `store` reads; these tests focus on what the API
//! adds: `visible_projects` self-scoping, the by-id 404-on-out-of-scope gate,
//! and the tier split (matter reads are client-readable, firm tools are lawyer).
//! Person merges retain immutable billing evidence and expose a conflict only to a lawyer.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use portal::{AppState, SessionStore};
use store::persons::Role;
use store::postgres::PostgresDb;
use tower::ServiceExt;
use uuid::Uuid;

use portal::test_support::TEST_SESSION_KEY as KEY;

#[path = "common/bearer.rs"]
mod bearer_common;

use bearer_common::bearer;
/// Synthetic Firm-private coordinates the fixture matter carries so the
/// client-payload redaction has something to redact.
const PRIVATE_NOTION: &str = "https://notion.example/private-workup";
const INTERNAL_SLACK_ID: &str = "C0FIRMONLY1";
const PROJECT_CALENDAR: &str = "c_firmonly@group.calendar.example.com";
const BOOKING_URL: &str = "https://calendar.app.google/synthetic-booking";

// Serialize repository-backed fixture lifetimes to avoid Git spawn descriptor races on macOS.
static REPO_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    _repo_guard: tokio::sync::MutexGuard<'static, ()>,
    app: axum::Router,
    application_store: store::application_store::ApplicationStore,
    storage: std::sync::Arc<dyn cloud::StorageService>,
    project_id: Uuid,
    project_code: String,
    notation_id: Uuid,
    lawyer: String,
    client: String,
    outsider: String,
    /// An Owner with no participation row on the fixture matter.
    unassigned_owner: String,
    /// An Admin with no participation row on the fixture matter.
    unassigned_admin: String,
    /// An Admin who *is* seeded onto the matter, so the firm-side gate is
    /// proved to be about the participation row rather than about the tier.
    participating_admin: String,
    /// A Clerk: the supervised non-lawyer tier, which `LawyerSession` refuses.
    clerk: String,
}

/// The privileged and supervised tiers the participation gate has to answer
/// for. None of them is needed as a `Person` elsewhere in the fixture, so they
/// are seeded straight to the bearer their session presents.
struct TierBearers {
    unassigned_owner: String,
    unassigned_admin: String,
    participating_admin: String,
    clerk: String,
}

/// Seed an Owner and an Admin who hold no row on `project_id`, an Admin who
/// does, and a Clerk. The unassigned pair is the point: it is what proves the
/// privileged tiers reach matter *content* through the participation ledger
/// like everybody else (ENG-81) rather than through their tier.
async fn seed_tier_bearers(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    firm_id: Uuid,
) -> TierBearers {
    let mut seeded = Vec::new();
    for (name, email, role, seated) in [
        ("Owner", "owner@example.com", Role::Owner, false),
        ("Admin", "admin@example.com", Role::Admin, false),
        (
            "Seated Admin",
            "seated-admin@example.com",
            Role::Admin,
            true,
        ),
        ("Clerk", "clerk@example.com", Role::Clerk, false),
    ] {
        let person = store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(name, email, role),
        )
        .await
        .unwrap();
        if role == Role::Admin {
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO person_firm_role(firm_id,person_id,membership,is_dri) VALUES ($1,$2,'admin',$3)",
            )
            .bind(firm_id)
            .bind(person.id)
            .bind(seated)
            .execute(pg.pool())
            .await
            .unwrap();
        }
        if seated {
            store::projects::add_participation(application_store, project_id, person.id, "lawyer")
                .await
                .unwrap();
        }
        seeded.push(bearer(person.id, role));
    }
    let mut seeded = seeded.into_iter();
    TierBearers {
        unassigned_owner: seeded.next().unwrap(),
        unassigned_admin: seeded.next().unwrap(),
        participating_admin: seeded.next().unwrap(),
        clerk: seeded.next().unwrap(),
    }
}

/// Seed a notation on the matter and a playbook for the firm, so the reads
/// under test return content rather than empty arrays. Returns the notation id.
async fn seed_matter_content(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    entity_id: Uuid,
    respondent_id: Uuid,
) -> Uuid {
    let tmpl = store::templates::save_version(
        application_store,
        None,
        "test__read_walk",
        store::templates::Version {
            title: "Read walk".into(),
            respondent_type: "person".into(),
            asset_id: None,
            form_code: None,
            kind: None,
            source_commit_sha: None,
        },
    )
    .await
    .unwrap()
    .into_model();
    let notation_id = store::notations::create(
        application_store,
        &store::notations::NewNotation::new(tmpl.id, respondent_id, project_id, "BEGIN"),
    )
    .await
    .unwrap()
    .id;
    store::playbooks::create(
        application_store,
        &store::playbooks::NewPlaybook {
            entity_id,
            name: "Vendor MSA",
            positions: &[store::playbooks::Position {
                topic: "Liability".into(),
                preferred: "cap".into(),
                fallback: "2x".into(),
                walkaway: "uncapped".into(),
                severity: store::playbooks::SEVERITY_HIGH.into(),
            }],
        },
    )
    .await
    .unwrap();
    notation_id
}

fn repo_store() -> repos::RepoStore {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let root =
            std::env::temp_dir().join(format!("navigator-api-reads-repos-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var(repos::REPO_ROOT_ENV, &root);
        root
    });
    repos::RepoStore::new(root)
}

async fn seed_fixture_entity_and_brand(pg: &PostgresDb) -> Uuid {
    let jurisdiction = Uuid::now_v7();
    let entity_type = Uuid::now_v7();
    let entity_id = Uuid::now_v7();
    sqlx::query("INSERT INTO jurisdiction(id,name) VALUES ($1,'Synthetic Jurisdiction')")
        .bind(jurisdiction)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity_type(id,name) VALUES ($1,'Synthetic Entity Type')")
        .bind(entity_type)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Entity',$2,$3)")
        .bind(entity_id).bind(entity_type).bind(jurisdiction).execute(pg.pool()).await.unwrap();
    sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Brand','neon')")
        .execute(pg.pool())
        .await
        .unwrap();
    entity_id
}

async fn build_fixture() -> Fixture {
    build_fixture_with(|_| {}).await
}

async fn build_fixture_with(configure: impl FnOnce(&mut AppState)) -> Fixture {
    let repo_guard = REPO_ENV_LOCK.lock().await;
    repo_store();
    let application_store = store::application_store::ApplicationStore::uninitialized();
    let pg = PostgresDb::application().await.unwrap();
    let entity_id = seed_fixture_entity_and_brand(&pg).await;
    let firm_id: Uuid = sqlx::query_scalar(
        "INSERT INTO firm(name,slug,status,entity_id) VALUES ('Example Firm','example-firm','active',$1) RETURNING id",
    ).bind(entity_id).fetch_one(pg.pool()).await.unwrap();
    store::firms::move_brand(&application_store, Role::Owner, None, "neon", firm_id)
        .await
        .unwrap();
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("matter-{}", Uuid::now_v7()),
            name: "Matter".into(),
            status: "open".into(),
            entity_id,
            firm_id: Some(firm_id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::projects::set_private_notion_page_url(&application_store, project.id, PRIVATE_NOTION)
        .await
        .unwrap()
        .expect("the fixture matter records a private Notion page");
    store::projects::set_internal_slack_channel_id(
        &application_store,
        project.id,
        INTERNAL_SLACK_ID,
    )
    .await
    .unwrap()
    .expect("the fixture matter records a firm-only Slack channel");
    store::projects::update_project(
        &application_store,
        project.id,
        &store::projects::UpdateProjectCommand {
            calendar_id: Some(PROJECT_CALENDAR.into()),
            booking_url: Some(BOOKING_URL.into()),
            ..Default::default()
        },
    )
    .await
    .expect("the fixture matter records a calendar and a booking link");
    let lawyer = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role("Lawyer", "lawyer@example.com", Role::Lawyer),
    )
    .await
    .unwrap();
    store::projects::add_participation(&application_store, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    let client = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role("Client", "client@example.com", Role::Client),
    )
    .await
    .unwrap();
    store::projects::add_participation(&application_store, project.id, client.id, "client")
        .await
        .unwrap();
    let outsider = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role("Outsider", "outsider@example.com", Role::Lawyer),
    )
    .await
    .unwrap();
    let tiers = seed_tier_bearers(&application_store, project.id, firm_id).await;

    let notation_id =
        seed_matter_content(&application_store, project.id, entity_id, client.id).await;

    let mut state = AppState {
        sessions: SessionStore::new(KEY),
        ..portal::test_support::app_state(application_store.clone()).await
    };
    configure(&mut state);
    let storage = state.storage.clone();
    Fixture {
        _repo_guard: repo_guard,
        storage,
        app: server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR))
            .layer(axum::Extension(pg)),
        application_store,
        project_id: project.id,
        project_code: project.code.clone(),
        notation_id,
        lawyer: bearer(lawyer.id, Role::Lawyer),
        client: bearer(client.id, Role::Client),
        outsider: bearer(outsider.id, Role::Lawyer),
        unassigned_owner: tiers.unassigned_owner,
        unassigned_admin: tiers.unassigned_admin,
        participating_admin: tiers.participating_admin,
        clerk: tiers.clerk,
    }
}

async fn get(fx: &Fixture, path: &str, auth: Option<&str>) -> axum::http::Response<Body> {
    let mut req = Request::builder().method("GET").uri(path);
    if let Some(auth) = auth {
        req = req.header("authorization", auth);
    }
    fx.app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// The caller's own view of the fixture matter, read through the list door
/// so the assertion covers the payload a portal actually receives.
async fn project_json(fx: &Fixture, auth: Option<&str>) -> serde_json::Value {
    let resp = get(fx, "/app/api/projects", auth).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .unwrap()
        .as_array()
        .unwrap()
        .first()
        .cloned()
        .expect("the caller sees the fixture matter")
}

async fn json_array_len(resp: axum::http::Response<Body>) -> usize {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .unwrap()
        .as_array()
        .unwrap()
        .len()
}

#[tokio::test]
async fn issued_sessions_lose_access_after_role_or_admission_changes() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let actor = store::persons::find_by_email_ci(&fx.application_store, "admin@example.com")
            .await
            .unwrap()
            .unwrap();
        let signed = SessionStore::new(KEY);
        let mut session = portal::SessionData::fresh("synthetic-subject", Role::Admin);
        session.person_id = Some(actor.id);
        session.exp = portal::session::now_unix_secs() + 60;
        let cookie = format!(
            "{}={}",
            portal::session::SESSION_COOKIE_NAME,
            signed.encode(&session)
        );
        session.source = portal::SessionSource::Cli;
        let bearer = format!("Bearer {}", signed.encode(&session));
        let request = || {
            Request::get("/app/api/people")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(
            get(&fx, "/app/api/people", Some(&bearer)).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            fx.app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::OK
        );
        store::persons::set_role(&fx.application_store, actor.id, Role::Client)
            .await
            .unwrap();
        assert_eq!(
            get(&fx, "/app/api/people", Some(&bearer)).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let refused = fx.app.clone().oneshot(request()).await.unwrap();
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        store::persons::set_role(&fx.application_store, actor.id, Role::Admin)
            .await
            .unwrap();
        assert_eq!(
            get(&fx, "/app/api/people", Some(&bearer)).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let fresh = bearer_common::bearer(actor.id, Role::Admin);
        assert_eq!(
            get(&fx, "/app/api/people", Some(&fresh)).await.status(),
            StatusCode::OK
        );
        store::persons::set_admitted(&fx.application_store, actor.id, false)
            .await
            .unwrap();
        assert_eq!(
            get(&fx, "/app/api/people", Some(&fresh)).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn directory_reads_apply_firm_visibility_to_lists_and_details() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let other = store::persons::find_by_email_ci(&fx.application_store, "owner@example.com")
            .await.unwrap().unwrap();
        let pg = PostgresDb::application().await.unwrap();
        let other_firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm(name,slug,status) VALUES ('Second Firm','second-firm','active') RETURNING id",
        ).fetch_one(pg.pool()).await.unwrap();
        sqlx::query("INSERT INTO person_firm_role(firm_id,person_id,membership) VALUES ($1,$2,'admin')")
            .bind(other_firm).bind(other.id).execute(pg.pool()).await.unwrap();
        let hidden_entity: Uuid = sqlx::query_scalar(
            "INSERT INTO entity(name,entity_type_id,jurisdiction_id) SELECT 'Second Entity',entity_type_id,jurisdiction_id FROM entity LIMIT 1 RETURNING id",
        ).fetch_one(pg.pool()).await.unwrap();
        sqlx::query("UPDATE firm SET entity_id=$1 WHERE id=$2")
            .bind(hidden_entity).bind(other_firm).execute(pg.pool()).await.unwrap();
        let admin = Some(fx.unassigned_admin.as_str());
        let people = get(&fx, "/app/api/people?filter%5Bemail%5D=owner%40example.com", admin).await;
        assert_eq!(people.status(), StatusCode::OK);
        let bytes = people.into_body().collect().await.unwrap().to_bytes();
        let page: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(page["data"].as_array().unwrap().len(), 0);
        for path in [format!("/app/api/people/{}", other.id), format!("/app/api/entities/{hidden_entity}")] {
            assert_eq!(get(&fx, &path, admin).await.status(), StatusCode::NOT_FOUND);
        }
        let entities = get(&fx, "/app/api/entities", admin).await;
        assert_eq!(entities.status(), StatusCode::OK);
        let bytes = entities.into_body().collect().await.unwrap().to_bytes();
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "Synthetic Entity");
        assert!(rows[0].get("metadata").is_none());
    }).await;
}

#[tokio::test]
async fn list_projects_is_scoped_to_the_caller() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;

        let mine = get(&fx, "/app/api/projects", Some(&fx.lawyer)).await;
        assert_eq!(mine.status(), StatusCode::OK);
        assert_eq!(
            json_array_len(mine).await,
            1,
            "the participant sees their matter"
        );

        let theirs = get(&fx, "/app/api/projects", Some(&fx.outsider)).await;
        assert_eq!(theirs.status(), StatusCode::OK);
        assert_eq!(
            json_array_len(theirs).await,
            0,
            "a non-participant sees none"
        );

        assert_eq!(
            get(&fx, "/app/api/projects", None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn client_portal_uses_the_host_brand_for_the_list_detail_and_api() {
    // Dioxus renders on its own task. Give that task and the Axum request the same
    // owned database through the normal application environment in a fresh process.
    const CHILD: &str = "NAVIGATOR_TWO_BRAND_PORTAL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check_two_brand_portal().await;
        return;
    }
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "client_portal_uses_the_host_brand_for_the_list_detail_and_api",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("NAV_BASE_URL", "https://www.neonlaw.com")
            .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
            .env(
                "NAVIGATOR_POSTGRES_PORT",
                std::env::var("NAVIGATOR_TEST_POSTGRES_PORT").unwrap(),
            )
            .env("NAVIGATOR_POSTGRES_DATABASE", database)
            .env("NAVIGATOR_POSTGRES_USER", "postgres")
            .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
            .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
            .status()
            .await
            .unwrap();
        assert!(
            status.success(),
            "render the client, clerk, and lawyer dashboards"
        );
    })
    .await;
}

async fn seed_sibling_brand(fx: &Fixture) -> (store::projects::Project, store::projects::Project) {
    let pg = PostgresDb::application().await.unwrap();
    let project = store::projects::find_by_id(&fx.application_store, fx.project_id)
        .await
        .unwrap()
        .unwrap();
    let firm = project.firm_id.unwrap();
    // The workspace host names the Firm wearing its Brand.
    store::test_support::seed_project_brand(&pg, firm, views::brand::BrandKey::GuiebShook.as_str())
        .await;
    sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Sibling Brand','delete-your-data')")
        .execute(pg.pool())
        .await
        .unwrap();
    for key in ["neon", "delete-your-data"] {
        store::firms::move_brand(&fx.application_store, Role::Owner, None, key, firm)
            .await
            .unwrap();
    }
    store::firms::update(
        &fx.application_store,
        Role::Owner,
        None,
        firm,
        &store::firms::FirmEdit {
            portal_theme_brand_key: Some(Some("neon".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::projects::update_project(
        &fx.application_store,
        project.id,
        &store::projects::UpdateProjectCommand {
            firm_id: Some(firm),
            brand: Some(project.brand.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let sibling = store::projects::create(
        &fx.application_store,
        &store::projects::NewProject {
            code: "sibling-matter".into(),
            name: "Sibling Matter".into(),
            brand: "delete-your-data".into(),
            firm_id: Some(firm),
            status: "open".into(),
            entity_id: project.entity_id,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    (project, sibling)
}

#[tokio::test]
async fn legal_plan_configuration_requires_firm_management() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let (_, sibling) = seed_sibling_brand(&fx).await;
        let firm = sibling.firm_id.unwrap();
        let path = format!("/app/api/firms/{firm}/legal-plans/configuration");
        let apply = |auth: &str, uri: &str, body: &'static str| {
            fx.app.clone().oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(uri)
                    .header("authorization", auth)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
        };
        let outside_admin = bearer_common::bearer_new_person(
            &fx.application_store,
            "plan-outsider@example.test",
            Role::Admin,
            None,
        )
        .await;
        let plan = r#"{"name":"Sample Panel"}"#;
        assert_eq!(
            apply(&outside_admin, &path, plan).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            apply(&fx.lawyer, &path, plan).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let dry_run = format!("{path}?dry_run=true");
        assert_eq!(
            apply(&fx.unassigned_owner, &dry_run, plan)
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let pg = PostgresDb::application().await.unwrap();
        assert!(store::legal_plans::list(&pg, firm)
            .await
            .unwrap()
            .is_empty());

        let schema_error = apply(
            &fx.unassigned_owner,
            &path,
            r#"{"name":"Sample Panel","synthetic_private_value":"example"}"#,
        )
        .await
        .unwrap();
        assert_eq!(schema_error.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!response_text(schema_error)
            .await
            .contains("synthetic_private_value"));
        assert_eq!(
            apply(&fx.unassigned_owner, &path, plan)
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(store::legal_plans::list(&pg, firm).await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_firm_admin_removes_a_lawyer_and_no_one_else_can() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let firm: Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
            .bind(fx.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO person_firm_role(firm_id,person_id,membership,is_dri) \
             SELECT $1,id,'lawyer',false FROM person WHERE email='lawyer@example.com'",
        )
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
        let path = format!("/app/api/firms/{firm}/members");
        let remove = |auth: &str| {
            fx.app.clone().oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(&path)
                    .header("authorization", auth)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"email":"lawyer@example.com"}"#))
                    .unwrap(),
            )
        };
        let outside_admin = bearer_common::bearer_new_person(
            &fx.application_store,
            "member-outsider@example.test",
            Role::Admin,
            None,
        )
        .await;
        assert_eq!(
            remove(&outside_admin).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_ne!(
            remove(&fx.outsider).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            remove(&fx.unassigned_admin).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let still: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM person_firm_role r JOIN person p ON p.id=r.person_id \
             WHERE r.firm_id=$1 AND p.email='lawyer@example.com')",
        )
        .bind(firm)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert!(!still);
        assert_eq!(
            remove(&fx.unassigned_owner).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    })
    .await;
}

#[tokio::test]
async fn firm_admin_dri_transfer_is_owner_only_and_reads_back_the_sole_designation() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let firm: Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
            .bind(fx.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let person = |email: &'static str| {
            let pg = &pg;
            async move {
                sqlx::query_scalar::<_, Uuid>("SELECT id FROM person WHERE email=$1")
                    .bind(email)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
            }
        };
        let owner = person("owner@example.com").await;
        let lawyer = person("lawyer@example.com").await;
        let outside_email = "dri-outsider@example.test";
        let _outside = bearer_common::bearer_new_person(
            &fx.application_store,
            outside_email,
            Role::Admin,
            None,
        )
        .await;
        let outside_admin = person(outside_email).await;
        let path = format!("/app/api/firms/{firm}/admin-dri");
        let request = |method: &str, auth: &str, body: Body| {
            fx.app.clone().oneshot(
                Request::builder()
                    .method(method)
                    .uri(&path)
                    .header("authorization", auth)
                    .header("content-type", "application/json")
                    .body(body)
                    .unwrap(),
            )
        };
        let current = || async {
            let response = request("GET", &fx.unassigned_owner, Body::empty())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        let transfer = |auth: &str, target: Uuid| {
            request(
                "PUT",
                auth,
                Body::from(serde_json::json!({"person_id": target}).to_string()),
            )
        };
        let original = current().await;
        assert_eq!(
            transfer(&fx.unassigned_admin, owner)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        for target in [lawyer, outside_admin] {
            assert_eq!(
                transfer(&fx.unassigned_owner, target)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
        }
        assert_eq!(current().await, original);
        for _ in 0..2 {
            assert_eq!(
                transfer(&fx.unassigned_owner, owner)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
            assert_eq!(current().await, serde_json::json!({"person_id": owner}));
        }
        let dris = sqlx::query_scalar::<_, Uuid>(
            "SELECT person_id FROM person_firm_role WHERE firm_id=$1 AND is_dri",
        )
        .bind(firm)
        .fetch_all(pg.pool())
        .await
        .unwrap();
        assert_eq!(dris, vec![owner]);
    })
    .await;
}

#[tokio::test]
async fn owner_and_firm_admin_dri_can_demote_an_admin_and_repeat_the_command() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let firm: Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
            .bind(fx.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let (other_firm, other_dri) = store::test_support::seed_firm_with_new_brand(
            &fx.application_store,
            "synthetic-membership-brand",
        )
        .await;
        let find_person = |email: &'static str| {
            let pg = &pg;
            async move {
                sqlx::query_scalar::<_, Uuid>("SELECT id FROM person WHERE email=$1")
                    .bind(email)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
            }
        };
        let dri = find_person("seated-admin@example.com").await;
        let target = find_person("admin@example.com").await;
        store::firms::add_membership(
            &fx.application_store,
            &store::firms::NewPersonFirmRole {
                person_id: target,
                firm_id: other_firm,
                membership: store::firms::FirmMembership::Admin,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        let actor = bearer(dri, Role::Admin);
        let outside = bearer(other_dri, Role::Admin);
        let path = format!("/app/api/firms/{firm}/members/demote");
        let demote = |auth: &str, person: Uuid| {
            fx.app.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&path)
                    .header("authorization", auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"person_id": person}).to_string(),
                    ))
                    .unwrap(),
            )
        };
        assert_eq!(
            demote(&outside, target).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        for auth in [&actor, &fx.unassigned_owner] {
            assert_eq!(
                demote(auth, dri).await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
        for auth in [&fx.unassigned_owner, &actor, &fx.unassigned_owner] {
            let response = demote(auth, target).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(value["firm_id"], serde_json::json!(firm));
            assert_eq!(value["person_id"], serde_json::json!(target));
            assert_eq!(value["membership"], "lawyer");
        }
        assert_eq!(
            demote(&outside, target).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let other_membership =
            store::firms::membership_for_person(&fx.application_store, target, other_firm)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            other_membership.membership,
            store::firms::FirmMembership::Admin
        );
        assert_eq!(
            store::persons::find_by_id(&fx.application_store, target)
                .await
                .unwrap()
                .unwrap()
                .role,
            Role::Admin
        );
    })
    .await;
}

#[tokio::test]
async fn project_member_rate_is_bound_to_the_verified_benefit() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let (_, project) = seed_sibling_brand(&fx).await;
        seed_confirmed_plan_project(&fx, &project).await;
        let path = format!("/app/api/projects/{}/legal-plan", project.id);
        let set = |body: &'static str| {
            fx.app.clone().oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(&path)
                    .header("authorization", &fx.unassigned_owner)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
        };
        let benefit = set(
            r#"{"benefit_code":"EXAMPLE","benefit_terms":{"cap_shape":"consult_only","member_rate_cents_per_hour":0}}"#,
        )
        .await
        .unwrap();
        assert_eq!(benefit.status(), StatusCode::OK);
        for response in [
            benefit,
            set(r#"{"plan_state":"wa"}"#).await.unwrap(),
            get(&fx, &path, Some(&fx.unassigned_owner)).await,
        ] {
            assert_eq!(response.status(), StatusCode::OK);
            let json: serde_json::Value = serde_json::from_str(&response_text(response).await).unwrap();
            assert_eq!(json["benefit_terms"]["member_rate_cents_per_hour"], 0);
        }
        let revised = set(r#"{"benefit_code":"OTHER"}"#).await.unwrap();
        assert_eq!(revised.status(), StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&response_text(revised).await).unwrap();
        assert!(json["benefit_terms"].is_null());
    })
    .await;
}

async fn response_text(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn calendar_item_form(
    fx: &Fixture,
    auth: &str,
    path: &str,
    referer: &str,
    fields: &[(&str, &str)],
) -> axum::http::Response<Body> {
    let token = auth.strip_prefix("Bearer ").unwrap();
    let session = SessionStore::new(KEY).decode(token).unwrap();
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("_csrf", &session.csrf_token)
        .extend_pairs(fields.iter().copied())
        .finish();
    fx.app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("host", "www.neonlaw.com")
                .header(
                    "cookie",
                    format!("{}={token}", portal::session::SESSION_COOKIE_NAME),
                )
                .header("content-type", "application/x-www-form-urlencoded")
                .header("referer", referer)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The two item kinds share the same create, edit, move, and delete contract.
async fn calendar_drawers_keep_deadline_and_task_changes_scoped_to_the_matter() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let day = chrono::Utc::now().date_naive();
        let booked = (day + chrono::Days::new(7)).to_string();
        let moved = (day + chrono::Days::new(8)).to_string();
        let calendar = format!("https://www.neonlaw.com/app/calendar?date={booked}");
        let inactive = calendar_item_form(
            &fx,
            &fx.lawyer,
            "/app/items/new",
            &calendar,
            &[
                ("kind", "task"),
                ("matter", &fx.project_code),
                ("title", "Review sample record"),
                ("date", &booked),
            ],
        )
        .await;
        assert_eq!(inactive.status(), StatusCode::BAD_REQUEST);
        assert!(response_text(inactive)
            .await
            .contains("Choose an active matter."));
        store::test_support::seed_signed_onboarding(
            &fx.application_store,
            fx.project_id,
            SessionStore::new(KEY)
                .decode(fx.lawyer.strip_prefix("Bearer ").unwrap())
                .unwrap()
                .person_id
                .unwrap(),
        )
        .await;
        let new = format!(
            "/app/items/new?date={booked}&matter={}&time=09:00",
            fx.project_code
        );
        let drawer = get(&fx, &new, Some(&fx.lawyer)).await;
        assert_eq!(drawer.status(), StatusCode::OK);
        let html = response_text(drawer).await;
        assert!(html.contains(&format!(r#"value="{booked}""#)));
        assert!(html.contains(&fx.project_code));

        for item_kind in ["deadline", "task"] {
            let create = calendar_item_form(
                &fx,
                &fx.lawyer,
                "/app/items/new",
                &calendar,
                &[
                    ("kind", item_kind),
                    ("matter", &fx.project_code),
                    ("title", "Review sample record"),
                    ("date", &booked),
                    ("category", "hearing"),
                    ("time", "09:00"),
                ],
            )
            .await;
            assert_eq!(create.status(), StatusCode::SEE_OTHER);
            let location = url::Url::parse(&format!(
                "https://www.neonlaw.com{}",
                create.headers()["location"].to_str().unwrap(),
            ))
            .unwrap();
            let item = location
                .query_pairs()
                .find(|(key, _)| key == "item")
                .unwrap()
                .1;
            let (kind, raw_id) = item.split_once(':').unwrap();
            assert_eq!(kind, item_kind);
            let item_id = Uuid::parse_str(raw_id).unwrap();
            let item_path = format!("/app/items/{kind}/{item_id}");
            let referer = location.as_str();
            let edit_path = format!("{item_path}/edit");
            let changes = [
                ("title", "Review revised sample record"),
                ("description", "Check the updated draft"),
                ("date", &booked),
                ("time", "09:30"),
                ("effort_hours", "1.5"),
                ("reminders_shown", "1"),
                ("reminder", "30"),
                ("reminder_amount", "2"),
                ("reminder_unit", "hours"),
            ];

            assert_eq!(
                get(&fx, &item_path, Some(&fx.outsider)).await.status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                calendar_item_form(&fx, &fx.outsider, &edit_path, referer, &changes)
                    .await
                    .status(),
                StatusCode::NOT_FOUND,
            );
            let initial = get(&fx, &item_path, Some(&fx.lawyer)).await;
            assert_eq!(initial.status(), StatusCode::OK);
            assert!(response_text(initial)
                .await
                .contains("Review sample record"));
            assert_eq!(
                calendar_item_form(&fx, &fx.lawyer, &edit_path, referer, &changes)
                    .await
                    .status(),
                StatusCode::SEE_OTHER,
            );
            let move_path = format!("{item_path}/move");
            let movement = [
                ("date", moved.as_str()),
                ("time", "10:00"),
                ("minutes", "45"),
            ];
            assert_eq!(
                calendar_item_form(&fx, &fx.lawyer, &move_path, referer, &movement)
                    .await
                    .status(),
                StatusCode::NO_CONTENT,
            );
            let updated = response_text(get(&fx, &item_path, Some(&fx.lawyer)).await).await;
            assert!(updated.contains("Review revised sample record"));
            assert!(updated.contains("Check the updated draft"));
            assert!(updated.contains(&moved));

            let pg = PostgresDb::application().await.unwrap();
            if kind == "deadline" {
                let row = store::project_deadlines::find_by_id(&fx.application_store, item_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(row.effort_minutes, 90);
                assert_eq!(row.hearing.unwrap().duration_minutes.unwrap().get(), 45);
                assert_eq!(
                    store::reminders::for_deadline(item_id).await.unwrap(),
                    Some(vec![120, 30])
                );
            } else {
                assert_eq!(
                    store::reminders::for_task(&pg, item_id).await.unwrap(),
                    vec![120, 30]
                );
            }

            let delete_path = format!("{item_path}/delete");
            let deleted = calendar_item_form(&fx, &fx.lawyer, &delete_path, referer, &[]).await;
            assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                deleted.headers()["location"],
                format!("/app/calendar?date={booked}")
            );
            if kind == "deadline" {
                let row = store::project_deadlines::find_by_id(&fx.application_store, item_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(row.status, store::project_deadlines::STATUS_CANCELLED);
                assert_eq!(
                    calendar_item_form(&fx, &fx.lawyer, &move_path, referer, &movement)
                        .await
                        .status(),
                    StatusCode::BAD_REQUEST,
                );
            } else {
                let events = store::tasks::list_events(&pg, item_id).await.unwrap();
                assert!(events.iter().any(|event| event.event_kind == "deleted"));
                assert_eq!(
                    get(&fx, &item_path, Some(&fx.lawyer)).await.status(),
                    StatusCode::NOT_FOUND
                );
            }
        }
    })
    .await;
}

async fn seed_confirmed_plan_project(fx: &Fixture, project: &store::projects::Project) {
    let pg = PostgresDb::application().await.unwrap();
    let plan = store::legal_plans::create(
        &pg,
        project.firm_id.unwrap(),
        &store::legal_plans::NewLegalPlan {
            name: "Example Plan".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: Some(24),
            turnaround_sla_days: Some(7),
            reporting_requirements: None,
        },
    )
    .await
    .unwrap();
    store::projects::set_plan_columns(
        &fx.application_store,
        &pg,
        project.id,
        &store::projects::PlanColumns {
            legal_plan_id: Some(plan.id),
            plan_accepted_on: Some("2026-11-20".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::projects::set_repository_url(
        &fx.application_store,
        project.id,
        Some("https://forge.example.test/example-firm/sibling-matter"),
    )
    .await
    .unwrap();
    for (filename, visibility) in [
        ("released-welcome.pdf", store::documents::visibility::CLIENT),
        (
            "internal-review.pdf",
            store::documents::visibility::INTERNAL,
        ),
    ] {
        store::documents::ingest_bytes(
            &fx.application_store,
            &fx.storage,
            &store::documents::IngestArgs {
                project_id: project.id,
                source: store::documents::source::GENERATED,
                filename,
                kind: "unclassified",
                content_type: "application/pdf",
                description: None,
                secondary_storage_key: None,
                visibility,
            },
            filename.as_bytes(),
        )
        .await
        .unwrap();
    }
}

#[allow(clippy::too_many_lines)] // One mounted fixture supplies every Brand and access check.
async fn check_two_brand_portal() {
    let fx = build_fixture().await;
    let (project, sibling) = seed_sibling_brand(&fx).await;
    let sessions = SessionStore::new(KEY);
    let login = |auth: &str| {
        sessions
            .decode(auth.strip_prefix("Bearer ").unwrap())
            .unwrap()
    };
    let client = login(&fx.client);
    let lawyer = login(&fx.lawyer);
    let clerk = login(&fx.clerk);
    for id in [project.id, sibling.id] {
        store::projects::designate_dri(
            &fx.application_store,
            id,
            lawyer.person_id.unwrap(),
            store::projects::DriSide::Lawyer,
        )
        .await
        .unwrap();
        store::projects::add_participation(
            &fx.application_store,
            id,
            clerk.person_id.unwrap(),
            "clerk",
        )
        .await
        .unwrap();
    }
    store::projects::add_participation(
        &fx.application_store,
        sibling.id,
        client.person_id.unwrap(),
        "client",
    )
    .await
    .unwrap();
    store::projects::designate_dri(
        &fx.application_store,
        sibling.id,
        client.person_id.unwrap(),
        store::projects::DriSide::Client,
    )
    .await
    .unwrap();
    seed_confirmed_plan_project(&fx, &sibling).await;
    // A firm-only resource on the matter, which the client's preview must omit.
    let sibling_firm = sibling.firm_id.unwrap();
    let firm_admin = store::firms::memberships_for_firm(&fx.application_store, sibling_firm)
        .await
        .unwrap()
        .into_iter()
        .find(|membership| membership.is_dri)
        .unwrap()
        .person_id;
    connect_collaboration_providers(&fx.application_store, sibling_firm, firm_admin).await;
    store::projects::set_internal_slack_channel_url(
        &fx.application_store,
        sibling.id,
        "https://example.slack.com/archives/C0FIRMONLY",
    )
    .await
    .unwrap();

    let request = |host: &str, path: &str, session: &portal::SessionData| {
        let cookie = format!(
            "{}={}",
            portal::session::SESSION_COOKIE_NAME,
            sessions.encode(session)
        );
        fx.app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let invitation_path = format!("/app/api/projects/{}/portal-invitation", sibling.id);
    let response = request("www.guiebshook.com", &invitation_path, &lawyer)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let invitation: serde_json::Value =
        serde_json::from_str(&response_text(response).await).unwrap();
    assert_eq!(invitation["recipient"], "client@example.com");
    let url = url::Url::parse(invitation["portal_url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("www.deleteyourdata.com"));
    assert_eq!(url.path(), format!("/portal/projects/{}", sibling.code));
    let firm_path = format!("/app/projects/{}", sibling.code);
    let policy = portal::policy::PolicyClient::embedded().unwrap();
    let segments: Vec<_> = url.path().trim_start_matches('/').split('/').collect();
    let firm_request = serde_json::json!({
        "path": segments,
        "method": "GET",
        "session": &lawyer,
    });
    assert!(!policy.evaluate(&firm_request).unwrap().allow);
    let invited_host = url.host_str().unwrap();
    for (project, brand, production_origin) in [
        (
            &project,
            views::brand::BrandKey::Neon,
            "https://www.guiebshook.com",
        ),
        (
            &sibling,
            views::brand::BrandKey::DeleteYourData,
            "https://www.deleteyourdata.com",
        ),
    ] {
        let path = format!("/app/projects/{}", project.code);
        for (workbench, origin) in [
            ("www.guiebshook.com", production_origin),
            ("www.neonlaw.com", "https://www.neonlaw.com"),
        ] {
            let response = request(workbench, &path, &lawyer).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let source = response_text(response).await;
            for mode in ["client", "client-dri"] {
                assert!(
                    source.contains(&format!(
                        r#"href="{origin}/portal?as={mode}&#38;of={}" target="_blank""#,
                        project.code,
                    )),
                    "{source}"
                );
            }
        }
        for mode in ["client", "client-dri"] {
            let audit = AuditCapture::default();
            let preview = {
                let _guard = tracing::subscriber::set_default(audit.subscriber());
                request(
                    brand.canonical_host(),
                    &format!("/portal?as={mode}&of={}", project.code),
                    &lawyer,
                )
                .await
                .unwrap()
            };
            assert_eq!(preview.status(), StatusCode::OK);
            assert!(!preview.headers().contains_key("set-cookie"));
            let logged = audit.text();
            assert!(
                logged.contains("project visited")
                    && logged.contains("route=/portal")
                    && logged.contains(&lawyer.person_id.unwrap().to_string())
                    && logged.contains(brand.as_str())
                    && logged.contains(&format!(r#"preview="{mode}""#)),
                "{logged}"
            );
            let detail = response_text(preview).await;
            assert!(detail.contains("This visit is logged.") && !detail.contains("new-menu"));
            assert!(!detail.contains("Back to lawyer view"));
            let other_mode = if mode == "client" {
                "client-dri"
            } else {
                "client"
            };
            assert!(detail.contains(&format!(
                r#"href="/portal?as={other_mode}&#38;of={}""#,
                project.code
            )));
        }
    }
    let landing = format!("/portal?as=client-dri&of={}", sibling.code);
    for (host, reader) in [
        ("www.guiebshook.com", &lawyer),
        (invited_host, &client),
        (invited_host, &clerk),
        (invited_host, &login(&fx.outsider)),
    ] {
        assert_eq!(
            request(host, &landing, reader).await.unwrap().status(),
            StatusCode::NOT_FOUND,
        );
    }
    let preview_path = format!("{firm_path}?as=client-dri");
    let source = response_text(
        request("www.guiebshook.com", &firm_path, &lawyer)
            .await
            .unwrap(),
    )
    .await;
    let detail = response_text(
        request(WORKSPACE_HOST, &preview_path, &lawyer)
            .await
            .unwrap(),
    )
    .await;
    assert!(detail.contains("Work Product") && detail.contains(r#"aria-current="page""#));
    // The preview wears the client's frame, not the matter's Brand or the
    // lawyer's workbench.
    assert!(detail.contains("client-shell client-preview"));
    assert!(!detail.contains("brand-delete-your-data-tokens.css"));
    assert!(detail.contains("This visit is logged.") && !detail.contains("new-menu"));
    assert!(!detail.contains("internal-review.pdf") && !detail.contains("forge.example"));
    // The preview reads resources through the client's lens, not the lawyer's.
    assert!(source.contains("C0FIRMONLY"), "{source}");
    assert!(!detail.contains("C0FIRMONLY"), "{detail}");
    // Only a firm-side participant may ask: a clerk keeps the clerk page and a
    // stranger still finds no matter.
    let clerk_page = request(WORKSPACE_HOST, &preview_path, &clerk)
        .await
        .unwrap();
    assert_eq!(clerk_page.status(), StatusCode::OK);
    assert!(!response_text(clerk_page).await.contains("Work Product"));
    assert_eq!(
        request(WORKSPACE_HOST, &preview_path, &login(&fx.outsider))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    // The preview's sidebar opens the client's own workspace pages, each
    // reading the same client through the same lens and logged as a preview.
    assert!(
        detail.contains(&format!(
            r#"href="/app/client/documents?as=client-dri&#38;of={}""#,
            sibling.code
        )),
        "{detail}"
    );
    let workspace = format!("/app/client/documents?as=client-dri&of={}", sibling.code);
    let audit = AuditCapture::default();
    let shared = {
        let _guard = tracing::subscriber::set_default(audit.subscriber());
        request(WORKSPACE_HOST, &workspace, &lawyer).await.unwrap()
    };
    assert_eq!(shared.status(), StatusCode::OK);
    let logged = audit.text();
    assert!(
        logged.contains("project visited")
            && logged.contains("/app/client/documents")
            && logged.contains(r#"preview="client-dri""#),
        "{logged}"
    );
    let shared = response_text(shared).await;
    assert!(shared.contains("released-welcome.pdf"), "{shared}");
    assert!(!shared.contains("internal-review.pdf") && !shared.contains("new-menu"));
    // Only a firm-side participant previews; a lawyer who asks for no
    // preview has no client workspace of their own.
    for (path, reader) in [
        (workspace.as_str(), &clerk),
        (workspace.as_str(), &login(&fx.outsider)),
        ("/app/client/home", &lawyer),
    ] {
        assert_eq!(
            request("www.neonlaw.com", path, reader)
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // The client's own task, conversation and chat; the firm's task for the lawyer stays out.
    let pg = PostgresDb::application().await.unwrap();
    let client_id = client.person_id.unwrap();
    for (title, assignee) in [
        ("Upload the signed lease", client_id),
        ("Review the lease", lawyer.person_id.unwrap()),
    ] {
        store::tasks::create(
            &pg,
            sibling.id,
            lawyer.person_id.unwrap(),
            &store::tasks::NewProjectTask {
                title: title.into(),
                body: None,
                assignee_id: Some(assignee),
                due_on: chrono::NaiveDate::from_ymd_opt(2020, 1, 2),
                filing: None,
            },
        )
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO inbox_conversation (id, firm_id, project_id, person_id, channel, external_address, \
         provider_account, subject, unread, inserted_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'email', 'client@example.com', 'firm@example.com', '', TRUE, now(), now())",
    )
    .bind(Uuid::now_v7())
    .bind(sibling.firm_id)
    .bind(sibling.id)
    .bind(client_id)
    .execute(pg.pool())
    .await
    .unwrap();
    store::assistant_chat::create(&pg, client_id).await.unwrap();
    for (page, shown, hidden) in [
        ("tasks", "Upload the signed lease", "Review the lease"),
        ("inbox", "(no subject)", "No messages"),
        ("chat", "Untitled chat", "You have no chats yet."),
    ] {
        let response = request(invited_host, &format!("/portal/client/{page}"), &client)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{page}");
        let html = response_text(response).await;
        assert!(
            html.contains(shown) && !html.contains(hidden),
            "{page}: {html}"
        );
    }
    // The lawyer's retainer report reads every open matter they reach; a client is refused.
    let retainers = request("www.neonlaw.com", "/app/api/retainers", &lawyer)
        .await
        .unwrap();
    assert_eq!(retainers.status(), StatusCode::OK);
    assert_eq!(retainers.headers()["cache-control"], "private, no-store");
    let retainers: serde_json::Value =
        serde_json::from_str(&response_text(retainers).await).unwrap();
    assert!(retainers["revisions"].is_array(), "{retainers}");
    assert!(retainers["unreadable_templates"].is_u64(), "{retainers}");
    let refused = request("www.neonlaw.com", "/app/api/retainers", &client)
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let own = request(invited_host, "/portal/client/documents", &client)
        .await
        .unwrap();
    assert_eq!(own.status(), StatusCode::OK);
    let own = response_text(own).await;
    assert!(own.contains("released-welcome.pdf") && !own.contains("internal-review.pdf"));
    assert!(own.contains("Sign out") && !own.contains("Viewing as"));
    // A host with none of the client's matters still opens the client's frame, empty.
    let elsewhere = request("www.neonlaw.com", "/portal/client/documents", &client)
        .await
        .unwrap();
    assert_eq!(elsewhere.status(), StatusCode::OK);
    let elsewhere = response_text(elsewhere).await;
    assert!(
        elsewhere.contains(r#"id="shell""#) && !elsewhere.contains("released-welcome.pdf"),
        "{elsewhere}"
    );
    {
        let path = url.path();
        let signed_out = fx
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("host", invited_host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            signed_out.headers()["location"],
            format!("/auth/login?return_to={path}")
        );
    }
    let landing = portal::oauth::post_login_landing(Role::Client, url.path());
    assert_eq!(landing, url.path());
    let page = request(invited_host, &landing, &client).await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = response_text(page).await;
    assert!(html.contains("brand-delete-your-data-tokens.css"));
    assert!(html.contains("/public/brand/delete-your-data/logo.svg"));
    assert!(html.contains("Work Product") && !html.contains("released-welcome.pdf"));
    let folder_path = format!("{}/documents?folder=Work%20Product", url.path());
    for (host, path, reader) in [
        (invited_host, folder_path.clone(), &client),
        (
            WORKSPACE_HOST,
            format!("{firm_path}/documents?folder=Work%20Product&as=client"),
            &lawyer,
        ),
    ] {
        let folder = request(host, &path, reader).await.unwrap();
        assert_eq!(folder.status(), StatusCode::OK);
        let folder = response_text(folder).await;
        assert!(folder.contains("released-welcome.pdf"));
        assert!(!folder.contains("internal-review.pdf") && !folder.contains("forge.example"));
    }
    assert!(!html.contains("internal-review.pdf") && !html.contains("forge.example"));
    assert_eq!(
        request("www.neonlaw.com", url.path(), &client)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let nonparticipant = store::persons::create(
        &fx.application_store,
        &store::persons::NewPerson::with_role(
            "Other Client",
            "other-client@example.com",
            Role::Client,
        ),
    )
    .await
    .unwrap();
    let other = login(&bearer(nonparticipant.id, Role::Client));
    assert_eq!(
        request(invited_host, url.path(), &other)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(WORKSPACE_HOST, &invitation_path, &login(&fx.outsider))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            "www.neonlaw.com",
            &format!("/app/api/projects/{}/portal-invitation", project.id),
            &client,
        )
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );
    for (host, visible, hidden) in [
        ("www.neonlaw.com", &project, &sibling),
        ("www.deleteyourdata.com", &sibling, &project),
    ] {
        let serves_app = host == "www.neonlaw.com";
        for path in ["/portal/projects?brand=all", "/app/api/projects"] {
            let response = request(host, path, &client).await.unwrap();
            if !serves_app && path.starts_with("/app") {
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{host}{path}");
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK, "{host}{path}");
            let body = response_text(response).await;
            assert!(
                body.contains(&visible.code) && !body.contains(&hidden.code),
                "{host}{path}"
            );
            if path.starts_with("/portal/projects") {
                assert!(body.contains(&format!("brand-{}-tokens.css", visible.brand)));
                assert!(body.contains(r#"data-navigator-workspace="client""#));
            }
        }
        for path in [
            format!("/portal/projects/{}", hidden.code),
            format!("/portal/projects/{}/documents.zip", hidden.code),
            format!("/app/api/projects/{}", hidden.id),
        ] {
            assert_eq!(
                request(host, &path, &client).await.unwrap().status(),
                StatusCode::NOT_FOUND,
                "{host}{path}"
            );
        }
        assert_eq!(
            request(host, &format!("/app/api/projects/{}", visible.id), &client)
                .await
                .unwrap()
                .status(),
            if serves_app {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            }
        );
    }
    let attorney_id = lawyer.person_id.unwrap();
    store::time_entries::create(
        &PostgresDb::application().await.unwrap(),
        sibling.id,
        attorney_id,
        &store::time_entries::NewTimeEntry {
            attorney_id,
            performed_on: chrono::Utc::now().date_naive(),
            minutes: 60,
            description: "Review the sample record".into(),
            activity: None,
            billable: true,
            rate_cents_per_hour: 40_000,
            source: store::time_entries::TimeEntrySource::Manual,
        },
    )
    .await
    .unwrap();
    let reports_path = webapp::lawyer_dashboard::reports::PATH;
    let profitability =
        scraper::Selector::parse(r#"[role="region"][aria-label="Profitability by matter"]"#)
            .unwrap();
    let matter_links = scraper::Selector::parse("tbody a[href]").unwrap();
    let finances_path = format!("/app/projects/{}/billing", sibling.code);
    for (firm, has_billing_activity) in [(sibling.firm_id.unwrap(), true), (Uuid::new_v4(), false)]
    {
        let response = request(
            WORKSPACE_HOST,
            &format!("{reports_path}?firm={firm}"),
            &lawyer,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page = scraper::Html::parse_document(&response_text(response).await);
        let section = page
            .select(&profitability)
            .next()
            .expect("matter profitability report");
        assert_eq!(
            section
                .select(&matter_links)
                .any(|link| link.attr("href") == Some(finances_path.as_str())),
            has_billing_activity
        );
    }
    for lower_tier in [&client, &clerk] {
        assert_ne!(
            request(WORKSPACE_HOST, reports_path, lower_tier)
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    for role in [
        &clerk,
        &lawyer,
        &login(&fx.participating_admin),
        &login(&fx.unassigned_owner),
    ] {
        for host in ["www.neonlaw.com", WORKSPACE_HOST] {
            let response = request(host, "/app/projects", role).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = response_text(response).await;
            assert!(body.contains(r#"data-navigator-workspace="firm""#));
            let document = scraper::Html::parse_document(&body);
            // The redesigned shell's firm switcher names the Firm, whichever Brand's host served the page.
            let switcher = scraper::Selector::parse("button.workspace").unwrap();
            assert!(
                document
                    .select(&switcher)
                    .next()
                    .is_some_and(|button| button
                        .text()
                        .collect::<String>()
                        .contains("Example Firm")),
                "workspace for {:?} at {host}",
                role.role
            );
            assert!(!body.contains("brand-neon-tokens.css"));
            assert!(!body.contains("brand-delete-your-data-tokens.css"));
            if matches!(role.role, Role::Clerk | Role::Lawyer) {
                assert!(body.contains(&project.code) && body.contains(&sibling.code));
            }
        }
    }
}

async fn project_with_collaboration_links(
    db: &store::application_store::ApplicationStore,
    fixture_project: Uuid,
    brand: &str,
    connected: bool,
) -> (Uuid, Uuid) {
    let (firm, admin) = store::test_support::seed_firm_with_new_brand(db, brand).await;
    store::projects::update_project(
        db,
        fixture_project,
        &store::projects::UpdateProjectCommand {
            firm_id: Some(firm),
            brand: Some(brand.into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::projects::add_participation(db, fixture_project, admin, "lawyer")
        .await
        .unwrap();
    if connected {
        connect_collaboration_providers(db, firm, admin).await;
    }
    (firm, admin)
}

async fn connect_collaboration_providers(
    db: &store::application_store::ApplicationStore,
    firm: Uuid,
    admin: Uuid,
) {
    use store::firm_secrets::{put, IntegrationProvider, IntegrationSecretKind, SecretPutRequest};

    let kms = cloud::FakeKms::new(
        "projects/fixture/locations/global/keyRings/runtime/cryptoKeys/integration",
    );
    for (provider, kind) in [
        (
            IntegrationProvider::Slack,
            IntegrationSecretKind::SlackBotToken,
        ),
        (
            IntegrationProvider::Notion,
            IntegrationSecretKind::NotionToken,
        ),
    ] {
        put(
            db,
            SecretPutRequest {
                actor_role: Role::Admin,
                actor_person_id: Some(admin),
                firm_id: firm,
                provider,
                kind,
                value: "synthetic-token",
            },
            &kms,
        )
        .await
        .unwrap();
    }
}

fn quarantine_slack_resources(project_code: &str, token: &str) -> Request<Body> {
    Request::post("/app/api/integrations/project-resources/quarantine")
        .header("authorization", token)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"project_code": project_code, "provider": "slack"}).to_string(),
        ))
        .unwrap()
}

async fn assert_collaboration_coordinates(
    fixture: &Fixture,
    project_id: Uuid,
    admin: Uuid,
    connected: bool,
) {
    let path = format!("/app/api/projects/{project_id}");
    let response = get(fixture, &path, Some(&bearer(admin, Role::Admin))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&response_text(response).await).unwrap();
    for field in [
        "internal_slack_channel_id",
        "external_slack_channel_url",
        "private_notion_page_url",
        "shared_notion_page_url",
    ] {
        assert_eq!(body[field].is_string(), connected, "{field}: {body}");
    }
}

#[tokio::test]
async fn collaboration_coordinates_are_firm_scoped_and_quarantine_is_audited() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let (disconnected, admin) =
            project_with_collaboration_links(db, fx.project_id, "disconnected", false).await;
        let other = store::test_support::seed_project(db, "Connected matter").await;
        let (connected, other_admin) =
            project_with_collaboration_links(db, other.id, "connected", true).await;
        let pg = PostgresDb::application().await.unwrap();
        sqlx::query(
            "UPDATE project SET external_slack_channel_url=$1, shared_notion_page_url=$2,
                internal_slack_channel_id=$3, private_notion_page_url=$4 WHERE id=ANY($5)",
        )
        .bind("https://slack.example/shared")
        .bind("https://notion.example/shared")
        .bind(INTERNAL_SLACK_ID)
        .bind(PRIVATE_NOTION)
        .bind(vec![fx.project_id, other.id])
        .execute(pg.pool())
        .await
        .unwrap();

        assert_collaboration_coordinates(&fx, fx.project_id, admin, false).await;
        assert_collaboration_coordinates(&fx, other.id, other_admin, true).await;

        let connected_handles = format!("/app/api/project-surfaces/{}", other.id);
        let response = get(
            &fx,
            &connected_handles,
            Some(&bearer(other_admin, Role::Admin)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response_text(response).await.contains(PRIVATE_NOTION));
        let cross_firm = get(&fx, &connected_handles, Some(&bearer(admin, Role::Admin))).await;
        assert_eq!(cross_firm.status(), StatusCode::NOT_FOUND);

        let denied = fx
            .app
            .clone()
            .oneshot(quarantine_slack_resources(
                &fx.project_code,
                &bearer(other_admin, Role::Admin),
            ))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);

        for outcome in ["quarantined", "no_references"] {
            let response = fx
                .app
                .clone()
                .oneshot(quarantine_slack_resources(
                    &fx.project_code,
                    &bearer(admin, Role::Admin),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(response_text(response).await.contains(outcome));
        }
        let current = store::projects::find_by_id(db, fx.project_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(current.firm_id, Some(disconnected));
        assert!(current.internal_slack_channel_id.is_none());
        assert!(current.external_slack_channel_url.is_none());
        assert_eq!(
            current.private_notion_page_url.as_deref(),
            Some(PRIVATE_NOTION)
        );
        let unaffected = store::projects::find_by_id(db, other.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(unaffected.firm_id, Some(connected));
        assert_eq!(
            unaffected.internal_slack_channel_id.as_deref(),
            Some(INTERNAL_SLACK_ID)
        );

        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT actor_person_id, detail FROM relationship_log
             WHERE project_id = $1 AND action = 'slack_references_quarantined'",
        )
        .bind(fx.project_id)
        .fetch_all(pg.pool())
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, admin);
        assert!(!rows[0].1.contains(INTERNAL_SLACK_ID));
    })
    .await;
}

/// The Firm-private integration coordinates are the reason
/// `/app/api/projects` serializes a narrower struct for a client caller.
/// Navigator stores an address only, so a leaked private Notion URL or a
/// private Slack channel id is a live handle to firm-only work product on a
/// matter the client is otherwise entitled to read — the row is in scope and
/// the coordinate is not. The paired assertion on the lawyer payload is what
/// keeps this a redaction rather than a column nobody reads.
#[tokio::test]
async fn a_client_project_payload_redacts_the_firm_private_coordinates() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        // Retain the default Brand host so the connected client can read its Project.
        let db = &fx.application_store;
        let firm = store::firms::firm_id_for_brand_key(db, "neon")
            .await
            .unwrap()
            .unwrap();
        let admin = store::firms::memberships_for_firm(db, firm)
            .await
            .unwrap()
            .into_iter()
            .find(|membership| membership.is_dri)
            .unwrap()
            .person_id;
        connect_collaboration_providers(db, firm, admin).await;

        let client_view = project_json(&fx, Some(&fx.client)).await;
        for field in [
            "private_notion_page_url",
            "internal_slack_channel_id",
            "internal_slack_channel_url",
            "calendar_id",
            "firm_id",
            "repository_url",
            "drive_folder_id",
            "git_initialized_at",
            "forge_provisioned_at",
            "closed_at",
        ] {
            assert!(
                client_view.get(field).is_none(),
                "a client payload must not carry `{field}`: {client_view}"
            );
        }
        assert_eq!(
            client_view.get("code").and_then(serde_json::Value::as_str),
            Some(fx.project_code.as_str()),
            "the client still reads the matter itself"
        );
        assert_eq!(
            client_view
                .get("booking_url")
                .and_then(serde_json::Value::as_str),
            Some(BOOKING_URL),
            "the client reads the booking link: {client_view}"
        );

        let firm_view = project_json(&fx, Some(&fx.lawyer)).await;
        assert_eq!(
            firm_view
                .get("private_notion_page_url")
                .and_then(serde_json::Value::as_str),
            Some(PRIVATE_NOTION),
            "the firm tier still reads the private page: {firm_view}"
        );
        assert_eq!(
            firm_view
                .get("internal_slack_channel_id")
                .and_then(serde_json::Value::as_str),
            Some(INTERNAL_SLACK_ID),
            "the firm tier still reads the private channel id: {firm_view}"
        );
        assert_eq!(
            firm_view
                .get("calendar_id")
                .and_then(serde_json::Value::as_str),
            Some(PROJECT_CALENDAR),
            "the firm tier still reads the calendar id: {firm_view}"
        );
    })
    .await;
}

#[tokio::test]
async fn document_revisions_keep_deleted_history_without_an_operative_revision() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let slug = "research-note.txt";
        let args = store::documents::IngestArgs {
            project_id: fx.project_id,
            source: store::documents::source::UPLOAD,
            filename: slug,
            kind: "memo",
            content_type: "text/plain",
            description: None,
            secondary_storage_key: None,
            visibility: store::documents::visibility::CLIENT,
        };
        let identity = store::documents::DocumentIdentity {
            slug: Some(slug),
            published_at: Some("2026-09-04T12:00:00Z"),
            ..Default::default()
        };
        let mut latest = Uuid::nil();
        for bytes in [b"Synthetic draft 1.", b"Synthetic draft 2."] {
            let store::assets::Filed::Revision(document) = store::assets::file_revision(
                &fx.application_store,
                &fx.storage,
                &args,
                &identity,
                bytes,
            )
            .await
            .unwrap() else {
                panic!("expected a new revision");
            };
            latest = document.asset_id;
        }

        let path = format!(
            "/app/api/projects/{}/documents/revisions?slug={slug}",
            fx.project_id
        );
        let response = get(&fx, &path, Some(&fx.client)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let client: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let visible = client["revisions"].as_array().unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0]["version"], 1);
        assert_eq!(visible[0]["operative"], true);
        assert_eq!(visible[0]["asset_id"], latest.to_string());

        let lawyer = store::persons::find_by_email_ci(&fx.application_store, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        store::assets::soft_delete(
            &fx.application_store,
            fx.project_id,
            latest,
            lawyer.id,
            None,
            chrono::Utc::now(),
        )
        .await
        .unwrap();

        let response = get(&fx, &path, Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let lawyer: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let history = lawyer["revisions"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0]["asset_id"], latest.to_string());
        assert_eq!(history[0]["version"], 2);
        assert_eq!(history[1]["version"], 1);
        assert!(history
            .iter()
            .all(|row| row["deleted_at"].is_string() && row["operative"] == false));
        for auth in [&fx.client, &fx.outsider] {
            assert_eq!(
                get(&fx, &path, Some(auth)).await.status(),
                StatusCode::NOT_FOUND
            );
        }
    })
    .await;
}

#[tokio::test]
async fn matter_reads_are_scoped() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pid = fx.project_id;

        for path in [
            format!("/app/api/projects/{pid}"),
            format!("/app/api/projects/{pid}/participants"),
            format!("/app/api/projects/{pid}/notations"),
            format!("/app/api/notations/{}", fx.notation_id),
        ] {
            assert_eq!(
                get(&fx, &path, Some(&fx.lawyer)).await.status(),
                StatusCode::OK,
                "{path}"
            );
            assert_eq!(
                get(&fx, &path, Some(&fx.outsider)).await.status(),
                StatusCode::NOT_FOUND,
                "{path} out of scope"
            );
            assert_eq!(
                get(&fx, &path, None).await.status(),
                StatusCode::UNAUTHORIZED,
                "{path} anon"
            );
        }

        // A client on the matter reads it too.
        assert_eq!(
            get(&fx, &format!("/app/api/projects/{pid}"), Some(&fx.client))
                .await
                .status(),
            StatusCode::OK
        );
    })
    .await;
}

#[tokio::test]
async fn notation_answers_are_lawyer_only_and_matter_scoped() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let path = format!("/app/api/notations/{}/answers", fx.notation_id);

        assert_eq!(
            get(&fx, &path, Some(&fx.lawyer)).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            get(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&fx, &path, Some(&fx.outsider)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One fixture drives the report and its Project access boundary.
async fn project_notation_answers_show_latest_answers_and_unanswered_route_questions() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let notation = store::notations::find_by_id(db, fx.notation_id)
            .await
            .unwrap()
            .unwrap();
        let snapshot = serde_json::json!({
            "spec": {
                "BEGIN": {"_": "custom_text__terms"},
                "custom_text__terms": {"_": "custom_text__next_step"},
                "custom_text__next_step": {"_": "END"},
                "END": {}
            },
            "prompts": {"next_step": "What happens next?"}
        });
        let second = store::notations::create(
            db,
            &store::notations::NewNotation::new(
                notation.template_id,
                notation.person_id,
                fx.project_id,
                "BEGIN",
            )
            .with_questionnaire_snapshot(snapshot.clone()),
        )
        .await
        .unwrap();
        let unpinned = store::notations::create(
            db,
            &store::notations::NewNotation::new(
                notation.template_id,
                notation.person_id,
                fx.project_id,
                "BEGIN",
            ),
        )
        .await
        .unwrap();
        store::notations::update_questionnaire_snapshot(db, fx.notation_id, snapshot)
            .await
            .unwrap();
        let question = store::questions::find_or_create(
            db,
            &store::questions::NewQuestion::new("custom_text", "What terms apply?", "string"),
        )
        .await
        .unwrap();
        for (id, value) in [
            (fx.notation_id, "Earlier terms"),
            (fx.notation_id, "Corrected terms"),
            (second.id, "Other terms"),
            (unpinned.id, "Saved unpinned terms"),
        ] {
            store::answers::record(
                db,
                &store::answers::NewAnswer::new(
                    question.id,
                    notation.person_id,
                    store::answers::primitive(value),
                )
                .in_notation(id, "custom_text__terms"),
            )
            .await
            .unwrap();
        }

        let path = format!("/app/api/projects/{}/notation-answers", fx.project_id);
        let response = get(&fx, &path, Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            report["question_routes_unavailable"],
            serde_json::json!([unpinned.id])
        );
        let rows = report["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().any(|row| row["answer"] == "Other terms"));
        assert!(rows
            .iter()
            .any(|row| row["answer"] == "Saved unpinned terms"));
        assert!(!rows.iter().any(|row| row["answer"] == "Earlier terms"));

        let selected = format!("{path}?notation={}", fx.notation_id);
        let response = get(&fx, &selected, Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["question_routes_unavailable"], serde_json::json!([]));
        let rows = report["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let answered = rows
            .iter()
            .find(|row| row["answer"] == "Corrected terms")
            .unwrap();
        assert_eq!(answered["question_code"], "custom_text__terms");
        assert_eq!(answered["source"], "lawyer");
        assert!(answered["answered_at"].is_string());
        let unanswered = rows.iter().find(|row| row["answer"].is_null()).unwrap();
        assert_eq!(unanswered["question_code"], "custom_text__next_step");
        assert_eq!(unanswered["prompt"], "What happens next?");
        assert!(unanswered["source"].is_null());

        let project = store::projects::find_by_id(db, fx.project_id)
            .await
            .unwrap()
            .unwrap();
        let other_project = store::test_support::seed_project_on_firm(
            db,
            project.firm_id,
            "Synthetic second Project",
        )
        .await;
        let foreign = store::notations::create(
            db,
            &store::notations::NewNotation::new(
                notation.template_id,
                notation.person_id,
                other_project.id,
                "BEGIN",
            ),
        )
        .await
        .unwrap();
        let other_notation = format!("{path}?notation={}", foreign.id);
        assert_eq!(
            get(&fx, &other_notation, Some(&fx.lawyer)).await.status(),
            StatusCode::NOT_FOUND
        );
        for bearer in [&fx.outsider, &fx.unassigned_owner, &fx.unassigned_admin] {
            assert_eq!(
                get(&fx, &selected, Some(bearer)).await.status(),
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(
            get(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

/// A one-matter input, enough to produce a stored finance aggregate.
fn finance_report(run_id: &str) -> store::finance_aggregate::FinanceReport {
    use store::finance_aggregate::{
        aggregate, AttorneyRef, FinanceInput, MatterRow, Parameters, StateRef, VerticalRef,
    };
    let input = FinanceInput {
        states: vec![StateRef {
            code: "A".into(),
            name: "State A".into(),
        }],
        verticals: vec![VerticalRef {
            key: "v".into(),
            name: "Vertical".into(),
        }],
        attorneys: vec![AttorneyRef {
            id: "atty-01".into(),
            name: "Sample Attorney".into(),
            home_state: "A".into(),
        }],
        months: vec!["2025-10".into()],
        matters: vec![MatterRow {
            id: "m-1".into(),
            month: "2025-10".into(),
            state: "A".into(),
            vertical: "v".into(),
            lead: "atty-01".into(),
            rain_maker: "atty-01".into(),
            billed_cents: 1_200_000,
            collected_cents: 1_000_000,
        }],
    };
    aggregate(&input, Parameters::default(), run_id, chrono::Utc::now()).unwrap()
}

async fn post(fx: &Fixture, path: &str, auth: Option<&str>) -> axum::http::Response<Body> {
    let mut req = Request::builder().method("POST").uri(path);
    if let Some(auth) = auth {
        req = req.header("authorization", auth);
    }
    fx.app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn finance_read_is_404_until_a_run_stores_a_result_then_matches_the_contract() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let path = format!("/app/api/projects/{}/finance", fx.project_id);

        assert_eq!(
            get(&fx, &path, Some(&fx.lawyer)).await.status(),
            StatusCode::NOT_FOUND,
            "no run yet: the portal falls back to its fixture on a 404"
        );

        store::finance_aggregate::upsert(
            &fx.application_store,
            fx.project_id,
            &finance_report("run-1"),
        )
        .await
        .unwrap();

        for bearer in [&fx.lawyer, &fx.client] {
            let resp = get(&fx, &path, Some(bearer)).await;
            assert_eq!(resp.status(), StatusCode::OK);
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(report["source"], "workflow");
            assert_eq!(report["run_id"], "run-1");
            assert_eq!(report["totals"]["collected_cents"], 1_000_000);
            assert_eq!(report["totals"]["overhead_cents"], 280_000);
            assert_eq!(report["by_attorney"][0]["home_state"], "A");
        }

        // Same scope rule as the other Project reads: a miss is a bare 404.
        assert_eq!(
            get(&fx, &path, Some(&fx.outsider)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn finance_run_is_lawyer_tier_and_matter_scoped() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let path = format!("/app/api/projects/{}/finance/run", fx.project_id);

        assert_eq!(
            post(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(&fx, &path, Some(&fx.clerk)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(&fx, &path, Some(&fx.outsider)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

fn commit_board_sources(fx: &Fixture, files: &[(&str, &[u8])]) {
    repo_store()
        .commit_as_code(
            &fx.project_code,
            repos::Author {
                name: "Synthetic Lawyer",
                email: "lawyer@example.com",
            },
            "update synthetic blueprints",
            files,
        )
        .unwrap();
}

async fn inventory_json(fx: &Fixture) -> serde_json::Value {
    let path = format!("/app/api/projects/{}/notation-inventory", fx.project_id);
    let response = get(fx, &path, Some(&fx.lawyer)).await;
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn notation_inventory_lists_unpersisted_repository_blueprints_and_current_workflows() {
    store::test_support::with_postgres(async {
    let fx = build_fixture().await;
    let body = b"---\nkind: memo\nworkflow:\n  BEGIN:\n    created: lawyer_review\n  lawyer_review:\n    approved: END\n  END: {}\n---\n\nSynthetic draft.\n";
    commit_board_sources(
        &fx,
        &[
            ("drafts/alpha.md", body),
            ("drafts/beta.md", body),
            ("drafts/gamma.md", body),
        ],
    );
    let templates_before = store::templates::list_for_project(&fx.application_store, fx.project_id)
        .await
        .unwrap();
    let inventory = inventory_json(&fx).await;
    let rows = inventory.as_array().unwrap();
    for code in ["alpha", "beta", "gamma"] {
        let row = rows
            .iter()
            .find(|row| row["template_code"] == code)
            .expect("repository blueprint is visible before a run");
        assert!(row["notation_id"].is_null());
        assert_eq!(
            row["workflow_states"],
            serde_json::json!(["BEGIN", "lawyer_review", "END"])
        );
    }
    assert_eq!(
        rows.len(),
        4,
        "three repository blueprints plus the fixture run"
    );
    assert_eq!(
        store::templates::list_for_project(&fx.application_store, fx.project_id)
            .await
            .unwrap(),
        templates_before,
        "listing must not persist templates"
    );
    assert_eq!(
        store::notations::list_by_project(&fx.application_store, fx.project_id)
            .await
            .unwrap()
            .len(),
        1,
        "listing must not create a run"
    );

    let revised = String::from_utf8(body.to_vec()).unwrap().replace(
        "    approved: END",
        "    approved: generate_pdf__memo\n  generate_pdf__memo:\n    pdf_persisted: END",
    );
    commit_board_sources(&fx, &[("drafts/beta.md", revised.as_bytes())]);
    let refreshed = inventory_json(&fx).await;
    let beta = refreshed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["template_code"] == "beta")
        .unwrap();
    assert_eq!(
        beta["workflow_states"],
        serde_json::json!(["BEGIN", "lawyer_review", "generate_pdf__memo", "END"])
    );
    }).await;
}

#[tokio::test]
async fn notation_inventory_keeps_started_workflows_pinned_when_repository_main_changes() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let body = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
        commit_board_sources(&fx, &[("drafts/onboarding__letter.md", body.as_bytes())]);
        let pinned = store::template_source::persist_from_repo(
            &fx.application_store,
            &fx.storage,
            &repo_store(),
            fx.project_id,
            "onboarding__letter",
        )
        .await
        .unwrap()
        .template;
        let respondent = store::notations::find_by_id(&fx.application_store, fx.notation_id)
            .await
            .unwrap()
            .unwrap()
            .person_id;
        let run = store::notations::create(
            &fx.application_store,
            &store::notations::NewNotation::new(
                pinned.id,
                respondent,
                fx.project_id,
                "lawyer_review",
            ),
        )
        .await
        .unwrap();
        let inventory = inventory_json(&fx).await;
        let same: Vec<_> = inventory
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["template_code"] == "onboarding__letter")
            .collect();
        assert_eq!(
            same.len(),
            1,
            "an already started source version must not gain a duplicate no-run row"
        );
        assert_eq!(same[0]["notation_id"], run.id.to_string());

        let revised = body.replace("generate_pdf__retainer_pdf", "generate_pdf__engagement_pdf");
        commit_board_sources(&fx, &[("drafts/onboarding__letter.md", revised.as_bytes())]);
        let inventory = inventory_json(&fx).await;
        let same: Vec<_> = inventory
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["template_code"] == "onboarding__letter")
            .collect();
        assert_eq!(same.len(), 2);
        let started = same
            .iter()
            .find(|row| row["notation_id"] == run.id.to_string())
            .unwrap();
        let current = same
            .iter()
            .find(|row| row["notation_id"].is_null())
            .unwrap();
        assert!(started["workflow_states"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("generate_pdf__retainer_pdf")));
        assert!(started["template_stale"].as_bool().unwrap());
        assert!(current["workflow_states"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("generate_pdf__engagement_pdf")));
        assert!(!current["template_stale"].as_bool().unwrap());
        assert_eq!(
            store::templates::resolve(
                &fx.application_store,
                Some(fx.project_id),
                "onboarding__letter"
            )
            .await
            .unwrap()
            .unwrap()
            .id,
            pinned.id,
            "reading main must not replace the persisted version"
        );
    })
    .await;
}

/// LAW-530: with no Project repository this deployment can read, a run is
/// stale against the store's current Draft version, and against the Brand
/// whose letterhead a render for the Project now uses.
#[tokio::test]
async fn notation_inventory_flags_a_stale_render_without_a_readable_repository() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let body = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
        let persist = |source: String, commit: char| {
            store::template_source::persist_contents(
                &fx.application_store,
                &fx.storage,
                fx.project_id,
                "onboarding__letter",
                source,
                commit.to_string().repeat(40),
            )
        };
        let first = persist(body.to_owned(), 'a').await.unwrap().template;
        let respondent = store::notations::find_by_id(&fx.application_store, fx.notation_id)
            .await
            .unwrap()
            .unwrap()
            .person_id;
        let run = store::notations::create(
            &fx.application_store,
            &store::notations::NewNotation::new(
                first.id,
                respondent,
                fx.project_id,
                "lawyer_review",
            ),
        )
        .await
        .unwrap();
        let stale = |inventory: serde_json::Value| {
            inventory
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["notation_id"] == run.id.to_string())
                .unwrap()["template_stale"]
                .as_bool()
                .unwrap()
        };
        assert!(!stale(inventory_json(&fx).await));

        let rendered_on = |brand: &'static str| {
            store::notations::record_render(&fx.application_store, run.id, Some(brand), None)
        };
        rendered_on("guieb-shook").await.unwrap();
        assert!(
            stale(inventory_json(&fx).await),
            "rendered on another Brand"
        );
        rendered_on("neon").await.unwrap();
        assert!(!stale(inventory_json(&fx).await));

        let revised = format!("{body}\nA revised closing paragraph.\n");
        persist(revised, 'b').await.unwrap();
        assert!(stale(inventory_json(&fx).await), "the Draft changed");
    })
    .await;
}

#[tokio::test]
async fn notation_inventory_flags_a_run_without_a_pinned_digest_through_the_template_binding() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let body = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
        commit_board_sources(&fx, &[("drafts/onboarding__letter.md", body.as_bytes())]);
        let pinned = store::template_source::persist_from_repo(
            &fx.application_store,
            &fx.storage,
            &repo_store(),
            fx.project_id,
            "onboarding__letter",
        )
        .await
        .unwrap()
        .template;
        let respondent = store::notations::find_by_id(&fx.application_store, fx.notation_id)
            .await
            .unwrap()
            .unwrap()
            .person_id;
        let run = store::notations::create(
            &fx.application_store,
            &store::notations::NewNotation::new(
                pinned.id,
                respondent,
                fx.project_id,
                "lawyer_review",
            ),
        )
        .await
        .unwrap();
        // A run opened before per-run digests existed carries no pinned
        // digest of its own; staleness must still resolve through the
        // store-template binding it was opened against.
        sqlx::query("UPDATE notation SET template_body_sha256 = NULL WHERE id = $1")
            .bind(run.id)
            .execute(PostgresDb::application().await.unwrap().pool())
            .await
            .unwrap();
        let revised = body.replace("generate_pdf__retainer_pdf", "generate_pdf__engagement_pdf");
        commit_board_sources(&fx, &[("drafts/onboarding__letter.md", revised.as_bytes())]);
        let inventory = inventory_json(&fx).await;
        let started: Vec<_> = inventory
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| {
                row["template_code"] == "onboarding__letter" && !row["notation_id"].is_null()
            })
            .collect();
        assert_eq!(started.len(), 1);
        assert!(
            started[0]["template_stale"].as_bool().unwrap(),
            "a run without its own digest must still flag stale through the template binding"
        );
    })
    .await;
}

#[tokio::test]
async fn notation_inventory_distinguishes_unreadable_repository_and_invalid_draft() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        std::fs::write(
            repo_store().path_for_code(&fx.project_code),
            "not a repository",
        )
        .unwrap();
        let path = format!("/app/api/projects/{}/notation-inventory", fx.project_id);
        assert_eq!(
            get(&fx, &path, Some(&fx.lawyer)).await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        std::fs::remove_file(repo_store().path_for_code(&fx.project_code)).unwrap();
        commit_board_sources(
            &fx,
            &[(
                "drafts/broken.md",
                b"---\nkind: memo\nworkflow: invalid\n---\n\nSynthetic draft.\n",
            )],
        );
        let inventory = inventory_json(&fx).await;
        let broken = inventory
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["template_code"] == "broken")
            .unwrap();
        assert!(broken["notation_id"].is_null());
        assert_eq!(broken["current_state"], "published_draft_invalid");
        assert_eq!(broken["workflow_states"], serde_json::json!([]));
    })
    .await;
}

#[tokio::test]
async fn notation_inventory_reads_a_never_pushed_matter_without_creating_its_repository() {
    store::test_support::with_postgres(async {
        // The deployed `neon` image has no `git`, so the board must not provision
        // a bare repository just to find it empty (release 26.10.26's KIND gate).
        let fx = build_fixture().await;
        let path = format!("/app/api/projects/{}/notation-inventory", fx.project_id);
        assert_eq!(
            get(&fx, &path, Some(&fx.lawyer)).await.status(),
            StatusCode::OK
        );
        assert!(
            !repo_store().path_for_code(&fx.project_code).exists(),
            "reading the board must not create the Project repository"
        );
    })
    .await;
}

#[tokio::test]
async fn notation_inventory_is_lawyer_only_and_matter_scoped() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let path = format!("/app/api/projects/{}/notation-inventory", fx.project_id);

        let lawyer_inventory = get(&fx, &path, Some(&fx.lawyer)).await;
        assert_eq!(lawyer_inventory.status(), StatusCode::OK);
        let body = lawyer_inventory
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let inventory: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(inventory.as_array().unwrap().len(), 1);
        assert_eq!(inventory[0]["notation_id"], fx.notation_id.to_string());
        assert_eq!(inventory[0]["template_code"], "test__read_walk");
        assert_eq!(inventory[0]["respondent_email"], "client@example.com");

        assert_eq!(
            get(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&fx, &path, Some(&fx.outsider)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

/// The notation inventory and the filed answers are matter *content*, so the
/// participation ledger scopes them for every tier — Owner and Admin included
/// (ENG-81). Route admission is where a privileged tier skips project-scoping;
/// it is not a key to a matter's work product. An unassigned Owner or Admin
/// therefore gets the same 404 an unassigned Lawyer gets, and the fact that
/// they could name the matter's UUID changes nothing.
#[tokio::test]
async fn private_notation_reads_require_participation_from_every_tier() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let inventory = format!("/app/api/projects/{}/notation-inventory", fx.project_id);
        let answers = format!("/app/api/notations/{}/answers", fx.notation_id);
        let review = format!(
            "/app/lawyer/notations/{}/review?format=json",
            fx.notation_id
        );

        for path in [&inventory, &answers, &review] {
            for (label, auth) in [
                ("unassigned owner", &fx.unassigned_owner),
                ("unassigned admin", &fx.unassigned_admin),
                ("unassigned lawyer", &fx.outsider),
            ] {
                assert_eq!(
                    get(&fx, path, Some(auth)).await.status(),
                    StatusCode::NOT_FOUND,
                    "{label} must not read {path} without a participation row"
                );
            }

            assert_eq!(
                get(&fx, path, Some(&fx.participating_admin)).await.status(),
                StatusCode::OK,
                "an admin seated on the matter still reads {path}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn clause_usage_reports_pinned_templates_and_notations_only_on_participating_projects() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        store::clauses::seed(&pg, &rules::clauses::library_clauses().unwrap())
            .await
            .unwrap();
        let project = store::projects::find_by_id(db, fx.project_id).await.unwrap().unwrap();
        let arbitration_project =
            store::test_support::seed_project_on_firm(db, project.firm_id, "Synthetic arbitration Project").await;
        let unrelated =
            store::test_support::seed_project_on_firm(db, project.firm_id, "Synthetic outside Project").await;
        let lawyer = store::persons::find_by_email_ci(db, "lawyer@example.com").await.unwrap().unwrap();
        store::projects::add_participation(db, arbitration_project.id, lawyer.id, "lawyer")
            .await
            .unwrap();
        let respondent = store::notations::find_by_id(db, fx.notation_id).await.unwrap().unwrap().person_id;
        let onboarding = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
        let arbitration_only = onboarding
            .replace("  conflicts:\n    source: engagement_conflicts@1\n", "")
            .replace("## XI. Conflicts\n\n{{> conflicts}}\n\n", "");
        let technology = onboarding
            .replace("workflow:", "  technology:\n    source: engagement_technology@1\n    inputs:\n      law: custom_single_choice__governing_law\nworkflow:")
            + "\n{{> technology}}\n";
        for (project_id, source) in [
            (fx.project_id, technology.as_str()),
            (arbitration_project.id, arbitration_only.as_str()),
            (unrelated.id, technology.as_str()),
        ] {
            let template = store::template_source::persist_contents(
                db, &fx.storage, project_id, "onboarding__letter", source.into(), "a".repeat(40),
            )
            .await
            .unwrap()
            .template;
            store::notations::create(
                db,
                &store::notations::NewNotation::new(template.id, respondent, project_id, "lawyer_review"),
            )
            .await
            .unwrap();
        }

        let path = "/app/api/clauses/engagement_technology/usage";
        let report = get(&fx, path, Some(&fx.lawyer)).await;
        assert_eq!(report.status(), StatusCode::OK);
        let bytes = report.into_body().collect().await.unwrap().to_bytes();
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for field in ["templates", "notations"] {
            let pins = report["versions"]["1"][field].as_array().unwrap();
            assert_eq!(pins.len(), 1);
            assert_eq!(pins[0]["project"], fx.project_code);
        }
        assert_eq!(report["arbitration_only"][0]["project"], arbitration_project.code);
        assert_eq!(report["arbitration_only"].as_array().unwrap().len(), 1);
        let outside = get(&fx, path, Some(&fx.outsider)).await;
        assert_eq!(outside.status(), StatusCode::OK);
        let bytes = outside.into_body().collect().await.unwrap().to_bytes();
        let outside: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(outside["versions"], serde_json::json!({}));
        assert_eq!(outside["arbitration_only"], serde_json::json!([]));
        assert_eq!(get(&fx, path, Some(&fx.client)).await.status(), StatusCode::FORBIDDEN);
    })
    .await;
}

/// Clerk is the supervised non-lawyer tier, not a narrower Lawyer, so it is
/// refused at the extractor rather than scoped at the matter — 403, not 404.
#[tokio::test]
async fn private_notation_reads_refuse_the_clerk_tier() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;

        for path in [
            format!("/app/api/projects/{}/notation-inventory", fx.project_id),
            format!("/app/api/notations/{}/answers", fx.notation_id),
        ] {
            assert_eq!(
                get(&fx, &path, Some(&fx.clerk)).await.status(),
                StatusCode::FORBIDDEN,
                "{path} is lawyer-tier, and a clerk is not lawyer tier"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn playbook_reads_are_lawyer_only() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;

        let list = get(&fx, "/app/api/playbooks", Some(&fx.lawyer)).await;
        assert_eq!(list.status(), StatusCode::OK);
        assert_eq!(json_array_len(list).await, 1);

        assert_eq!(
            get(&fx, "/app/api/playbooks", Some(&fx.client))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&fx, "/app/api/playbooks", None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn contract_review_read_is_gated() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        // No review seeded; an unknown id is 404 for a lawyer, 403 for a client, 401
        // for anonymous — exercising the tier gate and the non-disclosing miss.
        let path = format!("/app/api/contract-reviews/{}", Uuid::now_v7());
        assert_eq!(
            get(&fx, &path, Some(&fx.lawyer)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&fx, &path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn people_primary_email_attestation_requires_an_admin_session() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let person = store::persons::find_by_email_ci(&fx.application_store, "client@example.com")
            .await
            .unwrap()
            .unwrap();
        let path = format!("/app/api/people/{}/primary-email", person.id);
        for (auth, status, error) in [
            (None, StatusCode::UNAUTHORIZED, "unauthenticated"),
            (Some(fx.lawyer.as_str()), StatusCode::FORBIDDEN, "forbidden"),
        ] {
            let mut request =
                Request::patch(path.as_str()).header("content-type", "application/json");
            if let Some(auth) = auth {
                request = request.header("authorization", auth);
            }
            let response = fx
                .app
                .clone()
                .oneshot(
                    request
                        .body(Body::from(r#"{"email":"attested-client@example.test"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], error);
        }
    })
    .await;
}

#[tokio::test]
async fn people_merge_preserves_billing_history_and_reports_conflict_to_lawyer() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let dropped = store::persons::create(
            &fx.application_store,
            &store::persons::NewPerson::with_role(
                "Synthetic billing author", "billing-author@example.test", Role::Lawyer,
            ),
        ).await.unwrap();
        store::projects::add_participation(&fx.application_store, fx.project_id, dropped.id, "lawyer")
            .await.unwrap();
        let annotation = store::billing_annotations::Annotation {
            id: Uuid::new_v4(), change_id: "k".repeat(32), commit_id: "a".repeat(40),
            tenths: 2, performed_on: "2026-11-21".parse().unwrap(),
        };
        store::billing_annotations::stage(&pg, fx.project_id, dropped.id, &annotation)
            .await.unwrap();
        store::persons::set_role(&fx.application_store, dropped.id, Role::Client)
            .await.unwrap().unwrap();
        let before: serde_json::Value = sqlx::query_scalar(
            "SELECT to_jsonb(a) FROM billing_annotation a WHERE id=$1",
        ).bind(annotation.id).fetch_one(pg.pool()).await.unwrap();
        for (auth, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(fx.client.as_str()), StatusCode::FORBIDDEN),
            (Some(fx.lawyer.as_str()), StatusCode::CONFLICT),
        ] {
            let mut request = Request::builder().method("POST").uri("/app/api/people/merge")
                .header("content-type", "application/json");
            if let Some(auth) = auth {
                request = request.header("authorization", auth);
            }
            let response = fx.app.clone().oneshot(request.body(Body::from(
                serde_json::json!({"keep":"client@example.com","drop":"billing-author@example.test"}).to_string(),
            )).unwrap()).await.unwrap();
            assert_eq!(response.status(), expected);
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if expected == StatusCode::CONFLICT {
                assert_eq!(body["error"], "retained_billing_history");
            }
        }
        let after: serde_json::Value = sqlx::query_scalar(
            "SELECT to_jsonb(a) FROM billing_annotation a WHERE id=$1",
        ).bind(annotation.id).fetch_one(pg.pool()).await.unwrap();
        assert_eq!(after, before);
        for email in ["client@example.com", "billing-author@example.test"] {
            assert!(store::persons::find_by_email_ci(&fx.application_store, email).await.unwrap().is_some());
        }
    }).await;
}

async fn document_status(fx: &Fixture, code: &str, auth: Option<&str>, upload: bool) -> StatusCode {
    let suffix = if upload {
        "documents/upload"
    } else {
        "documents.zip"
    };
    let mut request = Request::builder()
        .method(if upload { "POST" } else { "GET" })
        .uri(format!("/app/projects/{code}/{suffix}"));
    let mut csrf = None;
    if let Some(auth) = auth {
        if upload {
            let token = auth.strip_prefix("Bearer ").unwrap();
            let session = SessionStore::new(KEY).decode(token).unwrap();
            request = request.header(
                "cookie",
                format!("{}={token}", portal::session::SESSION_COOKIE_NAME),
            );
            csrf = Some(session.csrf_token);
        } else {
            request = request.header("authorization", auth);
        }
    }
    let body = if upload {
        request = request.header(
            "content-type",
            "multipart/form-data; boundary=project-lookup",
        );
        Body::from(csrf.map_or_else(
            || "--project-lookup--\r\n".to_owned(),
            |token| format!("--project-lookup\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{token}\r\n--project-lookup--\r\n"),
        ))
    } else {
        Body::empty()
    };
    fx.app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
        .status()
}

async fn assert_document_project_query_failure(upload: bool) {
    let fx = build_fixture().await;
    let success = if upload {
        StatusCode::SEE_OTHER
    } else {
        StatusCode::OK
    };
    assert_eq!(
        document_status(&fx, &fx.project_code, Some(&fx.lawyer), upload).await,
        success
    );
    for code in [fx.project_code.as_str(), "missing-project", "new"] {
        assert_eq!(
            document_status(&fx, code, Some(&fx.outsider), upload).await,
            StatusCode::NOT_FOUND
        );
    }
    for code in ["missing-project", "new"] {
        assert_eq!(
            document_status(&fx, code, Some(&fx.lawyer), upload).await,
            StatusCode::NOT_FOUND
        );
    }
    // The mounted session boundary redirects an anonymous browser before the
    // handler; a Project storage fault must not replace that private response.
    let anonymous = document_status(&fx, &fx.project_code, None, upload).await;
    assert_eq!(anonymous, StatusCode::SEE_OTHER);
    if upload {
        let token = fx.lawyer.strip_prefix("Bearer ").unwrap();
        let request = Request::builder()
            .method("POST")
            .uri(format!(
                "/app/projects/{}/documents/upload",
                fx.project_code
            ))
            .header(
                "cookie",
                format!("{}={token}", portal::session::SESSION_COOKIE_NAME),
            )
            .header(
                "content-type",
                "multipart/form-data; boundary=project-lookup",
            )
            .body(Body::from("--project-lookup--\r\n"))
            .unwrap();
        assert_eq!(
            fx.app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let pg = PostgresDb::application().await.unwrap();
    // Break only the Project lookup, after proving the real bearer session and
    // participation work. Authentication and all other tables remain intact.
    sqlx::query("ALTER TABLE project RENAME COLUMN code TO unavailable_code")
        .execute(pg.pool())
        .await
        .unwrap();
    assert!(PostgresDb::application().await.is_ok());
    assert!(
        store::projects::find_by_code(&fx.application_store, &fx.project_code)
            .await
            .is_err()
    );
    assert_eq!(
        document_status(&fx, &fx.project_code, Some(&fx.lawyer), upload).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        document_status(&fx, &fx.project_code, None, upload).await,
        anonymous
    );
    assert_eq!(
        document_status(&fx, "new", Some(&fx.lawyer), upload).await,
        StatusCode::NOT_FOUND
    );
    sqlx::query("ALTER TABLE project RENAME COLUMN unavailable_code TO code")
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        document_status(&fx, &fx.project_code, Some(&fx.lawyer), upload).await,
        success
    );
}

#[tokio::test]
async fn documents_zip_reports_project_query_failure_after_authentication() {
    store::test_support::with_postgres(assert_document_project_query_failure(false)).await;
}

#[tokio::test]
async fn document_upload_reports_project_query_failure_after_authentication() {
    store::test_support::with_postgres(assert_document_project_query_failure(true)).await;
}

async fn merge_route(
    fx: &Fixture,
    keep: &str,
    drop: &str,
    auth: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method("POST")
        .uri("/app/api/people/merge")
        .header("content-type", "application/json");
    if let Some(auth) = auth {
        request = request.header("authorization", auth);
    }
    fx.app
        .clone()
        .oneshot(
            request
                .body(Body::from(
                    serde_json::json!({"keep":keep,"drop":drop}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn merge_identity_snapshot(pg: &PostgresDb) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'people',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM person p),
        'mailboxes',(SELECT jsonb_agg(to_jsonb(m) ORDER BY id) FROM person_mailbox m),
        'participation',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM person_project_role p))",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn lower_tiers_cannot_transfer_client_authentication_into_an_owner_but_owner_can() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let owner = store::persons::find_by_email_ci(&fx.application_store, "owner@example.com")
            .await
            .unwrap()
            .unwrap();
        assert!(owner.microsoft_subject.is_none());
        let dropped = store::persons::create(
            &fx.application_store,
            &store::persons::NewPerson::new("Synthetic merge client", "merge-client@example.test"),
        )
        .await
        .unwrap();
        let subject = format!("synthetic-merge-provider-{}", Uuid::new_v4());
        store::persons::link_microsoft_subject(&fx.application_store, dropped.id, &subject)
            .await
            .unwrap()
            .unwrap();
        store::projects::add_participation(
            &fx.application_store,
            fx.project_id,
            dropped.id,
            "client",
        )
        .await
        .unwrap();
        let before = merge_identity_snapshot(&pg).await;
        for (auth, status) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(fx.client.as_str()), StatusCode::FORBIDDEN),
            (Some(fx.clerk.as_str()), StatusCode::FORBIDDEN),
            (Some(fx.lawyer.as_str()), StatusCode::FORBIDDEN),
            (Some(fx.unassigned_admin.as_str()), StatusCode::FORBIDDEN),
        ] {
            let response = merge_route(&fx, &owner.email, &dropped.email, auth).await;
            assert_eq!(response.status(), status);
            if auth == Some(fx.lawyer.as_str()) || auth == Some(fx.unassigned_admin.as_str()) {
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["error"], "identity_governance");
            }
            assert_eq!(merge_identity_snapshot(&pg).await, before);
            assert_eq!(
                store::persons::find_by_microsoft_subject(&fx.application_store, &subject)
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
                dropped.id
            );
        }
        let accepted = merge_route(
            &fx,
            &owner.email,
            &dropped.email,
            Some(&fx.unassigned_owner),
        )
        .await;
        assert_eq!(accepted.status(), StatusCode::OK);
        assert_eq!(
            store::persons::find_by_microsoft_subject(&fx.application_store, &subject)
                .await
                .unwrap()
                .unwrap()
                .id,
            owner.id
        );
        assert_eq!(
            store::persons::find_by_any_email(&fx.application_store, &dropped.email)
                .await
                .unwrap()
                .unwrap()
                .id,
            owner.id
        );
        assert!(
            store::persons::find_by_id(&fx.application_store, dropped.id)
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn lawyer_can_merge_an_eligible_client_into_a_lawyer_identity() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let lawyer = store::persons::find_by_email_ci(&fx.application_store, "lawyer@example.com")
            .await
            .unwrap()
            .unwrap();
        let dropped = store::persons::create(
            &fx.application_store,
            &store::persons::NewPerson::new(
                "Synthetic eligible client",
                "eligible-merge@example.test",
            ),
        )
        .await
        .unwrap();
        store::projects::add_participation(
            &fx.application_store,
            fx.project_id,
            dropped.id,
            "client",
        )
        .await
        .unwrap();
        let response = merge_route(&fx, &lawyer.email, &dropped.email, Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            store::persons::find_by_any_email(&fx.application_store, &dropped.email)
                .await
                .unwrap()
                .unwrap()
                .id,
            lawyer.id
        );
        assert!(
            store::persons::find_by_id(&fx.application_store, dropped.id)
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

const WORKSPACE_HOST: &str = "www.guiebshook.com";

/// Closing a Workspace matter settles its credit: the balance is refunded
/// when no invoice is open, and repeating the close moves nothing.
#[tokio::test]
async fn closing_a_workspace_matter_settles_its_credit() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let pg = PostgresDb::application().await.unwrap();
        let firm: Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
            .bind(fx.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO brand (name, brand_key) VALUES ('Synthetic daybridge', 'daybridge') \
             ON CONFLICT (brand_key) DO NOTHING",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO firm_brand (firm_id, brand_key) VALUES ($1, 'daybridge') ON CONFLICT DO NOTHING",
        )
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE project SET brand='daybridge' WHERE id=$1")
            .bind(fx.project_id)
            .execute(pg.pool())
            .await
            .unwrap();
        store::workspace_credit::top_up(
            &fx.application_store,
            &pg,
            firm,
            fx.project_id,
            12_000_000,
            "synthetic-purchase",
        )
        .await
        .unwrap();
        for _ in 0..2 {
            let response = fx
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/app/api/projects/{}/lifecycle", fx.project_id))
                        .header("host", WORKSPACE_HOST)
                        .header("authorization", &fx.lawyer)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"transition":"close","reason":"pitch_withdrawn"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            assert_eq!(status, StatusCode::OK, "{}", response_text(response).await);
        }
        let credit = store::workspace_credit::balance(&pg, firm, fx.project_id)
            .await
            .unwrap();
        assert_eq!(credit.settled_micros, 0);
        let trust = store::workspace_credit::trust_position(&fx.application_store, fx.project_id)
            .await
            .unwrap();
        assert_eq!((trust.deposited_cents, trust.unearned_cents()), (1_200, 0));
    })
    .await;
}

/// The `audit` events a request emits, captured as formatted text.
#[derive(Clone, Default)]
struct AuditCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl AuditCapture {
    fn subscriber(&self) -> impl tracing::Subscriber + Send + Sync {
        tracing_subscriber::fmt()
            .with_writer(self.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for AuditCapture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for AuditCapture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// Status, cache header and JSON body of a retainer usage read.
async fn retainers(
    fx: &Fixture,
    auth: Option<&str>,
) -> (StatusCode, Option<String>, Option<serde_json::Value>) {
    let resp = get(fx, "/app/api/retainers", auth).await;
    let status = resp.status();
    let cache = resp
        .headers()
        .get("cache-control")
        .map(|value| value.to_str().unwrap().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, cache, serde_json::from_slice(&bytes).ok())
}

#[tokio::test]
async fn retainer_usage_reads_only_the_callers_open_matters() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;

        // The fixture's Template pins no retainer, so the lawyer's matter is read and nothing is listed.
        let (status, cache, body) = retainers(&fx, Some(&fx.lawyer)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("private, no-store"));
        let body = body.expect("a JSON report");
        assert_eq!(body["revisions"], serde_json::json!([]));
        assert!(body["unreadable_templates"].is_u64());

        // A lawyer on no matter reads an empty report; a client and an anonymous caller read none.
        let (status, _, body) = retainers(&fx, Some(&fx.outsider)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body.unwrap(),
            serde_json::json!({"revisions": [], "unreadable_templates": 0})
        );
        assert!(retainers(&fx, Some(&fx.client)).await.0.is_client_error());
        assert_eq!(retainers(&fx, None).await.0, StatusCode::UNAUTHORIZED);
    })
    .await;
}

/// `POST /app/api/archive-receipts` and `GET /app/api/archive-receipts/{rollout}/{phase}`: admin tier only, the
/// deployment names the environment, and a repeated request returns the same attempt.
#[tokio::test]
async fn archive_receipts_are_admin_requests_that_repeat_safely() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let rollout = format!("navigator-fleet-{}", Uuid::now_v7().simple());
        let post = |auth: &str, body: serde_json::Value| {
            let request = Request::builder()
                .method("POST")
                .uri("/app/api/archive-receipts")
                .header("authorization", auth)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            fx.app.clone().oneshot(request)
        };
        let body = serde_json::json!({"release": "26.12.9", "rollout_id": rollout, "phase": "pre"});
        for refused in [&fx.lawyer, &fx.clerk, &fx.client] {
            assert_eq!(
                post(refused, body.clone()).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let first = post(&fx.unassigned_admin, body.clone()).await.unwrap();
        assert_eq!(first.status(), StatusCode::ACCEPTED);
        let first: serde_json::Value =
            serde_json::from_slice(&first.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(first["state"], "pending");
        assert_eq!(first["environment"], "production");
        assert!(first.get("verified").is_none());
        let again = post(&fx.unassigned_owner, body.clone()).await.unwrap();
        let again: serde_json::Value =
            serde_json::from_slice(&again.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(again, first, "a retry returns the same attempt");

        let mut other_release = body.clone();
        other_release["release"] = "26.12.10".into();
        assert_eq!(
            post(&fx.unassigned_admin, other_release)
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let mut malformed = body;
        malformed["rollout_id"] = "Not A Rollout".into();
        assert_eq!(
            post(&fx.unassigned_admin, malformed)
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );

        let read = get(
            &fx,
            &format!("/app/api/archive-receipts/{rollout}/pre"),
            Some(&fx.unassigned_admin),
        )
        .await;
        assert_eq!(read.status(), StatusCode::OK);
        for (path, auth, status) in [
            (
                format!("/app/api/archive-receipts/{rollout}/post"),
                &fx.unassigned_admin,
                StatusCode::NOT_FOUND,
            ),
            (
                format!("/app/api/archive-receipts/{rollout}/pre"),
                &fx.lawyer,
                StatusCode::FORBIDDEN,
            ),
        ] {
            assert_eq!(get(&fx, &path, Some(auth)).await.status(), status);
        }
    })
    .await;
}

#[path = "common/chat_record_reads.rs"]
mod chat_record_reads;
#[path = "common/hearing_reads.rs"]
mod hearing_reads;

async fn create_read_test_hearing(
    fx: &Fixture,
    title: &str,
    lawyer: Uuid,
    client_lead_days: Option<i64>,
    start: chrono::DateTime<chrono::Utc>,
) -> store::project_deadlines::Deadline {
    use store::project_deadlines::{self, Hearing, NewDeadline};

    project_deadlines::create(
        &fx.application_store,
        &NewDeadline {
            project_id: fx.project_id,
            title: Some(title.into()),
            description: None,
            due_at: start.to_rfc3339(),
            due_on: None,
            hearing: Some(Hearing {
                duration_minutes: std::num::NonZeroU32::new(30),
                location: Some("Example courtroom".into()),
                ..Hearing::default()
            }),
            effort_minutes: None,
            filing: None,
            authority_kind: "court_setting".into(),
            authority: "Synthetic court setting".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: Some(lawyer),
            calendar_role: "hearing".into(),
            category: Some("hearing".into()),
            internal_lead_days: Some(3),
            client_lead_days,
            replay_key: None,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn workspace_search_returns_only_the_lawyers_visible_matches_with_no_store() {
    store::test_support::with_required_postgres(async {
        let fx = build_fixture().await;
        let project = store::projects::find_by_id(&fx.application_store, fx.project_id)
            .await
            .unwrap()
            .unwrap();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("term", &project.code)
            .finish();
        let path = format!("/app/search?{query}");
        let response = get(&fx, &path, Some(&fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("cache-control").unwrap(),
            "private, no-store"
        );
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&response_text(response).await).unwrap();
        assert!(rows
            .iter()
            .any(|row| row["href"] == format!("/app/projects/{}", project.code)));
        assert_eq!(
            response_text(get(&fx, &path, Some(&fx.outsider)).await).await,
            "[]"
        );
        assert_eq!(
            get(&fx, &path, Some(&fx.client)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&fx, "/app/search?term=x", Some(&fx.lawyer))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    })
    .await;
}

#[tokio::test]
async fn conflict_intake_requires_firm_authority_and_records_a_valid_lookup() {
    use serde_json::json;
    store::test_support::with_required_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let (firm, admin) =
            store::test_support::seed_firm_with_new_brand(db, "synthetic-conflicts").await;
        let (other, _) =
            store::test_support::seed_firm_with_new_brand(db, "synthetic-conflicts-other").await;
        let actor = bearer(admin, Role::Admin);
        let query = json!({"names":["Synthetic Intake Prospect"]});
        let send = |auth: &str, body: serde_json::Value| {
            fx.app.clone().oneshot(
                Request::post("/app/api/conflicts/check")
                    .header("authorization", auth)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
        };
        assert_eq!(
            send(&actor, json!({"firm_id":other, "query":query}))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&actor, json!({"query":{"names":[]}}))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let response = send(&actor, json!({"query":query})).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let report: serde_json::Value =
            serde_json::from_str(&response_text(response).await).unwrap();
        let id: Uuid = serde_json::from_value(report["id"].clone()).unwrap();
        assert!(report["sources"]
            .as_array()
            .is_some_and(|sources| sources.len() > 1));
        let pg = PostgresDb::application().await.unwrap();
        let recorded: Uuid = sqlx::query_scalar("SELECT firm_id FROM conflict_check WHERE id=$1")
            .bind(id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert_eq!(recorded, firm);
    })
    .await;
}

#[tokio::test]
async fn client_timeline_renders_shared_correspondence_and_only_invited_calendar_events() {
    use store::communications::{self, IngestArgs, NewNote};
    store::test_support::with_required_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        for (email, subject, role) in [
            ("opposing@example.test", "Synthetic Reply from Other Side", communications::counterparty_role::OPPOSING_COUNSEL),
            ("clerk@example.test", "Synthetic Clerk Correspondence", communications::counterparty_role::COURT),
        ] {
            communications::ingest_email(db, &IngestArgs {
                project_id: fx.project_id,
                channel: communications::channel::EMAIL_INBOUND,
                direction: communications::direction::INBOUND,
                author_person_id: None,
                counterparty: Some(email),
                subject: Some(subject),
                body: "Synthetic message body",
                source_ref: None,
                asset_id: None,
                occurred_at: "2027-01-01T09:00:00Z",
            }, communications::EmailDetails {
                counterparty_role: Some(role),
                ..Default::default()
            }).await.unwrap();
        }
        communications::log_note(db, &NewNote {
            project_id: fx.project_id,
            author_person_id: None,
            subject: Some("Synthetic Internal Timeline Note".into()),
            body: "Synthetic internal note content".into(),
        }).await.unwrap();
        let pg = PostgresDb::application().await.unwrap();
        let project = store::projects::find_by_id(db, fx.project_id).await.unwrap().unwrap();
        for (id, name, address) in [
            ("shared", "Synthetic Client Preparation", "client@example.com"),
            ("private", "Synthetic Firm Preparation", "lawyer@example.com"),
        ] {
            let ics = format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{id}\r\nSUMMARY:{}: {name}\r\nDTSTART:20270105T160000Z\r\nATTENDEE:mailto:{address}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n", fx.project_code);
            sqlx::query("INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics) VALUES ($1,$2,'synthetic-calendar',$3,'1',$4)")
                .bind(fx.project_id).bind(project.firm_id.unwrap()).bind(id).bind(ics)
                .execute(pg.pool()).await.unwrap();
        }
        let path = format!("/app/projects/{}/matter-timeline", fx.project_code);
        let response = get(&fx, &path, Some(&fx.client)).await;
        let status = response.status();
        let html = response_text(response).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        assert!(html.contains("Synthetic Reply from Other Side"), "{html}");
        assert!(html.contains("Synthetic Client Preparation"));
        assert!(html.contains("16:00 UTC"));
        assert!(!html.contains("Synthetic Internal Timeline Note"));
        assert!(!html.contains("Synthetic Clerk Correspondence"));
        assert!(!html.contains("Synthetic Firm Preparation"));
        assert_eq!(get(&fx, &path, Some(&fx.outsider)).await.status(), StatusCode::NOT_FOUND);
    }).await;
}
