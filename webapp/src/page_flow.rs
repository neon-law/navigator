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

#[cfg(test)]
mod tests {
    use super::*;

    /// The flow rendered with the firm chrome's own data, as a composing
    /// surface renders it: the furniture classes this module's stylesheets
    /// must style, straight from the component.
    fn flow_html() -> String {
        let chrome = crate::public_chrome::firm_public_chrome(vec![]);
        dioxus_ssr::render_element(rsx! {
            PageFlow {
                chrome: chrome.clone(),
                copy: PageFlowCopy {
                    callout_title: "Reduced fees".into(),
                    callout_body: "Flat fees, reduced for the work a matter actually needs.".into(),
                    callout_links: vec![crate::components::CalloutLink {
                        label: "Daybridge Divorce".into(),
                        href: "https://daybridgedivorce.com".into(),
                    }],
                    testimonials_heading: "Client testimonials".into(),
                    process_heading: "How we work".into(),
                    process_steps: vec![("Write to us".into(), "We listen.".into())],
                    fees_heading: "Fees".into(),
                    fees_body: "Flat fees, reduced where the work allows.".into(),
                    social_heading: "Follow along".into(),
                    social: vec![],
                },
                testimonials: rsx! {},
                hero: rsx! {},
                practice: rsx! {},
                attorneys: rsx! {},
                closing: rsx! {},
            }
        })
    }

    /// Every stylesheet `entry` pulls in, following `@import` within
    /// `/public/css`: the style payload a page ships for that chain. A
    /// `brand-{key}-tokens.css` import names the generated route, not a
    /// tracked file, so the sheet is generated here exactly as
    /// `portal::brand_tokens` serves it.
    fn import_closure(css_dir: &std::path::Path, entry: &str) -> String {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = String::new();
        let mut queue = vec![entry.to_string()];
        while let Some(href) = queue.pop() {
            let name = href
                .rsplit('/')
                .next()
                .expect("invariant: the href names a file");
            if !seen.insert(name.to_string()) {
                continue;
            }
            let generated = name
                .strip_prefix("brand-")
                .and_then(|rest| rest.strip_suffix("-tokens.css"))
                .and_then(views::brand::BrandKey::parse);
            let css = match generated {
                Some(key) => views::brand_presentation::tokens_stylesheet(
                    key.default_typeface(),
                    key.display_typeface(),
                    key.default_palette(),
                ),
                None => std::fs::read_to_string(css_dir.join(name))
                    .unwrap_or_else(|error| panic!("read {name}: {error}")),
            };
            for line in css.lines().filter(|line| line.contains("@import")) {
                if let Some((_, rest)) = line.split_once("url(\"") {
                    if let Some((imported, _)) = rest.split_once("\")") {
                        queue.push(imported.to_string());
                    }
                }
            }
            out.push_str(&css);
        }
        out
    }

    /// The rendered flow ships its furniture only with its styles: both
    /// composing surfaces' stylesheet chains — the G&S home's own site
    /// stylesheet and the shared theme the portal sign-in wears — define
    /// rules for every class the flow renders. A component gaining a class
    /// (or a stylesheet losing the import that styles it) fails here rather
    /// than shipping an unstyled band, the defect PR #1483 shipped.
    #[test]
    fn the_flow_furniture_ships_with_its_styles() {
        let html = flow_html();
        let css_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../server/public/css");

        for (surface, entry) in [
            ("the Guieb & Shook home", crate::guieb_shook::CSS),
            ("the portal sign-in", "/public/css/theme.css"),
        ] {
            let css = import_closure(&css_dir, entry);
            for class in ["nav-affiliation-ribbon", "nav-reduced-fees-callout"] {
                assert!(
                    html.contains(class),
                    "the flow never rendered {class}: {html}"
                );
                assert!(
                    css.contains(&format!(".{class}")),
                    "{surface} ships the {class} furniture without a rule for it"
                );
            }
        }
    }

    /// The Guieb & Shook tokens sheet — generated from the palette PR #1477
    /// catalogued — supplies the accent in both schemes, so the callout's
    /// rule reads the gold in light and dark rather than falling back to
    /// the brand's primary.
    #[test]
    fn the_guieb_shook_tokens_carry_the_accent_in_both_schemes() {
        let key = views::brand::BrandKey::GuiebShook;
        let css = views::brand_presentation::tokens_stylesheet(
            key.default_typeface(),
            key.display_typeface(),
            key.default_palette(),
        );
        let (light, dark) = css
            .split_once("@media (prefers-color-scheme: dark)")
            .expect("the tokens sheet carries a dark-scheme block");
        assert!(light.contains("--nav-color-accent: #8a6512"), "{light}");
        assert!(dark.contains("--nav-color-accent: #e6c069"), "{dark}");
    }
}
