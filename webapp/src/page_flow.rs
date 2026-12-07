//! The shared G&S page flow: the order the firm's surfaces render their
//! bands. The flow owns the order, the two net-new components, and the
//! copy-driven bands; the composing surface supplies its own bands as
//! element slots (testimonials, hero, practice, attorneys, closing).

use dioxus::prelude::*;

/// The flow's section markers in the specified order. The SSR order tests
/// assert that the first occurrence of each marker in the rendered markup
/// follows the previous one, so a band that moves must move this list.
pub const FLOW_MARKERS: &[&str] = &[
    "nav-affiliation-ribbon",
    "nav-reduced-fees-callout",
    "gs-testimonials",
    "gs-hero",
    "gs-process",
    "gs-fees",
    "gs-social",
    "gs-contact",
];

/// The flow's copy, resolved by the composing surface from its own catalog.
/// No sentence is invented here: the callout body states the fee posture
/// without amounts (prices live on the brands' own pages), and the process
/// steps carry the services catalog's conversation arc — write to us, we
/// listen and check, we explain the scope before work begins.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct PageFlowCopy {
    pub callout_title: String,
    pub callout_body: String,
    /// Destinations the callout offers — the house brands' own sites, from
    /// the composing surface's catalog.
    pub callout_links: Vec<crate::components::CalloutLink>,
    pub testimonials_heading: String,
    pub process_heading: String,
    pub process_steps: Vec<(String, String)>,
    pub fees_heading: String,
    pub fees_body: String,
    pub social_heading: String,
    /// The firm's verified public profiles, from the brand chrome.
    pub social: Vec<crate::public_chrome::ChromeSocial>,
}

/// The `website.gs_flow` catalog block: the shared flow's sentences and the
/// home's practice-list order. Prices are deliberately absent — the callout
/// states the fee posture and links the house brands that publish prices.
///
/// Lives here rather than beside the Guieb & Shook pages so both composing
/// surfaces read one definition: the brand's catalog deserializes into it,
/// the deployment's `Site` seed carries it, and a brand that ships no flow
/// copy renders neither surface's flow.
#[derive(serde::Deserialize, PartialEq, Eq, Clone, Default)]
pub struct GsFlowCopy {
    pub callout_title: String,
    pub callout_body: String,
    pub process_heading: String,
    pub process_steps: Vec<(String, String)>,
    pub fees_heading: String,
    pub fees_body: String,
    pub social_heading: String,
    /// The testimonials band's heading, restated from the brand's own
    /// catalog so the portal surface reads no G&S page struct.
    #[serde(default = "default_testimonials_heading")]
    pub testimonials_heading: String,
    /// Practice paths in the approved concept's order; the home's list
    /// follows it and the remaining catalogued pages stay in the nav.
    #[serde(default)]
    pub practice_order: Vec<String>,
    /// Practice paths the concept highlights with the gold accent.
    #[serde(default)]
    pub practice_accent: Vec<String>,
    /// The portal-framed sign-in's hero band, restated from the home's own
    /// opening words without the video carousel.
    #[serde(default)]
    pub hero_eyebrow: String,
    #[serde(default)]
    pub hero_heading: String,
}

/// The testimonials band's heading when a catalog block omits it: the same
/// sentence the G&S catalog carries.
fn default_testimonials_heading() -> String {
    "Client testimonials".to_string()
}

/// The shared page flow. The element slots are the composing surface's own
/// bands — the flow owns the order, the two net-new components, and the
/// copy-driven bands between them.
#[component]
pub fn PageFlow(
    chrome: crate::public_chrome::PublicChrome,
    copy: PageFlowCopy,
    testimonials: Element,
    hero: Element,
    practice: Element,
    attorneys: Element,
    closing: Element,
) -> Element {
    rsx! {
        crate::components::AffiliationRibbon {
            attribution: if chrome.attribution.is_empty() {
                None
            } else {
                Some(chrome.attribution.clone())
            },
            memberships: chrome
                .memberships
                .iter()
                .map(|membership| crate::components::Affiliation {
                    name: membership.standing.clone(),
                    href: if membership.href.is_empty() { None } else { Some(membership.href.clone()) },
                })
                .collect(),
        }
        crate::components::ReducedFeesCallout {
            title: copy.callout_title.clone(),
            body: copy.callout_body.clone(),
            links: copy.callout_links.clone(),
        }
        section { id: "gs-testimonials",
            div { class: "wrap",
                h2 { "{copy.testimonials_heading}" }
                {testimonials}
            }
        }
        section { id: "gs-hero", {hero} }
        section { id: "gs-process",
            div { class: "wrap",
                h2 { "{copy.process_heading}" }
                ol { class: "gs-process-steps",
                    for (title, body) in copy.process_steps.iter() {
                        li { h3 { "{title}" } p { "{body}" } }
                    }
                }
            }
        }
        section { id: "gs-fees",
            div { class: "wrap",
                h2 { "{copy.fees_heading}" }
                p { "{copy.fees_body}" }
            }
        }
        section { id: "gs-social",
            div { class: "wrap",
                h2 { "{copy.social_heading}" }
                ul { class: "gs-social-links",
                    for profile in copy.social.iter() {
                        li { a { href: "{profile.href}", "{profile.label}" } }
                    }
                }
            }
        }
        section { id: "gs-practice", {practice} }
        section { id: "gs-attorneys", {attorneys} }
        section { id: "gs-contact", {closing} }
    }
}
