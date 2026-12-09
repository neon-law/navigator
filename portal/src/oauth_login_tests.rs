//! The branded sign-in welcome at `GET /auth/login`, driven through the
//! mounted routes with a disconnected store handle: nothing here reads or
//! writes a Person. The welcome names the firm before any provider is named;
//! these tests pin when it renders — the portal subtree everywhere, and every
//! firm-side deep link on a brand host — and when the fast path survives.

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
