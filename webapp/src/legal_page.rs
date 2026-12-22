//! The host's legal documents — `/privacy` and `/terms` — as a Dioxus component
//! (#956 Phase 4).
//!
//! The successor to the `views::pages::{privacy, terms}` and the
//! `views::pages::policy` renderer they shared. Both are the same page: a title
//! over a `CommonMark` body that non-engineers edit in the deployment's own
//! `content/*.md` (e.g. `neon/content`) without touching Rust.
//! The portal router resolves the rendered body at construction and injects it,
//! so this component never parses markdown.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::PublicShell;
use crate::public_chrome::{PublicChrome, PublicFooter, PublicHeader};

/// One legal document, resolved by the portal router at construction.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct LegalContent {
    /// The page heading and `<title>` suffix ("Privacy Policy").
    pub title: String,
    /// The `<meta name="description">`, named for the request's brand.
    pub description: String,
    /// The rendered HTML body (already sanitized; NOT raw markdown).
    pub body_html: String,
}

/// The [`LegalContent`] the portal router injects for this route.
#[derive(Clone, Default)]
pub struct InjectedLegal(pub LegalContent);

/// Everything the page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct LegalPageView {
    pub chrome: PublicChrome,
    pub content: LegalContent,
    /// The full document `<title>` ("Neon Law | Privacy Policy"), assembled from
    /// the brand and the document title.
    pub head_title: String,
}

/// Resolve the page: the injected document plus the host's public chrome.
#[server]
pub async fn get_legal_page() -> Result<LegalPageView, ServerFnError> {
    let content = consume_context::<InjectedLegal>().0;
    // Through the context helper, not `firm_public_chrome` directly: this
    // server-fn runs on a task that does not inherit the brand `task_local`, so
    // building the chrome here would read the default brand under a mounted
    // white-label bundle.
    let chrome = crate::public_chrome::firm_public_chrome_from_context().await;
    let head_title = format!("{} | {}", chrome.brand_name, content.title);
    let content = LegalContent {
        description: format!("{} for {}.", content.title, chrome.brand_name),
        body_html: firm_named_body(&content.body_html, &chrome),
        ..content
    };
    Ok(LegalPageView {
        chrome,
        content,
        head_title,
    })
}

/// The document as the request's brand publishes it.
///
/// The documents are written for neonlaw.com, where Neon Law IP LLC operates
/// the site and Guieb & Shook P.C. provides the legal services. Every other
/// Guieb & Shook P.C. brand is the firm's own site, so it publishes them under
/// the firm's name: the sections about Neon Law IP LLC and its mark drop out,
/// the trade name becomes the firm, and the contact addresses are the brand's own.
#[cfg(feature = "server")]
fn firm_named_body(body_html: &str, chrome: &PublicChrome) -> String {
    const TRADE_NAME: &str = "Neon Law";
    const FIRM: &str = "Guieb &amp; Shook P.C.";
    const NEON_ONLY_SECTIONS: [&str; 2] =
        ["<h2>Who Operates This Site</h2>", "<h2>Trademarks</h2>"];
    if chrome.legal_entity != "Guieb & Shook P.C." || chrome.brand_name == TRADE_NAME {
        return body_html.to_string();
    }
    let body = NEON_ONLY_SECTIONS
        .iter()
        .fold(body_html.to_string(), |body, heading| {
            match body.split_once(heading) {
                Some((before, after)) => {
                    let rest = after.find("<h2>").map_or("", |next| &after[next..]);
                    format!("{before}{rest}")
                }
                None => body,
            }
        });
    body.replace(&format!("{TRADE_NAME}, the Firm,"), FIRM)
        .replace("contact@neonlaw.com", &chrome.firm_email)
        .replace("support@neonlaw.com", &chrome.firm_email)
        .replace(TRADE_NAME, FIRM)
}

/// The legal document page.
#[component]
pub fn LegalPage() -> Element {
    let resource = use_server_future(get_legal_page)?;

    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "legal", p { "Failed to load this document." } }
            }
        }
        None => {
            return rsx! {
                main { id: "legal", p { "Loading…" } }
            }
        }
    };
    legal_body(&view)
}

