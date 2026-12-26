//! The Notation Run page at `/app/lawyer/notations/{id}/run`: one pass
//! through a Notation's own embedded workflow, drawn as a flow diagram, with
//! the matter it belongs to, its reviewer, what each state produced, and the
//! next action on the state it advances.
//!
//! The portal pre-layer resolves everything (the Notation's pinned workflow,
//! its Notation Events, render provenance, envelope status, and earlier
//! attempts) and injects it as [`InjectedNotationRun`]; this module only
//! renders. The actions post to the same lawyer doors the review page uses.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::intake_review::RenderProvenance;
use crate::notation_workflow::{RunProgress, WorkflowDiagram, WorkflowStateView};

/// The matter a Notation belongs to, as its review and run pages name it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct MatterHeader {
    pub project_name: String,
    pub project_code: String,
    #[serde(default)]
    pub client: Option<String>,
    pub brand_key: String,
}

impl MatterHeader {
    #[must_use]
    pub fn project_href(&self) -> String {
        format!("/app/projects/{}", self.project_code)
    }
}

/// The lawyer a Notation at Lawyer Review is routed to: the signed-in lawyer
/// whose session moved it there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Reviewer {
    pub name: String,
    pub email: String,
}

/// The header both Notation pages open with: the Project's name and code
/// linking to its show page, the client, the Brand, and the reviewer.
pub fn matter_header(header: Option<&MatterHeader>, reviewer: Option<&Reviewer>) -> Element {
    let Some(header) = header else {
        return rsx! {};
    };
    let client = header.client.clone().unwrap_or_else(|| "—".to_string());
    let reviewer = reviewer.map_or_else(
        || "No lawyer has moved it to review".to_string(),
        |reviewer| format!("{} <{}>", reviewer.name, reviewer.email),
    );
    rsx! {
        section { class: "notation-matter", "aria-label": "Matter",
            dl { class: "detail-dl",
                dt { "Project" }
                dd {
                    a { href: "{header.project_href()}", "{header.project_name}" }
                    " "
                    code { "{header.project_code}" }
                }
                dt { "Client" }
                dd { "{client}" }
                dt { "Brand" }
                dd { code { "{header.brand_key}" } }
                dt { "Reviewer" }
                dd { "{reviewer}" }
            }
        }
    }
}

/// A next action on the state it advances.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum RunAction {
    /// A CSRF-protected form post to a lawyer door.
    Post { label: String, action: String },
    /// A link, such as the sender view.
    Link { label: String, href: String },
}

/// An attempt at the same Draft on the Project, newest first. Re-rendering
/// supersedes the current attempt and opens the next.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct RunAttempt {
    pub notation_id: String,
    pub state: String,
    pub opened_at: String,
    #[serde(default)]
    pub superseded_at: Option<String>,
    /// How a superseded attempt ended: `voided` or `cancelled`.
    #[serde(default)]
    pub end_state: Option<String>,
}

/// Everything the run page renders, resolved by the portal pre-layer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct NotationRunData {
    pub notation_id: String,
    pub template_code: String,
    #[serde(default)]
    pub header: Option<MatterHeader>,
    #[serde(default)]
    pub reviewer: Option<Reviewer>,
    pub workflow: Vec<WorkflowStateView>,
    pub progress: RunProgress,
    /// Next actions keyed by the state each advances.
    #[serde(default)]
    pub actions: Vec<(String, RunAction)>,
    #[serde(default)]
    pub render: Option<RenderProvenance>,
    #[serde(default)]
    pub signature_request_id: Option<String>,
    #[serde(default)]
    pub envelope_status: Option<String>,
    #[serde(default)]
    pub signature_seal: Option<crate::components::SignatureSealData>,
    #[serde(default)]
    pub attempts: Vec<RunAttempt>,
}

/// The resolved run the portal pre-layer injects per request.
#[derive(Clone, Default)]
pub struct InjectedNotationRun(pub NotationRunData);

/// The page's data plus the session's CSRF token and chrome.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct NotationRunView {
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
    pub data: NotationRunData,
    pub csrf_token: String,
}

