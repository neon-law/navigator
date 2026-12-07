//! The centralized client-portal sign-in: one host presents the form, every
//! brand keeps its own session.
//!
//! The sign-in page is presented on the deployment's sign-in origin alone —
//! `www.guiebshook.com` in production, serving clients of every brand. Each
//! test here drives the real routers (OAuth + handoff routes, the host
//! middleware, a stub portal route behind the session boundary) against a
//! live PostgreSQL store and a wiremock Identity Platform:
//!
//! 1. A brand host's `/auth/login` renders **no** login form: it 303s to the
//!    sign-in origin, carrying the host it came from and a handoff nonce.
//! 2. The sign-in origin renders the form and accepts credentials for a
//!    client of every brand — Neon Law, Daybridge, and Vesta each complete
//!    the round trip back to their own host, which mints its own session.
//! 3. An already-authenticated per-host session reaches its brand's portal
//!    directly, never forced back through the sign-in host.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use http_body_util::BodyExt;
use tower::ServiceExt;
use views::brand::BrandKey;
use wiremock::ResponseTemplate;

/// The production sign-in origin: the G&S host's OAuth callback. This is also
/// what `OAUTH_REDIRECT_URI` must resolve to for the detour to admit the host.
const SIGN_IN_CALLBACK: &str = "https://www.guiebshook.com/auth/callback";

/// The sign-in origin as requests name it.
const SIGN_IN_HOST: &str = "www.guiebshook.com";

/// The brand hosts the round trip returns to, one client each.
const BRANDS: &[(&str, &str)] = &[
    ("www.neonlaw.com", "neon-client@example.test"),
    ("www.daybridgedivorce.com", "daybridge-client@example.test"),
    ("www.vestaestateplanning.com", "vesta-client@example.test"),
];

/// Per-host cookie jars — the handoff nonce and the session cookie are
/// host-only, so the test keeps one jar per host instead of sharing.
#[derive(Default)]
struct Jars(std::collections::HashMap<String, Vec<String>>);

impl Jars {
    fn absorb(&mut self, host: &str, headers: &axum::http::HeaderMap) {
        for value in headers.get_all(header::SET_COOKIE) {
            let cookie = value.to_str().expect("cookie header");
            let pair = cookie.split(';').next().expect("cookie pair").to_owned();
            self.0.entry(host.to_owned()).or_default().push(pair);
        }
    }

    fn header_for(&self, host: &str) -> Option<String> {
        let jar = self.0.get(host)?;
        (!jar.is_empty()).then(|| jar.join("; "))
    }
}

/// A hand-built router with the same seams production composes: the OAuth and
/// handoff routes under the host middleware, and a stub portal route behind
/// the session boundary, over a live PostgreSQL store.
fn portal_router(
    application_store: store::application_store::ApplicationStore,
    identity_endpoint: &str,
) -> axum::Router {
    let sessions = portal::session::SessionStore::new(portal::test_support::TEST_SESSION_KEY);
    let oauth = portal::oauth::OAuthConfig::new(
        "client123",
        "secret456",
        SIGN_IN_CALLBACK,
        "https://idp.example.com/oauth/authorize",
        "https://idp.example.com/oauth/token",
    );
    let canonical_host =
        portal::CanonicalHost::new(None).with_sign_in_origin(Some(SIGN_IN_CALLBACK));
    let auth = portal::oauth::AuthState {
        oauth,
        oauth_microsoft: None,
        oauth_apple: None,
        sessions: sessions.clone(),
        application_store,
        email: Arc::new(portal::email::CapturingEmail::new()),
        workflow_runtime: Arc::new(workflows::InMemoryRuntime::new()),
        bootstrap_owner_email: None,
        identity_password: Some(portal::oauth::IdentityPasswordConfig {
            api_key: "test-key".to_owned(),
            endpoint: identity_endpoint.to_owned(),
        }),
        identity_admin: None,
        secure_cookies: false,
        canonical_host: canonical_host.clone(),
        page_flow: None,
    };
    let auth_config = portal::auth::AuthConfig::new(false, None);
    let portal_stub = portal::session_boundary(
        axum::Router::new().route(
            "/app/projects",
            axum::routing::get(|| async { "client portal matters" }),
        ),
        &sessions,
        &auth_config,
    );
    axum::Router::new()
        .merge(portal_stub)
        .merge(portal::oauth::routes(auth))
        .layer(axum::middleware::from_fn_with_state(
            canonical_host,
            portal::canonical_host::resolve_brand_and_enforce_host,
        ))
        .layer(tower_cookies::CookieManagerLayer::new())
}

