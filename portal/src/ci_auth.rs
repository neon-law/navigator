//! Mint an explicitly scoped CI session from a Forgejo Actions OIDC token.
//!
//! `POST /auth/ci/forgejo/seed-token` and `POST /auth/ci/forgejo/document-token`
//! are the CI counterparts of `/auth/cli/start`. A Project repository's job
//! presents the JWT its trusted Forgejo installation signed; the door verifies
//! it, binds the run to the live Project whose `repository_url` is that
//! repository on the issuing installation, and returns an HMAC-signed
//! [`SessionData`] attributed to that Project's own lawyer DRI. Each door
//! carries an explicit capability: the seed mint can reach its one write
//! endpoint, while the document mint can reach only the metadata reads
//! `navigator project gate --check` uses. The seed door writes only for the
//! deployment-trusted CD workflow on `refs/heads/main`; the gate on a pull
//! request gets a dry-run seed session, and every other run is refused.
//!
//! `POST /auth/ci/e2e-token` is Navigator's own staging E2E exchange: it
//! verifies a GitHub Actions OIDC token from the one configured repository and
//! mints a session for the seeded bot person.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use store::seed::SeedModel;
use views::brand::{admitted_brand_key, held_out_host, BrandKey};

use crate::forgejo_oidc::{repository_matches_issuer, ForgejoOidc, ForgejoRun};
use crate::github_oidc::{GitHubActionsClaims, GitHubOidc};
use crate::session::{
    now_unix_secs, random_token_32, DocumentScope, DriveExportScope, SeedScope, SessionData,
    SessionScope, SessionSource, SessionStore, CI_SESSION_TTL_SECS,
};
use crate::CanonicalHost;

/// Shared state for the CI mint door.
#[derive(Clone)]
pub struct CiAuthState {
    pub sessions: SessionStore,
    pub application_store: store::application_store::ApplicationStore,
    pub github_oidc: GitHubOidc,
    pub forgejo_oidc: ForgejoOidc,
    pub canonical_host: CanonicalHost,
    /// The deployment's E2E bot configuration (`E2eMintConfig::from_env`).
    /// `None` — the default — keeps `POST /auth/ci/e2e-token` inert: it
    /// answers 404, exactly like an unknown route.
    pub e2e: Option<E2eMintConfig>,
}

/// TTL of a minted E2E bot session: one harness run's working set. The
/// staging workflow finishes comfortably inside it, and the session is
/// worthless after it.
pub const E2E_SESSION_TTL_SECS: i64 = 30 * 60;

/// The deployment's `POST /auth/ci/e2e-token` configuration. The door is
/// inert until both halves are configured: the bot identity (by UUID,
/// [`cloud::workspace::NAVIGATOR_E2E_BOT_PERSON_ID`], or email,
/// [`cloud::workspace::NAVIGATOR_E2E_BOT_EMAIL`]) and the exact
/// `owner/name` repository whose Actions runs may mint
/// ([`cloud::workspace::NAVIGATOR_E2E_EXPECTED_REPOSITORY`]). Without the
/// expected repository the server has no trustworthy way to reject a
/// foreign-repository token, so a partial configuration must not half-arm
/// the door.
#[derive(Clone, Debug)]
pub struct E2eMintConfig {
    /// The exact `owner/name` repository an Actions token must name.
    pub expected_repository: String,
    /// The bot person by UUID. Takes precedence over the email form.
    pub bot_person_id: Option<uuid::Uuid>,
    /// The bot person by email, the fallback identity form.
    pub bot_email: Option<String>,
}

impl E2eMintConfig {
    /// Read the configuration from the deployment environment. `None` when
    /// either half is unset or blank.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let expected_repository =
            std::env::var(cloud::workspace::NAVIGATOR_E2E_EXPECTED_REPOSITORY)
                .ok()
                .map(|repo| repo.trim().to_string())
                .filter(|repo| !repo.is_empty())?;
        let bot_person_id = std::env::var(cloud::workspace::NAVIGATOR_E2E_BOT_PERSON_ID)
            .ok()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .and_then(|id| uuid::Uuid::parse_str(&id).ok());
        let bot_email = std::env::var(cloud::workspace::NAVIGATOR_E2E_BOT_EMAIL)
            .ok()
            .map(|email| email.trim().to_lowercase())
            .filter(|email| !email.is_empty());
        if bot_person_id.is_none() && bot_email.is_none() {
            return None;
        }
        Some(Self {
            expected_repository,
            bot_person_id,
            bot_email,
        })
    }
}

#[derive(Debug, Deserialize)]
struct MintRequest {
    token: String,
}

#[derive(Debug, Serialize)]
struct MintResponse {
    token: String,
    api_base_path: &'static str,
    exp: i64,
    project_code: String,
}

pub(crate) const API_BASE_PATH: &str = "/integrations/ci";

/// The public CI origin accepts only a signed bearer carrying an explicit
/// Project capability. Its nested API still enforces the normal authorization.
pub(crate) async fn require_scoped_bearer(
    State(sessions): State<crate::session::SessionStore>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(data) = crate::auth::bearer_token(&request).and_then(|token| sessions.decode(token))
    else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": "ci_bearer_required"})),
        )
            .into_response();
    };
    if data.source != SessionSource::Ci
        || !data.scope.as_ref().is_some_and(|scope| {
            scope.allows_request(request.method().as_str(), request.uri().path())
        })
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "scope_violation"})),
        )
            .into_response();
    }
    next.run(request).await
}

