//! The Matter Workspace page (`/app/projects/{code}/workspace`): a client's
//! questions about their own matter, the model's answers, and the month's
//! model charges ([Matter Workspace](docs/glossary/matter-workspace.md)).
//!
//! The page renders from an injected [`WorkspaceView`]; the portal resolves
//! the participant, the transcript, and the usage statement. The client sees
//! the composer. The firm sees the same transcript without one, so a lawyer
//! reads what the client asked and what the model answered.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

const PAGE_TITLE: &str = "Matter workspace";

/// One transcript entry, oldest first.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceTurn {
    /// A participant's question.
    Prompt { content: String },
    /// The model's answer.
    Reply { content: String },
    /// A document the model opened or listed.
    ToolCall { tool: String, arguments: String },
}

/// The month's model usage, priced at the provider's rates.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default, Debug)]
pub struct WorkspaceUsage {
    /// `YYYY-MM`.
    pub period: String,
    pub completions: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cents: i64,
    /// The model the workspace answers with.
    pub model: String,
}

/// The page contract the portal injects.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default, Debug)]
pub struct WorkspaceView {
    #[serde(default)]
    pub tokens_href: String,
    pub project_code: String,
    pub project_name: String,
    /// The CSRF token the composer's native POST carries.
    pub csrf_token: String,
    pub turns: Vec<WorkspaceTurn>,
    pub usage: WorkspaceUsage,
    /// True for the client: the composer renders. The firm reads only.
    pub can_ask: bool,
    /// True when the last exchange failed and nothing was charged.
    #[serde(default)]
    pub completion_failed: bool,
    /// Why the last top-up did not open, when it did not.
    #[serde(default)]
    pub top_up_refused: Option<String>,
    /// The Workspace Credit balance, rounded down to the cent.
    #[serde(default)]
    pub balance_cents: i64,
    /// What the latest answer cost, in USD micros.
    #[serde(default)]
    pub last_cost_micros: Option<i64>,
    /// True when the last question found no credit to pay for it.
    #[serde(default)]
    pub out_of_credit: bool,
}

/// Cents to dollars for display.
#[must_use]
pub fn format_cents(cents: i64) -> String {
    let cents = cents.max(0);
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// Micros to dollars for display, to the micro with trailing zeros trimmed
/// to the cent: `$0.007095`, `$0.25`.
#[must_use]
pub fn format_micros(micros: i64) -> String {
    let micros = micros.max(0);
    let fraction = format!("{:06}", micros % 1_000_000);
    let trimmed = fraction.trim_end_matches('0');
    let shown = if trimmed.len() < 2 {
        &fraction[..2]
    } else {
        trimmed
    };
    format!("${}.{shown}", micros / 1_000_000)
}

fn credit(view: &WorkspaceView) -> Element {
    rsx! {
        section { class: "portal-detail__section matter-workspace-credit",
            h2 { "Workspace credit" }
            p { class: "matter-workspace-credit__balance", id: "matter-workspace-balance",
                "{format_cents(view.balance_cents)}"
            }
            {view.last_cost_micros.map(|cost| rsx! {
                p { class: "nav-muted", "The last answer cost {format_micros(cost)}." }
            })}
            {(view.can_ask && view.balance_cents == 0).then(|| rsx! {
                p { class: "nav-muted",
                    a { class: "nav-link", id: "matter-workspace-top-up-link",
                        href: "#matter-workspace-top-up", "Add credit" }
                    " to ask a question."
                }
            })}
        }
    }
}

fn tool_label(tool: &str) -> &'static str {
    match tool {
        "list_matter_documents" => "Looked through your documents",
        "read_matter_document" => "Read a document",
        _ => "Used a tool",
    }
}

