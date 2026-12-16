//! A record citation: the original source page with its cited passages marked,
//! drawn entirely on the server — the marks are positioned boxes over the page
//! image, and the page image itself is the full-page link.
use dioxus::prelude::*;

/// Coordinates are fractions of the original page, measured from its top left.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CitationRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl CitationRect {
    /// A mark must lie on the page and have area.
    fn on_page(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
            && self.x + self.width <= 1.000_001
            && self.y + self.height <= 1.000_001
    }
}

/// The court-date workbench builds its evidence crops in the browser with the
/// `<nav-citation-highlight>` enhancement; its decisions stay native forms.
pub(crate) fn citation_highlight_assets() -> Element {
    rsx! {
        document::Stylesheet { href: "/public/css/citation-highlight.css" }
        document::Script { src: "/public/js/citation-highlight.js", defer: true }
    }
}

/// Show the cited page and optional pinned, authenticated Forgejo provenance.
#[component]
pub fn CitationHighlight(
    label: String,
    page: u32,
    image_url: String,
    rects: Vec<CitationRect>,
    #[props(default)] forgejo_url: Option<String>,
    #[props(default)] forgejo_title: Option<String>,
) -> Element {
    let title = format!("{label}, page {page}");
    let marked = page > 0 && !rects.is_empty() && rects.iter().all(CitationRect::on_page);
    let forgejo_title = forgejo_title.unwrap_or_else(|| title.clone());
    rsx! {
        document::Stylesheet { href: "/public/css/citation-highlight.css" }
        figure { class: "nav-citation-highlight",
            figcaption { class: "nav-citation-highlight__heading", "{title}" }
            if marked {
                a { class: "nav-citation-highlight__page", href: "{image_url}",
                    "aria-label": "Open original page image: {title}",
                    img { src: "{image_url}", alt: "Original page with highlighted passages: {title}", loading: "lazy" }
                    for rect in rects.iter() {
                        span {
                            class: "nav-citation-highlight__mark",
                            style: "left:{rect.x * 100.0}%;top:{rect.y * 100.0}%;width:{rect.width * 100.0}%;height:{rect.height * 100.0}%",
                        }
                    }
                }
            } else {
                p { "A verified page and highlight are required." }
            }
            if let Some(forgejo_url) = forgejo_url {
                a { class: "nav-link", href: "{forgejo_url}", title: "{forgejo_title}", "Open in Forgejo" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(rects: Vec<CitationRect>) -> String {
        let mut dom = VirtualDom::new_with_props(
            CitationHighlight,
            CitationHighlightProps {
                label: "Service certificate".into(),
                page: 2,
                image_url: "/sample/page-2.png".into(),
                rects,
                forgejo_url: None,
                forgejo_title: None,
            },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn the_marked_page_is_server_rendered() {
        let html = render(vec![CitationRect {
            x: 0.125,
            y: 0.25,
            width: 0.5,
            height: 0.0625,
        }]);
        assert!(
            html.contains("Service certificate, page 2</figcaption>"),
            "{html}"
        );
        assert!(html.contains(r#"href="/sample/page-2.png""#), "{html}");
        assert!(
            html.contains("left:12.5%;top:25%;width:50%;height:6.25%"),
            "{html}"
        );
        assert!(
            !html.contains("Forgejo") && !html.contains("<script"),
            "{html}"
        );
    }

    #[test]
    fn a_mark_off_the_page_withholds_the_page() {
        let html = render(vec![CitationRect {
            x: 0.9,
            y: 0.2,
            width: 0.3,
            height: 0.04,
        }]);
        assert!(
            html.contains("A verified page and highlight are required."),
            "{html}"
        );
        assert!(!html.contains("<img"), "{html}");
    }
}
