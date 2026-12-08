use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use portal::agent_router::{
    AgentRouter, NullRouter, RoutedCall, RouterError, Step, TokenUsage, Turn,
};
use portal::policy::PolicyClient;
use portal::{AppState, SessionData, SessionSource, SessionStore};
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::assistant_turns::TurnKind;
use store::persons::Role;
use store::postgres::PostgresDb;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn assistant_chat_routes_require_an_interactive_session() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let (router, sessions) = router(Arc::new(NullRouter)).await;
        let anonymous = router
            .clone()
            .oneshot(Request::get("/app/chat").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
        assert!(location(&anonymous).starts_with("/auth/login"));

        for role in [
            Role::Client,
            Role::Clerk,
            Role::Lawyer,
            Role::Admin,
            Role::Owner,
        ] {
            let mut session = session(person(&pg, role).await, role);
            let response = send(&router, &sessions, &session, "/app/chat", None).await;
            assert_eq!(response.status(), StatusCode::OK, "{role:?}");
            assert!(html(response)
                .await
                .contains("Chats expire 30 days after they start. Restricted disaster recovery backups may retain copies temporarily."));
            session.source = SessionSource::Ci;
            session.scope = Some(portal::session::SessionScope::Document(
                portal::session::DocumentScope {
                    project_id: Uuid::now_v7(),
                    project_code: "synthetic-project".into(),
                },
            ));
            let response = send(&router, &sessions, &session, "/app/chat", None).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{role:?}");
        }

        let unknown = router
            .oneshot(Request::get("/app/chat/x/y").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert!(!unknown.headers().contains_key(header::LOCATION));
    })
    .await;
}

#[tokio::test]
async fn post_redirect_get_keeps_prompt_tool_result_reply_and_usage_private() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        let outsider = session(person(&pg, Role::Owner).await, Role::Owner);
        let (router, sessions) = router(Arc::new(Scripted)).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let action = format!("{href}/turns");
        let submitted = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some(prompt_form(&owner, "What+is+a+Matter%3F")),
        )
        .await;
        assert_eq!(submitted.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&submitted), href);

        assert_transcript(&pg, &owner, &href).await;
        let page = send(&router, &sessions, &owner, &href, None).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "private, no-store");
        let html = html(page).await;
        assert!(html.contains("What is a Matter?"));
        assert!(html.contains("A Matter is a legal engagement."));
        assert!(html.contains("Your Assistant Chats"));
        // The client's own sidebar stays on screen beside the chat list.
        assert!(html.contains(r#"aria-label="Client view""#), "{html}");
        assert_retention(&pg, &owner, &href, &html).await;

        let response = send(&router, &sessions, &outsider, &href, None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let foreign = send(
            &router,
            &sessions,
            &outsider,
            &action,
            Some(prompt_form(&outsider, "Writer")),
        )
        .await;
        assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
        assert_transcript(&pg, &owner, &href).await;
    })
    .await;
}

#[tokio::test]
async fn invalid_forms_store_nothing_and_unconfigured_chat_answers_explicitly() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        let (router, sessions) = router(Arc::new(NullRouter)).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let action = format!("{href}/turns");
        let no_csrf = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some("prompt=No+token".into()),
        )
        .await;
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        for invalid in ["+".into(), "a".repeat(8001)] {
            let response = send(
                &router,
                &sessions,
                &owner,
                &action,
                Some(prompt_form(&owner, &invalid)),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let flashed = location(&response).to_owned();
            assert_eq!(flashed, format!("{href}?invalid=1"));
            let page = send(&router, &sessions, &owner, &flashed, None).await;
            assert_eq!(page.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(html(page)
                .await
                .contains("Enter a message of 1–8,000 characters."));
        }
        let id = chat_id(&href);
        let owner_id = owner.person_id.unwrap();
        assert!(store::assistant_chat::turns(&pg, owner_id, id)
            .await
            .unwrap()
            .unwrap()
            .is_empty());
        let response = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some(prompt_form(&owner, "Synthetic")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let page = send(&router, &sessions, &owner, &href, None).await;
        assert!(html(page)
            .await
            .contains("Assistant is not configured in this environment"));
    })
    .await;
}

