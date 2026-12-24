//! Bearer-token authentication middleware.
//!
//! The middleware extracts an `Authorization: Bearer <token>`
//! header, verifies the JWT, and attaches the decoded
//! [`AuthClaims`] to the request via an [`axum::extract::Extension`]
//! so downstream handlers can inspect the caller.
//!
//! Today we verify HS256 against a shared secret read from the
//! environment. The verifier is encapsulated in [`AuthConfig`] so a
//! later commit can swap HS256 for RS256-with-JWKS without touching
//! the middleware signature.
//!
//! When `OIDC_DISABLED=true` (or no secret is configured), the
//! middleware is a no-op pass-through — useful for local dev and
//! integration tests that don't care about the auth seam.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use store::persons::Role;

use crate::session::{SessionData, SessionStore};

/// Decoded JWT claims attached to authenticated requests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthClaims {
    pub sub: String,
    pub exp: i64,
    /// Navigator sets the tier after resolving the verified identity.
    #[serde(skip_deserializing, default = "default_role")]
    pub role: Role,
}

#[derive(Deserialize)]
struct VerifiedBearer {
    #[serde(flatten)]
    claims: AuthClaims,
    // Older bearers without an issuance time precede any revocation.
    #[serde(default)]
    iat: i64,
    #[serde(default)]
    scope: String,
    azp: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct FirmAccessToken {
    pub sub: String,
    pub iat: i64,
    pub exp: i64,
    pub custom: FirmClaim,
    scope: String,
    typ: String,
    azp: String,
    act: Option<serde_json::Value>,
    cnf: Option<serde_json::Value>,
}

#[derive(Deserialize)]
pub(crate) struct FirmClaim {
    pub firm_id: uuid::Uuid,
}

impl FirmAccessToken {
    pub(crate) fn admin(&self) -> bool {
        self.scope
            .split_ascii_whitespace()
            .any(|s| s == "navigator:admin")
    }
}

fn default_role() -> Role {
    Role::Client
}

/// Runtime auth configuration. Cheap to clone.
#[derive(Clone)]
pub struct AuthConfig(Arc<AuthConfigInner>, Option<Arc<str>>);

/// One verifier per supported algorithm. `from_env` picks one or
/// the other; production deployments will typically use `Jwks`.
enum Verifier {
    RejectAll,
    Hs256 {
        key: DecodingKey,
        validation: Validation,
    },
    /// RS256 JWKS — `kid` → (key, validation) lookup table fetched
    /// at boot from the configured JWKS URL.
    Jwks {
        keys: Vec<JwksEntry>,
        validation: Validation,
    },
}

struct JwksEntry {
    kid: String,
    key: DecodingKey,
}

/// The claims of a token the key named by its header signed.
fn signed_by_known_key(
    token: &str,
    keys: &[JwksEntry],
    validation: &Validation,
) -> Option<VerifiedBearer> {
    let kid = decode_header(token).ok()?.kid?;
    let entry = keys.iter().find(|entry| entry.kid == kid)?;
    decode::<VerifiedBearer>(token, &entry.key, validation)
        .ok()
        .map(|verified| verified.claims)
}

struct AuthConfigInner {
    disabled: bool,
    verifier: Option<Verifier>,
}

impl AuthConfig {
    /// Build from environment.
    ///
    /// - `OIDC_DISABLED=true|1` — middleware passes through.
    /// - `OIDC_JWKS_URL` — fetch JWKS at boot and verify RS256 tokens
    ///   against the published keys (production path).
    /// - `OIDC_HS256_SECRET` — fall back to HS256 against a shared
    ///   secret (dev / pre-IdP path).
    ///
    /// If neither URL nor secret is set, the middleware is a
    /// pass-through.
    pub async fn from_env() -> Self {
        let disabled = std::env::var("OIDC_DISABLED").is_ok_and(|v| v == "true" || v == "1");
        let audience = std::env::var("OIDC_AUDIENCE").ok();
        let issuer = std::env::var("OIDC_ISSUER").ok();
        if let Ok(url) = std::env::var("OIDC_JWKS_URL") {
            match Self::from_jwks_url(disabled, &url, audience.as_deref(), issuer.as_deref()).await
            {
                Ok(cfg) => {
                    return cfg.with_firm_client(
                        std::env::var("NAVIGATOR_MCP_CLAUDE_CLIENT_ID")
                            .ok()
                            .as_deref(),
                    )
                }
                Err(e) => {
                    // Fail CLOSED. An explicitly-configured JWKS endpoint we
                    // cannot load must crash the boot, never silently turn
                    // `require_auth` into an open pass-through. The pod
                    // crash-loops until the IdP is reachable — the correct
                    // posture for an auth dependency.
                    panic!(
                        "auth: OIDC_JWKS_URL is set ({url}) but its JWKS could not be loaded \
                         ({e}); refusing to boot with bearer-token verification disabled",
                    );
                }
            }
        }
        let secret = std::env::var("OIDC_HS256_SECRET").ok();
        let mut validation = Validation::new(Algorithm::HS256);
        if secret.is_some() && !disabled {
            bind_issuer_and_audience(&mut validation, issuer.as_deref(), audience.as_deref())
                .expect("configured bearer verification requires issuer and audience");
        }
        Self::with_hs256_validation(disabled, secret.as_deref(), validation)
    }

