//! Authorization-code flow for ChatGPT using the deployment's ordinary browser login.
use axum::{
    extract::{FromRequest, OriginalUri, Path, Query, Request, State},
    http::{header, uri::Authority, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_cookies::Cookies;
use uuid::Uuid;

use crate::{
    oauth_navigation::authorization_navigation,
    session::{now_unix_secs, random_token_32, SessionData, SessionSource, SESSION_COOKIE_NAME},
    AppState,
};

pub(crate) const CLIENT_PATH: &str = "/portal/mcp";
pub(crate) const FIRM_PATH: &str = "/app/mcp";
pub(crate) const LEGACY_PATH: &str = "/mcp";

const CLIENT: &str = "navigator-chatgpt";
const REDIRECT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const SCOPE: &str = "navigator.formation";
const PREFIX: &str = "nav_mcp_";
const OPENAI_APP_CHALLENGE_PATH: &str = "/.well-known/openai-apps-challenge";

#[derive(Clone)]
pub(crate) struct OAuth {
    app: AppState,
    issuer: String,
    resource: String,
}

impl OAuth {
    pub(crate) fn new(app: &AppState, issuer: &str) -> Self {
        Self {
            app: app.clone(),
            issuer: issuer.into(),
            resource: format!("{issuer}{FIRM_PATH}"),
        }
    }
    pub(crate) fn protected_resource(&self, prefer_firm: bool) -> serde_json::Value {
        let mut issuers = vec![self.issuer.as_str()];
        let mut scopes = vec![SCOPE];
        if let Some(issuer) = self.app.auth.mcp_issuer() {
            issuers.push(issuer);
            scopes.extend(["navigator:lawyer", "navigator:admin"]);
            if prefer_firm {
                issuers.swap(0, 1);
            }
        }
        json!({"resource":self.resource,"authorization_servers":issuers,
            "bearer_methods_supported":["header"],"resource_name":"Navigator","scopes_supported":scopes})
    }

    fn authorization_resource(&self, headers: &HeaderMap, resource: &str) -> bool {
        [CLIENT_PATH, FIRM_PATH].into_iter().any(|path| {
            bound_resource(self, headers, path).is_some_and(|(expected, _)| expected == resource)
        })
    }

    pub(crate) fn routes(&self) -> Router {
        Router::new()
            .route("/.well-known/oauth-authorization-server", get(metadata))
            .route("/auth/mcp/authorize", get(consent).post(authorize))
            .route(
                "/auth/mcp/project/{connection}/{project}",
                get(project_consent).post(project_consent),
            )
            .route("/auth/mcp/token", post(exchange))
            .with_state(self.clone())
            .merge(openai_challenge_router(
                self.app.canonical_host.host(),
                std::env::var("NAVIGATOR_OPENAI_APP_CHALLENGE").ok(),
            ))
    }

    /// The signed-in browser session and the Person it names.
    async fn browser(&self, cookies: &Cookies) -> Option<(SessionData, Uuid)> {
        let user = self
            .app
            .sessions
            .decode(cookies.get(SESSION_COOKIE_NAME)?.value())?;
        let person = user.person_id?;
        (user.source == SessionSource::Browser
            && user.scope.is_none()
            && store::persons::session_is_current(
                &self.app.application_store,
                person,
                user.role,
                user.authenticated_at_micros,
            )
            .await
            .ok()?)
        .then_some((user, person))
    }
}

fn openai_challenge_router(host: Option<&str>, token: Option<String>) -> Router {
    let Some((host, token)) =
        host.map(str::to_owned).zip(token.filter(|token| {
            !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic())
        }))
    else {
        return Router::new();
    };

    Router::new().route(
        OPENAI_APP_CHALLENGE_PATH,
        get(move |headers: HeaderMap| async move {
            let authority = headers
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<Authority>().ok());
            if authority.is_some_and(|authority| authority.host().eq_ignore_ascii_case(&host)) {
                ([(header::CACHE_CONTROL, "no-store")], token).into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        }),
    )
}

async fn metadata(State(o): State<OAuth>, headers: HeaderMap) -> Response {
    let Some((resource, _)) = bound_resource(&o, &headers, CLIENT_PATH) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let issuer = resource.trim_end_matches(CLIENT_PATH);
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/auth/mcp/authorize"),
        "token_endpoint": format!("{issuer}/auth/mcp/token"),
        "scopes_supported": [SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true
    }))
    .into_response()
}

