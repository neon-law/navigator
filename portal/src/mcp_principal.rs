//! Bridge from `web`'s auth layer to `mcp`'s [`mcp::Principal`].
//!
//! Both `require_google_oauth` (production) and `require_auth`
//! (KIND HS256/JWKS) leave a verified [`crate::auth::AuthClaims`]
//! in request extensions. The MCP dispatcher reads
//! `Option<Extension<mcp::Principal>>` — this middleware translates
//! one into the other so the tools see a typed, trusted email
//! without knowing about JWT internals.
//!
//! The translation stays conservative about what counts as a trusted
//! email, and there are exactly two sources of one.
//!
//! A **first-party session** — the bearer `navigator site login` stores,
//! resolved by [`crate::auth::inject_bearer_session`] — carries a typed
//! `email` field set by the OIDC login that minted it. That is read
//! directly, because the field says what it is.
//!
//! Otherwise, when `require_google_oauth` is enforced, the claims' `sub`
//! holds the OAuth-verified email (`google_oauth.rs` does the
//! assignment). In the bare HS256/JWKS path the `sub` is whatever the IdP
//! put there — often a user id, not an email — so we still don't pretend
//! it's trusted email, and no `Principal` is inserted.

use axum::extract::{OriginalUri, Request};
use axum::middleware::Next;
use axum::response::Response;

use crate::auth::AuthClaims;
use crate::google_oauth::GoogleOauthConfig;

/// Axum middleware. Run on the `/mcp` route AFTER
/// `require_google_oauth` + `require_auth` so any `AuthClaims`
/// have already been populated.
pub async fn inject_principal(
    axum::extract::State(google_oauth): axum::extract::State<GoogleOauthConfig>,
    mut req: Request,
    next: Next,
) -> Response {
    // A first-party session carries a typed `email` field, so when one is
    // present it is the better source — no guessing what an IdP put in
    // `sub`. `inject_bearer_session` inserts a `SessionData` only for a
    // blob whose HMAC this deployment signed, and the email on it is the
    // one the OIDC login resolved, so it is trusted on the same footing
    // as a tokeninfo-verified address.
    //
    // Checked before the enforcement branch deliberately: the `navigator`
    // CLI's credential is not a Google token, so on a deployment where
    // Google OAuth is enforced the branch below would find claims whose
    // `sub` came from the session rather than from tokeninfo. Reading the
    // explicit `email` instead makes the source of the identity plain
    // rather than incidental.
    if req.extensions().get::<mcp::Principal>().is_some() {
        return next.run(req).await;
    }
    if let Some(session) = req.extensions().get::<crate::session::SessionData>() {
        if let Some(email) = session.email.clone() {
            let principal = mcp::Principal {
                email,
                person_id: session.person_id,
                formation_project: None,
                chatgpt_connection: None,
                firm_id: None,
                assistant_chat: None,
            };
            req.extensions_mut().insert(principal);
        }
        return next.run(req).await;
    }
    if google_oauth.is_enforced() {
        if let Some(claims) = req.extensions().get::<AuthClaims>().cloned() {
            req.extensions_mut().insert(mcp::Principal::new(claims.sub));
        }
    }
    next.run(req).await
}

