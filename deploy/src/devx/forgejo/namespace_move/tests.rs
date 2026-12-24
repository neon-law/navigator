use super::*;
use axum::{
    extract::{Path, State},
    http::Method,
    routing::any,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

async fn provider(
    State(moved): State<Arc<AtomicBool>>,
    Path(path): Path<String>,
    method: Method,
) -> (StatusCode, Json<Value>) {
    let org = if moved.load(Ordering::SeqCst) {
        "new-firm"
    } else {
        "old-firm"
    };
    if path == "orgs/old-firm/rename" && method == Method::POST {
        // The external side effect succeeds but its response is lost.
        moved.store(true, Ordering::SeqCst);
        return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
    }
    let body = if path == format!("orgs/{org}") {
        json!({"username":org,"id":21})
    } else if path == format!("repos/{org}/sample")
        || (org == "new-firm" && path == "repos/old-firm/sample")
    {
        json!({"owner":{"id":21},"id":812,"full_name":format!("{org}/sample")})
    } else if path == "repos/new-firm/workspace" {
        json!({"owner":{"id":21},"id":901,"full_name":"new-firm/workspace"})
    } else if path == "user" {
        json!({"login":"test-owner"})
    } else if path == format!("users/test-owner/orgs/{org}/permissions") {
        json!({"is_owner":true})
    } else {
        return (StatusCode::NOT_FOUND, Json(Value::Null));
    };
    (StatusCode::OK, Json(body))
}

#[tokio::test]
async fn interrupted_rename_resumes_with_original_project_and_repository_ids() {
    store::test_support::with_postgres(rehearse("old-firm")).await;
}

#[tokio::test]
async fn only_an_empty_answer_confirms_a_rename() {
    for (status, renamed) in [(204, true), (200, false), (403, false)] {
        let app = Router::new().route(
            "/api/v1/orgs/old-firm/rename",
            any(move || async move { StatusCode::from_u16(status).unwrap() }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let forge = Forge {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            client: Client::new(),
            token: "synthetic".into(),
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let args = FirmNamespaceMove {
            firm: Uuid::nil(),
            from: "old-firm".into(),
            forgejo_from: None,
            to: "new-firm".into(),
            organization_id: 21,
            token_stdin: false,
            adopt_existing: false,
            apply: true,
        };
        assert_eq!(forge.rename(&args).await.is_ok(), renamed, "{status}");
        server.abort();
    }
}

#[tokio::test]
async fn different_firm_and_provider_names_resume_to_one_verified_namespace() {
    store::test_support::with_postgres(rehearse("original-practice")).await;
}

async fn rehearse(firm_slug: &str) {
    let pg = PostgresDb::application().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let moved = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .route("/api/v1/{*path}", any(provider))
        .with_state(moved.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let forge = Forge {
        origin: origin.clone(),
        client: Client::new(),
        token: "synthetic".into(),
    };
    let firm: Uuid = sqlx::query_scalar(
        "INSERT INTO firm (name,slug,status) VALUES ('Synthetic',$1,'active') RETURNING id",
    )
    .bind(firm_slug)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let entity:Uuid=sqlx::query_scalar("WITH j AS (INSERT INTO jurisdiction (name,code) VALUES ('Synthetic','ST') RETURNING id), t AS (INSERT INTO entity_type (name) VALUES ('Synthetic') RETURNING id) INSERT INTO entity (name,entity_type_id,jurisdiction_id) SELECT 'Synthetic',t.id,j.id FROM t,j RETURNING id").fetch_one(pg.pool()).await.unwrap();
    let old_url = format!("{origin}/old-firm/sample.git");
    let project:Uuid=sqlx::query_scalar("INSERT INTO project (code,name,status,firm_id,entity_id,repository_url) VALUES ('sample','Synthetic','open',$1,$2,$3) RETURNING id").bind(firm).bind(entity).bind(&old_url).fetch_one(pg.pool()).await.unwrap();
    let external = "https://example.test/old-firm/other";
    sqlx::query("INSERT INTO project (code,name,status,firm_id,entity_id,repository_url) VALUES ('other','Synthetic','open',$1,$2,$3)").bind(firm).bind(entity).bind(external).execute(pg.pool()).await.unwrap();
    let mut args = FirmNamespaceMove {
        firm,
        from: firm_slug.into(),
        forgejo_from: (firm_slug != "old-firm").then(|| "old-firm".into()),
        to: "new-firm".into(),
        organization_id: 20,
        apply: true,
        token_stdin: false,
        adopt_existing: false,
    };
    assert!(coordinate(&pg, &forge, &args).await.is_err());
    args.organization_id = 21;
    args.apply = false;
    coordinate(&pg, &forge, &args).await.unwrap();
    assert!(!moved.load(Ordering::SeqCst));
    args.apply = true;
    assert!(coordinate(&pg, &forge, &args).await.is_err());
    assert!(moved.load(Ordering::SeqCst));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT slug FROM firm WHERE id=$1")
            .bind(firm)
            .fetch_one(pg.pool())
            .await
            .unwrap(),
        firm_slug
    );
    assert!(sqlx::query("UPDATE firm SET slug='new-firm' WHERE id=$1")
        .bind(firm)
        .execute(pg.pool())
        .await
        .is_err());

    assert_pending_move_is_protected(&pg, firm).await;
    if args.forgejo_from.is_some() {
        let previous = args.forgejo_from.replace("unrelated".into());
        assert!(coordinate(&pg, &forge, &args).await.is_err());
        args.forgejo_from = previous;
    }
    coordinate(&pg, &forge, &args).await.unwrap();
    coordinate(&pg, &forge, &args).await.unwrap();
    let (url,other,count):(String,String,i64)=sqlx::query_as("SELECT repository_url, (SELECT repository_url FROM project WHERE code='other'), (SELECT count(*) FROM firm_namespace_move WHERE completed_at IS NOT NULL) FROM project WHERE id=$1").bind(project).fetch_one(pg.pool()).await.unwrap();
    assert_eq!(
        (url, other, count),
        (
            format!("{origin}/new-firm/sample.git"),
            external.to_owned(),
            1
        )
    );
    let retired_names = std::collections::BTreeSet::from([firm_slug, args.source_organization()]);
    for name in retired_names {
        let retired_url = format!("{origin}/{name}/sample.git");
        let error = sqlx::query("UPDATE project SET repository_url=$1 WHERE id=$2")
            .bind(retired_url)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap_err();
        assert_eq!(
            error
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::code)
                .as_deref(),
            Some("23514")
        );
    }
    assert_removable_after_completion(&pg, firm).await;
    server.abort();
}

#[tokio::test]
async fn adoption_proves_the_recorded_organization_and_repository_without_renaming() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/api/v1/{*path}", any(provider))
            .with_state(Arc::new(AtomicBool::new(true)));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let forge = Forge {
            origin: origin.clone(),
            client: Client::new(),
            token: "synthetic".into(),
        };
        let firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (name,slug,status,rules_repository) VALUES ('Synthetic','old-firm','active','workspace') RETURNING id",
        ).fetch_one(pg.pool()).await.unwrap();
        let entity = store::test_support::seed_entity(&store::application_store::ApplicationStore::uninitialized()).await;
        let old_url = format!("{origin}/old-firm/sample.git");
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO project (code,name,status,firm_id,entity_id,repository_url)
             VALUES ('sample','Synthetic','open',$1,$2,$3) RETURNING id",
        ).bind(firm).bind(entity).bind(&old_url).fetch_one(pg.pool()).await.unwrap();
        let mut args = FirmNamespaceMove {
            firm,
            from: "old-firm".into(),
            forgejo_from: Some("new-firm".into()),
            to: "new-firm".into(),
            organization_id: 21,
            token_stdin: false,
            adopt_existing: true,
            apply: false,
        };

        assert_eq!(args.source_organization(), "old-firm");
        assert!(coordinate(&pg, &forge, &args).await.is_err());
        let wrong_repository = Binding { suffix: "sample.git".into(), repository_id: 813 };
        assert!(forge.verify_adopted_repository(&args, &wrong_repository).await.is_err());
        sqlx::query(
            "INSERT INTO firm_forgejo_organization (firm_id,organization,forgejo_id,owner_login)
             VALUES ($1,'old-firm',21,'test-owner')",
        ).bind(firm).execute(pg.pool()).await.unwrap();
        coordinate(&pg, &forge, &args).await.unwrap();
        let observed = || sqlx::query_as::<_, (String, String, i64)>(
            "SELECT p.repository_url, o.organization, (SELECT count(*) FROM firm_namespace_move)
             FROM project p JOIN firm_forgejo_organization o ON p.firm_id=o.firm_id WHERE p.id=$1",
        ).bind(project).fetch_one(pg.pool());
        assert_eq!(observed().await.unwrap(), (old_url, "old-firm".into(), 0));
        args.apply = true;
        coordinate(&pg, &forge, &args).await.unwrap();
        coordinate(&pg, &forge, &args).await.unwrap();
        assert_eq!(
            observed().await.unwrap(),
            (format!("{origin}/new-firm/sample.git"), "new-firm".into(), 1)
        );
        let rules_url = store::firm_library::rules_repository_url(&pg, firm, "https://forge.example.test/")
            .await.unwrap();
        assert_eq!(rules_url.as_deref(), Some("https://forge.example.test/new-firm/workspace"));
        server.abort();
    }).await;
}

