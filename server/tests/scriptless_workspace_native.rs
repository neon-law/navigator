//! The workspace's essential journeys complete with JavaScript disabled: every
//! outcome here is a native form POST and redirect, or a page the server
//! renders whole. Each test drives the mounted application in-process with a
//! cookie session, the way a browser without scripts would.
use std::fmt::Write as _;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use cloud::CalendarService as _;
use http_body_util::BodyExt;
use portal::session::SESSION_COOKIE_NAME;
use portal::{SessionData, SessionStore};
use store::persons::Role;
use tower::ServiceExt;
use uuid::Uuid;

/// A signed-in browser: its session cookie and the CSRF token its forms carry.
struct Browser {
    cookie: String,
    csrf: String,
}

impl Browser {
    fn new(person_id: Uuid, role: Role) -> Self {
        let mut session = SessionData::fresh("scriptless-subject", role);
        session.person_id = Some(person_id);
        let csrf = session.csrf_token.clone();
        let cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session)
        );
        Self { cookie, csrf }
    }
}

struct Fixture {
    app: axum::Router,
    db: store::application_store::ApplicationStore,
    firm_admin: Uuid,
    brand: String,
    project: store::projects::Project,
    lawyer: Uuid,
    /// A Firm lawyer on another of the Firm's matters, not this one.
    outsider: Uuid,
    client: Uuid,
    entity_id: Uuid,
    calendar: cloud::FakeCalendar,
}

async fn person(db: &store::application_store::ApplicationStore, name: &str, role: Role) -> Uuid {
    store::persons::create(
        db,
        &store::persons::NewPerson::with_role(name, format!("{name}@example.test"), role),
    )
    .await
    .unwrap()
    .id
}

async fn firm_lawyer(db: &store::application_store::ApplicationStore, firm_id: Uuid, id: Uuid) {
    store::firms::ensure_membership(
        db,
        &store::firms::NewPersonFirmRole {
            person_id: id,
            firm_id,
            membership: store::firms::FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
}

async fn fixture() -> Fixture {
    let db = store::application_store::ApplicationStore::from(
        store::postgres::PostgresDb::application().await.unwrap(),
    );
    let brand = "scriptless".to_string();
    let (firm_id, firm_admin) = store::test_support::seed_firm_with_new_brand(&db, &brand).await;
    let project = store::test_support::seed_project_on_firm(&db, Some(firm_id), "Scriptless").await;
    let other = store::test_support::seed_project_on_firm(&db, Some(firm_id), "Elsewhere").await;
    let lawyer = person(&db, "scriptless-lawyer", Role::Lawyer).await;
    let outsider = person(&db, "scriptless-outsider", Role::Lawyer).await;
    let client = person(&db, "scriptless-client", Role::Client).await;
    for (id, project_id) in [(lawyer, project.id), (outsider, other.id)] {
        firm_lawyer(&db, firm_id, id).await;
        store::projects::add_participation(&db, project_id, id, "lawyer")
            .await
            .unwrap();
    }
    let integrations = portal::integrations::FakeIntegrations::new();
    let calendar = integrations.calendar.clone();
    let mut state = portal::test_support::app_state(db.clone()).await;
    state.integration_providers = std::sync::Arc::new(integrations);
    Fixture {
        app: server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR)),
        entity_id: store::test_support::seed_entity(&db).await,
        db,
        firm_admin,
        brand,
        project,
        lawyer,
        outsider,
        client,
        calendar,
    }
}

