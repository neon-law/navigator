//! Interactive entry points for a client's own Assistant Chats, and the Inbox composer's Draft with AI switch.
use std::sync::Arc;

use axum::extract::{Extension, Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use store::assistant_chat;
use store::assistant_turns::{AssistantTurnError, NewTurn, TurnKind};
use store::persons::Role;
use store::postgres::PostgresDb;
use tracing::Instrument;
use uuid::Uuid;

use crate::agent_router::{
    run_tool_loop, AgentRouter, NullRouter, RouterError, TokenUsage, ToolLoopError, Turn,
};
use crate::{AppState, SessionData};

mod billing;
mod inbox_reply;
mod scripted;
use billing::{MeteredRouter, Payer};

const MAX_PROMPT: usize = 8_000;
const MAX_STEPS: usize = 6;
const UNCONFIGURED: &str = "Assistant is not configured in this environment";
const COMPLETION_FAILED: &str = "The assistant couldn't answer this time. Please try again.";

#[derive(Clone)]
struct ChatState {
    router: Arc<dyn AgentRouter>,
    mcp: mcp::McpState,
}

pub(crate) fn routes(state: &AppState, mcp: mcp::McpState) -> Router {
    let router = state.assistant_chat_router.clone().unwrap_or_else(|| {
        if scripted::captures_locally() {
            Arc::new(scripted::Scripted)
        } else {
            configured_router(|key| std::env::var(key).ok()).unwrap_or_else(|| Arc::new(NullRouter))
        }
    });
    crate::gated(
        state,
        crate::client_portal::shared_route(
            Router::new(),
            "/app/projects/{code}/workspace",
            get(matter_workspace),
        )
        .route("/portal/chat", post(create))
        .route("/portal/chat/{id}/turns", post(prompt))
        .route(
            webapp::inbox::ASSISTANT_REPLY_PATH,
            post(inbox_reply::draft),
        )
        // Strict: the JSON draft request carries its token in a header.
        .route_layer(axum::middleware::from_fn_with_state(
            (state.sessions.clone(), crate::csrf::CsrfMode::Strict),
            crate::csrf::require_csrf,
        ))
        .with_state(ChatState { router, mcp }),
    )
}

fn configured_router(lookup: impl Fn(&str) -> Option<String>) -> Option<Arc<dyn AgentRouter>> {
    let project = lookup("NAVIGATOR_GCP_PROJECT_ID").filter(|value| !value.trim().is_empty())?;
    let model = lookup("NAVIGATOR_CLAUDE_CHAT_MODEL").filter(|value| !value.trim().is_empty())?;
    let location = lookup("NAVIGATOR_CLAUDE_CHAT_LOCATION")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| cloud::DEFAULT_CLAUDE_CHAT_LOCATION.to_owned());
    let adapter =
        cloud::MetadataTokenSource::new(crate::contract_review::DEFAULT_METADATA_TOKEN_URL)
            .and_then(|source| cloud::ClaudeVertexAdapter::new(Arc::new(source)));
    let adapter = usable(adapter)?;
    Some(Arc::new(crate::claude_router::ClaudeVertexRouter::new(
        adapter, project, location, model,
    )))
}

/// The adapter, or none with an error in the log: Assistant Chat then stays off.
fn usable<T, E>(adapter: Result<T, E>) -> Option<T> {
    if adapter.is_err() {
        tracing::error!("Assistant Chat router could not be initialized");
    }
    adapter.ok()
}