async fn assert_pending_move_is_protected(pg: &PostgresDb, firm: Uuid) {
    assert!(
        sqlx::query("DELETE FROM firm_namespace_move WHERE firm_id=$1")
            .bind(firm)
            .execute(pg.pool())
            .await
            .is_err()
    );

    let mut unprivileged = pg.pool().begin().await.unwrap();
    sqlx::query(
        "SELECT set_config('navigator.firm_namespace_move',id::text,true) FROM firm_namespace_move",
    )
    .execute(&mut *unprivileged)
    .await
    .unwrap();
    sqlx::query("SET LOCAL ROLE pg_write_all_data")
        .execute(&mut *unprivileged)
        .await
        .unwrap();
    let refused = sqlx::query("UPDATE firm SET slug='new-firm'")
        .execute(&mut *unprivileged)
        .await
        .unwrap_err();
    assert_eq!(
        refused
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("23514")
    );
    unprivileged.rollback().await.unwrap();
}

async fn assert_removable_after_completion(pg: &PostgresDb, firm: Uuid) {
    sqlx::query("DELETE FROM project WHERE firm_id=$1")
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM firm WHERE id=$1")
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM firm_namespace_move WHERE firm_id=$1")
            .bind(firm)
            .fetch_one(pg.pool())
            .await
            .unwrap(),
        0
    );
}

