//! The client preview: a firm-side participant reads a matter's client page
//! in place, as an ordinary client or as the client DRI, by adding
//! `?as=client` or `?as=client-dri` to the matter's address.
//!
//! Nobody's session changes. The reader stays signed in as themself, on the
//! host they are on, and every write keeps answering to who they really are;
//! the preview only picks which rendering the dispatcher shows. That is why the
//! query string may choose it: [`preview_for`] honours the request only for a
//! reader the matter already shows the firm workbench, whose page is a superset
//! of either client page.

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

/// The toggle between the firm page and the two client renderings. `current`
/// is `None` on the firm page; `path` is the matter page being read.
#[component]
pub fn ClientPreviewToggle(path: String, current: Option<ClientPreview>) -> Element {
    let choices = [
        ("Lawyer", None, path.clone()),
        (
            "Client",
            Some(ClientPreview::Client),
            ClientPreview::Client.href(&path),
        ),
        (
            "Client DRI",
            Some(ClientPreview::ClientDri),
            ClientPreview::ClientDri.href(&path),
        ),
    ];
    rsx! {
        nav { class: "client-preview-toggle", "aria-label": "View this matter as",
            for (label, preview, href) in choices {
                a {
                    class: if preview == current { "btn primary" } else { "btn" },
                    href: "{href}",
                    "aria-current": (preview == current).then_some("page"),
                    "{label}"
                }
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
    fn the_toggle_marks_the_current_rendering() {
        let html = dioxus_ssr::render_element(rsx! {
            ClientPreviewToggle { path: "/app/projects/m".to_string(), current: Some(ClientPreview::Client) }
        });
        assert!(html.contains(r#"href="/app/projects/m""#), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/m?as=client-dri""#),
            "{html}"
        );
        assert!(
            html.contains(
                r#"class="btn primary" href="/app/projects/m?as=client" aria-current="page""#
            ),
            "{html}"
        );
    }
}
