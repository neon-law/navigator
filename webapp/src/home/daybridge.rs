//! Daybridge Divorce homepage.

use super::sibling_practice::{SiblingPractice, SiblingPractices};
use super::{HomeContent, HomeLeadModal};
use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy};
use crate::marketing_page::{Band, Bands};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Daybridge copy and actions resolved from the brand catalogs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DaybridgeContent {
    pub bands: Vec<Band>,
    pub operator_name: String,
    pub booking_href: String,
    pub booking_label: String,
    pub next_step_heading: String,
    pub next_step_body: String,
    pub signup_label: String,
    pub signin_label: String,
    #[serde(default)]
    pub sibling_practices: Vec<SiblingPractice>,
}

const SIGNUP_HREF: &str = "/auth/signup?return_to=/app/projects";
const SIGNIN_HREF: &str = "/auth/login?return_to=/app/projects";

#[component]
pub(super) fn DaybridgeHome(
    content: HomeContent,
    daybridge: DaybridgeContent,
    lead_capture: Option<LeadCaptureCopy>,
    lead_context: LeadCaptureContext,
    signed_in: bool,
) -> Element {
    let actions = rsx! {
        div { class: "daybridge-actions",
            a {
                class: "nav-btn nav-btn--primary",
                href: "{content.contact_href}",
                "data-lead-modal-trigger": "true",
                "{content.contact_label}"
            }
            a { class: "nav-btn nav-btn--secondary", href: "{daybridge.booking_href}", "{daybridge.booking_label}" }
        }
    };
    rsx! {
        div { class: "daybridge-home fm-page--practice", "data-lead-modal-links": "true",
            section { class: "daybridge-hero", "aria-labelledby": "daybridge-title",
                div {
                    p { class: "daybridge-byline", "{content.tagline} {daybridge.operator_name}" }
                    h1 { id: "daybridge-title", "{content.heading}" }
                    p { class: "daybridge-lead", "{content.lead}" }
                    {actions.clone()}
                }
                img {
                    class: "daybridge-crossing",
                    src: "/public/brand/daybridge/crossing.svg",
                    alt: "",
                    width: "640",
                    height: "560",
                }
            }
            Bands { items: daybridge.bands }
            div { class: "daybridge-related",
                SiblingPractices { cards: daybridge.sibling_practices }
            }
            section { class: "daybridge-next-step", "aria-labelledby": "daybridge-next-step-title",
                h2 { id: "daybridge-next-step-title", "{daybridge.next_step_heading}" }
                p { "{daybridge.next_step_body}" }
                {actions}
                if !signed_in {
                    p { class: "daybridge-account",
                        a { href: SIGNUP_HREF, "{daybridge.signup_label}" }
                        a { href: SIGNIN_HREF, "{daybridge.signin_label}" }
                    }
                }
            }
            if let Some(copy) = lead_capture {
                HomeLeadModal {
                    copy,
                    context: lead_context,
                    heading: content.lead_heading,
                    intro: content.lead_intro,
                }
            }
        }
    }
}
