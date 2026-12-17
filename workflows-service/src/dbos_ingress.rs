//! Authenticated, internal handoff from the app to manually started DBOS work.
//!
//! Health remains anonymously readable. The POST handler requires a bearer
//! secret before decoding its bounded request body and checks the Project id
//! against the canonical code before admitting the workflow.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;

use crate::dbos_email_summary::EmailSummaryWorkflow;
use crate::dbos_finance_aggregate::{self, FinanceAggregateWorkflow, RunRequest};
use crate::dbos_inbound_message_alert::InboundMessageAlertWorkflow;
use crate::dbos_nightly_project_update::NightlyWorkflow;
use crate::dbos_project_slack::{self, LaneKey, LaneRequest, ProjectSlackWorkflow};
use crate::dbos_reconcile::ReconcileWorkflow;
use crate::dbos_social_publisher::{
    ReconcilerWorkflow, SocialPublishDbosError, SocialPublishWorkflow,
};
use crate::project_slack::{LaneError, MainPushRequest};

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_WORKFLOW_ID_BYTES: usize = 160;

#[derive(Clone)]
pub struct FinanceIngress {
    token: Arc<str>,
    starter: Arc<dyn FinanceStarter>,
}

#[derive(Clone, Default)]
pub struct WorkerIngress {
    pub manual_schedules: Option<ManualIngress>,
    pub finance: Option<FinanceIngress>,
    pub reconcile: Option<ReconcileIngress>,
    pub nightly_project_update: Option<NightlyIngress>,
    pub email_summary: Option<EmailSummaryIngress>,
    pub email_summary_recovery: Option<crate::dbos_email_summary::recovery::RecoveryIngress>,
    pub inbound_message_alert: Option<AlertIngress>,
    pub project_slack: Option<ProjectSlackIngress>,
    pub social_publisher: Option<SocialPublisherIngress>,
    pub social_reconciler: Option<SocialReconcilerIngress>,
    pub notation: Option<NotationIngress>,
    pub youtube_comments: Option<YoutubeIngress>,
    pub inbound_triage: Option<TriageIngress>,
    pub sandbox_credit_reset: Option<SandboxResetIngress>,
    pub deadline_slack_action: Option<DeadlineSlackActionIngress>,
}

