#![allow(clippy::doc_markdown)]
//! Tests the public and authenticated MCP routes on the composed server.
//! Drives the router via `tower::ServiceExt::oneshot` without binding a socket.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use jsonwebtoken::{encode, EncodingKey, Header};
use portal::{AppState, AuthClaims, AuthConfig};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn state_with(auth: AuthConfig) -> AppState {
    AppState {
        auth,
        storage: std::sync::Arc::new(
            cloud::FsStorage::new(std::env::temp_dir().join("navigator-mcp-test-storage"))
                .await
                .unwrap(),
        ),
        ..portal::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await
    }
}

fn mcp_endpoint_for_role(role: store::persons::Role) -> &'static str {
    if role == store::persons::Role::Client {
        "/portal/mcp"
    } else {
        "/app/mcp"
    }
}

fn mcp_request(body: &Value, bearer: Option<&str>) -> Request<Body> {
    mcp_request_at("/app/mcp", body, bearer)
}

fn mcp_request_at(uri: &str, body: &Value, bearer: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(serde_json::to_vec(body).unwrap()))
        .unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn every_mcp_request_requires_a_bearer() {
    for disabled in [true, false] {
        let state = state_with(AuthConfig::new(disabled, Some("test-secret"))).await;
        let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
        for request in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_templates"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        ] {
            let response = app
                .clone()
                .oneshot(mcp_request(&request, None))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(response
                .headers()
                .contains_key(axum::http::header::WWW_AUTHENTICATE));
        }
    }
}

