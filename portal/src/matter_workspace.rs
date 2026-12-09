//! The [Matter Workspace](../../docs/glossary/matter-workspace.md): a client
//! asks an AI model about their own matter, grounded in the documents the firm
//! has shared with them, and pays the model's usage at the provider's price.
//!
//! `GET /app/projects/{code}/workspace` renders the Project's transcript and
//! the month's charges. `POST .../workspace/messages` runs one exchange and
//! redirects back (PRG). Both ride the session boundary and the CSRF check;
//! the policy admits any signed-in caller to `/app/projects/*`, so this module
//! decides the rest from the participation ledger:
//!
//! - a non-participant, or a matter whose Brand does not offer the workspace,
//!   gets `404`, as for a matter that does not exist;
//! - a client-side participant reads the transcript and asks;
//! - a firm-side participant reads the transcript and does not ask, because
//!   every question is billed to the client.
//!
//! The model sees only what the client may: its two tools list and read the
//! Project's client-visible documents, the same set the client's document
//! download ships, and nothing internal.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Extension, Form, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::Datelike;
use gateway::ModelProvider;
use serde::Deserialize;
use store::access::MatterViewer;
use store::application_store::ApplicationStore;
use store::matter_workspace::{
    self as ledger, NewWorkspaceTurn, NewWorkspaceUsage, TurnKind, UsageRates,
};
use store::postgres::PostgresDb;
use store::projects::Project;
use uuid::Uuid;

use crate::{gated, AppState, SessionData};

/// The page route.
pub const WORKSPACE_PATH: &str = "/app/projects/{project_code}/workspace";
/// The composer's POST route.
pub const MESSAGES_PATH: &str = "/app/projects/{project_code}/workspace/messages";
/// The Credit Top-Up POST route: opens Stripe Checkout for the client.
pub const TOP_UP_PATH: &str = "/app/projects/{project_code}/workspace/top-up";

/// The bounded number of model passes one question may spend on tool calls
/// before the loop stops and says so.
const MAX_PASSES: usize = 4;

/// The most document text one tool result returns, in characters. A long
/// filing is cut here and the model is told so.
const MAX_DOCUMENT_CHARS: usize = 60_000;

/// What the model is told about its job.
const SYSTEM: &str = "You answer a client's questions about their own legal matter for the \
law firm that represents them. Use list_matter_documents and read_matter_document to ground \
every answer in the documents the firm has shared, and say which document an answer comes \
from. If the documents do not answer the question, say so. You are not the client's lawyer \
and your answers are not legal advice: for any decision, deadline, or step that could affect \
the case, tell the client to confirm it with their lawyer first. Never advise contacting a \
person protected by a court order. Write plainly and briefly.";

/// The state the workspace routes read. Cheap to clone.
#[derive(Clone)]
pub struct WorkspaceState {
    application_store: ApplicationStore,
    storage: Arc<dyn cloud::StorageService>,
    kms: Arc<dyn cloud::RuntimeKms>,
    /// The transcript's database; `None` resolves the environment's per
    /// request.
    pg: Option<PostgresDb>,
    /// The model; `None` selects the production Vertex provider.
    model: Option<Arc<dyn ModelProvider>>,
}

/// The gated workspace routes.
pub fn routes(state: &AppState) -> Router {
    routes_with(state, None, None)
}

/// [`routes`] with an injected database and model, for tests.
pub fn routes_with(
    state: &AppState,
    pg: Option<PostgresDb>,
    model: Option<Arc<dyn ModelProvider>>,
) -> Router {
    let workspace = WorkspaceState {
        application_store: state.application_store.clone(),
        storage: state.storage.clone(),
        kms: state.runtime_kms.clone(),
        pg,
        model,
    };
    gated(
        state,
        Router::new()
            .route(WORKSPACE_PATH, get(page))
            .route(MESSAGES_PATH, post(message))
            .route(TOP_UP_PATH, post(top_up))
            .layer(axum::middleware::from_fn_with_state(
                (state.sessions.clone(), crate::csrf::CsrfMode::Form),
                crate::csrf::require_csrf,
            ))
            .with_state(workspace),
    )
}