#[cfg(test)]
mod openai_challenge_tests {
    use axum::{
        body::{to_bytes, Body},
        http::{header, Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{openai_challenge_router, OPENAI_APP_CHALLENGE_PATH};

    #[tokio::test]
    async fn challenge_serves_exact_plain_text_on_the_configured_host() {
        let host = "www.example.test";
        let token = "verification-test_token";
        let router = openai_challenge_router(Some(host), Some(token.to_owned()));
        let request = |host: &str| {
            Request::get(OPENAI_APP_CHALLENGE_PATH)
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap()
        };

        let response = router
            .clone()
            .oneshot(request("WWW.EXAMPLE.TEST:443"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            to_bytes(response.into_body(), token.len()).await.unwrap(),
            token.as_bytes()
        );

        let response = router.oneshot(request("other.example.test")).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        for (canonical_host, token) in [
            (Some(host), None),
            (Some(host), Some(String::new())),
            (Some(host), Some("multiline\ntoken".to_owned())),
            (None, Some(token.to_owned())),
        ] {
            let response = openai_challenge_router(canonical_host, token)
                .oneshot(request(host))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
}

#[derive(Deserialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    resource: String,
    scope: Option<String>,
    response_type: String,
    code_challenge_method: String,
    code_challenge: String,
    state: String,
}

impl Authorization {
    fn valid(&self, o: &OAuth, headers: &HeaderMap) -> bool {
        self.client_id == CLIENT
            && self.redirect_uri == REDIRECT
            && o.authorization_resource(headers, &self.resource)
            && self.scope.as_deref().unwrap_or(SCOPE) == SCOPE
            && self.response_type == "code"
            && self.code_challenge_method == "S256"
            && URL_SAFE_NO_PAD
                .decode(&self.code_challenge)
                .is_ok_and(|b| b.len() == 32)
    }
}

async fn consent(
    State(o): State<OAuth>,
    cookies: Cookies,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(q): Query<Authorization>,
) -> Response {
    if !q.valid(&o, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some((user, person)) = o.browser(&cookies).await else {
        return sign_in(&uri);
    };
    if !role_matches_resource(user.role, &q.resource) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match store::mcp_authorization_codes::allowed(person).await {
        Ok(true)=>{},
        Ok(false)=>return (StatusCode::FORBIDDEN,Html("<p>Contact Neon Law to request Navigator access for ChatGPT.</p><a href='/contact'>Contact Neon Law</a>")).into_response(),
        Err(_)=>return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    consent_html(format!(
        include_str!("mcp_consent.html"),
        theme = webapp::components::THEME_STYLESHEET_HREF,
        brand = webapp::brand_style::brand_tokens_href(views::brand::brand_key().as_str()),
        csrf = webapp::html_escape::escape_attr(&user.csrf_token),
    ))
}

fn sign_in(uri: &axum::http::Uri) -> Response {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("return_to", &uri.to_string())
        .finish();
    Redirect::to(&format!("/auth/login?{query}")).into_response()
}

fn consent_html(content: String) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(content),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ProjectConsent {
    csrf: String,
}

async fn project_consent(
    State(o): State<OAuth>,
    cookies: Cookies,
    OriginalUri(uri): OriginalUri,
    Path((connection, id)): Path<(Uuid, Uuid)>,
    req: Request,
) -> Result<Response, StatusCode> {
    let Some((user, person)) = o.browser(&cookies).await else {
        return if req.method() == Method::GET {
            Ok(sign_in(&uri))
        } else {
            Err(StatusCode::UNAUTHORIZED)
        };
    };
    if !store::mcp_authorization_codes::allowed(person)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let approve = req.method() == Method::POST;
    if approve {
        let Form(form) = Form::<ProjectConsent>::from_request(req, &o)
            .await
            .map_err(|rejection| rejection.status())?;
        if form.csrf != user.csrf_token {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let db = &o.app.application_store;
    let pg = db
        .postgres()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let brand = views::brand::brand_key();
    let approved = store::mcp_authorization_codes::project_approval(
        &pg,
        connection,
        id,
        person,
        brand.as_str(),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let project =
        store::access::formation_projects_for_lawyer(db, Some(person), user.role, brand.as_str())
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .into_iter()
            .map(|(project, _)| project)
            .find(|project| project.id == id)
            .ok_or(StatusCode::NOT_FOUND)?;
    if approve {
        if !store::mcp_authorization_codes::approve_project(
            &pg,
            connection,
            id,
            person,
            brand.as_str(),
            user.authenticated_at_micros,
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        {
            return Err(StatusCode::NOT_FOUND);
        }
        tracing::info!(target:"audit",event="mcp.project_consent",person_id=%person,project_id=%id);
    }
    let action = if approve || approved {
        String::from("<p>Project approved. Return to ChatGPT to continue.</p>")
    } else {
        let project_name = webapp::html_escape::escape_attr(&project.name);
        let csrf = webapp::html_escape::escape_attr(&user.csrf_token);
        format!(
            r#"<p>Allow this ChatGPT connection to work on <strong>{project_name}</strong>.</p>
            <form method="post">
              <input type="hidden" name="csrf" value="{csrf}">
              <div class="mcp-consent__actions">
                <button class="nav-btn nav-btn--primary" type="submit">Allow Project</button>
              </div>
            </form>"#
        )
    };
    Ok(consent_html(format!(
        include_str!("mcp_project_consent.html"),
        theme = webapp::components::THEME_STYLESHEET_HREF,
        brand = webapp::brand_style::brand_tokens_href(brand.as_str()),
        action = action,
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    decision: Option<String>,
    csrf: String,
}

async fn authorize(
    State(o): State<OAuth>,
    cookies: Cookies,
    headers: HeaderMap,
    Query(q): Query<Authorization>,
    Form(form): Form<Consent>,
) -> Response {
    if !q.valid(&o, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some((user, person)) = o.browser(&cookies).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !role_matches_resource(user.role, &q.resource) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let issuer = q
        .resource
        .trim_end_matches(CLIENT_PATH)
        .trim_end_matches(FIRM_PATH);
    if user.csrf_token != form.csrf
        || !store::mcp_authorization_codes::allowed(person)
            .await
            .unwrap_or(false)
    {
        return (StatusCode::FORBIDDEN, "Contact Neon Law for access.").into_response();
    }
    if form.decision.as_deref() == Some("cancel") {
        let redirect = reqwest::Url::parse_with_params(
            REDIRECT,
            [
                ("error", "access_denied"),
                ("state", &q.state),
                ("iss", issuer),
            ],
        )
        .expect("registered URL");
        return authorization_navigation(&redirect, None);
    }
    let code = random_token_32();
    if store::mcp_authorization_codes::issue(
        person,
        user.authenticated_at_micros,
        &code,
        &q.resource,
        &q.code_challenge,
    )
    .await
    .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    tracing::info!(target:"audit",event="mcp.consent",person_id=%person,scope=SCOPE);
    let callback = reqwest::Url::parse_with_params(
        REDIRECT,
        [("iss", issuer), ("state", &q.state), ("code", &code)],
    )
    .expect("registered URL");
    authorization_navigation(&callback, None)
}

#[derive(Deserialize)]
struct Exchange {
    client_id: String,
    redirect_uri: String,
    grant_type: String,
    resource: String,
    code: String,
    code_verifier: String,
}

#[derive(Serialize, Deserialize)]
struct Token {
    scope: String,
    project: Option<Uuid>,
    #[serde(default)]
    connection: Option<Uuid>,
    aud: String,
    person: Uuid,
    authenticated_at_micros: i64,
    exp: i64,
}

async fn exchange(State(o): State<OAuth>, headers: HeaderMap, Form(q): Form<Exchange>) -> Response {
    let invalid = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"invalid_grant"})),
        )
            .into_response()
    };
    if q.client_id != CLIENT
        || q.redirect_uri != REDIRECT
        || q.grant_type != "authorization_code"
        || !o.authorization_resource(&headers, &q.resource)
        || !(43..=128).contains(&q.code_verifier.len())
        || !q
            .code_verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return invalid();
    }
    let challenge = crate::oauth::pkce_challenge(&q.code_verifier);
    let (person, project, authenticated_at_micros) =
        match store::mcp_authorization_codes::redeem(&q.code, &q.resource, &challenge).await {
            Ok(Some(person)) => person,
            Ok(None) => return invalid(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    let token = Token {
        scope: SCOPE.into(),
        aud: q.resource,
        project,
        connection: Some(Uuid::new_v4()),
        person,
        authenticated_at_micros,
        exp: now_unix_secs() + 3600,
    };
    let signed = o
        .app
        .sessions
        .encode_signed_bytes(&serde_json::to_vec(&token).expect("serializable token"));
    ([(header::CACHE_CONTROL,"no-store")],Json(json!({"access_token":format!("{PREFIX}{signed}"),"token_type":"Bearer","expires_in":3600,"scope":SCOPE}))).into_response()
}

pub(crate) async fn authenticate(State(o): State<OAuth>, mut req: Request, next: Next) -> Response {
    let Some(bearer) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return next.run(req).await;
    };
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| req.uri().path(), |uri| uri.0.path());
    let path = if path == "/app/api/mcp/rpc" {
        FIRM_PATH
    } else {
        path
    };
    let Some(token) = bearer.strip_prefix(PREFIX) else {
        if path == CLIENT_PATH {
            // The client catalog has its own OAuth audience. First-party CLI
            // sessions still resolve through the normal signed-session layer.
            return next.run(req).await;
        }
        if let Some((resource, brand)) = bound_resource(&o, req.headers(), path) {
            if let Some(access) = o.app.auth.firm_access(bearer, &resource) {
                if let Err(response) = attach_firm_access(&o, &mut req, access, brand).await {
                    return response;
                }
            }
        }
        return next.run(req).await;
    };
    let Some((resource, _)) = bound_resource(&o, req.headers(), path) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(token) = o
        .app
        .sessions
        .decode_signed_bytes(token)
        .and_then(|b| serde_json::from_slice::<Token>(&b).ok())
        .filter(|t| t.exp > now_unix_secs() && t.scope == SCOPE && t.aud == resource)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let person = match store::persons::find_by_id(&o.app.application_store, token.person).await {
        Ok(Some(p)) => p,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if !role_matches_resource(person.role, &resource) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match store::persons::session_is_current(
        &o.app.application_store,
        person.id,
        person.role,
        token.authenticated_at_micros,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let mut user = SessionData::fresh(&person.email, person.role);
    user.authenticated_at_micros = token.authenticated_at_micros;
    user.person_id = Some(person.id);
    user.email = Some(person.email.clone());
    user.exp = token.exp;
    let mut principal = mcp::Principal::new(&person.email);
    principal.person_id = Some(person.id);
    principal.formation_project = token.project;
    principal.chatgpt_connection = token.connection.map(|id| mcp::ChatGptConnection {
        id,
        origin: resource
            .trim_end_matches(CLIENT_PATH)
            .trim_end_matches(FIRM_PATH)
            .to_owned(),
        expires_at: token.exp,
    });
    req.extensions_mut().insert(principal);
    req.extensions_mut().insert(crate::auth::AuthClaims {
        sub: person.email,
        role: person.role,
        exp: token.exp,
    });
    req.extensions_mut().insert(user);
    req.extensions_mut().insert(mcp::server::PersonalCatalog);
    next.run(req).await
}

fn role_matches_resource(role: store::persons::Role, resource: &str) -> bool {
    let client = role == store::persons::Role::Client;
    client == resource.ends_with(CLIENT_PATH)
}

fn bound_resource(
    oauth: &OAuth,
    headers: &HeaderMap,
    path: &str,
) -> Option<(String, Option<views::brand::BrandKey>)> {
    let Some(host) = headers.get(header::HOST) else {
        return (path != LEGACY_PATH).then(|| (format!("{}{path}", oauth.issuer), None));
    };
    let authority = host.to_str().ok()?.parse::<Authority>().ok()?;
    let issuer = url::Url::parse(&oauth.issuer).ok()?;
    let brand = views::brand::admitted_brand_key(authority.host());
    let matching_shared_host = issuer.host_str()?.eq_ignore_ascii_case(authority.host())
        && issuer.port_or_known_default()
            == authority.port_u16().or(match issuer.scheme() {
                "https" => Some(443),
                "http" => Some(80),
                _ => None,
            });
    if matching_shared_host {
        return Some((format!("{}{path}", oauth.issuer), brand));
    }
    let brand = brand?;
    if authority.port_u16().is_some_and(|port| port != 443) {
        return None;
    }
    let host = authority.host().to_ascii_lowercase();
    Some((format!("https://{host}{path}"), Some(brand)))
}

pub(crate) async fn client_metadata(State(oauth): State<OAuth>, headers: HeaderMap) -> Response {
    let Some((resource, _)) = bound_resource(&oauth, &headers, CLIENT_PATH) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Json(json!({
        "resource": resource,
        "authorization_servers": [resource.trim_end_matches(CLIENT_PATH)],
        "bearer_methods_supported": ["header"],
        "resource_name": "Navigator Client",
        "scopes_supported": [SCOPE]
    }))
    .into_response()
}

pub(crate) async fn firm_endpoint_metadata(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
) -> Response {
    let Some((resource, _)) = bound_resource(&oauth, &headers, FIRM_PATH) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut metadata = oauth.protected_resource(true);
    let issuers = oauth.app.auth.mcp_issuer();
    let local = resource.trim_end_matches(FIRM_PATH);
    metadata["authorization_servers"] = match issuers {
        Some(firm) => json!([firm, local]),
        None => json!([local]),
    };
    metadata["resource"] = json!(resource);
    Json(metadata).into_response()
}

fn resource_challenge(oauth: &OAuth, request: &Request) -> axum::http::HeaderValue {
    let path = request
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| request.uri().path(), |uri| uri.0.path());
    bound_resource(oauth, request.headers(), path)
        .and_then(|(resource, _)| {
            let origin = resource.strip_suffix(path)?;
            axum::http::HeaderValue::from_str(&format!(
                "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource{path}\""
            ))
            .ok()
        })
        .unwrap_or_else(|| axum::http::HeaderValue::from_static("Bearer"))
}

/// The Firm endpoint advertises its resource metadata on every missing or refused bearer.
pub(crate) async fn require_bearer(
    State(oauth): State<OAuth>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() != axum::http::Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let challenge = resource_challenge(&oauth, &request);
    let mut response = if request.headers().contains_key(header::AUTHORIZATION) {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    };
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge);
    }
    response
}

pub(crate) async fn firm_metadata(State(oauth): State<OAuth>, headers: HeaderMap) -> Response {
    let Some((resource, _)) = bound_resource(&oauth, &headers, LEGACY_PATH) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut metadata = oauth.protected_resource(true);
    metadata["resource"] = json!(resource);
    Json(metadata).into_response()
}

pub(crate) async fn connector_discovery(
    State(oauth): State<OAuth>,
    request: Request,
    next: Next,
) -> Response {
    let challenge = resource_challenge(&oauth, &request);
    let mut response = if request.method() != axum::http::Method::POST
        || request.headers().contains_key(header::AUTHORIZATION)
    {
        next.run(request).await
    } else {
        let Ok(bytes) = axum::body::to_bytes(request.into_body(), 65_536).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        let Ok(body) = std::str::from_utf8(&bytes) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        mcp::server::public_discovery(body).into_response()
    };
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge);
    }
    response
}

async fn attach_firm_access(
    o: &OAuth,
    req: &mut Request,
    access: crate::auth::FirmAccessToken,
    brand: Option<views::brand::BrandKey>,
) -> Result<(), Response> {
    use store::firms::FirmMembership;
    let db = &o.app.application_store;
    let person = store::persons::admitted_oidc_person(db, &access.sub)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?
        .ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
    let firm = access.custom.firm_id;
    let member = store::firms::membership_for_person(db, person.id, firm)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?
        .ok_or_else(|| StatusCode::FORBIDDEN.into_response())?;
    if !person.role.is_lawyer_tier()
        || member.membership == FirmMembership::Clerk
        || (access.admin()
            && (!person.role.is_admin_tier() || member.membership != FirmMembership::Admin))
    {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    // `firm_access` admits no bearer issued after now, so this cannot saturate.
    let issued = access.iat.saturating_mul(1_000_000);
    if !store::persons::session_is_current(db, person.id, person.role, issued)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?
    {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    }
    if let Some(brand) = brand {
        let host_firm = store::firms::firm_id_for_brand_key(db, brand.as_str())
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
        if host_firm != Some(firm) {
            let brands = store::firms::brand_keys_for_firm(db, firm)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
            let staging = url::Url::parse(&o.issuer)
                .ok()
                .and_then(|issuer| issuer.host_str().map(views::brand::is_staging_host))
                .unwrap_or_default();
            let mut hosts: Vec<_> = views::brand::BrandKey::ALL
                .iter()
                .copied()
                .filter(|key| key.is_live() && brands.iter().any(|brand| brand == key.as_str()))
                .map(|key| format!("https://{}{FIRM_PATH}", key.environment_host(staging)))
                .collect();
            hosts.dedup();
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error":"use_firm_connector_host","connector_urls":hosts
                })),
            )
                .into_response());
        }
    }
    let mut user = SessionData::fresh(&access.sub, person.role);
    user.authenticated_at_micros = issued;
    user.person_id = Some(person.id);
    user.email = Some(person.email.clone());
    user.exp = access.exp;
    let mut principal = mcp::Principal::new(person.email.clone());
    principal.person_id = Some(person.id);
    principal.firm_id = Some(firm);
    req.extensions_mut().insert(principal);
    req.extensions_mut().insert(crate::auth::AuthClaims {
        sub: access.sub,
        role: person.role,
        exp: access.exp,
    });
    req.extensions_mut().insert(user);
    Ok(())
}

#[cfg(test)]
mod door_tests {
    use axum::body::{to_bytes, Body};
    use axum::http::Method;
    use axum::routing::any;
    use tower::ServiceExt;
    use tower_cookies::CookieManagerLayer;