async fn send(fx: &Fixture, request: Request<Body>) -> (StatusCode, String, String) {
    let response = fx.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        location,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

async fn get(fx: &Fixture, browser: &Browser, path: &str) -> (StatusCode, String, String) {
    send(
        fx,
        Request::get(path)
            .header(header::COOKIE, &browser.cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

/// POST a native form; `csrf` false leaves the token out, as a forged cross-site form would.
async fn post_form(
    fx: &Fixture,
    browser: &Browser,
    path: &str,
    fields: &[(&str, &str)],
    csrf: bool,
) -> (StatusCode, String, String) {
    let mut body = url::form_urlencoded::Serializer::new(String::new());
    if csrf {
        body.append_pair("_csrf", &browser.csrf);
    }
    for (key, value) in fields {
        body.append_pair(key, value);
    }
    send(
        fx,
        Request::post(path)
            .header(header::COOKIE, &browser.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.finish()))
            .unwrap(),
    )
    .await
}

/// POST the Documents tab's multipart upload form with one part per file.
async fn upload(
    fx: &Fixture,
    browser: &Browser,
    files: &[(&str, &str)],
    csrf: Option<&str>,
) -> (StatusCode, String, String) {
    const BOUNDARY: &str = "scriptless-upload";
    let mut body = String::new();
    let mut part = |headers: String, value: &str| {
        write!(body, "--{BOUNDARY}\r\n{headers}\r\n\r\n{value}\r\n").unwrap();
    };
    if let Some(token) = csrf {
        part(
            "Content-Disposition: form-data; name=\"_csrf\"".into(),
            token,
        );
    }
    for (name, contents) in files {
        part(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain"
            ),
            contents,
        );
    }
    part(
        "Content-Disposition: form-data; name=\"kind\"".into(),
        "unclassified",
    );
    part(
        "Content-Disposition: form-data; name=\"visibility\"".into(),
        "internal",
    );
    write!(body, "--{BOUNDARY}--\r\n").unwrap();
    send(
        fx,
        Request::post(format!(
            "/app/projects/{}/documents/upload",
            fx.project.code
        ))
        .header(header::COOKIE, &browser.cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap(),
    )
    .await
}

fn query_value(location: &str, key: &str) -> Option<String> {
    let (_, query) = location.split_once('?')?;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// Dioxus renders pages on tasks of their own, outside the fixture's task-local
/// pool, so the process configuration names the fixture database too. That pool
/// is one per process, so every journey runs against one fixture, in turn.
#[tokio::test]
async fn workspace_journeys_complete_without_scripts() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        for (key, value) in [
            ("NAVIGATOR_POSTGRES_HOST", "127.0.0.1".to_owned()),
            (
                "NAVIGATOR_POSTGRES_PORT",
                store::test_support::postgres_test_port().to_string(),
            ),
            ("NAVIGATOR_POSTGRES_DATABASE", database),
            ("NAVIGATOR_POSTGRES_USER", "postgres".to_owned()),
            ("NAVIGATOR_POSTGRES_PASSWORD", "synthetic".to_owned()),
            ("NAVIGATOR_POSTGRES_SSLMODE", "disable".to_owned()),
        ] {
            std::env::set_var(key, value);
        }
        std::env::remove_var("NAVIGATOR_POSTGRES_ROOT_CERT");
        let fx = fixture().await;
        opening_a_matter_by_native_post_is_validated_on_the_server(&fx).await;
        document_upload_refuses_an_over_limit_batch_beside_the_form_and_files_the_retry(&fx).await;
        the_project_calendar_is_read_on_the_server_for_its_authorized_participants_only(&fx).await;
        a_brand_account_destination_is_updated_through_its_native_form(&fx).await;
        quick_time_entry_saves_by_native_post_only_on_the_lawyers_own_matters(&fx).await;
        home_remembers_the_detailed_view_without_browser_storage(&fx).await;
        // The process pools would otherwise hold the fixture database open past its drop.
        sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND pid <> pg_backend_pid()",
        )
        .execute(pg.pool())
        .await
        .unwrap();
    })
    .await;
}

async fn opening_a_matter_by_native_post_is_validated_on_the_server(fx: &Fixture) {
    let lawyer = Browser::new(fx.lawyer, Role::Lawyer);
    let client = fx.client.to_string();
    let entity = fx.entity_id.to_string();
    let form = |code: &'static str| {
        [
            ("name", "Scriptless opening"),
            ("code", code),
            ("entity_id", entity.as_str()),
            ("client_dri_person_id", client.as_str()),
            ("attestation", "1"),
        ]
    };

    let (status, location, _) =
        post_form(fx, &lawyer, "/app/projects", &form("Not A Code!"), true).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.starts_with("/app/projects/new?"), "{location}");
    let error = query_value(&location, "error").expect("the refusal rides the redirect");
    assert_eq!(
        query_value(&location, "code").as_deref(),
        Some("Not A Code!")
    );
    let (status, _, page) = get(fx, &lawyer, &location).await;
    assert_eq!(status, StatusCode::OK);
    let rendered = error.replace('&', "&amp;").replace('\'', "&#39;");
    assert!(
        page.contains(&error) || page.contains(&rendered),
        "the server renders the refusal beside the form: {error}"
    );
    assert!(
        page.contains(r#"value="Not A Code!""#),
        "the typed code is kept"
    );
    assert!(!page.contains("/public/js/project-code-live-validate.js"));

    let (status, _, _) = post_form(
        fx,
        &lawyer,
        "/app/projects",
        &form("scriptless-opening"),
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a form without its CSRF token is refused"
    );
    assert!(store::projects::find_by_code(&fx.db, "scriptless-opening")
        .await
        .unwrap()
        .is_none());

    let (status, location, _) = post_form(
        fx,
        &lawyer,
        "/app/projects",
        &form("scriptless-opening"),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, "/app/projects/scriptless-opening");
    assert!(store::projects::find_by_code(&fx.db, "scriptless-opening")
        .await
        .unwrap()
        .is_some());
}

