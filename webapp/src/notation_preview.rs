//! `/notations/{slug}` — the public show page for one bundled notation.
//!
//! Every notation — letter or form — reuses the same highlight rendering
//! [`crate::harvard_outline`] built for [`crate::notation_outline`]'s
//! matter-bound recording stage: the body is Markdown either way, so it steps
//! paragraph-by-paragraph with the arrow keys whether or not it carries
//! `I.`/`II.` headings. Wrapped in the public site chrome instead of the
//! `/app` navbar, with no auth or policy gate: this is the same content
//! already published as the notation's raw source on GitHub, just rendered
//! for a reader rather than a git browser.
//!
//! A form additionally gets a link to the government's own blank form (the
//! template's `origin_url`) when one is declared — `None` for a letter. The
//! fields the questionnaire fills in are not repeated here: the YAML
//! frontmatter already names them (`questionnaire:`,
//! `prompts:` / `choices:`), so a separate table would only duplicate it.
//!
//! Every notation gets its own path, the same shape as
//! [`crate::catalog_material`]'s `/workshops/{slug}` and
//! `/presentations/{slug}` — a shareable, bookmarkable URL per document
//! rather than one page keyed by a query string. An unknown slug 404s,
//! exactly as an unknown workshop or presentation material does. A
//! [`BackBreadcrumb`] returns to the `/notations` catalog. The title's action
//! row carries the off-site links — the blank government form and "Edit on
//! GitHub" for the template's source — each an [`ExternalLink`]. A signed-in
//! reader also gets "Download template", the open template as a PDF from
//! `/notations/{slug}/pdf`, and the questionnaire's "Download PDF", which
//! posts their answers to the same path and receives the document filled in,
//! framed as the template declares and on the serving Brand's letterhead.
//!
//! Template frontmatter precedes the questionnaire and its live Body section. The Workflow disclosure
//! follows them and, on the published catalog, ends with a sign-in door to run the workflow on a
//! Matter. Preview answers are saved per notation in the browser; they create no real records.

//! The slug also drives the browser tab title for free: every
//! server-rendered route's `<title>` is replaced by `stamp_document_title`
//! (in `portal::dioxus_app`) with one derived mechanically from the URL
//! path, and `onboarding-letter` title-cases to "Onboarding Letter" — so
//! naming the slug after the document is what makes the sitewide tab-title
//! policy show the right thing, not a per-page override of it.
//!
//! The `{slug}` resolution happens in the portal's axum middleware rather
//! than inside [`notation_preview_view`], mirroring how
//! [`crate::contact_page::contact_page_view`] reads its content: a plain
//! synchronous `Extension`, resolved before the render.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{
    Accordion, BackBreadcrumb, CodeBlock, ExternalLink, PublicShell, SocialMeta,
    CATALOG_STYLESHEET_HREF,
};
use crate::harvard_outline::{HARVARD_OUTLINE_SCRIPT_HREF, HARVARD_OUTLINE_STYLESHEET_HREF};
use crate::notation_demo::{
    questionnaire_error_panel, render_live_template, DemoQuestion, QuestionnaireDemo,
};
use crate::notation_workflow::{WorkflowDiagram, WorkflowStateView};
use crate::public_chrome::{PublicChrome, PublicFooter, PublicHeader};

