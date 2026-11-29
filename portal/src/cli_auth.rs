//! Loopback-OAuth endpoints for the `navigator` CLI.
//!
//! These two routes let the CLI obtain a bounded bearer credential
//! the same way `gcloud` / `restate` do — open a browser, authenticate
//! against the existing OIDC session, and land a token on a loopback
//! listener — without building a second auth system. The token the CLI
//! receives is the **same** HMAC-signed [`SessionData`] blob the browser
//! holds in its cookie; it is presented as `Authorization: Bearer` and
//! resolved back into a session by [`crate::auth::inject_bearer_session`].
//!
//! Routes (mounted at the router root, under the authentication-exempt
//! `/auth/*` prefix):
//!
//! - `GET /auth/cli/start?redirect=<loopback>&state=<nonce>` — requires
//!   an authenticated browser session (the cookie). Mints an eight-hour
//!   `SessionData` by default; a staging Owner with simulated matters gets a
//!   30-day token, then it 302s to the loopback `redirect`
//!   with `?token=…&state=…`. An anonymous caller is bounced through the
//!   normal `/auth/login` flow first and returns here with a cookie. The
//!   `redirect` MUST be a `127.0.0.1`/`localhost` loopback URL — anything
//!   else is refused (open-redirect / token-exfiltration guard).
//! - `GET /auth/cli/whoami` — bearer-gated. Returns
//!   `{ "email", "role", "exp" }` so the CLI can verify a freshly minted
//!   token and record the identity + expiry in its credential file.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use tower_cookies::Cookies;

use store::config::{sample_matters_from, staging_from, DeploymentEnvironment};

use crate::session::{
    now_unix_secs, random_token_32, SessionData, SessionSource, SessionStore, CLI_SESSION_TTL_SECS,
    SESSION_COOKIE_NAME,
};

/// A staging Owner's stored CLI credential spans test campaigns, while all
/// other CLI sessions keep the ordinary interactive-login lifetime.
const STAGING_CLI_SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Query parameters for `GET /auth/cli/start`.
#[derive(Debug, Deserialize)]
pub struct StartQuery {
    /// The CLI's loopback callback, e.g. `http://127.0.0.1:54321/cb`.
    pub redirect: String,
    /// Opaque nonce the CLI generated and will verify on the callback.
    pub state: String,
}

/// Build the `/auth/cli/*` sub-router. The `whoami` route carries the
/// bearer-session layer so it can read the caller's `SessionData`;
/// `start` reads the browser cookie and is unaffected by it.
pub fn routes(sessions: SessionStore) -> Router {
    Router::new()
        .route("/auth/cli/start", get(start_get))
        .route("/auth/cli/whoami", get(whoami_get))
        .route_layer(axum::middleware::from_fn_with_state(
            sessions.clone(),
            crate::auth::inject_bearer_session,
        ))
        .with_state(sessions)
}

/// `GET /auth/cli/start` — mint a CLI bearer token for the
/// already-authenticated browser session and hand it to the loopback.
async fn start_get(
    State(sessions): State<SessionStore>,
    cookies: Cookies,
    Query(q): Query<StartQuery>,
) -> Response {
    // Guard the redirect target first: a non-loopback redirect would
    // exfiltrate the token to an arbitrary origin, so refuse it before
    // we even look at the session.
    if !is_loopback_redirect(&q.redirect) {
        return (
            StatusCode::BAD_REQUEST,
            "redirect must be a loopback (127.0.0.1 / localhost) http URL",
        )
            .into_response();
    }

    // Require an authenticated browser session. When absent, send the
    // human through the normal OIDC login and return them right back
    // here (cookie in hand) to finish minting.
    let Some(session) = cookies
        .get(SESSION_COOKIE_NAME)
        .and_then(|c| sessions.decode(c.value()))
    else {
        let return_to = format!(
            "/auth/cli/start?redirect={}&state={}",
            urlencode(&q.redirect),
            urlencode(&q.state),
        );
        return Redirect::to(&format!("/auth/login?return_to={}", urlencode(&return_to)))
            .into_response();
    };

    // Mint a fresh token for the SAME person: same
    // subject, email, person_id and role, but a new expiry, CSRF token,
    // and a `Cli` source marker. Carrying `person_id` is what makes a CLI
    // `approve-send` record the same `authored_by` provenance as the UI —
    // the binding act stays attributable to the lawyer. The source tag
    // labels this portable file credential.
    let ttl_secs = cli_session_ttl_secs(session.role.as_str() == "owner");
    let token = sessions.encode(&SessionData {
        exp: now_unix_secs() + ttl_secs,
        csrf_token: random_token_32(),
        source: SessionSource::Cli,
        ..session.clone()
    });
    tracing::info!(
        target: "audit",
        event = "cli.token.minted",
        subject = %session.sub,
        person_id = ?session.person_id,
        ttl_secs,
        "cli: minted a CLI bearer token",
    );

    let sep = if q.redirect.contains('?') { '&' } else { '?' };
    let location = format!(
        "{}{sep}token={}&state={}",
        q.redirect,
        urlencode(&token),
        urlencode(&q.state),
    );
    Redirect::to(&location).into_response()
}