async fn document_upload_refuses_an_over_limit_batch_beside_the_form_and_files_the_retry(
    fx: &Fixture,
) {
    let lawyer = Browser::new(fx.lawyer, Role::Lawyer);
    let documents = format!("/app/projects/{}/documents", fx.project.code);

    let (status, _, _) = upload(fx, &lawyer, &[("forged.txt", "forged")], None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the multipart CSRF field is required"
    );

    let names: Vec<String> = (0..=store::documents::MAX_UPLOAD_FORM_FILES)
        .map(|i| format!("batch-{i}.txt"))
        .collect();
    let batch: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "page")).collect();
    let (status, location, _) = upload(fx, &lawyer, &batch, Some(&lawyer.csrf)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.starts_with(&format!("{documents}?")), "{location}");
    assert_eq!(
        query_value(&location, "error"),
        Some(store::documents::upload_form_limit_message())
    );
    let (status, _, page) = get(fx, &lawyer, &location).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains(r#"role="alert""#),
        "the refusal renders as an alert"
    );
    assert!(
        page.contains(r#"id="document-upload-file""#),
        "the form is there to retry"
    );
    assert!(
        !page.contains("batch-0.txt"),
        "nothing from the refused batch was filed"
    );

    let (status, location, _) = upload(
        fx,
        &lawyer,
        &[("retry-letter.txt", "The retried letter")],
        Some(&lawyer.csrf),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, documents);
    let (_, _, page) = get(fx, &lawyer, &documents).await;
    assert!(page.contains("retry-letter.txt"), "the retry is filed");

    let outsider = Browser::new(fx.outsider, Role::Lawyer);
    let (status, _, _) = upload(
        fx,
        &outsider,
        &[("cross.txt", "cross")],
        Some(&outsider.csrf),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "another matter's lawyer cannot file here"
    );
}

async fn the_project_calendar_is_read_on_the_server_for_its_authorized_participants_only(
    fx: &Fixture,
) {
    let created = fx
        .calendar
        .create_calendar(&fx.project.code, "UTC")
        .await
        .unwrap();
    store::projects::set_calendar_id(&fx.db, fx.project.id, &created.id)
        .await
        .unwrap();
    let start = chrono::Utc::now().fixed_offset() + chrono::TimeDelta::days(2);
    fx.calendar
        .insert_event(
            &created.id,
            &cloud::calendar::CalendarEvent {
                summary: "Scheduling conference".into(),
                description: None,
                location: None,
                color_id: None,
                start,
                timing: cloud::calendar::EventTiming::Hearing(30),
                sequence: 0,
                cancelled: false,
                reminder_minutes: Vec::new(),
                private_properties: std::collections::BTreeMap::new(),
            },
        )
        .await
        .unwrap();
    let calendar = format!("/app/projects/{}/matter-calendar", fx.project.code);

    let (status, _, page) = get(fx, &Browser::new(fx.lawyer, Role::Lawyer), &calendar).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Scheduled events · next 30 days"), "{page}");
    assert!(page.contains("Scheduling conference"), "{page}");
    assert!(!page.contains("/public/js/project-calendar.js"));

    let (status, _, page) = get(fx, &Browser::new(fx.outsider, Role::Lawyer), &calendar).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "another matter's lawyer is refused"
    );
    assert!(!page.contains("Scheduling conference"));

    // On the matter, but without a Firm membership that may read calendars: the page renders, the events do not.
    let visitor = person(&fx.db, "scriptless-visitor", Role::Lawyer).await;
    store::projects::add_participation(&fx.db, fx.project.id, visitor, "lawyer")
        .await
        .unwrap();
    let (status, _, page) = get(fx, &Browser::new(visitor, Role::Lawyer), &calendar).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!page.contains("Scheduling conference"), "{page}");
    assert!(!page.contains("Scheduled events · next 30 days"));
}

