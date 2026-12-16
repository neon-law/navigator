//! Review surfaces without scripts, at the mounted app: a participant comments
//! on a review document by native form and reads the thread; a lawyer decides a
//! court date by native form; the project graph lists its relationships as HTML.
//! An unrelated person is refused on every read and write, and a
//! cookie-authenticated write without its CSRF token is refused.
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use portal::{SessionData, SessionStore};
use store::application_store::ApplicationStore;
use store::deadline_proposals::{self as proposals, Status};
use store::persons::{Person, Role};
use tower::ServiceExt;
use uuid::Uuid;

#[path = "../../store/tests/support/native_project.rs"]
#[allow(dead_code)]
mod native_project;

/// A signed-in browser: its session cookie and that session's CSRF token.
struct Visitor {
    cookie: String,
    csrf: String,
}

async fn visitor(db: &ApplicationStore, name: &str, role: Role) -> (Person, Visitor) {
    let person = store::persons::create(
        db,
        &store::persons::NewPerson::with_role(
            name,
            format!("{}@example.test", Uuid::now_v7().simple()),
            role,
        ),
    )
    .await
    .unwrap();
    let mut session = SessionData::fresh(person.id.to_string(), role);
    session.person_id = Some(person.id);
    let cookie = format!(
        "{}={}",
        portal::session::SESSION_COOKIE_NAME,
        SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session)
    );
    let csrf = session.csrf_token;
    (person, Visitor { cookie, csrf })
}

async fn app(db: &ApplicationStore) -> axum::Router {
    server::neon_router(
        portal::test_support::app_state(db.clone()).await,
        std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
    )
}

async fn get(app: &axum::Router, path: &str, who: &Visitor) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header(header::HOST, HOST)
                .header(header::COOKIE, &who.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Submit a form the way a browser with scripts disabled does.
async fn submit(
    app: &axum::Router,
    path: &str,
    who: &Visitor,
    fields: &[(&str, &str)],
) -> Response {
    let body = fields
        .iter()
        .map(|(name, value)| format!("{name}={}", urlencoding(value)))
        .collect::<Vec<_>>()
        .join("&");
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header(header::HOST, HOST)
                .header(header::COOKIE, &who.cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn location(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// The value of a hidden input in rendered HTML.
fn hidden(html: &str, name: &str) -> String {
    let marker = format!(r#"name="{name}" value=""#);
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("{name}: {html}"))
        + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

/// Run `check` in a child process whose ordinary application connection
/// settings name a fresh fixture database: Dioxus renders on its own executor,
/// outside the fixture's task-local scope.
async fn mounted(test: &str, check: impl std::future::Future<Output = ()>) {
    const CHILD: &str = "NAVIGATOR_REVIEW_NATIVE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check.await;
        return;
    }
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        // The graph views read through Apache AGE on every new connection.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{database}\" SET session_preload_libraries = 'age'"
        )))
        .execute(pg.pool())
        .await
        .unwrap();
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
            .env(
                "NAVIGATOR_POSTGRES_PORT",
                store::test_support::postgres_test_port().to_string(),
            )
            .env("NAVIGATOR_POSTGRES_DATABASE", database)
            .env("NAVIGATOR_POSTGRES_USER", "postgres")
            .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
            .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
            .status()
            .await
            .unwrap();
        assert!(status.success(), "{test}");
    })
    .await;
}

/// A Project wearing the `neon` Brand, so its matter page answers on [`HOST`].
async fn project() -> store::projects::Project {
    let db = ApplicationStore::uninitialized();
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let mut input = native_project::input(&format!(
        "review-{}",
        &Uuid::now_v7().simple().to_string()[20..]
    ))
    .await;
    sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Brand','neon') ON CONFLICT (brand_key) DO NOTHING")
        .execute(pg.pool())
        .await
        .unwrap();
    store::firms::ensure_brand(&db, input.firm_id.unwrap(), "neon")
        .await
        .unwrap();
    input.brand = "neon".into();
    store::projects::create(&db, &input).await.unwrap()
}

/// The `neon` Brand's host.
const HOST: &str = "www.neonlaw.com";

