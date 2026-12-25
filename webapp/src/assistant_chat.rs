//! A client's Assistant Chat inside the portal shell: the workspace sidebar, then the client's own chats, then the
//! conversation. The forms post natively to the portal's handlers, which redirect back here. Lawyers draft with the
//! assistant from the Inbox composer instead.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

pub const PATH: &str = "/portal/chat";
/// One chat's page; the same component renders it and [`PATH`].
pub const CHAT_PATH: &str = "/portal/chat/{id}";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLabel {
    pub href: String,
    pub title: String,
    pub expires_at: String,
    pub deletion_label: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum ChatTurn {
    Prompt(String),
    /// Reply Markdown rendered and sanitized by the server.
    Reply {
        html: String,
    },
    ToolCall(ChatToolCall),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolCall {
    name: String,
    label: String,
    glossary_href: Option<String>,
    result: Option<String>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatView {
    /// The mounted brand's token stylesheet, which the chat's buttons and fields read.
    pub tokens_href: String,
    /// `false` when the path names no chat of this person's; the page then answers `404`.
    pub found: bool,
    pub(crate) panel: ChatPanelData,
    pub active: Option<ChatLabel>,
    pub turns: Vec<ChatTurn>,
    pub invalid_prompt: bool,
    pub read_only: bool,
    pub disclaimer: String,
    pub retention: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChatPanelData {
    pub(crate) chats: Vec<ChatLabel>,
    csrf: String,
    pub(crate) mcp_url: String,
    workspace_credit_cents: Option<i64>,
}

impl std::fmt::Debug for ChatPanelData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatPanelData").finish_non_exhaustive()
    }
}

#[cfg(feature = "server")]
pub(crate) async fn connector_settings() -> ChatPanelData {
    use dioxus_fullstack_core::FullstackContext;
    let host = FullstackContext::extract::<axum::http::HeaderMap, _>()
        .await
        .ok()
        .and_then(|headers| {
            headers
                .get(axum::http::header::HOST)
                .and_then(|host| host.to_str().ok())
                .map(str::to_owned)
        });
    let origin = views::brand::request_base_url(host.as_deref())
        .unwrap_or_else(|| "https://www.neonlaw.com".to_owned());
    ChatPanelData {
        mcp_url: format!("{}/portal/mcp", origin.trim_end_matches('/')),
        ..ChatPanelData::default()
    }
}

#[cfg(feature = "server")]
impl ChatPanelData {
    pub(crate) async fn load(
        &mut self,
        pg: &store::postgres::PostgresDb,
        person: uuid::Uuid,
        firm: Option<uuid::Uuid>,
        chats: &[store::assistant_chat::AssistantChat],
    ) -> Result<(), ServerFnError> {
        use crate::lawyer_project_detail::server_error;
        use dioxus_fullstack_core::FullstackContext;
        self.chats = chats.iter().map(label).collect();
        self.csrf = FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>()
            .await
            .map(|axum::Extension(token)| token.0)
            .unwrap_or_default();
        let mut cents = 0;
        if let Some(firm) = firm {
            if let Some(project) = store::personal_projects::credit_project(pg, person, firm)
                .await
                .map_err(server_error)?
            {
                cents = store::workspace_credit::balance(pg, firm, project)
                    .await
                    .map_err(server_error)?
                    .display_cents();
            }
        }
        self.workspace_credit_cents = Some(cents);
        Ok(())
    }
}

pub(crate) fn chat_panel(view: &ChatPanelData, preview: bool, active: Option<&str>) -> Element {
    use crate::client_workspace::CHATGPT_GUIDE_HREF;
    use crate::portal_project_detail::format_usd;
    rsx! {
        nav { class: "card", aria_label: "Your Assistant Chats",
            h2 { "Your chats" }
            if preview {
                p { class: "empty", "A client's chats are private to them, so a preview does not show them." }
            } else {
                form { method: "post", action: PATH,
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "Start a chat" }
                }
                if let Some(cents) = view.workspace_credit_cents {
                    p { "Workspace Credit: {format_usd(cents)}" }
                    a { href: "/portal/profile#workspace-credit", "Top up Workspace Credit" }
                }
                if view.chats.is_empty() {
                    p { class: "empty", "You have no chats yet." }
                } else {
                    ul { class: "client-rows",
                        for chat in &view.chats {
                            li { key: "{chat.href}",
                                a { href: "{chat.href}", aria_current: (active == Some(chat.href.as_str())).then_some("page"), "{chat.title}" }
                                time { datetime: "{chat.expires_at}", "{chat.deletion_label}" }
                            }
                        }
                    }
                }
            }
        }
        section { class: "card", id: "connect-chatgpt",
            h2 { "Use Navigator in ChatGPT" }
            ol {
                li { "In ChatGPT Plugins, choose " b { "Add custom MCP server" } " and name it Navigator." }
                li { "Enter " code { "{view.mcp_url}" } " and select OAuth authentication." }
                li { "In Advanced OAuth settings, enter " code { "navigator-chatgpt" } ", leave the secret blank, set the token endpoint method to " code { "none" } ", and keep " code { "navigator.formation" } " checked." }
                li { "Create the plugin, sign in to Navigator, and review the access before allowing it." }
            }
            a { href: CHATGPT_GUIDE_HREF, "ChatGPT setup guide" }
        }
    }
}

/// The `?invalid=1` flash the prompt handler sets when it refuses a message.
#[derive(Deserialize, Default)]
#[cfg(feature = "server")]
struct ChatQuery {
    #[serde(default)]
    invalid: Option<String>,
}

#[server]
pub async fn load_assistant_chat() -> Result<ChatView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(chat_view())).await
}