async fn send(
    router: &axum::Router,
    method: axum::http::Method,
    host: &str,
    uri: &str,
    cookies: Option<String>,
    form: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host);
    if let Some(cookies) = cookies {
        builder = builder.header(header::COOKIE, cookies);
    }
    if let Some(form) = form {
        builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        return router
            .clone()
            .oneshot(builder.body(Body::from(form.to_owned())).expect("request"))
            .await
            .expect("router response");
    }
    router
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("router response")
}

fn location_of(response: &axum::response::Response) -> String {
    response
        .headers()
        .get(header::LOCATION)
        .expect("redirect location")
        .to_str()
        .expect("location header")
        .to_owned()
}

async fn body_string(response: axum::response::Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .expect("collect body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf-8 body")
}

/// An Identity Platform password response whose `id_token` carries `email` for a
/// person with that `IdP` subject. The password path decodes the payload without
/// verifying a signature — its trust is the TLS call to Identity Platform,
/// which wiremock stands in for.
fn id_token(sub: &str, email: &str) -> String {
    let b64 = |json: String| B64.encode(json.as_bytes());
    let head = b64(r#"{"alg":"RS256","typ":"JWT"}"#.to_owned());
    let payload = b64(format!(
        r#"{{"sub":"{sub}","email":"{email}","email_verified":true,"name":"Test Client"}}"#
    ));
    format!("{head}.{payload}.not-verified-signature")
}

/// Stand in for Identity Platform's password endpoint: each seeded email gets
/// an `id_token` naming that client.
async fn mount_identity_platform(server: &wiremock::MockServer) {
    for (host, email) in BRANDS {
        let host = *host;
        let email = *email;
        let sub = format!(
            "idp-{}",
            host.strip_prefix("www.").unwrap_or(host).replace('.', "-")
        );
        let token = id_token(&sub, email);
        let body = serde_json::json!({"idToken": token, "localId": sub}).to_string();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/accounts:signInWithPassword"))
            .and(wiremock::matchers::body_string_contains(email))
            .respond_with(move |_request: &wiremock::Request| {
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_string(body.clone())
            })
            .mount(server)
            .await;
    }
}

/// The full round trip for one brand: the brand host hands the sign-in to the
/// origin, the origin accepts the client's credentials, and the completed
/// sign-in is handed back to the brand host, which mints its own session and
/// serves its portal.
async fn round_trip(router: &axum::Router, host: &str, email: &str, jars: &mut Jars) {
    // Step 1 — the brand host forwards its sign-in to the origin.
    let response = send(
        router,
        axum::http::Method::GET,
        host,
        "/auth/login?return_to=%2Fapp%2Fprojects",
        None,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{host} step 1");
    jars.absorb(host, response.headers());
    let location = location_of(&response);
    assert!(
        location.starts_with("https://www.guiebshook.com/auth/login?"),
        "{host} must hand its sign-in to the origin, got {location}"
    );

    // Step 2 — the sign-in origin renders the password form and keeps the
    // host the sign-in came from.
    let response = send(
        router,
        axum::http::Method::GET,
        SIGN_IN_HOST,
        &location,
        jars.header_for(SIGN_IN_HOST),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "origin sign-in page");
    jars.absorb(SIGN_IN_HOST, response.headers());
    let html = body_string(response).await;
    assert!(
        html.contains(r#"action="/auth/password""#),
        "the sign-in origin must render the password form: {html}"
    );
    let csrf = html
        .split(r#"name="csrf_token" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("csrf token on the sign-in form")
        .to_owned();

    // Step 3 — credentials complete on the origin and redirect back to the
    // brand host's handoff.
    let form = format!(
        "email={email}&password=correct-horse-battery&return_to=%2Fapp%2Fprojects&csrf_token={csrf}"
    );
    let response = send(
        router,
        axum::http::Method::POST,
        SIGN_IN_HOST,
        "/auth/password",
        jars.header_for(SIGN_IN_HOST),
        Some(&form),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "password submit");
    let location = location_of(&response);
    assert!(
        location.starts_with(&format!("https://{host}/auth/handoff?t=")),
        "the completed sign-in must be handed back to {host}, got {location}"
    );

    // Step 4 — the brand host redeems the handoff and mints its own session.
    let response = send(
        router,
        axum::http::Method::GET,
        host,
        &location,
        jars.header_for(host),
        None,
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::SEE_OTHER,
        "handoff redemption"
    );
    jars.absorb(host, response.headers());
    let landing = location_of(&response);
    assert_eq!(landing, "/app/projects", "{host} lands on its own portal");
    let jar = jars.header_for(host).unwrap_or_default();
    assert!(
        jar.contains("navigator_session="),
        "{host} must mint its own session cookie"
    );
}

/// The brand hosts present no sign-in of their own: `/auth/login` on every
/// non-G&S host is a 303 to the sign-in origin — no login form is rendered —
/// while the origin itself serves the form.
#[tokio::test]
async fn the_brand_hosts_present_no_login_form_and_hand_off_to_the_sign_in_host() {
    store::test_support::with_postgres(async {
        let router = portal_router(
            store::application_store::ApplicationStore::uninitialized(),
            "http://127.0.0.1:1",
        );

        for (host, _) in BRANDS {
            let response = send(
                &router,
                axum::http::Method::GET,
                host,
                "/auth/login",
                None,
                None,
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{host}");
            let html = body_string(response).await;
            assert!(
                !html.contains(r#"action="/auth/password""#),
                "{host} must not render a login form: {html}"
            );

            // The origin renders the form for the same visitor.
            let response = send(
                &router,
                axum::http::Method::GET,
                SIGN_IN_HOST,
                "/auth/login",
                None,
                None,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "origin sign-in page");
            assert!(
                body_string(response)
                    .await
                    .contains(r#"action="/auth/password""#),
                "the sign-in origin must render the login form"
            );
        }
    })
    .await;
}

/// The sign-in origin accepts credentials for a client of every brand key:
/// Neon Law and the consumer brands each complete the handoff back to their
/// own host and land on that host's portal under its own session.
#[tokio::test]
async fn credentials_of_a_client_of_every_brand_complete_on_their_brand_host() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();

        // A client of each brand, seeded before any sign-in.
        for (host, email) in BRANDS {
            let (name, _) = email.split_once('@').expect("email");
            store::persons::create(
                &application_store,
                &store::persons::NewPerson::with_role(name, *email, store::persons::Role::Client),
            )
            .await
            .expect("seed the brand's client");
            assert!(
                BrandKey::ALL
                    .iter()
                    .any(|key| key.hosts().iter().any(|candidate| candidate == host)),
                "{host} must be a brand host in the registry"
            );
        }

        let server = wiremock::MockServer::start().await;
        mount_identity_platform(&server).await;
        let router = portal_router(application_store, &server.uri());

        let mut jars = Jars::default();
        for (host, email) in BRANDS {
            round_trip(&router, host, email, &mut jars).await;

            // Step 5 — the brand host serves its portal under its own session.
            let response = send(
                &router,
                axum::http::Method::GET,
                host,
                "/app/projects",
                jars.header_for(host),
                None,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "{host} portal");
            assert_eq!(body_string(response).await, "client portal matters");
        }
    })
    .await;
}

/// An already-authenticated per-host session reaches its brand's portal
/// directly: the centralized sign-in moves where the form is presented, never
/// who holds the session, so no signed-in client is forced back through the
/// sign-in host.
#[tokio::test]
async fn an_existing_session_reaches_its_brand_portal_without_the_sign_in_host() {
    store::test_support::with_postgres(async {
        let router = portal_router(
            store::application_store::ApplicationStore::uninitialized(),
            "http://127.0.0.1:1",
        );

        let sessions = portal::session::SessionStore::new(portal::test_support::TEST_SESSION_KEY);
        let session = sessions.encode(&portal::session::SessionData::fresh(
            "daybridge-client-sub",
            store::persons::Role::Client,
        ));

        for host in [
            "www.neonlaw.com",
            "www.daybridgedivorce.com",
            "www.vestaestateplanning.com",
        ] {
            let response = send(
                &router,
                axum::http::Method::GET,
                host,
                "/app/projects",
                Some(format!(
                    "{}={session}",
                    portal::session::SESSION_COOKIE_NAME
                )),
                None,
            )
            .await;
            let status = response.status();
            let body = body_string(response).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{host} must serve its portal: {body}"
            );
            assert_eq!(body, "client portal matters");
            assert!(
                !body.contains("guiebshook.com"),
                "{host} must not bounce a live session to the sign-in host"
            );
        }
    })
    .await;
}
