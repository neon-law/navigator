//! Interactive entry points for a Person's own Assistant Chats.
use std::sync::{Arc, OnceLock};

use axum::extract::{Extension, Form, Path, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use store::assistant_chat::{self, AssistantChat};
use store::assistant_turns::{AssistantTurnError, NewTurn, TurnKind};
use store::postgres::PostgresDb;
use uuid::Uuid;
use webapp::assistant_chat::{self as page, ChatLabel, ChatTurn, ChatView, PATH};

use crate::agent_router::{
    run_tool_loop, AgentRouter, NullRouter, RouterError, TokenUsage, ToolLoopError, Turn,
};
use crate::{AppState, SessionData};

const MAX_PROMPT: usize = 8_000;
const MAX_STEPS: usize = 6;
const UNCONFIGURED: &str = "Assistant is not configured in this environment";
const COMPLETION_FAILED: &str = "The assistant couldn't answer this time. Please try again.";

pub(crate) fn routes(state: &AppState) -> Router {
    let router = state.assistant_chat_router.clone().unwrap_or_else(|| {
        configured_router(|key| std::env::var(key).ok()).unwrap_or_else(|| Arc::new(NullRouter))
    });
    crate::gated(
        state,
        Router::new()
            .route(PATH, get(index).post(create))
            .route("/app/chat/{id}", get(show))
            .route("/app/chat/{id}/turns", post(prompt))
            .route_layer(axum::middleware::from_fn_with_state(
                (state.sessions.clone(), crate::csrf::CsrfMode::Form),
                crate::csrf::require_csrf,
            ))
            .with_state(router),
    )
}

fn configured_router(lookup: impl Fn(&str) -> Option<String>) -> Option<Arc<dyn AgentRouter>> {
    let project = lookup("NAVIGATOR_GCP_PROJECT_ID").filter(|value| !value.trim().is_empty())?;
    let model = lookup("NAVIGATOR_CLAUDE_CHAT_MODEL").filter(|value| !value.trim().is_empty())?;
    let location = lookup("NAVIGATOR_CLAUDE_CHAT_LOCATION")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| cloud::DEFAULT_CLAUDE_CHAT_LOCATION.to_owned());
    let source =
        cloud::MetadataTokenSource::new(crate::contract_review::DEFAULT_METADATA_TOKEN_URL)
            .and_then(|source| cloud::ClaudeVertexAdapter::new(Arc::new(source)));
    if let Ok(adapter) = source {
        Some(Arc::new(crate::claude_router::ClaudeVertexRouter::new(
            adapter, project, location, model,
        )))
    } else {
        tracing::error!("Assistant Chat router could not be initialized");
        None
    }
}

