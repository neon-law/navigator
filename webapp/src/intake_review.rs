//! The notation review-and-send screen as a Dioxus component (#956 Phase 4) —
//! where an attorney reads the assembled document and decides.
//!
//! The successor to the `views::pages::admin::retainers::result`. This is
//! the page a **binding** envelope goes out from, so the three phases it keys
//! off stay exactly as they were:
//!
//! | condition | phase |
//! | --- | --- |
//! | no envelope, state `lawyer_review` | awaiting attorney review — approve, or request changes |
//! | no envelope, state `generate_pdf__*` | approved; document rendering — send |
//! | state `reask__client` | sent back for changes — re-collect |
//! | otherwise | intake started |
//!
//! Approval saves the rendered PDF, and sending dispatches the envelope.
//! The PDF download renders a review copy before either action.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// One questionnaire question the "Request changes" panel offers to flag.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ReaskQuestion {
    /// The state code — the checkbox posts as `q:{code}`.
    pub code: String,
    pub label: String,
}

/// One declared signer's own step on the notation's envelope. The
/// wasm-safe mirror of `portal::signature_status::EnvelopeSignerState`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct EnvelopeSignerView {
    /// The declared role (`client`, `firm`, …) in routing order.
    pub role: String,
    /// The provider recorded this recipient's completion.
    pub signed: bool,
}

/// The notation's envelope status card (LAW-326) — read off the durable
/// signature record the send path wrote and the webhook stamps. `None`
/// until a prepare or send persisted an envelope; the page renders no
/// card rather than an empty one. The wasm-safe mirror of
/// `portal::signature_status::EnvelopeStatusReport`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct EnvelopeCard {
    /// The provider's envelope id.
    pub request_id: String,
    /// The provider that executed the request (e.g. `docusign`).
    pub provider: String,
    /// Envelope-wide lifecycle state: `requested`, `completed`,
    /// `declined`, `voided`, or `expired`.
    pub state: String,
    /// Every declared signer in routing order, with their own step.
    pub signers: Vec<EnvelopeSignerView>,
    /// RFC 3339 timestamp of the record's last movement.
    pub updated_at: Option<String>,
    /// The lawyer's one-click window into the provider's own console for
    /// this envelope — the sender-view route this page's host serves.
    pub sender_view_href: String,
}

/// A submitted review whose PDF is still pending or whose worker run failed.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalNotice {
    Pending,
    Failed,
}

/// A drafting decision on the pinned Template, with an open value when no answer was recorded.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct DraftingDecision {
    pub label: String,
    pub value: Option<String>,
}

/// The latest Answer for one questionnaire step, shown with its provenance.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct NotationAnswerRow {
    pub notation_id: String,
    pub notation: String,
    pub respondent: String,
    pub question: String,
    pub step: Option<String>,
    pub value: String,
    pub source: String,
    pub author: Option<String>,
    /// The recorded instant, RFC 3339, for the `time` element.
    pub recorded_at: String,
    /// The same instant as a person reads it, on the matter's clock.
    #[serde(default)]
    pub recorded: String,
    /// Template title of the Notation that first recorded this value on the
    /// Project, when this row confirms that Project Answer.
    #[serde(default)]
    pub reused_from: Option<String>,
}

/// Rows for the answer table, each time written on the matter's clock.
#[cfg(feature = "server")]
#[must_use]
pub fn answer_rows(
    answers: Vec<store::answers::MatterAnswer>,
    zone: store::projects::CalendarZone,
) -> Vec<NotationAnswerRow> {
    answers
        .into_iter()
        .map(|row| NotationAnswerRow {
            notation_id: row.notation_id.to_string(),
            notation: row.notation,
            respondent: row.respondent,
            question: row.question,
            step: row.step,
            value: row.value,
            source: row.source,
            author: row.author,
            recorded: crate::project_timeline::timed_date(row.recorded_at, zone),
            recorded_at: row.recorded_at.to_rfc3339(),
            reused_from: row.reused_from,
        })
        .collect()
}