/// Build the `/auth/ci/*` sub-router.
pub fn routes(state: CiAuthState) -> Router {
    Router::new()
        .route("/auth/ci/e2e-token", post(mint_e2e_token))
        .route(
            "/auth/ci/forgejo/document-token",
            post(mint_forgejo_document_token),
        )
        .route("/auth/ci/forgejo/seed-token", post(mint_forgejo_seed_token))
        .route(
            "/auth/ci/forgejo/drive-export-token",
            post(mint_forgejo_drive_export_token),
        )
        .route("/auth/ci/forgejo/audience", post(forgejo_audience))
        .with_state(state)
}

#[derive(Deserialize)]
struct AudienceRequest {
    audience: String,
}

/// Read-only check for the exact audience admitted on this request host.
async fn forgejo_audience(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<AudienceRequest>,
) -> StatusCode {
    forgejo_audience_status(
        &state.forgejo_oidc,
        &state.canonical_host,
        &headers,
        &input.audience,
    )
}

fn forgejo_audience_status(
    oidc: &ForgejoOidc,
    canonical: &CanonicalHost,
    headers: &HeaderMap,
    audience: &str,
) -> StatusCode {
    if oidc.matches_configured_audience(audience).is_none() {
        return StatusCode::NOT_FOUND;
    }
    match forgejo_mint_origin(oidc, canonical, headers) {
        Ok((expected, _)) if expected == audience => StatusCode::NO_CONTENT,
        _ => StatusCode::CONFLICT,
    }
}

#[derive(Debug, Serialize)]
struct E2eMintResponse {
    token: String,
    exp: i64,
}

/// `POST /auth/ci/e2e-token` — the staging E2E harness's exchange. The
/// workflow presents its Actions token and receives a short-lived, Cli-source
/// session for the seeded bot person, so no human pastes a session token
/// into the run's secrets. Unconfigured deployments answer 404, exactly like
/// an unknown route: the door cannot be probed into existence.
async fn mint_e2e_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    let Some(config) = state.e2e.clone() else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "not_found",
                "message": "no E2E bot is configured on this deployment",
            })),
        )
            .into_response();
    };
    match mint_e2e_inner(&state, &config, &headers, &input.token).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// The E2E door binds the run to the deployment-configured repository alone
/// and mints only for push and workflow_dispatch runs on `refs/heads/main`. A
/// pull request's merge ref never mints — the harness runs from `main` alone.
fn authorize_e2e_run(
    claims: &GitHubActionsClaims,
    expected_repository: &str,
) -> Result<(), MintError> {
    let expected_owner = expected_repository
        .split_once('/')
        .map(|(owner, _)| owner)
        .unwrap_or_default();
    let authorized = claims.repository == expected_repository
        && claims.repository_owner == expected_owner
        && claims.git_ref == "refs/heads/main"
        && matches!(claims.event_name.as_str(), "push" | "workflow_dispatch");
    if authorized {
        return Ok(());
    }
    Err(MintError::Forbidden(
        "this GitHub Actions run cannot mint an E2E session: it must be a push or \
         workflow_dispatch on `refs/heads/main` of the configured repository"
            .into(),
    ))
}

/// Resolve the configured bot identity to its row. The door exists to speak
/// for one seeded person; a configuration naming a missing or non-Lawyer row
/// is an operator error the refusal names plainly.
async fn resolve_e2e_bot(
    application_store: &store::application_store::ApplicationStore,
    config: &E2eMintConfig,
) -> Result<store::persons::Person, MintError> {
    let person = if let Some(id) = config.bot_person_id {
        store::persons::find_by_id(application_store, id)
            .await
            .map_err(|error| MintError::Internal(error.to_string()))?
    } else if let Some(email) = &config.bot_email {
        store::persons::find_by_email_ci(application_store, email)
            .await
            .map_err(|error| MintError::Internal(error.to_string()))?
    } else {
        None
    };
    let Some(person) = person else {
        return Err(MintError::Forbidden(
            "the configured E2E bot person does not exist in this deployment".into(),
        ));
    };
    // Least privilege: the bot is a seeded Lawyer and nothing more. An
    // Owner/Admin row named by the configuration would mint sessions with
    // system-wide authority the harness never needs, and a Clerk/Client row
    // could not drive it at all.
    if person.role.is_admin_tier() || !person.role.is_lawyer_tier() {
        return Err(MintError::Forbidden(
            "the configured E2E bot person must be exactly Lawyer-tier".into(),
        ));
    }
    Ok(person)
}

async fn mint_e2e_inner(
    state: &CiAuthState,
    config: &E2eMintConfig,
    headers: &HeaderMap,
    github_token: &str,
) -> Result<E2eMintResponse, MintError> {
    let (audience, _brand) = ci_mint_origin(&state.canonical_host, headers)?;
    let claims = state
        .github_oidc
        .verify(github_token, &audience)
        .await
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    // Decided before the token is spent, so a refused run burns nothing.
    authorize_e2e_run(&claims, &config.expected_repository)?;
    state
        .github_oidc
        .spend_jti(&claims.jti, claims.exp)
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    let bot = resolve_e2e_bot(&state.application_store, config).await?;
    let exp = now_unix_secs() + E2E_SESSION_TTL_SECS;
    // A Cli-source session, deliberately not a new source: the harness's
    // bearer is read by the same validation path as every CLI session, so
    // nothing downstream changes. It carries no CI scope — the bot is a
    // full (Lawyer-tier) principal for the staging harness, bound by the
    // seeded row's single firm membership rather than by a session scope.
    let session = SessionData {
        sub: bot
            .oidc_subject
            .clone()
            .unwrap_or_else(|| bot.id.to_string()),
        email: Some(bot.email.clone()),
        person_id: Some(bot.id),
        exp,
        role: bot.role,
        csrf_token: random_token_32(),
        source: SessionSource::Cli,
        provider: None,
        authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
        email_verified: false,
        scope: None,
    };
    let token = state.sessions.encode(&session);
    tracing::info!(
        target: "audit",
        event = "ci.e2e_token.minted",
        person_id = %bot.id,
        repository = %claims.repository,
        "ci: minted an E2E bot session",
    );
    Ok(E2eMintResponse { token, exp })
}