#[cfg(feature = "server")]
async fn chat_view() -> Result<ChatView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    let Some(person) = crate::admin_listing::injected_person_id().await else {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        return Ok(ChatView::default());
    };
    let selected = FullstackContext::extract::<
        axum::extract::Path<std::collections::HashMap<String, String>>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::extract::Path(params)| params.get("id").cloned());
    let invalid_prompt = FullstackContext::extract::<axum::extract::Query<ChatQuery>, _>()
        .await
        .is_ok_and(|axum::extract::Query(q)| q.invalid.is_some());
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let db = store::application_store::ApplicationStore::from(pg.clone());
    let brand = crate::app_chrome::request_brand().await;
    let firm = store::firms::firm_id_for_brand_key(&db, brand.as_str())
        .await
        .map_err(server_error)?;
    let client = store::persons::find_by_id(&db, person)
        .await
        .map_err(server_error)?
        .is_some_and(|person| person.role == store::persons::Role::Client);
    if !client {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        return Ok(ChatView::default());
    }
    let chats = store::assistant_chat::list_for(&pg, person, firm)
        .await
        .map_err(server_error)?;
    let mut panel = connector_settings().await;
    panel.load(&pg, person, firm, &chats).await?;
    let mut view = ChatView {
        found: true,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        panel,
        invalid_prompt,
        disclaimer: crate::public_chrome::marketing_copy("assistant_chat.disclaimer"),
        retention: crate::public_chrome::marketing_copy("assistant_chat.retention"),
        ..ChatView::default()
    };
    if let Some(raw) = selected {
        let id = raw.parse::<uuid::Uuid>().ok();
        let chat = chats.iter().find(|chat| Some(chat.id) == id);
        let turns = match chat {
            Some(chat) => store::assistant_chat::turns(&pg, person, chat.id)
                .await
                .map_err(server_error)?,
            None => None,
        };
        let (Some(chat), Some(turns)) = (chat, turns) else {
            FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
            return Ok(ChatView {
                found: false,
                ..view
            });
        };
        view.active = Some(label(chat));
        view.read_only = chat.firm_id.is_none();
        view.turns = chat_turns(turns);
    }
    if invalid_prompt {
        FullstackContext::commit_http_status(axum::http::StatusCode::UNPROCESSABLE_ENTITY, None);
    }
    Ok(view)
}

