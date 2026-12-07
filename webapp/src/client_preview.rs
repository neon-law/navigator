//! The client preview: a firm-side participant reads a matter's client page
//! as an ordinary client or as the client DRI at its own address, the matter's
//! address with `?as=client` or `?as=client-dri` added, opened in a new tab.
//!
//! Nobody's session changes. The reader stays signed in as themself, on the
//! host they are on, and every write keeps answering to who they really are;
//! the preview only picks which rendering the dispatcher shows. That is why the
//! query string may choose it: [`preview_for`] honours the request only for a
//! reader the matter already shows the firm workbench, whose page is a superset
//! of either client page. The portal's visit log records each honoured preview.
//!
//! A preview wears [`PreviewShell`], not the reader's own workbench shell: the
//! client's sidebar, in Guieb & Shook's navy and ivory, under a banner that
//! says the page is read-only and logged.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Which client rendering a firm-side reader asked to preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientPreview {
    Client,
    ClientDri,
}

impl ClientPreview {
    /// The `as` value naming this rendering.
    #[must_use]
    pub fn slug(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::ClientDri => "client-dri",
        }
    }

    /// The `as` value of a raw query string, e.g. `tab=x&as=client-dri`.
    #[must_use]
    pub fn parse(query: &str) -> Option<Self> {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == "as")
            .and_then(|(_, value)| match value {
                "client" => Some(Self::Client),
                "client-dri" => Some(Self::ClientDri),
                _ => None,
            })
    }

    /// `href` with this preview's `as` appended.
    #[must_use]
    pub fn href(self, href: &str) -> String {
        let join = if href.contains('?') { '&' } else { '?' };
        format!("{href}{join}as={}", self.slug())
    }

    /// The matter viewer this preview renders as.
    #[cfg(feature = "server")]
    #[must_use]
    pub fn viewer(self) -> store::access::MatterViewer {
        match self {
            Self::Client => store::access::MatterViewer::Client,
            Self::ClientDri => store::access::MatterViewer::ClientDri,
        }
    }
}

/// The preview this request may show: the one it asked for, and only to a
/// firm-side participant of the matter.
#[cfg(feature = "server")]
#[must_use]
pub fn preview_for(
    viewer: Option<store::access::MatterViewer>,
    requested: Option<ClientPreview>,
) -> Option<ClientPreview> {
    use store::access::MatterViewer;
    requested.filter(|_| matches!(viewer, Some(MatterViewer::Lawyer | MatterViewer::LawyerDri)))
}

/// The preview this request asked for in its query string.
#[cfg(feature = "server")]
pub async fn requested() -> Option<ClientPreview> {
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::RawQuery, _>()
        .await
        .ok()
        .and_then(|axum::extract::RawQuery(query)| query)
        .and_then(|query| ClientPreview::parse(&query))
}

impl ClientPreview {
    /// Who the preview reads as, in the banner and the sidebar.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Client => "Client",
            Self::ClientDri => "Client DRI",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Client => Self::ClientDri,
            Self::ClientDri => Self::Client,
        }
    }
}

/// The firm page's links to the two client renderings. Each opens in its own
/// tab, so the workbench stays where the reader left it. `path` is the matter
/// page being read.
#[component]
pub fn ClientPreviewToggle(path: String) -> Element {
    rsx! {
        nav { class: "client-preview-toggle", "aria-label": "View this matter as",
            for preview in [ClientPreview::Client, ClientPreview::ClientDri] {
                a { class: "btn", href: "{preview.href(&path)}", target: "_blank", rel: "noopener",
                    "View as {preview.label()}"
                }
            }
        }
    }
}

/// Guieb & Shook's tokens, which every preview wears whatever the matter's
/// Brand.
pub const PREVIEW_TOKENS_HREF: &str = "/public/css/brand-guieb-shook-tokens.css";

/// The frame of a matter page: the client preview's own shell when `preview`
/// is set, the reader's workbench shell otherwise. `path` is the page's
/// address without the preview's `as`.
#[component]
pub fn MatterFrame(preview: Option<ClientPreview>, path: String, children: Element) -> Element {
    match preview {
        Some(preview) => rsx! { PreviewShell { preview, path, {children} } },
        None => rsx! { crate::redesign::AppShell { active: "Projects", path, {children} } },
    }
}