fn transcript(turns: &[WorkspaceTurn]) -> Element {
    if turns.is_empty() {
        return rsx! {
            p { class: "nav-muted matter-workspace-empty", "No questions yet." }
        };
    }
    rsx! {
        section { class: "legal-sandbox-transcript portal-detail__section",
            h2 { "Questions and answers" }
            for turn in turns.iter() {
                match turn {
                    WorkspaceTurn::Prompt { content } => rsx! {
                        div { class: "legal-sandbox-turn legal-sandbox-turn--prompt",
                            p { class: "legal-sandbox-turn__meta", "Question" }
                            p { class: "legal-sandbox-turn__body", "{content}" }
                        }
                    },
                    WorkspaceTurn::Reply { content } => rsx! {
                        div { class: "legal-sandbox-turn legal-sandbox-turn--reply",
                            p { class: "legal-sandbox-turn__meta", "AI model (not legal advice)" }
                            p { class: "legal-sandbox-turn__body", "{content}" }
                        }
                    },
                    WorkspaceTurn::ToolCall { tool, .. } => rsx! {
                        div { class: "legal-sandbox-turn legal-sandbox-turn--tool-call",
                            p { class: "legal-sandbox-turn__meta", "{tool_label(tool)}" }
                        }
                    },
                }
            }
        }
    }
}

fn usage(usage: &WorkspaceUsage) -> Element {
    rsx! {
        section { class: "legal-sandbox-meter portal-detail__section",
            h2 { "Model charges for {usage.period}" }
            p { class: "matter-workspace-usage__total", "{format_cents(usage.cents)}" }
            p { class: "nav-muted",
                "{usage.completions} answers, {usage.input_tokens} tokens read and "
                "{usage.output_tokens} tokens written by {usage.model}. Google charges "
                "by the token; this is that charge with no markup, passed on as a cost "
                "on your statement."
            }
        }
    }
}

fn composer(view: &WorkspaceView) -> Element {
    rsx! {
        section { class: "portal-detail__section",
            h2 { "Ask about your case" }
            form { class: "legal-sandbox-composer", method: "post",
                action: "/app/projects/{view.project_code}/workspace/messages",
                input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                textarea {
                    class: "nav-input",
                    id: "matter-workspace-prompt",
                    name: "prompt",
                    rows: "4",
                    placeholder: "For example: what does the restraining order require of me?",
                    required: true,
                }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Ask" }
            }
        }
    }
}