#[derive(Debug, thiserror::Error)]
enum ChatError {
    #[error("Assistant Chat not found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] store::postgres::PostgresError),
    #[error(transparent)]
    Turn(#[from] store::assistant_turns::AssistantTurnError),
    #[error(transparent)]
    Firm(#[from] store::firms::FirmError),
    #[error(transparent)]
    Person(#[from] store::persons::PersonError),
    #[error("Could not check Project participation")]
    ProjectAccess,
    #[error("Assistant Chat skill could not be loaded")]
    Skill,
    #[error("Assistant Chat billing could not be read")]
    Billing,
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

/// The chat's owner: a signed-in client. Lawyers draft with the assistant from the Inbox composer instead.
fn owner(session: &SessionData) -> Result<Uuid, ChatError> {
    session
        .person_id
        .filter(|_| session.source != crate::SessionSource::Ci && session.role == Role::Client)
        .ok_or(ChatError::NotFound)
}

fn chat_id(raw: &str) -> Result<Uuid, ChatError> {
    Uuid::parse_str(raw).map_err(|_| ChatError::NotFound)
}

#[derive(Deserialize)]
struct CreateChat {
    project_id: Option<Uuid>,
}

async fn create(
    State(state): State<ChatState>,
    Extension(session): Extension<SessionData>,
    Extension(brand): Extension<views::brand::BrandKey>,
    Form(input): Form<CreateChat>,
) -> Result<Redirect, ChatError> {
    let person = owner(&session)?;
    let db = &state.mcp.application_store;
    let firm = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await?
        .ok_or(ChatError::NotFound)?;
    if let Some(project) = input.project_id {
        check_project(db, person, session.role, firm, project).await?;
    }
    let chat = assistant_chat::create_scoped(
        &PostgresDb::application().await?,
        person,
        firm,
        input.project_id,
    )
    .await
    .map_err(AssistantTurnError::from)?;
    Ok(Redirect::to(&chat_url(chat.id)))
}

async fn matter_workspace(
    State(state): State<ChatState>,
    Extension(session): Extension<SessionData>,
    Extension(brand): Extension<views::brand::BrandKey>,
    Path(code): Path<String>,
) -> Result<Redirect, ChatError> {
    let person = owner(&session)?;
    let db = &state.mcp.application_store;
    let firm = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await?
        .ok_or(ChatError::NotFound)?;
    let project = store::projects::find_by_code(db, &code)
        .await
        .map_err(|_| ChatError::ProjectAccess)?
        .filter(|project| project.firm_id == Some(firm))
        .ok_or(ChatError::NotFound)?;
    check_project(db, person, session.role, firm, project.id).await?;
    let pg = db.postgres().await?;
    let chat = assistant_chat::open_narrowed(&pg, person, firm, project.id)
        .await
        .map_err(AssistantTurnError::from)?;
    Ok(Redirect::to(&chat_url(chat.id)))
}

async fn check_project(
    db: &store::application_store::ApplicationStore,
    owner: Uuid,
    role: Role,
    firm: Uuid,
    project: Uuid,
) -> Result<store::projects::Project, ChatError> {
    let visible = store::access::visible_projects(db, Some(owner), role)
        .await
        .map_err(|_| ChatError::ProjectAccess)?;
    visible
        .into_iter()
        .find(|row| row.id == project && row.firm_id == Some(firm))
        .ok_or(ChatError::NotFound)
}

#[derive(Deserialize)]
struct Prompt {
    prompt: String,
}

async fn prompt(
    State(state): State<ChatState>,
    Extension(session): Extension<SessionData>,
    Extension(brand): Extension<views::brand::BrandKey>,
    Path(id): Path<String>,
    Form(input): Form<Prompt>,
) -> Result<Response, ChatError> {
    let person = owner(&session)?;
    let id = chat_id(&id)?;
    let pg = PostgresDb::application().await?;
    let text = input.prompt.trim();
    if text.is_empty() || text.chars().count() > MAX_PROMPT {
        // The page answers `422` with the message's error when it sees the flash.
        return Ok(Redirect::to(&format!("{}?invalid=1", chat_url(id))).into_response());
    }

    let db = &state.mcp.application_store;
    let firm = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await?
        .ok_or(ChatError::NotFound)?;
    let chat_owner = store::persons::find_by_id(db, person)
        .await?
        .ok_or(ChatError::NotFound)?;
    let chat = assistant_chat::get_for(&pg, person, id)
        .await
        .map_err(AssistantTurnError::from)?
        .filter(|chat| chat.firm_id == Some(firm))
        .ok_or(ChatError::NotFound)?;
    let system = if let Some(project) = chat.project_id {
        let project = check_project(db, person, chat_owner.role, firm, project).await?;
        project_system(&project)?
    } else {
        String::new()
    };
    let mut principal = mcp::Principal::new(chat_owner.email);
    principal.person_id = Some(chat_owner.id);
    principal.firm_id = Some(firm);
    principal.assistant_chat = Some(mcp::principal::AssistantChatScope {
        project_id: chat.project_id,
    });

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
    let payer = Payer::Client(
        store::personal_projects::credit_project(&pg, person, firm)
            .await
            .map_err(|_| ChatError::Billing)?,
    );
    let meter = MeteredRouter::new(state.router.as_ref(), db, &pg, payer, firm, &system);
    let answer = answer(&state, &principal, person, chat_owner.role, history, &meter).await;
    if !assistant_chat::finish_exchange(&pg, person, id, submitted.id, &answer).await? {
        return Err(ChatError::NotFound);
    }
    Ok(Redirect::to(&chat_url(id)).into_response())
}

fn project_system(project: &store::projects::Project) -> Result<String, ChatError> {
    let ids: Vec<_> = store::matter_workspace::WORKSPACE_SKILLS
        .iter()
        .filter(|(brand, _)| *brand == project.brand)
        .flat_map(|(_, skills)| skills.iter().map(|id| gateway::SkillId::new(*id)))
        .collect();
    gateway::resolve_workspace(&ids).map_err(|_| ChatError::Skill)?;
    let skills = gateway::render_system_context(&ids);
    Ok(format!(
        "This chat is narrowed to one Project. Ground answers in the Project records you can read.          Cite the record you used. Ask the Person to confirm legal decisions and Deadlines with their lawyer.          Never advise contacting a person protected by a court order.

{skills}"
    ))
}

async fn answer(
    state: &ChatState,
    principal: &mcp::Principal,
    person: Uuid,
    role: Role,
    history: Vec<Turn>,
    meter: &MeteredRouter<'_>,
) -> Vec<NewTurn> {
    let history_len = history.len();
    let tools = mcp::tools::assistant_catalog_for(role);
    let started = std::time::Instant::now();
    let span = turn_span(meter.payer);
    let outcome = run_tool_loop(
        meter,
        history,
        &tools,
        MAX_STEPS,
        |name, arguments, offered| dispatch_tool(&state.mcp, principal, name, arguments, offered),
    )
    .instrument(span.clone())
    .await;
    meter.record_totals(&span, started.elapsed());
    let (text, usage, mut turns) = match outcome {
        Ok(outcome) => {
            let added = outcome.history.into_iter().skip(history_len);
            let added = tool_turns(person, added, outcome.call_usage);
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

/// The tool calls and results of one exchange, as turns to store. The prompt and earlier replies are stored already.
fn tool_turns(
    person: Uuid,
    exchange: impl Iterator<Item = Turn>,
    call_usage: Vec<TokenUsage>,
) -> Vec<NewTurn> {
    let mut usage = call_usage.into_iter();
    exchange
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
            Turn::User(_) | Turn::Assistant(_) => None,
        })
        .collect()
}

/// One provider exchange's span; [`MeteredRouter::record_totals`] fills the measured fields.
fn turn_span(payer: Payer) -> tracing::Span {
    tracing::info_span!(
        "assistant_chat.turn",
        assistant_chat.payer = payer.kind(),
        assistant_chat.model = tracing::field::Empty,
        assistant_chat.location = tracing::field::Empty,
        assistant_chat.latency_ms = tracing::field::Empty,
        assistant_chat.input_tokens = tracing::field::Empty,
        assistant_chat.output_tokens = tracing::field::Empty,
        assistant_chat.cache_write_tokens = tracing::field::Empty,
        assistant_chat.cache_read_tokens = tracing::field::Empty,
        assistant_chat.cost_micros = tracing::field::Empty,
        assistant_chat.tool_names = tracing::field::Empty,
    )
}

async fn dispatch_tool(
    state: &mcp::McpState,
    principal: &mcp::Principal,
    name: String,
    arguments: Value,
    offered: bool,
) -> Value {
    use mcp::tools::ToolError;

    let message = match mcp::tools::dispatch_single(
        state,
        Some(principal),
        &name,
        &arguments,
        offered,
        false,
    )
    .await
    {
        Ok(value) => return value,
        Err(ToolError::Forbidden(_)) => "forbidden: This tool is outside the chat's access.",
        Err(ToolError::NotFound(_)) => "not found: The requested record is unavailable.",
        Err(ToolError::InvalidArguments(_)) => "invalid arguments: Check the tool description.",
        Err(_) => "The tool could not complete this request.",
    };
    json!({"isError": true, "content": [{"type": "text", "text": message}]})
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

fn chat_url(id: Uuid) -> String {
    format!("/portal/chat/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_router_needs_a_project_and_a_model_and_defaults_its_location() {
        let project = ("NAVIGATOR_GCP_PROJECT_ID", "synthetic-project");
        let model = ("NAVIGATOR_CLAUDE_CHAT_MODEL", "synthetic-model");
        let blank_location = ("NAVIGATOR_CLAUDE_CHAT_LOCATION", " ");
        let configured = |settings: &[(&str, &str)]| {
            configured_router(|key| {
                settings
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| (*value).to_owned())
            })
            .is_some()
        };
        assert!(!configured(&[]));
        assert!(!configured(&[project]));
        assert!(!configured(&[project, ("NAVIGATOR_CLAUDE_CHAT_MODEL", "")]));
        assert!(configured(&[project, model, blank_location]));
    }

    #[test]
    fn a_router_that_cannot_start_turns_chat_off_and_says_so() {
        let log = crate::test_tracing::capture_text();
        assert_eq!(usable(Ok::<_, ()>(())), Some(()));
        assert_eq!(log.text(), "");
        assert_eq!(usable::<(), _>(Err(())), None);
        assert!(log.text().contains("router could not be initialized"));
    }

    #[test]
    fn a_missing_chat_is_not_found_and_a_storage_failure_names_no_detail() {
        assert_eq!(
            ChatError::NotFound.into_response().status(),
            StatusCode::NOT_FOUND
        );
        for failure in [
            ChatError::ProjectAccess,
            ChatError::Skill,
            ChatError::Billing,
        ] {
            assert_eq!(
                failure.into_response().status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
        }
    }

    #[test]
    fn only_tool_calls_and_results_are_stored_from_an_exchange() {
        let call =
            crate::agent_router::RoutedCall::named("glossary_show", json!({"term": "Matter"}));
        let [asked, answered] = Turn::exchange(call, json!({"title": "Matter"}));
        let stored = [Turn::User("What is a Matter?".into()), asked, answered];
        let measured = TokenUsage {
            input: Some(23),
            ..TokenUsage::default()
        };
        let turns = tool_turns(Uuid::now_v7(), stored.into_iter(), vec![measured]);
        assert_eq!(turns.len(), 2);
        assert!(matches!(turns[0].kind, TurnKind::ToolCall));
        assert_eq!(turns[0].input_tokens, Some(23));
        assert!(matches!(turns[1].kind, TurnKind::ToolResult));
        assert!(turns[1].content.contains("Matter"));
    }

    /// Answers every step with one fixed outcome and the output tokens it used.
    struct Fixed(
        fn() -> Result<crate::agent_router::Step, RouterError>,
        Option<u64>,
    );

    #[async_trait::async_trait]
    impl AgentRouter for Fixed {
        fn chat_pricing(
            &self,
            history: &[Turn],
            tools: &[Value],
            system: &str,
        ) -> Option<crate::agent_router::ChatPricing<'_>> {
            scripted::Scripted.chat_pricing(history, tools, system)
        }

        async fn next_step(
            &self,
            _: &[Turn],
            _: &[Value],
        ) -> Result<crate::agent_router::Step, RouterError> {
            self.0()
        }

        async fn measured_step(
            &self,
            history: &[Turn],
            tools: &[Value],
        ) -> Result<(crate::agent_router::Step, TokenUsage), RouterError> {
            let usage = TokenUsage {
                input: self.1,
                output: self.1,
                ..TokenUsage::default()
            };
            Ok((self.next_step(history, tools).await?, usage))
        }
    }

    /// A provider outage or an empty completion leaves one plain reply, and a
    /// refused tool call tells the model why without any stored detail.
    #[tokio::test]
    async fn a_failed_completion_or_tool_call_is_answered_in_plain_words() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, person) =
                store::test_support::seed_firm_with_new_brand(&db, "chat-outage").await;
            let app = crate::test_support::app_state(db.clone()).await;
            let mcp = mcp::McpState::new(db.clone(), app.questionnaire_runtime.clone());
            let admin = store::persons::find_by_id(&db, person).await.unwrap();
            let principal = mcp::Principal {
                email: admin.unwrap().email,
                person_id: Some(person),
                formation_project: None,
                chatgpt_connection: None,
                firm_id: None,
                assistant_chat: None,
            };
            let outage = || Err(RouterError::Transport("synthetic outage".into()));
            let blank = || Ok(crate::agent_router::Step::Done("  ".into()));
            for (outcome, used, expected) in [
                (outage as fn() -> _, None, COMPLETION_FAILED),
                (blank, Some(7), COMPLETION_FAILED),
                // An answer whose cost is unknown is withheld.
                (blank, None, COMPLETION_FAILED),
                (|| Err(RouterError::NotConfigured), None, UNCONFIGURED),
            ] {
                let router: Arc<dyn AgentRouter> = Arc::new(Fixed(outcome, used));
                let state = ChatState {
                    router: router.clone(),
                    mcp: mcp.clone(),
                };
                let meter =
                    MeteredRouter::new(router.as_ref(), &db, &pg, Payer::Firm(person), firm, "");
                let turns = answer(
                    &state,
                    &principal,
                    person,
                    Role::Admin,
                    vec![Turn::User("What is a Matter?".into())],
                    &meter,
                )
                .await;
                assert_eq!(turns.len(), 1);
                assert!(matches!(turns[0].kind, TurnKind::Reply));
                assert_eq!(turns[0].content, expected);
            }
            let known = json!({"term": "Matter"});
            let shown = dispatch_tool(&mcp, &principal, "glossary_show".into(), known, true).await;
            assert!(shown["isError"] != true && shown["content"][0]["text"].is_string());

            for (tool, arguments, offered, expected) in [
                (
                    "glossary_show",
                    json!({"term": "Unknown synthetic term"}),
                    true,
                    "not found:",
                ),
                ("glossary_show", json!({}), true, "invalid arguments:"),
                (
                    "glossary_show",
                    json!({"term": "Matter"}),
                    false,
                    "forbidden:",
                ),
            ] {
                let refused =
                    dispatch_tool(&mcp, &principal, tool.into(), arguments, offered).await;
                assert_eq!(refused["isError"], true);
                let text = refused["content"][0]["text"].as_str().unwrap();
                assert!(text.starts_with(expected));
            }
            store::test_support::hide_table(&pg, "project").await;
            let lost = dispatch_tool(&mcp, &principal, "list_projects".into(), json!({}), true);
            let lost = lost.await;
            store::test_support::restore_table(&pg, "project").await;
            assert_eq!(
                lost["content"][0]["text"],
                "The tool could not complete this request."
            );
        })
        .await;
    }
}