/// Read the injected run and the session CSRF token.
#[server]
pub async fn get_notation_run() -> Result<NotationRunView, ServerFnError> {
    crate::admin_listing::require_lawyer().await?;
    let InjectedNotationRun(data) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<InjectedNotationRun>,
        _,
    >()
    .await
    .map(|axum::Extension(injected)| injected)
    .unwrap_or_default();
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    Ok(NotationRunView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        data,
        csrf_token,
    })
}

/// The Notation Run page.
#[component]
pub fn NotationRun() -> Element {
    crate::workspace_page(
        get_notation_run,
        "notation-run",
        "Failed to load this run.",
        |view| run_body(&view),
    )
}

fn run_body(view: &NotationRunView) -> Element {
    let data = &view.data;
    let review_href = format!("/app/lawyer/notations/{}/review", data.notation_id);
    rsx! {
        document::Title { "{view.firm_name} | Lawyer | Notations | Run" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "/public/css/catalog.css" }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::AppShell { active: "Projects", path: crate::app_chrome::APP_PROJECTS_HREF,
        div { id: "notation-run", tabindex: "-1", class: "nav-theme",
            h1 { "Notation Run: " code { "{data.template_code}" } }
            { matter_header(data.header.as_ref(), data.reviewer.as_ref()) }
            p { a { href: "{review_href}", "Read the document on its review page" } }
            if let Some(seal) = data.signature_seal.clone() {
                crate::components::SignatureSeal { seal }
            }
            if let Some(stale) = data.render.as_ref().and_then(|render| render.stale.as_ref()) {
                p { class: "nav-callout", role: "alert",
                    "This render is stale: {stale}. Re-render it before preparing an envelope."
                }
            }
            WorkflowDiagram { states: data.workflow.clone(), run: Some(data.progress.clone()) }
            h2 { "Steps" }
            ol { class: "notation-run__steps",
                for step in &data.progress.steps {
                    li { id: "run-step-{step.state}",
                        code { "{step.state}" }
                        if let Some(at) = &step.entered_at { " — entered {at}" }
                        if let Some(artifact) = &step.artifact { " — {artifact}" }
                        for (_, action) in data.actions.iter().filter(|(state, _)| *state == step.state) {
                            { run_action(action, &view.csrf_token) }
                        }
                    }
                }
            }
            if let Some(envelope) = &data.signature_request_id {
                p {
                    "Envelope " code { "{envelope}" }
                    if let Some(status) = &data.envelope_status { " — {status}" }
                }
            }
            if data.attempts.len() > 1 {
                h2 { "Attempts" }
                ol { reversed: true,
                    for attempt in &data.attempts {
                        li {
                            a { href: "/app/lawyer/notations/{attempt.notation_id}/run",
                                "opened {attempt.opened_at}"
                            }
                            " — "
                            code { "{attempt.state}" }
                            if let (Some(end), Some(at)) = (&attempt.end_state, &attempt.superseded_at) { " — {end} {at}" }
                            if attempt.notation_id == data.notation_id { " (this run)" }
                        }
                    }
                }
            }
        }
        }
    }
}