/// The loaded page. Split from the component so the tests render a fixed view
/// without standing up the server function.
fn legal_body(view: &LegalPageView) -> Element {
    let chrome = &view.chrome;
    let content = &view.content;
    let header = rsx! {
        PublicHeader { chrome: chrome.clone() }
    };
    let footer = rsx! {
        PublicFooter { chrome: chrome.clone() }
    };

    rsx! {
        document::Title { "{view.head_title}" }
        document::Meta { name: "description", content: "{content.description}" }
        PublicShell { header, footer,
            // A policy reads as a document: cap the measure so long clauses stay
            // readable, as the `article.policy` did.
            article { class: "policy", style: "max-width: 65ch; margin-inline: auto;",
                h1 { "{content.title}" }
                div { dangerous_inner_html: "{content.body_html}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(title: &str, body_html: &str) -> LegalPageView {
        LegalPageView {
            chrome: PublicChrome {
                brand_name: "Neon Law".to_string(),
                ..PublicChrome::default()
            },
            content: LegalContent {
                title: title.to_string(),
                description: format!("{title} for the Neon Law."),
                body_html: body_html.to_string(),
            },
            head_title: format!("Neon Law | {title}"),
        }
    }

    fn render(view: &LegalPageView) -> String {
        dioxus_ssr::render_element(legal_body(view))
    }

    #[test]
    fn the_document_leads_with_its_title() {
        let html = render(&view("Privacy Policy", "<p>Body.</p>"));
        assert!(html.contains("<h1>Privacy Policy</h1>"), "{html}");
        // `document::Title` / `document::Meta` are head elements the fullstack
        // head collector emits, not body markup, so the `<title>` and the
        // description are asserted against the real route instead — see
        // `server/tests/legal_pages.rs`.
    }

    #[test]
    fn the_rendered_markdown_body_is_emitted_as_html_not_escaped() {
        // The body is already-rendered, already-sanitized HTML from
        // `views::markdown` — escaping it here would show the tags as text.
        let html = render(&view(
            "Terms of Service",
            "<h2>First</h2>\n<p>First body.</p>",
        ));
        assert!(html.contains("<h2>First</h2>"), "{html}");
        assert!(html.contains("First body."), "{html}");
    }

    #[test]
    fn the_page_wears_the_public_shell_not_the_lawyer_chrome() {
        // These are anonymous-visitor pages; the lawyer nav must not leak in.
        let html = render(&view("Privacy Policy", "<p>Body.</p>"));
        assert!(html.contains("class=\"policy\""), "{html}");
        assert!(!html.contains("lawyer-nav"), "{html}");
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_sibling_brand_publishes_the_document_under_the_firm_name() {
        const BODY: &str = "<p>Neon Law serves you.</p>\
            <h2>Who Operates This Site</h2><p>Neon Law is Neon Law IP LLC.</p>\
            <h2>Liability</h2><p>Hold harmless Neon Law, the Firm, and their agents.</p>\
            <h2>Trademarks</h2><p>Neon Law is a mark.</p>\
            <h2>Contact</h2><p>Neon Law answers contact@neonlaw.com and support@neonlaw.com.</p>";
        let chrome = |brand_name: &str, legal_entity: &str| PublicChrome {
            brand_name: brand_name.into(),
            legal_entity: legal_entity.into(),
            firm_email: "hello@sibling.example".into(),
            ..PublicChrome::default()
        };

        let sibling = firm_named_body(BODY, &chrome("Sibling Practice", "Guieb & Shook P.C."));
        assert!(
            sibling.starts_with("<p>Guieb &amp; Shook P.C. serves you.</p><h2>Liability</h2>"),
            "{sibling}"
        );
        assert!(
            sibling.contains("Hold harmless Guieb &amp; Shook P.C. and their agents."),
            "{sibling}"
        );
        assert!(!sibling.contains("Neon Law"), "{sibling}");
        assert!(!sibling.contains("IP LLC"), "{sibling}");
        assert!(!sibling.contains("Trademarks"), "{sibling}");
        assert!(!sibling.contains("neonlaw.com"), "{sibling}");
        assert!(
            sibling.ends_with(
                "<h2>Contact</h2><p>Guieb &amp; Shook P.C. answers hello@sibling.example \
                 and hello@sibling.example.</p>"
            ),
            "{sibling}"
        );
        // A closing trademark section drops with nothing after it.
        assert_eq!(
            firm_named_body(
                "<p>Terms.</p><h2>Trademarks</h2><p>Neon Law is a mark.</p>",
                &chrome("Sibling Practice", "Guieb & Shook P.C."),
            ),
            "<p>Terms.</p>"
        );

        // The trade name's own host, and another legal entity, publish it as written.
        assert_eq!(
            firm_named_body(BODY, &chrome("Neon Law", "Guieb & Shook P.C.")),
            BODY
        );
        assert_eq!(
            firm_named_body(BODY, &chrome("Other Firm", "Example Counsel LLP")),
            BODY
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn the_page_resolves_the_injected_document_under_the_requests_brand() {
        let dom = VirtualDom::new(|| rsx! {});
        dom.provide_root_context(InjectedLegal(LegalContent {
            title: "Privacy Policy".to_string(),
            description: String::new(),
            body_html: "<p>Body.</p>".to_string(),
        }));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let page = crate::public_chrome::in_public_request(|_| {}, get_legal_page());
        let view = dom
            .in_scope(ScopeId::ROOT, || runtime.block_on(page))
            .expect("the injected document resolves");
        assert_eq!(view.chrome.brand_name, "Example Firm");
        assert_eq!(view.head_title, "Example Firm | Privacy Policy");
        assert_eq!(view.content.description, "Privacy Policy for Example Firm.");
        assert_eq!(view.content.body_html, "<p>Body.</p>");
    }
}
