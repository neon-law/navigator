//! The client preview: a firm-side participant reads a matter's client page
//! as an ordinary client or as the client DRI on the Project Brand's portal.
//! The preview opens in a new tab with `?as=client` or `?as=client-dri`.
//!
//! The session on the Brand host identifies the reader as themself. The
//! preview only picks which rendering the dispatcher shows. That is why the
//! query string may choose it: [`preview_for`] honours the request only for a
//! reader the matter already shows the firm workbench, whose page is a superset
//! of either client page. The portal's visit log records each honoured preview.
//!
//! A preview wears the client's own frame,
//! [`crate::client_workspace::ClientShell`], not the reader's workbench shell:
//! every destination of the client's sidebar, each reading the same client,
//! under a banner that says the page is read-only and logged.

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

    /// `href` with this preview's `as` and the previewed matter `of`
    /// appended, so a client workspace page knows whose lens it reads.
    #[must_use]
    pub fn href_of(self, href: &str, of: &str) -> String {
        format!("{}&of={of}", self.href(href))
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

    /// The other client rendering.
    #[must_use]
    pub fn other(self) -> Self {
        match self {
            Self::Client => Self::ClientDri,
            Self::ClientDri => Self::Client,
        }
    }
}

/// The firm page's links to the two client renderings. Each opens in its own
/// tab, so the workbench stays where the reader left it. `path` is the
/// Project Brand's portal URL.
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

/// Resolve the exit link for a preview opened on a practice Brand's host.
#[cfg(feature = "server")]
pub(crate) async fn workbench_href(preview: Option<ClientPreview>, code: &str) -> Option<String> {
    use dioxus_fullstack_core::FullstackContext;
    use views::brand::{project_origin_for_request, BrandKey};

    preview?;
    if crate::app_chrome::request_brand().await == BrandKey::Neon {
        return None;
    }
    let headers = FullstackContext::extract::<axum::http::HeaderMap, _>()
        .await
        .ok()?;
    let authority = headers.get(axum::http::header::HOST)?.to_str().ok()?;
    let origin = project_origin_for_request(BrandKey::Neon.as_str(), Some(authority))?;
    Some(format!("{origin}/app/projects/{code}"))
}

/// The frame of a matter page. A client's page, and a firm-side reader's
/// preview of it, wear the client's own frame,
/// [`crate::client_workspace::ClientShell`]; the reader's own workbench page
/// wears the workbench shell. `path` is the page's address without the
/// preview's query; `code` is the matter's.
#[component]
pub fn MatterFrame(
    preview: Option<ClientPreview>,
    path: String,
    #[props(default)] client: bool,
    #[props(default)] code: String,
    #[props(default)] logo: Option<crate::components::AppLogo>,
    #[props(default)] firm_name: String,
    #[props(default)] workbench_href: Option<String>,
    children: Element,
) -> Element {
    if preview.is_none() && !client {
        return rsx! { crate::redesign::AppShell { active: "Projects", path, {children} } };
    }
    rsx! {
        crate::client_workspace::ClientShell {
            preview,
            of: code,
            here: path,
            active: crate::client_workspace::ClientPage::Matters,
            logo,
            firm_name,
            workbench_href,
            {children}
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

    /// A matter preview wears the client's frame: every destination keeps
    /// the lens, Matters is current, and there is a way back.
    #[test]
    fn a_matter_preview_wears_the_clients_frame_and_says_it_is_logged() {
        let html = dioxus_ssr::render_element(rsx! {
            MatterFrame { preview: Some(ClientPreview::ClientDri), path: "/app/projects/m/documents".to_string(), code: "m".to_string(), firm_name: "Example Firm".to_string(), p { "page" } }
        });
        assert!(
            html.contains("Viewing as the Client DRI — read-only. This visit is logged."),
            "{html}"
        );
        assert!(
            html.contains(
                r#"href="/app/client/matters?as=client-dri&#38;of=m" aria-current="page""#
            ),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/app/projects/m/documents?as=client&#38;of=m""#),
            "{html}"
        );
        assert!(
            html.contains(r#"class="preview-exit" href="/app/projects/m""#),
            "{html}"
        );
        for lawyer_only in ["Billing", "Reports", "new-menu", "ws-menu"] {
            assert!(!html.contains(lawyer_only), "{lawyer_only}: {html}");
        }
    }
}