fn top_up(view: &WorkspaceView) -> Element {
    rsx! {
        section { class: "portal-detail__section matter-workspace-top-up",
            h2 { "Add credit" }
            p { class: "nav-muted",
                "Credit pays for answers at Google's price. It is held in your "
                "lawyer's trust account and never expires; what is left when your "
                "matter closes pays any open invoice and the rest is refunded. "
                "Stripe's card fee is added at cost as its own line."
            }
            form { class: "legal-sandbox-composer", method: "post",
                action: "/app/projects/{view.project_code}/workspace/top-up",
                input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                label { r#for: "matter-workspace-top-up", "Amount in dollars (at least $10)" }
                input {
                    class: "nav-input",
                    id: "matter-workspace-top-up",
                    name: "dollars",
                    r#type: "number",
                    min: "10",
                    step: "1",
                    value: "10",
                    required: true,
                }
                button { class: "nav-btn", r#type: "submit", "Add credit" }
            }
        }
    }
}

/// The page as server-rendered HTML.
#[cfg(feature = "server")]
#[must_use]
pub fn page_html(view: &WorkspaceView) -> String {
    crate::error_pages::signed_in_document(
        PAGE_TITLE,
        views::brand::FIRM_BRAND.site_name,
        &dioxus_ssr::render_element(workspace_body(view)),
    )
}

/// The loaded page.
pub fn workspace_body(view: &WorkspaceView) -> Element {
    rsx! {
        document::Title { "{PAGE_TITLE}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }

        main { id: "matter-workspace", class: "nav-theme portal-conversation",
            crate::components::BackBreadcrumb {
                href: format!("/app/projects/{}", view.project_code),
                label: view.project_name.clone(),
            }
            h1 { "Matter workspace" }
            p { class: "nav-muted matter-workspace-disclosure",
                "Ask an AI model questions about your case. It can read the documents "
                "your lawyer has shared with you. Its answers are not legal advice and "
                "can be wrong: ask your lawyer before you act on one. Your lawyer can "
                "read these questions and answers. Each one is deleted 30 days after "
                "it is written."
            }

            {view.completion_failed.then(|| rsx! {
                p { class: "status-chip status-chip--due matter-workspace-error",
                    "The model didn't answer that one, and nothing was charged. "
                    "Your question is saved below; try again."
                }
            })}

            {view.out_of_credit.then(|| rsx! {
                p { class: "status-chip status-chip--due matter-workspace-error",
                    "Your workspace credit has run out. Your question is saved below; "
                    a { class: "nav-link", href: "#matter-workspace-top-up", "add credit" }
                    " and ask again."
                }
            })}

            {view.top_up_refused.as_deref().map(|reason| rsx! {
                p { class: "status-chip status-chip--due matter-workspace-error",
                    "No credit was added: {reason}."
                }
            })}

            {credit(view)}
            {transcript(&view.turns)}
            {usage(&view.usage)}
            {view.can_ask.then(|| composer(view))}
            {view.can_ask.then(|| top_up(view))}
        }
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    fn view(can_ask: bool) -> WorkspaceView {
        WorkspaceView {
            project_code: "synthetic-matter".into(),
            project_name: "Synthetic Matter".into(),
            csrf_token: "token".into(),
            turns: vec![
                WorkspaceTurn::Prompt {
                    content: "When is my hearing?".into(),
                },
                WorkspaceTurn::ToolCall {
                    tool: "read_matter_document".into(),
                    arguments: r#"{"document_id":"x"}"#.into(),
                },
                WorkspaceTurn::Reply {
                    content: "The order sets it for January 5.".into(),
                },
            ],
            usage: WorkspaceUsage {
                period: "2026-12".into(),
                completions: 2,
                input_tokens: 12_000,
                output_tokens: 800,
                cents: 4,
                model: "claude-sonnet-5-5".into(),
            },
            can_ask,
            ..WorkspaceView::default()
        }
    }

    #[test]
    fn the_client_sees_the_transcript_charges_and_composer() {
        let html = page_html(&view(true));
        assert!(html.contains("When is my hearing?"));
        assert!(html.contains("Read a document"));
        assert!(
            !html.contains("document_id"),
            "tool arguments stay off the page"
        );
        assert!(html.contains("$0.04"));
        assert!(html.contains("not legal advice"));
        assert!(html.contains("deleted 30 days after"));
        assert!(html.contains("/app/projects/synthetic-matter/workspace/messages"));
        assert!(html.contains("/app/projects/synthetic-matter/workspace/top-up"));
    }

    #[test]
    fn the_firm_reads_without_a_composer() {
        let html = page_html(&view(false));
        assert!(html.contains("When is my hearing?"));
        assert!(!html.contains("workspace/messages"));
        assert!(
            !html.contains("workspace/top-up"),
            "only the client adds credit"
        );
    }

    #[test]
    fn both_sides_see_the_balance_and_only_the_client_at_zero_sees_add_credit() {
        let mut client = view(true);
        client.balance_cents = 0;
        client.last_cost_micros = Some(7_095);
        client.out_of_credit = true;
        let html = page_html(&client);
        assert!(html.contains("matter-workspace-top-up-link"));
        assert!(html.contains("credit has run out"));
        assert!(html.contains("$0.007095"));
        let mut firm = view(false);
        firm.balance_cents = 1_234;
        let html = page_html(&firm);
        assert!(html.contains("$12.34"));
        assert!(!html.contains("matter-workspace-top-up-link"));
    }

    #[test]
    fn micros_format_to_the_micro() {
        assert_eq!(format_micros(7_095), "$0.007095");
        assert_eq!(format_micros(250_000), "$0.25");
        assert_eq!(format_micros(12_000_000), "$12.00");
    }

    #[test]
    fn cents_format_as_dollars() {
        assert_eq!(format_cents(0), "$0.00");
        assert_eq!(format_cents(1_234), "$12.34");
    }
}
