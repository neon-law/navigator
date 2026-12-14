//! Mint an explicitly scoped CI session from a GitHub Actions OIDC token.
//!
//! `POST /auth/ci/seed-token` and `POST /auth/ci/document-token` are the CI
//! counterparts of `/auth/cli/start`. A Project repository's job presents
//! GitHub's JWT; the door verifies it, binds the run to the live Project
//! whose `repository_url` is that repository (or, in the deployment's own
//! GitHub organization, to the Project of that name whose `repository_url` is
//! on the trusted Forgejo; see [`resolve_project`]), and returns an HMAC-signed
//! [`SessionData`] attributed to that Project's own lawyer DRI. Each door
//! carries an explicit capability: the seed mint can reach its one write
//! endpoint, while the document mint can reach only the metadata reads
//! `navigator project gate --check` uses.
//!
//! Forgejo runs have their own pair of doors. `/auth/ci/forgejo/seed-token`
//! writes only for the deployment-trusted CD workflow on `refs/heads/main`;
//! the gate on a pull request gets a dry-run seed session, and every other
//! Forgejo run is refused.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use store::seed::SeedModel;
use url::Url;
use views::brand::{admitted_brand_key, held_out_host, BrandKey};

use crate::forgejo_oidc::{repository_matches_issuer, ForgejoOidc, ForgejoRun};
use crate::github_oidc::{GitHubActionsClaims, GitHubOidc};
use crate::session::{
    now_unix_secs, random_token_32, DocumentScope, SeedScope, SessionData, SessionScope,
    SessionSource, SessionStore, CI_SESSION_TTL_SECS,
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
    /// The deployment's `NAVIGATOR_GITHUB_ORG`. Unset or blank disables the
    /// GitHub door's Forgejo-URL fallback.
    pub github_org: Option<String>,
    /// The deployment's `NAVIGATOR_FORGEJO_ROOT_URL`. The GitHub door's
    /// Forgejo-URL fallback trusts this installation even while Forgejo
    /// Actions, and so its OIDC issuer, is off.
    pub forgejo_root: Option<Url>,
    /// The deployment's E2E bot configuration (`E2eMintConfig::from_env`).
    /// `None` — the default — keeps `POST /auth/ci/e2e-token` inert: it
    /// answers 404, exactly like an unknown route.
    pub e2e: Option<E2eMintConfig>,
}