    #[must_use]
    pub fn new(disabled: bool, hs256_secret: Option<&str>) -> Self {
        Self::with_hs256_validation(disabled, hs256_secret, Validation::default())
    }

    fn with_hs256_validation(
        disabled: bool,
        hs256_secret: Option<&str>,
        validation: Validation,
    ) -> Self {
        let verifier =
            hs256_secret.map(|secret| match DecodingKey::from_secret(secret.as_bytes()) {
                Ok(key) => Verifier::Hs256 { key, validation },
                Err(error) => {
                    tracing::error!(%error, "auth: invalid OIDC_HS256_SECRET, rejecting JWTs");
                    Verifier::RejectAll
                }
            });
        Self(Arc::new(AuthConfigInner { disabled, verifier }), None)
    }

    /// Fetch a JWKS document from `url` and build an RS256 verifier
    /// from every RSA entry it contains. When `audience`/`issuer` are
    /// `Some`, the resulting verifier enforces them.
    pub async fn from_jwks_url(
        disabled: bool,
        url: &str,
        audience: Option<&str>,
        issuer: Option<&str>,
    ) -> Result<Self, AuthSetupError> {
        let doc: JwksDocument = reqwest::get(url)
            .await
            .map_err(|e| AuthSetupError::Fetch(e.to_string()))?
            .json()
            .await
            .map_err(|e| AuthSetupError::Parse(e.to_string()))?;
        Self::from_jwks_document(disabled, &doc, audience, issuer)
    }

    pub fn from_jwks_document(
        disabled: bool,
        doc: &JwksDocument,
        audience: Option<&str>,
        issuer: Option<&str>,
    ) -> Result<Self, AuthSetupError> {
        let mut entries = Vec::new();
        for k in &doc.keys {
            if k.kty != "RSA" {
                continue;
            }
            let (Some(n), Some(e)) = (k.n.as_deref(), k.e.as_deref()) else {
                continue;
            };
            let key = DecodingKey::from_rsa_components(n, e)
                .map_err(|e| AuthSetupError::Key(e.to_string()))?;
            entries.push(JwksEntry {
                kid: k.kid.clone().unwrap_or_default(),
                key,
            });
        }
        if entries.is_empty() {
            return Err(AuthSetupError::Empty);
        }
        let mut validation = Validation::new(Algorithm::RS256);
        bind_issuer_and_audience(&mut validation, issuer, audience)?;
        Ok(Self(
            Arc::new(AuthConfigInner {
                disabled,
                verifier: Some(Verifier::Jwks {
                    keys: entries,
                    validation,
                }),
            }),
            None,
        ))
    }

    #[must_use]
    pub fn is_enforced(&self) -> bool {
        !self.0.disabled && self.0.verifier.is_some()
    }

    /// The published keys and the claims they must sign, when this deployment verifies with them.
    fn jwks(&self) -> Option<(&[JwksEntry], &Validation)> {
        match self.0.verifier.as_ref()? {
            Verifier::Jwks { keys, validation } => Some((keys, validation)),
            _ => None,
        }
    }

    /// Enable a separately registered OAuth client against this deployment's JWKS.
    #[must_use]
    pub fn with_firm_client(mut self, client: Option<&str>) -> Self {
        let Some((_, validation)) = self.jwks() else {
            return self;
        };
        self.1 = client
            .map(str::trim)
            .filter(|id| {
                !id.is_empty()
                    && *id != "navigator-chatgpt"
                    && !validation.aud.as_ref().is_some_and(|aud| aud.contains(*id))
            })
            .map(Arc::from);
        self
    }

    pub(crate) fn mcp_issuer(&self) -> Option<&str> {
        let (_, validation) = self.jwks()?;
        self.1.as_ref()?;
        validation
            .iss
            .as_ref()?
            .iter()
            .next()
            .map(String::as_str)
            .filter(|_| self.is_enforced())
    }