fn run_action(action: &RunAction, csrf: &str) -> Element {
    match action {
        RunAction::Post { label, action } => rsx! {
            form { method: "post", action: "{action}", "aria-label": "{label}",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "{label}" }
            }
        },
        RunAction::Link { label, href } => rsx! {
            p { a { class: "nav-btn", href: "{href}", "{label}" } }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notation_workflow::RunStep;

    fn view() -> NotationRunView {
        NotationRunView {
            tokens_href: String::new(),
            firm_name: "Neon Law".into(),
            csrf_token: "TOK".into(),
            data: NotationRunData {
                notation_id: "n-2".into(),
                template_code: "onboarding__letter".into(),
                header: Some(MatterHeader {
                    project_name: "Synthetic Matter".into(),
                    project_code: "synthetic-matter".into(),
                    client: Some("Synthetic Client".into()),
                    brand_key: "daybridge".into(),
                }),
                reviewer: Some(Reviewer {
                    name: "Signing Lawyer".into(),
                    email: "lawyer@example.com".into(),
                }),
                workflow: vec![
                    WorkflowStateView {
                        name: "BEGIN".into(),
                        transitions: vec![("intake_submitted".into(), "lawyer_review".into())],
                    },
                    WorkflowStateView {
                        name: "lawyer_review".into(),
                        transitions: vec![("approved".into(), "END".into())],
                    },
                    WorkflowStateView {
                        name: "END".into(),
                        transitions: Vec::new(),
                    },
                ],
                progress: RunProgress {
                    current: "lawyer_review".into(),
                    steps: vec![RunStep {
                        state: "lawyer_review".into(),
                        entered_at: Some("2026-12-10T10:00:00+00:00".into()),
                        artifact: None,
                        has_action: true,
                    }],
                },
                actions: vec![(
                    "lawyer_review".into(),
                    RunAction::Post {
                        label: "Approve and render PDF".into(),
                        action: "/app/lawyer/notations/n-2/approve-send".into(),
                    },
                )],
                attempts: vec![
                    RunAttempt {
                        notation_id: "n-2".into(),
                        state: "lawyer_review".into(),
                        opened_at: "2026-12-10".into(),
                        superseded_at: None,
                        end_state: None,
                    },
                    RunAttempt {
                        notation_id: "n-1".into(),
                        state: "generate_pdf__engagement_pdf".into(),
                        opened_at: "2026-12-09".into(),
                        superseded_at: Some("2026-12-10".into()),
                        end_state: Some("voided".into()),
                    },
                ],
                ..NotationRunData::default()
            },
        }
    }

    #[test]
    fn the_run_names_its_matter_and_reviewer_and_offers_the_next_action_on_its_state() {
        let html = dioxus_ssr::render_element(run_body(&view()));
        for expected in [
            "href=\"/app/projects/synthetic-matter\"",
            "Synthetic Matter",
            "Synthetic Client",
            "daybridge",
            "Signing Lawyer &#60;lawyer@example.com&#62;",
            "id=\"run-step-lawyer_review\"",
            "action=\"/app/lawyer/notations/n-2/approve-send\"",
            "value=\"TOK\"",
            "href=\"/app/lawyer/notations/n-1/run\"",
            "voided 2026-12-10",
            "notation-workflow__node--current",
        ] {
            assert!(html.contains(expected), "{expected} missing: {html}");
        }
    }

    #[test]
    fn the_run_shows_the_open_signature_request_without_an_execution_mark() {
        use crate::components::{SealSigner, SignatureSealData};

        let mut run = view();
        run.data.signature_seal = Some(SignatureSealData {
            provider: "docusign".into(),
            signers: vec![SealSigner::default()],
            ..SignatureSealData::default()
        });
        let html = dioxus_ssr::render_element(run_body(&run));
        assert!(html.contains(r#"data-state="awaiting""#));
        assert!(html.contains("Awaiting signature (client)."));
        assert!(!html.contains("navigator-signature__seal"));
    }

    #[test]
    fn a_stale_render_is_called_out_before_the_diagram() {
        let mut view = view();
        view.data.render = Some(RenderProvenance {
            stale: Some("rendered on neon, not daybridge".into()),
            ..RenderProvenance::default()
        });
        let html = dioxus_ssr::render_element(run_body(&view));
        assert!(html.contains("This render is stale: rendered on neon, not daybridge."));
    }

    /// A run with no recorded client says so with a dash, and its envelope reads beside its status.
    #[test]
    fn an_envelope_reads_with_its_status_and_a_missing_client_as_a_dash() {
        let mut view = view();
        view.data.header.as_mut().unwrap().client = None;
        view.data.signature_request_id = Some("envelope-1".into());
        view.data.envelope_status = Some("completed".into());
        let html = dioxus_ssr::render_element(run_body(&view));
        assert!(html.contains("<dd>—</dd>"));
        assert!(html.contains("<code>envelope-1</code> — completed"),);
        view.data.envelope_status = None;
        let html = dioxus_ssr::render_element(run_body(&view));
        assert!(!html.contains("completed"));
    }
}