/// Authenticated manual starts for schedules already owned by this executor.
#[derive(Clone)]
pub struct ManualIngress {
    pub token: Arc<str>,
    pub builtin: workflows::dbos_engine::ManualSchedules,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualStart {
    service: String,
    run_key: String,
}

fn require_active_service(service: &str) -> Result<(), StatusCode> {
    if store::disabled_billing::disabled_billing_service(service) {
        Err(StatusCode::GONE)
    } else {
        Ok(())
    }
}

async fn start_manual_schedule(
    State(ingress): State<ManualIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: ManualStart =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let key = request
        .run_key
        .strip_prefix("manual-")
        .ok_or(StatusCode::BAD_REQUEST)?;
    let id = uuid::Uuid::parse_str(key).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.run_key != format!("manual-{id}")
        || !matches!(
            request.service.as_str(),
            "BillingCanary"
                | "BillingDigest"
                | "NotationReset"
                | workflows::dbos_engine::assistant_chat_purge::WORKFLOW
        )
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    require_active_service(&request.service)?;
    let workflow_id = format!("{}:{}", request.service, request.run_key);
    if !ingress
        .builtin
        .start(&request.service, &workflow_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

#[derive(Clone)]
pub struct ReconcileIngress {
    token: Arc<str>,
    workflow: ReconcileWorkflow,
}

#[derive(Clone)]
pub struct NightlyIngress {
    token: Arc<str>,
    workflow: NightlyWorkflow,
}

#[derive(Clone)]
pub struct EmailSummaryIngress {
    token: Arc<str>,
    workflow: EmailSummaryWorkflow,
}

#[derive(Clone)]
pub struct AlertIngress {
    token: Arc<str>,
    workflow: InboundMessageAlertWorkflow,
}

#[derive(Clone)]
pub struct SocialPublisherIngress {
    token: Arc<str>,
    workflow: SocialPublishWorkflow,
    dbos: dbos::DBOS,
}

#[derive(Clone)]
pub struct SocialReconcilerIngress {
    token: Arc<str>,
    workflow: ReconcilerWorkflow,
}

#[derive(Clone)]
pub struct SandboxResetIngress {
    pub token: Arc<str>,
    pub workflow: crate::dbos_sandbox_reset::SandboxResetWorkflow,
}

/// The door that completes a Deadline from its Slack reminder (LAW-714).
/// The portal's Slack interactivity handler dispatches here after verifying
/// the callback's signature and authorizing the clicker; the workflow id is
/// the idempotency key, so a Slack redelivery joins the first run.
#[derive(Clone)]
pub struct DeadlineSlackActionIngress {
    token: Arc<str>,
    workflow: crate::deadline_slack_action::Workflow,
}

impl DeadlineSlackActionIngress {
    #[must_use]
    pub(crate) fn new(token: &str, workflow: crate::deadline_slack_action::Workflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

fn parse_deadline_slack_action(body: &[u8]) -> Option<crate::deadline_slack_action::Request> {
    let mut fields = std::collections::HashMap::new();
    for (name, value) in url::form_urlencoded::parse(body) {
        if fields.insert(name, value.into_owned()).is_some() {
            return None;
        }
    }
    let action = crate::deadline_slack_action::Request {
        project_id: fields.remove("project_id")?.parse().ok()?,
        deadline_id: fields.remove("deadline_id")?.parse().ok()?,
        actor_person_id: fields.remove("actor_person_id")?.parse().ok()?,
        actor_name: fields.remove("actor_name")?,
        channel_id: fields.remove("channel_id")?,
        message_ts: fields.remove("message_ts")?,
        revision: fields.remove("revision")?,
        portal_origin: fields.remove("portal_origin"),
        project_code: fields.remove("project_code")?,
    };
    let (seconds, micros) = action.message_ts.split_once('.')?;
    (fields.is_empty()
        && store::projects::is_valid_code(&action.project_code)
        && matches!(action.channel_id.as_bytes().first(), Some(b'C' | b'G'))
        && action.channel_id.len() <= 32
        && action
            .channel_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric())
        && seconds.parse::<u64>().is_ok()
        && micros.len() == 6
        && micros.bytes().all(|byte| byte.is_ascii_digit())
        && chrono::DateTime::parse_from_rfc3339(&action.revision).is_ok())
    .then_some(action)
}

async fn start_deadline_slack_action(
    State(ingress): State<DeadlineSlackActionIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request = parse_deadline_slack_action(&body).ok_or(StatusCode::BAD_REQUEST)?;
    let workflow_id = crate::deadline_slack_action::workflow_id(&request);
    ingress
        .workflow
        .start_with(
            request,
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

#[cfg(test)]
#[test]
fn slack_completion_ingress_accepts_only_valid_reminder_coordinates() {
    let body = b"project_id=00000000-0000-0000-0000-000000000001&deadline_id=00000000-0000-0000-0000-000000000002&actor_person_id=00000000-0000-0000-0000-000000000003&actor_name=Example+Lawyer&channel_id=CEXAMPLE&message_ts=1700000000.000100&revision=2026-12-12T18%3A00%3A00%2B00%3A00&project_code=example";
    assert!(parse_deadline_slack_action(body).is_some());
    let body = std::str::from_utf8(body).unwrap();
    for (original, invalid) in [
        ("CEXAMPLE", "DMESSAGE"),
        ("1700000000.000100", "1700000000"),
        ("2026-12-12T18%3A00%3A00%2B00%3A00", "current"),
        (
            "project_code=example",
            "project_code=example&project_code=other",
        ),
    ] {
        assert!(parse_deadline_slack_action(body.replace(original, invalid).as_bytes()).is_none());
    }
}

async fn start_sandbox_credit_reset(
    State(ingress): State<SandboxResetIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    require_active_service("SandboxCreditReset")?;
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: crate::dbos_sandbox_reset::SandboxResetStart =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.period != chrono::Utc::now().format("%Y-%m").to_string() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let workflow_id = format!("SandboxCreditReset:{}", request.period);
    ingress
        .workflow
        .start_with(
            request,
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

#[derive(Clone)]
pub struct TriageIngress {
    pub token: Arc<str>,
    pub workflow: crate::inbound_triage::TriageWorkflow,
    pub filing: crate::inbound_triage::FilingWorkflow,
}

async fn start_inbound_triage(
    State(ingress): State<TriageIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: workflows::InboundTriageRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let workflow_id = format!("InboundTriage:{}", request.message_id);
    ingress
        .workflow
        .start_with(
            request,
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

async fn start_approved_inbox_filing(
    State(ingress): State<TriageIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let approval = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let workflow_id = crate::inbound_triage::filing_workflow_id(&approval);
    ingress
        .filing
        .start_with(
            approval,
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

#[derive(Clone)]
pub struct YoutubeIngress {
    pub token: Arc<str>,
    pub workflow: crate::youtube_comments::PollWorkflow,
}

async fn start_youtube_comments(
    State(ingress): State<YoutubeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: crate::youtube_comments::PollRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let workflow_id = youtube_poll_workflow_id(&request.tick)?;
    ingress
        .workflow
        .start_with(
            request,
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

fn youtube_poll_workflow_id(tick: &str) -> Result<String, StatusCode> {
    let slot = chrono::NaiveDateTime::parse_from_str(tick, "%Y-%m-%d-%H-%M")
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if !chrono::Timelike::minute(&slot).is_multiple_of(15)
        || slot.format("%Y-%m-%d-%H-%M").to_string() != tick
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(format!("YoutubeCommentsPoller:{tick}"))
}

#[async_trait::async_trait]
trait FinanceStarter: Send + Sync {
    async fn start(&self, workflow_id: &str, request: RunRequest) -> Result<(), StartError>;
}

struct DbosFinanceStarter {
    workflow: FinanceAggregateWorkflow,
    dbos: dbos::DBOS,
    application_store: ApplicationStore,
    postgres: store::postgres::PostgresDb,
}

impl ReconcileIngress {
    #[must_use]
    pub fn new(token: String, workflow: ReconcileWorkflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

impl NightlyIngress {
    #[must_use]
    pub fn new(token: String, workflow: NightlyWorkflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

impl EmailSummaryIngress {
    #[must_use]
    pub fn new(token: String, workflow: EmailSummaryWorkflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

impl AlertIngress {
    #[must_use]
    pub fn new(token: String, workflow: InboundMessageAlertWorkflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

impl SocialPublisherIngress {
    #[must_use]
    pub fn new(token: String, workflow: SocialPublishWorkflow, dbos: dbos::DBOS) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
            dbos,
        }
    }
}

impl SocialReconcilerIngress {
    #[must_use]
    pub fn new(token: String, workflow: ReconcilerWorkflow) -> Self {
        Self {
            token: Arc::from(token),
            workflow,
        }
    }
}

/// The synchronous ingress for the `notation` DBOS port: the caller-facing
/// wire the Restate virtual object served, on the worker's health listener.
/// Transitions run the [`crate::dbos_notation::NotationTransition`] workflow
/// with `run` and return its result on the response; the two bodyless reads
/// answer straight from the stores. All routes require the bearer token —
/// unlike Restate Cloud, which authenticated by request signature at its
/// own ingress.
#[derive(Clone)]
pub struct NotationIngress {
    token: Arc<str>,
    dbos: dbos::DBOS,
    postgres: store::postgres::PostgresDb,
    workflow: crate::dbos_notation::NotationTransitionWorkflow,
}

impl NotationIngress {
    /// Construct after [`FinanceIngress::validate_token`] has passed —
    /// every authenticated ingress shares one validated token.
    #[must_use]
    pub fn new(
        token: String,
        dbos: dbos::DBOS,
        postgres: store::postgres::PostgresDb,
        workflow: crate::dbos_notation::NotationTransitionWorkflow,
    ) -> Self {
        Self {
            token: Arc::from(token),
            dbos,
            postgres,
            workflow,
        }
    }

    /// Per-route state: the kind token the route serves plus the shared
    /// handles. `Clone` because `add_routes` reuses one instance across
    /// the eight routes.
    fn route_state(&self, kind: workflows::MachineKind) -> NotationRouteState {
        NotationRouteState {
            kind,
            inner: self.clone(),
        }
    }
}

#[derive(Clone)]
struct NotationRouteState {
    kind: workflows::MachineKind,
    inner: NotationIngress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartError {
    ProjectNotFound,
    Conflict,
    StartFailed,
}

#[async_trait::async_trait]
impl FinanceStarter for DbosFinanceStarter {
    async fn start(&self, workflow_id: &str, request: RunRequest) -> Result<(), StartError> {
        let project = store::projects::find_by_id(&self.application_store, request.project_id)
            .await
            .map_err(|_| StartError::StartFailed)?
            .ok_or(StartError::ProjectNotFound)?;
        if project.code != request.project_code {
            return Err(StartError::ProjectNotFound);
        }
        claim_request_identity::<
            crate::dbos_finance_aggregate::FinanceAggregateReport,
            crate::dbos_finance_aggregate::FinanceAggregateError,
            RunRequest,
        >(
            &self.postgres,
            &self.dbos,
            workflow_id,
            "FinanceAggregate",
            &request,
        )
        .await?;
        self.workflow
            .start_with(
                request,
                dbos::StartOptions {
                    workflow_id: Some(workflow_id),
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| StartError::StartFailed)?;
        Ok(())
    }
}

pub(crate) fn request_fingerprint<T: serde::Serialize>(
    request: &T,
) -> Result<Vec<u8>, serde_json::Error> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(serde_json::to_vec(request)?).to_vec())
}

async fn claim_request_identity<O, E, T>(
    postgres: &store::postgres::PostgresDb,
    dbos: &dbos::DBOS,
    workflow_id: &str,
    workflow_name: &str,
    request: &T,
) -> Result<(), StartError>
where
    T: serde::Serialize,
{
    let fingerprint = request_fingerprint(request).map_err(|_| StartError::StartFailed)?;
    let existing: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT workflow_name, request_fingerprint FROM dbos_workflow_request WHERE workflow_id = $1",
    )
    .bind(workflow_id)
    .fetch_optional(postgres.pool())
    .await
    .map_err(|_| StartError::StartFailed)?;
    if let Some(existing) = existing {
        return if existing.0 == workflow_name && existing.1.as_slice() == fingerprint.as_slice() {
            Ok(())
        } else {
            Err(StartError::Conflict)
        };
    }
    let handle = dbos
        .retrieve_workflow::<O, E>(workflow_id)
        .map_err(|_| StartError::StartFailed)?;
    match handle.status().await {
        Ok(_) => {
            // A competing ingress may have committed its claim and started
            // DBOS after our first read. Re-read the claim before treating
            // this as an unclaimed legacy workflow.
            let claimed: Option<(String, Vec<u8>)> = sqlx::query_as(
                "SELECT workflow_name, request_fingerprint FROM dbos_workflow_request WHERE workflow_id = $1",
            )
            .bind(workflow_id)
            .fetch_optional(postgres.pool())
            .await
            .map_err(|_| StartError::StartFailed)?;
            return match claimed {
                Some(claimed)
                    if claimed.0 == workflow_name
                        && claimed.1.as_slice() == fingerprint.as_slice() =>
                {
                    Ok(())
                }
                // Mismatched claims and claimless legacy rows cannot be
                // rebound safely.
                Some(_) | None => Err(StartError::Conflict),
            };
        }
        Err(dbos::Error::WorkflowNotFound { .. }) => {}
        Err(_) => return Err(StartError::StartFailed),
    }
    sqlx::query(
        "INSERT INTO dbos_workflow_request (workflow_id, workflow_name, request_fingerprint) \
         VALUES ($1, $2, $3) ON CONFLICT (workflow_id) DO NOTHING",
    )
    .bind(workflow_id)
    .bind(workflow_name)
    .bind(fingerprint.as_slice())
    .execute(postgres.pool())
    .await
    .map_err(|_| StartError::StartFailed)?;
    let existing: (String, Vec<u8>) = sqlx::query_as(
        "SELECT workflow_name, request_fingerprint FROM dbos_workflow_request WHERE workflow_id = $1",
    )
    .bind(workflow_id)
    .fetch_one(postgres.pool())
    .await
    .map_err(|_| StartError::StartFailed)?;
    if existing.0 != workflow_name || existing.1.as_slice() != fingerprint.as_slice() {
        return Err(StartError::Conflict);
    }
    Ok(())
}

impl FinanceIngress {
    /// Validate the service credential before starting the DBOS worker.
    pub fn validate_token(token: &str) -> Result<(), &'static str> {
        if token.trim().is_empty() || token.len() > 4096 {
            return Err("NAVIGATOR_DBOS_INGRESS_TOKEN must be set when DBOS ingress is enabled");
        }
        Ok(())
    }

    /// Construct a dispatcher after [`Self::validate_token`] has succeeded.
    #[must_use]
    pub fn new(
        token: String,
        workflow: FinanceAggregateWorkflow,
        dbos: dbos::DBOS,
        application_store: ApplicationStore,
        postgres: store::postgres::PostgresDb,
    ) -> Self {
        Self {
            token: Arc::from(token),
            starter: Arc::new(DbosFinanceStarter {
                workflow,
                dbos,
                application_store,
                postgres,
            }),
        }
    }

    #[cfg(test)]
    fn with_starter(token: &str, starter: Arc<dyn FinanceStarter>) -> Self {
        Self {
            token: Arc::from(token),
            starter,
        }
    }
}

#[derive(Debug, Deserialize)]
struct FinanceRequest {
    workflow_id: String,
    request: RunRequest,
}

#[derive(Debug, Serialize)]
struct Accepted {
    workflow_id: String,
}

fn add_manual_route(router: Router, manual: Option<ManualIngress>) -> Router {
    if let Some(manual) = manual {
        router.route(
            "/internal/dbos/schedules",
            post(start_manual_schedule).with_state(manual),
        )
    } else {
        router
    }
}

fn add_social_publisher_routes(
    router: Router,
    publisher: Option<SocialPublisherIngress>,
) -> Router {
    let Some(publisher) = publisher else {
        return router;
    };
    router
        .route(
            "/internal/dbos/social-publisher",
            post(start_social_publisher).with_state(publisher.clone()),
        )
        .route(
            "/internal/dbos/social-publisher/status/{post_id}/{scheduled_at}",
            get(read_social_publisher_status).with_state(publisher),
        )
}

pub fn add_routes(router: Router, ingress: WorkerIngress) -> Router {
    let router = add_manual_route(router, ingress.manual_schedules);
    let router = if let Some(finance) = ingress.finance {
        router.route(
            "/internal/dbos/finance-aggregate",
            post(start_finance).with_state(finance),
        )
    } else {
        router
    };
    let router = if let Some(reconcile) = ingress.reconcile {
        router.route(
            "/internal/dbos/reconcile-invoices",
            post(start_reconcile).with_state(reconcile),
        )
    } else {
        router
    };
    let router = if let Some(nightly) = ingress.nightly_project_update {
        router.route(
            "/internal/dbos/nightly-project-update",
            post(start_nightly_project_update).with_state(nightly),
        )
    } else {
        router
    };
    let router = add_email_summary_routes(
        router,
        ingress.email_summary,
        ingress.email_summary_recovery,
    );
    let router = if let Some(alert) = ingress.inbound_message_alert {
        router.route(
            "/internal/dbos/inbound-message-alert",
            post(start_inbound_message_alert).with_state(alert),
        )
    } else {
        router
    };
    let router = if let Some(sandbox_reset) = ingress.sandbox_credit_reset {
        router.route(
            "/internal/dbos/sandbox-credit-reset",
            post(start_sandbox_credit_reset).with_state(sandbox_reset),
        )
    } else {
        router
    };
    let router = if let Some(action) = ingress.deadline_slack_action {
        router.route(
            "/internal/dbos/deadline-slack-action",
            post(start_deadline_slack_action).with_state(action),
        )
    } else {
        router
    };
    let router = if let Some(triage) = ingress.inbound_triage {
        router
            .route(
                "/internal/dbos/inbound-triage",
                post(start_inbound_triage).with_state(triage.clone()),
            )
            .route(
                "/internal/dbos/approved-inbox-filing",
                post(start_approved_inbox_filing).with_state(triage),
            )
    } else {
        router
    };
    let router = if let Some(youtube) = ingress.youtube_comments {
        router.route(
            "/internal/dbos/youtube-comments-poll",
            post(start_youtube_comments).with_state(youtube),
        )
    } else {
        router
    };
    let router = if let Some(project_slack) = ingress.project_slack {
        router.route(
            "/internal/dbos/project-slack",
            post(start_project_slack).with_state(project_slack),
        )
    } else {
        router
    };
    let router = add_social_publisher_routes(router, ingress.social_publisher);
    let router = if let Some(social_reconciler) = ingress.social_reconciler {
        router.route(
            "/internal/dbos/social-publish-reconciler",
            post(start_social_reconcile).with_state(social_reconciler),
        )
    } else {
        router
    };
    let router = if let Some(notation) = ingress.notation {
        add_notation_routes(router, &notation)
    } else {
        router
    };
    router.layer(axum::extract::DefaultBodyLimit::max(MAX_BODY_BYTES))
}

fn add_email_summary_routes(
    router: Router,
    summary: Option<EmailSummaryIngress>,
    recovery: Option<crate::dbos_email_summary::recovery::RecoveryIngress>,
) -> Router {
    let router = if let Some(summary) = summary {
        router.route(
            "/internal/dbos/email-summary",
            post(start_email_summary).with_state(summary),
        )
    } else {
        router
    };
    if let Some(recovery) = recovery {
        router.merge(crate::dbos_email_summary::recovery::router(recovery))
    } else {
        router
    }
}

/// Native Notation mutations, revision-bound approvals, and bodyless reads.
fn add_notation_routes(router: Router, notation: &NotationIngress) -> Router {
    router
        .route(
            "/notation/{notation_id}/questionnaire_start",
            post(notation_start)
                .with_state(notation.route_state(workflows::MachineKind::Questionnaire)),
        )
        .route(
            "/notation/{notation_id}/questionnaire_signal",
            post(notation_signal)
                .with_state(notation.route_state(workflows::MachineKind::Questionnaire)),
        )
        .route(
            "/notation/{notation_id}/questionnaire_back",
            post(notation_back)
                .with_state(notation.route_state(workflows::MachineKind::Questionnaire)),
        )
        .route(
            "/notation/{notation_id}/questionnaire_current_state",
            post(notation_current_state)
                .with_state(notation.route_state(workflows::MachineKind::Questionnaire)),
        )
        .route(
            "/notation/{notation_id}/workflow_start",
            post(notation_start).with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
        .route(
            "/notation/{notation_id}/workflow_signal",
            post(notation_signal)
                .with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
        .route(
            "/notation/{notation_id}/workflow_approve",
            post(notation_approve)
                .with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
        .route(
            "/notation/{notation_id}/workflow_approval_progress",
            post(notation_approval_progress)
                .with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
        .route(
            "/notation/{notation_id}/workflow_current_state",
            post(notation_current_state)
                .with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
        .route(
            "/notation/{notation_id}/workflow_events",
            post(notation_events)
                .with_state(notation.route_state(workflows::MachineKind::Workflow)),
        )
}

async fn start_finance(
    State(ingress): State<FinanceIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: FinanceRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_request(&request)?;
    ingress
        .starter
        .start(&request.workflow_id, request.request)
        .await
        .map_err(|error| match error {
            StartError::ProjectNotFound => StatusCode::NOT_FOUND,
            StartError::Conflict => StatusCode::CONFLICT,
            StartError::StartFailed => StatusCode::SERVICE_UNAVAILABLE,
        })?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

#[derive(Debug, Deserialize)]
struct ReconcileRequest {
    workflow_id: String,
}

async fn start_reconcile(
    State(ingress): State<ReconcileIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    require_active_service("ReconcileInvoices")?;
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: ReconcileRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_reconcile_request(&request)?;
    ingress
        .workflow
        .start_with(
            (),
            dbos::StartOptions {
                workflow_id: Some(&request.workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

async fn start_nightly_project_update(
    State(ingress): State<NightlyIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: ReconcileRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_nightly_request(&request)?;
    ingress
        .workflow
        .start_with(
            (),
            dbos::StartOptions {
                workflow_id: Some(&request.workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

#[derive(Clone)]
pub struct ProjectSlackIngress {
    token: Arc<str>,
    starter: Arc<dyn ProjectSlackStarter>,
}

#[async_trait::async_trait]
trait ProjectSlackStarter: Send + Sync {
    /// `workflow_id` is validated and parsed by the route; `project_id`
    /// names the Project whose lane the request rides.
    async fn start(
        &self,
        workflow_id: &str,
        project_id: uuid::Uuid,
        request: LaneRequest,
    ) -> Result<(), StartError>;
}

struct DbosProjectSlackStarter {
    workflow: ProjectSlackWorkflow,
    dbos: dbos::DBOS,
    postgres: store::postgres::PostgresDb,
}

#[async_trait::async_trait]
impl ProjectSlackStarter for DbosProjectSlackStarter {
    async fn start(
        &self,
        workflow_id: &str,
        project_id: uuid::Uuid,
        request: LaneRequest,
    ) -> Result<(), StartError> {
        store::postgres::projects::find_by_id_on(&self.postgres, project_id)
            .await
            .map_err(|_| StartError::StartFailed)?
            .ok_or(StartError::ProjectNotFound)?;
        let (kind, key) = dbos_project_slack::delivery_identity(&request);
        store::project_slack_deliveries::admission(&self.postgres, project_id, kind, &key)
            .await
            .map_err(|error| match error {
                store::project_slack_deliveries::DeliveryError::Unresolved
                | store::project_slack_deliveries::DeliveryError::InvalidEvent => {
                    StartError::Conflict
                }
                _ => StartError::StartFailed,
            })?;
        claim_request_identity::<(), LaneError, LaneRequest>(
            &self.postgres,
            &self.dbos,
            workflow_id,
            dbos_project_slack::WORKFLOW,
            &request,
        )
        .await?;
        self.workflow
            .start_with(
                request,
                dbos::StartOptions {
                    workflow_id: Some(workflow_id),
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| StartError::StartFailed)?;
        Ok(())
    }
}

impl ProjectSlackIngress {
    /// Construct a dispatcher after [`FinanceIngress::validate_token`] has
    /// succeeded — both doors share the one credential.
    #[must_use]
    pub fn new(
        token: String,
        workflow: ProjectSlackWorkflow,
        dbos: dbos::DBOS,
        _application_store: ApplicationStore,
        postgres: store::postgres::PostgresDb,
    ) -> Self {
        Self {
            token: Arc::from(token),
            starter: Arc::new(DbosProjectSlackStarter {
                workflow,
                dbos,
                postgres,
            }),
        }
    }

    #[cfg(test)]
    fn with_starter(token: &str, starter: Arc<dyn ProjectSlackStarter>) -> Self {
        Self {
            token: Arc::from(token),
            starter,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ProjectSlackRequest {
    workflow_id: String,
    /// Present exactly when the id names the main-push lane.
    #[serde(default)]
    event: Option<MainPushRequest>,
}

/// Parse and cross-check a Project Slack request: the id must name one of
/// the two lanes, the event must ride its lane, and the event must be the
/// shape the portal door relays.
fn validate_project_slack_request(
    request: &ProjectSlackRequest,
) -> Result<(uuid::Uuid, LaneRequest), StatusCode> {
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some((project_id, lane)) = dbos_project_slack::parse_workflow_id(&request.workflow_id)
    else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let lane_request = match (&lane, &request.event) {
        (LaneKey::ClientView, None) => LaneRequest::ClientView,
        (
            LaneKey::MainPush {
                short_sha,
                run_attempt,
            },
            Some(event),
        ) => {
            event.validate().map_err(|_| StatusCode::BAD_REQUEST)?;
            if *short_sha != event.short_sha || *run_attempt != event.run_attempt {
                return Err(StatusCode::BAD_REQUEST);
            }
            LaneRequest::MainPush(event.clone())
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    Ok((project_id, lane_request))
}

/// The Project Slack door: start (or join) the lane's workflow for one
/// event. The id is the idempotency key, so a relayed event that arrives
/// twice joins the first run instead of posting twice.
async fn start_project_slack(
    State(ingress): State<ProjectSlackIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: ProjectSlackRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let (project_id, lane_request) = validate_project_slack_request(&request)?;
    ingress
        .starter
        .start(&request.workflow_id, project_id, lane_request)
        .await
        .map_err(|error| match error {
            StartError::ProjectNotFound => StatusCode::NOT_FOUND,
            StartError::Conflict => StatusCode::CONFLICT,
            StartError::StartFailed => StatusCode::SERVICE_UNAVAILABLE,
        })?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Notation: the synchronous wire the Restate virtual object served.

/// The transition start body — the same fields the Restate handlers took.
#[derive(Debug, Deserialize)]
struct NotationStartBody {
    spec_yaml: String,
    #[serde(default)]
    ephemeral: bool,
}

/// The transition signal body. `value` carries the respondent's answer on
/// questionnaire signals; `acting_person_id` attributes the transition.
#[derive(Debug, Deserialize)]
struct NotationSignalBody {
    condition: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    acting_person_id: Option<uuid::Uuid>,
    #[serde(default)]
    ephemeral: bool,
}

/// The back body — one attributed undo.
#[derive(Debug, Deserialize)]
struct NotationBackBody {
    acting_person_id: uuid::Uuid,
}

/// The signal/back response — the caller's `SignalResponse`.
#[derive(Debug, Serialize)]
struct NotationStateResponse {
    next_state: String,
}

/// The `*_current_state` response — `state: null` when the machine has not
/// started, the same shape the Restate K/V reader produced.
#[derive(Debug, Serialize)]
struct NotationCurrentStateResponse {
    state: Option<String>,
}

/// The `*_events` response — the caller degrades failures to an empty list,
/// so a journal hiccup surfaces as `[]` with a 200, not an error.
#[derive(Debug, Serialize)]
struct NotationEventsResponse {
    events: Vec<workflows::WorkflowEvent>,
}

/// Map a synchronous transition failure to a status. Deterministic classes
/// are caller faults (4xx); store failures are the worker's (5xx); anything
/// the engine itself raised is a bug and says so.
fn notation_run_status(
    error: dbos::Error<crate::dbos_notation::NotationTransitionError>,
) -> StatusCode {
    use crate::dbos_notation::NotationTransitionError;
    match error {
        dbos::Error::Application(application) => match application {
            NotationTransitionError::Terminal(_) => StatusCode::BAD_REQUEST,
            NotationTransitionError::MachineMissing { .. } => StatusCode::NOT_FOUND,
            NotationTransitionError::LaneBusy { .. } => StatusCode::CONFLICT,
            NotationTransitionError::Store(_) => StatusCode::SERVICE_UNAVAILABLE,
        },
        dbos::Error::WorkflowNotFound { .. } => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Run one transition to completion and return its `next_state`. The run is
/// durable: a worker that dies mid-transition leaves a `PENDING` row a later
/// executor recovers. A fresh caller run is refused while the original
/// operation owns the Notation; repair resumes or forks that original run.
async fn notation_run(
    state: NotationRouteState,
    notation_id: uuid::Uuid,
    operation: crate::dbos_notation::Operation,
) -> Result<Json<NotationStateResponse>, (StatusCode, String)> {
    store::durable_object_handover::require_native_ownership(&state.inner.postgres)
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "handover unavailable".to_owned(),
            )
        })?;
    let report = state
        .inner
        .workflow
        .run(crate::dbos_notation::TransitionRequest {
            kind: state.kind,
            notation_id,
            operation,
        })
        .await
        .map_err(|error| {
            let status = notation_run_status(error);
            (status, status.to_string())
        })?;
    Ok(Json(NotationStateResponse {
        next_state: report.next_state,
    }))
}

/// Reject anything but a bodyless, Content-Type-less POST — the port of
/// Restate's `input_description: "none"` contract the callers pin with
/// `post_empty`.
fn enforce_bodyless(headers: &HeaderMap, body: &Bytes) -> Result<(), StatusCode> {
    if !body.is_empty() || headers.contains_key(axum::http::header::CONTENT_TYPE) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

fn notation_id_for(raw: &str) -> Result<uuid::Uuid, StatusCode> {
    uuid::Uuid::parse_str(raw).map_err(|_| StatusCode::BAD_REQUEST)
}

async fn notation_start(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<NotationStateResponse>, (StatusCode, String)> {
    if !authorized(&headers, &state.inner.token) {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    let notation_id = match notation_id_for(&notation_id) {
        Ok(notation_id) => notation_id,
        Err(status) => return Err((status, status.to_string())),
    };
    let body: NotationStartBody = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return Err((StatusCode::BAD_REQUEST, "bad body".into())),
    };
    notation_run(
        state,
        notation_id,
        crate::dbos_notation::Operation::Start {
            spec_yaml: body.spec_yaml,
            ephemeral: body.ephemeral,
        },
    )
    .await
}

async fn notation_signal(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<NotationStateResponse>, (StatusCode, String)> {
    if !authorized(&headers, &state.inner.token) {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    let notation_id = match notation_id_for(&notation_id) {
        Ok(notation_id) => notation_id,
        Err(status) => return Err((status, status.to_string())),
    };
    let body: NotationSignalBody = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return Err((StatusCode::BAD_REQUEST, "bad body".into())),
    };
    notation_run(
        state,
        notation_id,
        crate::dbos_notation::Operation::Signal {
            condition: body.condition,
            value: body.value,
            acting_person_id: body.acting_person_id,
            ephemeral: body.ephemeral,
        },
    )
    .await
}

#[derive(Deserialize)]
struct NotationApprovalBody {
    review_revision: i64,
    value: String,
    acting_person_id: Option<uuid::Uuid>,
}

async fn notation_approve(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    if !authorized(&headers, &state.inner.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let notation_id = notation_id_for(&notation_id)?;
    let body: NotationApprovalBody =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    store::durable_object_handover::require_native_ownership(&state.inner.postgres)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let workflow_id = notation_approval_id(notation_id, body.review_revision);
    state
        .inner
        .workflow
        .start_with(
            crate::dbos_notation::TransitionRequest {
                kind: state.kind,
                notation_id,
                operation: crate::dbos_notation::Operation::Approve {
                    review_revision: body.review_revision,
                    value: body.value,
                    acting_person_id: body.acting_person_id,
                },
            },
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(StatusCode::ACCEPTED)
}

fn notation_approval_id(notation_id: uuid::Uuid, review_revision: i64) -> String {
    format!("NotationApproval:{notation_id}:{review_revision}")
}

#[derive(Deserialize)]
struct ApprovalProgressRequest {
    review_revision: i64,
}

async fn notation_approval_progress(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Option<workflows::ApprovalProgress>>, StatusCode> {
    use workflows::ApprovalProgress;

    if !authorized(&headers, &state.inner.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let notation_id = notation_id_for(&notation_id)?;
    let body: ApprovalProgressRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    store::durable_object_handover::require_native_ownership(&state.inner.postgres)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let workflow_id = notation_approval_id(notation_id, body.review_revision);
    let handle = state
        .inner
        .dbos
        .retrieve_workflow::<
            crate::dbos_notation::TransitionReport,
            crate::dbos_notation::NotationTransitionError,
        >(&workflow_id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let progress = match handle.status().await {
        Ok(status) => match status.status.as_str() {
            "PENDING" | "ENQUEUED" | "DELAYED" | "SUSPENDED" => ApprovalProgress::Pending,
            "SUCCESS" => ApprovalProgress::Ready,
            _ => ApprovalProgress::Failed,
        },
        Err(dbos::Error::WorkflowNotFound { .. }) => return Ok(Json(None)),
        Err(_) => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    Ok(Json(Some(progress)))
}

async fn notation_back(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<NotationStateResponse>, (StatusCode, String)> {
    if !authorized(&headers, &state.inner.token) {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    let notation_id = match notation_id_for(&notation_id) {
        Ok(notation_id) => notation_id,
        Err(status) => return Err((status, status.to_string())),
    };
    let body: NotationBackBody = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return Err((StatusCode::BAD_REQUEST, "bad body".into())),
    };
    notation_run(
        state,
        notation_id,
        crate::dbos_notation::Operation::Back {
            acting_person_id: body.acting_person_id,
        },
    )
    .await
}

/// The bodyless current-state read — the port of the Restate K/V getter.
/// A machine that has not started answers `null`, exactly as the Restate
/// handler's K/V miss did.
async fn notation_current_state(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<NotationCurrentStateResponse>, StatusCode> {
    if !authorized(&headers, &state.inner.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    enforce_bodyless(&headers, &body)?;
    let notation_id = notation_id_for(&notation_id)?;
    store::durable_object_handover::require_native_ownership(&state.inner.postgres)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let machine = store::notation_machine_state::read(
        &state.inner.postgres,
        notation_id,
        state.kind.as_str(),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(NotationCurrentStateResponse {
        state: machine.map(|machine| machine.current_state),
    }))
}

/// The journal-backed events read. Restate never served this route — the
/// caller's `events()` degraded its 404 to an empty list — so this is a
/// strict improvement the caller consumes transparently.
async fn notation_events(
    State(state): State<NotationRouteState>,
    axum::extract::Path(notation_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<NotationEventsResponse>, StatusCode> {
    if !authorized(&headers, &state.inner.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    enforce_bodyless(&headers, &body)?;
    let notation_id = notation_id_for(&notation_id)?;
    store::durable_object_handover::require_native_ownership(&state.inner.postgres)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let events = store::notation_events::for_notation_on(&state.inner.postgres, notation_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(NotationEventsResponse {
        events: events
            .into_iter()
            .filter(|event| event.machine_kind == state.kind.as_str())
            .map(|event| workflows::WorkflowEvent {
                notation_id: event.notation_id,
                from: workflows::StateName::from(event.from_state.as_str()),
                to: workflows::StateName::from(event.to_state.as_str()),
                condition: event.condition,
                acting_person_id: Some(event.acting_person_id),
            })
            .collect(),
    }))
}

fn validate_reconcile_request(request: &ReconcileRequest) -> Result<(), StatusCode> {
    let Some(run_key) = request.workflow_id.strip_prefix("ReconcileInvoices:") else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES
        || (!run_key.starts_with("manual-")
            && chrono::NaiveDate::parse_from_str(run_key, "%Y-%m-%d").is_err())
        || (run_key.starts_with("manual-")
            && uuid::Uuid::parse_str(run_key.trim_start_matches("manual-")).is_err())
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

fn validate_nightly_request(request: &ReconcileRequest) -> Result<(), StatusCode> {
    let Some(run_key) = request.workflow_id.strip_prefix("NightlyProjectUpdate:") else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES
        || chrono::NaiveDate::parse_from_str(run_key, "%Y-%m-%d").is_err()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct EmailSummaryStart {
    workflow_id: String,
    request: workflows::EmailSummaryRequest,
}

#[derive(Debug, Deserialize)]
struct AlertStart {
    workflow_id: String,
    request: workflows::InboundMessageAlertRequest,
}

/// The event twins' ids are deterministic per Message/receipt — that
/// identity is the duplicate-delivery dedupe — so a caller may not split
/// the id from the payload it names.
fn validate_email_summary_request(request: &EmailSummaryStart) -> Result<(), StatusCode> {
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES
        || request.workflow_id != crate::dbos_email_summary::workflow_id(request.request.receipt_id)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

fn validate_alert_request(request: &AlertStart) -> Result<(), StatusCode> {
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Two id lanes name this route: the plain per-message id (delivery
    // dedupe) and the recovery lane's per-tick id, which re-attempts an
    // alert that already completed. Both must bind the id to the payload's
    // message_id so a caller cannot split one from the other.
    if request.workflow_id
        == crate::dbos_inbound_message_alert::workflow_id(request.request.message_id)
    {
        return Ok(());
    }
    let recovery = format!(
        "InboundMessageAlert:{}:recover:",
        request.request.message_id
    );
    let tick = request
        .workflow_id
        .strip_prefix(&recovery)
        .filter(|tick| !tick.trim().is_empty());
    if tick.is_some() {
        return Ok(());
    }
    Err(StatusCode::BAD_REQUEST)
}

fn validate_request(request: &FinanceRequest) -> Result<(), StatusCode> {
    let Some(run_id) = request.workflow_id.strip_prefix("FinanceAggregate:") else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if run_id.is_empty()
        || request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES
        || !run_id.starts_with("manual-")
        || uuid::Uuid::parse_str(run_id.trim_start_matches("manual-")).is_err()
        || !store::projects::is_valid_code(&request.request.project_code)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SocialPublishStart {
    workflow_id: String,
    request: SocialPublishStartRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SocialPublishStartRequest {
    post_id: uuid::Uuid,
    publish_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
struct SocialReconcileStart {
    workflow_id: String,
    request: crate::social_publisher::ReconcileRequest,
}

fn validate_social_reconcile_request(request: &SocialReconcileStart) -> Result<(), StatusCode> {
    // The id pins the slot the tick names: parse it back from the RFC3339
    // tick (`to_rfc3339()` in `fire`) and require the derived id to match.
    let slot = chrono::DateTime::parse_from_rfc3339(&request.request.tick)
        .ok()
        .map(chrono::DateTime::<chrono::Utc>::from);
    if request.workflow_id.len() > MAX_WORKFLOW_ID_BYTES
        || request.workflow_id
            != slot
                .map(crate::dbos_social_publisher::reconciler_workflow_id)
                .unwrap_or_default()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

async fn start_social_publisher(
    State(ingress): State<SocialPublisherIngress>,
    request: Request,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(request.headers(), &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    // JSON extraction uses the ingress router's bounded body limit.
    let Json(start) = Json::<SocialPublishStart>::from_request(request, &ingress)
        .await
        .map_err(|error| {
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            }
        })?;
    let SocialPublishStartRequest {
        post_id,
        publish_at,
    } = start.request;
    let workflow_id = crate::dbos_social_publisher::publisher_workflow_id(post_id, publish_at);
    if start.workflow_id.len() > MAX_WORKFLOW_ID_BYTES || start.workflow_id != workflow_id {
        return Err(StatusCode::BAD_REQUEST);
    }
    ingress
        .workflow
        .start_with(
            workflows::SocialPublishRequest {
                post_id,
                publish_at,
            },
            dbos::StartOptions {
                workflow_id: Some(&workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { workflow_id })))
}

async fn read_social_publisher_status(
    State(ingress): State<SocialPublisherIngress>,
    headers: HeaderMap,
    Path((post_id, scheduled_at)): Path<(uuid::Uuid, i64)>,
) -> Result<Json<workflows::social_publish::SocialPublishStatus>, StatusCode> {
    use dbos::sysdb::types::WorkflowState;
    use workflows::social_publish::{SocialPublishStatus, SocialWorkflowState};
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let scheduled_at =
        chrono::DateTime::from_timestamp(scheduled_at, 0).ok_or(StatusCode::BAD_REQUEST)?;
    let workflow_id = workflows::trigger::social_publisher_workflow_id(post_id, scheduled_at);
    let handle = ingress
        .dbos
        .retrieve_workflow::<workflows::SocialPublishReport, SocialPublishDbosError>(&workflow_id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let status = handle.status().await.map_err(|error| match error {
        dbos::Error::WorkflowNotFound { .. } => StatusCode::NOT_FOUND,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })?;
    let (state, failure) =
        match status.status {
            WorkflowState::Enqueued | WorkflowState::Delayed => (SocialWorkflowState::Queued, None),
            WorkflowState::Success => (SocialWorkflowState::Succeeded, None),
            WorkflowState::Cancelled => (SocialWorkflowState::Cancelled, None),
            WorkflowState::MaxRecoveryAttemptsExceeded => (
                SocialWorkflowState::Failed,
                Some("The workflow exhausted its recovery attempts.".into()),
            ),
            WorkflowState::Error => {
                // Only a typed application error may cross the worker boundary.
                // The timeout bounds a concurrent recovery back into a running state.
                let reason =
                    match tokio::time::timeout(std::time::Duration::from_secs(1), handle.result())
                        .await
                    {
                        Ok(Err(dbos::Error::Application(reason))) => reason.to_string(),
                        _ => "The publication workflow failed.".into(),
                    };
                (SocialWorkflowState::Failed, Some(reason))
            }
            // Pending, Suspended, and any state this DBOS build does not know are still running.
            _ => (SocialWorkflowState::Running, None),
        };
    Ok(Json(SocialPublishStatus {
        workflow_id,
        state,
        failure,
    }))
}

async fn start_social_reconcile(
    State(ingress): State<SocialReconcilerIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: SocialReconcileStart =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_social_reconcile_request(&request)?;
    ingress
        .workflow
        .start_with(
            request.request,
            dbos::StartOptions {
                workflow_id: Some(&request.workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

pub(crate) async fn claim_summary_recovery_request(
    postgres: &store::postgres::PostgresDb,
    dbos: &dbos::DBOS,
    workflow_id: &str,
    request: &crate::dbos_email_summary::recovery::RecoveryInput,
) -> Result<(), StatusCode> {
    claim_request_identity::<
        crate::dbos_email_summary::recovery::RecoveryReport,
        crate::dbos_email_summary::recovery::RecoveryError,
        _,
    >(
        postgres,
        dbos,
        workflow_id,
        crate::dbos_email_summary::recovery::WORKFLOW,
        request,
    )
    .await
    .map_err(|error| match error {
        StartError::Conflict => StatusCode::CONFLICT,
        StartError::ProjectNotFound => StatusCode::NOT_FOUND,
        StartError::StartFailed => StatusCode::SERVICE_UNAVAILABLE,
    })
}

async fn start_email_summary(
    State(ingress): State<EmailSummaryIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: EmailSummaryStart =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_email_summary_request(&request)?;
    ingress
        .workflow
        .start_with(
            request.request,
            dbos::StartOptions {
                workflow_id: Some(&request.workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

async fn start_inbound_message_alert(
    State(ingress): State<AlertIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Accepted>), StatusCode> {
    if !authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let request: AlertStart = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate_alert_request(&request)?;
    ingress
        .workflow
        .start_with(
            request.request,
            dbos::StartOptions {
                workflow_id: Some(&request.workflow_id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(Accepted {
            workflow_id: request.workflow_id,
        }),
    ))
}

pub(crate) fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(value) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };
    constant_time_eq(value.as_bytes(), token.as_bytes())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or_default()
                ^ right.get(index).copied().unwrap_or_default(),
        );
    }
    difference == 0
}

#[must_use]
pub fn workflow_id_for_run(run_id: &str) -> String {
    dbos_finance_aggregate::workflow_id(run_id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Body;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Request, StatusCode};
    use serde_json::json;
    use tower::ServiceExt;

    use super::{
        add_routes, authorized, constant_time_eq, enforce_bodyless, notation_id_for,
        notation_run_status, validate_alert_request, validate_email_summary_request,
        validate_nightly_request, validate_project_slack_request, validate_reconcile_request,
        validate_request, workflow_id_for_run, AlertStart, EmailSummaryStart, FinanceIngress,
        FinanceRequest, FinanceStarter, NightlyIngress, ProjectSlackIngress, ProjectSlackRequest,
        ProjectSlackStarter, ReconcileIngress, ReconcileRequest, StartError, WorkerIngress,
    };
    use crate::dbos_finance_aggregate::RunRequest;
    use crate::dbos_project_slack;
    use crate::dbos_project_slack::LaneRequest;
    use crate::project_slack::{CiOutcome, MainPushRequest};

    #[derive(Default)]
    struct Starts(AtomicUsize);

    #[async_trait::async_trait]
    impl FinanceStarter for Starts {
        async fn start(&self, _workflow_id: &str, _request: RunRequest) -> Result<(), StartError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn request(workflow_id: &str) -> FinanceRequest {
        FinanceRequest {
            workflow_id: workflow_id.into(),
            request: RunRequest {
                project_id: uuid::Uuid::nil(),
                project_code: "sample-firm".into(),
                parameters: None,
            },
        }
    }

    #[test]
    fn missing_and_wrong_bearer_values_are_denied() {
        assert!(!authorized(&HeaderMap::new(), "expected-secret"));
        let invalid = [(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer wrong-secret"),
        )]
        .into_iter()
        .collect();
        assert!(!authorized(&invalid, "expected-secret"));
        let valid = [(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer expected-secret"),
        )]
        .into_iter()
        .collect();
        assert!(authorized(&valid, "expected-secret"));
    }

    #[test]
    fn request_identity_must_name_only_a_bounded_finance_run_and_valid_project() {
        const RUN_ID: &str = "manual-0190e0d0-0000-7000-8000-000000000001";
        assert!(validate_request(&request(&format!("FinanceAggregate:{RUN_ID}"))).is_ok());
        assert_eq!(
            validate_request(&request(&format!("ReconcileInvoices:{RUN_ID}"))),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            validate_request(&request(&format!(
                "FinanceAggregate:manual-{}",
                "a".repeat(200)
            ))),
            Err(StatusCode::BAD_REQUEST)
        );
        let mut invalid_project = request(&format!("FinanceAggregate:{RUN_ID}"));
        invalid_project.request.project_code = "new".into();
        assert_eq!(
            validate_request(&invalid_project),
            Err(StatusCode::BAD_REQUEST)
        );
    }

    #[test]
    fn nightly_project_update_ingress_accepts_only_a_namespaced_utc_date() {
        assert!(validate_nightly_request(&ReconcileRequest {
            workflow_id: "NightlyProjectUpdate:2026-10-22".into(),
        })
        .is_ok());
        for workflow_id in [
            "NightlyProjectUpdate:2026-02-30",
            "NightlyProjectUpdate:2026-10-22T05:55",
            "ReconcileInvoices:2026-10-22",
            "NightlyProjectUpdate:2026-10-22:extra",
        ] {
            assert_eq!(
                validate_nightly_request(&ReconcileRequest {
                    workflow_id: workflow_id.into(),
                }),
                Err(StatusCode::BAD_REQUEST),
                "unexpectedly accepted {workflow_id}"
            );
        }
    }

    #[test]
    fn youtube_poll_keys_one_run_to_a_canonical_tick() {
        assert_eq!(
            super::youtube_poll_workflow_id("2026-11-08-10-15").as_deref(),
            Ok("YoutubeCommentsPoller:2026-11-08-10-15")
        );
        for tick in [
            "2026-02-30-10-15",
            "2026-11-8-10-15",
            "2026-11-08-24-15",
            "",
        ] {
            assert_eq!(
                super::youtube_poll_workflow_id(tick),
                Err(StatusCode::BAD_REQUEST)
            );
        }
    }

    #[test]
    fn reconcile_handoff_accepts_only_manual_or_daily_reconcile_ids() {
        assert!(validate_reconcile_request(&ReconcileRequest {
            workflow_id: "ReconcileInvoices:2026-10-22".into(),
        })
        .is_ok());
        assert!(validate_reconcile_request(&ReconcileRequest {
            workflow_id: "ReconcileInvoices:manual-0190e0d0-0000-7000-8000-000000000001".into(),
        })
        .is_ok());
        assert_eq!(
            validate_reconcile_request(&ReconcileRequest {
                workflow_id: "Archives:2026-10-22".into(),
            }),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            validate_reconcile_request(&ReconcileRequest {
                workflow_id: "ReconcileInvoices:manual-not-a-uuid".into(),
            }),
            Err(StatusCode::BAD_REQUEST)
        );
    }

    fn email_summary_start(receipt_id: uuid::Uuid) -> EmailSummaryStart {
        let digest = "a".repeat(64);
        EmailSummaryStart {
            workflow_id: crate::dbos_email_summary::workflow_id(receipt_id),
            request: workflows::EmailSummaryRequest {
                receipt_id,
                matter_project_id: None,
                project_id: "synthetic-project".into(),
                channel_id: "C-SYNTHETIC".into(),
                gemini: workflows::EmailSummaryRunConfig::new(
                    workflows::SummaryProvider::Gemini,
                    "summary-model",
                    "global",
                    "summary-v1",
                    &digest,
                )
                .expect("valid test config"),
            },
        }
    }

    #[test]
    fn event_routes_bind_the_workflow_id_to_the_payload_it_names() {
        let mut email = email_summary_start(uuid::Uuid::now_v7());
        assert!(validate_email_summary_request(&email).is_ok());
        email.workflow_id = format!("EmailSummary:{}", uuid::Uuid::now_v7());
        assert_eq!(
            validate_email_summary_request(&email),
            Err(StatusCode::BAD_REQUEST)
        );
        email.workflow_id = "ReconcileInvoices:2026-10-22".into();
        assert_eq!(
            validate_email_summary_request(&email),
            Err(StatusCode::BAD_REQUEST)
        );

        let message_id = uuid::Uuid::now_v7();
        let alert = AlertStart {
            workflow_id: crate::dbos_inbound_message_alert::workflow_id(message_id),
            request: workflows::InboundMessageAlertRequest { message_id },
        };
        assert!(validate_alert_request(&alert).is_ok());
        let mismatched = AlertStart {
            workflow_id: crate::dbos_inbound_message_alert::workflow_id(uuid::Uuid::now_v7()),
            request: workflows::InboundMessageAlertRequest { message_id },
        };
        assert_eq!(
            validate_alert_request(&mismatched),
            Err(StatusCode::BAD_REQUEST)
        );

        // The recovery lane re-attempts an alert that already completed:
        // a per-tick id, still bound to the payload's message_id.
        let tick = "2026-11-03-04-11";
        let recovered = AlertStart {
            workflow_id: workflows::trigger::inbound_message_alert_recovery_workflow_id(
                message_id, tick,
            ),
            request: workflows::InboundMessageAlertRequest { message_id },
        };
        assert!(validate_alert_request(&recovered).is_ok());
        let split = AlertStart {
            workflow_id: workflows::trigger::inbound_message_alert_recovery_workflow_id(
                uuid::Uuid::now_v7(),
                tick,
            ),
            request: workflows::InboundMessageAlertRequest { message_id },
        };
        assert_eq!(validate_alert_request(&split), Err(StatusCode::BAD_REQUEST));
        let malformed = AlertStart {
            workflow_id: format!("InboundMessageAlert:{message_id}:recover:"),
            request: workflows::InboundMessageAlertRequest { message_id },
        };
        assert_eq!(
            validate_alert_request(&malformed),
            Err(StatusCode::BAD_REQUEST)
        );
    }

    #[tokio::test]
    async fn unauthorized_body_never_starts_a_workflow_and_valid_retries_keep_the_id() {
        let starts = Arc::new(Starts::default());
        let router = add_routes(
            axum::Router::new(),
            WorkerIngress {
                finance: Some(FinanceIngress::with_starter(
                    "expected-secret",
                    starts.clone(),
                )),
                ..WorkerIngress::default()
            },
        );
        let body = serde_json::to_vec(&json!({
            "workflow_id": "FinanceAggregate:manual-0190e0d0-0000-7000-8000-000000000001",
            "request": {
                "project_id": uuid::Uuid::nil(),
                "project_code": "sample-firm"
            }
        }))
        .unwrap();
        let unauthorized = Request::builder()
            .method("POST")
            .uri("/internal/dbos/finance-aggregate")
            .body(Body::from("{malformed"))
            .unwrap();
        assert_eq!(
            router.clone().oneshot(unauthorized).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(starts.0.load(Ordering::SeqCst), 0);

        let wrong_workflow = Request::builder()
            .method("POST")
            .uri("/internal/dbos/finance-aggregate")
            .header("authorization", "Bearer expected-secret")
            .body(Body::from(
                String::from_utf8(body.clone())
                    .unwrap()
                    .replace("FinanceAggregate:", "ReconcileInvoices:"),
            ))
            .unwrap();
        assert_eq!(
            router
                .clone()
                .oneshot(wrong_workflow)
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(starts.0.load(Ordering::SeqCst), 0);

        for _ in 0..2 {
            let valid = Request::builder()
                .method("POST")
                .uri("/internal/dbos/finance-aggregate")
                .header("authorization", "Bearer expected-secret")
                .body(Body::from(body.clone()))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(valid).await.unwrap().status(),
                StatusCode::ACCEPTED
            );
        }
        assert_eq!(starts.0.load(Ordering::SeqCst), 2);
        // DBOS's real-PG integration test proves these same stable IDs join
        // one durable workflow; the route forwards the exact ID each retry.
    }

    /// A starter that always fails the same way, to pin each status mapping.
    struct Refuses(StartError);

    #[async_trait::async_trait]
    impl FinanceStarter for Refuses {
        async fn start(&self, _workflow_id: &str, _request: RunRequest) -> Result<(), StartError> {
            Err(self.0)
        }
    }

    async fn post(
        router: &axum::Router,
        uri: &str,
        bearer: Option<&str>,
        body: &str,
    ) -> StatusCode {
        let mut request = Request::builder().method("POST").uri(uri);
        if let Some(bearer) = bearer {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        router
            .clone()
            .oneshot(request.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap()
            .status()
    }

    const FINANCE_BODY: &str = r#"{"workflow_id":"FinanceAggregate:manual-0190e0d0-0000-7000-8000-000000000001","request":{"project_id":"00000000-0000-0000-0000-000000000000","project_code":"sample-firm"}}"#;

    #[test]
    fn token_validation_refuses_blank_and_oversized_secrets() {
        assert!(FinanceIngress::validate_token("worker-secret").is_ok());
        for token in [String::new(), "   ".to_owned(), "a".repeat(4097)] {
            assert_eq!(
                FinanceIngress::validate_token(&token),
                Err("NAVIGATOR_DBOS_INGRESS_TOKEN must be set when DBOS ingress is enabled")
            );
        }
    }

    #[test]
    fn bearer_comparison_needs_the_scheme_and_the_whole_secret() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secret-longer"));
        assert!(!constant_time_eq(b"", b"secret"));
        let basic = [(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Basic expected-secret"),
        )]
        .into_iter()
        .collect();
        assert!(!authorized(&basic, "expected-secret"));
        assert_eq!(
            workflow_id_for_run("manual-0190e0d0-0000-7000-8000-000000000001"),
            "FinanceAggregate:manual-0190e0d0-0000-7000-8000-000000000001"
        );
    }

    #[test]
    fn finance_ids_must_be_manual_uuid_runs() {
        for workflow_id in [
            "FinanceAggregate:",
            "FinanceAggregate:2026-10-22",
            "FinanceAggregate:manual-not-a-uuid",
        ] {
            assert_eq!(
                validate_request(&request(workflow_id)),
                Err(StatusCode::BAD_REQUEST),
                "unexpectedly accepted {workflow_id}"
            );
        }
        assert_eq!(
            validate_reconcile_request(&ReconcileRequest {
                workflow_id: "ReconcileInvoices:2026-13-01".into(),
            }),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            validate_nightly_request(&ReconcileRequest {
                workflow_id: format!("NightlyProjectUpdate:{}", "9".repeat(200)),
            }),
            Err(StatusCode::BAD_REQUEST)
        );
    }

    #[tokio::test]
    async fn a_worker_without_enabled_workflows_exposes_no_start_route() {
        let router = add_routes(axum::Router::new(), WorkerIngress::default());
        for uri in [
            "/internal/dbos/finance-aggregate",
            "/internal/dbos/reconcile-invoices",
            "/internal/dbos/nightly-project-update",
            "/internal/dbos/project-slack",
        ] {
            assert_eq!(
                post(&router, uri, Some("anything"), "{}").await,
                StatusCode::NOT_FOUND
            );
        }
    }

    #[tokio::test]
    async fn finance_start_failures_map_to_distinct_statuses() {
        for (error, status) in [
            (StartError::ProjectNotFound, StatusCode::NOT_FOUND),
            (StartError::Conflict, StatusCode::CONFLICT),
            (StartError::StartFailed, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let router = add_routes(
                axum::Router::new(),
                WorkerIngress {
                    finance: Some(FinanceIngress::with_starter(
                        "expected-secret",
                        Arc::new(Refuses(error)),
                    )),
                    ..WorkerIngress::default()
                },
            );
            assert_eq!(
                post(
                    &router,
                    "/internal/dbos/finance-aggregate",
                    Some("expected-secret"),
                    FINANCE_BODY
                )
                .await,
                status
            );
            assert_eq!(
                post(
                    &router,
                    "/internal/dbos/finance-aggregate",
                    Some("expected-secret"),
                    "{not json"
                )
                .await,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused_before_it_is_decoded() {
        let starts = Arc::new(Starts::default());
        let router = add_routes(
            axum::Router::new(),
            WorkerIngress {
                finance: Some(FinanceIngress::with_starter(
                    "expected-secret",
                    starts.clone(),
                )),
                ..WorkerIngress::default()
            },
        );
        let oversized = format!(r#"{{"workflow_id":"{}"}}"#, "a".repeat(17 * 1024));
        assert_eq!(
            post(
                &router,
                "/internal/dbos/finance-aggregate",
                Some("expected-secret"),
                &oversized
            )
            .await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(starts.0.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn reconcile_and_nightly_routes_authenticate_then_validate_then_start() {
        let router = add_routes(
            axum::Router::new(),
            WorkerIngress {
                finance: None,
                reconcile: Some(ReconcileIngress::new(
                    "worker-secret".into(),
                    crate::dbos_reconcile::unlaunched_workflow(),
                )),
                nightly_project_update: Some(NightlyIngress::new(
                    "worker-secret".into(),
                    crate::dbos_nightly_project_update::unlaunched_workflow().await,
                )),
                ..WorkerIngress::default()
            },
        );
        for (uri, valid, foreign) in [
            (
                "/internal/dbos/reconcile-invoices",
                r#"{"workflow_id":"ReconcileInvoices:2026-10-22"}"#,
                r#"{"workflow_id":"NightlyProjectUpdate:2026-10-22"}"#,
            ),
            (
                "/internal/dbos/nightly-project-update",
                r#"{"workflow_id":"NightlyProjectUpdate:2026-10-22"}"#,
                r#"{"workflow_id":"ReconcileInvoices:2026-10-22"}"#,
            ),
        ] {
            assert_eq!(
                post(&router, uri, None, valid).await,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                post(&router, uri, Some("wrong-secret"), valid).await,
                StatusCode::UNAUTHORIZED
            );
            if uri == "/internal/dbos/reconcile-invoices" {
                for body in ["{not json", foreign, valid] {
                    assert_eq!(
                        post(&router, uri, Some("worker-secret"), body).await,
                        StatusCode::GONE
                    );
                }
                continue;
            }
            assert_eq!(
                post(&router, uri, Some("worker-secret"), "{not json").await,
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                post(&router, uri, Some("worker-secret"), foreign).await,
                StatusCode::BAD_REQUEST
            );
            // A well-formed, authenticated request reaches DBOS; an executor
            // that cannot start it answers "try again", never "accepted".
            assert_eq!(
                post(&router, uri, Some("worker-secret"), valid).await,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
    }

    fn push(short_sha: &str, run_attempt: u32) -> MainPushRequest {
        MainPushRequest {
            short_sha: short_sha.to_string(),
            run_url: "https://github.com/an-organization/sample-push/actions/runs/1".to_string(),
            author_login: "octocat".to_string(),
            gate: CiOutcome::Pass,
            publish: Some(CiOutcome::Skipped),
            run_attempt,
            subject: None,
            pull_request_number: None,
        }
    }

    #[test]
    fn a_project_slack_request_must_name_one_lane_with_the_matching_event() {
        let project = uuid::Uuid::now_v7();
        let client_view = ProjectSlackRequest {
            workflow_id: dbos_project_slack::client_view_workflow_id(project),
            event: None,
        };
        assert_eq!(
            validate_project_slack_request(&client_view).expect("client view"),
            (project, LaneRequest::ClientView)
        );

        let id = dbos_project_slack::main_push_workflow_id(project, &push("abc1234", 1));
        let main_push = ProjectSlackRequest {
            workflow_id: id,
            event: Some(push("abc1234", 1)),
        };
        let (parsed_project, lane_request) =
            validate_project_slack_request(&main_push).expect("main push");
        assert_eq!(parsed_project, project);
        assert_eq!(lane_request, LaneRequest::MainPush(push("abc1234", 1)));

        // The event must ride its lane: a different sha or attempt in the
        // event than the id names would let one relayed event shadow another.
        let mismatch = ProjectSlackRequest {
            workflow_id: main_push.workflow_id.clone(),
            event: Some(push("def5678", 1)),
        };
        assert_eq!(
            validate_project_slack_request(&mismatch),
            Err(StatusCode::BAD_REQUEST)
        );
        let mismatched_attempt = ProjectSlackRequest {
            workflow_id: main_push.workflow_id.clone(),
            event: Some(push("abc1234", 2)),
        };
        assert_eq!(
            validate_project_slack_request(&mismatched_attempt),
            Err(StatusCode::BAD_REQUEST)
        );

        // A client-view lane carries no event; a main-push lane carries one.
        let view_with_event = ProjectSlackRequest {
            workflow_id: dbos_project_slack::client_view_workflow_id(project),
            event: Some(push("abc1234", 1)),
        };
        assert_eq!(
            validate_project_slack_request(&view_with_event),
            Err(StatusCode::BAD_REQUEST)
        );
        let viewless_push = ProjectSlackRequest {
            workflow_id: main_push.workflow_id.clone(),
            event: None,
        };
        assert_eq!(
            validate_project_slack_request(&viewless_push),
            Err(StatusCode::BAD_REQUEST)
        );

        // Not a Project Slack id at all, or malformed within it.
        for workflow_id in [
            "FinanceAggregate:manual-0190e0d0-0000-7000-8000-000000000001".to_string(),
            format!("ProjectSlack:{}:not-a-lane", project.simple()),
            format!("ProjectSlack:{}:abc1234:x", project.simple()),
        ] {
            let foreign = ProjectSlackRequest {
                workflow_id,
                event: None,
            };
            assert_eq!(
                validate_project_slack_request(&foreign),
                Err(StatusCode::BAD_REQUEST)
            );
        }
    }

    struct StartsProjectSlack(AtomicUsize);

    #[async_trait::async_trait]
    impl ProjectSlackStarter for StartsProjectSlack {
        async fn start(
            &self,
            _workflow_id: &str,
            _project_id: uuid::Uuid,
            _request: LaneRequest,
        ) -> Result<(), StartError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// A starter that always fails the same way, to pin each status mapping.
    struct RefusesProjectSlack(StartError);

    #[async_trait::async_trait]
    impl ProjectSlackStarter for RefusesProjectSlack {
        async fn start(
            &self,
            _workflow_id: &str,
            _project_id: uuid::Uuid,
            _request: LaneRequest,
        ) -> Result<(), StartError> {
            Err(self.0)
        }
    }

    const PROJECT_SLACK_BODY: &str = r#"{"workflow_id":"ProjectSlack:0190e0d0-0000-7000-8000-0000000000aa:abc1234:1","event":{"short_sha":"abc1234","run_url":"https://github.com/an-organization/sample-push/actions/runs/1","author_login":"octocat","gate":"pass","run_attempt":1}}"#;

    #[tokio::test]
    async fn the_project_slack_route_authenticates_then_validates_then_starts() {
        let starts = Arc::new(StartsProjectSlack(AtomicUsize::new(0)));
        let router = add_routes(
            axum::Router::new(),
            WorkerIngress {
                project_slack: Some(ProjectSlackIngress::with_starter(
                    "worker-secret",
                    starts.clone(),
                )),
                ..WorkerIngress::default()
            },
        );
        assert_eq!(
            post(
                &router,
                "/internal/dbos/project-slack",
                None,
                PROJECT_SLACK_BODY
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            post(
                &router,
                "/internal/dbos/project-slack",
                Some("wrong-secret"),
                PROJECT_SLACK_BODY
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            post(
                &router,
                "/internal/dbos/project-slack",
                Some("worker-secret"),
                "{not json"
            )
            .await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(starts.0.load(Ordering::SeqCst), 0);

        // An event whose fields do not match its workflow id is refused.
        let mismatched = r#"{"workflow_id":"ProjectSlack:0190e0d0-0000-7000-8000-0000000000aa:abc1234:1","event":{"short_sha":"def5678","run_url":"https://github.com/an-organization/sample-push/actions/runs/1","author_login":"octocat","gate":"pass","run_attempt":1}}"#;
        assert_eq!(
            post(
                &router,
                "/internal/dbos/project-slack",
                Some("worker-secret"),
                mismatched
            )
            .await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(starts.0.load(Ordering::SeqCst), 0);

        for _ in 0..2 {
            assert_eq!(
                post(
                    &router,
                    "/internal/dbos/project-slack",
                    Some("worker-secret"),
                    PROJECT_SLACK_BODY
                )
                .await,
                StatusCode::ACCEPTED
            );
        }
        assert_eq!(starts.0.load(Ordering::SeqCst), 2);
        // The route forwards every accepted delivery; joining repeated ids
        // into one durable run is the claim layer's work, proven against
        // PostgreSQL in the integration suite.
    }

    #[tokio::test]
    async fn project_slack_start_failures_map_to_distinct_statuses() {
        for (error, status) in [
            (StartError::ProjectNotFound, StatusCode::NOT_FOUND),
            (StartError::Conflict, StatusCode::CONFLICT),
            (StartError::StartFailed, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let router = add_routes(
                axum::Router::new(),
                WorkerIngress {
                    project_slack: Some(ProjectSlackIngress::with_starter(
                        "expected-secret",
                        Arc::new(RefusesProjectSlack(error)),
                    )),
                    ..WorkerIngress::default()
                },
            );
            assert_eq!(
                post(
                    &router,
                    "/internal/dbos/project-slack",
                    Some("expected-secret"),
                    PROJECT_SLACK_BODY
                )
                .await,
                status
            );
        }
    }

    #[test]
    fn bodyless_reads_reject_a_body_or_a_content_type() {
        // The port of Restate's `input_description: "none"`: the caller's
        // `post_empty` sends neither, and anything else is a 400.
        assert!(enforce_bodyless(&HeaderMap::new(), &Bytes::new()).is_ok());

        let typed = [(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            enforce_bodyless(&typed, &Bytes::new()),
            Err(StatusCode::BAD_REQUEST),
            "a Content-Type alone breaks the contract"
        );
        assert_eq!(
            enforce_bodyless(&HeaderMap::new(), &Bytes::from_static(b"{}")),
            Err(StatusCode::BAD_REQUEST),
            "a body alone breaks the contract"
        );
    }

    #[test]
    fn notation_paths_admit_only_uuid_ids() {
        let notation = uuid::Uuid::now_v7();
        assert!(notation_id_for(&notation.to_string()).is_ok());
        assert_eq!(notation_id_for("../escape"), Err(StatusCode::BAD_REQUEST));
        assert_eq!(notation_id_for(""), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn transition_failures_map_to_their_wire_status() {
        use crate::dbos_notation::NotationTransitionError;
        let app =
            |error: NotationTransitionError| notation_run_status(dbos::Error::Application(error));
        assert_eq!(
            app(NotationTransitionError::Terminal("bad spec".into())),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            app(NotationTransitionError::MachineMissing {
                notation_id: uuid::Uuid::now_v7(),
                machine_kind: "workflow".into(),
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app(NotationTransitionError::LaneBusy {
                notation_id: uuid::Uuid::now_v7(),
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(
            app(NotationTransitionError::Store("db down".into())),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            notation_run_status(dbos::Error::WorkflowNotFound {
                workflow_id: "NotationTransition:missing".into(),
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            notation_run_status(dbos::Error::Config("bug".into())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn a_worker_without_the_notation_port_mounts_no_notation_route() {
        // With the port disabled the URIs must 404 — never a half-mounted
        // route that answers with an engine error.
        let router = add_routes(axum::Router::new(), WorkerIngress::default());
        let uri = format!(
            "/notation/{}/questionnaire_current_state",
            uuid::Uuid::now_v7()
        );
        let request = Request::builder()
            .method("POST")
            .uri(&uri)
            .header("authorization", "Bearer expected-secret")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            router.oneshot(request).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
}

#[cfg(test)]
mod manual_schedule_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn router() -> Router {
        add_routes(
            Router::new(),
            WorkerIngress {
                manual_schedules: Some(ManualIngress {
                    token: "synthetic-manual-token".into(),
                    builtin: workflows::dbos_engine::ManualSchedules::default(),
                }),
                ..Default::default()
            },
        )
    }

    #[tokio::test]
    async fn manual_schedule_ingress_checks_auth_before_parsing_and_fails_closed() {
        for (token, body, expected) in [
            (None, "not-json".to_owned(), StatusCode::UNAUTHORIZED),
            (Some("wrong"), "not-json".to_owned(), StatusCode::UNAUTHORIZED),
            (Some("synthetic-manual-token"), "not-json".to_owned(), StatusCode::BAD_REQUEST),
            (Some("synthetic-manual-token"), serde_json::json!({"service":"Unknown", "run_key":format!("manual-{}", uuid::Uuid::new_v4())}).to_string(), StatusCode::BAD_REQUEST),
            (Some("synthetic-manual-token"), serde_json::json!({"service":"BillingCanary", "run_key":"daily"}).to_string(), StatusCode::BAD_REQUEST),
            (Some("synthetic-manual-token"), serde_json::json!({"service":"BillingCanary", "run_key":format!("manual-{}", uuid::Uuid::new_v4())}).to_string(), StatusCode::GONE),
            (Some("synthetic-manual-token"), serde_json::json!({"service":"NotationReset", "run_key":format!("manual-{}", uuid::Uuid::new_v4())}).to_string(), StatusCode::SERVICE_UNAVAILABLE),
            (Some("synthetic-manual-token"), "x".repeat(MAX_BODY_BYTES + 1), StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let mut request = Request::post("/internal/dbos/schedules");
            if let Some(token) = token { request = request.header("authorization", format!("Bearer {token}")); }
            let response = router().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
