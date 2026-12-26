//! The Signals home page: one offer, one email signup, and the Golden Gate painted for the hour.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::golden_gate::{paint, Coat, Scene};
use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy, LeadCaptureForm};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalsCopy {
    heading: String,
    tagline: String,
    lead: String,
    plan_heading: String,
    /// `[title, body]` for each service.
    plan: Vec<[String; 2]>,
    price: String,
    help_heading: String,
    /// `[title, body]` for each legal service, sold apart from the monthly price.
    help: Vec<[String; 2]>,
    help_terms: String,
    help_action: String,
    limits_heading: String,
    limits: String,
    contact_label: String,
    beta_heading: String,
    beta_lead: String,
    beta_disclosure: String,
    pub beta_receipt: String,
    family_body: String,
    family_action: String,
    /// The painting's name for a screen reader.
    painting_alt: String,
    /// The words on the way back to San Francisco's own sky.
    sky_reset: String,
    /// What the painting shows; the server sets it for each request.
    #[serde(default)]
    pub scene: Scene,
}

#[component]
pub fn SignalsHome(
    copy: SignalsCopy,
    #[props(default)] beta_form: Option<(LeadCaptureCopy, LeadCaptureContext)>,
) -> Element {
    rsx! {
        div { id: "signals-home", class: "signals",
            section { class: "sg-hero",
                div { class: "sg-words",
                    p { class: "sg-firm", "{copy.tagline}" }
                    h1 { "{copy.heading}" }
                    p { class: "sg-lead", "{copy.lead}" }
                    if beta_form.is_some() {
                        a { class: "sg-primary", href: "#beta", "{copy.contact_label}" }
                    }
                }
                figure { id: "view", class: "sg-figure",
                    Painting { scene: copy.scene, alt: copy.painting_alt.clone() }
                    figcaption { class: "sg-sky",
                        img { src: "/public/brand/signals/logo.svg", alt: "", width: "28", height: "28" }
                        a { href: copy.scene.next_weather(), rel: "nofollow",
                            aria_label: "Weather: {copy.scene.weather.word()}. Change it",
                            "{copy.scene.weather.word()}"
                        }
                        a { href: copy.scene.next_sky(), rel: "nofollow",
                            aria_label: "Time of day: {copy.scene.sky.word()}. Change it",
                            "{copy.scene.sky.word()}"
                        }
                        if copy.scene.chosen {
                            a { href: "/#view", "{copy.sky_reset}" }
                        }
                    }
                }
            }
            div { class: "sg-shore",
                section { "aria-labelledby": "plan-heading",
                    h2 { id: "plan-heading", "{copy.plan_heading}" }
                    div { class: "sg-plan",
                        for [title, body] in &copy.plan {
                            article { h3 { "{title}" } p { "{body}" } }
                        }
                    }
                    p { class: "sg-price", "{copy.price}" }
                    h3 { "{copy.limits_heading}" }
                    p { "{copy.limits}" }
                }
                section { "aria-labelledby": "help-heading",
                    h2 { id: "help-heading", "{copy.help_heading}" }
                    div { class: "sg-plan",
                        for [title, body] in &copy.help {
                            article { h3 { "{title}" } p { "{body}" } }
                        }
                    }
                    p {
                        "{copy.help_terms} "
                        a { href: "https://www.guiebshook.com/contact", "{copy.help_action}" }
                    }
                }
                if let Some((lead, context)) = beta_form {
                    section { id: "beta", "aria-labelledby": "beta-heading",
                        h2 { id: "beta-heading", "{copy.beta_heading}" }
                        p { "{copy.beta_lead}" }
                        LeadCaptureForm {
                            copy: LeadCaptureCopy { consent_sentence: copy.beta_disclosure.clone(), ..lead },
                            context,
                            submit_label: copy.contact_label.clone(),
                            email_only: true,
                        }
                    }
                }
                p { class: "sg-family",
                    "{copy.family_body} "
                    a { href: "https://www.guiebshook.com/contact", "{copy.family_action}" }
                }
            }
        }
    }
}