/// Recheck admission per request so withdrawal takes effect on an existing connection.
pub async fn require_admitted_person(
    axum::extract::State(db): axum::extract::State<store::application_store::ApplicationStore>,
    mut req: Request,
    next: Next,
) -> Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let Some(principal) = req.extensions().get::<mcp::Principal>() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let person = match store::persons::find_by_email_ci(&db, &principal.email).await {
        Ok(Some(person)) => person,
        Ok(None) => return (StatusCode::FORBIDDEN, "Contact Neon Law for access.").into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if req
        .extensions()
        .get::<crate::SessionData>()
        .and_then(|s| s.person_id)
        .is_some_and(|id| id != person.id)
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| req.uri().path(), |uri| uri.0.path());
    let client = person.role == store::persons::Role::Client;
    match path {
        crate::mcp_oauth::CLIENT_PATH if !client => return StatusCode::FORBIDDEN.into_response(),
        crate::mcp_oauth::FIRM_PATH | crate::mcp_oauth::LEGACY_PATH if client => {
            return StatusCode::FORBIDDEN.into_response();
        }
        _ => {}
    }
    match store::mcp_authorization_codes::allowed(person.id).await {
        Ok(true) => {}
        Ok(false) => {
            return (StatusCode::FORBIDDEN, "Contact Neon Law for access.").into_response()
        }
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    if !person.role.is_lawyer_tier() {
        req.extensions_mut().insert(mcp::server::PersonalCatalog);
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::inject_principal;
    use crate::auth::AuthClaims;
    use crate::google_oauth::GoogleOauthConfig;
    use crate::session::{SessionData, SessionSource};
    use axum::body::Body;
    use axum::extract::Extension;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use store::persons::Role;
    use tower::ServiceExt;

    const ALLOWED_CLIENT: &str = "123-abc.apps.googleusercontent.com";

    /// Reports the injected principal's email, or `none`.
    async fn echo(principal: Option<Extension<mcp::Principal>>) -> String {
        principal.map_or_else(|| "none".to_string(), |p| p.email.clone())
    }

    fn app(cfg: GoogleOauthConfig) -> Router {
        Router::new()
            .route("/probe", get(echo))
            .route_layer(axum::middleware::from_fn_with_state(cfg, inject_principal))
    }

    async fn probe(
        cfg: GoogleOauthConfig,
        session: Option<SessionData>,
        claims: Option<AuthClaims>,
    ) -> String {
        let mut req = Request::builder()
            .uri("/probe")
            .body(Body::empty())
            .unwrap();
        if let Some(s) = session {
            req.extensions_mut().insert(s);
        }
        if let Some(c) = claims {
            req.extensions_mut().insert(c);
        }
        let resp = app(cfg).oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn cli_session(email: &str) -> SessionData {
        let mut s = SessionData::fresh(email, Role::Lawyer);
        s.email = Some(email.to_string());
        s.source = SessionSource::Cli;
        s
    }

    fn claims(sub: &str) -> AuthClaims {
        AuthClaims {
            sub: sub.to_string(),
            exp: i64::MAX,
            role: Role::Lawyer,
        }
    }

    #[tokio::test]
    async fn a_first_party_session_supplies_the_principal_from_its_email_field() {
        // The first-party bearer path. Without this the CLI reaches the
        // endpoint but every side-effecting tool refuses for want of a
        // principal.
        assert_eq!(
            probe(
                GoogleOauthConfig::passthrough(),
                Some(cli_session("lawyer@neonlaw.com")),
                None
            )
            .await,
            "lawyer@neonlaw.com"
        );
    }

    /// An outer layer's principal is final: a session behind it does not replace it.
    #[tokio::test]
    async fn an_already_resolved_principal_is_kept() {
        let mut request = Request::builder()
            .uri("/probe")
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(mcp::Principal::new("resolved@example.com"));
        request
            .extensions_mut()
            .insert(cli_session("later@example.com"));
        let answered = app(GoogleOauthConfig::passthrough())
            .oneshot(request)
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(answered.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&bytes[..], b"resolved@example.com");
    }

    #[tokio::test]
    async fn the_session_email_wins_over_jwt_claims() {
        // Both present: read the typed field, not whatever `sub` holds.
        // On an enforced deployment the CLI's own claims come from the
        // session, so preferring `email` keeps the identity's source
        // explicit rather than incidental.
        assert_eq!(
            probe(
                GoogleOauthConfig::for_test(
                    [ALLOWED_CLIENT],
                    Some("neonlaw.com"),
                    "http://127.0.0.1:1/tokeninfo".to_string()
                ),
                Some(cli_session("lawyer@neonlaw.com")),
                Some(claims("a-user-id-not-an-email"))
            )
            .await,
            "lawyer@neonlaw.com"
        );
    }

    #[tokio::test]
    async fn google_enforced_still_reads_the_verified_email_from_claims() {
        // The Google-OAuth agent path: no session,
        // enforcement on, `sub` is the tokeninfo-verified address.
        assert_eq!(
            probe(
                GoogleOauthConfig::for_test(
                    [ALLOWED_CLIENT],
                    Some("neonlaw.com"),
                    "http://127.0.0.1:1/tokeninfo".to_string()
                ),
                None,
                Some(claims("agent@neonlaw.com"))
            )
            .await,
            "agent@neonlaw.com"
        );
    }

    #[tokio::test]
    async fn a_bare_jwt_with_no_session_injects_nothing() {
        // KIND's HS256/JWKS path with enforcement off: `sub` may be an
        // IdP user id rather than an email, so it is not passed off as a
        // trusted address.
        assert_eq!(
            probe(
                GoogleOauthConfig::passthrough(),
                None,
                Some(claims("some-idp-user-id"))
            )
            .await,
            "none"
        );
    }

    #[tokio::test]
    async fn a_session_without_an_email_injects_nothing() {
        // `SessionData::email` is optional. An anonymous or email-less
        // session must not become a principal named by the empty string.
        let mut s = SessionData::fresh("sub-only", Role::Lawyer);
        s.email = None;
        s.source = SessionSource::Cli;
        assert_eq!(
            probe(GoogleOauthConfig::passthrough(), Some(s), None).await,
            "none"
        );
    }

    /// Admission is reread on every request, so an unknown Person, another
    /// Person's session, or an unreadable record never reaches a tool.
    #[tokio::test]
    async fn admission_is_rechecked_against_the_person_on_every_request() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Synthetic Lawyer",
                    "admitted@example.test",
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let app = Router::new().route("/probe", get(echo)).route_layer(
                axum::middleware::from_fn_with_state(db.clone(), super::require_admitted_person),
            );
            let send = async |email: Option<&str>, session_person: Option<uuid::Uuid>| {
                let mut request = Request::get("/probe").body(Body::empty()).unwrap();
                if let Some(email) = email {
                    request.extensions_mut().insert(mcp::Principal {
                        email: email.into(),
                        person_id: None,
                        formation_project: None,
                        chatgpt_connection: None,
                        firm_id: None,
                        assistant_chat: None,
                    });
                }
                if let Some(id) = session_person {
                    let mut session = cli_session("admitted@example.test");
                    session.person_id = Some(id);
                    request.extensions_mut().insert(session);
                }
                app.clone().oneshot(request).await.unwrap().status()
            };
            let known = Some("admitted@example.test");
            assert_eq!(send(None, None).await, StatusCode::UNAUTHORIZED);
            assert_eq!(
                send(Some("stranger@example.test"), None).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                send(known, Some(uuid::Uuid::now_v7())).await,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(send(known, Some(person.id)).await, StatusCode::OK);
            store::mcp_authorization_codes::set_access(person.id, false)
                .await
                .unwrap();
            assert_eq!(send(known, Some(person.id)).await, StatusCode::FORBIDDEN);
            store::test_support::hide_table(&pg, "person").await;
            let unread = send(known, Some(person.id)).await;
            store::test_support::restore_table(&pg, "person").await;
            assert_eq!(unread, StatusCode::SERVICE_UNAVAILABLE);
        })
        .await;
    }

    /// A client reads the personal catalog on the client connector only, a
    /// lawyer never reaches it there, and a failed read admits nobody.
    #[tokio::test]
    async fn each_connector_path_admits_only_its_own_people() {
        use crate::mcp_oauth::{CLIENT_PATH, FIRM_PATH, LEGACY_PATH};
        store::test_support::with_native_application_fixture(|db, pg| async move {
            for (email, role) in [
                ("client@example.test", Role::Client),
                ("lawyer@example.test", Role::Lawyer),
            ] {
                let person = store::persons::NewPerson::with_role("Synthetic", email, role);
                let person = store::persons::create(&db, &person).await.unwrap();
                store::mcp_authorization_codes::set_access(person.id, true)
                    .await
                    .unwrap();
            }
            // No router stands in front, so the door reads the request's own path.
            let send = |db: store::application_store::ApplicationStore, email: &str, path: &str| {
                let door: axum::routing::MethodRouter = get(
                    |catalog: Option<Extension<mcp::server::PersonalCatalog>>| async move {
                        if catalog.is_some() {
                            "personal"
                        } else {
                            "firm"
                        }
                    },
                )
                .layer(axum::middleware::from_fn_with_state(
                    db,
                    super::require_admitted_person,
                ));
                let mut request = Request::get(path).body(Body::empty()).unwrap();
                request
                    .extensions_mut()
                    .insert(mcp::Principal::new(email.to_owned()));
                async move {
                    let answer = door.oneshot(request).await.unwrap();
                    let status = answer.status();
                    let body = axum::body::to_bytes(answer.into_body(), 1024).await;
                    (status, String::from_utf8(body.unwrap().to_vec()).unwrap())
                }
            };
            for (email, path, expected) in [
                ("client@example.test", CLIENT_PATH, Ok("personal")),
                ("client@example.test", FIRM_PATH, Err(StatusCode::FORBIDDEN)),
                (
                    "client@example.test",
                    LEGACY_PATH,
                    Err(StatusCode::FORBIDDEN),
                ),
                ("lawyer@example.test", FIRM_PATH, Ok("firm")),
                (
                    "lawyer@example.test",
                    CLIENT_PATH,
                    Err(StatusCode::FORBIDDEN),
                ),
            ] {
                let (status, body) = send(db.clone(), email, path).await;
                match expected {
                    Ok(catalog) => {
                        assert_eq!((status, body.as_str()), (StatusCode::OK, catalog));
                    }
                    Err(refusal) => assert_eq!(status, refusal, "{email} {path}"),
                }
            }
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let answer = send(db, "client@example.test", CLIENT_PATH);
                Box::pin(async move { answer.await.0 == StatusCode::SERVICE_UNAVAILABLE })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }
}