/// `POST /auth/ci/forgejo/document-token` — Forgejo's separate, deployment-
/// configured document metadata exchange. It cannot mint the seed capability.
async fn mint_forgejo_document_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    match mint_forgejo_inner(&state, &headers, &input.token, CiSessionKind::Document).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /auth/ci/forgejo/seed-token` — the Forgejo half of the seed door.
/// Only the deployment-trusted CD workflow on `refs/heads/main` mints a
/// writing session; the gate on a pull request mints a dry-run-only one.
async fn mint_forgejo_seed_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    match mint_forgejo_inner(&state, &headers, &input.token, CiSessionKind::Seed).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /auth/ci/forgejo/drive-export-token` — lets the CD run on `main`
/// start its own Project's Drive Export. No other run mints it.
async fn mint_forgejo_drive_export_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    match mint_forgejo_inner(&state, &headers, &input.token, CiSessionKind::DriveExport).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

enum MintError {
    Unavailable(&'static str),
    Unauthorized(String),
    Forbidden(String),
    Internal(String),
}

impl IntoResponse for MintError {
    fn into_response(self) -> Response {
        let (status, error, message) = match self {
            Self::Unavailable(message) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                message.to_string(),
            ),
            Self::Unauthorized(message) => (StatusCode::UNAUTHORIZED, "unauthorized", message),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, "forbidden", message),
            Self::Internal(message) => (StatusCode::INTERNAL_SERVER_ERROR, "internal", message),
        };
        (
            status,
            Json(serde_json::json!({ "error": error, "message": message })),
        )
            .into_response()
    }
}

/// The audience a CI token on this request must carry, and the Brand it binds.
///
/// The deployment's own public host is the general origin every Project of the
/// deployment mints through, so it binds no Brand: staging serves every Brand's
/// sample matters on its one host. Any other admitted host is a Brand host and
/// binds the Project to that Brand.
fn ci_mint_origin(
    canonical: &CanonicalHost,
    headers: &HeaderMap,
) -> Result<(String, Option<BrandKey>), MintError> {
    let Some(deployment) = canonical.host() else {
        return Err(MintError::Unavailable(
            "CANONICAL_HOST is required to mint CI tokens",
        ));
    };
    let refused = || MintError::Unauthorized("CI host is not admitted by this deployment".into());
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .ok_or_else(refused)?;
    if host.eq_ignore_ascii_case(deployment) && !held_out_host(host) {
        return Ok((format!("https://{deployment}"), None));
    }
    let brand = admitted_brand_key(host)
        .filter(|_| admitted_brand_key(deployment).is_some())
        .ok_or_else(refused)?;
    let audience = brand.public_home_href_for(Some(&deployment.to_ascii_lowercase()));
    if !audience.eq_ignore_ascii_case(&format!("https://{host}")) {
        return Err(refused());
    }
    Ok((audience, Some(brand)))
}

fn forgejo_mint_origin(
    oidc: &ForgejoOidc,
    canonical: &CanonicalHost,
    headers: &HeaderMap,
) -> Result<(String, Option<BrandKey>), MintError> {
    let (audience, brand) = ci_mint_origin(canonical, headers)?;
    let configured = oidc
        .matches_configured_audience(&audience)
        .ok_or(MintError::Unavailable(
            "Forgejo Actions OIDC trust is not configured",
        ))?;
    // The deployment can explicitly trust its canonical origin and serve its
    // admitted Brand origins. A custom audience still authorizes only the
    // request whose origin exactly matches it.
    let canonical_trusted = canonical.host().is_some_and(|host| {
        oidc.matches_configured_audience(&format!("https://{host}")) == Some(true)
    });
    if !configured && !canonical_trusted {
        return Err(MintError::Unauthorized(
            "Forgejo Actions audience does not match the request origin".into(),
        ));
    }
    Ok((audience, brand))
}

