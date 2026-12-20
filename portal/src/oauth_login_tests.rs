//! The branded sign-in welcome at `GET /auth/login`, driven through the
//! mounted routes. The welcome names the Firm before any provider is named.
//! The callback test follows Brand links through sign-in, handoff, and sign-out.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use crate::oauth::{AuthState, OAuthConfig};
use crate::session::SessionStore;
use crate::test_support::TEST_SESSION_KEY;

const BRAND_HOST: &str = "www.guiebshook.com";

fn sessions() -> SessionStore {
    SessionStore::new(TEST_SESSION_KEY)
}

/// One provider, no password door: the deployment shape whose `/auth/login`
/// is otherwise a bare immediate redirect.
fn app() -> Router {
    crate::oauth::routes(AuthState {
        oauth: OAuthConfig::new(
            "client",
            "secret",
            "https://app.example.com/auth/callback",
            "https://idp.example.com/authorize",
            "https://idp.example.com/token",
        ),
        oauth_microsoft: None,
        oauth_apple: None,
        sessions: sessions(),
        application_store: store::application_store::ApplicationStore::uninitialized(),
        email: Arc::new(crate::email::CapturingEmail::new()),
        workflow_runtime: Arc::new(workflows::InMemoryRuntime::new()),
        bootstrap_owner_email: None,
        identity_password: None,
        identity_admin: None,
        secure_cookies: false,
        canonical_host: crate::CanonicalHost::new(None),
    })
    .layer(tower_cookies::CookieManagerLayer::new())
}

