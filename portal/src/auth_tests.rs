//! The session and bearer boundaries, driven through mounted middleware:
//! who is admitted, how an anonymous caller is refused, and that a scoped CI
//! session never leaves its routes.

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::{Extension, Router};
use jsonwebtoken::{encode, EncodingKey, Header};
use store::persons::Role;
use tower::ServiceExt;
use uuid::Uuid;

use super::{
    inject_bearer_session, inject_optional_session, require_auth, require_session, AuthClaims,
    AuthConfig,
};
use crate::session::{
    DocumentScope, SessionData, SessionScope, SessionSource, SessionStore, SESSION_COOKIE_NAME,
};
use crate::test_support::TEST_SESSION_KEY;

const SECRET: &str = "synthetic-bearer-secret";

fn sessions() -> SessionStore {
    SessionStore::new(TEST_SESSION_KEY)
}

/// Answers with whichever identity the boundary under test admitted.
async fn who(
    session: Option<Extension<SessionData>>,
    claims: Option<Extension<AuthClaims>>,
) -> String {
    match (session, claims) {
        (Some(session), _) => format!("session:{}", session.sub),
        (None, Some(claims)) => format!("claims:{}", claims.sub),
        (None, None) => "nobody".to_owned(),
    }
}

fn session_boundary(auth: AuthConfig) -> Router {
    Router::new()
        .fallback(who)
        .layer(from_fn_with_state((sessions(), auth), require_session))
        .layer(tower_cookies::CookieManagerLayer::new())
}

fn open() -> AuthConfig {
    AuthConfig::new(false, None)
}

fn bearer(sub: &str, secret: &str) -> String {
    let claims = AuthClaims {
        sub: sub.into(),
        exp: i64::try_from(jsonwebtoken::get_current_timestamp() + 3600).unwrap(),
        role: Role::Lawyer,
    };
    let key = EncodingKey::from_secret(secret.as_bytes()).unwrap();
    format!(
        "Bearer {}",
        encode(&Header::default(), &claims, &key).unwrap()
    )
}

#[test]
fn signed_bearer_requires_the_configured_issuer_and_audience() {
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
    super::bind_issuer_and_audience(
        &mut validation,
        Some("https://id.example"),
        Some("navigator"),
    )
    .unwrap();
    let verifier = AuthConfig::with_hs256_validation(false, Some(SECRET), validation);
    let key = EncodingKey::from_secret(SECRET.as_bytes()).unwrap();
    let claims = serde_json::json!({
        "sub": "synthetic", "iss": "https://id.example", "aud": "navigator",
        "exp": jsonwebtoken::get_current_timestamp() + 300, "role": "owner"
    });
    let sign = |claims: &serde_json::Value| encode(&Header::default(), claims, &key).unwrap();
    assert_eq!(
        verifier.verify(&sign(&claims)).unwrap().claims.role,
        Role::Client
    );
    for restricted in [
        serde_json::json!({"scope": "openid navigator:lawyer"}),
        serde_json::json!({"scope": "navigator:admin"}),
        serde_json::json!({"iat": jsonwebtoken::get_current_timestamp() + 3600}),
    ] {
        let mut changed = claims.clone();
        changed
            .as_object_mut()
            .unwrap()
            .extend(restricted.as_object().unwrap().clone());
        assert!(verifier.verify(&sign(&changed)).is_none());
    }
    for (field, other) in [("iss", "https://other.example"), ("aud", "other")] {
        let mut changed = claims.clone();
        changed[field] = other.into();
        assert!(verifier.verify(&sign(&changed)).is_none());
        changed.as_object_mut().unwrap().remove(field);
        assert!(verifier.verify(&sign(&changed)).is_none());
    }
}

fn cookie(session: &SessionData) -> String {
    format!("{SESSION_COOKIE_NAME}={}", sessions().encode(session))
}

fn expired() -> SessionData {
    SessionData {
        exp: 1,
        ..SessionData::fresh("expired-sub", Role::Lawyer)
    }
}

fn legacy_ci() -> SessionData {
    SessionData {
        source: SessionSource::Ci,
        ..SessionData::fresh("ci-sub", Role::Lawyer)
    }
}

