//! Server-rendered Assistant Chat with native forms.
use dioxus::prelude::*;

pub const PATH: &str = "/app/chat";

#[derive(Clone, PartialEq)]
pub struct ChatLabel {
    pub href: String,
    pub title: String,
    pub expires_at: String,
    pub deletion_label: String,
}

#[derive(Clone, PartialEq)]
pub enum ChatTurn {
    Prompt(String),
    Reply(String),
}

#[derive(Clone, PartialEq)]
pub struct ChatView {
    pub tokens_href: String,
    pub chats: Vec<ChatLabel>,
    pub active: Option<ChatLabel>,
    pub turns: Vec<ChatTurn>,
    pub csrf: String,
    pub invalid_prompt: bool,
    pub disclaimer: String,
    pub retention: String,
}

#[component]
pub fn AssistantChatPage(view: ChatView) -> Element {
    rsx! {
        main { class: "assistant-chat", id: "assistant-chat",
            header { class: "assistant-chat__heading",
                a { href: "/app/projects", "Projects" }
                h1 { "Assistant Chat" }
            }
            nav { aria_label: "Your Assistant Chats", class: "assistant-chat__sidebar",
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

#[cfg(feature = "server")]
#[must_use]
pub fn page_html(view: &ChatView) -> String {
    let assets = dioxus_ssr::render_element(rsx! {
        link { rel: "stylesheet", href: "{crate::components::THEME_STYLESHEET_HREF}" }
        link { rel: "stylesheet", href: "{view.tokens_href}" }
        link { rel: "stylesheet", href: "/public/css/assistant-chat.css" }
    });
    let body = dioxus_ssr::render_element(rsx! { AssistantChatPage { view: view.clone() } });
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Assistant Chat</title>{assets}</head><body class=\"nav-theme\">{body}</body></html>"
    )
}