/// A caller the workspace admitted on one matter.
struct Admitted {
    project: Project,
    person_id: Uuid,
    viewer: MatterViewer,
}

impl Admitted {
    fn can_ask(&self) -> bool {
        matches!(self.viewer, MatterViewer::Client | MatterViewer::ClientDri)
    }
}

async fn admit(
    state: &WorkspaceState,
    session: Option<&SessionData>,
    code: &str,
) -> Result<Admitted, Response> {
    let session = session.ok_or_else(not_found)?;
    let person_id = session.person_id.ok_or_else(not_found)?;
    if !store::projects::is_valid_code(code) {
        return Err(not_found());
    }
    let project = store::projects::find_by_code(&state.application_store, code)
        .await
        .map_err(|error| {
            tracing::error!(%error, "workspace: Project lookup failed");
            internal_error()
        })?
        .ok_or_else(not_found)?;
    if !ledger::offered_for_brand(&project.brand) {
        return Err(not_found());
    }
    let viewer = store::access::matter_viewer(
        &state.application_store,
        Some(person_id),
        session.role,
        project.id,
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "workspace: matter viewer failed");
        internal_error()
    })?
    .ok_or_else(not_found)?;
    // A Clerk's rendering of a matter never carries its documents or legal
    // work; the workspace is both.
    if viewer == MatterViewer::Clerk {
        return Err(not_found());
    }
    Ok(Admitted {
        project,
        person_id,
        viewer,
    })
}

async fn database(state: &WorkspaceState) -> Option<PostgresDb> {
    if let Some(pg) = &state.pg {
        return Some(pg.clone());
    }
    PostgresDb::application().await.ok()
}

fn current_period() -> String {
    let now = chrono::Utc::now().date_naive();
    store::sandbox_usage::billing_period(now.year(), now.month())
}

/// The Vertex location the workspace completes at: the US multi-region, so
/// client confidences stay in the US.
pub const WORKSPACE_LOCATION: &str = "us";

async fn model(state: &WorkspaceState) -> Option<Arc<dyn ModelProvider>> {
    static VERTEX: tokio::sync::OnceCell<Arc<dyn ModelProvider>> =
        tokio::sync::OnceCell::const_new();
    match &state.model {
        Some(model) => Some(model.clone()),
        None => crate::legal_sandbox::vertex_model(&VERTEX, WORKSPACE_LOCATION).await,
    }
}

/// `GET /app/projects/{code}/workspace`.
async fn page(
    State(state): State<WorkspaceState>,
    Path(code): Path<String>,
    session: Option<Extension<SessionData>>,
    query: RawQuery,
) -> Response {
    let session = session.as_deref();
    let admitted = match admit(&state, session, &code).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    let Some(pg) = database(&state).await else {
        return internal_error();
    };
    // A client back from Checkout sees the credit without waiting for the
    // schedule's next slot.
    for pending in store::credit_top_ups::pending_for_project(&pg, admitted.project.id)
        .await
        .unwrap_or_default()
    {
        if let Err(error) = crate::credit_top_ups::refresh(
            &state.application_store,
            &pg,
            state.kms.as_ref(),
            &pending,
        )
        .await
        {
            tracing::warn!(purchase = %pending.id, %error, "workspace: top-up unconfirmed");
        }
    }
    let period = current_period();
    let (turns, statement, last_cost) = match (
        ledger::history(&pg, admitted.project.id).await,
        ledger::statement(&pg, admitted.project.id, &period).await,
        ledger::last_cost_micros(&pg, admitted.project.id).await,
    ) {
        (Ok(turns), Ok(statement), Ok(last_cost)) => (turns, statement, last_cost),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
            tracing::error!(%error, "workspace: transcript unreadable");
            return internal_error();
        }
    };
    let credit = match admitted.project.firm_id {
        Some(firm) => store::workspace_credit::balance(&pg, firm, admitted.project.id).await,
        None => Ok(store::workspace_credit::Balance::default()),
    };
    let balance_cents = match credit {
        Ok(credit) => credit.display_cents(),
        Err(error) => {
            tracing::error!(%error, "workspace: credit unreadable");
            return internal_error();
        }
    };
    let model_name = model(&state)
        .await
        .map_or_else(|| "the AI model".to_string(), |m| m.model_id().to_string());
    let view = webapp::matter_workspace::WorkspaceView {
        tokens_href: crate::site_brand::current().tokens_href,
        project_code: admitted.project.code.clone(),
        project_name: admitted.project.name.clone(),
        csrf_token: session.map(|s| s.csrf_token.clone()).unwrap_or_default(),
        turns: turns.iter().filter_map(page_turn).collect(),
        usage: webapp::matter_workspace::WorkspaceUsage {
            period,
            completions: statement.completions,
            input_tokens: statement.input_tokens,
            output_tokens: statement.output_tokens,
            cents: statement.cents,
            model: model_name,
        },
        can_ask: admitted.can_ask(),
        completion_failed: query
            .0
            .as_deref()
            .is_some_and(|q| q.contains("error=completion")),
        top_up_refused: query.0.as_deref().and_then(top_up_refusal),
        balance_cents,
        last_cost_micros: last_cost,
        out_of_credit: query
            .0
            .as_deref()
            .is_some_and(|q| q.contains("error=credit")),
    };
    Html(webapp::matter_workspace::page_html(&view)).into_response()
}