/// A CI session minted for one Project's gate reads.
fn gate(project_id: Uuid) -> SessionData {
    SessionData {
        scope: Some(SessionScope::Document(DocumentScope {
            project_id,
            project_code: "acme".into(),
        })),
        ..legacy_ci()
    }
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = app.oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

async fn get(
    app: Router,
    path: &str,
    headers: &[(header::HeaderName, &str)],
) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::get(path);
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    send(app, request.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn an_anonymous_caller_is_refused_in_the_shape_its_client_can_use() {
    // A browser page: sign in, then come back to the same address.
    let (status, headers, _) = get(session_boundary(open()), "/app/projects?tab=open", &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers[header::LOCATION],
        "/auth/login?return_to=/app/projects%3Ftab=open"
    );

    // A JSON route, or any caller that sent a bearer: a parseable 401.
    for (path, extra) in [
        ("/app/api/projects", None),
        (
            "/app/projects",
            Some((header::AUTHORIZATION, "Bearer stale")),
        ),
    ] {
        let extra: Vec<_> = extra.into_iter().collect();
        let (status, headers, body) = get(session_boundary(open()), path, &extra).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(headers.contains_key(header::WWW_AUTHENTICATE));
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"], "unauthenticated");
        assert_eq!(body["login"], format!("/auth/login?return_to={path}"));
    }

    let swagger = header::HeaderName::from_static("x-navigator-swagger-ui");
    let (status, _, body) = get(
        session_boundary(open()),
        "/app/api/projects",
        &[(swagger, "1")],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Try it out"), "{body}");

    // An expired or forged session is no session, however it arrives.
    for stale in [cookie(&expired()), format!("{SESSION_COOKIE_NAME}=forged")] {
        let (status, _, _) = get(
            session_boundary(open()),
            "/app/projects",
            &[(header::COOKIE, &stale)],
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{stale}");
    }
    let (status, _, _) = send(
        session_boundary(open()),
        Request::get("/app/projects")
            .extension(expired())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn signed_sessions_are_admitted_and_a_raw_bearer_requires_identity_storage() {
    let lawyer = SessionData::fresh("lawyer-sub", Role::Lawyer);
    let (status, _, body) = get(
        session_boundary(open()),
        "/app/projects",
        &[(header::COOKIE, &cookie(&lawyer))],
    )
    .await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "session:lawyer-sub")
    );

    let enforced = || session_boundary(AuthConfig::new(false, Some(SECRET)));
    let (status, _, _) = get(
        enforced(),
        "/app/api/projects",
        &[(header::AUTHORIZATION, &bearer("agent", SECRET))],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = get(
        enforced(),
        "/app/api/projects",
        &[(header::AUTHORIZATION, &bearer("agent", "another-secret"))],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Without a configured verifier a well-formed bearer proves nothing.
    let (status, _, _) = get(
        session_boundary(open()),
        "/app/api/projects",
        &[(header::AUTHORIZATION, &bearer("agent", SECRET))],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bearer_identity_requires_an_admitted_person_and_uses_the_stored_role() {
    store::test_support::with_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let person = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Client",
                "synthetic-client@example.test",
                Role::Client,
            ),
        )
        .await
        .unwrap();
        store::persons::link_oidc_subject(&db, person.id, "synthetic-subject")
            .await
            .unwrap();
        let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
        super::bind_issuer_and_audience(
            &mut validation,
            Some("https://id.example"),
            Some("navigator"),
        )
        .unwrap();
        let verifier = AuthConfig::with_hs256_validation(false, Some(SECRET), validation);
        let signed = |subject: &str| {
            let claims = serde_json::json!({
                "sub": subject, "iss": "https://id.example", "aud": "navigator",
                "iat": jsonwebtoken::get_current_timestamp(),
                "exp": jsonwebtoken::get_current_timestamp() + 300, "role": "owner"
            });
            let key = EncodingKey::from_secret(SECRET.as_bytes()).unwrap();
            format!(
                "Bearer {}",
                encode(&Header::default(), &claims, &key).unwrap()
            )
        };
        let gate = || {
            Router::new()
                .fallback(|Extension(s): Extension<SessionData>| async move {
                    format!("{}:{}", s.person_id.unwrap(), s.role.as_str())
                })
                .layer(from_fn_with_state(
                    (sessions(), verifier.clone()),
                    require_session,
                ))
                .layer(Extension(db.clone()))
                .layer(tower_cookies::CookieManagerLayer::new())
        };
        let token = signed("synthetic-subject");
        let (status, _, body) = get(
            gate(),
            "/app/api/projects",
            &[(header::AUTHORIZATION, &token)],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, format!("{}:client", person.id));
        store::persons::set_admitted(&db, person.id, false)
            .await
            .unwrap();
        for refused in [token.clone(), signed("unlinked")] {
            assert_eq!(
                get(
                    gate(),
                    "/app/api/projects",
                    &[(header::AUTHORIZATION, &refused)]
                )
                .await
                .0,
                StatusCode::UNAUTHORIZED
            );
        }
        store::persons::set_admitted(&db, person.id, true)
            .await
            .unwrap();
        assert_eq!(
            get(
                gate(),
                "/app/api/projects",
                &[(header::AUTHORIZATION, &token)]
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
    })
    .await;
}

#[tokio::test]
async fn a_ci_session_is_held_to_the_routes_it_was_minted_for() {
    let project = Uuid::new_v4();
    let integrity = format!("/app/api/projects/{project}/documents/integrity");
    let another = format!("/app/api/projects/{}/documents/integrity", Uuid::new_v4());
    let scoped = cookie(&gate(project));
    let refused = |body: &str| {
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["error"], "scope_violation");
    };

    let (status, _, body) = get(
        session_boundary(open()),
        &integrity,
        &[(header::COOKIE, &scoped)],
    )
    .await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "session:ci-sub"));
    for path in [another.as_str(), "/app/api/people"] {
        let (status, _, body) =
            get(session_boundary(open()), path, &[(header::COOKIE, &scoped)]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        refused(&body);
    }
    // A read route is not a write route.
    let (status, _, body) = send(
        session_boundary(open()),
        Request::post(&integrity)
            .header(header::COOKIE, &scoped)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    refused(&body);
    // A CI session with no scope at all is admitted nowhere.
    let (status, _, body) = get(
        session_boundary(open()),
        &integrity,
        &[(header::COOKIE, &cookie(&legacy_ci()))],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    refused(&body);

    // The same sessions presented as a bearer blob.
    let bearer_boundary = || {
        Router::new()
            .fallback(who)
            .layer(from_fn_with_state(sessions(), inject_bearer_session))
    };
    let blob = |session: &SessionData| format!("Bearer {}", sessions().encode(session));
    let (status, _, body) = get(
        bearer_boundary(),
        &integrity,
        &[(header::AUTHORIZATION, &blob(&gate(project)))],
    )
    .await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "session:ci-sub"));
    let (status, _, body) = get(
        bearer_boundary(),
        &another,
        &[(header::AUTHORIZATION, &blob(&gate(project)))],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    refused(&body);
    let (status, _, body) = get(
        bearer_boundary(),
        &integrity,
        &[(header::AUTHORIZATION, &blob(&legacy_ci()))],
    )
    .await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "nobody"));
}

#[tokio::test]
async fn a_public_page_sees_a_session_only_when_it_is_valid_for_that_route() {
    let project = Uuid::new_v4();
    let surface = format!("/app/api/project-surfaces/{project}");
    let optional = || {
        Router::new()
            .fallback(who)
            .layer(from_fn_with_state(sessions(), inject_optional_session))
            .layer(tower_cookies::CookieManagerLayer::new())
    };
    let lawyer = SessionData::fresh("lawyer-sub", Role::Lawyer);
    for (path, cookies, expected) in [
        ("/", Some(cookie(&lawyer)), "session:lawyer-sub"),
        ("/", None, "nobody"),
        ("/", Some(cookie(&expired())), "nobody"),
        ("/", Some(cookie(&legacy_ci())), "nobody"),
        ("/", Some(cookie(&gate(project))), "nobody"),
        (
            surface.as_str(),
            Some(cookie(&gate(project))),
            "session:ci-sub",
        ),
    ] {
        let headers: Vec<_> = cookies
            .as_deref()
            .map(|value| (header::COOKIE, value))
            .into_iter()
            .collect();
        let (status, _, body) = get(optional(), path, &headers).await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, expected),
            "{path}"
        );
    }
    // A session an earlier layer decoded is kept as it is.
    let (_, _, body) = send(
        optional(),
        Request::get("/")
            .extension(SessionData::fresh("upstream-sub", Role::Client))
            .header(header::COOKIE, cookie(&lawyer))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(body, "session:upstream-sub");
}

#[tokio::test]
async fn the_bearer_gate_admits_only_a_token_its_verifier_signed() {
    let gate = |auth: AuthConfig| {
        Router::new()
            .fallback(who)
            .layer(from_fn_with_state(auth, require_auth))
    };
    let enforced = || gate(AuthConfig::new(false, Some(SECRET)));

    let (status, _, _) = get(
        enforced(),
        "/x",
        &[(header::AUTHORIZATION, &bearer("agent", SECRET))],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    for refused in [
        None,
        Some("Basic dXNlcjpwYXNz".to_owned()),
        Some("Bearer not-a-token".to_owned()),
        Some(bearer("agent", "another-secret")),
    ] {
        let headers: Vec<_> = refused
            .as_deref()
            .map(|value| (header::AUTHORIZATION, value))
            .into_iter()
            .collect();
        let (status, _, _) = get(enforced(), "/x", &headers).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused:?}");
    }

    // Claims an earlier layer verified are not verified twice.
    let (status, _, body) = send(
        enforced(),
        Request::get("/x")
            .extension(AuthClaims {
                sub: "upstream".into(),
                exp: 0,
                role: Role::Client,
            })
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "claims:upstream"));

    // A deployment with verification switched off, or never configured, passes through.
    for auth in [AuthConfig::new(true, Some(SECRET)), open()] {
        let (status, _, body) = get(gate(auth), "/x", &[]).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "nobody"));
    }
}