fn move_args(adopt_existing: bool) -> FirmNamespaceMove {
    FirmNamespaceMove {
        firm: Uuid::nil(),
        from: "old-firm".into(),
        forgejo_from: None,
        to: "new-firm".into(),
        organization_id: 21,
        token_stdin: false,
        adopt_existing,
        apply: false,
    }
}

async fn forge_answering(
    path: &str,
    response: wiremock::ResponseTemplate,
) -> (wiremock::MockServer, Forge) {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path(path))
        .respond_with(response)
        .mount(&server)
        .await;
    let forge = Forge {
        origin: server.uri(),
        client: Client::builder().redirect(Policy::none()).build().unwrap(),
        token: "synthetic".into(),
    };
    (server, forge)
}

fn redirect_to(location: &str) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(301).insert_header("location", location)
}

#[tokio::test]
async fn the_old_namespace_is_free_only_when_it_is_gone_or_already_points_at_the_destination() {
    let args = move_args(false);
    let old = "/api/v1/orgs/old-firm";
    let refused = |result: Result<()>| result.unwrap_err().to_string();

    let (_server, forge) = forge_answering(old, wiremock::ResponseTemplate::new(404)).await;
    forge.verify_old_path(&args).await.unwrap();

    let canonical = json!({"id": 21, "username": "new-firm"});
    let (_server, forge) = forge_answering(
        old,
        wiremock::ResponseTemplate::new(200).set_body_json(canonical),
    )
    .await;
    forge.verify_old_path(&args).await.unwrap();

    let squatter = json!({"id": 99, "name": "old-firm"});
    let (_server, forge) = forge_answering(
        old,
        wiremock::ResponseTemplate::new(200).set_body_json(squatter),
    )
    .await;
    assert!(refused(forge.verify_old_path(&args).await).contains("occupied"));

    let (_server, forge) = forge_answering(old, redirect_to("/api/v1/orgs/new-firm")).await;
    forge.verify_old_path(&args).await.unwrap();

    let (_server, forge) = forge_answering(old, redirect_to("/api/v1/orgs/elsewhere")).await;
    assert!(refused(forge.verify_old_path(&args).await).contains("unexpected old namespace"));

    let (_server, forge) = forge_answering(old, wiremock::ResponseTemplate::new(302)).await;
    assert!(refused(forge.verify_old_path(&args).await).contains("missing redirect"));

    let (_server, forge) = forge_answering(old, wiremock::ResponseTemplate::new(500)).await;
    assert!(refused(forge.verify_old_path(&args).await).contains("returned 500"));
}

