//! The affiliation ribbon: a thin band under the nav that names the firm
//! and its memberships. Plain data in, tokens out — no literal colors, no
//! application-crate imports.

use dioxus::prelude::*;

/// One membership the ribbon names, from the brand chrome's firm-membership
/// data (for example a state bar or JTA standing).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Affiliation {
    /// The membership's name as the firm publishes it.
    pub name: String,
    /// An optional public URL for the membership.
    pub href: Option<String>,
}

/// The ribbon under the nav: the firm's attribution and, beside it, its
/// memberships. Renders nothing when a brand ships neither.
#[component]
pub fn AffiliationRibbon(
    attribution: Option<String>,
    memberships: Vec<Affiliation>,
) -> Element {
    if attribution.is_none() && memberships.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "nav-affiliation-ribbon",
            div { class: "wrap nav-affiliation-ribbon__inner",
                if let Some(attribution) = attribution {
                    span { class: "nav-affiliation-ribbon__attribution", "{attribution}" }
                }
                if !memberships.is_empty() {
                    ul { class: "nav-affiliation-ribbon__memberships",
                        for membership in memberships.iter() {
                            li {
                                if let Some(href) = &membership.href {
                                    a { href: "{href}", "{membership.name}" }
                                } else {
                                    span { "{membership.name}" }
                                }
                            }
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
    fn ribbon_without_data_renders_nothing() {
        let html = dioxus_ssr::render_element(rsx! {
            AffiliationRibbon { attribution: None, memberships: vec![] }
        });
        assert!(html.is_empty(), "{html}");
    }

    #[test]
    fn ribbon_renders_the_attribution() {
        let html = dioxus_ssr::render_element(rsx! {
            AffiliationRibbon {
                attribution: Some("A practice of Guieb & Shook P.C.".into()),
                memberships: vec![],
            }
        });
        assert!(html.contains("nav-affiliation-ribbon"), "{html}");
        // SSR escapes the ampersand in the firm's name.
        assert!(
            html.contains("A practice of Guieb &#38; Shook P.C."),
            "{html}"
        );
    }

    #[test]
    fn ribbon_renders_memberships_with_and_without_links() {
        let html = dioxus_ssr::render_element(rsx! {
            AffiliationRibbon {
                attribution: None,
                memberships: vec![
                    Affiliation { name: "State Bar".into(), href: Some("https://example.com".into()) },
                    Affiliation { name: "JTA".into(), href: None },
                ],
            }
        });
        assert!(html.contains(r#"href="https://example.com""#), "{html}");
        assert!(html.contains("<span>JTA</span>"), "{html}");
    }
}