async fn get(
    app: &Router,
    host: Option<&str>,
    return_to: &str,
) -> (StatusCode, Option<String>, String) {
    let mut request = Request::builder()
        .method("GET")
        .uri(format!("/auth/login?return_to={return_to}"))
        .body(Body::empty())
        .expect("login request builds");
    if let Some(host) = host {
        request
            .headers_mut()
            .insert(header::HOST, header::HeaderValue::from_str(host).unwrap());
    }
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(axum::http::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    (status, location, body)
}

/// A firm name the page's own chrome resolves, so the assertion names the
/// same string the welcome renders.
fn firm_name() -> String {
    webapp::public_chrome::firm_public_chrome(vec![]).firm_name
}

/// A lawyer arriving from a firm-side workbench link on the brand host meets
/// the same branded sign-in a portal link shows — not the identity
/// provider's own screen. The Project code the link carries cannot resolve
/// against the disconnected store, so the firm-only copy renders instead of
/// an error.
#[tokio::test]
async fn a_firm_side_deep_link_on_a_brand_host_renders_the_branded_welcome() {
    for return_to in [
        "/app/projects/sample-transactional",
        "/app/projects/sample-transactional/workbench",
        "/app/team",
        "/app",
    ] {
        let (status, location, body) = get(&app(), Some(BRAND_HOST), return_to).await;
        assert_eq!(status, StatusCode::OK, "{return_to}: {body}");
        assert_eq!(location, None, "{return_to} must not redirect: {body}");
        assert!(
            body.contains(webapp::auth_pages::CONTACT_US),
            "{return_to}: the branded welcome never rendered: {body}"
        );
        assert!(
            body.contains(&firm_name()),
            "{return_to}: the firm is never named: {body}"
        );
    }
}

/// The portal subtree keeps rendering the welcome on every host, including
/// the callback origin: nothing about the original trigger narrows.
#[tokio::test]
async fn the_portal_subtree_welcome_is_unchanged_without_a_brand_host() {
    let (status, location, body) =
        get(&app(), None, "/app/projects/sample-transactional/portal/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(location, None, "{body}");
    assert!(body.contains(webapp::auth_pages::CONTACT_US), "{body}");
}

/// A plain visit to the entry URL — no deep link — keeps the one-click
/// redirect, on the brand host exactly as everywhere else.
#[tokio::test]
async fn a_brand_host_visit_without_a_deep_link_keeps_the_fast_path() {
    let (status, location, _) = get(&app(), Some(BRAND_HOST), "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        location
            .as_deref()
            .is_some_and(|target| target.starts_with("/auth/login/oidc")),
        "expected the provider handoff redirect, got {location:?}"
    );
}

/// Brand-host keying: the same firm-side link on the callback origin still
/// takes the immediate redirect — no other deployment's entry changes.
#[tokio::test]
async fn the_callback_origin_keeps_the_fast_path_for_firm_side_links() {
    let (status, location, _) = get(
        &app(),
        Some("app.example.com"),
        "/app/projects/sample-transactional",
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        location
            .as_deref()
            .is_some_and(|target| target.starts_with("https://idp.example.com/authorize")),
        "expected the immediate IdP redirect, got {location:?}"
    );
}

async fn browser_request(
    app: &Router,
    host: &str,
    path: &str,
    cookies: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::get(path)
                .header(header::HOST, host)
                .header(header::COOKIE, cookies)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

fn location(response: &axum::response::Response) -> &str {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn response_cookie<'a>(response: &'a axum::response::Response, name: &str) -> &'a str {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.split_once('=').is_some_and(|(key, _)| key == name))
        .unwrap_or_else(|| panic!("missing {name} in {:?}", response.headers()))
}

fn path_and_query(url: &url::Url) -> &str {
    &url[url::Position::BeforePath..]
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The full redirect chain shares one isolated fixture.
async fn brand_links_keep_their_host_path_and_query_through_shared_sign_in() {
    use crate::host_handoff::{HANDOFF_NONCE_COOKIE, RETURN_HOST_COOKIE};
    use crate::session::SESSION_COOKIE_NAME;
    use crate::test_support::{oidc_verifier, sign_id_token};
    use store::persons::{NewPerson, Role};
    use views::brand::BrandKey;
    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

    store::test_support::with_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let mut client = NewPerson::with_role("Portal Client", "client@example.test", Role::Client);
        client.oidc_subject = Some("synthetic-client".into());
        let client = store::persons::create(&db, &client).await.unwrap();
        let mut lawyer = NewPerson::with_role("Portal Lawyer", "lawyer@example.test", Role::Lawyer);
        lawyer.oidc_subject = Some("synthetic-lawyer".into());
        let lawyer = store::persons::create(&db, &lawyer).await.unwrap();
        let idp = MockServer::start().await;
        let primary = "app.example.test";
        let mut state = crate::test_support::app_state(db).await;
        state.canonical_host = crate::CanonicalHost::new(Some(primary.into()))
            .with_local_ports([(30067, BrandKey::Neon), (30068, BrandKey::DeleteYourData)].into());
        state.oauth = Some(
            OAuthConfig::new(
                "client",
                "synthetic",
                format!("https://{primary}/auth/callback"),
                "https://idp.example.test/authorize",
                format!("{}/token", idp.uri()),
            )
            .with_id_token_verifier(oidc_verifier("client")),
        );
        let app = crate::router(state);

        let mut primary_lawyer_cookie = None;
        for (host, landing, person) in [
            (
                "localhost:30067",
                "/portal/projects/example-invitation",
                &client,
            ),
            (
                "127.0.0.1:30068",
                "/portal/projects/example-sibling/documents?folder=Draft%20Work&term=A%2BB&next=https://example.test/parts",
                &client,
            ),
            (
                "127.0.0.1:30068",
                "/app/projects/example-sibling?as=client-dri&source=workbench",
                &lawyer,
            ),
        ] {
            idp.reset().await;
            let workspace = landing.starts_with("/app/");
            let welcome = if workspace {
                // A brand host serves no workspace, signed in or not; a
                // lawyer who starts on its sign-in page lands on the firm's.
                let refused = browser_request(&app, host, landing, "").await;
                assert_eq!(refused.status(), StatusCode::NOT_FOUND);
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("return_to", landing)
                    .finish();
                format!("/auth/login?{query}")
            } else {
                let signed_out = browser_request(&app, host, landing, "").await;
                location(&signed_out).to_owned()
            };
            let welcome = welcome.as_str();
            let welcome_url = url::Url::parse(&format!("http://{host}{welcome}")).unwrap();
            assert_eq!(
                welcome_url.query_pairs().next().unwrap(),
                ("return_to".into(), landing.into())
            );
            let response = browser_request(&app, host, welcome, "").await;
            assert_eq!(response.status(), StatusCode::OK);
            let html = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let html = String::from_utf8_lossy(&html);
            let provider_path = "/auth/login/oidc?";
            let (_, link) = html.split_once(&format!(r#"href="{provider_path}"#)).unwrap();
            let (query, _) = link.split_once('"').unwrap();
            let provider = format!("{provider_path}{query}");
            let detour = browser_request(&app, host, &provider, "").await;
            let nonce = response_cookie(&detour, HANDOFF_NONCE_COOKIE)
                .split(';')
                .next()
                .unwrap();
            let detour_url = url::Url::parse(location(&detour)).unwrap();
            assert_eq!(detour_url.host_str(), Some(primary));

            let begin = browser_request(&app, primary, path_and_query(&detour_url), "").await;
            let authorize = url::Url::parse(location(&begin)).unwrap();
            let params: std::collections::HashMap<_, _> = authorize.query_pairs().collect();
            let token = sign_id_token(
                "client",
                &params["nonce"],
                person.oidc_subject.as_deref().unwrap(),
                &person.email,
                "Portal fixture",
            );
            Mock::given(matchers::method("POST"))
                .and(matchers::path("/token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id_token": token
                })))
                .expect(1)
                .mount(&idp)
                .await;
            let callback_cookies = [crate::oauth::PRE_AUTH_COOKIE_NAME, RETURN_HOST_COOKIE]
                .map(|name| response_cookie(&begin, name).split(';').next().unwrap())
                .join("; ");
            let callback = browser_request(
                &app,
                primary,
                &format!("/auth/callback?code=synthetic&state={}", params["state"]),
                &callback_cookies,
            )
            .await;
            if workspace {
                assert_eq!(location(&callback), landing, "stays on the firm's host");
                primary_lawyer_cookie = Some(
                    response_cookie(&callback, SESSION_COOKIE_NAME)
                        .split(';').next().unwrap().to_owned(),
                );
                let served = browser_request(&app, primary, landing, "").await;
                assert_ne!(served.status(), StatusCode::NOT_FOUND);
                continue;
            }
            let handoff = url::Url::parse(location(&callback)).unwrap();
            assert_eq!(handoff.origin(), welcome_url.origin());
            assert_eq!(handoff.path(), "/auth/handoff");

            let returned = browser_request(&app, host, path_and_query(&handoff), nonce).await;
            assert_eq!(location(&returned), landing);
            let cookie = response_cookie(&returned, SESSION_COOKIE_NAME)
                .split(';')
                .next()
                .unwrap();
            let session = sessions()
                .decode(cookie.split_once('=').unwrap().1)
                .unwrap();
            assert_eq!(session.person_id, Some(person.id));
            assert_eq!(session.role, person.role);
            assert!(response_cookie(&returned, HANDOFF_NONCE_COOKIE).contains("Max-Age=0"));

            let logout = browser_request(&app, host, "/auth/logout", cookie).await;
            assert_eq!(location(&logout), "/");
            assert!(response_cookie(&logout, SESSION_COOKIE_NAME).contains("Max-Age=0"));
            assert_eq!(
                location(&browser_request(&app, host, landing, "").await),
                welcome
            );
        }

        let host = "127.0.0.1:30068";
        let landing = "/portal?as=client-dri&of=example-sibling";
        let primary_cookie = primary_lawyer_cookie.unwrap();
        let entry = browser_request(&app, host, landing, "").await;
        let brand_start = browser_request(&app, host, location(&entry), "").await;
        let nonce = response_cookie(&brand_start, HANDOFF_NONCE_COOKIE)
            .split(';').next().unwrap();
        let detour = url::Url::parse(location(&brand_start)).unwrap();
        assert_eq!(detour.host_str(), Some(primary));
        let central_path = path_and_query(&detour);

        let fallback = browser_request(&app, primary, central_path, "").await;
        let fallback = url::Url::parse(location(&fallback)).unwrap();
        assert_eq!(fallback.path(), "/auth/login");
        assert_eq!(fallback.host_str(), Some("127.0.0.1"));
        assert_eq!(fallback.query_pairs().next().unwrap().1, landing);

        let shared = browser_request(&app, primary, central_path, &primary_cookie).await;
        let jump = url::Url::parse(location(&shared)).unwrap();
        assert_eq!(jump.path(), "/auth/handoff");
        assert_eq!(jump.host_str(), Some("127.0.0.1"));
        let refused = browser_request(&app, host, path_and_query(&jump), "").await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let returned = browser_request(&app, host, path_and_query(&jump), nonce).await;
        assert_eq!(location(&returned), landing);
        let cookie = response_cookie(&returned, SESSION_COOKIE_NAME)
            .split(';').next().unwrap();
        let decode = |cookie: &str| sessions().decode(cookie.split_once('=').unwrap().1).unwrap();
        let source = decode(&primary_cookie);
        let shared = decode(cookie);
        assert_eq!(shared.person_id, Some(lawyer.id));
        assert_eq!(shared.role, Role::Lawyer);
        assert_eq!(shared.authenticated_at_micros, source.authenticated_at_micros);
        assert_eq!(shared.exp, source.exp);
        assert_ne!(shared.csrf_token, source.csrf_token);
    })
    .await;
}