/// The bare portal address names no matter, so it opens the client's list. A
/// preview address signs in on the firm's host, and any other query is no page.
#[tokio::test]
async fn the_bare_portal_address_opens_the_matter_list() {
    let door = || session_boundary(open());
    let (status, headers, _) = get(door(), "/portal", &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers[header::LOCATION],
        crate::dioxus_app::CLIENT_PROJECTS_PATH
    );
    let (status, _, _) = get(door(), "/portal?of=acme&as=stranger", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, headers, _) = get(door(), "/portal?of=acme&as=client", &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let login = headers[header::LOCATION].to_str().unwrap();
    assert!(
        login.starts_with(crate::host_handoff::PORTAL_SESSION_PATH),
        "{login}"
    );
    // A request that names no path at all still gets a well-formed sign-in address.
    let (status, headers, _) = get(door(), "www.example.test:443", &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/auth/login?return_to=");
}

/// The bearer boundary admits a linked, admitted Person under the stored role,
/// and asks for a retry whenever the record cannot be read.
#[tokio::test]
async fn a_bearer_boundary_admits_a_linked_person_or_reports_the_store() {
    store::test_support::with_native_application_fixture(|db, pg| async move {
        let person = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Lawyer",
                "synthetic-bearer@example.test",
                Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::persons::link_oidc_subject(&db, person.id, "synthetic-subject")
            .await
            .unwrap();
        let claims = serde_json::json!({
            "sub": "synthetic-subject", "role": "owner",
            "iat": jsonwebtoken::get_current_timestamp(),
            "exp": jsonwebtoken::get_current_timestamp() + 300,
        });
        let key = EncodingKey::from_secret(SECRET.as_bytes()).unwrap();
        let token = format!(
            "Bearer {}",
            encode(&Header::default(), &claims, &key).unwrap()
        );
        let door = |db: store::application_store::ApplicationStore| {
            Router::new()
                .fallback(|Extension(s): Extension<SessionData>| async move {
                    format!("{}:{}", s.person_id.unwrap(), s.role.as_str())
                })
                .layer(from_fn_with_state(
                    AuthConfig::new(false, Some(SECRET)),
                    require_auth,
                ))
                .layer(Extension(db))
        };
        let (status, _, body) = get(door(db), "/mcp", &[(header::AUTHORIZATION, &token)]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, format!("{}:lawyer", person.id));
        let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
            let request = Request::get("/mcp")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .unwrap();
            let answer = send(door(db), request);
            Box::pin(async move { answer.await.0 == StatusCode::SERVICE_UNAVAILABLE })
        })
        .await;
        assert_eq!(unreported, [""; 0]);
    })
    .await;
}
