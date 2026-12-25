//! The `DeleteYourData` page: a pointer to Signals over a decorative cloak crossing the internet.
use super::HomeContent;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Client-renderable copy mapped from the server-only catalog schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrivacyContent {
    pub eyebrow: String,
}

#[component]
pub(super) fn PrivacyHome(content: HomeContent, privacy: PrivacyContent) -> Element {
    rsx! {
        div { class: "privacy-home",
            section { class: "privacy-hero", "aria-labelledby": "privacy-title",
                p { class: "privacy-eyebrow", "{privacy.eyebrow}" }
                h1 { id: "privacy-title", "{content.heading}" }
                p { class: "privacy-lead", "{content.lead}" }
                a { class: "nav-btn nav-btn--primary", href: "{content.contact_href}", "{content.contact_label}" }
            }
            section { class: "privacy-exhibition",
                div { class: "privacy-scene", "aria-hidden": "true",
                    div { class: "privacy-network" }
                    div { class: "privacy-trail" }
                    for index in 0..6 {
                        div { class: "privacy-node privacy-node--{index}" }
                    }
                    Cloak {}
                }
            }
        }
    }
}

/// A hood and flowing translucent fabric. The whole scene is decorative.
#[component]
fn Cloak() -> Element {
    rsx! {
        div { class: "privacy-cloak",
            svg { view_box: "0 0 240 280", fill: "none",
                defs {
                    linearGradient { id: "cloak-fabric", x1: "25", y1: "50", x2: "205", y2: "260", gradient_units: "userSpaceOnUse",
                        stop { stop_color: "#ffe4e4", stop_opacity: ".9" }
                        stop { offset: ".34", stop_color: "#ef4444", stop_opacity: ".55" }
                        stop { offset: ".68", stop_color: "#581626", stop_opacity: ".9" }
                        stop { offset: "1", stop_color: "#ef4444", stop_opacity: ".18" }
                    }
                }
                g { class: "privacy-cloak__fabric",
                    path { d: "M85 78 C62 102 59 167 20 239 C49 237 49 263 86 250 C107 274 125 250 148 263 C178 249 196 269 223 243 C184 193 184 128 154 79 Z", fill: "url(#cloak-fabric)", stroke: "#ffa3a3", stroke_width: "1.2" }
                    path { d: "M90 87 C91 144 61 215 59 246 M113 89 C108 161 96 208 106 257 M134 89 C134 150 161 215 150 260 M150 91 C164 158 175 215 194 253", stroke: "#ffc5c5", stroke_opacity: ".4", stroke_width: "1" }
                    path { d: "M69 91 C67 22 109 4 127 9 C155 15 177 50 169 96 C144 113 96 111 69 91Z", fill: "url(#cloak-fabric)", stroke: "#ffa3a3", stroke_width: "1.5" }
                    path { d: "M84 87 C82 49 108 29 121 27 C140 38 155 62 154 89 C135 102 105 103 84 87Z", fill: "#1b0910", stroke: "#ef4444", stroke_opacity: ".6" }
                    path { d: "M91 104 Q119 116 148 103", stroke: "#ffe6e6", stroke_width: "2" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_links_to_its_destination_and_sells_nothing() {
        let content = HomeContent {
            contact_href: "https://signals.example.com".into(),
            contact_label: "Visit".into(),
            ..HomeContent::default()
        };
        let html = dioxus_ssr::render_element(PrivacyHome(PrivacyHomeProps {
            content,
            privacy: PrivacyContent::default(),
        }));
        assert!(
            html.contains(r#"href="https://signals.example.com""#),
            "{html}"
        );
        assert_eq!(html.matches("<a ").count(), 1, "{html}");
        assert!(!html.contains("pricing-card"), "{html}");
    }
}