impl CiAuthState {
    /// Read the trusted Forgejo root from `NAVIGATOR_FORGEJO_ROOT_URL`; unset,
    /// blank or unparsable trusts no root.
    #[must_use]
    pub fn forgejo_root_from_env() -> Option<Url> {
        std::env::var(cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .ok()
            .and_then(|root| Url::parse(root.trim()).ok())
    }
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
        .route("/auth/ci/seed-token", post(mint_seed_token))
        .route("/auth/ci/document-token", post(mint_document_token))
        .route("/auth/ci/e2e-token", post(mint_e2e_token))
        .route(
            "/auth/ci/forgejo/document-token",
            post(mint_forgejo_document_token),
        )
        .route("/auth/ci/forgejo/seed-token", post(mint_forgejo_seed_token))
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

async fn mint_seed_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    match mint_inner(
        &state,
        &headers,
        &input.token,
        "ci.seed_token.minted",
        CiSessionKind::Seed,
    )
    .await
    {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /auth/ci/document-token` — the `navigator project gate --check --ci`
/// exchange. The minted session is limited to the named Project's lookup,
/// revision metadata, and document-integrity reads.
async fn mint_document_token(
    State(state): State<CiAuthState>,
    headers: HeaderMap,
    Json(input): Json<MintRequest>,
) -> Response {
    match mint_inner(
        &state,
        &headers,
        &input.token,
        "ci.document_token.minted",
        CiSessionKind::Document,
    )
    .await
    {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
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

/// The E2E door is stricter than the project doors: it binds the run to the
/// deployment-configured repository alone and mints only for push and
/// workflow_dispatch runs on `refs/heads/main`. A pull request's merge ref
/// never mints — the harness runs from `main` alone.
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
    let brand = admitted_brand_key(host);
    if host.eq_ignore_ascii_case(deployment) && !held_out_host(host) {
        return Ok((format!("https://{deployment}"), brand));
    }
    let brand = brand
        .filter(|_| admitted_brand_key(deployment).is_some())
        .ok_or_else(refused)?;
    let audience = brand.public_home_href_for(Some(&deployment.to_ascii_lowercase()));
    if !audience.eq_ignore_ascii_case(&format!("https://{host}")) {
        return Err(refused());
    }
    Ok((audience, Some(brand)))
}

async fn mint_inner(
    state: &CiAuthState,
    headers: &HeaderMap,
    github_token: &str,
    audit_event: &'static str,
    kind: CiSessionKind,
) -> Result<MintResponse, MintError> {
    let (audience, brand) = ci_mint_origin(&state.canonical_host, headers)?;
    let claims = state
        .github_oidc
        .verify(github_token, &audience)
        .await
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    authorize_github_run(&claims)?;
    state
        .github_oidc
        .spend_jti(&claims.jti, claims.exp)
        .map_err(|error| MintError::Unauthorized(error.to_string()))?;
    let project = resolve_project(state, &claims).await?;
    if let Some(brand) = brand.filter(|brand| brand.as_str() != project.brand) {
        return Err(MintError::Forbidden(format!(
            "this GitHub Actions run's Project uses Brand `{}`, not `{}`; set the manifest host to \
             that Brand's host",
            project.brand,
            brand.as_str()
        )));
    }
    let actor = lawyer_dri_actor(&state.application_store, &project, kind).await?;
    let exp = now_unix_secs() + CI_SESSION_TTL_SECS;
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
                dry_run_only: is_pull_request_run(&claims),
            }),
            CiSessionKind::Document => SessionScope::Document(DocumentScope {
                project_id: project.id,
                project_code: project.code.clone(),
            }),
        }),
    };
    let token = state.sessions.encode(&session);
    tracing::info!(
        target: "audit",
        event = audit_event,
        project_code = %project.code,
        person_id = %actor.id,
        repository = %claims.repository,
        "ci: minted a project-scoped session",
    );
    Ok(MintResponse {
        api_base_path: API_BASE_PATH,
        token,
        exp,
        project_code: project.code,
    })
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
    // The deployment can explicitly trust its canonical origin and serve the
    // same admitted Brand origins as GitHub CI. A custom audience still
    // authorizes only the request whose origin exactly matches it.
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
        (CiSessionKind::Seed, ForgejoRun::MainGate) => {
            return Err(MintError::Forbidden(
                "only the trusted Forgejo CD workflow on main may write seeds".into(),
            ));
        }
        // A pull request's seed session is dry-run; a document session never writes.
        (CiSessionKind::Seed, ForgejoRun::PullRequest) | (CiSessionKind::Document, _) => true,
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
        }),
    };
    tracing::info!(
        target: "audit",
        event = match kind {
            CiSessionKind::Seed => "ci.seed_token.minted",
            CiSessionKind::Document => "ci.document_token.minted",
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

fn authorize_github_run(claims: &GitHubActionsClaims) -> Result<(), MintError> {
    if claims.git_ref == "refs/heads/main"
        && matches!(claims.event_name.as_str(), "push" | "workflow_dispatch")
    {
        return Ok(());
    }
    if is_pull_request_run(claims) {
        return Ok(());
    }
    Err(MintError::Forbidden(
        "GitHub Actions OIDC token must come from a push or workflow_dispatch on main, or a pull_request merge ref".into(),
    ))
}

fn is_pull_request_run(claims: &GitHubActionsClaims) -> bool {
    let Some(number) = claims
        .git_ref
        .strip_prefix("refs/pull/")
        .and_then(|reference| reference.strip_suffix("/merge"))
    else {
        return false;
    };
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(number) = number.parse::<u64>() else {
        return false;
    };
    number > 0
        && claims.event_name == "pull_request"
        && subject_repository(&claims.sub).as_deref() == Some(claims.repository.as_str())
}

/// Extract `owner/name` from a `pull_request` subject claim, accepting both
/// GitHub's classic spelling (`repo:owner/name:pull_request`) and the
/// immutable-subject spelling (`repo:owner@id/name@id:pull_request`) that
/// repositories with immutable subject claims enabled send instead. The
/// subject is parsed field-by-field rather than compared as an opaque
/// string, since the two spellings are never byte-equal for the same repo.
fn subject_repository(sub: &str) -> Option<String> {
    let repo = sub.strip_prefix("repo:")?.strip_suffix(":pull_request")?;
    let (owner, name) = repo.split_once('/')?;
    let owner = owner.split('@').next().filter(|part| !part.is_empty())?;
    let name = name.split('@').next().filter(|part| !part.is_empty())?;
    Some(format!("{owner}/{name}"))
}

/// Shared refusal when this GitHub run cannot be bound to exactly one live
/// Project. The message names nothing about whether a repository or row
/// exists.
const UNBOUND: &str = "this GitHub Actions run is not bound to a live project";

/// Bind a GitHub run to exactly one live Project: the one whose
/// `repository_url` is this GitHub repository. Only when none is, a run whose
/// owner is the deployment's GitHub organization binds to the one Project
/// named for the repository whose `repository_url` is a repository of that
/// name on the trusted Forgejo installation. That owner pin keeps a
/// same-named repository under any other GitHub owner out.
async fn resolve_project(
    state: &CiAuthState,
    claims: &GitHubActionsClaims,
) -> Result<store::projects::Project, MintError> {
    let Some((owner, code)) = claims.repository.split_once('/') else {
        return Err(MintError::Forbidden(UNBOUND.into()));
    };
    if owner != claims.repository_owner || code.is_empty() {
        return Err(MintError::Forbidden(UNBOUND.into()));
    }
    let projects = store::projects::all(&state.application_store)
        .await
        .map_err(|error| MintError::Internal(error.to_string()))?;
    let mut matches: Vec<&store::projects::Project> = projects
        .iter()
        .filter(|project| {
            project
                .repository_url
                .as_deref()
                .and_then(github_repository_from_url)
                .as_deref()
                == Some(claims.repository.as_str())
        })
        .collect();
    let in_deployment_org = state
        .github_org
        .as_deref()
        .map(str::trim)
        .is_some_and(|org| !org.is_empty() && org == owner);
    if matches.is_empty() && in_deployment_org {
        matches = projects
            .iter()
            .filter(|project| {
                project.code == code
                    && project.repository_url.as_deref().is_some_and(|url| {
                        state.forgejo_oidc.hosts_repository_named(url, code)
                            || state.forgejo_root.as_ref().is_some_and(|root| {
                                crate::forgejo_oidc::root_hosts_repository_named(root, url, code)
                            })
                    })
            })
            .collect();
    }
    let [project] = matches.as_slice() else {
        // Only a run from the deployment's own organization learns why: a
        // foreign owner keeps the generic refusal and cannot probe for rows.
        return Err(MintError::Forbidden(if in_deployment_org {
            unbound_in_org(state, code, matches.len())
        } else {
            UNBOUND.into()
        }));
    };
    if project.code != code {
        return Err(MintError::Forbidden(UNBOUND.into()));
    }
    Ok((*project).clone())
}

/// The refusal for a run in the deployment's organization, naming the binding
/// the operator must repair. It names no other Project and no credential.
fn unbound_in_org(state: &CiAuthState, code: &str, matched: usize) -> String {
    if matched > 1 {
        return format!(
            "{UNBOUND}: more than one live Project records a repository named `{code}`"
        );
    }
    let forgejo = match &state.forgejo_root {
        Some(root) => format!("a `{code}` repository on {root}"),
        None => "a Forgejo URL (NAVIGATOR_FORGEJO_ROOT_URL is not configured)".to_owned(),
    };
    format!(
        "{UNBOUND}: no live Project `{code}` records this repository; its repository_url must \
         be this GitHub repository or {forgejo}"
    )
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
        let purpose = if matches!(kind, CiSessionKind::Seed) {
            "attribute a CI seed write to"
        } else {
            "attribute CI document verification to"
        };
        return Err(MintError::Forbidden(format!(
            "the live project has no lawyer-tier lawyer DRI to {purpose}"
        )));
    };
    Ok(person)
}

/// Extract `owner/name` from a GitHub HTTPS or SSH remote.
#[must_use]
pub fn github_repository_from_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))?;
    let rest = rest.trim_start_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|part| !part.is_empty())?;
    let name = parts.next().filter(|part| !part.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::{authorize_github_run, github_repository_from_url, routes, CiAuthState};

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
        let production = "www.neonlaw.com";
        let brand = "www.vestaestateplanning.com";
        let brand_audience = "https://www.vestaestateplanning.com";
        assert_eq!(
            status("https://www.neonlaw.com", production, brand, brand_audience),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            status(
                "https://www.neonlaw.com",
                production,
                brand,
                "https://www.neonlaw.com"
            ),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status(
                "https://staging.neonlaw.com",
                "staging.neonlaw.com",
                brand,
                brand_audience,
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
    fn github_mint_selects_only_a_live_host_in_the_configured_deployment() {
        use views::brand::BrandKey;

        let hosts = |deployment: &str, host: &str| {
            let canonical = CanonicalHost::new(Some(deployment.into()));
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::HOST, host.parse().unwrap());
            super::ci_mint_origin(&canonical, &headers).ok()
        };
        assert_eq!(
            hosts("STAGING.neonlaw.com", "staging.vestaestateplanning.com"),
            Some((
                "https://staging.vestaestateplanning.com".into(),
                Some(BrandKey::Vesta)
            ))
        );
        assert_eq!(
            hosts("www.neonlaw.com", "www.vestaestateplanning.com"),
            Some((
                "https://www.vestaestateplanning.com".into(),
                Some(BrandKey::Vesta)
            ))
        );
        for host in [
            "www.vestaestateplanning.com",
            "staging-iep.neonlaw.com",
            "unknown.example",
            "staging.vestaestateplanning.com:8443",
        ] {
            assert_eq!(hosts("staging.neonlaw.com", host), None, "{host}");
        }
    }

    #[test]
    fn github_https_and_ssh_remotes_yield_owner_name() {
        assert_eq!(
            github_repository_from_url("https://github.com/neon-law-staging/acme.git"),
            Some("neon-law-staging/acme".into())
        );
        assert_eq!(
            github_repository_from_url("git@github.com:neon-law-staging/acme"),
            Some("neon-law-staging/acme".into())
        );
        assert_eq!(
            github_repository_from_url("https://gitlab.example/acme"),
            None
        );
    }

    #[test]
    fn a_pull_request_run_is_authorized_only_for_the_merge_ref_shape() {
        let claims = GitHubActionsClaims {
            sub: "repo:neon-law-staging/acme:pull_request".into(),
            repository: "neon-law-staging/acme".into(),
            repository_owner: "neon-law-staging".into(),
            git_ref: "refs/pull/42/merge".into(),
            event_name: "pull_request".into(),
            ..GitHubActionsClaims::default()
        };
        assert!(authorize_github_run(&claims).is_ok());
    }

    #[test]
    fn a_pull_request_run_with_an_immutable_subject_is_authorized() {
        let claims = GitHubActionsClaims {
            sub: "repo:neon-law-staging@318426496/sample-litigation@1336521864:pull_request".into(),
            repository: "neon-law-staging/sample-litigation".into(),
            repository_owner: "neon-law-staging".into(),
            git_ref: "refs/pull/42/merge".into(),
            event_name: "pull_request".into(),
            ..GitHubActionsClaims::default()
        };
        assert!(authorize_github_run(&claims).is_ok());
    }

    #[test]
    fn a_pull_request_run_rejects_branch_tag_and_untrusted_event_shapes() {
        for (git_ref, event_name, sub) in [
            (
                "refs/heads/main",
                "pull_request",
                "repo:neon-law-staging/acme:pull_request",
            ),
            (
                "refs/tags/v1",
                "pull_request",
                "repo:neon-law-staging/acme:pull_request",
            ),
            (
                "refs/pull/42/merge",
                "pull_request",
                "repo:neon-law-staging/acme:ref:refs/heads/main",
            ),
            (
                "refs/pull/42/merge",
                "pull_request_target",
                "repo:neon-law-staging/acme:pull_request",
            ),
            (
                "refs/pull/42/merge",
                "pull_request",
                "repo:someone-else/other-repo:pull_request",
            ),
            (
                "refs/pull/42/merge",
                "pull_request",
                "repo:someone-else@1/other-repo@2:pull_request",
            ),
        ] {
            let claims = GitHubActionsClaims {
                sub: sub.into(),
                repository: "neon-law-staging/acme".into(),
                repository_owner: "neon-law-staging".into(),
                git_ref: git_ref.into(),
                event_name: event_name.into(),
                ..GitHubActionsClaims::default()
            };
            assert!(
                authorize_github_run(&claims).is_err(),
                "unexpectedly authorized {event_name} {git_ref} {sub}"
            );
        }
    }

    #[test]
    fn a_non_main_ref_is_not_a_seed_write() {
        let claims = GitHubActionsClaims {
            git_ref: "refs/heads/topic".into(),
            ..GitHubActionsClaims::default()
        };
        assert!(authorize_github_run(&claims).is_err());
    }

    /// A live Project bound to `claims.repository`, carrying no lawyer-tier
    /// lawyer DRI — the shared refusal both doors below hit.
    async fn project_with_no_lawyer_dri(
        application_store: &store::application_store::ApplicationStore,
        code: &str,
        brand: &str,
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
        store::projects::set_repository_url(
            application_store,
            project.id,
            Some(&format!("https://github.com/neon-law-staging/{code}")),
        )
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
            canonical_host: CanonicalHost::new(Some("staging.neonlaw.com".to_string())),
            github_org: None,
            forgejo_root: None,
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

    /// A live Project `acme` with a lawyer DRI, recorded at `repository_url`.
    async fn project_at(
        application_store: &store::application_store::ApplicationStore,
        repository_url: &str,
        brand: &str,
    ) {
        if let Some(project) = store::projects::all(application_store)
            .await
            .unwrap()
            .into_iter()
            .find(|project| project.code == "acme")
        {
            store::projects::set_repository_url(
                application_store,
                project.id,
                Some(repository_url),
            )
            .await
            .unwrap();
            return;
        }
        let project = project_with_no_lawyer_dri(application_store, "acme", brand).await;
        store::projects::set_repository_url(application_store, project.id, Some(repository_url))
            .await
            .unwrap();
        let lawyer = store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                "Lawyer Example",
                "lawyer@example.com",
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

    /// A GitHub run of `<owner>/acme` against a deployment whose GitHub
    /// organization is `org` and whose Forgejo issuer is `forgejo.example`.
    async fn forgejo_fallback_mint(
        application_store: &store::application_store::ApplicationStore,
        repository_url: &str,
        owner: &str,
        org: Option<&str>,
        forgejo_oidc: ForgejoOidc,
        forgejo_root: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        project_at(application_store, repository_url, "neon").await;
        let mut state = ci_state(
            application_store.clone(),
            &format!("{owner}/acme"),
            "fallback-jti",
        );
        state.github_oidc = GitHubOidc::fixed(GitHubActionsClaims {
            repository: format!("{owner}/acme"),
            repository_owner: owner.to_string(),
            git_ref: "refs/heads/main".into(),
            event_name: "push".into(),
            jti: "fallback-jti".into(),
            exp: now_unix_secs() + 60,
            ..GitHubActionsClaims::default()
        });
        state.github_org = org.map(str::to_string);
        state.forgejo_oidc = forgejo_oidc;
        state.forgejo_root = forgejo_root.map(|root| url::Url::parse(root).unwrap());
        mint_request(state, "/auth/ci/document-token").await
    }

    fn trusted_forgejo() -> ForgejoOidc {
        ForgejoOidc::configured(
            "https://forgejo.example/api/actions",
            "navigator-ci",
            ".forgejo/workflows/project-gate.yml",
        )
        .unwrap()
    }

    const FORGEJO_URL: &str = "https://forgejo.example/example-forge-org/acme";

    #[tokio::test]
    async fn the_deployment_org_binds_a_project_recorded_at_its_trusted_forgejo_url() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (status, body) = forgejo_fallback_mint(
                &db,
                FORGEJO_URL,
                "example-org",
                Some("example-org"),
                trusted_forgejo(),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["project_code"], "acme");
        })
        .await;
    }

    #[tokio::test]
    async fn the_exact_github_url_binds_without_the_fallback() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (status, body) = forgejo_fallback_mint(
                &db,
                "https://github.com/example-org/acme",
                "example-org",
                None,
                ForgejoOidc::rejecting(),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["project_code"], "acme");
        })
        .await;
    }

    #[tokio::test]
    async fn the_forgejo_fallback_refuses_every_run_it_does_not_trust() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            for (case, repository_url, owner, org, forgejo_oidc) in [
                (
                    "a same-named repository under a foreign owner",
                    FORGEJO_URL,
                    "someone-else",
                    Some("example-org"),
                    trusted_forgejo(),
                ),
                (
                    "a Project URL on an untrusted host",
                    "https://other.example/example-forge-org/acme",
                    "example-org",
                    Some("example-org"),
                    trusted_forgejo(),
                ),
                (
                    "an unset GitHub organization",
                    FORGEJO_URL,
                    "example-org",
                    None,
                    trusted_forgejo(),
                ),
                (
                    "a blank GitHub organization",
                    FORGEJO_URL,
                    "example-org",
                    Some("  "),
                    trusted_forgejo(),
                ),
                (
                    "no trusted Forgejo issuer",
                    FORGEJO_URL,
                    "example-org",
                    Some("example-org"),
                    ForgejoOidc::rejecting(),
                ),
            ] {
                let (status, body) =
                    forgejo_fallback_mint(&db, repository_url, owner, org, forgejo_oidc, None)
                        .await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{case}: {body}");
                let message = body["message"].as_str().unwrap_or_default();
                assert!(message.starts_with(super::UNBOUND), "{case}: {message}");
                if org.map(str::trim) != Some(owner) {
                    assert_eq!(
                        message,
                        super::UNBOUND,
                        "{case}: a foreign run learns nothing"
                    );
                }
            }
        })
        .await;
    }

    /// LAW-509 / ENG-1374: production runs Forgejo with Actions off, so no
    /// Actions issuer is trusted. The configured Forgejo root still binds the
    /// deployment organization's run to the Project recorded at that root.
    #[tokio::test]
    async fn the_configured_forgejo_root_binds_while_forgejo_actions_is_off() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (status, body) = forgejo_fallback_mint(
                &db,
                FORGEJO_URL,
                "example-org",
                Some("example-org"),
                ForgejoOidc::rejecting(),
                Some("https://forgejo.example/"),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["project_code"], "acme");
            for (case, owner, root) in [
                (
                    "a foreign owner",
                    "someone-else",
                    "https://forgejo.example/",
                ),
                (
                    "another Forgejo root",
                    "example-org",
                    "https://other.example/",
                ),
            ] {
                let (status, body) = forgejo_fallback_mint(
                    &db,
                    FORGEJO_URL,
                    owner,
                    Some("example-org"),
                    ForgejoOidc::rejecting(),
                    Some(root),
                )
                .await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{case}: {body}");
            }
        })
        .await;
    }

    /// LAW-509: a run from the deployment's own organization is told which
    /// binding to repair, naming the expected repository_url shapes.
    #[tokio::test]
    async fn an_in_org_refusal_names_the_binding_to_repair() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (status, body) = forgejo_fallback_mint(
                &db,
                "https://other.example/example-forge-org/acme",
                "example-org",
                Some("example-org"),
                ForgejoOidc::rejecting(),
                Some("https://forgejo.example/"),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            let message = body["message"].as_str().unwrap_or_default();
            assert!(message.contains("no live Project `acme`"), "{message}");
            assert!(message.contains("https://forgejo.example/"), "{message}");
            let (_, body) = forgejo_fallback_mint(
                &db,
                FORGEJO_URL,
                "example-org",
                Some("example-org"),
                ForgejoOidc::rejecting(),
                None,
            )
            .await;
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("NAVIGATOR_FORGEJO_ROOT_URL")),
                "{body}"
            );
        })
        .await;
    }

    async fn mint_request(state: CiAuthState, path: &str) -> (StatusCode, serde_json::Value) {
        mint_at(state, path, "staging.neonlaw.com", "anything").await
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

    #[tokio::test]
    async fn github_mint_binds_the_signed_audience_and_project_brand_to_the_host() {
        store::test_support::with_postgres(check_github_mint_brand()).await;
    }

    #[tokio::test]
    async fn review_and_deployment_jobs_exchange_independently_and_reject_replay() {
        use crate::session::{SessionScope, CI_SESSION_TTL_SECS};
        use crate::test_support::{sign_rs256_claims, test_oidc_jwks_rsa, TEST_OIDC_KID};
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            project_at(&db, "https://github.com/example/acme", "neon").await;
            let mut state = ci_state(db, "example/acme", "unused");
            let keys = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"keys": [test_oidc_jwks_rsa()]})),
                )
                .mount(&keys)
                .await;
            let issuer = "https://token.actions.test";
            let host = "staging.example.test";
            state.canonical_host = CanonicalHost::new(Some(host.into()));
            state.github_oidc = GitHubOidc::jwks(issuer, keys.uri());
            let seed_path = "/auth/ci/seed-token";
            let document_path = "/auth/ci/document-token";
            for (event, git_ref, sub) in [
                (
                    "pull_request",
                    "refs/pull/1/merge",
                    "repo:example/acme:pull_request",
                ),
                (
                    "push",
                    "refs/heads/main",
                    "repo:example/acme:ref:refs/heads/main",
                ),
            ] {
                let sign = |job: &str| {
                    sign_rs256_claims(
                        TEST_OIDC_KID,
                        &serde_json::json!({
                            "iss":issuer, "aud":format!("https://{host}"), "sub":sub,
                            "repository":"example/acme", "repository_owner":"example",
                            "ref":git_ref, "event_name":event, "sha":"synthetic-revision",
                            "exp":now_unix_secs()+300, "jti":format!("{event}:{job}")
                        }),
                    )
                };
                let seed = sign("seed");
                let documents = sign("documents");
                let verify = sign("verify");
                let (seed_result, doc_result, verify_result) = tokio::join!(
                    mint_at(state.clone(), seed_path, host, &seed),
                    mint_at(state.clone(), document_path, host, &documents),
                    mint_at(state.clone(), document_path, host, &verify),
                );
                for ((status, body), is_seed) in [
                    (seed_result, true),
                    (doc_result, false),
                    (verify_result, false),
                ] {
                    assert_eq!(status, StatusCode::OK);
                    let session = state
                        .sessions
                        .decode(body["token"].as_str().unwrap())
                        .unwrap();
                    assert!((1..=CI_SESSION_TTL_SECS).contains(&(session.exp - now_unix_secs())));
                    match session.scope {
                        Some(SessionScope::Seed(scope)) if is_seed => {
                            assert_eq!(scope.project_code, "acme");
                            assert_eq!(scope.dry_run_only, event == "pull_request");
                        }
                        Some(SessionScope::Document(scope)) if !is_seed => {
                            assert_eq!(scope.project_code, "acme");
                        }
                        _ => panic!("job received the wrong session scope"),
                    }
                }
                let (status, body) = mint_at(state.clone(), document_path, host, &seed).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED);
                assert_eq!(
                    body["message"],
                    "GitHub Actions OIDC token has already been exchanged"
                );
            }
        })
        .await;
    }

    async fn check_github_mint_brand() {
        use crate::test_support::{sign_rs256_claims, test_oidc_jwks_rsa, TEST_OIDC_KID};
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_firm_with_new_brand(&db, "vesta").await;
        project_at(&db, "https://github.com/example/acme", "vesta").await;
        let mut state = ci_state(db, "example/acme", "unused");
        let keys = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"keys": [test_oidc_jwks_rsa()]})),
            )
            .mount(&keys)
            .await;
        let issuer = "https://token.actions.test";
        state.github_oidc = GitHubOidc::jwks(issuer, keys.uri());
        let vesta = "staging.vestaestateplanning.com";
        let canonical = "staging.neonlaw.com";
        for path in ["/auth/ci/document-token", "/auth/ci/seed-token"] {
            for (host, audience, expected) in [
                (vesta, canonical, StatusCode::UNAUTHORIZED),
                (canonical, canonical, StatusCode::FORBIDDEN),
                (vesta, vesta, StatusCode::OK),
            ] {
                let token = sign_rs256_claims(
                    TEST_OIDC_KID,
                    &serde_json::json!({
                        "iss":issuer, "aud":format!("https://{audience}"), "sub":"repo:example/acme:ref:refs/heads/main",
                        "repository":"example/acme", "repository_owner":"example", "ref":"refs/heads/main", "event_name":"push",
                        "exp":now_unix_secs()+300, "jti":format!("{path}:{host}:{audience}")
                    }),
                );
                let (status, body) = mint_at(state.clone(), path, host, &token).await;
                assert_eq!(status, expected, "{body}");
                if expected == StatusCode::FORBIDDEN {
                    let message = body["message"].as_str().unwrap_or_default();
                    assert!(
                        message.contains("uses Brand `vesta`, not `neon`"),
                        "{message}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn the_seed_door_names_a_ci_seed_write_when_no_lawyer_dri_exists() {
        store::test_support::with_required_postgres(async {
            let postgres = store::application_store::ApplicationStore::uninitialized();
            project_with_no_lawyer_dri(&postgres, "no-dri-seed", "neon").await;
            let state = ci_state(postgres, "neon-law-staging/no-dri-seed", "seed-door-jti");

            let (status, body) = mint_request(state, "/auth/ci/seed-token").await;

            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                body["message"],
                "the live project has no lawyer-tier lawyer DRI to attribute a CI seed write to"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_document_door_names_verification_not_a_write_when_no_lawyer_dri_exists() {
        store::test_support::with_required_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            project_with_no_lawyer_dri(&application_store, "no-dri-document", "neon").await;
            let state = ci_state(
                application_store,
                "neon-law-staging/no-dri-document",
                "document-door-jti",
            );

            let (status, body) = mint_request(state, "/auth/ci/document-token").await;

            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                body["message"],
            "the live project has no lawyer-tier lawyer DRI to attribute CI document verification to"
            );
        })
        .await;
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
                canonical_host: CanonicalHost::new(Some("staging.neonlaw.com".to_string())),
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
                        .header("host", "staging.neonlaw.com")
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
                        .header("host", "staging.neonlaw.com")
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