async fn mint_forgejo_inner(
    state: &CiAuthState,
    headers: &HeaderMap,
    token: &str,
    kind: CiSessionKind,
) -> Result<MintResponse, MintError> {
    let (audience, brand) =
        forgejo_mint_origin(&state.forgejo_oidc, &state.canonical_host, headers)?;
    let claims = state
        .forgejo_oidc
        .verify_for_origin(token, &audience)
        .await
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    let run = state
        .forgejo_oidc
        .authorize_run(&claims)
        .map_err(|error| MintError::Forbidden(error.to_string()))?;
    // Decided before the token is spent, so a refused run burns nothing.
    let seed_dry_run_only = match (kind, run) {
        (CiSessionKind::Seed, ForgejoRun::MainCd) => false,
        (CiSessionKind::DriveExport, ForgejoRun::MainGate | ForgejoRun::PullRequest) => {
            return Err(MintError::Forbidden(
                "only the trusted Forgejo CD workflow on main may start a Drive Export".into(),
            ));
        }
        (CiSessionKind::Seed, ForgejoRun::MainGate) => {
            return Err(MintError::Forbidden(
                "only the trusted Forgejo CD workflow on main may write seeds".into(),
            ));
        }
        // A pull request's seed session is dry-run; the other sessions never write seeds.
        (CiSessionKind::Seed, ForgejoRun::PullRequest)
        | (CiSessionKind::Document, _)
        | (CiSessionKind::DriveExport, ForgejoRun::MainCd) => true,
    };
    state
        .forgejo_oidc
        .spend_token(token, claims.exp)
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    let project =
        resolve_forgejo_project(&state.application_store, &claims.iss, &claims.repository).await?;
    if brand.is_some_and(|brand| brand.as_str() != project.brand) {
        return Err(MintError::Forbidden(
            "this Forgejo Actions run's Project does not use the requested Brand".into(),
        ));
    }
    let actor = lawyer_dri_actor(&state.application_store, &project, kind).await?;
    let exp = (now_unix_secs() + CI_SESSION_TTL_SECS).min(claims.exp);
    let session = SessionData {
        sub: actor
            .oidc_subject
            .clone()
            .unwrap_or_else(|| actor.id.to_string()),
        email: Some(actor.email.clone()),
        person_id: Some(actor.id),
        exp,
        role: actor.role,
        csrf_token: random_token_32(),
        source: SessionSource::Ci,
        provider: None,
        authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
        email_verified: false,
        scope: Some(match kind {
            CiSessionKind::Seed => SessionScope::Seed(SeedScope {
                endpoint: crate::api::SEED_ENDPOINT.to_string(),
                models: SeedModel::ALL.to_vec(),
                project_code: project.code.clone(),
                dry_run_only: seed_dry_run_only,
            }),
            CiSessionKind::Document => SessionScope::Document(DocumentScope {
                project_id: project.id,
                project_code: project.code.clone(),
            }),
            CiSessionKind::DriveExport => SessionScope::DriveExport(DriveExportScope {
                project_id: project.id,
                project_code: project.code.clone(),
                commit_sha: claims.sha.to_ascii_lowercase(),
                run_key: format!("{}.{}", claims.run_id, claims.run_attempt),
            }),
        }),
    };
    tracing::info!(
        target: "audit",
        event = match kind {
            CiSessionKind::Seed => "ci.seed_token.minted",
            CiSessionKind::Document => "ci.document_token.minted",
            CiSessionKind::DriveExport => "ci.drive_export_token.minted",
        },
        project_code = %project.code,
        person_id = %actor.id,
        repository = %claims.repository,
        forgejo_run_id = %claims.run_id,
        dry_run_only = seed_dry_run_only,
        "forgejo ci: minted a project-scoped session",
    );
    Ok(MintResponse {
        api_base_path: API_BASE_PATH,
        token: state.sessions.encode(&session),
        exp,
        project_code: project.code,
    })
}

async fn resolve_forgejo_project(
    application_store: &store::application_store::ApplicationStore,
    issuer: &str,
    repository: &str,
) -> Result<store::projects::Project, MintError> {
    let Some((_, name)) = repository.split_once('/') else {
        return Err(MintError::Forbidden(
            "this Forgejo Actions run is not bound to a live project".into(),
        ));
    };
    let matches: Vec<store::projects::Project> = store::projects::all(application_store)
        .await
        .map_err(|error| MintError::Internal(error.to_string()))?
        .into_iter()
        .filter(|project| {
            project.code == name
                && project
                    .repository_url
                    .as_deref()
                    .is_some_and(|url| repository_matches_issuer(url, issuer, repository))
        })
        .collect();
    let [project] = matches.as_slice() else {
        return Err(MintError::Forbidden(
            "this Forgejo Actions run is not bound to a live project".into(),
        ));
    };
    Ok(project.clone())
}

#[derive(Clone, Copy)]
enum CiSessionKind {
    Seed,
    Document,
    DriveExport,
}

async fn lawyer_dri_actor(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    kind: CiSessionKind,
) -> Result<store::persons::Person, MintError> {
    let people = store::projects::lawyer_dri_people(application_store, project.id)
        .await
        .map_err(|error| MintError::Internal(error.to_string()))?;
    let Some(person) = people
        .into_iter()
        .find(|person| person.role.is_lawyer_tier())
    else {
        let purpose = match kind {
            CiSessionKind::Seed => "attribute a CI seed write to",
            CiSessionKind::Document => "attribute CI document verification to",
            CiSessionKind::DriveExport => "attribute a Drive Export to",
        };
        return Err(MintError::Forbidden(format!(
            "the live project has no lawyer-tier lawyer DRI to {purpose}"
        )));
    };
    Ok(person)
}

#[cfg(test)]
mod tests {
    use super::{routes, CiAuthState};