    use super::*;

    const ISSUER: &str = "https://www.example.test";
    const HOST: &str = "www.example.test";

    /// The connector's authorization server over a deployment with no reachable store.
    async fn oauth() -> OAuth {
        let app = crate::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        OAuth::new(&app, ISSUER)
    }

    fn authorize_uri(resource: &str) -> String {
        let challenge = URL_SAFE_NO_PAD.encode([7_u8; 32]);
        let url = reqwest::Url::parse_with_params(
            "https://localhost/auth/mcp/authorize",
            [
                ("client_id", CLIENT),
                ("redirect_uri", REDIRECT),
                ("resource", resource),
                ("response_type", "code"),
                ("code_challenge_method", "S256"),
                ("code_challenge", challenge.as_str()),
                ("state", "synthetic-state"),
            ],
        )
        .unwrap();
        format!("/auth/mcp/authorize?{}", url.query().unwrap())
    }

    fn form(method: Method, uri: &str, body: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    fn exchange_form(grant_type: &str) -> String {
        let verifier = "v".repeat(43);
        reqwest::Url::parse_with_params(
            "https://localhost/",
            [
                ("client_id", CLIENT),
                ("redirect_uri", REDIRECT),
                ("grant_type", grant_type),
                ("resource", "https://www.example.test/app/mcp"),
                ("code", "synthetic-code"),
                ("code_verifier", verifier.as_str()),
            ],
        )
        .unwrap()
        .query()
        .unwrap()
        .to_owned()
    }

    #[tokio::test]
    async fn the_authorization_door_refuses_a_malformed_or_signed_out_request() {
        let o = oauth().await;
        let app = o.routes().layer(CookieManagerLayer::new());
        let send = |request: Request| app.clone().oneshot(request);
        let valid = authorize_uri(&o.resource);
        let foreign = authorize_uri("https://other.example.test/app/mcp");

        let malformed = send(form(Method::GET, &foreign, "")).await.unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        let signed_out = send(form(Method::GET, &valid, "")).await.unwrap();
        assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
        let login = signed_out.headers()[header::LOCATION].to_str().unwrap();
        assert!(login.starts_with("/auth/login?return_to="), "{login}");

        let malformed = send(form(Method::POST, &foreign, "csrf=synthetic"))
            .await
            .unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        let signed_out = send(form(Method::POST, &valid, "csrf=synthetic"))
            .await
            .unwrap();
        assert_eq!(signed_out.status(), StatusCode::UNAUTHORIZED);

        let wrong_grant = send(form(
            Method::POST,
            "/auth/mcp/token",
            &exchange_form("refresh_token"),
        ))
        .await
        .unwrap();
        assert_eq!(wrong_grant.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(wrong_grant.into_body(), 1024).await.unwrap();
        assert_eq!(body, r#"{"error":"invalid_grant"}"#);
        let unreachable = send(form(
            Method::POST,
            "/auth/mcp/token",
            &exchange_form("authorization_code"),
        ))
        .await
        .unwrap();
        assert_eq!(unreachable.status(), StatusCode::SERVICE_UNAVAILABLE);

        let advertised = o.protected_resource(false);
        assert_eq!(advertised["scopes_supported"], json!([SCOPE]));
        assert_eq!(advertised["authorization_servers"], json!([ISSUER]));
    }

    #[tokio::test]
    async fn a_connector_bearer_is_checked_before_the_request_continues() {
        let o = oauth().await;
        let app = Router::new()
            .route(
                "/app/mcp",
                any(|request: Request| async move {
                    if request.extensions().get::<SessionData>().is_some() {
                        "signed in"
                    } else {
                        "anonymous"
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                o.clone(),
                authenticate,
            ));
        let send = |host: Option<&str>, bearer: Option<String>| {
            let mut request = Request::builder().uri("/app/mcp");
            if let Some(host) = host {
                request = request.header(header::HOST, host);
            }
            if let Some(bearer) = bearer {
                request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
            }
            app.clone().oneshot(request.body(Body::empty()).unwrap())
        };
        let signed = |exp: i64| {
            let token = Token {
                scope: SCOPE.into(),
                project: None,
                connection: None,
                aud: o.resource.clone(),
                person: Uuid::new_v4(),
                authenticated_at_micros: 0,
                exp,
            };
            let bytes = serde_json::to_vec(&token).unwrap();
            format!("{PREFIX}{}", o.app.sessions.encode_signed_bytes(&bytes))
        };

        let anonymous = send(Some(HOST), None).await.unwrap();
        assert_eq!(anonymous.status(), StatusCode::OK);
        let forged = send(Some(HOST), Some(format!("{PREFIX}forged")))
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);
        let expired = send(Some(HOST), Some(signed(now_unix_secs() - 1)))
            .await
            .unwrap();
        assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
        let unreachable = send(Some(HOST), Some(signed(now_unix_secs() + 60)))
            .await
            .unwrap();
        assert_eq!(unreachable.status(), StatusCode::SERVICE_UNAVAILABLE);

        // A bearer this deployment did not mint signs nobody in, on any host.
        let brand = views::brand::BrandKey::ALL[0].canonical_host();
        let other_port = format!("{brand}:8443");
        for host in [
            Some(HOST),
            Some(brand),
            Some(other_port.as_str()),
            Some("unknown.example.org"),
            None,
        ] {
            let response = send(host, Some("synthetic-firm-bearer".into()))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{host:?}");
            let body = to_bytes(response.into_body(), 64).await.unwrap();
            assert_eq!(body, "anonymous", "{host:?}");
        }
    }

    #[tokio::test]
    async fn discovery_names_the_resource_for_the_host_it_was_asked_on() {
        let o = oauth().await;
        let metadata = Router::new()
            .route("/metadata", get(firm_metadata))
            .with_state(o.clone());
        let read = |host: Option<&str>| {
            let mut request = Request::builder().uri("/metadata");
            if let Some(host) = host {
                request = request.header(header::HOST, host);
            }
            metadata
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
        };
        let named = read(Some(HOST)).await.unwrap();
        assert_eq!(named.status(), StatusCode::OK);
        let body = to_bytes(named.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["resource"], "https://www.example.test/mcp");
        for host in [Some("unknown.example.org"), None] {
            assert_eq!(read(host).await.unwrap().status(), StatusCode::NOT_FOUND);
        }

        let connector = Router::new()
            .route("/mcp", any(|| async { StatusCode::UNAUTHORIZED }))
            .layer(axum::middleware::from_fn_with_state(o, connector_discovery));
        let send = |method: Method, host: Option<&str>, authorized: bool, body: Vec<u8>| {
            let mut request = Request::builder().method(method).uri("/mcp");
            if let Some(host) = host {
                request = request.header(header::HOST, host);
            }
            if authorized {
                request = request.header(header::AUTHORIZATION, "Bearer synthetic");
            }
            connector
                .clone()
                .oneshot(request.body(Body::from(body)).unwrap())
        };
        let challenged = send(Method::GET, Some(HOST), false, Vec::new())
            .await
            .unwrap();
        assert_eq!(challenged.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            challenged.headers()[header::WWW_AUTHENTICATE],
            "Bearer resource_metadata=\"https://www.example.test/.well-known/oauth-protected-resource/mcp\""
        );
        let unnamed = send(Method::POST, None, true, Vec::new()).await.unwrap();
        assert_eq!(unnamed.headers()[header::WWW_AUTHENTICATE], "Bearer");

        let initialize = br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_vec();
        let public = send(Method::POST, Some(HOST), false, initialize)
            .await
            .unwrap();
        assert_eq!(public.status(), StatusCode::OK);
        let unreadable = send(Method::POST, Some(HOST), false, vec![0xff, 0xfe])
            .await
            .unwrap();
        assert_eq!(unreadable.status(), StatusCode::BAD_REQUEST);
        let oversized = send(Method::POST, Some(HOST), false, vec![b' '; 65_537])
            .await
            .unwrap();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    const CONNECTOR: &str = "example-connector";
    const IDENTITY: &str = "https://id.example.test";

    fn firm_bearer(subject: &str, firm: Uuid, scope: &str, resource: &str) -> String {
        let now = now_unix_secs();
        crate::test_support::sign_rs256_claims(
            crate::test_support::TEST_OIDC_KID,
            &json!({
                "sub": subject, "iss": IDENTITY, "aud": resource, "typ": "Bearer",
                "azp": CONNECTOR, "scope": scope, "iat": now - 5, "nbf": now - 5,
                "exp": now + 300, "custom": {"firm_id": firm},
            }),
        )
    }

    /// The authorization server over a deployment whose identity provider registers a Firm connector.
    async fn firm_oauth(db: store::application_store::ApplicationStore) -> OAuth {
        let mut state = crate::test_support::app_state(db).await;
        let keys = crate::auth::JwksDocument {
            keys: vec![crate::test_support::test_oidc_jwks_rsa()],
        };
        state.auth = crate::auth::AuthConfig::from_jwks_document(
            false,
            &keys,
            Some("navigator"),
            Some(IDENTITY),
        )
        .unwrap()
        .with_firm_client(Some(CONNECTOR));
        OAuth::new(&state, ISSUER)
    }

    #[tokio::test]
    async fn a_firm_bearer_signs_in_only_a_member_on_the_firm_s_own_host() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "connector-one").await;
            let (other_firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "connector-two").await;
            let subject = format!("synthetic-subject-{}", Uuid::new_v4());
            store::persons::link_oidc_subject(&db, admin, &subject)
                .await
                .unwrap();
            let o = firm_oauth(db).await;
            let preferred = o.protected_resource(true);
            assert_eq!(
                preferred["authorization_servers"],
                json!([IDENTITY, ISSUER])
            );
            let listed = o.protected_resource(false);
            assert_eq!(listed["authorization_servers"], json!([ISSUER, IDENTITY]));

            let app = Router::new()
                .route(
                    "/app/mcp",
                    any(|request: Request| async move {
                        request
                            .extensions()
                            .get::<mcp::Principal>()
                            .and_then(|principal| principal.firm_id)
                            .map_or_else(|| "anonymous".to_owned(), |firm| firm.to_string())
                    }),
                )
                .layer(axum::middleware::from_fn_with_state(
                    o.clone(),
                    authenticate,
                ));
            let send = |host: &str, bearer: String| {
                let request = Request::builder()
                    .uri("/app/mcp")
                    .header(header::HOST, host)
                    .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap();
                app.clone().oneshot(request)
            };
            let shared = o.resource.as_str();

            let member = send(HOST, firm_bearer(&subject, firm, "navigator:admin", shared))
                .await
                .unwrap();
            assert_eq!(member.status(), StatusCode::OK);
            let body = to_bytes(member.into_body(), 64).await.unwrap();
            assert_eq!(body, firm.to_string());

            let stranger = send(
                HOST,
                firm_bearer(
                    "synthetic-unknown-subject",
                    firm,
                    "navigator:lawyer",
                    shared,
                ),
            )
            .await
            .unwrap();
            assert_eq!(stranger.status(), StatusCode::UNAUTHORIZED);
            let outsider = send(
                HOST,
                firm_bearer(&subject, other_firm, "navigator:lawyer", shared),
            )
            .await
            .unwrap();
            assert_eq!(outsider.status(), StatusCode::FORBIDDEN);

            // A bearer without a Firm scope, or minted for another resource, signs nobody in.
            for bearer in [
                firm_bearer(&subject, firm, "openid", shared),
                firm_bearer(
                    &subject,
                    firm,
                    "navigator:lawyer",
                    "https://other.example.test/mcp",
                ),
            ] {
                let response = send(HOST, bearer).await.unwrap();
                let body = to_bytes(response.into_body(), 64).await.unwrap();
                assert_eq!(body, "anonymous");
            }

            let brand = views::brand::BrandKey::LIVE[0].canonical_host();
            let elsewhere = send(
                brand,
                firm_bearer(
                    &subject,
                    firm,
                    "navigator:lawyer",
                    &format!("https://{brand}/app/mcp"),
                ),
            )
            .await
            .unwrap();
            assert_eq!(elsewhere.status(), StatusCode::FORBIDDEN);
            let body = to_bytes(elsewhere.into_body(), 1024).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"], "use_firm_connector_host");
        })
        .await;
    }

    /// A Firm bearer signs in on the Firm's own brand host, and every record
    /// the door cannot read asks for a retry.
    #[tokio::test]
    async fn a_firm_bearer_reports_every_unreadable_record() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let owned = views::brand::BrandKey::LIVE[0];
            let foreign = views::brand::BrandKey::LIVE[1];
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "connector-read").await;
            for attach in [
                "UPDATE brand SET firm_id=$1 WHERE brand_key=$2",
                "UPDATE firm_brand SET firm_id=$1 WHERE brand_key=$2",
            ] {
                sqlx::query(attach)
                    .bind(firm)
                    .bind(owned.as_str())
                    .execute(pg.pool())
                    .await
                    .unwrap();
            }
            let subject = format!("synthetic-subject-{}", Uuid::new_v4());
            store::persons::link_oidc_subject(&db, admin, &subject)
                .await
                .unwrap();
            for (brand, answer) in [(owned, StatusCode::OK), (foreign, StatusCode::FORBIDDEN)] {
                let host = brand.canonical_host();
                let resource = format!("https://{host}{FIRM_PATH}");
                let bearer = firm_bearer(&subject, firm, "navigator:lawyer", &resource);
                let send = |db: store::application_store::ApplicationStore| {
                    let request = Request::builder()
                        .uri(FIRM_PATH)
                        .header(header::HOST, host)
                        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                        .body(Body::empty())
                        .unwrap();
                    async move {
                        let door: axum::routing::MethodRouter = any(|| async { "reached" }).layer(
                            axum::middleware::from_fn_with_state(
                                firm_oauth(db).await,
                                authenticate,
                            ),
                        );
                        door.oneshot(request).await.unwrap().status()
                    }
                };
                assert_eq!(send(db.clone()).await, answer, "{host}");
                let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                    let answer = send(db);
                    Box::pin(async move { answer.await == StatusCode::SERVICE_UNAVAILABLE })
                })
                .await;
                assert_eq!(unreported, [""; 0], "{host}");
            }
        })
        .await;
    }

    fn cookie_form(method: Method, uri: &str, body: &str, token: &str) -> Request {
        let mut request = form(method, uri, body);
        request.headers_mut().insert(
            header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={token}").parse().unwrap(),
        );
        request
    }

    async fn codes(pg: &store::postgres::PostgresDb) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM mcp_authorization_code")
            .fetch_one(pg.pool())
            .await
            .unwrap()
    }

    /// Consent belongs to one lens: a firm session cannot grant the client
    /// connector, and a store that stops answering issues no page and no code.
    #[tokio::test]
    async fn consent_refuses_the_other_lens_and_reports_an_unreadable_store() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (_, lawyer) = store::test_support::seed_firm_with_new_brand(&db, "lens").await;
            let app = crate::test_support::app_state(db).await;
            let mut session = SessionData::fresh("synthetic", store::persons::Role::Admin);
            session.person_id = Some(lawyer);
            let token = app.sessions.encode(&session);
            let send = |app: &AppState, method: Method, path: &str| {
                let o = OAuth::new(app, ISSUER);
                let uri = authorize_uri(&format!("{ISSUER}{path}"));
                let body = format!("csrf={}", session.csrf_token);
                let request = cookie_form(method, &uri, &body, &token);
                o.routes().layer(CookieManagerLayer::new()).oneshot(request)
            };
            for method in [Method::GET, Method::POST] {
                let other = send(&app, method, CLIENT_PATH).await.unwrap();
                assert_eq!(other.status(), StatusCode::FORBIDDEN);
            }
            for method in [Method::GET, Method::POST] {
                let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                    let app = AppState {
                        application_store: db,
                        ..app.clone()
                    };
                    let answer = send(&app, method.clone(), FIRM_PATH);
                    Box::pin(async move { answer.await.unwrap().status() != StatusCode::OK })
                })
                .await;
                assert_eq!(unreported, [""; 0], "{method}");
            }
            assert_eq!(codes(&pg).await, 1);
        })
        .await;
    }

    /// Discovery documents exist only for a host this deployment answers on.
    #[tokio::test]
    async fn every_discovery_document_is_absent_on_an_unknown_host() {
        let o = oauth().await;
        let documents = o
            .routes()
            .merge(
                Router::new()
                    .route("/client", get(client_metadata))
                    .route("/firm", get(firm_endpoint_metadata))
                    .with_state(o),
            )
            .layer(CookieManagerLayer::new());
        for path in [
            "/.well-known/oauth-authorization-server",
            "/client",
            "/firm",
        ] {
            for (host, expected) in [
                (HOST, StatusCode::OK),
                ("unknown.example.org", StatusCode::NOT_FOUND),
            ] {
                let request = Request::builder()
                    .uri(path)
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap();
                let answer = documents.clone().oneshot(request).await.unwrap();
                assert_eq!(answer.status(), expected, "{host}{path}");
            }
        }
    }

    /// A signed-in lawyer grants ChatGPT only what they may reach: access an
    /// administrator withdrew, or a Project they are not on, issues no code.
    #[tokio::test]
    async fn consent_issues_no_code_without_access_to_navigator_and_the_project() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (_, lawyer) = store::test_support::seed_firm_with_new_brand(&db, "consent").await;
            let app = crate::test_support::app_state(db).await;
            let o = OAuth::new(&app, ISSUER);
            let routes = o.routes().layer(CookieManagerLayer::new());
            let mut session = SessionData::fresh("synthetic", store::persons::Role::Admin);
            session.person_id = Some(lawyer);
            let token = o.app.sessions.encode(&session);
            let csrf = session.csrf_token.clone();
            let uri = authorize_uri(&o.resource);
            let send = |method: Method, body: String| {
                routes
                    .clone()
                    .oneshot(cookie_form(method, &uri, &body, &token))
            };

            let malformed = send(Method::POST, format!("csrf={csrf}&project=not-a-uuid"));
            assert_eq!(malformed.await.unwrap().status(), StatusCode::BAD_REQUEST);
            let foreign = send(
                Method::POST,
                format!("csrf={csrf}&project={}", Uuid::now_v7()),
            );
            assert_eq!(foreign.await.unwrap().status(), StatusCode::FORBIDDEN);
            let forged = send(Method::POST, "csrf=forged".into());
            assert_eq!(forged.await.unwrap().status(), StatusCode::FORBIDDEN);

            store::mcp_authorization_codes::set_access(lawyer, false)
                .await
                .unwrap();
            let withdrawn = send(Method::GET, String::new()).await.unwrap();
            assert_eq!(withdrawn.status(), StatusCode::FORBIDDEN);
            let page = to_bytes(withdrawn.into_body(), 4096).await.unwrap();
            assert!(String::from_utf8_lossy(&page).contains("request Navigator access"));
            store::mcp_authorization_codes::set_access(lawyer, true)
                .await
                .unwrap();

            store::test_support::hide_table(&pg, "project_list").await;
            let unread = send(Method::GET, String::new()).await.unwrap();
            assert_eq!(unread.status(), StatusCode::SERVICE_UNAVAILABLE);
            let unread = send(
                Method::POST,
                format!("csrf={csrf}&project={}", Uuid::now_v7()),
            );
            assert_eq!(
                unread.await.unwrap().status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            store::test_support::restore_table(&pg, "project_list").await;
            store::test_support::refuse_writes(&pg, "mcp_authorization_code").await;
            let unsaved = send(Method::POST, format!("csrf={csrf}")).await.unwrap();
            assert_eq!(unsaved.status(), StatusCode::SERVICE_UNAVAILABLE);
            store::test_support::accept_writes(&pg, "mcp_authorization_code").await;
            assert_eq!(codes(&pg).await, 0);
        })
        .await;
    }

    /// A connector token ends with the person it names, and a store that
    /// cannot answer asks for a retry instead of admitting the caller.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_connector_token_signs_in_only_a_current_person() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (_, lawyer) = store::test_support::seed_firm_with_new_brand(&db, "token").await;
            let app = crate::test_support::app_state(db).await;
            let o = OAuth::new(&app, ISSUER);
            let door = Router::new()
                .route(
                    "/app/mcp",
                    any(|request: Request| async move {
                        request
                            .extensions()
                            .get::<SessionData>()
                            .and_then(|session| session.person_id)
                            .map(|person| person.to_string())
                            .unwrap_or_default()
                    }),
                )
                .layer(axum::middleware::from_fn_with_state(
                    o.clone(),
                    authenticate,
                ));
            let send = |person: Uuid, issued: i64| {
                let token = Token {
                    scope: SCOPE.into(),
                    project: None,
                    connection: None,
                    aud: o.resource.clone(),
                    person,
                    authenticated_at_micros: issued,
                    exp: now_unix_secs() + 60,
                };
                let bytes = serde_json::to_vec(&token).unwrap();
                let bearer = o.app.sessions.encode_signed_bytes(&bytes);
                let request = Request::builder()
                    .uri("/app/mcp")
                    .header(header::HOST, HOST)
                    .header(header::AUTHORIZATION, format!("Bearer {PREFIX}{bearer}"))
                    .body(Body::empty())
                    .unwrap();
                door.clone().oneshot(request)
            };
            let now = now_unix_secs() * 1_000_000;
            let current = send(lawyer, now).await.unwrap();
            assert_eq!(current.status(), StatusCode::OK);
            let body = to_bytes(current.into_body(), 64).await.unwrap();
            assert_eq!(body, lawyer.to_string());
            let removed = send(Uuid::now_v7(), now).await.unwrap();
            assert_eq!(removed.status(), StatusCode::UNAUTHORIZED);
            let unreadable = send(lawyer, i64::MAX).await.unwrap();
            assert_eq!(unreadable.status(), StatusCode::SERVICE_UNAVAILABLE);

            // Each path names its own resource, whether or not a router stands in front.
            let at = |path: &str, host: &str, bearer: String| {
                let door: axum::routing::MethodRouter = any(|| async { "reached" }).layer(
                    axum::middleware::from_fn_with_state(o.clone(), authenticate),
                );
                let request = Request::builder()
                    .uri(path)
                    .header(header::HOST, host)
                    .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap();
                async move { door.oneshot(request).await.unwrap().status() }
            };
            let minted = |aud: String| {
                let token = Token {
                    scope: SCOPE.into(),
                    project: None,
                    connection: None,
                    aud,
                    person: lawyer,
                    authenticated_at_micros: now,
                    exp: now_unix_secs() + 60,
                };
                let bytes = serde_json::to_vec(&token).unwrap();
                format!("{PREFIX}{}", o.app.sessions.encode_signed_bytes(&bytes))
            };
            let client = format!("{ISSUER}{CLIENT_PATH}");
            for (path, host, bearer, expected) in [
                (
                    "/app/api/mcp/rpc",
                    HOST,
                    minted(o.resource.clone()),
                    StatusCode::OK,
                ),
                (CLIENT_PATH, HOST, minted(client), StatusCode::FORBIDDEN),
                (CLIENT_PATH, HOST, "first-party".into(), StatusCode::OK),
                (
                    FIRM_PATH,
                    "unknown.example.org",
                    minted(o.resource.clone()),
                    StatusCode::UNAUTHORIZED,
                ),
            ] {
                assert_eq!(at(path, host, bearer).await, expected, "{host}{path}");
            }
            sqlx::query("UPDATE person SET sessions_revoked_at=now() WHERE id=$1")
                .bind(lawyer)
                .execute(pg.pool())
                .await
                .unwrap();
            let revoked = send(lawyer, now - 60_000_000).await.unwrap();
            assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
        })
        .await;
    }

    /// Firm access follows the current membership and role, and an unreadable
    /// authority table is a retry, never an admission.
    #[tokio::test]
    async fn firm_access_ends_with_membership_role_or_session() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "firm-one").await;
            let subject = format!("synthetic-subject-{}", Uuid::new_v4());
            store::persons::link_oidc_subject(&db, admin, &subject)
                .await
                .unwrap();
            let o = firm_oauth(db).await;
            let door = Router::new()
                .route("/app/mcp", any(|| async { "reached" }))
                .layer(axum::middleware::from_fn_with_state(
                    o.clone(),
                    authenticate,
                ));
            let status = |scope: &str| {
                let request = Request::builder()
                    .uri("/app/mcp")
                    .header(header::HOST, HOST)
                    .header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", firm_bearer(&subject, firm, scope, &o.resource)),
                    )
                    .body(Body::empty())
                    .unwrap();
                let door = door.clone();
                async move { door.oneshot(request).await.unwrap().status() }
            };
            assert_eq!(status("navigator:admin").await, StatusCode::OK);
            for table in ["person", "person_firm_role"] {
                store::test_support::hide_table(&pg, table).await;
                let refused = status("navigator:admin").await;
                store::test_support::restore_table(&pg, table).await;
                assert_eq!(refused, StatusCode::SERVICE_UNAVAILABLE);
            }
            sqlx::query("UPDATE person SET sessions_revoked_at=now() WHERE id=$1")
                .bind(admin)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(status("navigator:lawyer").await, StatusCode::UNAUTHORIZED);
            // A role change revokes sessions too, so the revocation is lifted last.
            for change in [
                "UPDATE person SET role='lawyer' WHERE id=$1",
                "UPDATE person SET sessions_revoked_at=NULL WHERE id=$1",
            ] {
                sqlx::query(change)
                    .bind(admin)
                    .execute(pg.pool())
                    .await
                    .unwrap();
            }
            assert_eq!(status("navigator:lawyer").await, StatusCode::OK);
            assert_eq!(status("navigator:admin").await, StatusCode::FORBIDDEN);
        })
        .await;
    }
}