/// A preview's frame. The sidebar lists what the client's own sidebar lists,
/// with only Matters live: the others would open the reader's own pages, not
/// the client's. `path` is the page's address without the preview's `as`.
#[component]
pub fn PreviewShell(preview: ClientPreview, path: String, children: Element) -> Element {
    let other = preview.other();
    let entries: Vec<(&'static str, String)> =
        crate::app_chrome::app_destinations(crate::people::ViewerRole::Client)
            .iter()
            .filter_map(|link| crate::redesign::sidebar_entry(&link.label))
            .map(|(icon, label)| (icon, label.to_string()))
            .collect();
    rsx! {
        document::Stylesheet { href: crate::redesign::STYLESHEET_HREF }
        document::Stylesheet { href: crate::redesign::APP_STYLESHEET_HREF }
        document::Stylesheet { href: PREVIEW_TOKENS_HREF }
        a { class: "workspace-skip", href: "#workspace-main", "Skip to main content" }
        div { class: "shell client-preview", "data-preview": preview.slug(),
            aside { class: "sidebar", "aria-label": "Client view",
                div { class: "logo", b { "Guieb & Shook" } }
                div { class: "preview-as",
                    span { class: "label", "Viewing as" }
                    b { "{preview.label()}" }
                    a { href: "{other.href(&path)}", "Switch to {other.label()}" }
                }
                nav { class: "nav", "aria-label": "Client sidebar",
                    for (icon, label) in entries {
                        if label == "Matters" {
                            a { class: "active", href: "{preview.href(&path)}", "aria-current": "page",
                                {crate::redesign::ic(icon)} "{label}"
                            }
                        } else {
                            span { class: "inert", "aria-disabled": "true", {crate::redesign::ic(icon)} "{label}" }
                        }
                    }
                }
                a { class: "preview-exit", href: "{path}", "Back to lawyer view" }
            }
            div { class: "main",
                p { class: "preview-banner", role: "status",
                    "Viewing as the {preview.label()} — read-only. This visit is logged."
                }
                main { class: "content", id: "workspace-main", tabindex: "-1", {children} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_names_one_preview() {
        assert_eq!(
            ClientPreview::parse("as=client"),
            Some(ClientPreview::Client)
        );
        assert_eq!(
            ClientPreview::parse("side=ours&as=client-dri"),
            Some(ClientPreview::ClientDri)
        );
        assert_eq!(ClientPreview::parse("as=lawyer"), None);
        assert_eq!(ClientPreview::parse(""), None);
        assert_eq!(
            ClientPreview::ClientDri.href("/app/projects/m?side=ours"),
            "/app/projects/m?side=ours&as=client-dri"
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn only_a_firm_side_participant_previews() {
        use store::access::MatterViewer as V;
        let asked = Some(ClientPreview::ClientDri);
        assert_eq!(preview_for(Some(V::Lawyer), asked), asked);
        assert_eq!(preview_for(Some(V::LawyerDri), asked), asked);
        for viewer in [None, Some(V::Clerk), Some(V::Client), Some(V::ClientDri)] {
            assert_eq!(preview_for(viewer, asked), None, "{viewer:?}");
        }
        assert_eq!(preview_for(Some(V::Lawyer), None), None);
    }

    #[test]
    fn the_firm_page_opens_each_preview_in_its_own_tab() {
        let html = dioxus_ssr::render_element(rsx! {
            ClientPreviewToggle { path: "/app/projects/m".to_string() }
        });
        for slug in ["client", "client-dri"] {
            assert!(
                html.contains(&format!(
                    r#"href="/app/projects/m?as={slug}" target="_blank" rel="noopener""#
                )),
                "{html}"
            );
        }
    }

    /// The preview shows the client's sidebar, not the reader's: no lawyer
    /// destination, Matters the only live link, and a way back.
    #[test]
    fn a_preview_wears_the_clients_sidebar_and_says_it_is_logged() {
        let html = dioxus_ssr::render_element(rsx! {
            PreviewShell { preview: ClientPreview::ClientDri, path: "/app/projects/m/documents".to_string(), p { "page" } }
        });
        assert!(
            html.contains("Viewing as the Client DRI — read-only. This visit is logged."),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/app/projects/m/documents?as=client-dri" aria-current="page""#),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/app/projects/m/documents?as=client""#),
            "{html}"
        );
        assert!(
            html.contains(r#"class="preview-exit" href="/app/projects/m/documents""#),
            "{html}"
        );
        for lawyer_only in [
            "Calendar",
            "Deadlines",
            "Inbox",
            "Contacts",
            "Billing",
            "Reports",
            "new-menu",
        ] {
            assert!(!html.contains(lawyer_only), "{lawyer_only}: {html}");
        }
        assert!(
            html.contains(r#"<span class="inert" aria-disabled="true""#),
            "{html}"
        );
    }
}