/// The answer table. `by_notation` adds the Notation column a table spanning
/// a whole matter needs; one Notation's own review page leaves it out.
pub(crate) fn answer_table(
    rows: &[NotationAnswerRow],
    by_notation: bool,
    reask: &[ReaskQuestion],
) -> Element {
    rsx! {
        div { class: "nav-table-wrap",
            table { class: "nav-table",
                thead { tr {
                    if by_notation { th { scope: "col", "Notation" } }
                    for heading in ["Question", "Answer", "Respondent", "Source", "Author", "Recorded"] {
                        th { scope: "col", "{heading}" }
                    }
                    if !reask.is_empty() { th { scope: "col", "Correction" } }
                } }
                tbody {
                    for answer in rows {
                        tr {
                            if by_notation { td { "{answer.notation}" } }
                            td { "{answer.question}" if let Some(step) = &answer.step { small { " ({step})" } } }
                            td { "{answer.value}" }
                            td { "{answer.respondent}" }
                            td {
                                "{answer.source}"
                                if let Some(from) = &answer.reused_from {
                                    small { " (from {from})" }
                                }
                            }
                            td { {answer.author.as_deref().unwrap_or("Not recorded")} }
                            td { time { datetime: "{answer.recorded_at}", "{answer.recorded}" } }
                            if !reask.is_empty() {
                                td {
                                    if let Some(question) = reask.iter().find(|q| Some(&q.code) == answer.step.as_ref()) {
                                        a { href: "#q-{question.code}", "Flag answer" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Placement coordinates in PDF points, formatted for the review table.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SignaturePlacementRow {
    pub signer: String,
    pub field: String,
    pub page: usize,
    pub x: String,
    pub y: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SignaturePlacementReview {
    pub pdf_sha256: String,
    pub fields: Vec<SignaturePlacementRow>,
    pub duplicate_anchors: Vec<String>,
    pub missing_anchors: Vec<String>,
}

/// The review screen, resolved by the portal pre-layer.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct IntakeReviewData {
    #[serde(default)]
    pub counsel_preview_digest: Option<String>,
    pub notation_id: String,
    pub workflow_state: String,
    #[serde(default)]
    pub document_ready: bool,
    #[serde(default)]
    pub approval_notice: Option<ApprovalNotice>,
    /// Present once an envelope has gone out. Its presence is half of the
    /// phase decision, so it is never inferred from the state alone.
    pub signature_request_id: Option<String>,
    #[serde(default)]
    pub signature_seal: Option<crate::components::SignatureSealData>,
    /// The assembled document, rendered to HTML — what actually gets signed.
    pub rendered_html: String,
    /// Data placeholders and empty schedules that remain in the rendered body.
    #[serde(default)]
    pub unanswered: Vec<String>,
    /// True when governing law was filled as Nevada because no answer was stored.
    #[serde(default)]
    pub governing_law_defaulted: bool,
    #[serde(default)]
    pub drafting_decisions: Vec<DraftingDecision>,
    pub reask_questions: Vec<ReaskQuestion>,
    #[serde(default)]
    pub answers: Vec<NotationAnswerRow>,
    /// The envelope status card — `None` until a prepare or send
    /// persisted an envelope.
    #[serde(default)]
    pub envelope: Option<EnvelopeCard>,
    #[serde(default)]
    pub signature_placements: Option<SignaturePlacementReview>,
    #[serde(default)]
    pub declaration_signing: Option<DeclarationSigning>,
    /// The catalog string for the approve-and-send action, resolved server-side
    /// so the button and its accessible name cannot drift apart.
    pub approve_send_label: String,
    /// The letter's own title. Present for an offboarding letter so the review
    /// page does not use a retainer phase heading.
    #[serde(default)]
    pub document_title: Option<String>,
    /// The firm has signed the closing letter and a lawyer can close the Project
    /// by confirming delivery.
    #[serde(default)]
    pub confirm_delivery: bool,
    /// What the rendered document was assembled from, once it was rendered.
    #[serde(default)]
    pub render: Option<RenderProvenance>,
    /// The matter the Notation belongs to.
    #[serde(default)]
    pub header: Option<crate::notation_run::MatterHeader>,
    /// The lawyer the review is routed to.
    #[serde(default)]
    pub reviewer: Option<crate::notation_run::Reviewer>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum DeclarationSigning {
    Client { name: String, email: String },
    WrongRespondent { open_href: String },
    ClientEmailMismatch,
}

/// What a Notation's rendered document was assembled from: the Draft
/// revision, the Brand whose letterhead framed it, and that letterhead's
/// revision. `stale` names why a render no longer matches its Project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct RenderProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letterhead_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<String>,
}

/// The resolved review screen the portal pre-layer injects per request.
#[derive(Clone, Default)]
pub struct InjectedIntakeReview(pub IntakeReviewData);

/// Everything the page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct IntakeReviewView {
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    pub data: IntakeReviewData,
    pub csrf_token: String,
    pub role: ViewerRole,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
}

/// Read the injected review data, the viewer's tier and the session CSRF token.
/// The database, storage and template-assembly work already happened in the
/// portal pre-layer, so this loader only assembles them.
#[server]
pub async fn get_intake_review() -> Result<IntakeReviewView, ServerFnError> {
    let role = crate::admin_listing::require_lawyer().await?;
    let InjectedIntakeReview(data) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<InjectedIntakeReview>,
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

    Ok(IntakeReviewView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        data,
        csrf_token,
        role,
    })
}

/// The notation review-and-send screen.
#[component]
pub fn IntakeReview() -> Element {
    crate::workspace_page(
        get_intake_review,
        "intake-review",
        "Failed to load this notation.",
        |view| review_body(&view),
    )
}

/// Which of the four phases the notation is in. Keyed off the workflow state
/// **and** whether an envelope has gone out — a state alone cannot tell them
/// apart once one has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitingReview,
    ReadyToSend,
    SentBack,
    Started,
}

impl Phase {
    fn of(workflow_state: &str, signature_request_id: Option<&str>) -> Self {
        let no_envelope = signature_request_id.is_none();
        if no_envelope && workflow_state == "lawyer_review" {
            Self::AwaitingReview
        } else if no_envelope && workflow_state.starts_with("generate_pdf__") {
            Self::ReadyToSend
        } else if workflow_state == "reask__client" {
            Self::SentBack
        } else {
            Self::Started
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::AwaitingReview => "Awaiting attorney review",
            Self::ReadyToSend => "Approved for signature",
            Self::SentBack => "Sent back for changes",
            Self::Started => "Retainer intake started",
        }
    }
}

/// The loaded screen. Split from the component so the tests render a fixed view
/// without standing up the server function.
struct ReviewActions {
    approve_send: String,
    confirm_delivery: String,
    send: String,
    request_changes: String,
    reask: String,
}

fn review_actions(notation_id: &str) -> ReviewActions {
    let action = |name: &str| format!("/app/lawyer/notations/{notation_id}/{name}");
    ReviewActions {
        approve_send: action("approve-send"),
        confirm_delivery: action("confirm-delivery"),
        send: action("send"),
        request_changes: action("request-changes"),
        reask: action("reask"),
    }
}

fn review_heading(data: &IntakeReviewData, phase: Phase) -> &str {
    data.document_title
        .as_deref()
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| phase.heading())
}

fn review_navigation(notation_id: &str, preview_digest: Option<&str>) -> Element {
    rsx! {
        p { a { href: "/app/lawyer/notations/{notation_id}/run", "Follow this Notation's run" } }
        p { a { href: "/app/lawyer/notations/{notation_id}/cite-check", "Check record citations" } }
        if let Some(digest) = preview_digest {
            p { role: "status", "Counsel preview. Publish the Draft and open a new Notation to approve or send it." }
            p { "Draft SHA-256 " code { "{digest}" } }
        }
    }
}

fn review_phase(data: &IntakeReviewData) -> Phase {
    let declaration_draft = data.declaration_signing.is_some()
        && data
            .envelope
            .as_ref()
            .is_some_and(|envelope| envelope.state == "draft");
    let request_id = data
        .signature_request_id
        .as_deref()
        .filter(|_| !declaration_draft);
    if declaration_draft && data.workflow_state.starts_with("sent_for_signature__") {
        Phase::ReadyToSend
    } else {
        Phase::of(&data.workflow_state, request_id)
    }
}

fn review_body(view: &IntakeReviewView) -> Element {
    let data = &view.data;
    let phase = review_phase(data);
    let heading = review_heading(data, phase);
    let notation_id = data.notation_id.clone();
    let actions = review_actions(&notation_id);
    let csrf = view.csrf_token.clone();
    let signature = data.signature_request_id.clone().unwrap_or("—".to_string());
    let approve_label = data.approve_send_label.clone();
    let review_only = data.counsel_preview_digest.is_some();
    let offers_reask = !review_only && !data.reask_questions.is_empty();
    let can_approve =
        !review_only && phase == Phase::AwaitingReview && data.approval_notice.is_none();
    let can_send = !review_only
        && phase == Phase::ReadyToSend
        && data.document_ready
        && matches!(
            data.declaration_signing,
            None | Some(DeclarationSigning::Client { .. })
        );

    rsx! {
        document::Title { "{view.firm_name} | Lawyer | Notations | Review" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: crate::components::NOTATION_DOCUMENT_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::AppShell { active: "Projects", path: crate::app_chrome::APP_PROJECTS_HREF,
        div { id: "intake-review", tabindex: "-1", class: "nav-theme",
            h1 { "{heading}" }
            { crate::notation_run::matter_header(data.header.as_ref(), data.reviewer.as_ref()) }
            { review_navigation(&notation_id, data.counsel_preview_digest.as_deref()) }
            if can_approve {
                p { class: "nav-muted",
                    "Review the document before approving the PDF."
                }
            }
            { approval_notice(data.approval_notice) }
            if phase == Phase::ReadyToSend && !data.document_ready {
                p { role: "status", "The PDF is rendering. Refresh to check its status." }
            }
            dl { class: "detail-dl",
                dt { "Notation id" }
                dd { "{notation_id}" }
                dt { "Workflow state" }
                dd { code { "{data.workflow_state}" } }
                dt { "Signature request" }
                dd { code { "{signature}" } }
            }
            { render_provenance(data.render.as_ref()) }
            { review_signatures(data, can_send) }
            if let Some(seal) = data.signature_seal.clone() {
                crate::components::SignatureSeal { seal }
            }
            {review_answers(data, can_approve)}
            if phase == Phase::AwaitingReview && !data.drafting_decisions.is_empty() {
                section { "aria-labelledby": "drafting-decisions",
                    h2 { id: "drafting-decisions", "Drafting decision summary" }
                    dl { class: "detail-dl",
                        for decision in &data.drafting_decisions {
                            dt { "{decision.label}" }
                            dd { {decision.value.as_deref().unwrap_or("Open")} }
                        }
                    }
                    p { "Confirm any required order form, statement of work, service-level agreement, and data processing addendum." }
                }
            }
            if phase == Phase::SentBack {
                p { class: "nav-muted",
                    "The flagged answers were sent back for changes. Re-collect them on the "
                    "re-ask page — on the client's behalf, or let the client correct them "
                    "from their portal — then resubmit for review."
                }
                p {
                    a { class: "nav-btn nav-btn--primary", href: "{actions.reask}",
                        "Re-collect flagged answers"
                    }
                }
            }
            if can_approve {
                form { method: "post", action: "{actions.approve_send}", "aria-label": "{approve_label}",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "{approve_label}" }
                }
                if offers_reask {
                    {request_changes_panel(&actions.request_changes, &csrf, &data.reask_questions)}
                }
            }
            { signature_send_controls(data, &actions.send, &csrf, can_send) }
                { confirm_delivery_form(data.confirm_delivery, &actions.confirm_delivery, &csrf) }
            if data.governing_law_defaulted {
                p { class: "nav-muted", role: "status",
                    "Governing law defaulted to Nevada; confirm or change"
                }
            }
            { rendered_document(data, phase == Phase::AwaitingReview) }
            p {
                a { href: "/app/lawyer/retainers/new", "Start another intake" }
            }
        }
        }
    }
}

fn signature_send_controls(
    data: &IntakeReviewData,
    action: &str,
    csrf: &str,
    can_send: bool,
) -> Element {
    rsx! {
        if let Some(declaration) = &data.declaration_signing {
            { declaration_signing(declaration, data.document_ready, &data.notation_id) }
        }
        if can_send {
            form { id: "signature-send", method: "post", action: "{action}", "aria-label": "Send for signature",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                p { "Sending approves the rendered PDF, signers, and signing fields." }
                button { class: "nav-btn nav-btn--primary", r#type: "submit",
                    "Send for signature"
                }
            }
        }
    }
}

fn declaration_signing(
    signing: &DeclarationSigning,
    document_ready: bool,
    notation_id: &str,
) -> Element {
    rsx! {
        section { "aria-label": "Client declaration signature",
            if document_ready {
                p { a { href: "/app/lawyer/notations/{notation_id}/review?format=approved-pdf", "Download the approved PDF" } }
            }
            match signing {
                DeclarationSigning::Client { name, email } => rsx! {
                    p { "Client signer: {name} ({email})" }
                },
                DeclarationSigning::WrongRespondent { open_href } => rsx! {
                    p { role: "alert", "This declaration must be opened for its intended Project client before requesting signature." }
                    p { a { href: open_href.clone(), "Open declaration for a Project client" } }
                },
                DeclarationSigning::ClientEmailMismatch => rsx! {
                    p { role: "alert", "Verify the client’s email in the answers and on their Person record before requesting signature." }
                },
            }
        }
    }
}

fn rendered_document(data: &IntakeReviewData, awaiting_review: bool) -> Element {
    let notation_id = &data.notation_id;
    rsx! {
        h2 { "Rendered document" }
        if awaiting_review {
            p { a { href: "/app/lawyer/notations/{notation_id}/review?format=pdf", "Download PDF review copy" } }
            if !data.unanswered.is_empty() {
                ul { "aria-label": "Unanswered placeholders",
                    for code in &data.unanswered {
                        li { code { "{code}" } " — unanswered" }
                    }
                }
            }
        }
        // The assembled document, already rendered and sanitized by
        // `views::notation`. This is the artifact that gets signed, so it is
        // emitted as HTML rather than escaped into visible tags.
        div { dangerous_inner_html: "{data.rendered_html}" }
    }
}

/// The render's source revision and letterhead, and a refusal notice when it
/// no longer matches its Project.
fn render_provenance(render: Option<&RenderProvenance>) -> Element {
    let Some(render) = render else {
        return rsx! {};
    };
    let unknown = || "—".to_string();
    let source = render.source_revision.clone().unwrap_or_else(unknown);
    let brand = render.brand_key.clone().unwrap_or_else(unknown);
    let letterhead = render.letterhead_revision.clone().unwrap_or_else(unknown);
    let rendered = render.rendered_at.clone().unwrap_or_else(unknown);
    rsx! {
        section { "aria-labelledby": "render-provenance",
            h2 { id: "render-provenance", "Render" }
            dl { class: "detail-dl",
                dt { "Source revision" }
                dd { code { "{source}" } }
                dt { "Letterhead Brand" }
                dd { code { "{brand}" } }
                dt { "Letterhead revision" }
                dd { code { "{letterhead}" } }
                dt { "Rendered" }
                dd { "{rendered}" }
            }
            if let Some(stale) = &render.stale {
                p { class: "nav-callout", role: "alert",
                    "This render is stale: {stale}. It cannot be prepared for signature."
                }
            }
        }
    }
}

fn review_answers(data: &IntakeReviewData, can_approve: bool) -> Element {
    if data.answers.is_empty() {
        return rsx! {};
    }
    let reask = if can_approve {
        data.reask_questions.as_slice()
    } else {
        &[]
    };
    rsx! {
        section { "aria-labelledby": "notation-answers",
            h2 { id: "notation-answers", "Answers" }
            {answer_table(&data.answers, false, reask)}
        }
    }
}

fn review_signatures(data: &IntakeReviewData, can_send: bool) -> Element {
    rsx! {
        if let Some(placements) = &data.signature_placements {
            { signature_placement_review(
                &data.notation_id,
                placements,
                data.envelope.is_some(),
                can_send,
            ) }
        }
        if let Some(card) = &data.envelope {
            { envelope_card(card) }
        }
    }
}

fn signature_placement_review(
    notation_id: &str,
    review: &SignaturePlacementReview,
    has_envelope: bool,
    can_send: bool,
) -> Element {
    let digest = &review.pdf_sha256;
    let pdf = format!("/app/lawyer/notations/{notation_id}/documents/document?sha256={digest}");
    rsx! {
        section { "aria-labelledby": "signature-placements",
            h2 { id: "signature-placements", "Signature placements" }
            p { a { href: "{pdf}", target: "_blank", rel: "noopener", "Open the reviewed PDF" } }
            p { "PDF SHA-256 " code { "{digest}" } }
            p { "Coordinates are in points from the top left of the page." }
            div { class: "nav-table-wrap",
                table { class: "nav-table",
                    thead { tr {
                        for heading in ["Signer", "Field", "Page", "X", "Y"] {
                            th { scope: "col", "{heading}" }
                        }
                    } }
                    tbody {
                        for row in &review.fields {
                            tr {
                                td { "{row.signer}" }
                                td { "{row.field}" }
                                td { "{row.page}" }
                                td { "{row.x}" }
                                td { "{row.y}" }
                            }
                        }
                    }
                }
            }
            for anchor in &review.duplicate_anchors {
                p { role: "alert", "Duplicate anchor {anchor}" }
            }
            for anchor in &review.missing_anchors {
                p { role: "alert", "Missing anchor {anchor}" }
            }
            if has_envelope {
                p { a { href: "#signature-envelope", "Review envelope status" } }
            }
            if can_send {
                p { a { href: "#signature-send", "Go to send approval" } }
            }
        }
    }
}

/// The envelope's lifecycle state as the lawyer reads it.
fn state_label(state: &str) -> &'static str {
    match state {
        "draft" => "Draft: not sent",
        "requested" | "sent" => "Sent — waiting for signatures.",
        "unconfirmed" => "Delivery has not been confirmed by DocuSign.",
        "completed" => "Completed — every signer has executed the envelope.",
        "declined" => "Declined — a signer refused the envelope.",
        "voided" => "Voided — the envelope was voided before completion.",
        "expired" => "Expired — the envelope expired before completion.",
        _ => "Unknown envelope state.",
    }
}

/// One declared signer's own step, as the card renders it. A role the
/// webhook never recorded stays waiting while the envelope is live; a
/// terminal non-completed envelope names its outcome instead.
fn signer_label(state: &str, signed: bool) -> &'static str {
    if signed {
        "signed"
    } else if matches!(state, "requested" | "sent") {
        "waiting"
    } else {
        "not signed"
    }
}

/// The status card: what went out, where it stands, and each declared
/// signer's own step — with the one-click window into the provider's own
/// console for this envelope.
fn envelope_card(card: &EnvelopeCard) -> Element {
    rsx! {
        section { id: "signature-envelope", class: "envelope-status", "aria-label": "Signature envelope status",
            h2 { "Signature envelope" }
            p { class: "nav-muted", {state_label(&card.state)} }
            dl { class: "detail-dl",
                dt { "Provider" }
                dd { code { "{card.provider}" } }
                dt { "Envelope" }
                dd { code { "{card.request_id}" } }
                if let Some(updated) = &card.updated_at {
                    dt { "Last update" }
                    dd { "{updated}" }
                }
            }
            ul { class: "signer-states",
                for signer in &card.signers {
                    li { "{signer.role}: {signer_label(&card.state, signer.signed)}" }
                }
            }
            p {
                a { class: "nav-btn nav-btn--secondary", href: "{card.sender_view_href}",
                    "Open in DocuSign"
                }
            }
        }
    }
}

/// The "request changes instead" alternative to approving: flag the wrong
/// answers and send the matter back to re-collect them.
///
/// Declining the matter is a separate action — this one keeps it open, which is
/// why the panel is a disclosure under approve rather than a peer of it.
fn request_changes_panel(action: &str, csrf: &str, questions: &[ReaskQuestion]) -> Element {
    rsx! {
        details {
            summary { "Request changes instead" }
            p { class: "nav-muted",
                "Flag the answers that are wrong and send the matter back to "
                "re-collect them. This does not end the matter — declining is a "
                "separate action."
            }
            form {
                class: "nav-form",
                method: "post",
                action: "{action}",
                "aria-label": "Request changes to flagged answers",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                for question in questions.iter() {
                    div { class: "nav-field nav-field--check",
                        input {
                            class: "nav-checkbox",
                            r#type: "checkbox",
                            id: "q-{question.code}",
                            name: "q:{question.code}",
                            value: "on",
                        }
                        label { class: "nav-label", r#for: "q-{question.code}",
                            "{question.label}"
                        }
                    }
                }
                div { class: "nav-field",
                    label { class: "nav-label", r#for: "reask-note",
                        "Note for the re-collection (optional)"
                    }
                    textarea { class: "nav-input", id: "reask-note", name: "note", rows: "2" }
                }
                button { class: "nav-btn nav-btn--secondary", r#type: "submit",
                    "Send back for changes"
                }
            }
        }
    }
}

fn confirm_delivery_form(show: bool, action: &str, csrf: &str) -> Element {
    if !show {
        return rsx! {};
    }
    rsx! {
        form { method: "post", action: "{action}", "aria-label": "Confirm delivery",
            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
            button { class: "nav-btn nav-btn--primary", r#type: "submit", "Confirm delivery" }
        }
        p { class: "nav-muted",
            "Confirming delivery closes the Project, marks open Tasks as done, and cancels open Deadlines."
        }
    }
}

fn approval_notice(notice: Option<ApprovalNotice>) -> Element {
    match notice {
        Some(ApprovalNotice::Pending) => rsx! {
            p { role: "status", "Approval submitted. Refresh to check whether the PDF is ready." }
        },
        Some(ApprovalNotice::Failed) => rsx! {
            p { role: "alert", "The approval run failed. An operator can recover the run before dispatch." }
        },
        None => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTATION: &str = "00000000-0000-0000-0000-00000000002a";

    fn view(state: &str, signature: Option<&str>) -> IntakeReviewView {
        IntakeReviewView {
            tokens_href: String::new(),
            firm_name: "Neon Law".to_string(),
            data: IntakeReviewData {
                notation_id: NOTATION.to_string(),
                workflow_state: state.to_string(),
                document_ready: true,
                approval_notice: None,
                signature_request_id: signature.map(str::to_string),
                signature_seal: None,
                rendered_html: "<article class=\"notation\"><p>body</p></article>".to_string(),
                unanswered: Vec::new(),
                governing_law_defaulted: false,
                drafting_decisions: Vec::new(),
                answers: Vec::new(),
                reask_questions: vec![ReaskQuestion {
                    code: "person__client".to_string(),
                    label: "Client name".to_string(),
                }],
                counsel_preview_digest: None,
                approve_send_label: "Approve and render PDF".to_string(),
                document_title: None,
                confirm_delivery: false,
                envelope: None,
                signature_placements: None,
                declaration_signing: None,
                render: None,
                header: None,
                reviewer: None,
            },
            csrf_token: "TOK".to_string(),
            role: ViewerRole::Lawyer,
        }
    }

    fn render(view: &IntakeReviewView) -> String {
        dioxus_ssr::render_element(review_body(view))
    }

    #[test]
    fn the_review_shows_the_executed_signature_beside_its_signed_copy() {
        use crate::components::{SealSigner, SealState, SignatureSealData};

        let mut review = view("END", Some("review-envelope"));
        review.data.signature_seal = Some(SignatureSealData {
            state: SealState::Signed,
            provider: "docusign".into(),
            signed_at: Some("2026-12-10T13:00:00-08:00".into()),
            signers: vec![SealSigner {
                name: "Synthetic Review Signer".into(),
                ..SealSigner::default()
            }],
            signed_href: Some(format!("/app/lawyer/notations/{NOTATION}/documents/signed")),
            ..SignatureSealData::default()
        });
        let html = render(&review);
        assert!(html.contains(r#"data-state="executed""#));
        assert!(html.contains("Synthetic Review Signer — client"));
        assert!(html.contains("Signed through DocuSign on 2026-12-10."));
        assert!(html.contains(&format!(
            "href=\"/app/lawyer/notations/{NOTATION}/documents/signed\""
        )));
    }

    #[test]
    fn the_review_names_the_render_source_and_letterhead_and_refuses_a_stale_one() {
        let mut view = view("lawyer_review", None);
        assert!(!render(&view).contains("Letterhead Brand"));
        view.data.render = Some(RenderProvenance {
            source_revision: Some("abc1234".into()),
            brand_key: Some("daybridge".into()),
            letterhead_revision: Some("2026-12-10T00:00:00+00:00".into()),
            rendered_at: Some("2026-12-10T01:00:00+00:00".into()),
            stale: None,
        });
        let html = render(&view);
        for expected in [
            "abc1234",
            "daybridge",
            "2026-12-10T00:00:00+00:00",
            "Letterhead Brand",
        ] {
            assert!(html.contains(expected), "{expected} missing: {html}");
        }
        assert!(!html.contains("This render is stale"));
        view.data.render.as_mut().unwrap().stale = Some("rendered on neon, not daybridge".into());
        assert!(render(&view).contains("This render is stale: rendered on neon, not daybridge."));
    }

    #[test]
    fn a_declaration_waits_for_a_matching_client_email_and_its_draft_is_ready_to_send() {
        let mut review = view("sent_for_signature__pending", Some("synthetic-envelope"));
        assert!(review_phase(&review.data) != Phase::ReadyToSend);
        review.data.declaration_signing = Some(DeclarationSigning::ClientEmailMismatch);
        review.data.envelope = Some(EnvelopeCard {
            state: "draft".into(),
            ..EnvelopeCard::default()
        });
        assert!(review_phase(&review.data) == Phase::ReadyToSend);
        assert!(render(&review).contains("Verify the client’s email in the answers"));
    }

    #[test]
    fn answers_show_author_source_time_and_the_existing_reask_action() {
        let mut review = view("lawyer_review", None);
        review.data.answers.push(NotationAnswerRow {
            notation_id: NOTATION.into(),
            notation: "Synthetic Notation".into(),
            respondent: "Synthetic respondent".into(),
            question: "Client name".into(),
            step: Some("person__client".into()),
            value: "Recorded value".into(),
            source: "client".into(),
            author: Some("Synthetic author".into()),
            recorded_at: "2026-12-03T18:00:00Z".into(),
            recorded: "3 Dec 26, 10 AM PT (1 PM ET)".into(),
            reused_from: None,
        });
        let html = render(&review);
        assert!(html.contains("Recorded value") && html.contains("Synthetic author"));
        assert!(
            html.contains(">client</td>") && html.contains(">3 Dec 26, 10 AM PT (1 PM ET)</time>")
        );
        assert!(
            html.contains(r#"datetime="2026-12-03T18:00:00Z""#),
            "{html}"
        );
        assert!(
            !html.contains(">Notation</th>"),
            "one Notation needs no column"
        );
        assert!(html.contains(r##"href="#q-person__client""##));
        // A reader who cannot approve reads the answers and is offered no re-ask.
        let read_only = dioxus_ssr::render_element(review_answers(&review.data, false));
        assert!(read_only.contains("Recorded value"));
        assert!(!read_only.contains(r##"href="#q-person__client""##));
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_answer_row_reads_its_time_on_the_matters_clock() {
        let answer = store::answers::MatterAnswer {
            notation_id: uuid::Uuid::nil(),
            notation: "Onboarding letter".into(),
            respondent: "Synthetic respondent".into(),
            question: "Client name".into(),
            step: None,
            value: "Libra".into(),
            source: "client".into(),
            author: None,
            recorded_at: "2026-12-04T02:05:00Z".parse().unwrap(),
            reused_from: None,
        };
        let rows = answer_rows(vec![answer], "America/Los_Angeles".parse().unwrap());
        let recorded = &rows[0].recorded;
        assert!(recorded.starts_with("3 Dec 26, 6:05 PM PT"), "{recorded}");
        assert_eq!(rows[0].recorded_at, "2026-12-04T02:05:00+00:00");
    }

    #[test]
    fn a_reused_answer_names_the_source_notation() {
        let mut review = view("lawyer_review", None);
        review.data.answers.push(NotationAnswerRow {
            notation_id: NOTATION.into(),
            notation: "Later petition".into(),
            respondent: "Synthetic respondent".into(),
            question: "Client name".into(),
            step: Some("person__client".into()),
            value: "Recorded value".into(),
            source: "client".into(),
            author: Some("Synthetic author".into()),
            recorded_at: "2026-12-03T18:00:00Z".into(),
            recorded: "3 Dec 26, 10 AM PT (1 PM ET)".into(),
            reused_from: Some("Synthetic answer template".into()),
        });
        let html = render(&review);
        assert!(html.contains("from Synthetic answer template"), "{html}");
    }

    #[test]
    fn drafting_decisions_show_recorded_and_open_terms_in_lawyer_review() {
        let mut review = view("lawyer_review", None);
        assert!(!render(&review).contains("Drafting decision summary"));
        review.data.drafting_decisions = vec![
            DraftingDecision {
                label: "Dispute resolution".into(),
                value: Some("AAA arbitration (dispute_resolution@1)".into()),
            },
            DraftingDecision {
                label: "Liability".into(),
                value: None,
            },
        ];

        let html = render(&review);
        assert!(html.contains("Drafting decision summary"));
        assert!(html.contains("AAA arbitration (dispute_resolution@1)"));
        assert!(html.contains("<dt>Liability</dt><dd>Open</dd>"));
        review.data.workflow_state = "signed".into();
        assert!(!render(&review).contains("Drafting decision summary"));
    }

    /// A resolved envelope card the way the portal pre-layer composes it:
    /// declared roles in routing order, each with the webhook's receipt.
    fn envelope_card_fixture(state: &str, signed_roles: &[&str]) -> EnvelopeCard {
        EnvelopeCard {
            request_id: "fake-42-1".to_string(),
            provider: "docusign".to_string(),
            state: state.to_string(),
            signers: vec![
                EnvelopeSignerView {
                    role: "client".to_string(),
                    signed: signed_roles.contains(&"client"),
                },
                EnvelopeSignerView {
                    role: "firm".to_string(),
                    signed: signed_roles.contains(&"firm"),
                },
            ],
            updated_at: Some("2026-11-12T00:00:00+00:00".to_string()),
            sender_view_href: format!("/app/lawyer/notations/{NOTATION}/sender-view"),
        }
    }

    #[test]
    fn the_envelope_card_reports_the_envelope_and_each_signer_s_own_step() {
        let mut v = view("sent_for_signature__pending", Some("fake-42-1"));
        v.data.envelope = Some(envelope_card_fixture("requested", &["client"]));
        let html = render(&v);
        assert!(html.contains("Signature envelope"), "{html}");
        assert!(html.contains("Sent — waiting for signatures."), "{html}");
        assert!(html.contains("client: signed"), "{html}");
        assert!(html.contains("firm: waiting"), "{html}");
        assert!(
            html.contains(&format!(
                "href=\"/app/lawyer/notations/{NOTATION}/sender-view\""
            )),
            "{html}"
        );
        assert!(html.contains("Open in DocuSign"), "{html}");
    }

    #[test]
    fn the_envelope_card_names_the_outcome_on_a_terminal_envelope() {
        let mut v = view("sent_for_signature__pending", Some("fake-42-1"));
        v.data.envelope = Some(envelope_card_fixture("declined", &[]));
        let html = render(&v);
        assert!(
            html.contains("Declined — a signer refused the envelope."),
            "{html}"
        );
        assert!(html.contains("client: not signed"), "{html}");
        assert!(html.contains("firm: not signed"), "{html}");
    }

    #[test]
    fn a_notation_with_no_envelope_renders_no_status_card() {
        let html = render(&view("lawyer_review", None));
        assert!(!html.contains("Signature envelope"), "{html}");
    }

    #[test]
    fn a_declaration_with_a_prepared_draft_can_be_sent_only_for_its_client() {
        let mut review = view("generate_pdf__declaration", Some("fixture-draft"));
        review.data.envelope = Some(envelope_card_fixture("draft", &[]));
        review.data.declaration_signing = Some(DeclarationSigning::Client {
            name: "Synthetic Client".into(),
            email: "client@example.test".into(),
        });
        let dispatch = format!("action=\"/app/lawyer/notations/{NOTATION}/send\"");
        let html = render(&review);
        assert!(html.contains("Draft: not sent"));
        assert!(html.contains("client@example.test"));
        assert!(html.contains("?format=approved-pdf"));
        assert!(html.contains(&dispatch));

        let open_href = "/app/projects/synthetic/notations/new?template_code=declaration";
        review.data.declaration_signing = Some(DeclarationSigning::WrongRespondent {
            open_href: open_href.into(),
        });
        let html = render(&review);
        assert!(html.contains(&format!("href=\"{open_href}\"")));
        assert!(!html.contains(&dispatch));
    }

    #[test]
    fn the_screen_names_the_notation_state_and_signature_request() {
        let html = render(&view("sent_for_signature__pending", Some("stub-42-1")));
        assert!(html.contains(NOTATION), "{html}");
        assert!(html.contains("sent_for_signature__pending"), "{html}");
        assert!(html.contains("stub-42-1"), "{html}");
        // The assembled document is what gets signed, so it renders as markup.
        assert!(
            html.contains("<article class=\"notation\"><p>body</p></article>"),
            "{html}"
        );
    }

    #[test]
    fn awaiting_review_offers_approve_and_the_request_changes_panel() {
        let mut review = view("lawyer_review", None);
        review.data.unanswered = vec!["custom_text__terms".to_string()];
        let html = render(&review);
        assert!(html.contains("Awaiting attorney review"), "{html}");
        assert!(
            html.contains(&format!(
                "href=\"/app/lawyer/notations/{NOTATION}/review?format=pdf\""
            )),
            "{html}"
        );
        assert!(
            html.contains("<code>custom_text__terms</code> — unanswered"),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                "action=\"/app/lawyer/notations/{NOTATION}/approve-send\""
            )),
            "{html}"
        );
        // The flaggable questions post under `q:{code}`, which is what
        // `request_changes_post` parses.
        assert!(html.contains("name=\"q:person__client\""), "{html}");
        assert!(html.contains("name=\"note\""), "{html}");
        // Nothing dispatches an envelope from this phase.
        assert!(
            !html.contains(&format!("action=\"/app/lawyer/notations/{NOTATION}/send\"")),
            "an unapproved notation must not offer send: {html}"
        );
    }

    #[test]
    fn only_the_rendering_phase_offers_the_send_that_dispatches_the_envelope() {
        let html = render(&view("generate_pdf__retainer_pdf", None));
        assert!(html.contains("Approved for signature"), "{html}");
        assert!(
            html.contains(&format!("action=\"/app/lawyer/notations/{NOTATION}/send\"")),
            "{html}"
        );
        // Approval already happened; it is not offered twice.
        assert!(
            !html.contains(&format!(
                "action=\"/app/lawyer/notations/{NOTATION}/approve-send\""
            )),
            "{html}"
        );
    }

    #[test]
    fn approved_notation_waits_for_its_pdf_before_offering_send() {
        let mut review = view("generate_pdf__retainer_pdf", None);
        review.data.document_ready = false;
        let html = render(&review);
        assert!(html.contains("The PDF is rendering."));
        assert!(!html.contains(&format!("action=\"/app/lawyer/notations/{NOTATION}/send\"")));
    }

    #[test]
    fn the_review_places_each_signature_field_on_the_reviewed_pdf() {
        let mut review = view("lawyer_review", None);
        assert!(!render(&review).contains("Signature placements"));
        review.data.signature_placements = Some(SignaturePlacementReview {
            pdf_sha256: "ab".repeat(32),
            fields: vec![SignaturePlacementRow {
                signer: "Synthetic signer".into(),
                field: "Signature".into(),
                page: 3,
                x: "72".into(),
                y: "640".into(),
            }],
            duplicate_anchors: vec!["example-twice".into()],
            missing_anchors: vec!["example-absent".into()],
        });
        let html = render(&review);
        for shown in [
            "Synthetic signer",
            "Duplicate anchor example-twice",
            "Missing anchor example-absent",
        ] {
            assert!(html.contains(shown), "{html}");
        }
    }

    #[test]
    fn the_review_lists_each_placeholder_nobody_answered() {
        let mut review = view("lawyer_review", None);
        assert!(!render(&review).contains("Unanswered placeholders"));
        review.data.unanswered = vec!["custom_text__fee_cap".into()];
        let html = render(&review);
        assert!(html.contains("custom_text__fee_cap") && html.contains("unanswered"));
    }

    #[test]
    fn queued_and_failed_approvals_report_progress_without_offering_another_approval() {
        let mut review = view("lawyer_review", None);
        review.data.approval_notice = Some(ApprovalNotice::Pending);
        let queued = render(&review);
        assert!(queued.contains("Approval submitted."));
        assert!(!queued.contains("/approve-send"));

        review.data.approval_notice = Some(ApprovalNotice::Failed);
        let failed = render(&review);
        assert!(failed.contains("The approval run failed."));
        assert!(!failed.contains("/approve-send"));
    }

    #[test]
    fn an_envelope_already_out_offers_neither_approve_nor_send() {
        // The phase decision reads the signature request, not the state alone —
        // otherwise a `generate_pdf__*` state that already dispatched would
        // offer to dispatch again.
        let html = render(&view("generate_pdf__retainer_pdf", Some("stub-42-1")));
        for action in ["approve-send", "send"] {
            assert!(
                !html.contains(&format!(
                    "action=\"/app/lawyer/notations/{NOTATION}/{action}\""
                )),
                "a dispatched notation must not offer {action}: {html}"
            );
        }
    }

    #[test]
    fn an_offboarding_letter_uses_its_title_and_can_confirm_delivery() {
        let mut review = view("END", None);
        review.data.document_title = Some("Closing Letter".into());
        review.data.confirm_delivery = true;
        let html = render(&review);
        assert!(html.contains("Closing Letter"), "{html}");
        assert!(!html.contains("Retainer intake started"), "{html}");
        assert!(
            html.contains(&format!(
                "action=\"/app/lawyer/notations/{NOTATION}/confirm-delivery\""
            )),
            "{html}"
        );
        assert!(html.contains("Confirm delivery"), "{html}");
        let parked = render(&view("lawyer_review", None));
        assert!(parked.contains("Awaiting attorney review"), "{parked}");
        assert!(
            parked.contains(&format!(
                "action=\"/app/lawyer/notations/{NOTATION}/approve-send\""
            )),
            "{parked}"
        );
    }

    #[test]
    fn a_notation_sent_back_points_at_the_re_ask_page() {
        let html = render(&view("reask__client", None));
        assert!(html.contains("Sent back for changes"), "{html}");
        assert!(
            html.contains(&format!("href=\"/app/lawyer/notations/{NOTATION}/reask\"")),
            "{html}"
        );
        assert!(
            !html.contains(&format!(
                "action=\"/app/lawyer/notations/{NOTATION}/approve-send\""
            )),
            "{html}"
        );
    }

    #[test]
    fn a_notation_with_no_flaggable_questions_hides_the_request_changes_panel() {
        let mut v = view("lawyer_review", None);
        v.data.reask_questions.clear();
        let html = render(&v);
        assert!(
            html.contains("approve-send"),
            "approve still offered: {html}"
        );
        assert!(!html.contains("Request changes instead"), "{html}");
    }

    #[test]
    fn every_write_on_the_page_carries_the_session_csrf_token() {
        let html = render(&view("lawyer_review", None));
        // approve-send + request-changes.
        assert_eq!(
            html.matches("name=\"_csrf\" value=\"TOK\"").count(),
            2,
            "{html}"
        );
    }

    #[test]
    fn awaiting_review_shows_governing_law_defaulted_before_the_draft() {
        let mut defaulted = view("lawyer_review", None);
        defaulted.data.governing_law_defaulted = true;
        let html = render(&defaulted);
        let notice = html
            .find("Governing law defaulted to Nevada; confirm or change")
            .expect("defaulted notice");
        let draft = html.find("Rendered document").expect("draft heading");
        assert!(
            notice < draft,
            "the defaulted notice must appear before the draft: {html}"
        );

        let chosen = render(&view("lawyer_review", None));
        assert!(
            !chosen.contains("Governing law defaulted to Nevada; confirm or change"),
            "a chosen Nevada must not show the defaulted notice: {chosen}"
        );
    }

    #[test]
    fn every_other_envelope_outcome_reads_in_words_and_a_preview_names_its_digest() {
        for (state, said) in [
            (
                "voided",
                "Voided — the envelope was voided before completion.",
            ),
            (
                "expired",
                "Expired — the envelope expired before completion.",
            ),
            ("paused", "Unknown envelope state."),
        ] {
            let mut v = view("sent_for_signature__pending", Some("fake-42-1"));
            v.data.envelope = Some(envelope_card_fixture(state, &[]));
            let html = render(&v);
            assert!(html.contains(said));
        }
        let preview = dioxus_ssr::render_element(super::review_navigation(NOTATION, Some("0a1b")));
        assert!(preview.contains("Counsel preview.") && preview.contains("<code>0a1b</code>"),);
    }
}