#[cfg(feature = "server")]
fn chat_turns(turns: Vec<store::assistant_turns::AssistantTurn>) -> Vec<ChatTurn> {
    use store::assistant_turns::TurnKind;

    let mut turns = turns.into_iter().peekable();
    let mut transcript = Vec::with_capacity(turns.len());
    while let Some(turn) = turns.next() {
        match turn.kind {
            TurnKind::Prompt => transcript.push(ChatTurn::Prompt(turn.content)),
            TurnKind::Reply => transcript.push(reply_turn(&turn.content)),
            TurnKind::ToolCall => {
                let Some(name) = turn.tool_name else {
                    continue;
                };
                let result = turns
                    .next_if(|turn| {
                        turn.kind == TurnKind::ToolResult
                            && turn.tool_name.as_deref() == Some(name.as_str())
                    })
                    .map(|turn| tool_result_text(turn.content));
                transcript.push(ChatTurn::ToolCall(tool_call(name, &turn.content, result)));
            }
            TurnKind::ToolResult => {}
        }
    }
    transcript
}

#[cfg(feature = "server")]
fn reply_turn(content: &str) -> ChatTurn {
    let tags = [
        "a",
        "blockquote",
        "br",
        "code",
        "del",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "li",
        "ol",
        "p",
        "pre",
        "strong",
        "table",
        "tbody",
        "td",
        "th",
        "thead",
        "tr",
        "ul",
    ];
    let rendered = views::markdown::render(content);
    let html = ammonia::Builder::default()
        .tags(tags.into_iter().collect())
        .generic_attributes(std::collections::HashSet::new())
        .tag_attributes(
            [("a", ["href"].into_iter().collect())]
                .into_iter()
                .collect(),
        )
        .url_schemes(["https", "http", "mailto"].into_iter().collect())
        .clean(&rendered)
        .to_string();
    ChatTurn::Reply { html }
}

#[cfg(feature = "server")]
fn tool_call(name: String, arguments: &str, result: Option<String>) -> ChatToolCall {
    let arguments = serde_json::from_str::<serde_json::Value>(arguments).ok();
    let fields = arguments.as_ref().and_then(serde_json::Value::as_object);
    let argument = fields
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.values().next())
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|argument| !argument.is_empty());
    let glossary_href = fields
        .and_then(|fields| fields.get("term"))
        .and_then(serde_json::Value::as_str)
        .filter(|_| name == "glossary_show")
        .and_then(|term| store::glossary::find(term.trim()))
        .map(|term| format!("/glossary#{}", term.slug));
    let label = argument.map_or_else(
        || name.clone(),
        |argument| {
            let mut letters = argument.chars();
            let mut preview: String = letters.by_ref().take(48).collect();
            if letters.next().is_some() {
                preview.push('…');
            }
            format!("{name} · {preview}")
        },
    );
    ChatToolCall {
        name,
        label,
        glossary_href,
        result,
    }
}

#[cfg(feature = "server")]
fn tool_result_text(content: String) -> String {
    let text = serde_json::from_str::<serde_json::Value>(&content)
        .ok()
        .and_then(|result| {
            result["content"].as_array().map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
        });
    text.filter(|text| !text.is_empty()).unwrap_or(content)
}

#[cfg(feature = "server")]
fn label(chat: &store::assistant_chat::AssistantChat) -> ChatLabel {
    ChatLabel {
        href: format!("{PATH}/{}", chat.id),
        expires_at: chat.expires_at.to_rfc3339(),
        deletion_label: crate::public_chrome::marketing_copy("assistant_chat.deletes_on")
            .replace("{date}", &chat.expires_at.format("%B %-d, %Y").to_string()),
        title: chat
            .title
            .clone()
            .unwrap_or_else(|| "Untitled chat".to_owned()),
    }
}

/// `/portal/chat` and `/portal/chat/{id}`, inside the app shell so the workspace sidebar stays on screen.
#[component]
pub fn AssistantChat() -> Element {
    crate::workspace_page(
        load_assistant_chat,
        "assistant-chat",
        "Failed to load your chats.",
        |view| {
            rsx! {
                document::Title { "Assistant Chat · Navigator" }
                document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
                document::Stylesheet { href: "{view.tokens_href}" }
                document::Stylesheet { href: "/public/css/assistant-chat.css" }
                crate::redesign::AppShell { active: "Assistant Chat", path: PATH,
                    if view.found {
                        AssistantChatPage { view }
                    } else {
                        div { id: "assistant-chat",
                            h1 { "Chat not found" }
                            p { a { href: PATH, "Back to your chats" } }
                        }
                    }
                }
            }
        },
    )
}

