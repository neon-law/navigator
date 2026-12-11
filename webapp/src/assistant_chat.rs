//! Assistant Chat inside the signed-in app shell: the workspace sidebar, then the person's own chats, then the
//! conversation. The forms post natively to the portal's handlers, which redirect back here.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

pub const PATH: &str = "/app/chat";
/// One chat's page; the same component renders it and [`PATH`].
pub const CHAT_PATH: &str = "/app/chat/{id}";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatLabel {
    pub href: String,
    pub title: String,
    pub expires_at: String,
    pub deletion_label: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum ChatTurn {
    Prompt(String),
    Reply(String),
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatView {
    /// The mounted brand's token stylesheet, which the chat's buttons and fields read.
    pub tokens_href: String,
    /// `false` when the path names no chat of this person's; the page then answers `404`.
    pub found: bool,
    pub chats: Vec<ChatLabel>,
    pub active: Option<ChatLabel>,
    pub turns: Vec<ChatTurn>,
    pub csrf: String,
    pub invalid_prompt: bool,
    pub read_only: bool,
    pub client_credit: bool,
    pub allowance_remaining_cents: Option<i64>,
    pub disclaimer: String,
    pub retention: String,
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
    use store::assistant_turns::TurnKind;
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
    let csrf = FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>()
        .await
        .map(|axum::Extension(token)| token.0)
        .unwrap_or_default();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let db = store::application_store::ApplicationStore::from(pg.clone());
    let brand = crate::app_chrome::request_brand().await;
    let firm = store::firms::firm_id_for_brand_key(&db, brand.as_str())
        .await
        .map_err(server_error)?;
    let chats = store::assistant_chat::list_for(&pg, person, firm)
        .await
        .map_err(server_error)?;
    let role = store::persons::find_by_id(&db, person)
        .await
        .map_err(server_error)?
        .map(|person| person.role);
    let client_credit = role == Some(store::persons::Role::Client);
    let allowance_remaining_cents = if role.is_some() && !client_credit {
        Some(
            store::daily_chat_allowance::remaining(&pg, person, chrono::Utc::now())
                .await
                .map_err(server_error)?
                / 10_000,
        )
    } else {
        None
    };
    let mut view = ChatView {
        found: true,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        chats: chats.iter().map(label).collect(),
        csrf,
        invalid_prompt,
        client_credit,
        allowance_remaining_cents,
        disclaimer: crate::public_chrome::marketing_copy("assistant_chat.disclaimer"),
        retention: crate::public_chrome::marketing_copy("assistant_chat.retention"),
        ..ChatView::default()
    };
    if let Some(raw) = selected {
        let chat = match raw.parse::<uuid::Uuid>() {
            Ok(id) => chats.iter().find(|chat| chat.id == id),
            Err(_) => None,
        };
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
        view.turns = turns
            .into_iter()
            .filter_map(|entry| match entry.kind {
                TurnKind::Prompt => Some(ChatTurn::Prompt(entry.content)),
                TurnKind::Reply => Some(ChatTurn::Reply(entry.content)),
                _ => None,
            })
            .collect();
    }
    if invalid_prompt {
        FullstackContext::commit_http_status(axum::http::StatusCode::UNPROCESSABLE_ENTITY, None);
    }
    Ok(view)
}

#[cfg(feature = "server")]
fn label(chat: &store::assistant_chat::AssistantChat) -> ChatLabel {
    ChatLabel {
        href: format!("{PATH}/{}", chat.id),
        expires_at: chat.expires_at.to_rfc3339(),
        deletion_label: crate::public_chrome::marketing_copy("assistant_chat.deletes_on")
            .replace("{date}", &chat.expires_at.format("%B %-d, %Y").to_string()),
        title: chat.title.clone().unwrap_or_else(|| "New chat".to_owned()),
    }
}

/// `/app/chat` and `/app/chat/{id}`, inside the app shell so the workspace sidebar stays on screen.
#[component]
pub fn AssistantChat() -> Element {
    let resource = use_server_future(load_assistant_chat)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! { main { id: "assistant-chat", p { "Failed to load your chats." } } }
        }
        None => return rsx! { main { id: "assistant-chat", p { "Loading…" } } },
    };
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
}

#[component]
pub fn AssistantChatPage(view: ChatView) -> Element {
    rsx! {
        div { class: "assistant-chat", id: "assistant-chat",
            nav { aria_label: "Your Assistant Chats", class: "assistant-chat__sidebar",
                h1 { "Assistant Chat" }
                if view.client_credit {
                    a { href: crate::profile::WORKSPACE_CREDIT_HREF, "Top up Workspace Credit" }
                }
                if let Some(cents) = view.allowance_remaining_cents {
                    p { id: "daily-chat-allowance", "Daily Chat Allowance remaining: {crate::portal_project_detail::format_usd(cents)}" }
                }
                form { method: "post", action: PATH,
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "New chat" }
                }
                ul {
                    for chat in &view.chats {
                        li { key: "{chat.href}",
                            a { href: "{chat.href}",
                                aria_current: view.active.as_ref().is_some_and(|active| active.href == chat.href).then_some("page"),
                                "{chat.title}"
                            }
                            time { datetime: "{chat.expires_at}", "{chat.deletion_label}" }
                        }
                    }
                }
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
                    ChatTurn::Reply(text) => rsx! {
                        li { class: "assistant-chat__turn",
                            strong { "Assistant" }
                            p { "{text}" }
                        }
                    },
                }
            }
        }
        if view.read_only {
            p { "Start a new chat to continue." }
        } else {
            form { method: "post", action: "{action}", class: "assistant-chat__composer",
                input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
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
