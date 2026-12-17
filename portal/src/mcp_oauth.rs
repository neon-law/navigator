//! Authorization-code flow for ChatGPT using the deployment's ordinary browser login.
use axum::{
    extract::{OriginalUri, Query, Request, State},
    http::{header, uri::Authority, HeaderMap, StatusCode},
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
            resource: format!("{issuer}/app/mcp"),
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

    pub(crate) fn routes(&self) -> Router {
        Router::new()
            .route("/.well-known/oauth-authorization-server", get(metadata))
            .route("/auth/mcp/authorize", get(consent).post(authorize))
            .route("/auth/mcp/token", post(exchange))
            .with_state(self.clone())
            .merge(openai_challenge_router(
                self.app.canonical_host.host(),
                std::env::var("NAVIGATOR_OPENAI_APP_CHALLENGE").ok(),
            ))
    }

    async fn browser(&self, cookies: &Cookies) -> Option<SessionData> {
        let user = self
            .app
            .sessions
            .decode(cookies.get(SESSION_COOKIE_NAME)?.value())?;
        (user.source == SessionSource::Browser
            && user.scope.is_none()
            && store::persons::session_is_current(
                &self.app.application_store,
                user.person_id?,
                user.role,
                user.authenticated_at_micros,
            )
            .await
            .ok()?)
        .then_some(user)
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

async fn metadata(State(o): State<OAuth>) -> Json<serde_json::Value> {
    Json(
        json!({"issuer":o.issuer,"authorization_endpoint":format!("{}/auth/mcp/authorize",o.issuer),
    "token_endpoint":format!("{}/auth/mcp/token",o.issuer),"scopes_supported":[SCOPE],
    "response_types_supported":["code"],"grant_types_supported":["authorization_code"],
    "code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"],
    "authorization_response_iss_parameter_supported":true}),
    )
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
    fn valid(&self, o: &OAuth) -> bool {
        self.client_id == CLIENT
            && self.redirect_uri == REDIRECT
            && self.resource == o.resource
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
    Query(q): Query<Authorization>,
) -> Response {
    if !q.valid(&o) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(user) = o.browser(&cookies).await else {
        let query = reqwest::Url::parse_with_params(
            "https://localhost/auth/login",
            &[("return_to", uri.to_string())],
        )
        .expect("static URL");
        return Redirect::to(&format!(
            "/auth/login?{}",
            query.query().unwrap_or_default()
        ))
        .into_response();
    };
    let Some(id) = user.person_id else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match store::mcp_authorization_codes::allowed(id).await {
        Ok(true)=>{},
        Ok(false)=>return (StatusCode::FORBIDDEN,Html("<p>Contact Neon Law to request Navigator access for ChatGPT.</p><a href='/contact'>Contact Neon Law</a>")).into_response(),
        Err(_)=>return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let Ok(projects) = store::access::formation_projects_for_lawyer(
        &o.app.application_store,
        user.person_id,
        user.role,
        views::brand::brand_key().as_str(),
    )
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let project_choice = if projects.is_empty() {
        String::new()
    } else {
        use std::fmt::Write as _;

        let mut choices = String::from(
            "<label for=project>Add a client Project (optional)</label>\
             <select id=project name=project><option value=''>No client Project</option>",
        );
        for (project, _) in &projects {
            let _ = write!(
                choices,
                "<option value='{}'>{}</option>",
                project.id,
                webapp::html_escape::escape_attr(&project.name)
            );
        }
        choices.push_str("</select>");
        choices
    };
    // Submit to the current URL so the authorization request survives the choice.
    let content = format!(
        include_str!("mcp_consent.html"),
        theme = webapp::components::THEME_STYLESHEET_HREF,
        brand = webapp::brand_style::brand_tokens_href(views::brand::brand_key().as_str()),
        csrf = webapp::html_escape::escape_attr(&user.csrf_token),
        project_choice = project_choice,
    );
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
struct Consent {
    decision: Option<String>,
    project: Option<String>,
    csrf: String,
}

async fn authorize(
    State(o): State<OAuth>,
    cookies: Cookies,
    Query(q): Query<Authorization>,
    Form(form): Form<Consent>,
) -> Response {
    if !q.valid(&o) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(user) = o.browser(&cookies).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(person) = user.person_id else {
        return StatusCode::FORBIDDEN.into_response();
    };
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
                ("iss", &o.issuer),
            ],
        )
        .expect("registered URL");
        return authorization_navigation(&redirect, None);
    }
    let project = match form.project.as_deref().filter(|id| !id.is_empty()) {
        None => None,
        Some(raw) => {
            let Ok(id) = Uuid::parse_str(raw) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let Ok(projects) = store::access::formation_projects_for_lawyer(
                &o.app.application_store,
                Some(person),
                user.role,
                views::brand::brand_key().as_str(),
            )
            .await
            else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            if !projects.iter().any(|(p, _)| p.id == id) {
                return StatusCode::FORBIDDEN.into_response();
            }
            Some(id)
        }
    };
    let code = random_token_32();
    if store::mcp_authorization_codes::issue(
        person,
        user.authenticated_at_micros,
        project,
        &code,
        &o.resource,
        &q.code_challenge,
    )
    .await
    .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    tracing::info!(target:"audit",event="mcp.consent",person_id=%person,project_id=?project,scope=SCOPE);
    let callback = reqwest::Url::parse_with_params(
        REDIRECT,
        [("iss", &o.issuer), ("state", &q.state), ("code", &code)],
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
    aud: String,
    person: Uuid,
    authenticated_at_micros: i64,
    exp: i64,
}

async fn exchange(State(o): State<OAuth>, Form(q): Form<Exchange>) -> Response {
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
        || q.resource != o.resource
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
        aud: o.resource,
        project,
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
    let Some(token) = bearer.strip_prefix(PREFIX) else {
        let root = req
            .extensions()
            .get::<OriginalUri>()
            .is_some_and(|uri| uri.0.path() == "/mcp")
            || req.uri().path() == "/mcp" && req.extensions().get::<OriginalUri>().is_none();
        if let Some((resource, brand)) = firm_resource(&o, req.headers(), root) {
            if let Some(access) = o.app.auth.firm_access(bearer, &resource) {
                if let Err(response) = attach_firm_access(&o, &mut req, access, brand).await {
                    return response;
                }
            }
        }
        return next.run(req).await;
    };
    let Some(token) = o
        .app
        .sessions
        .decode_signed_bytes(token)
        .and_then(|b| serde_json::from_slice::<Token>(&b).ok())
        .filter(|t| t.exp > now_unix_secs() && t.scope == SCOPE && t.aud == o.resource)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let person = match store::persons::find_by_id(&o.app.application_store, token.person).await {
        Ok(Some(p)) => p,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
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

fn firm_resource(
    oauth: &OAuth,
    headers: &HeaderMap,
    root: bool,
) -> Option<(String, Option<views::brand::BrandKey>)> {
    let path = if root { "/mcp" } else { "/app/mcp" };
    let Some(host) = headers.get(header::HOST) else {
        return (!root).then(|| (oauth.resource.clone(), None));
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

pub(crate) async fn firm_metadata(State(oauth): State<OAuth>, headers: HeaderMap) -> Response {
    let Some((resource, _)) = firm_resource(&oauth, &headers, true) else {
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
    let challenge = firm_resource(&oauth, request.headers(), true)
        .and_then(|(resource, _)| resource.strip_suffix("/mcp").map(str::to_owned))
        .and_then(|origin| {
            axum::http::HeaderValue::from_str(&format!(
                "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\""
            ))
            .ok()
        });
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
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            challenge.unwrap_or_else(|| axum::http::HeaderValue::from_static("Bearer")),
        );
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
    let issued = access
        .iat
        .checked_mul(1_000_000)
        .ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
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
                .and_then(|issuer| issuer.host_str().map(|host| host.starts_with("staging.")))
                .unwrap_or_default();
            let hosts: Vec<_> = views::brand::BrandKey::ALL
                .iter()
                .copied()
                .filter(|key| key.is_live() && brands.iter().any(|brand| brand == key.as_str()))
                .flat_map(views::brand::BrandKey::hosts)
                .filter(|host| host.starts_with("staging.") == staging)
                .map(|host| format!("https://{host}/mcp"))
                .collect();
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