    #[tokio::test]
    async fn the_ci_api_requires_a_bearer_with_the_matching_project_and_operation() {
        use axum::{body::Body, middleware, routing::get, Router};
        use tower::ServiceExt as _;
        let sessions = crate::SessionStore::new("synthetic-scoped-session");
        let id = uuid::Uuid::new_v4();
        let own = format!(
            "{}/app/api/projects/{id}/documents/revisions",
            super::API_BASE_PATH
        );
        let other = format!(
            "{}/app/api/projects/{}/documents/revisions",
            super::API_BASE_PATH,
            uuid::Uuid::new_v4()
        );
        let cookie_only = crate::SessionData::fresh("synthetic-owner", store::persons::Role::Owner);
        let mut ci = crate::SessionData::fresh("synthetic-ci", store::persons::Role::Lawyer);
        ci.source = crate::SessionSource::Ci;
        ci.scope = Some(crate::session::SessionScope::Document(
            crate::session::DocumentScope {
                project_id: id,
                project_code: "synthetic".to_owned(),
            },
        ));
        let app = Router::new().nest(
            super::API_BASE_PATH,
            Router::new()
                .route(
                    "/app/api/projects/{id}/documents/revisions",
                    get(|| async { StatusCode::OK }),
                )
                .route_layer(middleware::from_fn_with_state(
                    sessions.clone(),
                    super::require_scoped_bearer,
                )),
        );
        for (uri, token, status) in [
            (&own, None, StatusCode::UNAUTHORIZED),
            (&own, Some(&cookie_only), StatusCode::FORBIDDEN),
            (&other, Some(&ci), StatusCode::FORBIDDEN),
            (&own, Some(&ci), StatusCode::OK),
        ] {
            let mut request = Request::get(uri.as_str()).header(
                "cookie",
                format!(
                    "{}={}",
                    crate::session::SESSION_COOKIE_NAME,
                    sessions.encode(&cookie_only)
                ),
            );
            if let Some(session) = token {
                request = request.header(
                    "authorization",
                    format!("Bearer {}", sessions.encode(session)),
                );
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{uri}");
        }
    }
    use crate::forgejo_oidc::ForgejoOidc;
    use crate::github_oidc::{GitHubActionsClaims, GitHubOidc};
    use crate::session::{now_unix_secs, SessionStore};
    use crate::CanonicalHost;
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[test]
    fn forgejo_audience_checks_the_exact_request_host_and_deployment() {
        let status = |configured: &str, canonical: &str, host: &str, audience: &str| {
            let oidc = ForgejoOidc::configured(
                "https://forge.example.test/api/actions",
                configured,
                ".forgejo/workflows/gate.yml",
            )
            .unwrap();
            let canonical = CanonicalHost::new(Some(canonical.into()));
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::HOST, host.parse().unwrap());
            super::forgejo_audience_status(&oidc, &canonical, &headers, audience)
        };
        let production = "www.guiebshook.com";
        let brand = "www.vestaestateplanning.com";
        let brand_audience = "https://www.vestaestateplanning.com";
        assert_eq!(
            status(
                "https://www.guiebshook.com",
                production,
                brand,
                brand_audience
            ),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            status(
                "https://www.guiebshook.com",
                production,
                brand,
                "https://www.guiebshook.com"
            ),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status(
                "https://www.neonlaw.com",
                "www.neonlaw.com",
                brand,
                brand_audience
            ),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status(
                "https://other.example.test",
                production,
                brand,
                brand_audience
            ),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status(
                "https://staging.example.test",
                "staging.example.test",
                "staging.example.test",
                "https://staging.example.test",
            ),
            StatusCode::NO_CONTENT
        );
    }

