//! The Signals home page: one offer, one email signup, and a drawn coastline.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy, LeadCaptureForm};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalsCopy {
    heading: String,
    tagline: String,
    lead: String,
    plan_heading: String,
    /// `[title, body]` for each planned service.
    plan: Vec<[String; 2]>,
    price: String,
    limits_heading: String,
    limits: String,
    contact_label: String,
    beta_heading: String,
    beta_lead: String,
    beta_disclosure: String,
    pub beta_receipt: String,
    family_body: String,
    family_action: String,
}

#[component]
pub fn SignalsHome(
    copy: SignalsCopy,
    #[props(default)] beta_form: Option<(LeadCaptureCopy, LeadCaptureContext)>,
) -> Element {
    rsx! {
        div { id: "signals-home", class: "signals",
            section { class: "sg-hero",
                p { class: "sg-firm", "{copy.tagline}" }
                h1 { "{copy.heading}" }
                p { class: "sg-lead", "{copy.lead}" }
                if beta_form.is_some() {
                    a { class: "sg-primary", href: "#beta", "{copy.contact_label}" }
                }
            }
            svg {
                class: "sg-coast",
                view_box: "0 0 1440 240",
                preserve_aspect_ratio: "none",
                "aria-hidden": "true",
                path { class: "sg-bluff", d: "M1440 20 L1250 34 L1205 78 L1120 88 L1085 132 L990 142 L940 180 L1440 180 Z" }
                path { class: "sg-wave sg-wave--far", d: "M-80 142 C80 112 200 172 360 142 S640 112 800 142 S1080 172 1240 142 S1420 122 1520 142 V240 H-80 Z" }
                path { class: "sg-wave sg-wave--mid", d: "M-80 172 C60 200 220 144 380 172 S660 200 820 172 S1100 144 1260 172 S1440 192 1520 172 V240 H-80 Z" }
                path { class: "sg-wave sg-wave--near", d: "M-80 206 C100 184 240 228 400 206 S680 184 840 206 S1120 228 1280 206 S1440 194 1520 206 V240 H-80 Z" }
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
        let plan = copy.plan.clone();
        let context = LeadCaptureContext {
            csrf_token: "synthetic-csrf".into(),
            source_path: "/".into(),
            ..LeadCaptureContext::default()
        };
        let html = dioxus_ssr::render_element(rsx! {
            SignalsHome { copy, beta_form: Some((LeadCaptureCopy::default(), context)) }
        });
        assert!(html.contains(&price) && html.contains(&limits));
        assert_eq!(plan.len(), 3);
        for [title, body] in plan {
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
        assert!(!html.contains("<form") && !html.contains(r##"href="#beta""##));
    }
}