fn page_turn(turn: &ledger::WorkspaceTurn) -> Option<webapp::matter_workspace::WorkspaceTurn> {
    use webapp::matter_workspace::WorkspaceTurn as Page;
    Some(match turn.kind {
        TurnKind::Prompt => Page::Prompt {
            content: turn.content.clone(),
        },
        TurnKind::Reply => Page::Reply {
            content: turn.content.clone(),
        },
        TurnKind::ToolCall => Page::ToolCall {
            tool: turn.tool_name.clone().unwrap_or_default(),
            arguments: turn.content.clone(),
        },
        // What a document said is already in the file; the page shows the
        // question, the answer, and which documents were opened.
        TurnKind::ToolResult => return None,
    })
}

#[derive(Deserialize)]
struct PromptForm {
    prompt: String,
}

/// `POST /app/projects/{code}/workspace/messages`.
async fn message(
    State(state): State<WorkspaceState>,
    Path(code): Path<String>,
    session: Option<Extension<SessionData>>,
    Form(form): Form<PromptForm>,
) -> Response {
    let admitted = match admit(&state, session.as_deref(), &code).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    let home = ledger::path(&admitted.project.code);
    if !admitted.can_ask() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let prompt = form.prompt.trim();
    if prompt.is_empty() {
        return Redirect::to(&home).into_response();
    }
    match exchange(&state, &admitted, prompt).await {
        Ok(()) => Redirect::to(&home).into_response(),
        Err(ExchangeError::OutOfCredit) => {
            Redirect::to(&format!("{home}?error=credit")).into_response()
        }
        Err(error) => {
            tracing::warn!(project = %admitted.project.id, %error, "workspace: exchange failed");
            Redirect::to(&format!("{home}?error=completion")).into_response()
        }
    }
}

#[derive(Deserialize)]
struct TopUpForm {
    dollars: String,
}

/// The page's reason for a refused top-up, from its redirect's query.
fn top_up_refusal(query: &str) -> Option<String> {
    let code = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("top_up="))?;
    Some(
        match code {
            "minimum" => "a top-up is at least $10",
            "open" => "finish the top-up you already started, or wait for it to expire",
            _ => "card payment is not available for this matter right now",
        }
        .to_owned(),
    )
}