async fn a_brand_account_destination_is_updated_through_its_native_form(fx: &Fixture) {
    let admin = Browser::new(fx.firm_admin, Role::Admin);
    let selection = format!("/app/admin/brands/{}/social/youtube/selection", fx.brand);
    let edit = format!("/app/admin/brands/{}/edit", fx.brand);

    let (status, _, _) = post_form(
        fx,
        &admin,
        &selection,
        &[("provider_account_id", "UCforged")],
        false,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    for channel in ["UCsynthetic-first", "UCsynthetic-second"] {
        let (status, location, _) = post_form(
            fx,
            &admin,
            &selection,
            &[("provider_account_id", channel)],
            true,
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, edit, "saved without a refusal");
        let (status, _, page) = get(fx, &admin, &edit).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Update YouTube account"), "{page}");
        assert!(page.contains(&format!(r#"value="{channel}""#)), "{page}");
    }
}

async fn quick_time_entry_saves_by_native_post_only_on_the_lawyers_own_matters(fx: &Fixture) {
    let lawyer = Browser::new(fx.lawyer, Role::Lawyer);
    let today = chrono::Utc::now().date_naive().to_string();
    let request_id = Uuid::now_v7().to_string();
    let entry = [
        ("request_id", request_id.as_str()),
        ("project", fx.project.code.as_str()),
        ("day", today.as_str()),
        ("activity", ""),
        ("description", "Drafted the scheduling order"),
        ("hours", "1.2"),
    ];

    let (status, _, _) = post_form(fx, &lawyer, "/app/portal", &entry, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, location, _) = post_form(fx, &lawyer, "/app/portal", &entry, true).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.starts_with("/app/portal?"), "{location}");
    // The entry is saved; one on a matter without a rate waits for review, and the redirect says which.
    let outcome = query_value(&location, "flash")
        .or_else(|| query_value(&location, "error"))
        .unwrap_or_default();
    assert!(
        outcome == "Saved 1 entry" || outcome.contains("waiting for review"),
        "{location}"
    );
    let saved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM time_entry_proposal WHERE project_id = $1 AND timekeeper_id = $2",
    )
    .bind(fx.project.id)
    .bind(fx.lawyer)
    .fetch_one(
        store::postgres::PostgresDb::application()
            .await
            .unwrap()
            .pool(),
    )
    .await
    .unwrap();
    assert_eq!(saved, 1, "the forged and refused posts saved nothing");

    let outsider = Browser::new(fx.outsider, Role::Lawyer);
    let (status, _, _) = post_form(fx, &outsider, "/app/portal", &entry, true).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "time cannot be recorded on another's matter"
    );
}

async fn home_remembers_the_detailed_view_without_browser_storage(fx: &Fixture) {
    let lawyer = Browser::new(fx.lawyer, Role::Lawyer);
    let response = fx
        .app
        .clone()
        .oneshot(
            Request::get("/app/home?mode=detailed")
                .header(header::COOKIE, &lawyer.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let remembered = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("navigator_home_view="))
        .expect("the choice is remembered")
        .to_owned();
    assert!(
        remembered.starts_with("navigator_home_view=detailed"),
        "{remembered}"
    );
    assert!(remembered.contains("HttpOnly"), "{remembered}");

    let returning = Browser {
        cookie: format!("{}; navigator_home_view=detailed", lawyer.cookie),
        csrf: lawyer.csrf.clone(),
    };
    let (status, location, _) = get(fx, &returning, "/app/home?range=7").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, "/app/home?range=7&mode=detailed");
    let (status, _, _) = get(fx, &returning, "/app/home?mode=focused").await;
    assert_eq!(status, StatusCode::OK, "an explicit choice always wins");
    let (status, _, _) = get(fx, &lawyer, "/app/home").await;
    assert_eq!(status, StatusCode::OK, "Focused needs no redirect");
}