#[component]
fn Painting(scene: Scene, alt: String) -> Element {
    let picture = paint(scene.sky, scene.weather);
    rsx! {
        svg {
            class: "sg-painting",
            view_box: "0 0 800 1000",
            preserve_aspect_ratio: "xMidYMid slice",
            role: "img",
            "aria-label": "{alt}",
            fill: "none",
            stroke_linecap: "round",
            rect { width: "800", height: "1000", fill: picture.ground }
            {coats(&picture.coats)}
            g { class: "sg-glints", {coats(&picture.glints)} }
            g { class: "sg-fog", {coats(&picture.fog)} }
            {coats(&picture.near)}
            g { class: "sg-air", {coats(&picture.air)} }
        }
    }
}

fn coats(coats: &'static [Coat]) -> Element {
    rsx! {
        for coat in coats {
            g { stroke_width: coat.brush(),
                for (colour, path) in coat.strokes() {
                    path { stroke: colour, d: path }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> SignalsCopy {
        serde_yaml::from_str(include_str!("../../../neon/locales/en/signals/home.yaml"))
            .expect("Signals catalog")
    }

    #[test]
    fn beta_signup_asks_for_email_and_submits_through_the_protected_lead_form() {
        let copy = catalog();
        let (price, limits) = (copy.price.clone(), copy.limits.clone());
        let (plan, help, terms) = (
            copy.plan.clone(),
            copy.help.clone(),
            copy.help_terms.clone(),
        );
        let context = LeadCaptureContext {
            csrf_token: "synthetic-csrf".into(),
            source_path: "/".into(),
            ..LeadCaptureContext::default()
        };
        let html = dioxus_ssr::render_element(rsx! {
            SignalsHome { copy, beta_form: Some((LeadCaptureCopy::default(), context)) }
        });
        assert!(html.contains(&price) && html.contains(&limits));
        assert!(!plan.is_empty() && !help.is_empty() && html.contains(&terms));
        for [title, body] in plan.into_iter().chain(help) {
            assert!(html.contains(&title) && html.contains(&body), "{title}");
        }
        assert!(html.contains(r##"href="#beta""##));
        assert!(html.contains(r#"action="/leads""#));
        assert!(html.contains(r#"name="email""#));
        assert!(html.contains("synthetic-csrf"));
        assert!(html.contains("Privacy Policy"));
        assert!(!html.contains(r#"name="phone""#));
        assert!(!html.contains(r#"name="sms_consent""#));
    }

    #[test]
    fn a_page_without_a_signup_form_still_offers_the_firm_contact() {
        let html = dioxus_ssr::render_element(rsx! { SignalsHome { copy: catalog() } });
        assert!(html.contains("href=\"https://www.guiebshook.com/contact\""));
        assert!(html.contains(r#"role="img""#) && html.contains("Golden Gate"));
        assert!(!html.contains("<form") && !html.contains(r##"href="#beta""##));
    }

    #[test]
    fn the_sky_controls_step_the_view_and_offer_the_way_back_once_used() {
        let render = |scene| {
            let copy = SignalsCopy { scene, ..catalog() };
            dioxus_ssr::render_element(rsx! { SignalsHome { copy } })
        };
        let here = render(Scene::default());
        assert!(
            here.contains(r#"aria-label="Weather: clear. Change it""#),
            "{here}"
        );
        assert!(
            here.contains(r#"aria-label="Time of day: day. Change it""#),
            "{here}"
        );
        assert!(!here.contains(r#"href="/#view""#));
        let chosen = render(Scene::default().asked("weather=rain"));
        assert!(chosen.contains(r#"href="/#view""#));
        assert!(chosen.contains(r#"aria-label="Weather: rain. Change it""#));
    }
}