#[derive(Debug, thiserror::Error)]
enum ChatError {
    #[error("Assistant Chat not found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] store::postgres::PostgresError),
    #[error(transparent)]
    Turn(#[from] store::assistant_turns::AssistantTurnError),
}

impl IntoResponse for ChatError {
    fn into_response(self) -> Response {
        if matches!(self, Self::NotFound) {
            return (
                StatusCode::NOT_FOUND,
                webapp::error_pages::not_found_signed_in(),
            )
                .into_response();
        }
        // Only the failure class is useful to operators; database errors may
        // quote a row's contents.
        tracing::error!("Assistant Chat storage request failed");
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}

fn owner(session: &SessionData) -> Result<Uuid, ChatError> {
    session
        .person_id
        .filter(|_| session.viewing_as_dri.is_none() && session.source != crate::SessionSource::Ci)
        .ok_or(ChatError::NotFound)
}

fn chat_id(raw: &str) -> Result<Uuid, ChatError> {
    Uuid::parse_str(raw).map_err(|_| ChatError::NotFound)
}

async fn index(Extension(session): Extension<SessionData>) -> Result<Response, ChatError> {
    let person = owner(&session)?;
    render(
        &PostgresDb::application().await?,
        &session,
        person,
        None,
        false,
    )
    .await
}

async fn show(
    Extension(session): Extension<SessionData>,
    Path(id): Path<String>,
) -> Result<Response, ChatError> {
    let person = owner(&session)?;
    render(
        &PostgresDb::application().await?,
        &session,
        person,
        Some(chat_id(&id)?),
        false,
    )
    .await
}

async fn create(Extension(session): Extension<SessionData>) -> Result<Redirect, ChatError> {
    let person = owner(&session)?;
    let chat = assistant_chat::create(&PostgresDb::application().await?, person)
        .await
        .map_err(AssistantTurnError::from)?;
    Ok(Redirect::to(&chat_url(chat.id)))
}

#[derive(Deserialize)]
struct Prompt {
    prompt: String,
}

async fn prompt(
    State(router): State<Arc<dyn AgentRouter>>,
    Extension(session): Extension<SessionData>,
    Path(id): Path<String>,
    Form(form): Form<Prompt>,
) -> Result<Response, ChatError> {
    let person = owner(&session)?;
    let id = chat_id(&id)?;
    let pg = PostgresDb::application().await?;
    let text = form.prompt.trim();
    if text.is_empty() || text.chars().count() > MAX_PROMPT {
        return render(&pg, &session, person, Some(id), true).await;
    }

    let submitted = assistant_chat::start_exchange(
        &pg,
        id,
        turn(
            person,
            TurnKind::Prompt,
            text.to_owned(),
            None,
            TokenUsage::default(),
        ),
    )
    .await?
    .ok_or(ChatError::NotFound)?;
    let transcript = assistant_chat::turns(&pg, person, id)
        .await?
        .ok_or(ChatError::NotFound)?;
    let submitted_index = transcript
        .iter()
        .position(|entry| entry.id == submitted.id)
        .ok_or(ChatError::NotFound)?;
    let history = transcript
        .into_iter()
        .take(submitted_index + 1)
        .filter_map(|entry| match entry.kind {
            TurnKind::Prompt => Some(Turn::User(entry.content)),
            TurnKind::Reply => Some(Turn::Assistant(entry.content)),
            _ => None,
        })
        .collect();
    let answer = answer(router.as_ref(), person, history).await;
    if !assistant_chat::finish_exchange(&pg, person, id, submitted.id, &answer).await? {
        return Err(ChatError::NotFound);
    }
    Ok(Redirect::to(&chat_url(id)).into_response())
}

async fn answer(router: &dyn AgentRouter, person: Uuid, history: Vec<Turn>) -> Vec<NewTurn> {
    let history_len = history.len();
    let tools = [
        mcp::tools::glossary_list::descriptor(),
        mcp::tools::glossary_show::descriptor(),
    ];
    let outcome = run_tool_loop(router, history, &tools, MAX_STEPS, glossary).await;
    let (text, usage, mut turns) = match outcome {
        Ok(outcome) => {
            let mut usage = outcome.call_usage.into_iter();
            let added = outcome
                .history
                .into_iter()
                .skip(history_len)
                .filter_map(|step| match step {
                    Turn::Call(call) => Some(turn(
                        person,
                        TurnKind::ToolCall,
                        call.arguments.to_string(),
                        Some(call.tool_name),
                        usage.next().unwrap_or_default(),
                    )),
                    Turn::Result {
                        tool_name, content, ..
                    } => Some(turn(
                        person,
                        TurnKind::ToolResult,
                        content.to_string(),
                        Some(tool_name),
                        TokenUsage::default(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (outcome.text, outcome.reply_usage, added)
        }
        Err(ToolLoopError::Router(RouterError::NotConfigured)) => {
            (UNCONFIGURED.to_owned(), TokenUsage::default(), Vec::new())
        }
        Err(_) => {
            tracing::warn!("Assistant Chat completion failed");
            (
                COMPLETION_FAILED.to_owned(),
                TokenUsage::default(),
                Vec::new(),
            )
        }
    };
    let text = if text.trim().is_empty() {
        COMPLETION_FAILED.to_owned()
    } else {
        text
    };
    turns.push(turn(person, TurnKind::Reply, text, None, usage));
    turns
}

async fn glossary(name: String, arguments: Value) -> Value {
    let result = match name.as_str() {
        "glossary_list" => mcp::tools::glossary_list::call(&arguments).await,
        "glossary_show" => mcp::tools::glossary_show::call(&arguments).await,
        _ => return json!({"error": "Tool unavailable"}),
    };
    result.unwrap_or_else(|_| json!({"error": "No matching glossary entry"}))
}

fn turn(
    person_id: Uuid,
    kind: TurnKind,
    content: String,
    tool_name: Option<String>,
    usage: TokenUsage,
) -> NewTurn {
    NewTurn {
        person_id,
        kind,
        content,
        tool_name,
        input_tokens: usage.input.and_then(|count| i64::try_from(count).ok()),
        output_tokens: usage.output.and_then(|count| i64::try_from(count).ok()),
    }
}

async fn render(
    pg: &PostgresDb,
    session: &SessionData,
    person: Uuid,
    selected: Option<Uuid>,
    invalid_prompt: bool,
) -> Result<Response, ChatError> {
    let chats = assistant_chat::list_for(pg, person)
        .await
        .map_err(AssistantTurnError::from)?;
    let active = if let Some(id) = selected {
        let chat = assistant_chat::get_for(pg, person, id)
            .await
            .map_err(AssistantTurnError::from)?
            .ok_or(ChatError::NotFound)?;
        Some(label(&chat))
    } else {
        None
    };
    let turns = if let Some(id) = selected {
        assistant_chat::turns(pg, person, id)
            .await?
            .ok_or(ChatError::NotFound)?
            .into_iter()
            .filter_map(|entry| match entry.kind {
                TurnKind::Prompt => Some(ChatTurn::Prompt(entry.content)),
                TurnKind::Reply => Some(ChatTurn::Reply(entry.content)),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let brand = crate::site_brand::current();
    let view = ChatView {
        tokens_href: brand.tokens_href,
        chats: chats.iter().map(label).collect(),
        active,
        turns,
        csrf: session.csrf_token.clone(),
        invalid_prompt,
        disclaimer: copy("assistant_chat.disclaimer"),
        retention: copy("assistant_chat.retention"),
    };
    let status = if invalid_prompt {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        [(header::CACHE_CONTROL, "private, no-store")],
        Html(page::page_html(&view)),
    )
        .into_response())
}

fn copy(key: &str) -> String {
    static CATALOG: OnceLock<views::locales::shared::SharedCatalog> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            views::locales::shared::SharedCatalog::parse(include_str!(
                "../../neon/locales/en/shared.yaml"
            ))
            .expect("the bundled shared copy passes the locale gate")
        })
        .entries
        .get(key)
        .expect("Assistant Chat copy is required in the locale catalog")
        .clone()
}

fn label(chat: &AssistantChat) -> ChatLabel {
    ChatLabel {
        href: chat_url(chat.id),
        expires_at: chat.expires_at.to_rfc3339(),
        deletion_label: copy("assistant_chat.deletes_on")
            .replace("{date}", &chat.expires_at.format("%B %-d, %Y").to_string()),
        title: chat.title.clone().unwrap_or_else(|| "New chat".to_owned()),
    }
}

fn chat_url(id: Uuid) -> String {
    format!("{PATH}/{id}")
}