#[tokio::test]
async fn client_mcp_advertises_its_own_oauth_resource() {
    let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let discovery = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let response = app
        .clone()
        .oneshot(mcp_request_at("/portal/mcp", &discovery, None))
        .await
        .unwrap();
    let tools = body_json(response).await["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert!(tools.iter().any(|tool| tool["name"] == "list_templates"));
    assert!(tools.iter().all(|tool| tool["name"] != "create_person"));

    let request =
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects"}});
    let response = app
        .clone()
        .oneshot(mcp_request_at("/portal/mcp", &request, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers()[axum::http::header::WWW_AUTHENTICATE]
        .to_str()
        .unwrap()
        .ends_with("/.well-known/oauth-protected-resource/portal/mcp\""));

    let response = app
        .oneshot(
            Request::get("/.well-known/oauth-protected-resource/portal/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_json(response).await["resource"]
        .as_str()
        .unwrap()
        .ends_with("/portal/mcp"));
}

#[tokio::test]
async fn client_and_firm_sessions_use_only_their_mcp_endpoint() {
    use store::persons::{NewPerson, Role};
    store::test_support::with_postgres(async {
        let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
        let app = server::neon_router(
            state.clone(),
            std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
        );
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        for role in [
            Role::Client,
            Role::Clerk,
            Role::Lawyer,
            Role::Admin,
            Role::Owner,
        ] {
            let email = format!("{}-mcp@example.test", role.as_str());
            let person = store::persons::create(
                &state.application_store,
                &NewPerson::with_role(&email, &email, role),
            )
            .await
            .unwrap();
            store::mcp_authorization_codes::set_access(person.id, true)
                .await
                .unwrap();
            let mut session = portal::SessionData::fresh(&email, role);
            session.person_id = Some(person.id);
            session.email = Some(email);
            session.source = portal::SessionSource::Cli;
            let token = state.sessions.encode(&session);
            for (path, client_surface) in [("/portal/mcp", true), ("/app/mcp", false)] {
                let response = app
                    .clone()
                    .oneshot(mcp_request_at(path, &body, Some(&token)))
                    .await
                    .unwrap();
                let allowed = (role == Role::Client) == client_surface;
                assert_eq!(
                    response.status(),
                    if allowed {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    },
                    "{role:?} on {path}"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn app_mcp_rejects_invalid_bearer_instead_of_falling_back_to_discovery() {
    let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));

    let resp = app
        .oneshot(mcp_request_at(
            "/app/mcp",
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
            Some("invalid"),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signed_session_discovers_tools_and_initializes_over_http() {
    store::test_support::with_postgres(async {
        let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
        let mut session =
            portal::SessionData::fresh("lawyer@example.test", store::persons::Role::Lawyer);
        let person = store::persons::create(
            &state.application_store,
            &store::persons::NewPerson::with_role(
                "Synthetic Lawyer",
                "lawyer@example.test",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        session.person_id = Some(person.id);
        session.email = Some(person.email);
        session.source = portal::SessionSource::Cli;
        let token = state.sessions.encode(&session);
        let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
        let response = app
            .clone()
            .oneshot(mcp_request(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                Some(&token),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty());
        let response = app
            .oneshot(mcp_request(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
                Some(&token),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let names: Vec<_> = body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"create_person"));
        assert!(!names.contains(&"create_notation"));
    })
    .await;
}

#[tokio::test]
async fn a_bearer_without_a_verified_personal_identity_cannot_call_private_tools() {
    store::test_support::with_postgres(async {
    let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
    let token = encode(
        &Header::default(),
        &AuthClaims {
            sub: "opaque-subject".into(),
            exp: i64::try_from(jsonwebtoken::get_current_timestamp() + 3600).unwrap(),
            role: store::persons::Role::Lawyer,
        },
        &EncodingKey::from_secret(b"test-secret").unwrap(),
    )
    .unwrap();
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let response = app.oneshot(mcp_request(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_projects" } }),
        Some(&token)
    )).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }).await;
}

/// An HTTP client can supply a deployment bearer without surrendering the
/// actor/decision record for writes. Keep argument values outside the audit log.
#[tokio::test]
async fn signed_http_writes_record_the_person_and_decision() {
    use std::sync::Mutex;
    use store::persons::{NewPerson, Role};
    store::test_support::with_postgres(async {
        let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
        let app = server::neon_router(state.clone(), std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt().json().with_target(true)
            .with_writer(Mutex::new(log.reopen().unwrap())).finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        for (role, tool, authorized) in [
            (Role::Lawyer, "create_person", true),
            (Role::Client, "create_person", false),
            (Role::Lawyer, "create_notation", false),
        ] {
            let email = format!("{}-{tool}@example.test", role.as_str());
            let actor = store::persons::create(&state.application_store, &NewPerson::with_role(&email, &email, role))
                .await.unwrap();
            store::mcp_authorization_codes::set_access(actor.id,true).await.unwrap();
            let mut session = portal::SessionData::fresh(&email, role);
            session.person_id = Some(actor.id);
            session.email = Some(email.clone());
            session.source = portal::SessionSource::Cli;
            let token = state.sessions.encode(&session);
            let path = mcp_endpoint_for_role(role);
            let response = app.clone().oneshot(mcp_request_at(path, &json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":tool,"arguments":{"name":"Sample Contact","email":"fixture-contact@example.test"}}
            }), Some(&token))).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let result = body_json(response).await;
            assert_eq!(result["result"]["isError"].as_bool().unwrap_or(false), !authorized, "{result}");
            let events = std::fs::read_to_string(log.path()).unwrap();
            let entry = events.lines().map(|line| serde_json::from_str::<Value>(line).unwrap())
                .find(|entry| entry["target"] == "audit" && entry["fields"]["event"] == "mcp.tool.authorization"
                    && entry["fields"]["person_id"] == actor.id.to_string()).expect("actor's write decision");
            let fields = &entry["fields"];
            assert_eq!(fields["authorized"], authorized);
            assert_eq!(fields["role"], role.as_str());
            assert_eq!(fields["skill"], tool);
            assert_eq!(fields["confirmation_required"], tool == "create_notation");
            assert!(!entry.to_string().contains("@example.test"));
            assert!(!entry.to_string().contains("Sample Contact"));
        }
    }).await;
}

#[tokio::test]
async fn root_mcp_exposes_public_discovery_without_opening_tool_calls() {
    let state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let response = app
        .clone()
        .oneshot(mcp_request_at(
            "/mcp",
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(body["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Formation"));
    let denied = app.clone().oneshot(mcp_request_at(
        "/mcp",
        &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_person"}}),
        None,
    )).await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

    let request = Request::builder()
        .uri("/app/mcp")
        .header("accept", "text/event-stream")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

async fn assert_chatgpt_consent_surface(app: &axum::Router, consent: axum::response::Response) {
    assert_eq!(consent.status(), StatusCode::OK);
    assert_eq!(consent.headers()["cache-control"], "no-store");
    assert_eq!(consent.headers()["referrer-policy"], "no-referrer");
    let csp = consent.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(csp.contains("style-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp
        .split("; ")
        .any(|directive| directive == "form-action 'self'"));
    let html = consent.into_body().collect().await.unwrap().to_bytes();
    let html = std::str::from_utf8(&html).unwrap();
    assert!(html.contains(r#"<h1 id="consent-title">Sign in</h1>"#));
    assert!(html.contains("Allow access"));
    assert!(html.contains(">Cancel</button>"));
    assert!(!html.contains("Project access"));
    assert!(!html.contains("<select"));
    assert!(!html.contains("Nevada LLC"));
    assert!(html.contains("/public/css/mcp-consent.css"));
    let stylesheet = app
        .clone()
        .oneshot(
            Request::get("/public/css/mcp-consent.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stylesheet.status(), StatusCode::OK);
}

async fn connect_chatgpt(
    app: &axum::Router,
    session: &portal::SessionData,
    cookie: &str,
) -> String {
    let get = |path: &str| Request::builder().uri(path).body(Body::empty()).unwrap();
    let path = mcp_endpoint_for_role(session.role);
    let metadata = app
        .clone()
        .oneshot(get(&format!("/.well-known/oauth-protected-resource{path}")))
        .await
        .unwrap();
    assert_eq!(metadata.status(), StatusCode::OK);
    let resource_metadata = body_json(metadata).await;
    let resource = resource_metadata["resource"].as_str().unwrap();
    let issuer = resource_metadata["authorization_servers"][0]
        .as_str()
        .unwrap();
    let metadata = body_json(
        app.clone()
            .oneshot(get("/.well-known/oauth-authorization-server"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(metadata["issuer"], issuer);
    let verifier = portal::oauth::pkce_verifier();
    let callback = "https://chatgpt.com/connector_platform_oauth_redirect";
    let mut authorize =
        url::Url::parse(metadata["authorization_endpoint"].as_str().unwrap()).unwrap();
    authorize.query_pairs_mut().extend_pairs([
        ("client_id", "navigator-chatgpt"),
        ("redirect_uri", callback),
        ("state", "sample"),
        ("resource", resource),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        (
            "code_challenge",
            portal::oauth::pkce_challenge(&verifier).as_str(),
        ),
    ]);
    let path = &authorize[url::Position::BeforePath..];
    let login = app.clone().oneshot(get(path)).await.unwrap();
    assert!(login.headers()["location"]
        .to_str()
        .unwrap()
        .starts_with("/auth/login?return_to="));
    let consent = app
        .clone()
        .oneshot(
            Request::get(path)
                .header("cookie", format!("navigator_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_chatgpt_consent_surface(app, consent).await;
    let post = |path: &str, body: String| {
        Request::post(path)
            .header("cookie", format!("navigator_session={cookie}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(post(path, "csrf=invalid".into()))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let cancelled = app
        .clone()
        .oneshot(post(
            path,
            format!("csrf={}&decision=cancel", session.csrf_token),
        ))
        .await
        .unwrap();
    assert_chatgpt_consent_cancelled(cancelled, issuer).await;

    let response = app
        .clone()
        .oneshot(post(path, format!("csrf={}", session.csrf_token)))
        .await
        .unwrap();
    let redirect = oauth_browser_destination(response).await;
    let pairs: std::collections::HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(pairs["iss"], issuer);
    assert_eq!(pairs["state"], "sample");
    exchange_grant(app, &verifier, resource, callback, &pairs["code"]).await
}

async fn assert_chatgpt_consent_cancelled(response: axum::response::Response, issuer: &str) {
    let redirect = oauth_browser_destination(response).await;
    let pairs: std::collections::HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(pairs["iss"], issuer);
    assert_eq!(pairs["state"], "sample");
    assert_eq!(pairs["error"], "access_denied");
    assert!(!pairs.contains_key("code"));
}

async fn oauth_browser_destination(response: axum::response::Response) -> url::Url {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["referrer-policy"], "no-referrer");
    assert!(!response.headers().contains_key("location"));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = scraper::Html::parse_document(std::str::from_utf8(&bytes).unwrap());
    let refresh = scraper::Selector::parse("meta[http-equiv=refresh]").unwrap();
    let destination = html
        .select(&refresh)
        .next()
        .unwrap()
        .attr("content")
        .unwrap();
    let destination = destination.strip_prefix("0;url=").unwrap();
    let link = scraper::Selector::parse("a[rel=noreferrer]").unwrap();
    assert_eq!(
        html.select(&link).next().unwrap().attr("href"),
        Some(destination)
    );
    let redirect = url::Url::parse(destination).unwrap();
    assert_eq!(
        &redirect[..url::Position::AfterPath],
        "https://chatgpt.com/connector_platform_oauth_redirect"
    );
    redirect
}

async fn exchange_grant(
    app: &axum::Router,
    verifier: &str,
    resource: &str,
    callback: &str,
    code: &str,
) -> String {
    let exchange = |v: &str| {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", "navigator-chatgpt"),
                ("redirect_uri", callback),
                ("grant_type", "authorization_code"),
                ("code", code),
                ("resource", resource),
                ("code_verifier", v),
            ])
            .finish();
        Request::post("/auth/mcp/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(exchange(&portal::oauth::pkce_verifier()))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let response = app.clone().oneshot(exchange(verifier)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let token = body_json(response).await["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        app.clone()
            .oneshot(exchange(verifier))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let other_api = app
        .clone()
        .oneshot(
            Request::get("/auth/cli/whoami")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(other_api.status(), StatusCode::UNAUTHORIZED);
    token
}

/// Walk the hosted transport, the persisted questionnaire and the private PDF route together.
#[tokio::test]
async fn personal_formation_answers_resume_and_download_for_the_owner() {
    store::test_support::with_postgres(formation_journey()).await;
}

async fn formation_journey() {
    let mut state = state_with(AuthConfig::new(false, Some("test-secret"))).await;
    state.policy = portal::policy::PolicyClient::embedded().unwrap();
    let db = state.application_store.clone();
    store::seed::seed_canonical(&db, &state.storage)
        .await
        .unwrap();
    state.forms_registry =
        portal::test_support::stage_blank_forms(state.assets_storage.as_ref()).await;
    let app = portal::test_support::on_neon_host(server::neon_router(
        state.clone(),
        std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
    ));
    let mut tokens = Vec::new();
    let mut cookies = Vec::new();
    let mut people = Vec::new();
    for email in ["founder@example.test", "other@example.test"] {
        let person = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Example founder",
                email,
                store::persons::Role::Client,
            ),
        )
        .await
        .unwrap();
        assert!(!store::mcp_authorization_codes::allowed(person.id)
            .await
            .unwrap());
        store::mcp_authorization_codes::set_access(person.id, true)
            .await
            .unwrap();
        let mut session = portal::SessionData::fresh(email, person.role);
        session.email = Some(email.into());
        session.person_id = Some(person.id);
        let cookie = state.sessions.encode(&session);
        tokens.push(connect_chatgpt(&app, &session, &cookie).await);
        cookies.push(cookie);
        people.push(person.id);
    }
    for path in ["/app/mcp", "/mcp"] {
        let response = app
            .clone()
            .oneshot(mcp_request_at(
                path,
                &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                Some(&tokens[0]),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let mut expired = state.sessions.decode(&cookies[0]).unwrap();
    expired.exp = 0;
    let expired_cookie = state.sessions.encode(&expired);
    let mut scoped = state.sessions.decode(&cookies[0]).unwrap();
    scoped.source = portal::SessionSource::Ci;
    scoped.scope = Some(portal::session::SessionScope::Document(
        portal::session::DocumentScope {
            project_id: uuid::Uuid::new_v4(),
            project_code: "example-scope".into(),
        },
    ));
    let scoped_cookie = state.sessions.encode(&scoped);
    let refused = [
        (expired_cookie.as_str(), StatusCode::SEE_OTHER),
        (scoped_cookie.as_str(), StatusCode::FORBIDDEN),
    ];
    personal_questionnaire(&app, &tokens, &cookies, &refused).await;
    client_project_questionnaire(&app, &state, people[0], &tokens[1], &cookies[1]).await;
    store::mcp_authorization_codes::set_access(people[0], false)
        .await
        .unwrap();
    let revoked = app
        .clone()
        .oneshot(mcp_request_at(
            "/portal/mcp",
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            Some(&tokens[0]),
        ))
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::FORBIDDEN);
    for admitted in [false, true] {
        store::persons::set_admitted(&db, people[1], admitted)
            .await
            .unwrap();
    }
    let response = app
        .oneshot(mcp_request_at(
            "/portal/mcp",
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            Some(&tokens[1]),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

async fn formation_call(app: &axum::Router, token: &str, name: &str, arguments: Value) -> Value {
    call_tool_at(app, "/app/mcp", token, name, arguments).await
}

async fn client_formation_call(
    app: &axum::Router,
    token: &str,
    name: &str,
    arguments: Value,
) -> Value {
    call_tool_at(app, "/portal/mcp", token, name, arguments).await
}

async fn call_tool_at(
    app: &axum::Router,
    path: &str,
    token: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let response = app
        .clone()
        .oneshot(mcp_request_at(path, &rpc, Some(token)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await["result"].clone()
}

async fn personal_questionnaire(
    app: &axum::Router,
    tokens: &[String],
    cookies: &[String],
    refused_cookies: &[(&str, StatusCode)],
) {
    let mut result = client_formation_call(app, &tokens[0], "start_formation", json!({})).await;
    let id = result["structuredContent"]["notation_id"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a draft: {result}"))
        .to_owned();
    assert_eq!(
        client_formation_call(
            app,
            &tokens[1],
            "resume_formation",
            json!({"notation_id":id})
        )
        .await["isError"],
        true
    );
    assert_eq!(
        client_formation_call(app, &tokens[0], "start_formation", json!({})).await
            ["structuredContent"]["notation_id"],
        id
    );
    for (code, value) in [
        ("person__client", "Example Organizer"),
        ("entity__company", "Example Formation LLC"),
        ("person__registered_agent", "Example Agent"),
        ("custom_single_choice__management_structure", "members"),
        (
            "people__managing_members",
            r#"[{"name":"Example Organizer","title":"Member"}]"#,
        ),
        ("custom_datetime__formation_date", "2026-11-29"),
    ] {
        let resumed = client_formation_call(
            app,
            &tokens[0],
            "resume_formation",
            json!({"notation_id":id}),
        )
        .await;
        assert_eq!(
            resumed["structuredContent"]["question_code"], code,
            "{resumed}"
        );
        result = client_formation_call(
            app,
            &tokens[0],
            "answer_formation",
            json!({"notation_id":id,"question_code":code,"value":value}),
        )
        .await;
        assert_ne!(result["isError"], true, "{result}");
    }
    let replay = client_formation_call(
        app,
        &tokens[0],
        "answer_formation",
        json!({"notation_id":id,"question_code":"entity__company","value":"Duplicate LLC"}),
    )
    .await;
    assert_eq!(replay["isError"], true);
    assert_eq!(
        result["structuredContent"]["answers"]["entity__company"],
        "Example Formation LLC"
    );
    verify_private_pdf(app, &result, cookies).await;
    verify_private_notation_handoff(app, &result, &id, tokens, cookies, refused_cookies).await;
}

async fn verify_private_notation_handoff(
    app: &axum::Router,
    result: &Value,
    notation_id: &str,
    tokens: &[String],
    cookies: &[String],
    refused_cookies: &[(&str, StatusCode)],
) {
    let projects = client_formation_call(app, &tokens[0], "list_projects", json!({})).await;
    let project_id = &projects["structuredContent"]["projects"][0]["id"];
    assert!(project_id.is_string(), "{projects}");
    let args = json!({
        "project_id": project_id,
        "target": {"notation_id":notation_id}
    });
    assert_eq!(
        client_formation_call(app, &tokens[1], "notation_handoff", args.clone()).await["isError"],
        true
    );
    let handoff = client_formation_call(app, &tokens[0], "notation_handoff", args).await;
    let handoff_uri = handoff["structuredContent"]["url"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a handoff URL: {handoff}"))
        .parse::<axum::http::Uri>()
        .unwrap();
    let draft_uri = result["structuredContent"]["draft_pdf"]
        .as_str()
        .unwrap()
        .parse::<axum::http::Uri>()
        .unwrap();
    assert_eq!(
        format!("{}/draft.pdf", handoff_uri.path()),
        draft_uri.path()
    );

    for (cookie, expected) in cookies.iter().zip([StatusCode::OK, StatusCode::NOT_FOUND]) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(handoff_uri.path())
                    .header("cookie", format!("navigator_session={cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }

    let invalid_cookie = format!("{}x", cookies[0]);
    let local_invalid = (invalid_cookie.as_str(), StatusCode::SEE_OTHER);
    for &(cookie, status) in refused_cookies
        .iter()
        .chain(std::iter::once(&local_invalid))
    {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(handoff_uri.path())
                    .header("cookie", format!("navigator_session={cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::SEE_OTHER {
            assert!(response.headers()["location"]
                .to_str()
                .unwrap()
                .starts_with("/auth/login?return_to="));
        }
    }
}

async fn verify_private_pdf(app: &axum::Router, result: &Value, cookies: &[String]) {
    let uri = result["structuredContent"]["draft_pdf"]
        .as_str()
        .expect("private draft URL")
        .parse::<axum::http::Uri>()
        .unwrap();
    for (index, status) in [(0, StatusCode::OK), (1, StatusCode::NOT_FOUND)] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri.path())
                    .header("cookie", format!("navigator_session={}", cookies[index]))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        if index == 0 {
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(
                pdf::acroform::read_field_value(&bytes, "entity__company.name").as_deref(),
                Some("Example Formation LLC")
            );
        }
    }
}

async fn client_project_questionnaire(
    app: &axum::Router,
    state: &AppState,
    founder: uuid::Uuid,
    other_token: &str,
    other_cookie: &str,
) {
    use store::participation::{AddParticipantCommand, DriActor, DriRequest};
    use store::projects::DriSide;
    let db = &state.application_store;
    let lawyer = store::persons::create(
        db,
        &store::persons::NewPerson::with_role(
            "Example Counsel",
            "counsel@example.test",
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    let project = store::projects::create(
        db,
        &store::projects::NewProject {
            code: "example-company".into(),
            name: "Example Company".into(),
            status: "open".into(),
            entity_id: store::test_support::seed_entity_with_parents(db).await,
            firm_id: store::firms::firm_id_for_brand_key(db, "neon")
                .await
                .unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    for (person, side) in [(lawyer.id, DriSide::Lawyer), (founder, DriSide::Client)] {
        store::participation::add_participant(
            db,
            &AddParticipantCommand {
                project_id: project.id,
                person_id: person,
                dri: DriRequest::Designate(side),
                actor: DriActor::System,
            },
        )
        .await
        .unwrap();
    }
    store::test_support::seed_signed_onboarding(db, project.id, founder).await;
    let mut session = portal::SessionData::fresh(&lawyer.email, lawyer.role);
    session.email = Some(lawyer.email.clone());
    session.person_id = Some(lawyer.id);
    let cookie = state.sessions.encode(&session);
    let token = connect_chatgpt(app, &session, &cookie).await;
    let selected = json!({"project_id":project.id});
    let notations = store::notations::list_by_project(db, project.id)
        .await
        .unwrap()
        .len();
    let before_approval = formation_call(app, &token, "start_formation", selected.clone()).await;
    let approval = approval_path(&before_approval);
    assert_eq!(
        store::notations::list_by_project(db, project.id)
            .await
            .unwrap()
            .len(),
        notations
    );
    assert_eq!(
        client_formation_call(app, other_token, "start_formation", selected.clone()).await
            ["isError"],
        true
    );
    assert_cross_firm_formation_denied(app, db, &token).await;
    refuse_project_consent(app, &approval, lawyer.id, &cookie).await;
    approve_project(app, &approval, &session, &cookie, other_cookie).await;
    verify_template_handoff(app, project.id, &token, other_token, &cookie).await;

    let another_connection = connect_chatgpt(app, &session, &cookie).await;
    let pending = formation_call(
        app,
        &another_connection,
        "start_formation",
        selected.clone(),
    )
    .await;
    assert_ne!(approval_path(&pending), approval);
    let draft = formation_call(app, &token, "start_formation", selected).await;
    let notation = draft["structuredContent"]["notation_id"]
        .as_str()
        .expect("client Project draft");
    let args = json!({"project_id":project.id,"notation_id":notation,"question_code":"person__client","value":"Example Organizer"});
    assert_eq!(
        client_formation_call(app, other_token, "answer_formation", args.clone()).await["isError"],
        true
    );
    let saved = formation_call(app, &token, "answer_formation", args).await;
    assert_eq!(
        saved["structuredContent"]["question_code"], "entity__company",
        "{saved}"
    );

    assert_closed_formation_denied(app, db, &token, project.id).await;
}

async fn assert_closed_formation_denied(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    token: &str,
    project: uuid::Uuid,
) {
    let pg = db.postgres().await.unwrap();
    sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        formation_call(app, token, "start_formation", json!({"project_id":project})).await
            ["isError"],
        true
    );
}

async fn assert_cross_firm_formation_denied(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    token: &str,
) {
    let (firm, _) = store::test_support::seed_firm_with_new_brand(db, "example-neighbor").await;
    let project =
        store::test_support::seed_project_on_firm(db, Some(firm), "Example second Firm").await;
    let result = formation_call(
        app,
        token,
        "start_formation",
        json!({"project_id":project.id}),
    )
    .await;
    assert_eq!(result["isError"], true);
}

fn approval_path(result: &Value) -> String {
    let approval = &result["structuredContent"];
    assert_eq!(approval["status"], "project_approval_required");
    let url = url::Url::parse(approval["url"].as_str().unwrap()).unwrap();
    assert!(url.path().starts_with("/auth/mcp/project/"));
    url.path().to_owned()
}

/// Without a session the page asks for one and a form is refused; a lawyer
/// whose access an Owner withdrew learns nothing about the request.
async fn refuse_project_consent(app: &axum::Router, path: &str, lawyer: uuid::Uuid, cookie: &str) {
    let status = async |method, cookie: &str, content_type| {
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .method(method)
                    .header("cookie", format!("navigator_session={cookie}"))
                    .header("content-type", content_type)
                    .body(Body::from("csrf=forged"))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    };
    let form = "application/x-www-form-urlencoded";
    assert_eq!(status("GET", "", form).await, StatusCode::SEE_OTHER);
    assert_eq!(status("POST", "", form).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        status("POST", cookie, "text/plain").await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    for (allowed, expected) in [(false, StatusCode::NOT_FOUND), (true, StatusCode::OK)] {
        store::mcp_authorization_codes::set_access(lawyer, allowed)
            .await
            .unwrap();
        assert_eq!(status("GET", cookie, form).await, expected);
    }
}

async fn approve_project(
    app: &axum::Router,
    path: &str,
    session: &portal::SessionData,
    cookie: &str,
    outsider: &str,
) {
    let request = |method, cookie, csrf: &str| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .method(method)
                .header("cookie", format!("navigator_session={cookie}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}")))
                .unwrap(),
        )
    };
    assert_eq!(
        request("GET", outsider, "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request("POST", outsider, &session.csrf_token)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let page = request("GET", cookie, "").await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.into_body().collect().await.unwrap().to_bytes();
    let html = std::str::from_utf8(&html).unwrap();
    assert!(html.contains("Allow Project"));
    assert!(html.contains("Example Company"));
    assert_eq!(
        request("POST", cookie, "forged").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let approved = request("POST", cookie, &session.csrf_token).await.unwrap();
    assert_eq!(approved.status(), StatusCode::OK);
    let html = approved.into_body().collect().await.unwrap().to_bytes();
    assert!(std::str::from_utf8(&html)
        .unwrap()
        .contains("Project approved."));
}

async fn verify_template_handoff(
    app: &axum::Router,
    project_id: uuid::Uuid,
    lawyer_token: &str,
    outsider_token: &str,
    cookie: &str,
) {
    let args = json!({
        "project_id": project_id,
        "target": {"template_code":"mutual_nda"}
    });
    assert_eq!(
        client_formation_call(app, outsider_token, "notation_handoff", args.clone()).await
            ["isError"],
        true
    );
    let handoff = formation_call(app, lawyer_token, "notation_handoff", args).await;
    let url = handoff["structuredContent"]["url"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a Template URL: {handoff}"))
        .parse::<axum::http::Uri>()
        .unwrap();
    assert_eq!(url.path(), "/app/projects/example-company/notations/new");
    assert_eq!(url.query(), Some("template_code=mutual_nda"));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(url.path_and_query().unwrap().as_str())
                .header("cookie", format!("navigator_session={cookie}"))
                .extension(store::postgres::PostgresDb::application().await.unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    let document = scraper::Html::parse_document(&html);
    let field = scraper::Selector::parse(r#"input[name="template_code"]"#).unwrap();
    assert_eq!(
        document
            .select(&field)
            .next()
            .and_then(|input| input.value().attr("value")),
        Some("mutual_nda"),
        "the authenticated form must prefill the selected Template"
    );
}

/// A real RS256 key generated for this test only. The verifier sees its public half.
fn firm_verifier() -> (AuthConfig, EncodingKey, Header) {
    use jsonwebtoken::{jwk::Jwk, Algorithm};
    let generated = std::process::Command::new("openssl")
        .args(["genrsa", "2048"])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let key = EncodingKey::from_rsa_pem(&generated.stdout).unwrap();
    let mut jwk = Jwk::from_encoding_key(&key, Algorithm::RS256).unwrap();
    jwk.common.key_id = Some("fixture".into());
    let doc = serde_json::from_value(json!({"keys":[jwk]})).unwrap();
    let config =
        AuthConfig::from_jwks_document(false, &doc, Some("web"), Some("https://id.example.test"))
            .unwrap()
            .with_firm_client(Some("phone"));
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    (config, key, header)
}

async fn seed_firm_connector_instructions(
    db: &store::application_store::ApplicationStore,
    [primary, sibling, other]: [views::brand::BrandKey; 3],
) -> (uuid::Uuid, uuid::Uuid) {
    use store::firm_assumptions::{self, NewFirmAssumption, MCP_INSTRUCTIONS};

    let pg = db.postgres().await.unwrap();
    let (firm_a, actor_a) = store::test_support::seed_firm_with_new_brand(db, "mcp-firm-a").await;
    let (firm_b, actor_b) = store::test_support::seed_firm_with_new_brand(db, "mcp-firm-b").await;
    store::test_support::seed_compiled_brands_postgres(db).await;
    for (firm, brand) in [(firm_a, primary), (firm_a, sibling), (firm_b, other)] {
        sqlx::query("UPDATE firm_brand SET firm_id=$1 WHERE brand_key=$2")
            .bind(firm)
            .bind(brand.as_str())
            .execute(pg.pool())
            .await
            .unwrap();
    }
    for (firm, actor, subject, instruction) in [
        (firm_a, actor_a, "mcp-a", "Firm A synthetic instructions"),
        (firm_b, actor_b, "mcp-b", "Firm B synthetic instructions"),
    ] {
        store::persons::link_oidc_subject(db, actor, subject)
            .await
            .unwrap();
        firm_assumptions::set(
            &pg,
            firm,
            actor,
            &NewFirmAssumption {
                key: MCP_INSTRUCTIONS.into(),
                value: json!(instruction),
                reason: None,
            },
        )
        .await
        .unwrap();
    }
    (firm_a, firm_b)
}

#[tokio::test]
async fn firm_brand_hosts_bind_the_audience_and_return_only_the_token_firm_instructions() {
    store::test_support::with_postgres(async {
        use views::brand::BrandKey;

        let (config, key, header) = firm_verifier();
        let state = state_with(config).await;
        let primary = BrandKey::Neon;
        let sibling = BrandKey::Vesta;
        let other = BrandKey::GuiebShook;
        let (firm_a, firm_b) =
            seed_firm_connector_instructions(&state.application_store, [primary, sibling, other])
                .await;
        let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
        let token = |firm, subject: &str, audience: &str| {
            let now = jsonwebtoken::get_current_timestamp();
            encode(&header, &json!({
                "iss":"https://id.example.test","aud":["phone",format!("https://{audience}/mcp")],
                "iat":now,"nbf":now,"exp":now+300,"sub":subject,"typ":"Bearer",
                "azp":"phone","scope":"navigator:lawyer","custom":{"firm_id":firm},
            }), &key).unwrap()
        };
        let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize"});
        let request = |host: &str, bearer: Option<&str>| {
            let mut request = mcp_request_at("/mcp", &initialize, bearer);
            request.headers_mut().insert("host", host.parse().unwrap());
            request
        };
        for brand in [primary, sibling] {
            let host = brand.hosts()[0];
            let access = token(firm_a, "mcp-a", host);
            let response = app
                .clone()
                .oneshot(request(host, Some(&access)))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                body_json(response).await["result"]["instructions"],
                "Firm A synthetic instructions"
            );
        }
        let host = other.hosts()[0];
        let access = token(firm_b, "mcp-b", host);
        let response = app
            .clone()
            .oneshot(request(host, Some(&access)))
            .await
            .unwrap();
        assert_eq!(
            body_json(response).await["result"]["instructions"],
            "Firm B synthetic instructions"
        );
        let wrong_firm = token(firm_a, "mcp-a", host);
        let response = app
            .clone()
            .oneshot(request(host, Some(&wrong_firm)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            body_json(response).await["error"],
            "use_firm_connector_host"
        );
        let wrong_audience = token(firm_a, "mcp-a", primary.hosts()[0]);
        let response = app
            .clone()
            .oneshot(request(sibling.hosts()[0], Some(&wrong_audience)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = app.oneshot(request(host, None)).await.unwrap();
        let public = body_json(response).await;
        assert!(!public.to_string().contains("Firm B synthetic instructions"));
    })
    .await;
}

#[tokio::test]
async fn firm_bearer_scopes_mobile_matter_operations_and_revocation() {
    store::test_support::with_postgres(exercise_mobile_connector()).await;
}

#[allow(clippy::too_many_lines)]
async fn exercise_mobile_connector() {
    let (config, key, header) = firm_verifier();
    let state = state_with(config).await;
    let db = state.application_store.clone();
    let pg = db.postgres().await.unwrap();
    let (firm, actor) = store::test_support::seed_firm_with_new_brand(&db, "one-brand").await;
    let (other, _) = store::test_support::seed_firm_with_new_brand(&db, "other-brand").await;
    sqlx::query(
        "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'admin')",
    )
    .bind(actor)
    .bind(other)
    .execute(pg.pool())
    .await
    .unwrap();
    store::persons::link_oidc_subject(&db, actor, "mobile-subject")
        .await
        .unwrap();
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let metadata = body_json(
        app.clone()
            .oneshot(
                Request::get("/.well-known/oauth-protected-resource")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        metadata["authorization_servers"][0],
        "https://id.example.test"
    );
    let now = jsonwebtoken::get_current_timestamp();
    let claims = json!({"iss":"https://id.example.test","aud":["phone",metadata["resource"]],
            "iat":now,"nbf":now,"exp":now+300,"sub":"mobile-subject","typ":"Bearer",
            "azp":"phone","scope":"navigator:lawyer","custom":{"firm_id":firm}});
    let sign = |claims: &Value| encode(&header, claims, &key).unwrap();
    let token = sign(&claims);
    let catalog = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    for (field, value) in [
        ("iss", json!("https://elsewhere.example.test")),
        ("aud", json!("web")),
        ("scope", json!("profile")),
        ("typ", json!("Id")),
        ("azp", json!("web")),
        ("custom", json!({})),
        ("exp", json!(now - 1)),
        ("nbf", json!(now + 60)),
        ("act", json!({"sub":"other"})),
        ("cnf", json!({"jkt":"fixture"})),
    ] {
        let mut invalid = claims.clone();
        invalid[field] = value;
        let response = app
            .clone()
            .oneshot(mcp_request(&catalog, Some(&sign(&invalid))))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{field}");
    }
    let list = app
        .clone()
        .oneshot(mcp_request(&catalog, Some(&token)))
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let names = body_json(list).await["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        names,
        [
            "add_matter_note",
            "attorney_rate",
            "complete_verified_work",
            "create_person",
            "create_project",
            "edit_time",
            "list_docket_entries",
            "list_overdue_work",
            "list_projects",
            "list_time",
            "project_portal_link",
            "record_docket_entry",
            "record_time"
        ]
        .map(str::to_owned)
        .into_iter()
        .collect()
    );
    let glossary = formation_call(&app, &token, "glossary_list", json!({})).await;
    assert_eq!(glossary["isError"], true);
    let mut second = claims.clone();
    second["custom"]["firm_id"] = json!(other);
    let second = sign(&second);
    let mut matters = Vec::new();
    for (owner, bearer, code) in [(firm, &token, "phone-one"), (other, &second, "phone-two")] {
        let contact = formation_call(
            &app,
            bearer,
            "create_person",
            json!({"name":"Synthetic Contact","email":format!("{code}@example.test")}),
        )
        .await;
        let client = contact["structuredContent"]["id"].as_str().unwrap();
        let entity = store::firms::find_by_id(&db, owner)
            .await
            .unwrap()
            .unwrap()
            .entity_id
            .unwrap();
        let arguments = json!({"name":"Synthetic Matter","code":code,"client_dri_person_id":client,"entity_id":entity,"attestation":true});
        let opened = formation_call(&app, bearer, "create_project", arguments.clone()).await;
        let project = opened["structuredContent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{opened}"))
            .to_owned();
        matters.push((project, arguments));
    }
    let own = &matters[0].0;
    let foreign = &matters[1].0;
    let listed = formation_call(&app, &token, "list_projects", json!({})).await;
    let rows = listed["structuredContent"]["projects"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(own));
    let mut foreign_refs = matters[1].1.clone();
    foreign_refs["code"] = json!("must-stay-closed");
    assert_eq!(
        formation_call(&app, &token, "create_project", foreign_refs).await["isError"],
        true
    );
    for (project, permitted) in [(own, true), (foreign, false)] {
        let note = formation_call(
            &app,
            &token,
            "add_matter_note",
            json!({"project_id":project,"body":"Synthetic internal note"}),
        )
        .await;
        assert_eq!(note["structuredContent"]["id"].is_string(), permitted);
    }
    assert_eq!(
        formation_call(
            &app,
            &token,
            "show_person",
            json!({"email":"elsewhere@example.test"})
        )
        .await["isError"],
        true
    );
    exercise_docket_connector(&app, &db, &token, own, foreign).await;
    exercise_time_connector(&app, &pg, &token, actor, own, foreign).await;

    sqlx::query("DELETE FROM person_firm_role WHERE person_id=$1 AND firm_id=$2")
        .bind(actor)
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        app.clone()
            .oneshot(mcp_request(&catalog, Some(&token)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.oneshot(mcp_request(&catalog, Some(&second)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
}

async fn assert_connector_rejects(
    app: &axum::Router,
    token: &str,
    name: &str,
    arguments: Value,
    reason: &str,
) {
    let result = formation_call(app, token, name, arguments).await;
    assert_eq!(result["isError"], true, "{name}: {result}");
    let message = result["content"][0]["text"].as_str().unwrap();
    assert!(message.contains(reason), "{name}: {message}");
    assert!(
        result.get("structuredContent").is_none(),
        "{name}: {result}"
    );
}

async fn open_connector_case(
    db: &store::application_store::ApplicationStore,
    project: &str,
) -> uuid::Uuid {
    store::cases::open_case(
        db,
        &store::cases::NewCase {
            project_id: project.parse().unwrap(),
            caption: "Synthetic docket fixture",
            forum: None,
            jurisdiction: None,
            docket_number: None,
            judge: None,
            posture: "petitioner",
        },
    )
    .await
    .unwrap()
    .id
}

async fn exercise_docket_connector(
    app: &axum::Router,
    db: &store::application_store::ApplicationStore,
    token: &str,
    project: &str,
    other_project: &str,
) {
    let case = open_connector_case(db, project).await;
    let other_case = open_connector_case(db, other_project).await;
    let case_args = json!({"project_id":project,"case_id":case});
    for invalid in [
        json!({"project_id":other_project,"case_id":other_case}),
        json!({"project_id":project,"case_id":other_case}),
    ] {
        assert_connector_rejects(app, token, "list_docket_entries", invalid, "Project case").await;
    }

    let args = json!({
        "project_id":project,"case_id":case,"request_id":uuid::Uuid::new_v4(),
        "entry_number":"3-1","kind":"notice","title":"  Synthetic notice  ",
        "filed_or_served_on":"2026-01-10"
    });
    for (key, value, reason) in [
        ("number_pending", json!(true), "either an entry number"),
        ("kind", json!("misspelled"), "Unknown Docket Entry kind"),
        ("kind", json!("hearing"), "scheduled time is required"),
        ("filed_or_served_on", json!("January 10"), "Use YYYY-MM-DD"),
        (
            "document_id",
            json!(uuid::Uuid::new_v4()),
            "Project document",
        ),
        ("case_id", json!(other_case), "Project case"),
    ] {
        let mut invalid = args.clone();
        invalid[key] = value;
        assert_connector_rejects(app, token, "record_docket_entry", invalid, reason).await;
    }
    let first = formation_call(app, token, "record_docket_entry", args.clone()).await;
    let entry = &first["structuredContent"]["entry"];
    assert!(entry["id"].is_string(), "{first}");
    assert_eq!(entry["entry_number"], "3-1");
    assert_eq!(entry["title"], "Synthetic notice");
    assert_eq!(entry["filed_or_served_on"], "2026-01-10");
    let retry = formation_call(app, token, "record_docket_entry", args).await;
    assert_eq!(retry["structuredContent"]["entry"], *entry);

    let pending = formation_call(
        app,
        token,
        "record_docket_entry",
        json!({
            "project_id":project,"case_id":case,"request_id":uuid::Uuid::new_v4(),
            "number_pending":true,"kind":"hearing","title":"Synthetic hearing",
            "scheduled_on":"2026-01-20T20:00:00Z"
        }),
    )
    .await;
    let hearing = &pending["structuredContent"]["entry"];
    assert!(hearing["id"].is_string(), "{pending}");
    assert!(hearing["entry_number"].is_null());
    assert_eq!(hearing["scheduled_on"], "2026-01-20T20:00:00Z");

    let listed = formation_call(app, token, "list_docket_entries", case_args).await;
    let entries = listed["structuredContent"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.contains(entry));
    assert!(entries.contains(hearing));
}

async fn set_connector_fixture_rate(
    pg: &store::postgres::PostgresDb,
    actor: uuid::Uuid,
    project: Option<&str>,
    cents: i32,
    date: &str,
) {
    store::attorney_rates::set_hourly_rate(
        pg,
        store::attorney_rates::NewAttorneyRate {
            person_id: actor,
            project_id: project.map(|project| project.parse().unwrap()),
            hourly_rate_cents: cents,
            effective_on: date.parse().unwrap(),
        },
    )
    .await
    .unwrap();
}

async fn exercise_time_connector(
    app: &axum::Router,
    pg: &store::postgres::PostgresDb,
    token: &str,
    actor: uuid::Uuid,
    project: &str,
    other_project: &str,
) {
    let rate_args = json!({"project_id":project,"performed_on":"2026-01-15"});
    set_connector_fixture_rate(pg, actor, None, 40_000, "2026-01-01").await;
    let ambiguous = formation_call(app, token, "attorney_rate", rate_args.clone()).await;
    assert_eq!(ambiguous["structuredContent"], json!({"rate":null}));

    let args = json!({
        "project_id":project,"request_id":uuid::Uuid::new_v4(),
        "performed_on":"2026-01-15","narrative":"Review synthetic filing",
        "charge":"bill","hours_tenths":5
    });
    assert_connector_rejects(
        app,
        token,
        "record_time",
        args.clone(),
        "no unambiguous Attorney Rate",
    )
    .await;
    set_connector_fixture_rate(pg, actor, Some(project), 60_000, "2026-01-01").await;
    let rate = formation_call(app, token, "attorney_rate", rate_args).await;
    assert_eq!(
        rate["structuredContent"]["rate"],
        json!({"rate_cents_per_hour":60_000,"source":"matter"})
    );

    for (key, value, reason) in [
        ("minutes", json!(45), "Use minutes or hours_tenths"),
        ("hours_tenths", json!(i32::MAX), "Invalid duration"),
        ("request_id", json!(uuid::Uuid::nil()), "non-nil request ID"),
        ("timekeeper_id", json!(uuid::Uuid::new_v4()), "Timekeeper"),
        ("project_id", json!(other_project), "Project"),
    ] {
        let mut invalid = args.clone();
        invalid[key] = value;
        assert_connector_rejects(app, token, "record_time", invalid, reason).await;
    }

    let first = formation_call(app, token, "record_time", args.clone()).await;
    let recorded = &first["structuredContent"];
    assert!(recorded["entry"]["id"].is_string(), "{first}");
    assert_eq!(recorded["entry"]["attorney_id"], json!(actor));
    assert_eq!(recorded["entry"]["minutes"], 30);
    assert_eq!(recorded["amount_cents"], 30_000);
    assert_eq!(recorded["rate_source"], "matter");

    set_connector_fixture_rate(pg, actor, Some(project), 90_000, "2026-01-12").await;
    let retry = formation_call(app, token, "record_time", args).await;
    assert_eq!(retry["structuredContent"], *recorded);
    verify_connector_time_edit(app, token, project, other_project, &recorded["entry"]["id"]).await;
}

async fn verify_connector_time_edit(
    app: &axum::Router,
    token: &str,
    project: &str,
    other_project: &str,
    entry: &Value,
) {
    assert_connector_rejects(
        app,
        token,
        "edit_time",
        json!({"project_id":other_project,"entry_id":entry,"minutes":15}),
        "Project",
    )
    .await;
    let edit = formation_call(
        app, token, "edit_time",
        json!({"project_id":project,"entry_id":entry,"minutes":15,"narrative":"Correct synthetic duration"}),
    )
    .await;
    let revised = &edit["structuredContent"];
    assert_eq!(revised["entry"]["id"], *entry, "{edit}");
    assert_eq!(
        revised["entry"]["description"],
        "Correct synthetic duration"
    );
    assert_eq!(revised["rate_cents_per_hour"], 60_000);
    assert_eq!(revised["amount_cents"], 15_000);

    let charge = formation_call(
        app,
        token,
        "record_time",
        json!({
            "project_id":project,"request_id":uuid::Uuid::new_v4(),
            "performed_on":"2026-01-15","narrative":"Nonbillable synthetic work",
            "charge":"no-charge","minutes":6
        }),
    )
    .await;
    let no_charge = &charge["structuredContent"];
    assert_eq!(no_charge["entry"]["billable"], false, "{charge}");
    assert_eq!(no_charge["rate_source"], "not_billable");
    assert_eq!(no_charge["amount_cents"], 0);

    let listed = formation_call(app, token, "list_time", json!({"project_id":project})).await;
    let entries = listed["structuredContent"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.contains(revised));
    assert!(entries.contains(no_charge));
}