/// A Review Document an attorney has advanced to the client.
async fn review_document(db: &ApplicationStore, project: Uuid, client: Uuid) -> Uuid {
    let template = store::templates::save_version(
        db,
        None,
        "test__review_native",
        store::templates::Version {
            title: "Review".into(),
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
    let notation = store::notations::create(
        db,
        &store::notations::NewNotation::new(template.id, client, project, "BEGIN"),
    )
    .await
    .unwrap();
    let doc = store::review_documents::create(
        db,
        &store::review_documents::NewReviewDocument {
            notation_id: notation.id,
            kind: "will",
            title: "Synthetic Will",
            body_html: "<p>I leave the house to Ada.</p>",
        },
    )
    .await
    .unwrap();
    store::review_documents::set_status(db, doc, store::review_documents::STATUS_PENDING_REVIEW)
        .await
        .unwrap();
    doc
}

#[tokio::test]
async fn a_participant_comments_by_native_form_and_an_unrelated_person_is_refused() {
    mounted(
        "a_participant_comments_by_native_form_and_an_unrelated_person_is_refused",
        Box::pin(async {
            let db = ApplicationStore::uninitialized();
            let project = project().await;
            let (client, participant) = visitor(&db, "Synthetic Client", Role::Client).await;
            store::projects::add_participation(&db, project.id, client.id, "client")
                .await
                .unwrap();
            let (_, unrelated) = visitor(&db, "Unrelated Client", Role::Client).await;
            let doc = review_document(&db, project.id, client.id).await;
            let app = app(&db).await;
            let page = format!("/portal/projects/{}/review/{doc}", project.code);
            let comments = format!("{page}/comments");

            let (status, html) = get(&app, &page, &participant).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("No comments yet."), "{html}");
            let version = hidden(&html, "version");
            let comment = [
                ("version", version.as_str()),
                ("quoted_text", "the house"),
                ("body", "Which house is meant?"),
            ];

            let forged = submit(&app, &comments, &participant, &comment).await;
            assert_eq!(
                forged.status(),
                StatusCode::FORBIDDEN,
                "a write without its CSRF token"
            );

            let mut with_token = vec![("_csrf", participant.csrf.as_str())];
            with_token.extend(comment);
            let posted = submit(&app, &comments, &participant, &with_token).await;
            assert_eq!(location(&posted), format!("{page}#comments"));
            let (_, html) = get(&app, &page, &participant).await;
            let thread = scraper::Html::parse_document(&html);
            let quoted = scraper::Selector::parse("#comments blockquote").unwrap();
            let quoted: Vec<String> = thread.select(&quoted).map(|q| q.text().collect()).collect();
            assert_eq!(quoted, ["the house"], "{html}");
            assert!(html.contains("Which house is meant?"), "{html}");
            assert!(html.contains("Synthetic Client"), "{html}");
            let stored = store::document_comments::for_review_document(&db, doc)
                .await
                .unwrap();
            assert_eq!(
                (stored.len(), stored[0].anchor_start, stored[0].anchor_end),
                (1, 8, 17),
                "the passage is anchored in the draft's text"
            );

            let mut stale = with_token.clone();
            stale[1] = ("version", "2000-01-01T00:00:00+00:00");
            let stale = submit(&app, &comments, &participant, &stale).await;
            assert_eq!(stale.status(), StatusCode::CONFLICT);

            let (status, html) = get(&app, &page, &unrelated).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert!(!html.contains("Which house is meant?"), "{html}");
            let mut theirs = vec![("_csrf", unrelated.csrf.as_str())];
            theirs.extend(comment);
            let refused = submit(&app, &comments, &unrelated, &theirs).await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                store::document_comments::for_review_document(&db, doc)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        }),
    )
    .await;
}

#[tokio::test]
async fn a_lawyer_decides_a_court_date_by_native_form() {
    mounted(
        "a_lawyer_decides_a_court_date_by_native_form",
        Box::pin(async {
            let db = ApplicationStore::uninitialized();
            let project = project().await;
            let (lawyer, reviewer) = visitor(&db, "Synthetic Lawyer", Role::Lawyer).await;
            store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            let (_, unrelated) = visitor(&db, "Unrelated Lawyer", Role::Lawyer).await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let draft: proposals::Draft = serde_json::from_value(serde_json::json!({
                "kind": "signed_order",
                "title": "Synthetic response deadline",
                "timezone": "America/New_York",
                "due_on": "2030-03-10",
                "evidence": [],
            }))
            .unwrap();
            let returned = Uuid::new_v4();
            let unsupported = Uuid::new_v4();
            for id in [returned, unsupported] {
                proposals::stage(&pg, project.id, id, None, &draft)
                    .await
                    .unwrap();
            }
            let app = app(&db).await;
            let queue = format!(
                "/app/projects/{}/deadlines?review=court-dates",
                project.code
            );
            let decision = |id: Uuid, verb: &str| {
                format!(
                    "/app/api/projects/{}/court-date-proposals/{id}/{verb}",
                    project.id
                )
            };

            let (status, html) = get(&app, &queue, &reviewer).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("Synthetic response deadline"), "{html}");
            assert!(
                html.contains("March 10, 2030 · All day · America/New_York"),
                "{html}"
            );
            assert!(
                html.contains(&format!(r#"action="{}""#, decision(returned, "return"))),
                "{html}"
            );

            let reason = [("revision", "1"), ("reason", "Attach the signed order.")];
            let forged = submit(&app, &decision(returned, "return"), &reviewer, &reason).await;
            assert_eq!(
                forged.status(),
                StatusCode::FORBIDDEN,
                "a write without its CSRF token"
            );

            let mut with_token = vec![("_csrf", reviewer.csrf.as_str())];
            with_token.extend(reason);
            let response =
                submit(&app, &decision(returned, "return"), &reviewer, &with_token).await;
            assert_eq!(location(&response), queue);
            let saved = proposals::get(&pg, project.id, returned)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.status, Status::Returned);
            let (_, html) = get(&app, &queue, &reviewer).await;
            assert!(html.contains("Attach the signed order."), "{html}");
            assert!(!html.contains(&decision(returned, "return")), "{html}");

            // The server, not a disabled button, refuses a date its sources do not support.
            let confirm = [("_csrf", reviewer.csrf.as_str()), ("revision", "1")];
            let refused =
                submit(&app, &decision(unsupported, "confirm"), &reviewer, &confirm).await;
            assert!(refused.status().is_client_error(), "{}", refused.status());
            let pending = proposals::get(&pg, project.id, unsupported)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(pending.status, Status::Pending);

            let (status, html) = get(&app, &queue, &unrelated).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert!(!html.contains("Synthetic response deadline"), "{html}");
            let theirs = [
                ("_csrf", unrelated.csrf.as_str()),
                ("revision", "1"),
                ("reason", "No."),
            ];
            let refused = submit(&app, &decision(unsupported, "return"), &unrelated, &theirs).await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            let pending = proposals::get(&pg, project.id, unsupported)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(pending.status, Status::Pending);
        }),
    )
    .await;
}

#[tokio::test]
async fn the_project_graph_lists_its_relationships_only_to_an_authorized_lawyer() {
    mounted(
        "the_project_graph_lists_its_relationships_only_to_an_authorized_lawyer",
        Box::pin(async {
            let db = ApplicationStore::uninitialized();
            let project = project().await;
            let (lawyer, reader) = visitor(&db, "Synthetic Graph Lawyer", Role::Lawyer).await;
            store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            let (_, unrelated) = visitor(&db, "Unrelated Lawyer", Role::Lawyer).await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::postgres_graph::project_graph(&pg).await.unwrap();
            let app = app(&db).await;
            let graph = format!("/app/projects/{}/graph", project.code);

            let (status, html) = get(&app, &graph, &reader).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            let list = &html[html
                .find(r#"id="graph-relationships""#)
                .expect("the relationship list")..];
            assert!(list.contains("Synthetic Graph Lawyer"), "{list}");
            assert!(list.contains(&project.name), "{list}");

            let (status, html) = get(&app, &graph, &unrelated).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert!(!html.contains("graph-relationships"), "{html}");
        }),
    )
    .await;
}