#[cfg(test)]
mod grant_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use store::test_support::{hide_table, refuse_writes, restore_table};
    use tower::ServiceExt as _;

    const HOST: &str = "https://app.example.test";
    const VERIFIER: &str = "synthetic-verifier-synthetic-verifier-synthetic";

    async fn oauth(db: store::application_store::ApplicationStore) -> OAuth {
        OAuth::new(&crate::test_support::app_state(db).await, HOST)
    }

    fn query() -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", CLIENT),
                ("redirect_uri", REDIRECT),
                ("resource", &format!("{HOST}/app/mcp")),
                ("response_type", "code"),
                ("code_challenge_method", "S256"),
                ("code_challenge", &crate::oauth::pkce_challenge(VERIFIER)),
                ("state", "synthetic-state"),
            ])
            .finish()
    }

    async fn send(
        oauth: &OAuth,
        user: Option<&SessionData>,
        path: &str,
        form: Option<String>,
    ) -> (StatusCode, String) {
        let mut request = match form {
            Some(_) => Request::post(path),
            None => Request::get(path),
        }
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(user) = user {
            let session = oauth.app.sessions.encode(user);
            request = request.header(header::COOKIE, format!("{SESSION_COOKIE_NAME}={session}"));
        }
        let response = oauth
            .routes()
            .layer(tower_cookies::CookieManagerLayer::new())
            .oneshot(request.body(Body::from(form.unwrap_or_default())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 65_536).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    fn exchange_form(code: &str) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", CLIENT),
                ("redirect_uri", REDIRECT),
                ("grant_type", "authorization_code"),
                ("resource", &format!("{HOST}/app/mcp")),
                ("code", code),
                ("code_verifier", VERIFIER),
            ])
            .finish()
    }

    /// Only an admitted person's own browser session grants access.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One grant walked through each refusal to its token.
    async fn a_connection_needs_the_admitted_browser_session() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, mut user) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Granted matter",
                "grant-lawyer@example.test",
            )
            .await;
            user.source = SessionSource::Browser;
            let person = user.person_id.unwrap();
            let oauth = oauth(db.clone()).await;
            let page = format!("/auth/mcp/authorize?{}", query());
            let invalid = page.replace("S256", "plain");
            let form =
                |decision: &str| Some(format!("csrf={}&decision={decision}", user.csrf_token));
            let ask = |user: Option<&SessionData>, path: &str, form: Option<String>| {
                let (oauth, user, path) = (oauth.clone(), user.cloned(), path.to_string());
                async move { send(&oauth, user.as_ref(), &path, form).await }
            };
            let me = Some(&user);

            for refused in [
                ask(me, &invalid, None).await,
                ask(me, &invalid, form("allow")).await,
            ] {
                assert_eq!(refused.0, StatusCode::BAD_REQUEST);
            }
            assert_eq!(ask(None, &page, None).await.0, StatusCode::SEE_OTHER);
            let signed_out = ask(None, &page, form("allow")).await;
            assert_eq!(signed_out.0, StatusCode::UNAUTHORIZED);
            let forged = ask(me, &page, Some("csrf=forged".into())).await;
            assert_eq!(forged.0, StatusCode::FORBIDDEN);
            let injected = Some(format!("csrf={}&project={}", user.csrf_token, project.id));
            assert_eq!(
                ask(me, &page, injected).await.0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
            let cancelled = ask(me, &page, form("cancel")).await;
            assert!(cancelled.1.contains("access_denied") && !cancelled.1.contains("code="));

            store::mcp_authorization_codes::set_access(person, false)
                .await
                .unwrap();
            assert_eq!(ask(me, &page, None).await.0, StatusCode::FORBIDDEN);
            let withdrawn = ask(me, &page, form("allow")).await;
            assert_eq!(withdrawn.0, StatusCode::FORBIDDEN);
            store::mcp_authorization_codes::set_access(person, true)
                .await
                .unwrap();

            let shown = ask(me, &page, None).await;
            assert_eq!(shown.0, StatusCode::OK);
            hide_table(&pg, "project_list").await;
            let unread = ask(me, &page, None).await.0;
            let connected = ask(me, &page, form("allow")).await.0;
            restore_table(&pg, "project_list").await;
            assert_eq!(unread, StatusCode::OK);
            assert_eq!(connected, StatusCode::OK);
            assert!(!shown.1.contains(&project.name));
            refuse_writes(&pg, "mcp_authorization_code").await;
            let unsaved = ask(me, &page, form("allow")).await;
            store::test_support::accept_writes(&pg, "mcp_authorization_code").await;
            assert_eq!(unsaved.0, StatusCode::SERVICE_UNAVAILABLE);

            let granted = ask(me, &page, form("allow")).await;
            assert_eq!(granted.0, StatusCode::OK);
            let code = granted.1.split("code=").nth(1).unwrap();
            let code = code.split(['&', '"']).next().unwrap().to_string();

            hide_table(&pg, "mcp_authorization_code").await;
            let unread = ask(None, "/auth/mcp/token", Some(exchange_form(&code))).await;
            restore_table(&pg, "mcp_authorization_code").await;
            assert_eq!(unread.0, StatusCode::SERVICE_UNAVAILABLE);
            let wrong = Some(exchange_form(&code).replace(CLIENT, "another-client"));
            for refused in [
                ask(None, "/auth/mcp/token", wrong).await,
                ask(None, "/auth/mcp/token", Some(exchange_form("synthetic"))).await,
            ] {
                assert_eq!(refused.0, StatusCode::BAD_REQUEST);
            }
            let exchanged = ask(None, "/auth/mcp/token", Some(exchange_form(&code))).await;
            assert!(exchanged.0 == StatusCode::OK && exchanged.1.contains(PREFIX));
            let replayed = ask(None, "/auth/mcp/token", Some(exchange_form(&code))).await;
            assert_eq!(replayed.0, StatusCode::BAD_REQUEST);
        })
        .await;
    }

    /// The connector's resource follows the host it was reached on: the shared
    /// host, a Brand's own host on the standard port, and nothing else.
    #[tokio::test]
    async fn a_resource_is_named_only_for_the_shared_host_or_a_brands_own() {
        let db = store::application_store::ApplicationStore::uninitialized();
        let mut oauth = oauth(db).await;
        let named = |oauth: &OAuth, host: Option<&str>, root| {
            let mut headers = HeaderMap::new();
            if let Some(host) = host {
                headers.insert(header::HOST, host.parse().unwrap());
            }
            bound_resource(oauth, &headers, if root { LEGACY_PATH } else { FIRM_PATH })
                .map(|(resource, _)| resource)
        };
        let shared = Some(format!("{HOST}/mcp"));
        assert_eq!(named(&oauth, Some("app.example.test:8443"), true), None);
        assert_eq!(named(&oauth, Some("APP.example.test:443"), true), shared);
        assert_eq!(named(&oauth, Some("other.example.test"), true), None);
        assert_eq!(named(&oauth, None, true), None);
        assert_eq!(named(&oauth, None, false), Some(format!("{HOST}/app/mcp")));
        oauth.issuer = "http://localhost".into();
        assert_eq!(
            named(&oauth, Some("localhost:80"), true).as_deref(),
            Some("http://localhost/mcp")
        );
        oauth.issuer = "custom://localhost".into();
        assert_eq!(
            named(&oauth, Some("localhost"), true).as_deref(),
            Some("custom://localhost/mcp")
        );
    }
}