/// `POST /app/projects/{code}/workspace/top-up`: a client-side participant
/// opens Stripe Checkout for a Credit Top-Up.
async fn top_up(
    State(state): State<WorkspaceState>,
    Path(code): Path<String>,
    session: Option<Extension<SessionData>>,
    Form(form): Form<TopUpForm>,
) -> Response {
    let admitted = match admit(&state, session.as_deref(), &code).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    if !admitted.can_ask() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let home = ledger::path(&admitted.project.code);
    let refused = |code: &str| Redirect::to(&format!("{home}?top_up={code}")).into_response();
    let Some(cents) = form
        .dollars
        .trim()
        .parse::<i64>()
        .ok()
        .and_then(|dollars| dollars.checked_mul(100))
    else {
        return refused("minimum");
    };
    let (Some(pg), Ok(Some(person))) = (
        database(&state).await,
        store::persons::find_by_id(&state.application_store, admitted.person_id).await,
    ) else {
        return internal_error();
    };
    let return_url = format!("{}{home}", views::brand::base_url().trim_end_matches('/'));
    match crate::credit_top_ups::open(
        &state.application_store,
        &pg,
        state.kms.as_ref(),
        &admitted.project,
        (person.id, &person.email),
        cents,
        &return_url,
    )
    .await
    {
        Ok(checkout) => Redirect::to(&checkout).into_response(),
        Err(crate::credit_top_ups::TopUpRefusal::BelowMinimum) => refused("minimum"),
        Err(crate::credit_top_ups::TopUpRefusal::OpenTopUp) => refused("open"),
        Err(error) => {
            tracing::warn!(project = %admitted.project.id, %error, "workspace: top-up refused");
            refused("unavailable")
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ExchangeError {
    #[error("no model backend is configured")]
    NoModel,
    #[error("no database is configured")]
    NoDatabase,
    #[error(transparent)]
    Provider(#[from] anyhow::Error),
    #[error(transparent)]
    Ledger(#[from] ledger::MatterWorkspaceError),
    /// The Project's Workspace Credit cannot cover the next pass; no model
    /// call was made for it.
    #[error("workspace credit ran out")]
    OutOfCredit,
    #[error(transparent)]
    Credit(#[from] store::workspace_credit::CreditError),
    /// The Brand declares a skill the workspace catalog does not hold.
    #[error("the workspace declares an unknown skill: {0}")]
    UnknownSkill(gateway::SkillId),
}

/// The skills `brand`'s workspace loads, resolved against the catalog.
fn declared_skills(
    table: &[(&str, &[&str])],
    brand: &str,
) -> Result<Vec<gateway::SkillId>, ExchangeError> {
    let ids: Vec<gateway::SkillId> = table
        .iter()
        .filter(|(declared, _)| *declared == brand)
        .flat_map(|(_, skills)| skills.iter().map(|id| gateway::SkillId::new(*id)))
        .collect();
    gateway::resolve_workspace(&ids).map_err(ExchangeError::UnknownSkill)?;
    Ok(ids)
}

/// What the model is told when credit runs out partway through an answer.
const OUT_OF_CREDIT_REPLY: &str = "Your workspace credit ran out before I could finish this \
answer, so I stopped without charging more. Add credit and ask again.";

async fn exchange(
    state: &WorkspaceState,
    admitted: &Admitted,
    prompt: &str,
) -> Result<(), ExchangeError> {
    let pg = database(state).await.ok_or(ExchangeError::NoDatabase)?;
    let project_id = admitted.project.id;
    let person_id = admitted.person_id;
    let append = |kind: TurnKind, content: String, tool_name: Option<String>| {
        let pg = pg.clone();
        async move {
            ledger::append(
                &pg,
                &NewWorkspaceTurn {
                    project_id,
                    person_id,
                    kind,
                    content,
                    tool_name,
                },
            )
            .await
        }
    };
    // The question is kept even when no answer comes back.
    append(TurnKind::Prompt, prompt.to_string(), None).await?;
    let provider = model(state).await.ok_or(ExchangeError::NoModel)?;
    let firm_id = admitted.project.firm_id.ok_or(ExchangeError::OutOfCredit)?;
    let skills = declared_skills(&ledger::WORKSPACE_SKILLS, &admitted.project.brand)?;
    let period = current_period();
    let documents = DocumentShelf::new(state, project_id).await;

    for pass in 0..MAX_PASSES {
        let turns = ledger::history(&pg, project_id).await?;
        let request = gateway::CompletionRequest {
            system: format!("{SYSTEM}\n\nThe matter is \"{}\".", admitted.project.name),
            messages: request_messages(&turns),
            active_skills: skills.clone(),
            tools: tool_specs(),
        };
        let Some(result) = paid_pass(
            state,
            &pg,
            (firm_id, project_id, person_id),
            provider.as_ref(),
            request,
            &period,
        )
        .await?
        else {
            if pass > 0 {
                append(TurnKind::Reply, OUT_OF_CREDIT_REPLY.to_string(), None).await?;
            }
            return Err(ExchangeError::OutOfCredit);
        };

        if result.tool_calls.is_empty() || pass + 1 == MAX_PASSES {
            let reply = result
                .messages
                .iter()
                .filter(|m| m.role == gateway::Role::Assistant)
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let reply = if reply.is_empty() {
                "I couldn't finish an answer to that. Try a narrower question, or ask your lawyer."
                    .to_string()
            } else {
                reply
            };
            append(TurnKind::Reply, reply, None).await?;
            return Ok(());
        }
        for call in &result.tool_calls {
            let arguments = serde_json::to_string(&call.input).unwrap_or_else(|_| "{}".into());
            append(TurnKind::ToolCall, arguments, Some(call.name.clone())).await?;
            let payload = documents.call(call).await;
            append(TurnKind::ToolResult, payload, Some(call.name.clone())).await?;
        }
    }
    Ok(())
}

/// One model call paid from Workspace Credit: reserve the most it can cost,
/// call, then settle to the actual cost and record its usage. `None` when the
/// balance cannot cover the reservation; no call is made. A failed call
/// releases its hold, so it costs nothing.
async fn paid_pass(
    state: &WorkspaceState,
    pg: &PostgresDb,
    (firm_id, project_id, person_id): (Uuid, Uuid, Uuid),
    provider: &dyn ModelProvider,
    request: gateway::CompletionRequest,
    period: &str,
) -> Result<Option<gateway::CompletionResult>, ExchangeError> {
    let row = provider.rates();
    let request_bytes = serde_json::to_vec(&request).map_or(u64::MAX, |bytes| bytes.len() as u64);
    let worst =
        i64::try_from(row.worst_case_micros(request_bytes, u64::from(gateway::vertex::MAX_TOKENS)))
            .unwrap_or(i64::MAX);
    let key = Uuid::now_v7().to_string();
    let hold = match store::workspace_credit::reserve(pg, firm_id, project_id, worst, &key).await {
        Ok(hold) => hold,
        Err(store::workspace_credit::CreditError::Insufficient { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let result = match provider.complete(request).await {
        Ok(result) => result,
        Err(error) => {
            store::workspace_credit::release(pg, firm_id, &hold).await?;
            return Err(error.into());
        }
    };
    let cost = i64::try_from(row.cost_micros(&result)).unwrap_or(i64::MAX);
    store::workspace_credit::settle(
        &state.application_store,
        pg,
        firm_id,
        &hold,
        cost.min(hold.amount_micros),
    )
    .await?;
    let rates = row.rates_for(
        result.input_tokens
            + result.cache_write_5m_tokens
            + result.cache_write_1h_tokens
            + result.cache_read_tokens,
    );
    ledger::record_usage(
        pg,
        &NewWorkspaceUsage {
            project_id,
            person_id,
            period: period.to_owned(),
            model: provider.model_id().to_string(),
            input_tokens: result.input_tokens,
            output_tokens: result.output_tokens,
            cache_write_5m_tokens: result.cache_write_5m_tokens,
            cache_write_1h_tokens: result.cache_write_1h_tokens,
            cache_read_tokens: result.cache_read_tokens,
            rates: UsageRates {
                input: rates.input,
                output: rates.output,
                cache_write_5m: rates.cache_write_5m,
                cache_write_1h: rates.cache_write_1h,
                cache_read: rates.cache_read,
            },
            cost_micros: row.cost_micros(&result),
        },
    )
    .await?;
    Ok(Some(result))
}

/// The transcript as the model reads it: questions and tool results are user
/// turns, answers are assistant turns, and consecutive user text is folded so
/// the wire alternates.
fn request_messages(turns: &[ledger::WorkspaceTurn]) -> Vec<gateway::Message> {
    let mut messages: Vec<gateway::Message> = Vec::new();
    for turn in turns {
        let (role, content) = match turn.kind {
            TurnKind::Prompt => (gateway::Role::User, turn.content.clone()),
            TurnKind::Reply => (gateway::Role::Assistant, turn.content.clone()),
            TurnKind::ToolCall => continue,
            TurnKind::ToolResult => (
                gateway::Role::User,
                format!(
                    "[{}] {}",
                    turn.tool_name.as_deref().unwrap_or("tool"),
                    turn.content
                ),
            ),
        };
        match messages.last_mut() {
            Some(last) if last.role == role => {
                last.content.push_str("\n\n");
                last.content.push_str(&content);
            }
            _ => messages.push(gateway::Message { role, content }),
        }
    }
    messages
}

fn tool_specs() -> Vec<gateway::ToolSpec> {
    vec![
        gateway::ToolSpec {
            name: "list_matter_documents".into(),
            description: "List the documents the firm has shared with the client on this \
                          matter: id, file name, kind, and description."
                .into(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
        },
        gateway::ToolSpec {
            name: "read_matter_document".into(),
            description: "Read the text of one shared document by the id \
                          list_matter_documents returned."
                .into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"document_id": {"type": "string"}},
                "required": ["document_id"]
            }),
        },
    ]
}

/// The Project's client-visible documents, newest revision of each.
struct DocumentShelf {
    storage: Arc<dyn cloud::StorageService>,
    documents: Vec<store::assets::Asset>,
}

impl DocumentShelf {
    async fn new(state: &WorkspaceState, project_id: Uuid) -> Self {
        let rows = store::assets::for_project(&state.application_store, project_id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "workspace: document list unreadable");
                Vec::new()
            });
        Self {
            storage: state.storage.clone(),
            documents: client_visible(rows),
        }
    }

    async fn call(&self, call: &gateway::ToolCall) -> String {
        match call.name.as_str() {
            "list_matter_documents" => self.list(),
            "read_matter_document" => {
                let id = call
                    .input
                    .get("document_id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| id.parse::<Uuid>().ok());
                match id {
                    Some(id) => self.read(id).await,
                    None => error_payload("document_id must be an id from list_matter_documents"),
                }
            }
            other => error_payload(&format!("no workspace tool named {other}")),
        }
    }

    fn list(&self) -> String {
        let documents: Vec<_> = self
            .documents
            .iter()
            .map(|d| {
                serde_json::json!({
                    "document_id": d.id,
                    "filename": d.filename,
                    "kind": d.kind,
                    "description": d.description,
                    "received_at": d.received_at,
                })
            })
            .collect();
        serde_json::json!({ "documents": documents }).to_string()
    }

    async fn read(&self, id: Uuid) -> String {
        // Only an id from the shelf resolves; any other id, including an
        // internal document's, reads as not found.
        let Some(document) = self.documents.iter().find(|d| d.id == id) else {
            return error_payload("no shared document has that id");
        };
        let bytes = match self.storage.get(&document.storage_key).await {
            Ok(object) => object.bytes,
            Err(error) => {
                tracing::warn!(%error, document = %id, "workspace: document bytes unreadable");
                return error_payload("that document could not be opened");
            }
        };
        let text = extract_text(&document.content_type, bytes).await;
        if text.trim().is_empty() {
            return error_payload(
                "that document has no readable text, such as a scanned image; ask the lawyer",
            );
        }
        let (text, truncated) = truncate(&text, MAX_DOCUMENT_CHARS);
        serde_json::json!({
            "document_id": id,
            "filename": document.filename,
            "text": text,
            "truncated": truncated,
        })
        .to_string()
    }
}

/// The documents a client may see: client visibility, and the newest
/// revision of a slugged chain. `rows` arrive newest first.
fn client_visible(rows: Vec<store::assets::Asset>) -> Vec<store::assets::Asset> {
    let mut slugs = HashSet::new();
    rows.into_iter()
        .filter(|a| a.visibility == store::documents::visibility::CLIENT)
        .filter(|a| {
            a.slug
                .as_ref()
                .is_none_or(|slug| slugs.insert(slug.clone()))
        })
        .collect()
}

async fn extract_text(content_type: &str, bytes: Vec<u8>) -> String {
    if content_type == "application/pdf" {
        // The extractor can panic on malformed PDFs; it stays off the
        // request's task and a failure reads as no text.
        return tokio::task::spawn_blocking(move || {
            std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes))
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
    }
    if content_type.starts_with("text/") || content_type == "message/rfc822" {
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    String::new()
}

fn truncate(text: &str, limit: usize) -> (String, bool) {
    match text.char_indices().nth(limit) {
        Some((end, _)) => (text[..end].to_string(), true),
        None => (text.to_string(), false),
    }
}

fn error_payload(message: &str) -> String {
    serde_json::json!({ "error": message }).to_string()
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn internal_error() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

#[cfg(test)]
#[path = "matter_workspace_credit_tests.rs"]
mod credit_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(kind: TurnKind, content: &str, tool: Option<&str>) -> ledger::WorkspaceTurn {
        ledger::WorkspaceTurn {
            id: Uuid::now_v7(),
            project_id: Uuid::nil(),
            person_id: Uuid::nil(),
            kind,
            content: content.into(),
            tool_name: tool.map(str::to_string),
            inserted_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn tool_results_fold_into_the_user_turn_and_calls_drop() {
        let messages = request_messages(&[
            turn(TurnKind::Prompt, "When is my hearing?", None),
            turn(TurnKind::ToolCall, "{}", Some("list_matter_documents")),
            turn(
                TurnKind::ToolResult,
                r#"{"documents":[]}"#,
                Some("list_matter_documents"),
            ),
            turn(TurnKind::Reply, "No document says.", None),
        ]);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, gateway::Role::User);
        assert!(messages[0].content.starts_with("When is my hearing?"));
        assert!(messages[0]
            .content
            .contains("[list_matter_documents] {\"documents\":[]}"));
        assert_eq!(messages[1].role, gateway::Role::Assistant);
    }

    fn asset(visibility: &str, slug: Option<&str>) -> store::assets::Asset {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "storage_key": "k",
            "content_type": "application/pdf",
            "byte_size": 1,
            "sha256_hex": "00",
            "visibility": visibility,
            "slug": slug,
            "inserted_at": chrono::Utc::now(),
            "updated_at": chrono::Utc::now(),
        }))
        .expect("asset fixture")
    }

    #[test]
    fn only_the_newest_client_visible_revision_reaches_the_model() {
        let newest = asset(store::documents::visibility::CLIENT, Some("order"));
        let older = asset(store::documents::visibility::CLIENT, Some("order"));
        let internal = asset("internal", None);
        let loose = asset(store::documents::visibility::CLIENT, None);
        let shelf = client_visible(vec![newest.clone(), older, internal, loose.clone()]);
        assert_eq!(
            shelf.iter().map(|a| a.id).collect::<Vec<_>>(),
            [newest.id, loose.id]
        );
    }

    #[test]
    fn long_text_is_cut_on_a_character_boundary() {
        assert_eq!(truncate("héllo", 2), ("hé".to_string(), true));
        assert_eq!(truncate("hi", 5), ("hi".to_string(), false));
    }

    fn shared(id: Uuid, key: &str, content_type: &str, filename: &str) -> store::assets::Asset {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "storage_key": key,
            "content_type": content_type,
            "filename": filename,
            "kind": "order",
            "description": "Scheduling order",
            "byte_size": 1,
            "sha256_hex": "00",
            "visibility": store::documents::visibility::CLIENT,
            "inserted_at": chrono::Utc::now(),
            "updated_at": chrono::Utc::now(),
        }))
        .expect("asset fixture")
    }

    fn call(name: &str, input: serde_json::Value) -> gateway::ToolCall {
        gateway::ToolCall {
            id: "call".into(),
            name: name.into(),
            input,
        }
    }

    fn parsed(payload: &str) -> serde_json::Value {
        serde_json::from_str(payload).unwrap()
    }

    #[tokio::test]
    async fn the_model_lists_and_reads_only_shared_documents_with_readable_text() {
        use cloud::StorageService;
        let storage = Arc::new(store::test_support::MemoryStorage::default());
        storage
            .put(
                "order.txt",
                "Hearing on March 3. ".repeat(4_000).as_bytes(),
                "text/plain",
            )
            .await
            .unwrap();
        storage
            .put("scan.png", b"\x89PNG", "image/png")
            .await
            .unwrap();
        storage
            .put("bad.pdf", b"%PDF-garbage", "application/pdf")
            .await
            .unwrap();
        let (order, scan, bad, gone) = (
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
        );
        let shelf = DocumentShelf {
            storage,
            documents: vec![
                shared(order, "order.txt", "text/plain", "order.txt"),
                shared(scan, "scan.png", "image/png", "scan.png"),
                shared(bad, "bad.pdf", "application/pdf", "bad.pdf"),
                shared(gone, "missing.txt", "text/plain", "missing.txt"),
            ],
        };

        let listed = parsed(
            &shelf
                .call(&call("list_matter_documents", serde_json::json!({})))
                .await,
        );
        let listed = listed["documents"].as_array().unwrap();
        assert_eq!(listed.len(), 4);
        assert_eq!(listed[0]["document_id"], order.to_string());
        assert_eq!(listed[0]["filename"], "order.txt");

        let read = |id: String| {
            let shelf = &shelf;
            async move {
                parsed(
                    &shelf
                        .call(&call(
                            "read_matter_document",
                            serde_json::json!({ "document_id": id }),
                        ))
                        .await,
                )
            }
        };
        let text = read(order.to_string()).await;
        assert_eq!(text["truncated"], true);
        assert_eq!(
            text["text"].as_str().unwrap().chars().count(),
            MAX_DOCUMENT_CHARS
        );
        for unreadable in [scan, bad] {
            assert!(read(unreadable.to_string()).await["error"]
                .as_str()
                .unwrap()
                .contains("no readable text"));
        }
        assert!(read(gone.to_string()).await["error"]
            .as_str()
            .unwrap()
            .contains("could not be opened"));
        assert!(read(Uuid::now_v7().to_string()).await["error"]
            .as_str()
            .unwrap()
            .contains("no shared document"));
        assert!(read("not-an-id".into()).await["error"]
            .as_str()
            .unwrap()
            .contains("document_id must be"));
        assert!(parsed(
            &shelf
                .call(&call("delete_everything", serde_json::json!({})))
                .await
        )["error"]
            .as_str()
            .unwrap()
            .contains("delete_everything"));
    }

    #[tokio::test]
    async fn email_text_reads_as_text_and_a_valid_pdf_yields_its_words() {
        assert_eq!(
            extract_text("message/rfc822", b"Subject: Hearing".to_vec()).await,
            "Subject: Hearing"
        );
        let pdf = pdf::render("The hearing is on March 3.").unwrap();
        assert!(extract_text("application/pdf", pdf)
            .await
            .contains("hearing"));
    }

    #[test]
    fn the_page_shows_questions_answers_and_opened_tools_but_not_document_text() {
        use webapp::matter_workspace::WorkspaceTurn as Page;
        assert!(matches!(
            page_turn(&turn(TurnKind::Prompt, "Q", None)),
            Some(Page::Prompt { content }) if content == "Q"
        ));
        assert!(matches!(
            page_turn(&turn(TurnKind::Reply, "A", None)),
            Some(Page::Reply { content }) if content == "A"
        ));
        assert!(matches!(
            page_turn(&turn(TurnKind::ToolCall, "{}", Some("list_matter_documents"))),
            Some(Page::ToolCall { tool, .. }) if tool == "list_matter_documents"
        ));
        assert!(page_turn(&turn(TurnKind::ToolResult, "secret", Some("read"))).is_none());
    }

    #[test]
    fn a_refused_top_up_names_its_reason() {
        assert_eq!(
            top_up_refusal("top_up=minimum").as_deref(),
            Some("a top-up is at least $10")
        );
        assert!(top_up_refusal("x=1&top_up=open")
            .unwrap()
            .contains("already started"));
        assert!(top_up_refusal("top_up=unavailable")
            .unwrap()
            .contains("not available"));
        assert_eq!(top_up_refusal("error=credit"), None);
    }
}