    #[test]
    fn ci_mint_selects_only_a_live_host_in_the_configured_deployment() {
        use views::brand::BrandKey;

        let hosts = |deployment: &str, host: &str| {
            let canonical = CanonicalHost::new(Some(deployment.into()));
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::HOST, host.parse().unwrap());
            super::ci_mint_origin(&canonical, &headers).ok()
        };
        assert_eq!(
            hosts("www.guiebshook.com", "www.vestaestateplanning.com"),
            Some((
                "https://www.vestaestateplanning.com".into(),
                Some(BrandKey::Vesta)
            ))
        );
        assert_eq!(
            hosts("www.neonlaw.com", "WWW.NEONLAW.COM"),
            Some(("https://www.neonlaw.com".into(), None))
        );
        for host in [
            "www.vestaestateplanning.com",
            "staging.vestaestateplanning.com",
            "unknown.example",
            "www.vestaestateplanning.com:8443",
        ] {
            assert_eq!(hosts("www.neonlaw.com", host), None, "{host}");
        }
    }

    /// A live Project `code` recorded at `repository_url`, carrying no
    /// lawyer-tier lawyer DRI — the shared refusal both doors below hit.
    async fn project_with_no_lawyer_dri(
        application_store: &store::application_store::ApplicationStore,
        code: &str,
        brand: &str,
        repository_url: &str,
    ) -> store::projects::Project {
        if store::brands::find_by_key(application_store, brand)
            .await
            .unwrap()
            .is_none()
        {
            store::test_support::seed_compiled_brands_postgres(application_store).await;
        }
        let entity_id = store::test_support::seed_entity_with_parents(application_store).await;
        let project = store::projects::create(
            application_store,
            &store::projects::NewProject {
                code: code.to_string(),
                brand: brand.into(),
                name: code.to_string(),
                status: "open".to_string(),
                entity_id,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        store::projects::set_repository_url(application_store, project.id, Some(repository_url))
            .await
            .unwrap();
        project
    }

    fn ci_state(
        application_store: store::application_store::ApplicationStore,
        repository: &str,
        jti: &str,
    ) -> CiAuthState {
        CiAuthState {
            sessions: SessionStore::new("test-ci-auth-session-key"),
            application_store,
            github_oidc: GitHubOidc::fixed(GitHubActionsClaims {
                repository: repository.to_string(),
                repository_owner: "neon-law-staging".to_string(),
                jti: jti.to_string(),
                exp: now_unix_secs() + 60,
                ..GitHubActionsClaims::default()
            }),
            forgejo_oidc: ForgejoOidc::rejecting(),
            canonical_host: CanonicalHost::new(Some("www.neonlaw.com".to_string())),
            e2e: None,
        }
    }

    /// A `CiAuthState` with the E2E door armed for `repository` and the bot
    /// identified by email — the deployment shape the staging harness runs
    /// under.
    fn e2e_state(application_store: store::application_store::ApplicationStore) -> CiAuthState {
        CiAuthState {
            e2e: Some(super::E2eMintConfig {
                expected_repository: "neon-law/navigator".to_string(),
                bot_person_id: None,
                bot_email: Some("jev-e2e-bot@neonlaw.com".to_string()),
            }),
            ..ci_state(application_store, "neon-law/navigator", "e2e-jti")
        }
    }

    /// The seeded staging E2E bot: an admitted Lawyer-tier person at the
    /// bot mailbox, with exactly one firm membership and the intake-access
    /// grant — the row the mint door binds to.
    async fn seed_e2e_bot(
        db: &store::application_store::ApplicationStore,
    ) -> store::persons::Person {
        let (firm_id, _admin) = store::test_support::seed_firm_with_new_brand(db, "neon").await;
        let bot = store::persons::create(
            db,
            &store::persons::NewPerson::with_role(
                "Jev E2E Bot",
                "jev-e2e-bot@neonlaw.com",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::firms::add_membership(
            db,
            &store::firms::NewPersonFirmRole {
                person_id: bot.id,
                firm_id,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        store::firm_membership_records::set_intake_access(
            store::persons::Role::Owner,
            None,
            firm_id,
            bot.id,
            true,
        )
        .await
        .unwrap();
        bot
    }

    async fn e2e_mint_request(
        state: CiAuthState,
        claims: GitHubActionsClaims,
    ) -> (StatusCode, serde_json::Value) {
        let state = CiAuthState {
            github_oidc: GitHubOidc::fixed(claims),
            ..state
        };
        mint_request(state, "/auth/ci/e2e-token").await
    }

    /// A live Project `code` with a lawyer DRI, recorded at `repository_url`.
    async fn project_at(
        application_store: &store::application_store::ApplicationStore,
        code: &str,
        repository_url: &str,
        brand: &str,
    ) {
        let project =
            project_with_no_lawyer_dri(application_store, code, brand, repository_url).await;
        let lawyer = store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                "Lawyer Example",
                format!("lawyer-{code}@example.com"),
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::projects::designate_dri(
            application_store,
            project.id,
            lawyer.id,
            store::projects::DriSide::Lawyer,
        )
        .await
        .unwrap();
    }

    async fn mint_request(state: CiAuthState, path: &str) -> (StatusCode, serde_json::Value) {
        mint_at(state, path, "www.neonlaw.com", "anything").await
    }

    async fn mint_at(
        state: CiAuthState,
        path: &str,
        host: &str,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let response = routes(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("host", host)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"token":token}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    const GATE: &str = ".forgejo/workflows/project-gate.yml";
    const CD: &str = ".forgejo/workflows/cd.yml";
    const CANONICAL: &str = "www.guiebshook.com";

    /// A loopback Forgejo publishing the test signing key. The server must
    /// outlive every verification, so the caller holds it.
    async fn loopback_forgejo() -> (wiremock::MockServer, String) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let issuer = format!("{}/api/actions", server.uri());
        Mock::given(method("GET"))
            .and(path("/api/actions/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "issuer": issuer,
                "jwks_uri": format!("{issuer}/.well-known/keys"),
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/actions/.well-known/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"keys": [crate::test_support::test_oidc_jwks_rsa()]}),
            ))
            .mount(&server)
            .await;
        (server, issuer)
    }

    /// A deployment on [`CANONICAL`] trusting `issuer`'s gate and CD workflows.
    fn forgejo_state(
        application_store: store::application_store::ApplicationStore,
        issuer: &str,
    ) -> CiAuthState {
        CiAuthState {
            forgejo_oidc: ForgejoOidc::local_test_issuer_with_cd(
                issuer,
                format!("https://{CANONICAL}"),
                GATE,
                CD,
            )
            .unwrap(),
            canonical_host: CanonicalHost::new(Some(CANONICAL.to_string())),
            ..ci_state(application_store, "unused/unused", "unused")
        }
    }

    /// The repository URL of `firm/<code>` on the loopback installation.
    fn forgejo_repository_url(issuer: &str, code: &str) -> String {
        let root = url::Url::parse(issuer).unwrap();
        format!(
            "https://{}:{}/firm/{code}",
            root.host_str().unwrap(),
            root.port().unwrap()
        )
    }

    #[derive(Clone, Copy)]
    enum Run {
        PullRequest,
        MainGate,
        MainCd,
    }

    /// A signed token for `run` of `firm/<code>`, for `audience`. `run_id`
    /// keeps each token's bytes distinct.
    fn forgejo_token(issuer: &str, code: &str, audience: &str, run: Run, run_id: u32) -> String {
        let now = now_unix_secs();
        let repository = format!("firm/{code}");
        let (event, git_ref, base_ref, sub, workflow) = match run {
            Run::PullRequest => (
                "pull_request",
                "refs/pull/7/head",
                "main",
                format!("repo:{repository}:pull_request"),
                GATE,
            ),
            Run::MainGate | Run::MainCd => (
                "push",
                "refs/heads/main",
                "",
                format!("repo:{repository}:ref:refs/heads/main"),
                if matches!(run, Run::MainCd) { CD } else { GATE },
            ),
        };
        let claims = crate::forgejo_oidc::ForgejoActionsClaims {
            sub,
            iss: issuer.into(),
            aud: audience.into(),
            exp: now + 300,
            iat: now - 10,
            nbf: now - 10,
            actor: "synthetic".into(),
            base_ref: base_ref.into(),
            event_name: event.into(),
            head_ref: String::new(),
            git_ref: git_ref.into(),
            ref_protected: "true".into(),
            ref_type: "branch".into(),
            repository: repository.clone(),
            repository_owner: "firm".into(),
            repository_owner_id: String::new(),
            repository_id: String::new(),
            run_attempt: "1".into(),
            run_id: run_id.to_string(),
            run_number: "1".into(),
            sha: "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1".into(),
            workflow: workflow.rsplit('/').next().unwrap().into(),
            workflow_ref: format!("{repository}/{workflow}@{git_ref}"),
        };
        crate::test_support::sign_rs256_claims(crate::test_support::TEST_OIDC_KID, &claims)
    }

    const SEED_PATH: &str = "/auth/ci/forgejo/seed-token";
    const DOCUMENT_PATH: &str = "/auth/ci/forgejo/document-token";
    const DRIVE_EXPORT_PATH: &str = "/auth/ci/forgejo/drive-export-token";

    #[tokio::test]
    async fn forgejo_jobs_mint_their_own_scope_and_reject_replay() {
        use crate::session::{SessionScope, CI_SESSION_TTL_SECS};

        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (_forgejo, issuer) = loopback_forgejo().await;
            let code = "forgejo-jobs";
            // The deployment host is the general origin, so a practice Brand's
            // Project mints there too.
            project_at(&db, code, &forgejo_repository_url(&issuer, code), "vesta").await;
            let state = forgejo_state(db, &issuer);
            let audience = format!("https://{CANONICAL}");
            let token = |run, run_id| forgejo_token(&issuer, code, &audience, run, run_id);

            for (run_id, (path, run, dry_run_only)) in (100..).zip([
                (SEED_PATH, Run::PullRequest, Some(true)),
                (SEED_PATH, Run::MainCd, Some(false)),
                (DOCUMENT_PATH, Run::PullRequest, None),
                (DOCUMENT_PATH, Run::MainGate, None),
            ]) {
                let presented = token(run, run_id);
                let (status, body) = mint_at(state.clone(), path, CANONICAL, &presented).await;
                assert_eq!(status, StatusCode::OK, "{path}: {body}");
                assert_eq!(body["project_code"], code);
                let session = state
                    .sessions
                    .decode(body["token"].as_str().unwrap())
                    .unwrap();
                assert!((1..=CI_SESSION_TTL_SECS).contains(&(session.exp - now_unix_secs())));
                match (session.scope, dry_run_only) {
                    (Some(SessionScope::Seed(scope)), Some(dry_run_only)) => {
                        assert_eq!(scope.project_code, code);
                        assert_eq!(scope.dry_run_only, dry_run_only);
                    }
                    (Some(SessionScope::Document(scope)), None) => {
                        assert_eq!(scope.project_code, code);
                    }
                    _ => panic!("{path} issued the wrong session scope"),
                }
                let (status, body) = mint_at(state.clone(), path, CANONICAL, &presented).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
                assert_eq!(
                    body["message"],
                    "Forgejo Actions OIDC token has already been exchanged"
                );
            }

            let (status, body) =
                mint_at(state, SEED_PATH, CANONICAL, &token(Run::MainGate, 200)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(
                body["message"],
                "only the trusted Forgejo CD workflow on main may write seeds"
            );
        })
        .await;
    }

    /// Only the CD run on `main` starts a Drive Export, and the session names
    /// the commit and run Forgejo signed.
    #[tokio::test]
    async fn only_the_cd_run_on_main_mints_a_drive_export_session() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (_forgejo, issuer) = loopback_forgejo().await;
            let code = "forgejo-export";
            project_at(&db, code, &forgejo_repository_url(&issuer, code), "neon").await;
            let state = forgejo_state(db, &issuer);
            let audience = format!("https://{CANONICAL}");
            for (run_id, run) in (500..).zip([Run::MainGate, Run::PullRequest]) {
                let token = forgejo_token(&issuer, code, &audience, run, run_id);
                let (status, body) =
                    mint_at(state.clone(), DRIVE_EXPORT_PATH, CANONICAL, &token).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            }
            let token = forgejo_token(&issuer, code, &audience, Run::MainCd, 600);
            let (status, body) = mint_at(state.clone(), DRIVE_EXPORT_PATH, CANONICAL, &token).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let session = state
                .sessions
                .decode(body["token"].as_str().unwrap())
                .unwrap();
            let Some(crate::session::SessionScope::DriveExport(scope)) = session.scope else {
                panic!("the door issued the wrong session scope");
            };
            assert_eq!(scope.project_code, code);
            assert_eq!(scope.commit_sha, "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1");
            assert!(scope.run_key.starts_with("600."), "{}", scope.run_key);
        })
        .await;
    }

    #[tokio::test]
    async fn a_forgejo_mint_binds_the_project_brand_to_the_request_host() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (_forgejo, issuer) = loopback_forgejo().await;
            let code = "forgejo-brand";
            project_at(&db, code, &forgejo_repository_url(&issuer, code), "neon").await;
            let state = forgejo_state(db, &issuer);
            let vesta = "www.vestaestateplanning.com";
            let token = forgejo_token(
                &issuer,
                code,
                &format!("https://{vesta}"),
                Run::PullRequest,
                300,
            );

            let (status, body) = mint_at(state, DOCUMENT_PATH, vesta, &token).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(
                body["message"],
                "this Forgejo Actions run's Project does not use the requested Brand"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn each_forgejo_door_names_its_purpose_when_no_lawyer_dri_exists() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (_forgejo, issuer) = loopback_forgejo().await;
            let audience = format!("https://{CANONICAL}");
            for (code, path, message) in [
                (
                    "no-dri-seed",
                    SEED_PATH,
                    "the live project has no lawyer-tier lawyer DRI to attribute a CI seed write to",
                ),
                (
                    "no-dri-document",
                    DOCUMENT_PATH,
                    "the live project has no lawyer-tier lawyer DRI to attribute CI document \
                     verification to",
                ),
            ] {
                project_with_no_lawyer_dri(
                    &db,
                    code,
                    "neon",
                    &forgejo_repository_url(&issuer, code),
                )
                .await;
                let token = forgejo_token(&issuer, code, &audience, Run::PullRequest, 400);
                let (status, body) =
                    mint_at(forgejo_state(db.clone(), &issuer), path, CANONICAL, &token).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
                assert_eq!(body["message"], message);
            }
        })
        .await;
    }

    /// Project CI mints only through the Forgejo doors: a GitHub-shaped door
    /// path is an unknown route.
    #[tokio::test]
    async fn the_unprefixed_project_door_paths_are_unknown_routes() {
        let state = ci_state(
            store::application_store::ApplicationStore::uninitialized(),
            "firm/acme",
            "unprefixed-jti",
        );
        for path in ["/auth/ci/seed-token", "/auth/ci/document-token"] {
            let response = routes(state.clone())
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(path)
                        .header("host", CANONICAL)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"token":"anything"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    fn e2e_claims(jti: &str) -> GitHubActionsClaims {
        GitHubActionsClaims {
            repository: "neon-law/navigator".into(),
            repository_owner: "neon-law".into(),
            git_ref: "refs/heads/main".into(),
            event_name: "workflow_dispatch".into(),
            jti: jti.into(),
            exp: now_unix_secs() + 300,
            ..GitHubActionsClaims::default()
        }
    }

    #[tokio::test]
    async fn the_e2e_door_mints_a_lawyer_cli_session_for_the_seeded_bot() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let bot = seed_e2e_bot(&db).await;
            let state = e2e_state(db);

            let (status, body) = e2e_mint_request(state.clone(), e2e_claims("e2e-mint-jti")).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let session = state
                .sessions
                .decode(body["token"].as_str().unwrap())
                .unwrap();
            assert_eq!(session.role, store::persons::Role::Lawyer);
            assert_eq!(session.source, crate::session::SessionSource::Cli);
            assert_eq!(session.person_id, Some(bot.id));
            assert_eq!(session.email.as_deref(), Some("jev-e2e-bot@neonlaw.com"));
            assert_eq!(session.scope, None);
            let remaining = session.exp - now_unix_secs();
            assert!(
                (0..=super::E2E_SESSION_TTL_SECS).contains(&remaining),
                "the session must live no longer than one run: {remaining}s"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_rejects_a_replayed_token() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            seed_e2e_bot(&db).await;
            // One verifier for both exchanges, as in production: the state
            // built once below carries the fixed claims, so the second
            // request must meet the jti the first request already spent.
            let state = CiAuthState {
                github_oidc: GitHubOidc::fixed(e2e_claims("e2e-replay-jti")),
                ..e2e_state(db)
            };

            let (first, _) = mint_request(state.clone(), "/auth/ci/e2e-token").await;
            assert_eq!(first, StatusCode::OK);
            let (second, body) = mint_request(state, "/auth/ci/e2e-token").await;

            assert_eq!(second, StatusCode::UNAUTHORIZED, "{body}");
            assert_eq!(
                body["message"],
                "GitHub Actions OIDC token has already been exchanged"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_rejects_a_foreign_repository_token() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            seed_e2e_bot(&db).await;
            let state = e2e_state(db);
            let mut claims = e2e_claims("e2e-foreign-jti");
            claims.repository = "someone-else/navigator".into();
            claims.repository_owner = "someone-else".into();

            let (status, body) = e2e_mint_request(state, claims).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_rejects_a_non_main_ref() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            seed_e2e_bot(&db).await;
            let state = e2e_state(db);
            let mut claims = e2e_claims("e2e-branch-jti");
            claims.git_ref = "refs/heads/topic".into();

            let (status, body) = e2e_mint_request(state, claims).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_rejects_a_foreign_owner_claiming_the_expected_repository() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            seed_e2e_bot(&db).await;
            let state = e2e_state(db);
            let mut claims = e2e_claims("e2e-owner-pin-jti");
            claims.repository_owner = "someone-else".into();
            claims.sub = "repo:someone-else/navigator:ref:refs/heads/main".into();

            let (status, body) = e2e_mint_request(state, claims).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_answers_404_when_it_is_not_configured() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let state = ci_state(db, "neon-law/navigator", "e2e-unset-jti");

            let (status, body) = mint_request(state, "/auth/ci/e2e-token").await;

            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["error"], "not_found");
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_refuses_when_the_bot_row_is_missing() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let state = e2e_state(db);

            let (status, body) = e2e_mint_request(state, e2e_claims("e2e-missing-jti")).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(
                body["message"],
                "the configured E2E bot person does not exist in this deployment"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_e2e_door_refuses_an_owner_tier_bot_row() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Not the bot",
                    "jev-e2e-bot@neonlaw.com",
                    store::persons::Role::Owner,
                ),
            )
            .await
            .unwrap();
            let state = e2e_state(db);

            let (status, body) = e2e_mint_request(state, e2e_claims("e2e-owner-tier-jti")).await;

            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(
                body["message"],
                "the configured E2E bot person must be exactly Lawyer-tier"
            );
        })
        .await;
    }

    /// The coverage proof that de-risks the staging run: a session minted by
    /// the E2E door drives the harness's own door through the full router's
    /// bearer and policy middleware, and the batch preview answers 200.
    #[tokio::test]
    async fn the_e2e_minted_bot_bearer_reaches_assign_matches() {
        use axum::body::Body;

        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            seed_e2e_bot(&db).await;
            let base = crate::test_support::app_state(db).await;
            let state = crate::AppState {
                canonical_host: CanonicalHost::new(Some("www.neonlaw.com".to_string())),
                github_oidc: GitHubOidc::fixed(e2e_claims("e2e-router-jti")),
                e2e: Some(super::E2eMintConfig {
                    expected_repository: "neon-law/navigator".to_string(),
                    bot_person_id: None,
                    bot_email: Some("jev-e2e-bot@neonlaw.com".to_string()),
                }),
                ..base
            };
            let app = crate::router(state);

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/auth/ci/e2e-token")
                        .header("host", "www.neonlaw.com")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"token": "actions-oidc-token"}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let bearer = format!("Bearer {}", body["token"].as_str().unwrap());

            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/app/api/inbox/assign-matches")
                        .header("host", "www.neonlaw.com")
                        .header("authorization", bearer)
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::json!({"apply": false}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            assert_eq!(
                status,
                StatusCode::OK,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
        })
        .await;
    }
}