/// One bundled document ready to preview.
#[derive(Clone, Default)]
pub struct PreviewDoc {
    pub slug: String,
    pub title: String,
    pub source_href: String,
    /// The template's YAML frontmatter, verbatim. Empty renders nothing.
    pub frontmatter: String,
    /// The paragraph-highlighted stage, from
    /// `views::harvard_outline::stage_html` — every notation has one, since
    /// every notation's body is Markdown prose.
    pub stage_html: String,
    /// Where "View the form" points: the vendored blank under `/assets/`
    /// for a form that records `last_downloaded_at`, else the template's
    /// `origin_url`. `None` for a letter.
    pub origin_url: Option<String>,
    /// The template's declared questionnaire, in order, from
    /// `views::questionnaire_preview::parse` — feeds the "Try answering
    /// this" demo (ENG-452). Empty for a template with no questionnaire
    /// block, which renders no demo section at all.
    pub demo_questions: Vec<DemoQuestion>,
    /// The template's declared `workflow:` state machine, from
    /// `views::workflow_preview::parse` — feeds the "Workflow" graph.
    /// Empty for a template with no workflow block, which renders no
    /// section at all.
    pub demo_workflow: Vec<WorkflowStateView>,
    /// Why the declared questionnaire is not on this page, when the
    /// template declares one that fails to parse or whose Clause
    /// composition degraded — rendered as a visible panel, never silently
    /// empty. `None` with an empty question list is a template with no
    /// questionnaire at all.
    pub questionnaire_error: Option<String>,
    /// The Firm's legal name the PDF render would bind (LAW-466), resolved
    /// through the same Brand chain the render uses. `None` when nothing
    /// resolves: the token stays open and takes its wash.
    pub firm_legal_name: Option<String>,
    /// The composed template — frontmatter, body, and every Clause inlined —
    /// that `/notations/{slug}/pdf` renders.
    pub source: String,
}

/// Everything the page renders, resolved ahead of the render — the router's
/// middleware picks the matching [`PreviewDoc`] by the `{slug}` path segment
/// and injects it for [`notation_preview_view`] to read back synchronously.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct NotationPreviewContent {
    /// The `/notations/{slug}` path segment; the Workflow's start door hangs
    /// beneath it.
    #[serde(default)]
    pub slug: String,
    pub title: String,
    pub source_href: String,
    /// The template's YAML frontmatter, verbatim. Empty renders nothing.
    pub frontmatter: String,
    pub stage_html: String,
    pub origin_url: Option<String>,
    pub demo_questions: Vec<DemoQuestion>,
    pub demo_workflow: Vec<WorkflowStateView>,
    /// Why the declared questionnaire is not on this page — the visible
    /// panel's body. See [`PreviewDoc::questionnaire_error`].
    #[serde(default)]
    pub questionnaire_error: Option<String>,
    /// The Firm's legal name the PDF render would bind (LAW-466). Defaults
    /// to `None` so snapshots saved before the field existed still parse.
    #[serde(default)]
    pub firm_legal_name: Option<String>,
}

impl NotationPreviewContent {
    pub(crate) fn interactive_source(&self) -> String {
        if self.frontmatter.is_empty() {
            self.stage_html.clone()
        } else {
            format!(
                "---\n{}\n---\n{}",
                self.frontmatter.trim_end(),
                self.stage_html
            )
        }
    }
}

/// Whether a notation is shown in the published catalog or a local author
/// preview.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotationPreviewMode {
    #[default]
    Published,
    Local,
}

/// The notation content and rendering mode injected into the render context by
/// the portal router.
#[derive(Clone, Default)]
pub struct InjectedNotationPreview {
    pub content: NotationPreviewContent,
    pub mode: NotationPreviewMode,
    /// Whether the request carries a session; only a signed-in reader is
    /// offered the PDF download.
    pub signed_in: bool,
}

/// Everything the page renders, chrome included.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct NotationPreviewView {
    pub chrome: PublicChrome,
    pub content: NotationPreviewContent,
    pub mode: NotationPreviewMode,
    #[serde(default)]
    pub signed_in: bool,
}

/// Read back the resolved content and the public chrome.
#[server]
pub async fn notation_preview_view() -> Result<NotationPreviewView, ServerFnError> {
    let injected = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<InjectedNotationPreview>,
        _,
    >()
    .await
    .map(|axum::Extension(injected)| injected)
    .unwrap_or_default();
    Ok(NotationPreviewView {
        chrome: crate::public_chrome::firm_public_chrome_from_context().await,
        content: injected.content,
        mode: injected.mode,
        signed_in: injected.signed_in,
    })
}

/// The page's route entry.
#[component]
pub fn NotationPreviewEntry() -> Element {
    crate::loaded_page(notation_preview_view, |view| {
        rsx! {
            NotationPreviewPage {
                chrome: view.chrome,
                content: view.content,
                mode: view.mode,
                signed_in: view.signed_in,
            }
        }
    })
}