async fn assert_transcript(pg: &PostgresDb, owner: &SessionData, href: &str) {
    let entries = store::assistant_chat::turns(pg, owner.person_id.unwrap(), chat_id(href))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        entries.iter().map(|turn| turn.kind).collect::<Vec<_>>(),
        [
            TurnKind::Prompt,
            TurnKind::ToolCall,
            TurnKind::ToolResult,
            TurnKind::Reply
        ]
    );
    assert_eq!(entries[1].tool_name.as_deref(), Some("glossary_show"));
    assert_eq!(entries[1].input_tokens, Some(23));
    assert!(entries[2].content.contains("Matter"));
    assert_eq!(entries[3].output_tokens, Some(7));
}

struct Scripted;

#[async_trait::async_trait]
impl AgentRouter for Scripted {
    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["glossary_list", "glossary_show"]
        );
        if let Some(Turn::Result { content, .. }) = history.last() {
            assert_eq!(content["structuredContent"]["title"], "Matter");
            return Ok(Step::Done("A Matter is a legal engagement.".into()));
        }
        Ok(Step::Call(RoutedCall::named(
            "glossary_show",
            json!({"term": "Matter"}),
        )))
    }

    async fn measured_step(
        &self,
        history: &[Turn],
        tools: &[Value],
    ) -> Result<(Step, TokenUsage), RouterError> {
        Ok((
            self.next_step(history, tools).await?,
            TokenUsage {
                input: Some(23),
                output: Some(7),
            },
        ))
    }
}

async fn router(provider: Arc<dyn AgentRouter>) -> (Router, SessionStore) {
    let state = AppState {
        policy: PolicyClient::embedded().unwrap(),
        assistant_chat_router: Some(provider),
        ..portal::test_support::app_state(ApplicationStore::uninitialized()).await
    };
    let sessions = state.sessions.clone();
    // The page renders on Dioxus's own task, which reaches the fixture pool through the request.
    let pg = PostgresDb::application().await.unwrap();
    (portal::router(state).layer(axum::Extension(pg)), sessions)
}

async fn person(pg: &PostgresDb, role: Role) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id, name, email, role) VALUES ($1, 'Synthetic Person', $2, $3)",
    )
    .bind(id)
    .bind(format!("{id}@example.com"))
    .bind(role.as_str())
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

fn session(person_id: Uuid, role: Role) -> SessionData {
    SessionData {
        person_id: Some(person_id),
        ..SessionData::fresh("synthetic-chat-viewer", role)
    }
}

async fn new_chat(router: &Router, sessions: &SessionStore, session: &SessionData) -> String {
    let response = send(
        router,
        sessions,
        session,
        "/app/chat",
        Some(format!("_csrf={}", session.csrf_token)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    location(&response).to_owned()
}

fn chat_id(href: &str) -> Uuid {
    Uuid::parse_str(href.trim_start_matches("/app/chat/")).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn prompt_form(session: &SessionData, encoded: &str) -> String {
    format!("_csrf={}&prompt={encoded}", session.csrf_token)
}

async fn send(
    router: &Router,
    sessions: &SessionStore,
    session: &SessionData,
    path: &str,
    form: Option<String>,
) -> Response {
    let request = Request::builder().uri(path).header(
        header::COOKIE,
        format!("navigator_session={}", sessions.encode(session)),
    );
    let request = if let Some(form) = form {
        request
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form))
    } else {
        request.body(Body::empty())
    };
    router.clone().oneshot(request.unwrap()).await.unwrap()
}

async fn html(response: Response) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

async fn assert_retention(pg: &PostgresDb, owner: &SessionData, href: &str, html: &str) {
    let chat = store::assistant_chat::get_for(pg, owner.person_id.unwrap(), chat_id(href))
        .await
        .unwrap()
        .unwrap();
    let label = format!("Expires on {}", chat.expires_at.format("%B %-d, %Y"));
    assert_eq!(
        html.matches(&label).count(),
        2,
        "list and header show the retained date"
    );
    assert_eq!(
        html.matches("Chats expire 30 days after they start. Restricted disaster recovery backups may retain copies temporarily.")
            .count(),
        1
    );
}