#[tokio::test]
async fn an_adopted_repository_is_proved_by_its_redirect_or_its_identity() {
    let args = move_args(true);
    let binding = Binding {
        suffix: "sample.git/".into(),
        repository_id: 812,
    };
    let old = "/api/v1/repos/old-firm/sample";
    let refused = |result: Result<()>| result.unwrap_err().to_string();

    let (_server, forge) = forge_answering(old, redirect_to("/api/v1/repos/new-firm/sample")).await;
    forge
        .verify_adopted_repository(&args, &binding)
        .await
        .unwrap();

    let (_server, forge) = forge_answering(old, redirect_to("/api/v1/repos/new-firm/other")).await;
    assert!(
        refused(forge.verify_adopted_repository(&args, &binding).await)
            .contains("unexpected destination")
    );

    let (_server, forge) = forge_answering(old, wiremock::ResponseTemplate::new(307)).await;
    assert!(
        refused(forge.verify_adopted_repository(&args, &binding).await).contains("no destination")
    );

    let (_server, forge) = forge_answering(old, wiremock::ResponseTemplate::new(503)).await;
    assert!(
        refused(forge.verify_adopted_repository(&args, &binding).await)
            .contains("could not be verified")
    );

    let other = json!({"id": 813, "owner": {"id": 21}});
    let (_server, forge) = forge_answering(
        old,
        wiremock::ResponseTemplate::new(200).set_body_json(other),
    )
    .await;
    assert!(
        refused(forge.verify_adopted_repository(&args, &binding).await)
            .contains("differs from destination")
    );
}

#[tokio::test]
async fn a_lookup_the_forge_refuses_is_an_error_and_a_rename_needs_no_content() {
    let (_server, forge) = forge_answering(
        "/api/v1/orgs/new-firm",
        wiremock::ResponseTemplate::new(403),
    )
    .await;
    let error = forge
        .organization("new-firm")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("lookup returned 403"), "{error}");

    let (_server, forge) = forge_answering(
        "/api/v1/orgs/old-firm/rename",
        wiremock::ResponseTemplate::new(200),
    )
    .await;
    let error = forge
        .rename(&move_args(false))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("rename returned 200"), "{error}");
}

#[test]
fn a_move_with_an_invalid_or_identical_namespace_stops_before_reading_the_forge() {
    let mut args = move_args(false);
    args.to = "Not A Slug".into();
    let refused = |args: &FirmNamespaceMove| run(args).unwrap_err().to_string();
    assert_eq!(refused(&args), "invalid namespace coordinates");
    let mut args = move_args(false);
    args.to = args.from.clone();
    assert_eq!(refused(&args), "invalid namespace coordinates");
    let mut args = move_args(false);
    args.organization_id = 0;
    assert_eq!(refused(&args), "invalid namespace coordinates");
}

#[test]
fn a_move_needs_the_installation_https_origin_and_the_git_credential_helper() {
    const ROOT: &str = "NAVIGATOR_FORGEJO_ROOT_URL";
    let refused = |args: &FirmNamespaceMove| format!("{:#}", run(args).unwrap_err());
    for origin in [
        "http://forge.example.test/",
        "https://forge.example.test/path",
        "https://forge.example.test/?page=1",
        "https://operator@forge.example.test/",
    ] {
        std::env::set_var(ROOT, origin);
        assert_eq!(
            refused(&move_args(false)),
            "expected the installation HTTPS origin",
            "{origin}"
        );
    }
    std::env::set_var(ROOT, "https://forge.example.test/");
    let mut args = move_args(false);
    args.token_stdin = true;
    assert_eq!(
        refused(&args),
        "use the Forgejo origin's Git OAuth credential helper"
    );
    // An accepted origin goes on to the database, which this process has none of.
    if std::env::var_os("NAVIGATOR_POSTGRES_HOST").is_none() {
        let error = refused(&move_args(false));
        assert!(
            !error.contains("origin") && !error.contains("helper"),
            "{error}"
        );
    }
    std::env::remove_var(ROOT);
}