/// The notation page's funnel steps, as each Plausible site's Goals panel
/// names them. The page segments them: Plausible records which notation the
/// click came from, and the run click continues into the start door's
/// server-side `Intake: Started`.
pub const FORM_VIEWED_GOAL: &str = "Notation: Form Viewed";
/// See [`FORM_VIEWED_GOAL`].
pub const EDIT_CLICKED_GOAL: &str = "Notation: Edit Clicked";
/// See [`FORM_VIEWED_GOAL`].
pub const RUN_CLICKED_GOAL: &str = "Notation: Run Clicked";

/// The notation's PDF download: `GET` is the open template, `POST` fills in
/// the questionnaire's answers (`portal::notation_pdf`).
fn pdf_href(slug: &str) -> String {
    format!("/notations/{slug}/pdf")
}

/// GitHub's web editor for a template whose source is a `github.com` blob
/// link — the same path under `/edit/`. Any other source (a local file, none)
/// has no editor to open.
fn github_edit_href(source_href: &str) -> Option<String> {
    source_href
        .strip_prefix("https://github.com/")
        .filter(|rest| rest.contains("/blob/"))
        .map(|rest| {
            format!(
                "https://github.com/{}",
                rest.replacen("/blob/", "/edit/", 1)
            )
        })
}

/// The pure preview page: the highlighted stage inside the public shell,
/// with an optional link to a form's blank government original. Prop-driven,
/// so it server-renders and unit-tests without a server future.
#[component]
pub fn NotationPreviewPage(
    chrome: PublicChrome,
    content: NotationPreviewContent,
    #[props(default)] mode: NotationPreviewMode,
    /// Offer the PDF download — only to a signed-in reader.
    #[props(default)]
    signed_in: bool,
) -> Element {
    let download = signed_in && !content.slug.is_empty();
    let (header, footer) = if mode == NotationPreviewMode::Published {
        (
            rsx! {
                PublicHeader { chrome: chrome.clone() }
            },
            rsx! { PublicFooter { chrome: chrome.clone() } },
        )
    } else {
        (rsx! {}, rsx! {})
    };
    let head_title = format!("{} | Notations | {}", chrome.brand_name, content.title);
    // The SSR response has already emitted this title. Dioxus's web document
    // title setter evaluates a dynamically-generated script, which the
    // preview's nonce CSP correctly rejects after hydration. The page is not
    // client-routed, so the browser does not need to set it again.
    #[cfg(not(target_arch = "wasm32"))]
    let title = rsx! { document::Title { "{head_title}" } };
    #[cfg(target_arch = "wasm32")]
    let title = rsx! {};
    let description = format!("A preview of the Firm's {}.", content.title);
    let interactive_source = content.interactive_source();
    let document = rsx! {
        {title}
        document::Meta { name: "description", content: "{description}" }
        SocialMeta {
            title: head_title.clone(),
            description: description.clone(),
            site_name: chrome.brand_name.clone(),
            image: chrome.social_image.clone(),
        }
        document::Stylesheet { href: CATALOG_STYLESHEET_HREF }
        document::Stylesheet { href: HARVARD_OUTLINE_STYLESHEET_HREF }
        document::Script { src: HARVARD_OUTLINE_SCRIPT_HREF, defer: true }
        article { class: "notation-preview",
                BackBreadcrumb { href: "/notations".to_string(), label: "Notations".to_string() }
                header { class: "notation-preview-header",
                    h1 { "{content.title}" }
                    div { class: "notation-preview-header__actions",
                        if let Some(origin_url) = &content.origin_url {
                            ExternalLink {
                                class: "nav-btn nav-btn--secondary".to_string(),
                                href: origin_url.clone(),
                                funnel_event: FORM_VIEWED_GOAL.to_string(),
                                "View the form"
                            }
                        }
                        if download {
                            a {
                                class: "nav-btn nav-btn--secondary",
                                href: "{pdf_href(&content.slug)}",
                                download: "{content.slug}.pdf",
                                "Download template"
                            }
                        }
                        if let Some(edit_href) = github_edit_href(&content.source_href) {
                            ExternalLink {
                                class: "nav-btn nav-btn--secondary".to_string(),
                                href: edit_href,
                                funnel_event: EDIT_CLICKED_GOAL.to_string(),
                                "Edit on GitHub"
                            }
                        }
                    }
                }
                // A local author preview (LAW-203) is dry by design — it
                // creates no notation run — and says so, with the door to
                // the real thing. A published-catalog preview keeps the
                // standing synthetic-preview line.
                if mode == NotationPreviewMode::Local {
                    p { class: "nav-muted",
                        "Dry preview: this local rendering opens no notation run. "
                        "Push it with `navigator notation preview --push` to run it for real."
                    }
                } else {
                    p { class: "nav-muted", "This is a synthetic preview; nothing you type below is saved." }
                }
                if !content.frontmatter.is_empty() {
                    Accordion { title: "Template frontmatter".to_string(),
                        CodeBlock { code: content.frontmatter.clone(), lang: "yaml".to_string() }
                    }
                }
                if let Some(error) = &content.questionnaire_error {
                    {questionnaire_error_panel(error)}
                }
                if !content.demo_questions.is_empty() {
                    QuestionnaireDemo {
                        questions: content.demo_questions.clone(),
                        template_html: interactive_source.clone(),
                        firm_legal_name: content.firm_legal_name.clone(),
                        pdf_action: download.then(|| pdf_href(&content.slug)),
                    }
                } else {
                    Accordion { title: "Body".to_string(),
                        div {
                            dangerous_inner_html: "{render_live_template(&interactive_source, &content.demo_questions, &std::collections::BTreeMap::new(), content.firm_legal_name.as_deref())}"
                        }
                    }
                }
                if !content.demo_workflow.is_empty() {
                    Accordion { title: "Workflow".to_string(),
                        WorkflowDiagram { states: content.demo_workflow.clone() }
                        if mode == NotationPreviewMode::Published && !content.slug.is_empty() {
                            div { class: "notation-preview-header__actions",
                                a {
                                    class: "nav-btn nav-btn--primary",
                                    // The start door is behind sign-in; an
                                    // anonymous reader signs in and returns.
                                    href: "/notations/{content.slug}/start",
                                    "data-funnel-event": RUN_CLICKED_GOAL,
                                    "Sign in to run this workflow"
                                }
                            }
                        }
                    }
                }
        }
    };
    rsx! { PublicShell { header, footer, {document} } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssr(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn letter_content() -> NotationPreviewContent {
        NotationPreviewContent {
            slug: "onboarding-letter".to_string(),
            title: "Onboarding Letter".to_string(),
            source_href: "https://github.com/neon-law/navigator/blob/main/templates/notations/neon_law/onboarding__letter.md".to_string(),
            frontmatter: "title: Onboarding Letter\ncode: onboarding__letter".to_string(),
            stage_html: "<article class=\"harvard-stage\" data-harvard-outline>\
                    <section class=\"harvard-unit harvard-unit--depth-1\" data-harvard-path=\"I\">\
                    <h2>Scope of the engagement</h2></section></article>"
                .to_string(),
            origin_url: None,
            demo_questions: Vec::new(),
            demo_workflow: Vec::new(),
            questionnaire_error: None,
            firm_legal_name: None,
        }
    }

    fn form_content() -> NotationPreviewContent {
        NotationPreviewContent {
            slug: "nevada-llc-formation".to_string(),
            title: "Nevada LLC Formation".to_string(),
            source_href: "https://github.com/neon-law/navigator/blob/main/templates/notations/forms/united_states/nevada/state/nv__llc_formation.md".to_string(),
            frontmatter: "title: Nevada LLC Formation\ncode: nv__llc_formation".to_string(),
            stage_html: "<article class=\"harvard-stage\" data-harvard-outline>\
                    <section class=\"harvard-unit harvard-unit--depth-0\" data-harvard-path=\"\">\
                    <p>This engagement forms the company.</p></section></article>"
                .to_string(),
            origin_url: Some(
                "https://www.nvsos.gov/businesses/commercial-recordings/forms-fees/all-business-forms"
                    .to_string(),
            ),
            demo_questions: Vec::new(),
            demo_workflow: Vec::new(),
            questionnaire_error: None,
            firm_legal_name: None,
        }
    }

    fn html() -> String {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            rsx! { NotationPreviewPage { chrome, content: letter_content() } }
        }
        ssr(app)
    }

    #[test]
    fn renders_the_highlighted_stage_for_the_requested_document() {
        let out = html();
        assert!(out.contains("Onboarding Letter"), "title: {out}");
        assert!(out.contains("data-harvard-outline"), "stage markup: {out}");
        assert!(
            out.contains("Scope of the engagement"),
            "stage content: {out}"
        );
    }

    #[test]
    fn the_header_offers_editing_the_template_on_github_off_site() {
        let out = html();
        assert!(
            out.contains(r#"href="https://github.com/neon-law/navigator/edit/main/templates/notations/neon_law/onboarding__letter.md""#)
                && out.contains(r#"target="_blank" rel="noopener noreferrer">Edit on GitHub"#),
            "GitHub editor, off-site: {out}"
        );
        assert!(out.contains("Edit on GitHub"), "link label: {out}");
        assert!(
            out.contains(r#"data-funnel-event="Notation: Edit Clicked""#),
            "the edit click is a funnel step: {out}"
        );
    }

    #[test]
    fn a_template_with_questions_shows_its_demo_in_place_of_the_body() {
        fn page(signed_in: bool) -> String {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                demo_questions: vec![DemoQuestion {
                    code: "custom_text__venue".into(),
                    answer_type: "custom_text".into(),
                    prompt: "Where?".into(),
                    interactive: true,
                    ..DemoQuestion::default()
                }],
                ..letter_content()
            };
            dioxus_ssr::render_element(rsx! { NotationPreviewPage { chrome, content, signed_in } })
        }
        let offered = "Download PDF";
        for signed_in in [true, false] {
            let html = page(signed_in);
            assert!(html.contains(r#"aria-label="Questionnaire""#), "{html}");
            assert_eq!(html.contains(offered), signed_in, "{html}");
        }
    }

    #[test]
    fn only_a_signed_in_reader_is_offered_the_pdf_download() {
        fn signed_in() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            rsx! { NotationPreviewPage { chrome, content: letter_content(), signed_in: true } }
        }
        let out = ssr(signed_in);
        assert!(
            out.contains(r#"href="/notations/onboarding-letter/pdf""#)
                && out.contains(r#"download="onboarding-letter.pdf""#),
            "template download: {out}"
        );
        let anonymous = html();
        assert!(
            !anonymous.contains("/notations/onboarding-letter/pdf"),
            "no download for an anonymous reader: {anonymous}"
        );
    }

    #[test]
    fn a_source_off_github_has_no_edit_link() {
        assert_eq!(github_edit_href("/tmp/sample.md"), None);
        assert_eq!(github_edit_href(""), None);
        assert_eq!(
            github_edit_href("https://github.com/neon-law/navigator"),
            None
        );
    }

    #[test]
    fn a_back_breadcrumb_returns_to_the_catalog() {
        let out = html();
        assert!(out.contains(r#"href="/notations""#), "back link: {out}");
        assert!(
            out.contains(r#"aria-label="Breadcrumb""#),
            "breadcrumb landmark: {out}"
        );
    }

    #[test]
    fn renders_the_frontmatter_as_a_code_block() {
        let out = html();
        assert!(out.contains("nav-code"), "code block wrapper: {out}");
        assert!(
            out.contains("onboarding__letter"),
            "frontmatter content: {out}"
        );
    }

    #[test]
    fn a_document_with_no_frontmatter_renders_no_code_block() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                frontmatter: String::new(),
                ..letter_content()
            };
            rsx! { NotationPreviewPage { chrome, content } }
        }
        let out = ssr(app);
        assert!(!out.contains("nav-code"), "no code block: {out}");
    }

    #[test]
    fn wraps_the_page_in_the_public_shell_chrome() {
        let out = html();
        assert!(out.contains("site-header"), "header chrome: {out}");
        assert!(out.contains("site-footer__legal"), "footer chrome: {out}");
    }

    /// The fail-loud contract: a template whose declared questionnaire
    /// failed to parse renders a visible, announced panel — never a
    /// quietly-missing demo section.
    #[test]
    fn a_parse_failure_renders_the_visible_error_panel() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                questionnaire_error: Some(
                    "questionnaire failed to parse: the declared chain stops at `BEGIN`"
                        .to_string(),
                ),
                ..letter_content()
            };
            rsx! { NotationPreviewPage { chrome, content } }
        }
        let out = ssr(app);
        assert!(
            out.contains("Questionnaire failed to parse"),
            "panel headline: {out}"
        );
        assert!(out.contains(r#"role="alert""#), "announced: {out}");
        assert!(
            out.contains("the declared chain stops at `BEGIN`"),
            "panel body carries the parse error: {out}"
        );
    }

    /// A healthy page renders no panel: an empty question list with no
    /// error is a letter with no questionnaire, not a break.
    #[test]
    fn a_healthy_page_renders_no_error_panel() {
        assert!(!html().contains("Questionnaire failed to parse"));
    }

    #[test]
    fn a_local_preview_omits_global_chrome_without_losing_notation_surfaces() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                demo_questions: vec![DemoQuestion {
                    code: "custom_text__client_name".to_string(),
                    answer_type: "custom_text".to_string(),
                    prompt: "What is your name?".to_string(),
                    choices: Vec::new(),
                    interactive: true,
                    ..DemoQuestion::default()
                }],
                demo_workflow: vec![
                    WorkflowStateView {
                        name: "BEGIN".to_string(),
                        transitions: vec![("submit".to_string(), "review".to_string())],
                    },
                    WorkflowStateView {
                        name: "review".to_string(),
                        transitions: Vec::new(),
                    },
                ],
                ..letter_content()
            };
            rsx! { NotationPreviewPage { chrome, content, mode: NotationPreviewMode::Local } }
        }
        let out = ssr(app);
        assert!(!out.contains("site-header"), "header chrome: {out}");
        assert!(!out.contains("site-footer__legal"), "footer chrome: {out}");
        assert!(out.contains("Scope of the engagement"), "body: {out}");
        assert!(out.contains("Try answering this"), "questionnaire: {out}");
        assert!(out.contains("notation-workflow"), "workflow: {out}");
        assert!(
            !out.contains("Sign in to run this workflow"),
            "a local preview points at `--push`, not the sign-in: {out}"
        );
    }

    /// LAW-203's honest label: a local author preview is dry — it opens no
    /// notation run — and the page says so, with the push command that does
    /// run it for real. A published-catalog preview keeps its own standing
    /// line and never mentions the CLI door.
    #[test]
    fn a_local_preview_is_labeled_dry_and_a_published_one_is_not() {
        fn app(mode: NotationPreviewMode) -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            rsx! { NotationPreviewPage { chrome, content: letter_content(), mode } }
        }
        let local = ssr(|| app(NotationPreviewMode::Local));
        assert!(
            local.contains("Dry preview: this local rendering opens no notation run"),
            "the dry label: {local}"
        );
        assert!(
            local.contains("navigator notation preview --push"),
            "the door to the real run: {local}"
        );
        let published = ssr(|| app(NotationPreviewMode::Published));
        assert!(
            published.contains("This is a synthetic preview; nothing you type below is saved."),
            "the standing line: {published}"
        );
        assert!(
            !published.contains("Dry preview"),
            "a published-catalog preview is not the dry local one: {published}"
        );
    }

    #[test]
    fn a_form_steps_through_its_own_body_and_links_the_blank_government_form() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            rsx! { NotationPreviewPage { chrome, content: form_content() } }
        }
        let out = ssr(app);
        assert!(out.contains("Nevada LLC Formation"), "title: {out}");
        assert!(
            out.contains("data-harvard-outline") && out.contains("This engagement forms"),
            "a form still steps through its own body: {out}"
        );
        assert!(
            out.contains(
                r#"href="https://www.nvsos.gov/businesses/commercial-recordings/forms-fees/all-business-forms""#
            ) && out.contains(r#"target="_blank" rel="noopener noreferrer">View the form"#),
            "off-site link to the blank government form: {out}"
        );
        assert!(
            out.contains("<title>opens in a new tab</title>"),
            "the up-right off-site glyph: {out}"
        );
        assert!(
            out.contains(r#"data-funnel-event="Notation: Form Viewed""#),
            "the form click is a funnel step: {out}"
        );
        assert!(
            out.contains(r#"class="notation-preview-header__actions""#),
            "the government form link sits in the header actions: {out}"
        );
        // The frontmatter codeblock already names the questionnaire's
        // fields; a separate table would only duplicate it.
        assert!(
            !out.contains("notation-preview-cover-sheet"),
            "no separate fields table: {out}"
        );
    }

    #[test]
    fn a_form_with_no_origin_url_has_no_government_form_link() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                origin_url: None,
                ..form_content()
            };
            rsx! { NotationPreviewPage { chrome, content } }
        }
        let out = ssr(app);
        assert!(!out.contains("View the form"), "{out}");
    }

    #[test]
    fn a_document_with_no_declared_questionnaire_shows_no_demo_section() {
        let html = html();
        assert!(
            !html.contains("Try answering this"),
            "letter_content() carries no demo_questions: {html}"
        );
    }

    #[test]
    fn a_document_with_a_declared_questionnaire_shows_the_demo_section() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                demo_questions: vec![DemoQuestion {
                    code: "custom_single_choice__governing_law".to_string(),
                    answer_type: "custom_single_choice".to_string(),
                    prompt: "Which state's law governs this engagement?".to_string(),
                    choices: vec![("nevada".to_string(), "Nevada".to_string())],
                    interactive: true,
                    ..DemoQuestion::default()
                }],
                ..letter_content()
            };
            rsx! { NotationPreviewPage { chrome, content } }
        }
        let out = ssr(app);
        assert!(out.contains("Try answering this"), "{out}");
        assert!(out.contains("Question 1 of 1"), "{out}");
        assert!(out.contains(r#"type="radio""#), "{out}");
        let question_at = out.find("Try answering this").expect("question");
        let frontmatter_at = out.find(">Template frontmatter<").expect("frontmatter");
        assert!(
            frontmatter_at < question_at,
            "frontmatter precedes the question: {out}"
        );
        assert!(
            out.contains(">Body<"),
            "the template body has its own section: {out}"
        );
    }

    #[test]
    fn frontmatter_and_body_each_render_as_their_own_collapsible_accordion() {
        let out = html();
        assert!(out.contains("<details"), "native disclosure: {out}");
        assert_eq!(
            out.matches("nav-accordion__toggle").count(),
            2,
            "frontmatter and body, each its own accordion, with no questionnaire or \
             workflow declared: {out}"
        );
    }

    #[test]
    fn a_document_with_no_declared_workflow_shows_no_workflow_section() {
        let html = html();
        assert!(
            !html.contains("notation-workflow"),
            "letter_content() carries no demo_workflow: {html}"
        );
    }

    #[test]
    fn a_document_with_a_declared_workflow_shows_the_workflow_accordion() {
        fn app() -> Element {
            let chrome = PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            };
            let content = NotationPreviewContent {
                demo_workflow: vec![
                    WorkflowStateView {
                        name: "BEGIN".to_string(),
                        transitions: vec![("go".to_string(), "review".to_string())],
                    },
                    WorkflowStateView {
                        name: "review".to_string(),
                        transitions: vec![("done".to_string(), "END".to_string())],
                    },
                    WorkflowStateView {
                        name: "END".to_string(),
                        transitions: Vec::new(),
                    },
                ],
                ..letter_content()
            };
            rsx! { NotationPreviewPage { chrome, content } }
        }
        let out = ssr(app);
        assert!(out.contains("notation-workflow"), "{out}");
        assert!(out.contains("Workflow"), "accordion title: {out}");
        assert!(out.contains("review"), "task chip: {out}");
        assert!(
            out.contains(r#"href="/notations/onboarding-letter/start""#)
                && out.contains("Sign in to run this workflow"),
            "the workflow ends with the sign-in door to a real run: {out}"
        );
        assert!(
            out.contains(r#"data-funnel-event="Notation: Run Clicked""#),
            "the run click is a funnel step: {out}"
        );
    }
}