#[component]
pub fn AssistantChatPage(view: ChatView) -> Element {
    rsx! {
        div { class: "assistant-chat", id: "assistant-chat",
            aside { class: "assistant-chat__sidebar",
                h1 { "Assistant Chat" }
                {chat_panel(&view.panel, false, view.active.as_ref().map(|chat| chat.href.as_str()))}
            }
            section { class: "assistant-chat__conversation", aria_label: "Chat conversation",
                if let Some(active) = &view.active {
                    ChatConversation { view: view.clone(), active: active.clone() }
                } else {
                    p { "Start a new chat or open one from your list." }
                    p { class: "assistant-chat__note assistant-chat__retention", "{view.retention}" }
                    p { class: "assistant-chat__note", "{view.disclaimer}" }
                }
            }
        }
    }
}

#[component]
fn ChatConversation(view: ChatView, active: ChatLabel) -> Element {
    let action = format!("{}/turns", active.href);
    rsx! {
        h2 { "{active.title}" }
        time { datetime: "{active.expires_at}", "{active.deletion_label}" }
        ol { class: "assistant-chat__transcript", aria_label: "Chat transcript",
            for turn in &view.turns {
                match turn {
                    ChatTurn::Prompt(text) => rsx! {
                        li { class: "assistant-chat__turn assistant-chat__turn--prompt",
                            strong { "You" }
                            p { "{text}" }
                        }
                    },
                    ChatTurn::ToolCall(call) => rsx! {
                        li { class: "assistant-chat__tool", "data-tool-name": "{call.name}",
                            details {
                                summary { "{call.label}" }
                                if let Some(href) = &call.glossary_href {
                                    a { href, "Open glossary term" }
                                }
                                if let Some(result) = &call.result {
                                    pre { "{result}" }
                                } else {
                                    p { "No result recorded." }
                                }
                            }
                        }
                    },
                    ChatTurn::Reply { html } => rsx! {
                        li { class: "assistant-chat__turn",
                            strong { "Assistant" }
                            div { class: "assistant-chat__reply", dangerous_inner_html: "{html}" }
                        }
                    },
                }
            }
        }
        if view.read_only {
            p { "Start a new chat to continue." }
        } else {
            form { method: "post", action: "{action}", class: "assistant-chat__composer",
                input { r#type: "hidden", name: "_csrf", value: "{view.panel.csrf}" }
                label { r#for: "assistant-chat-prompt", "Message" }
                if view.invalid_prompt {
                    p { role: "alert", id: "assistant-chat-prompt-error", "Enter a message of 1–8,000 characters." }
                }
                textarea { class: "nav-input", id: "assistant-chat-prompt", name: "prompt",
                    required: true, rows: 4,
                    aria_describedby: view.invalid_prompt.then_some("assistant-chat-prompt-error"),
                }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Send" }
                p { class: "assistant-chat__note assistant-chat__retention", "{view.retention}" }
                p { class: "assistant-chat__note", "{view.disclaimer}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "server")]
    #[test]
    fn replies_render_markdown_with_inert_untrusted_html() {
        let html = dioxus_ssr::render_element(rsx! {
            AssistantChatPage {
                view: ChatView {
                    active: Some(ChatLabel {
                        href: "/portal/chat/example".to_owned(),
                        title: "Example".to_owned(),
                        expires_at: String::new(),
                        deletion_label: String::new(),
                    }),
                    turns: vec![reply_turn(
                        "# Overview\n\n- Item\n\n```\ncode\n```\n\n| Term |\n| --- |\n| Matter |\n\n<script>hidden</script>\n\n[Unsafe](javascript:example)\n\n<style>hidden</style>\n\n<a href=\"https://example.com\" onclick=\"example\">Example</a>"
                    )],
                    ..ChatView::default()
                }
            }
        });
        for tag in ["<h1>Overview</h1>", "<li>Item</li>", "<code>", "<table>"] {
            assert!(html.contains(tag), "{tag}: {html}");
        }
        assert!(!html.contains("<script>hidden"));
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("<style>hidden"));
        assert!(!html.contains("onclick="));
        assert!(html.contains("href=\"https://example.com\""));
    }

    #[cfg(feature = "server")]
    #[test]
    fn the_transcript_pairs_results_with_their_calls() {
        use store::assistant_turns::{AssistantTurn, TurnKind};

        let entry = |kind, tool_name: Option<&str>, content: &str| AssistantTurn {
            id: uuid::Uuid::nil(),
            person_id: uuid::Uuid::nil(),
            kind,
            content: content.to_owned(),
            tool_name: tool_name.map(str::to_owned),
            input_tokens: None,
            output_tokens: None,
            inserted_at: chrono::DateTime::UNIX_EPOCH,
            updated_at: chrono::DateTime::UNIX_EPOCH,
        };
        let turns = chat_turns(vec![
            entry(TurnKind::Prompt, None, "What is a Matter?"),
            entry(
                TurnKind::ToolCall,
                Some("glossary_show"),
                r#"{"term":"Matter"}"#,
            ),
            entry(
                TurnKind::ToolResult,
                Some("glossary_show"),
                r#"{"content":[{"text":"One <entry>."},{"text":"Separate part."}]}"#,
            ),
            entry(
                TurnKind::ToolCall,
                Some("glossary_show"),
                r#"{"term":"A long argument with no glossary entry for a synthetic term"}"#,
            ),
            entry(
                TurnKind::ToolResult,
                Some("glossary_show"),
                "No matching term.",
            ),
            entry(TurnKind::ToolCall, Some("list_deadlines"), "{}"),
            entry(
                TurnKind::ToolResult,
                Some("other_tool"),
                r#"{"content":[]}"#,
            ),
            entry(TurnKind::ToolCall, None, "{}"),
            entry(TurnKind::ToolCall, Some("list_deadlines"), "unparseable"),
            entry(
                TurnKind::ToolResult,
                Some("list_deadlines"),
                r#"{"content":[]}"#,
            ),
            entry(TurnKind::ToolCall, Some("list_deadlines"), r#"{"limit":3}"#),
            entry(
                TurnKind::ToolCall,
                Some("list_deadlines"),
                r#"{"filter":" "}"#,
            ),
            entry(
                TurnKind::ToolCall,
                Some("list_deadlines"),
                r#"{"term":"Matter"}"#,
            ),
        ]);
        assert!(turns.iter().any(|turn| matches!(
            turn,
            ChatTurn::ToolCall(call) if call.result.as_deref() == Some(r#"{"content":[]}"#)
        )));
        let html = dioxus_ssr::render_element(rsx! {
            AssistantChatPage {
                view: ChatView {
                    active: Some(ChatLabel {
                        href: "/portal/chat/example".to_owned(),
                        title: "Example".to_owned(),
                        expires_at: String::new(),
                        deletion_label: String::new(),
                    }),
                    turns,
                    ..ChatView::default()
                }
            }
        });
        assert_eq!(html.matches("data-tool-name=\"glossary_show\"").count(), 2);
        assert_eq!(html.matches("href=\"/glossary#matter\"").count(), 1);
        assert!(html.contains("glossary_show · Matter"));
        assert!(html.contains("Separate part."));
        assert!(!html.contains("<entry>"));
        assert!(html.contains("…"));
        assert!(html.contains("No matching term."));
        assert!(html.contains("No result recorded."));
        assert!(!html.contains("other_tool"));
    }

    /// The chat page exists only for a signed-in Client; anyone else gets an empty 404 page.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn only_a_client_finds_the_chat_page() {
        use crate::workspace_agenda::server_harness::serve;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (_, lawyer) = store::test_support::seed_firm_with_new_brand(&db, "chat-page").await;
            sqlx::query("UPDATE person SET role = 'lawyer' WHERE id = $1")
                .bind(lawyer)
                .execute(pg.pool())
                .await
                .unwrap();
            for person in [None, Some(lawyer)] {
                let view = serve(
                    crate::people::ViewerRole::Client,
                    person,
                    "",
                    db.clone(),
                    load_assistant_chat(),
                )
                .await
                .unwrap();
                assert!(!view.found && view.disclaimer.is_empty());
            }
        })
        .await;
    }

    /// A client reads their own chat with its transcript; a chat that is not theirs is missing, and a refused message
    /// says so.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_client_reads_their_own_chat_and_workspace_credit() {
        use crate::people::ViewerRole;
        use crate::workspace_agenda::server_harness::{serve, serve_route};
        use store::assistant_turns::{NewTurn, TurnKind};
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let client = store::persons::NewPerson::with_role(
                "Synthetic client",
                "chat-client@example.com",
                store::persons::Role::Client,
            );
            let client = store::persons::create(&db, &client).await.unwrap().id;
            let open = |query: &'static str| {
                let load = load_assistant_chat();
                serve(ViewerRole::Client, Some(client), query, db.clone(), load)
            };
            let view = open("").await.unwrap();
            assert!(view.found && !view.invalid_prompt && view.active.is_none());
            assert_eq!(view.panel.workspace_credit_cents, Some(0));
            // Credit is held at a Firm, so a Brand no Firm wears shows none.
            let mut panel = ChatPanelData::default();
            let load = panel.load(&pg, client, None, &[]);
            crate::public_chrome::in_public_request(|_| {}, load)
                .await
                .unwrap();
            assert_eq!(panel.workspace_credit_cents, Some(0));

            let brand = views::brand::BrandKey::default();
            let firm = store::firms::firm_id_for_brand_key(&db, brand.as_str())
                .await
                .unwrap()
                .expect("the fixture's Firm wears the default Brand");
            store::entity_types::find_or_create(&db, "Human")
                .await
                .unwrap();
            for (name, code, kind) in [
                ("United States", "US", "country"),
                ("Nevada", "NV", "state"),
            ] {
                let place = store::jurisdictions::NewJurisdiction::new(name, code, kind);
                store::jurisdictions::create(&db, &place).await.unwrap();
            }
            store::personal_projects::ensure_credit_project(&pg, client, firm, brand.as_str())
                .await
                .unwrap();
            let chat = store::assistant_chat::create(&pg, client).await.unwrap();
            let turn = |kind, content: &str, tool_name: Option<&str>| NewTurn {
                person_id: client,
                kind,
                content: content.into(),
                tool_name: tool_name.map(str::to_owned),
                input_tokens: None,
                output_tokens: None,
            };
            let turns = [
                turn(TurnKind::Prompt, "What is due?", None),
                turn(TurnKind::ToolCall, "{}", Some("list_deadlines")),
                turn(TurnKind::ToolResult, "[]", Some("list_deadlines")),
                turn(TurnKind::Reply, "Nothing is due.", None),
            ];
            store::assistant_chat::append_turns(&pg, client, chat.id, &turns)
                .await
                .unwrap()
                .unwrap();
            let view = open("invalid=1").await.unwrap();
            assert!(view.found && view.invalid_prompt);
            assert_eq!(view.panel.chats.len(), 1);

            for (id, found) in [
                (chat.id.to_string(), true),
                (uuid::Uuid::now_v7().to_string(), false),
                ("not-an-id".to_owned(), false),
            ] {
                let uri = format!("{PATH}/{id}");
                let load = load_assistant_chat();
                let person = Some(client);
                let view = serve_route(
                    (CHAT_PATH, &uri),
                    ViewerRole::Client,
                    person,
                    db.clone(),
                    load,
                )
                .await
                .unwrap();
                assert_eq!(view.found, found, "{id}");
                assert_eq!(view.active.is_some(), found, "{id}");
                assert_eq!(view.turns.len(), if found { 3 } else { 0 }, "{id}");
                assert_eq!(
                    view.read_only, found,
                    "a chat outside any Firm is read only"
                );
            }
        })
        .await;
    }

    /// Debug output of the panel names it and leaves the session token out.
    #[test]
    fn the_panels_debug_output_carries_no_session_value() {
        let panel = ChatPanelData {
            csrf: "synthetic-value".into(),
            ..ChatPanelData::default()
        };
        assert_eq!(format!("{panel:?}"), "ChatPanelData { .. }");
    }
}