/// Extend CLI credentials only for staging deployments that disclose that
/// their matters are simulated. Local development and production retain the
/// normal interactive-login lifetime.
fn cli_session_ttl_secs(is_owner: bool) -> i64 {
    cli_session_ttl_secs_from(is_owner, |key| std::env::var(key).ok())
}

fn cli_session_ttl_secs_from<F: Fn(&str) -> Option<String>>(is_owner: bool, get: F) -> i64 {
    let staging = staging_from(&get).unwrap_or(false);
    let production = DeploymentEnvironment::from_lookup(&get)
        .is_ok_and(|environment| environment == DeploymentEnvironment::Production);
    let simulated = sample_matters_from(DeploymentEnvironment::Production, &get).unwrap_or(false);
    if is_owner && staging && production && simulated {
        STAGING_CLI_SESSION_TTL_SECS
    } else {
        CLI_SESSION_TTL_SECS
    }
}

/// `GET /auth/cli/whoami` — echo the bearer caller's identity so the CLI
/// can confirm the token works and persist `{email, role, exp}`.
async fn whoami_get(session: Option<Extension<SessionData>>) -> Response {
    let Some(Extension(session)) = session else {
        return (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
    };
    Json(serde_json::json!({
        "email": session.email,
        "role": session.role.as_str(),
        "exp": session.exp,
    }))
    .into_response()
}

/// True when `redirect` is an `http://` URL whose host is a loopback
/// address (`127.0.0.1`, `localhost`, or `::1`). Hand-rolled rather than
/// pulling the `url` crate into `web`'s runtime deps: the check is small
/// and the failure mode (refuse a legitimate loopback) is safe.
#[must_use]
pub fn is_loopback_redirect(redirect: &str) -> bool {
    // Loopback is plain http by definition; https to a loopback makes no
    // sense and we don't want to accept `https://127.0.0.1.evil.com`.
    let Some(rest) = redirect.strip_prefix("http://") else {
        return false;
    };
    // Authority is everything up to the first `/`, `?`, or `#`.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Strip credentials if present (`user:pass@host`) — never expected
    // here, and their presence is reason enough to refuse.
    if authority.contains('@') {
        return false;
    }
    // Split host[:port]. IPv6 literals are bracketed (`[::1]:port`).
    let host = if let Some(after) = authority.strip_prefix('[') {
        // `[::1]:port` → take up to the closing bracket.
        match after.split_once(']') {
            Some((h, _)) => h,
            None => return false,
        }
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Minimal percent-encoder for the query values we build (the token and
/// the loopback URL). Mirrors the OAuth module's encoder — RFC 3986
/// unreserved characters pass through, everything else is `%XX`.
fn urlencode(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        cli_session_ttl_secs_from, is_loopback_redirect, routes, start_get, urlencode, whoami_get,
        STAGING_CLI_SESSION_TTL_SECS,
    };
    use crate::session::{
        SessionData, SessionSource, SessionStore, CLI_SESSION_TTL_SECS, SESSION_COOKIE_NAME,
    };
    use axum::http::StatusCode;
    use axum::Extension;
    use store::config::{NAVIGATOR_ENVIRONMENT, NAVIGATOR_SIMULATED_MATTERS, NAVIGATOR_STAGING};

    #[test]
    fn accepts_loopback_hosts() {
        assert!(is_loopback_redirect("http://127.0.0.1:54321/cb"));
        assert!(is_loopback_redirect("http://127.0.0.1/cb"));
        assert!(is_loopback_redirect("http://localhost:8888/"));
        assert!(is_loopback_redirect("http://localhost"));
        assert!(is_loopback_redirect("http://[::1]:9000/cb"));
    }

    #[test]
    fn rejects_non_loopback_and_non_http() {
        // Public hosts.
        assert!(!is_loopback_redirect("http://evil.example/cb"));
        assert!(!is_loopback_redirect("http://10.0.0.5/cb"));
        // The classic "subdomain that starts with the loopback string".
        assert!(!is_loopback_redirect("http://127.0.0.1.evil.example/cb"));
        assert!(!is_loopback_redirect("http://localhost.evil.example/cb"));
        // https / other schemes.
        assert!(!is_loopback_redirect("https://127.0.0.1/cb"));
        assert!(!is_loopback_redirect("ftp://localhost/cb"));
        // Embedded credentials.
        assert!(!is_loopback_redirect("http://user@127.0.0.1/cb"));
        // Not a URL at all.
        assert!(!is_loopback_redirect("127.0.0.1:54321"));
        assert!(!is_loopback_redirect(""));
    }

    #[test]
    fn only_staging_owner_with_simulated_matters_gets_a_long_lived_cli_token() {
        let cases = [
            (
                true,
                Some("production"),
                Some("true"),
                Some("true"),
                STAGING_CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                Some("production"),
                Some("true"),
                Some("false"),
                CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                Some("production"),
                Some("false"),
                Some("true"),
                CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                Some("dev"),
                Some("true"),
                Some("true"),
                CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                None,
                Some("true"),
                Some("true"),
                STAGING_CLI_SESSION_TTL_SECS,
            ),
            (
                false,
                Some("production"),
                Some("true"),
                Some("true"),
                CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                Some("production"),
                Some("TRUE"),
                Some("true"),
                CLI_SESSION_TTL_SECS,
            ),
            (
                true,
                Some("production"),
                Some("true"),
                Some("TRUE"),
                CLI_SESSION_TTL_SECS,
            ),
        ];

        for (is_owner, environment, staging, simulated, expected) in cases {
            assert_eq!(
                cli_session_ttl_secs_from(is_owner, |key| match key {
                    NAVIGATOR_ENVIRONMENT => environment.map(str::to_owned),
                    NAVIGATOR_STAGING => staging.map(str::to_owned),
                    NAVIGATOR_SIMULATED_MATTERS => simulated.map(str::to_owned),
                    _ => None,
                }),
                expected,
                "owner={is_owner}, environment={environment:?}, staging={staging:?}, simulated={simulated:?}"
            );
        }
    }

    #[test]
    fn rejects_a_broken_ipv6_literal_and_encodes_callback_values() {
        assert!(is_loopback_redirect("http://[::1]/cb"));
        assert!(is_loopback_redirect("http://127.0.0.1?ready=1"));
        assert!(is_loopback_redirect("http://localhost#done"));
        assert!(!is_loopback_redirect("http://[::1"));
        assert!(!is_loopback_redirect("http://[::1/cb"));
        assert_eq!(urlencode("a b/c?"), "a%20b%2Fc%3F");
        assert_eq!(
            super::cli_session_ttl_secs(false),
            cli_session_ttl_secs_from(false, |key| std::env::var(key).ok())
        );
        assert_eq!(
            super::cli_session_ttl_secs(true),
            cli_session_ttl_secs_from(true, |key| std::env::var(key).ok())
        );
    }

    fn cookie_jar(value: Option<String>) -> tower_cookies::Cookies {
        let cookies = tower_cookies::Cookies::default();
        if let Some(value) = value {
            cookies.add(tower_cookies::Cookie::new(SESSION_COOKIE_NAME, value));
        }
        cookies
    }

    #[tokio::test]
    #[allow(clippy::items_after_statements)]
    async fn start_refuses_a_public_redirect_and_returns_a_loopback_token() {
        use axum::extract::{Query, State};
        use axum::http::header::LOCATION;
        let sessions = SessionStore::new("cli-test-key");
        let refused = start_get(
            State(sessions.clone()),
            cookie_jar(None),
            Query(super::StartQuery {
                redirect: "http://evil.example/cb".into(),
                state: "n".into(),
            }),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

        let anonymous = start_get(
            State(sessions.clone()),
            cookie_jar(None),
            Query(super::StartQuery {
                redirect: "http://127.0.0.1:9/cb".into(),
                state: "a b".into(),
            }),
        )
        .await;
        assert!(anonymous.status().is_redirection());
        let login = anonymous
            .headers()
            .get(LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(login.starts_with("/auth/login?return_to="));
        assert!(login.contains("a%2520b"), "{login}");

        let mut session = SessionData::fresh("lawyer-sub", store::persons::Role::Lawyer);
        session.email = Some("lawyer@example.com".into());
        session.person_id = Some(uuid::Uuid::now_v7());
        let token = sessions.encode(&session);
        let minted = start_get(
            State(sessions.clone()),
            cookie_jar(Some(token)),
            Query(super::StartQuery {
                redirect: "http://127.0.0.1:9/cb?x=1".into(),
                state: "a b".into(),
            }),
        )
        .await;
        assert!(minted.status().is_redirection());
        let location = minted
            .headers()
            .get(LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(location.starts_with("http://127.0.0.1:9/cb?x=1&token="));
        assert!(location.contains("state=a%20b"));
        let issued = location
            .split("token=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let issued = urlencoding_decode(issued);
        let decoded = sessions.decode(&issued).expect("minted token");
        assert_eq!(decoded.source, SessionSource::Cli);
        assert_eq!(decoded.person_id, session.person_id);
        assert_eq!(decoded.role, session.role);
        assert!(decoded.exp > super::now_unix_secs());

        use tower::ServiceExt;
        let router = routes(sessions.clone());
        let missing = ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri("/auth/cli/whoami")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        let bearer = sessions.encode(&session);
        let identified = ServiceExt::oneshot(
            routes(sessions),
            axum::http::Request::builder()
                .uri("/auth/cli/whoami")
                .header("authorization", format!("Bearer {bearer}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(identified.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(identified.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["email"], "lawyer@example.com");
        assert_eq!(body["role"], "lawyer");
        assert_eq!(body["exp"], session.exp);
    }

    fn urlencoding_decode(value: &str) -> String {
        let mut out = Vec::new();
        let bytes = value.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                index += 3;
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[tokio::test]
    async fn whoami_without_a_session_is_unauthorized() {
        let response = whoami_get(None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let present = SessionData::fresh("sub", store::persons::Role::Owner);
        let response = whoami_get(Some(Extension(present.clone()))).await;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["email"].is_null());
        assert_eq!(body["role"], "owner");
        assert_eq!(body["exp"], present.exp);
    }
}