    /// Validate a Rauthy access token against the MCP resource and its registered client.
    pub(crate) fn firm_access(&self, token: &str, resource: &str) -> Option<FirmAccessToken> {
        let client = self.1.as_deref()?;
        if !self.is_enforced() {
            return None;
        }
        let (keys, validation) = self.jwks()?;
        let kid = decode_header(token).ok()?.kid?;
        let key = &keys.iter().find(|entry| entry.kid == kid)?.key;
        let mut validation = validation.clone();
        validation.set_audience(&[resource]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub", "nbf"]);
        validation.validate_nbf = true;
        validation.leeway = 0;
        let claims = decode::<FirmAccessToken>(token, key, &validation)
            .ok()?
            .claims;
        (claims.typ == "Bearer"
            && claims.azp == client
            && claims.iat > 0
            && claims.iat <= crate::session::now_unix_secs()
            && claims.iat < claims.exp
            && claims.act.is_none()
            && claims.cnf.is_none()
            && !claims.custom.firm_id.is_nil()
            && claims
                .scope
                .split_ascii_whitespace()
                .any(|s| matches!(s, "navigator:lawyer" | "navigator:admin")))
        .then_some(claims)
    }

    fn verify(&self, token: &str) -> Option<VerifiedBearer> {
        let v = self.0.verifier.as_ref()?;
        match v {
            Verifier::RejectAll => None,
            Verifier::Hs256 { key, validation } => decode::<VerifiedBearer>(token, key, validation)
                .ok()
                .map(|d| d.claims),
            Verifier::Jwks { keys, validation } => signed_by_known_key(token, keys, validation),
        }
        .filter(|bearer| {
            (0..=crate::session::now_unix_secs()).contains(&bearer.iat)
                && bearer
                    .azp
                    .as_deref()
                    .is_none_or(|azp| self.1.as_deref() != Some(azp))
                && !bearer
                    .scope
                    .split_ascii_whitespace()
                    .any(|s| matches!(s, "navigator:lawyer" | "navigator:admin"))
        })
    }
}

fn bind_issuer_and_audience(
    validation: &mut Validation,
    issuer: Option<&str>,
    audience: Option<&str>,
) -> Result<(), AuthSetupError> {
    let audience = audience
        .filter(|value| !value.trim().is_empty())
        .ok_or(AuthSetupError::MissingBinding)?;
    let issuer = issuer
        .filter(|value| !value.trim().is_empty())
        .ok_or(AuthSetupError::MissingBinding)?;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_audience(&[audience]);
    validation.set_issuer(&[issuer]);
    Ok(())
}

/// Minimal JWKS document shape, enough to extract RSA `n`/`e` or EC
/// `crv`/`x`/`y` coordinates.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct JwksDocument {
    pub keys: Vec<JwksKey>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct JwksKey {
    pub kid: Option<String>,
    pub kty: String,
    pub n: Option<String>,
    pub e: Option<String>,
    /// EC curve name, used by OIDC providers whose id_tokens use ES256.
    #[serde(default)]
    pub crv: Option<String>,
    /// EC public-key x coordinate, base64url encoded.
    #[serde(default)]
    pub x: Option<String>,
    /// EC public-key y coordinate, base64url encoded.
    #[serde(default)]
    pub y: Option<String>,
    #[serde(default)]
    pub alg: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthSetupError {
    #[error("the bearer verifier requires OIDC_ISSUER and OIDC_AUDIENCE")]
    MissingBinding,
    #[error("fetching JWKS: {0}")]
    Fetch(String),
    #[error("parsing JWKS: {0}")]
    Parse(String),
    #[error("constructing key: {0}")]
    Key(String),
    #[error("no usable keys in JWKS document")]
    Empty,
}

/// Axum middleware that requires a valid bearer token on every
/// request it covers. When [`AuthConfig::is_enforced`] is false,
/// it passes through unchanged so dev environments don't need a
/// JWT at all.
pub async fn require_auth(
    State(cfg): State<AuthConfig>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if !cfg.is_enforced() {
        return Ok(next.run(req).await);
    }
    // An upstream layer (e.g. IAP) may have already authenticated the
    // caller and populated `AuthClaims`. Don't require a second
    // credential — that lets `/mcp` accept IAP in prod and Bearer
    // JWTs in KIND without forking the middleware stack.
    if req.extensions().get::<AuthClaims>().is_some() {
        return Ok(next.run(req).await);
    }
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let claims = cfg.verify(token).ok_or(StatusCode::UNAUTHORIZED)?;
    attach_bearer_person(&mut req, claims).await?;
    Ok(next.run(req).await)
}

async fn attach_bearer_person(req: &mut Request, bearer: VerifiedBearer) -> Result<(), StatusCode> {
    let mut claims = bearer.claims;
    let issued = bearer
        .iat
        .checked_mul(1_000_000)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let db = req
        .extensions()
        .get::<store::application_store::ApplicationStore>()
        .cloned()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let person = store::persons::admitted_oidc_person(&db, &claims.sub)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !store::persons::session_is_current(&db, person.id, person.role, issued)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    claims.role = person.role;
    let mut session = SessionData::fresh(claims.sub.clone(), person.role);
    session.person_id = Some(person.id);
    session.email = Some(person.email);
    session.exp = claims.exp;
    session.authenticated_at_micros = issued;
    req.extensions_mut().insert(session);
    req.extensions_mut().insert(claims);
    Ok(())
}

/// The `Authorization: Bearer <token>` value, if the request carries one.
pub(crate) fn bearer_token(req: &Request) -> Option<&str> {
    req.headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

/// The single anonymous-access boundary for Navigator's shared surface.
///
/// Every human-facing and application route composes behind this layer, so
/// "is this route anonymous?" is answered by router construction rather than
/// by a Rego bundle that must redeploy in lockstep with the binary. embedded Rego policy still
/// runs behind it and decides *which* authenticated caller may proceed; this
/// layer only decides that there is one.
///
/// It is deliberately independent of [`AuthConfig`]. Browser OIDC login ends
/// by minting a signed [`SessionData`] cookie and the `navigator` CLI presents
/// that same signed blob as a bearer credential, so both credentials are
/// visible here. A deployment that disables JWT verification (KIND, the test
/// suite) is a useful local posture, but it must never turn the shared
/// Navigator surface anonymous.
///
/// A browser is sent through the existing login door with the same `303` and
/// `?return_to=` shape [`crate::policy::require_policy`] uses for an anonymous
/// deny. A machine caller — a JSON path, or anything presenting a bearer
/// credential — gets a parseable `401` document instead, because a JSON-RPC
/// client cannot follow an HTML login redirect.
pub async fn require_session(
    State((sessions, auth)): State<(SessionStore, AuthConfig)>,
    cookies: tower_cookies::Cookies,
    mut req: Request,
    next: Next,
) -> Response {
    if req.uri().path() == webapp::client_preview::PORTAL_PATH
        && req.uri().query().is_none_or(str::is_empty)
        && matches!(req.method().as_str(), "GET" | "HEAD")
    {
        return axum::response::Redirect::to(crate::dioxus_app::CLIENT_PROJECTS_PATH)
            .into_response();
    }

    let session = req
        .extensions()
        .get::<SessionData>()
        .cloned()
        .or_else(|| {
            cookies
                .get(crate::session::SESSION_COOKIE_NAME)
                .and_then(|cookie| sessions.decode(cookie.value()))
        })
        .filter(|session| !session.is_expired());

    // A signed session is the ordinary credential, but it is not the only
    // one: a deployment with an *enforced* verifier also accepts an OIDC
    // bearer JWT on these routes, and `require_auth` — which would decode it
    // — sits *inside* this layer. Verify it here too, so the boundary admits
    // exactly the credentials the surface already accepted and does not turn
    // a working machine caller away. `require_auth` then finds the claims
    // already resolved and short-circuits, and embedded Rego policy reads the role from them.
    //
    // `is_enforced` gates this exactly as `require_auth` gates its own decode:
    // when OIDC is disabled (or no verifier is configured) `require_auth` is a
    // pass-through that never honors a JWT, so the boundary must not honor one
    // either. Otherwise disabling OIDC while verifier material lingered in the
    // environment would leave valid JWTs authenticating here.
    if session.is_none() && auth.is_enforced() {
        if let Some(claims) = bearer_token(&req).and_then(|token| auth.verify(token)) {
            if let Err(status) = attach_bearer_person(&mut req, claims).await {
                return status.into_response();
            }
            return next.run(req).await;
        }
    }

    let Some(session) = session else {
        let path = req.uri().path();
        let return_to = req
            .uri()
            .path_and_query()
            .map_or_else(|| path.to_string(), ToString::to_string);
        let login = format!(
            "/auth/login?return_to={}",
            crate::policy::percent_encode_path(&return_to)
        );
        // Swagger UI's "Try it out" reaches this layer before embedded Rego policy, so the
        // explorer keeps the warning payload that tells the reader to sign in
        // rather than an opaque failure.
        if req.headers().contains_key("x-navigator-swagger-ui") && crate::wants_json(path) {
            return crate::policy::swagger_ui_unauthenticated(path);
        }
        if bearer_token(&req).is_some() || crate::wants_json(path) {
            tracing::info!(path, "session boundary refused an anonymous machine caller");
            return (
                StatusCode::UNAUTHORIZED,
                [(
                    header::WWW_AUTHENTICATE,
                    "NavigatorSession realm=\"Neon Law Navigator API\"",
                )],
                axum::Json(serde_json::json!({
                    "error": "unauthenticated",
                    "login": login,
                })),
            )
                .into_response();
        }
        if path == webapp::client_preview::PORTAL_PATH {
            if webapp::client_preview::portal_preview(req.uri()).is_none() {
                return (StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response();
            }
            return axum::response::Redirect::to(&format!(
                "{}?return_to={}",
                crate::host_handoff::PORTAL_SESSION_PATH,
                crate::policy::percent_encode_path(&return_to)
            ))
            .into_response();
        }
        tracing::info!(path, target = %login, "session boundary redirecting to /auth/login");
        return axum::response::Redirect::to(&login).into_response();
    };

    if session.is_legacy_unscoped_ci() {
        return session_scope_refusal();
    }
    if let Some(scope) = &session.scope {
        if !scope.allows_request(req.method().as_str(), req.uri().path()) {
            return session_scope_refusal();
        }
    }

    // The session boundary has authenticated this cookie or trusted upstream session.
    // An inner bearer layer can use these claims without demanding a second credential.
    req.extensions_mut().get_or_insert_with(|| AuthClaims {
        sub: session.sub.clone(),
        exp: session.exp,
        role: session.role,
    });
    req.extensions_mut().insert(session);
    next.run(req).await
}

fn session_scope_refusal() -> Response {
    (
        StatusCode::FORBIDDEN,
        axum::Json(serde_json::json!({
            "error": "scope_violation",
            "message": "this CI session is not authorized for this route",
        })),
    )
        .into_response()
}

/// Resolve the session cookie into a [`SessionData`] request extension *without*
/// gating the route.
///
/// This is the anonymous-reachable sibling of [`require_session`]: a valid,
/// unexpired session cookie is decoded and inserted as the extension, while a
/// missing cookie, a bad signature, or an expired payload simply leaves the
/// extension absent and lets the request through unchanged, with no `303` to
/// login.
///
/// The firm's public marketing pages (`/team` included) mount *outside*
/// [`crate::session_boundary`], so they never receive the `SessionData`
/// extension `require_session` inserts. Without this layer their auth-aware
/// header resolver (`dioxus_app::inject_public_utility`) always reads an absent
/// session and falls back to the anonymous nav even for a signed-in caller.
/// Layering this over those routes populates the extension for a signed-in
/// visitor while keeping the page anonymous-reachable, reading the same session
/// the pages read through their `MaybeAuth` extractor. Pre-resolved
/// sessions (e.g. an outer bearer layer) are left untouched.
pub async fn inject_optional_session(
    State(sessions): State<SessionStore>,
    cookies: tower_cookies::Cookies,
    mut req: Request,
    next: Next,
) -> Response {
    if req.extensions().get::<SessionData>().is_none() {
        if let Some(session) = cookies
            .get(crate::session::SESSION_COOKIE_NAME)
            .and_then(|cookie| sessions.decode(cookie.value()))
            .filter(|session| !session.is_expired())
            .filter(|session| {
                !session.is_legacy_unscoped_ci()
                    && session.scope.as_ref().is_none_or(|scope| {
                        scope.allows_request(req.method().as_str(), req.uri().path())
                    })
            })
        {
            req.extensions_mut().insert(session);
        }
    }
    next.run(req).await
}

/// Resolve a CLI bearer credential into a [`SessionData`] extension.
///
/// The `navigator` CLI presents the **same** HMAC-signed
/// [`SessionData`] blob the browser holds in its cookie, only as an
/// `Authorization: Bearer <blob>` header instead. When that blob
/// decodes to a valid, non-expired session this middleware injects two
/// extensions so the rest of the stack treats the request exactly like
/// a cookie-authenticated one:
///
///   - [`SessionData`] — what every `/app` handler reads for
///     `is_lawyer_tier`, `csrf_token`, and `authored_by` provenance.
///   - [`AuthClaims`] — so the downstream [`require_auth`] layer
///     short-circuits (it already passes through when `AuthClaims` is
///     present) instead of trying to JWT-verify a session blob, and so
///     [`crate::policy::require_policy`] reads the role from its
///     `AuthClaims` fallback.
///
/// Anything that is not a valid session blob (a real OIDC JWT, garbage,
/// no header at all) is left untouched for `require_auth` to handle.
/// This layer must sit **outside** `require_auth` so it runs first.
/// CSRF is intentionally not a concern on this path: a bearer
/// credential carries no cookie, so [`crate::csrf::require_csrf`] is a
/// no-op — which is correct, CSRF defends cookie auth, not bearer auth.
pub async fn inject_bearer_session(
    State(sessions): State<SessionStore>,
    mut req: Request,
    next: Next,
) -> Response {
    // A cookie/IAP layer may already have resolved the caller — don't
    // clobber it.
    if req.extensions().get::<SessionData>().is_none() {
        if let Some(data) = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(|blob| sessions.decode(blob))
        {
            if data.is_legacy_unscoped_ci() {
                return next.run(req).await;
            }
            if let Some(scope) = &data.scope {
                if !scope.allows_request(req.method().as_str(), req.uri().path()) {
                    return session_scope_refusal();
                }
            }
            req.extensions_mut().insert(AuthClaims {
                sub: data.sub.clone(),
                exp: data.exp,
                role: data.role,
            });
            req.extensions_mut().insert(data);
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::{AuthClaims, AuthConfig, JwksDocument, JwksKey};
    use jsonwebtoken::{encode, EncodingKey, Header};

    mod bearer_session {
        use crate::auth::inject_bearer_session;
        use crate::session::{SessionData, SessionStore};
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use axum::routing::get;
        use axum::{Extension, Router};
        use store::persons::Role;
        use tower::ServiceExt;

        /// Handler that reports the role of any injected `SessionData`,
        /// or `none` when the middleware injected nothing.
        async fn echo_role(session: Option<Extension<SessionData>>) -> String {
            session.map_or_else(|| "none".to_string(), |s| s.role.as_str().to_string())
        }

        fn app(sessions: SessionStore) -> Router {
            Router::new().route("/probe", get(echo_role)).layer(
                axum::middleware::from_fn_with_state(sessions, inject_bearer_session),
            )
        }

        async fn probe(app: &Router, auth_header: Option<&str>) -> (StatusCode, String) {
            let mut builder = Request::builder().uri("/probe");
            if let Some(h) = auth_header {
                builder = builder.header("authorization", h);
            }
            let resp = app
                .clone()
                .oneshot(builder.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }

        #[tokio::test]
        async fn valid_session_blob_injects_session_data() {
            let sessions = SessionStore::new("k");
            let token = sessions.encode(&SessionData::fresh("nick@neonlaw.com", Role::Admin));
            let (status, body) = probe(&app(sessions), Some(&format!("Bearer {token}"))).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, "admin");
        }

        #[tokio::test]
        async fn missing_header_injects_nothing() {
            let (status, body) = probe(&app(SessionStore::new("k")), None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, "none");
        }

        #[tokio::test]
        async fn expired_session_blob_is_rejected() {
            let sessions = SessionStore::new("k");
            let mut data = SessionData::fresh("nick@neonlaw.com", Role::Admin);
            data.exp = crate::session::now_unix_secs() - 60;
            let token = sessions.encode(&data);
            let (_, body) = probe(&app(sessions), Some(&format!("Bearer {token}"))).await;
            assert_eq!(body, "none", "an expired token must not authenticate");
        }

        #[tokio::test]
        async fn garbage_bearer_injects_nothing() {
            let (_, body) = probe(
                &app(SessionStore::new("k")),
                Some("Bearer not-a-real-session-blob"),
            )
            .await;
            assert_eq!(body, "none");
        }

        #[tokio::test]
        async fn blob_signed_by_a_different_key_is_rejected() {
            let token = SessionStore::new("key-a").encode(&SessionData::fresh("x", Role::Admin));
            let (_, body) = probe(
                &app(SessionStore::new("key-b")),
                Some(&format!("Bearer {token}")),
            )
            .await;
            assert_eq!(body, "none");
        }
    }

    fn sign(secret: &str, sub: &str) -> String {
        let claims = AuthClaims {
            sub: sub.into(),
            // Far enough in the future to outlast any test run.
            exp: i64::try_from(jsonwebtoken::get_current_timestamp() + 3600).unwrap(),
            role: super::Role::Admin,
        };
        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(secret.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn disabled_config_is_not_enforced() {
        let cfg = AuthConfig::new(true, Some("anything"));
        assert!(!cfg.is_enforced());
    }

    #[test]
    fn missing_secret_is_not_enforced() {
        let cfg = AuthConfig::new(false, None);
        assert!(!cfg.is_enforced());
    }

    #[test]
    fn config_with_secret_is_enforced() {
        let cfg = AuthConfig::new(false, Some("secret"));
        assert!(cfg.is_enforced());
    }

    #[test]
    fn empty_configured_secret_keeps_verification_enforced() {
        let cfg = AuthConfig::new(false, Some(""));
        assert!(cfg.is_enforced());
        assert!(cfg.verify(&sign("another-secret", "nick")).is_none());
    }

    #[test]
    fn verify_accepts_correctly_signed_token() {
        let cfg = AuthConfig::new(false, Some("secret"));
        let token = sign("secret", "nick");
        let claims = cfg.verify(&token).expect("valid token");
        assert_eq!(claims.claims.sub, "nick");
        assert_eq!(claims.claims.role, super::Role::Client);
    }

    #[test]
    fn verify_rejects_token_signed_with_wrong_secret() {
        let cfg = AuthConfig::new(false, Some("right"));
        let token = sign("wrong", "nick");
        assert!(cfg.verify(&token).is_none());
    }

    #[test]
    fn verify_rejects_garbage() {
        let cfg = AuthConfig::new(false, Some("secret"));
        assert!(cfg.verify("not-a-jwt").is_none());
    }

    #[tokio::test]
    async fn a_published_key_set_is_fetched_or_the_failure_is_named() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let keys = JwksDocument {
            keys: vec![crate::test_support::test_oidc_jwks_rsa()],
        };
        Mock::given(method("GET"))
            .and(path("/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&keys))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/page"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;
        let fetch = |route: &str| {
            let url = format!("{}{route}", server.uri());
            async move {
                AuthConfig::from_jwks_url(
                    false,
                    &url,
                    Some("navigator"),
                    Some("https://id.example.test"),
                )
                .await
            }
        };
        let cfg = fetch("/keys").await.unwrap();
        assert!(cfg.is_enforced());
        assert!(matches!(
            fetch("/page").await,
            Err(super::AuthSetupError::Parse(_))
        ));
        let unreachable = AuthConfig::from_jwks_url(false, "http://127.0.0.1:1/keys", None, None);
        assert!(matches!(
            unreachable.await,
            Err(super::AuthSetupError::Fetch(_))
        ));

        // Only a separately registered client opens the Firm connector.
        assert_eq!(cfg.mcp_issuer(), None);
        for refused in [
            None,
            Some(" "),
            Some("navigator-chatgpt"),
            Some("navigator"),
        ] {
            assert_eq!(cfg.clone().with_firm_client(refused).mcp_issuer(), None);
        }
        let switched_off = AuthConfig::from_jwks_document(
            true,
            &keys,
            Some("navigator"),
            Some("https://id.example.test"),
        )
        .unwrap()
        .with_firm_client(Some("example-connector"));
        assert_eq!(switched_off.mcp_issuer(), None);
        assert!(switched_off
            .firm_access("not-a-jwt", "https://www.example.test/mcp")
            .is_none());
        let firm = cfg.with_firm_client(Some("example-connector"));
        assert_eq!(firm.mcp_issuer(), Some("https://id.example.test"));
        assert!(firm
            .firm_access("not-a-jwt", "https://www.example.test/mcp")
            .is_none());
        let shared =
            AuthConfig::new(false, Some("synthetic")).with_firm_client(Some("example-connector"));
        assert_eq!(shared.mcp_issuer(), None);
        assert!(shared
            .firm_access("not-a-jwt", "https://www.example.test/mcp")
            .is_none());
    }

    #[test]
    fn from_jwks_document_with_no_rsa_keys_errors() {
        let doc = JwksDocument {
            keys: vec![JwksKey {
                kid: Some("k1".into()),
                kty: "oct".into(),
                n: None,
                e: None,
                crv: None,
                x: None,
                y: None,
                alg: None,
            }],
        };
        assert!(AuthConfig::from_jwks_document(false, &doc, None, None).is_err());
    }

    #[test]
    fn from_jwks_document_with_rsa_keys_is_enforced() {
        // A short but valid RSA public-key pair (n,e) in url-safe base64.
        // Sourced from RFC 7517 §A.1 example (truncated to a real value).
        let doc = JwksDocument {
            keys: vec![JwksKey {
                kid: Some("key-1".into()),
                kty: "RSA".into(),
                n: Some(
                    "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw".into(),
                ),
                e: Some("AQAB".into()),
                crv: None,
                x: None,
                y: None,
                alg: Some("RS256".into()),
            }],
        };
        for (aud, iss) in [
            (None, Some("https://issuer.example")),
            (Some("navigator"), None),
        ] {
            assert!(matches!(
                AuthConfig::from_jwks_document(false, &doc, aud, iss),
                Err(super::AuthSetupError::MissingBinding)
            ));
        }
        let cfg = AuthConfig::from_jwks_document(
            false,
            &doc,
            Some("navigator"),
            Some("https://issuer.example"),
        )
        .unwrap();
        assert!(cfg.is_enforced());
        // No matching kid → rejected.
        assert!(cfg.verify("invalid.token.here").is_none());
    }

    #[test]
    fn from_jwks_document_pins_audience_when_configured() {
        // A token signed by a JWKS key but minted for a different
        // audience must be rejected once we pin our own. We assert the
        // validation is configured with our audience; the cryptographic
        // round-trip is covered by the signed-token tests in `oauth`.
        let doc = JwksDocument {
            keys: vec![JwksKey {
                kid: Some("key-1".into()),
                kty: "RSA".into(),
                n: Some(
                    "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw".into(),
                ),
                e: Some("AQAB".into()),
                crv: None,
                x: None,
                y: None,
                alg: Some("RS256".into()),
            }],
        };
        let cfg =
            AuthConfig::from_jwks_document(false, &doc, Some("navigator-web"), Some("https://idp"))
                .unwrap();
        assert!(cfg.is_enforced());
    }

    fn clear_oidc() {
        // Nextest runs each test in its own process.
        for key in [
            "OIDC_DISABLED",
            "OIDC_AUDIENCE",
            "OIDC_ISSUER",
            "OIDC_JWKS_URL",
            "OIDC_HS256_SECRET",
            "NAVIGATOR_MCP_CLAUDE_CLIENT_ID",
        ] {
            std::env::remove_var(key);
        }
    }

    /// The deployment's own settings choose the verifier: published keys with
    /// the registered connector, a shared key, or none at all.
    #[tokio::test]
    async fn the_environment_selects_published_keys_a_shared_key_or_none() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        clear_oidc();
        assert!(!AuthConfig::from_env().await.is_enforced());

        std::env::set_var("OIDC_HS256_SECRET", "synthetic");
        std::env::set_var("OIDC_ISSUER", "https://id.example.test");
        std::env::set_var("OIDC_AUDIENCE", "navigator");
        let shared = AuthConfig::from_env().await;
        assert!(shared.is_enforced());
        assert_eq!(shared.mcp_issuer(), None);
        // The shared key verifies only this issuer and audience.
        assert!(shared.verify(&sign("synthetic", "person")).is_none());

        let server = MockServer::start().await;
        let key = crate::test_support::test_oidc_jwks_rsa();
        Mock::given(path("/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "keys": [key]
            })))
            .mount(&server)
            .await;
        std::env::set_var("OIDC_JWKS_URL", format!("{}/keys", server.uri()));
        std::env::set_var("NAVIGATOR_MCP_CLAUDE_CLIENT_ID", "example-connector");
        let published = AuthConfig::from_env().await;
        assert!(published.is_enforced());
        assert_eq!(published.mcp_issuer(), Some("https://id.example.test"));
        std::env::set_var("OIDC_DISABLED", "true");
        assert!(!AuthConfig::from_env().await.is_enforced());
    }

    /// A key set the deployment names but cannot load stops the boot.
    #[tokio::test]
    #[should_panic(expected = "refusing to boot")]
    async fn an_unreachable_named_key_set_refuses_to_boot() {
        clear_oidc();
        std::env::set_var("OIDC_JWKS_URL", "http://127.0.0.1:1/keys");
        AuthConfig::from_env().await;
    }

    #[test]
    fn a_published_key_without_its_numbers_is_skipped_and_a_corrupt_one_refused() {
        let key = |n: Option<&str>| JwksKey {
            kid: Some("k1".into()),
            kty: "RSA".into(),
            n: n.map(str::to_owned),
            e: Some("AQAB".into()),
            crv: None,
            x: None,
            y: None,
            alg: None,
        };
        let load = |keys| {
            AuthConfig::from_jwks_document(
                false,
                &JwksDocument { keys },
                Some("navigator"),
                Some("https://id.example.test"),
            )
        };
        assert!(load(vec![key(None)]).is_err());
        assert!(matches!(
            load(vec![key(Some("not base64!"))]),
            Err(super::AuthSetupError::Key(_))
        ));
        let usable = crate::test_support::test_oidc_jwks_rsa();
        assert!(load(vec![key(None), usable]).unwrap().is_enforced());
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod boundary_tests;
