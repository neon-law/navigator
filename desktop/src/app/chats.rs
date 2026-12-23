use dioxus::prelude::*;

#[derive(Default)]
struct DemoChat {
    prompts: Vec<String>,
    draft: String,
}

impl DemoChat {
    fn title(&self) -> String {
        self.prompts.first().map_or_else(
            || "New chat".into(),
            |first| {
                first
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect()
            },
        )
    }
}

#[component]
pub(super) fn Chats() -> Element {
    let mut chats = use_signal(|| vec![DemoChat::default()]);
    let mut active = use_signal(|| 0);
    let index = active();
    let draft = chats.read()[index].draft.clone();

    rsx! {
        div { class: "workbench",
            aside { class: "sidebar",
                div { class: "sidebar-heading",
                    h2 { "Chats" }
                    button {
                        class: "sidebar-action",
                        disabled: chats.read()[index].prompts.is_empty(),
                        onclick: move |_| {
                            let mut list = chats.write();
                            active.set(list.len());
                            list.push(DemoChat::default());
                        },
                        "New chat"
                    }
                }
                ul { class: "chat-list",
                    for (id, chat) in chats.read().iter().enumerate() {
                        li { key: "{id}",
                            button {
                                class: "tree-row",
                                aria_pressed: index == id,
                                title: "{chat.title()}",
                                onclick: move |_| active.set(id),
                                span { "{chat.title()}" }
                            }
                        }
                    }
                }
            }
            section { class: "chat", aria_label: "Demo conversation",
                header { class: "conversation-header",
                    h2 { "Demo chat" }
                    p { "Local demo replies. Chats last until you quit." }
                }
                div { class: "transcript", role: "log", tabindex: "0",
                    if chats.read()[index].prompts.is_empty() {
                        div { class: "panel-message",
                            h2 { "Start a conversation" }
                            p { "Try sending a message, then switch to Files and back." }
                        }
                    }
                    for (turn, prompt) in chats.read()[index].prompts.iter().enumerate() {
                        article { key: "{turn}", class: "chat-turn",
                            h3 { "You" }
                            p { "{prompt}" }
                            h3 { "Demo reply" }
                            p {
                                if turn == 0 {
                                    "Your message is in this conversation. Send a follow-up to try multiple turns."
                                } else {
                                    "This conversation now has {turn + 1} messages from you."
                                }
                            }
                        }
                    }
                }
                form {
                    class: "composer",
                    onsubmit: move |event| {
                        event.prevent_default();
                        let mut list = chats.write();
                        let chat = &mut list[index];
                        let message = std::mem::take(&mut chat.draft);
                        let message = message.trim();
                        if !message.is_empty() {
                            chat.prompts.push(message.to_owned());
                        }
                    },
                    label { r#for: "chat-message", "Message" }
                    textarea {
                        id: "chat-message",
                        rows: "3",
                        maxlength: "8000",
                        placeholder: "Write a message…",
                        value: "{draft}",
                        oninput: move |event| chats.write()[index].draft = event.value(),
                    }
                    button { r#type: "submit", disabled: draft.trim().is_empty(), "Send" }
                }
            }
        }
    }
}
