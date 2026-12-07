//! The reduced-fees callout: a band that states the firm's fee posture and
//! links the house brands that publish prices. Plain data in, tokens out —
//! no literal colors, no application-crate imports, no invented amounts.

use dioxus::prelude::*;

/// One destination the callout offers, from the composing surface's catalog.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CalloutLink {
    pub label: String,
    pub href: String,
}

/// The reduced-fees callout: the fee posture without amounts, and the
/// brands' own sites where prices live.
#[component]
pub fn ReducedFeesCallout(title: String, body: String, links: Vec<CalloutLink>) -> Element {
    if body.is_empty() {
        return rsx! {};
    }
    rsx! {
        aside { class: "nav-reduced-fees-callout",
            div { class: "wrap nav-reduced-fees-callout__inner",
                h2 { class: "nav-reduced-fees-callout__title", "{title}" }
                p { class: "nav-reduced-fees-callout__body", "{body}" }
                if !links.is_empty() {
                    p { class: "nav-reduced-fees-callout__links",
                        for link in links.iter() {
                            a { class: "nav-btn nav-btn--secondary", href: "{link.href}", "{link.label}" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callout_without_body_renders_nothing() {
        let html = dioxus_ssr::render_element(rsx! {
            ReducedFeesCallout {
                title: "t".to_string(),
                body: String::new(),
                links: vec![],
            }
        });
        assert!(html.is_empty(), "{html}");
    }

    #[test]
    fn callout_renders_title_body_and_links() {
        let html = dioxus_ssr::render_element(rsx! {
            ReducedFeesCallout {
                title: "Reduced fees".to_string(),
                body: "Flat fees, reduced for the work a matter actually needs.".to_string(),
                links: vec![CalloutLink {
                    label: "Daybridge Divorce".to_string(),
                    href: "https://daybridgedivorce.com".to_string(),
                }],
            }
        });
        assert!(html.contains("nav-reduced-fees-callout"), "{html}");
        assert!(html.contains("Reduced fees"), "{html}");
        assert!(html.contains("Flat fees"), "{html}");
        assert!(
            html.contains(r#"href="https://daybridgedivorce.com""#),
            "{html}"
        );
    }

    #[test]
    fn callout_without_links_renders_no_link_row() {
        let html = dioxus_ssr::render_element(rsx! {
            ReducedFeesCallout {
                title: "t".to_string(),
                body: "b".to_string(),
                links: vec![],
            }
        });
        assert!(!html.contains("nav-reduced-fees-callout__links"), "{html}");
    }
}
