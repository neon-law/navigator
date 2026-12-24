//! A conversation's composer and its [Reply Review](../../docs/glossary/reply-review.md).
//!
//! The lawyer writes a message, or turns on Draft with AI and says what the reply should cover. Either way the text
//! opens in the Reply Review, which names who receives it and by which channel, and lets the lawyer edit it. Only the
//! review's Send button posts to the reply route; the composer itself has no way to send.
use dioxus::prelude::*;

const UNAVAILABLE: &str =
    "The assistant could not draft a reply. Write the message yourself, or try again.";

/// What the composer needs from the thread it answers.
#[derive(Clone, PartialEq)]
pub(crate) struct ReplyTarget {
    /// The reply route the review form posts to.
    pub action: String,
    pub csrf: String,
    /// Who receives the reply, as the thread names them.
    pub recipient: String,
    /// The channel in words: "email", "text message", "Facebook".
    pub channel: String,
    /// A social reply's audiences as (value, label); empty for email and text.
    pub audiences: Vec<(String, String)>,
    /// The Draft with AI endpoint; absent unless this person may use the assistant here.
    pub assistant: Option<String>,
}

/// The text under review and whether the assistant wrote it.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    body: String,
    drafted: bool,
}

/// What pressing the composer's button does.
#[derive(Debug, PartialEq)]
enum Next {
    /// Open the lawyer's own words in the review.
    Review(Pending),
    /// Ask the assistant at this endpoint for a draft.
    Draft(String),
    /// Explain why nothing opened.
    Refuse(&'static str),
}

fn next_step(assisted: bool, words: &str, assistant: Option<&str>) -> Next {
    match (assisted, assistant) {
        (true, Some(endpoint)) => Next::Draft(endpoint.to_owned()),
        (true, None) => Next::Refuse(UNAVAILABLE),
        (false, _) if words.is_empty() => Next::Refuse("Write a message first."),
        (false, _) => Next::Review(Pending {
            body: words.to_owned(),
            drafted: false,
        }),
    }
}

#[component]
pub(crate) fn Composer(target: ReplyTarget) -> Element {
    let mut assisted = use_signal(|| false);
    let mut text = use_signal(String::new);
    let mut pending = use_signal(|| None::<Pending>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    if let Some(Pending { body, drafted }) = pending() {
        return rsx! {
            ReplyReview {
                target: target.clone(),
                body,
                drafted,
                on_back: move |body: String| {
                    text.set(body);
                    assisted.set(false);
                    pending.set(None);
                },
            }
        };
    }
    let assistant = target.assistant.clone();
    let offers_assistant = assistant.is_some();
    let csrf = target.csrf.clone();
    let label = if assisted() {
        "What should the reply say?".to_string()
    } else {
        format!("Message to {}", target.recipient)
    };
    let placeholder = if assisted() {
        "For example: confirm Monday's call and ask for the signed lease. Leave blank to answer the latest message."
    } else {
        ""
    };
    let submit = if !assisted() {
        "Review message"
    } else if busy() {
        "Drafting…"
    } else {
        "Draft with AI"
    };
    rsx! {
        section { id: "inbox-composer", class: "inbox-composer", aria_label: "Reply",
            div { class: "inbox-composer__top",
                label { r#for: "inbox-composer-text", "{label}" }
                if offers_assistant {
                    button {
                        class: "nav-switch",
                        r#type: "button",
                        role: "switch",
                        aria_checked: "{assisted()}",
                        onclick: move |_| {
                            assisted.set(!assisted());
                            error.set(None);
                        },
                        span { class: "nav-switch__track", aria_hidden: "true", span { class: "nav-switch__thumb" } }
                        "Draft with AI"
                    }
                }
            }
            textarea {
                id: "inbox-composer-text",
                class: "nav-input",
                rows: 4,
                placeholder,
                value: "{text}",
                oninput: move |event| text.set(event.value()),
            }
            div { class: "inbox-composer__foot",
                p { class: "small muted", "Nothing is sent from this box. You review every message before it goes out." }
                button {
                    class: "nav-btn nav-btn--primary",
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| {
                        error.set(None);
                        let words = text.peek().trim().to_string();
                        match next_step(*assisted.peek(), &words, assistant.as_deref()) {
                            Next::Review(review) => pending.set(Some(review)),
                            Next::Refuse(message) => error.set(Some(message.into())),
                            Next::Draft(endpoint) => {
                                let csrf = csrf.clone();
                                busy.set(true);
                                spawn(async move {
                                    let (review, message) = after_draft(request_draft(endpoint, csrf, words).await);
                                    pending.set(review);
                                    error.set(message);
                                    busy.set(false);
                                });
                            }
                        }
                    },
                    "{submit}"
                }
            }
            if let Some(message) = error() {
                p { class: "inbox-composer__error", role: "alert", "{message}" }
            }
        }
    }
}

/// The review a drafted reply opens, or the message to show instead.
fn after_draft(reply: Result<String, String>) -> (Option<Pending>, Option<String>) {
    match reply {
        Ok(body) => {
            let drafted = true;
            (Some(Pending { body, drafted }), None)
        }
        Err(message) => (None, Some(message)),
    }
}

/// The exact message, editable, with who receives it and how. Its form is the only one that posts the reply.
#[component]
fn ReplyReview(
    target: ReplyTarget,
    body: String,
    drafted: bool,
    on_back: EventHandler<String>,
) -> Element {
    let mut text = use_signal(|| body);
    let recipient = target.recipient.clone();
    rsx! {
        form {
            id: "inbox-review",
            class: "inbox-review",
            method: "post",
            action: "{target.action}",
            aria_labelledby: "inbox-review-title",
            input { r#type: "hidden", name: "_csrf", value: "{target.csrf}" }
            div { class: "inbox-review__banner", role: "note",
                h2 { id: "inbox-review-title", "Review before sending" }
                p {
                    "Nothing has been sent. Read and edit the message below. It goes to "
                    b { "{recipient}" }
                    " by {target.channel} only when you press Send."
                }
            }
            if drafted {
                p { class: "callout warn",
                    "The assistant wrote this draft from the conversation. Check every name, date, amount, and promise before you send it."
                }
            }
            label { r#for: "inbox-review-body", "Message to {recipient}" }
            textarea {
                id: "inbox-review-body",
                class: "nav-input",
                name: "body",
                required: true,
                rows: 8,
                value: "{text}",
                oninput: move |event| text.set(event.value()),
            }
            if !target.audiences.is_empty() {
                label { r#for: "inbox-review-visibility", "Reply audience" }
                select { id: "inbox-review-visibility", class: "nav-input", name: "visibility", required: true,
                    for (value, label) in target.audiences.iter() {
                        option { value: "{value}", "{label}" }
                    }
                }
            }
            div { class: "inbox-review__actions",
                button {
                    class: "nav-btn",
                    r#type: "button",
                    onclick: move |_| on_back.call(text.peek().clone()),
                    "Back to editing"
                }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Send to {recipient}" }
            }
        }
    }
}

/// Ask the portal's Draft with AI endpoint for reply text. The portal stores nothing and sends nothing.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
async fn request_draft(
    endpoint: String,
    csrf: String,
    instructions: String,
) -> Result<String, String> {
    let request = gloo_net::http::Request::post(&endpoint)
        .header("x-csrf-token", &csrf)
        .credentials(web_sys::RequestCredentials::SameOrigin)
        .mode(web_sys::RequestMode::SameOrigin)
        .cache(web_sys::RequestCache::NoStore)
        .redirect(web_sys::RequestRedirect::Error)
        .json(&serde_json::json!({ "instructions": instructions }))
        .map_err(|_| UNAVAILABLE.to_string())?;
    let response = request.send().await.map_err(|_| UNAVAILABLE.to_string())?;
    let ok = response.ok();
    let reply: serde_json::Value = response.json().await.map_err(|_| UNAVAILABLE.to_string())?;
    let field = if ok { "body" } else { "error" };
    match (ok, reply[field].as_str()) {
        (true, Some(body)) => Ok(body.to_owned()),
        (false, Some(message)) => Err(message.to_owned()),
        _ => Err(UNAVAILABLE.to_string()),
    }
}

/// Server rendering never runs the click handler that calls this.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[allow(clippy::unused_async)] // Matches the browser build's signature.
async fn request_draft(
    _endpoint: String,
    _csrf: String,
    _instructions: String,
) -> Result<String, String> {
    Err(UNAVAILABLE.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_reviews_the_lawyers_words_or_asks_the_assistant() {
        assert_eq!(
            next_step(false, "See you Monday.", Some("/draft")),
            Next::Review(Pending {
                body: "See you Monday.".into(),
                drafted: false,
            })
        );
        assert_eq!(
            next_step(false, "", None),
            Next::Refuse("Write a message first.")
        );
        assert_eq!(
            next_step(true, "", Some("/draft")),
            Next::Draft("/draft".into())
        );
        assert_eq!(next_step(true, "Confirm.", None), Next::Refuse(UNAVAILABLE));
    }

    fn target(assistant: Option<&str>) -> ReplyTarget {
        ReplyTarget {
            action: "/app/inbox/c1/replies".into(),
            csrf: "synthetic-csrf".into(),
            recipient: "Avery Client".into(),
            channel: "email".into(),
            audiences: Vec::new(),
            assistant: assistant.map(str::to_owned),
        }
    }

    #[test]
    fn the_composer_cannot_send_and_offers_the_switch_only_with_an_assistant() {
        let html = dioxus_ssr::render_element(
            rsx! { Composer { target: target(Some("/app/inbox/c1/assistant-reply")) } },
        );
        assert!(html.contains(r#"role="switch""#), "{html}");
        assert!(html.contains(r#"aria-checked="false""#));
        assert!(html.contains("Message to Avery Client"));
        assert!(html.contains("Review message"));
        assert!(html.contains("Nothing is sent from this box."));
        assert!(
            !html.contains("<form"),
            "the composer must not post: {html}"
        );
        assert!(!html.contains(r#"name="body""#));
        let plain = dioxus_ssr::render_element(rsx! { Composer { target: target(None) } });
        assert!(!plain.contains(r#"role="switch""#), "{plain}");
    }

    /// The review rendered inside a component, where its Back handler can exist.
    fn review(target: ReplyTarget, body: &str, drafted: bool) -> String {
        #[component]
        fn Harness(target: ReplyTarget, body: String, drafted: bool) -> Element {
            rsx! { ReplyReview { target, body, drafted, on_back: EventHandler::default() } }
        }
        dioxus_ssr::render_element(rsx! { Harness { target, body: body.to_owned(), drafted } })
    }

    #[test]
    fn the_review_names_the_recipient_and_channel_and_is_the_only_form_that_sends() {
        let mut social = target(None);
        social.channel = "Facebook".into();
        social.audiences = vec![("public".into(), "Public reply".into())];
        let html = review(social, "See you Monday.", true);
        assert!(html.contains(r#"action="/app/inbox/c1/replies""#), "{html}");
        assert!(html.contains(r#"name="_csrf" value="synthetic-csrf""#));
        assert!(html.contains("Review before sending"));
        assert!(html.contains("Nothing has been sent."));
        assert!(html.contains("<b>Avery Client</b> by Facebook only when you press Send."));
        assert!(html.contains("The assistant wrote this draft"));
        assert!(html.contains(r#"name="body""#) && html.contains("See you Monday."));
        assert!(html.contains(r#"name="visibility""#));
        assert!(html.contains("Back to editing"));
        assert!(html.contains("Send to Avery Client"));
        let own = review(target(None), "Hi", false);
        assert!(!own.contains("The assistant wrote this draft"));
        assert!(!own.contains(r#"name="visibility""#));
    }

    /// A lawyer's words reach the review only by the button, come back edited, and an empty message opens nothing.
    #[test]
    fn the_lawyers_words_open_in_the_review_and_return_as_edited() {
        let mut page = crate::test_events::Mounted::new(VirtualDom::new(|| {
            rsx! { Composer { target: target(None) } }
        }));
        page.click(0);
        let refused = page.html();
        assert!(refused.contains("Write a message first."));
        assert!(!refused.contains("Review before sending"));
        page.form("input", 0, " See you Monday. ");
        page.click(0);
        let review = page.html();
        assert!(review.contains("Review before sending"));
        assert!(review.contains("See you Monday."));
        assert!(!review.contains("The assistant wrote this draft"));
        // The harness keeps the replaced composer's listeners ahead of the review's.
        page.form("input", 1, "See you Tuesday.");
        page.click(1);
        let editing = page.html();
        assert!(editing.contains("Message to Avery Client"));
        assert!(editing.contains("See you Tuesday."), "{editing}");
        assert!(!editing.contains("Review before sending"));
    }

    #[test]
    fn going_back_keeps_the_edits_made_in_the_review() {
        let mut page = crate::test_events::Mounted::new(VirtualDom::new(|| {
            rsx! { ReviewHarness {} }
        }));
        assert!(page.html().contains("Reviewing"));
        page.form("input", 0, "Edited in review.");
        page.click(0);
        let html = page.html();
        assert!(html.contains("Returned: Edited in review."));
    }

    #[component]
    fn ReviewHarness() -> Element {
        let mut returned = use_signal(|| None::<String>);
        rsx! {
            p { if let Some(body) = returned() { "Returned: {body}" } else { "Reviewing" } }
            ReplyReview {
                target: target(None),
                body: "First words.",
                drafted: false,
                on_back: move |body| returned.set(Some(body)),
            }
        }
    }

    #[test]
    fn a_draft_opens_the_review_marked_as_the_assistants() {
        let review = Pending {
            body: "See you Monday.".into(),
            drafted: true,
        };
        assert_eq!(
            after_draft(Ok("See you Monday.".into())),
            (Some(review), None)
        );
        let refused = after_draft(Err(UNAVAILABLE.into()));
        assert_eq!(refused, (None, Some(UNAVAILABLE.into())));
    }

    /// A draft that cannot be fetched says so, opens no review, and leaves the button ready to try again.
    #[tokio::test]
    async fn an_unavailable_assistant_explains_itself_and_opens_no_review() {
        let mut page = crate::test_events::Mounted::new(VirtualDom::new(|| {
            rsx! { Composer { target: target(Some("/app/inbox/c1/assistant-reply")) } }
        }));
        page.click(1);
        assert!(page.html().contains("What should the reply say?"));
        page.click(0);
        page.dom.process_events();
        page.dom.render_immediate_to_vec();
        let html = page.html();
        assert!(html.contains(UNAVAILABLE));
        assert!(!html.contains("Review before sending") && !html.contains("Drafting"));
    }
}
