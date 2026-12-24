//! The preview is entirely local. No identity or credit data leaves the browser.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy, LeadCaptureForm};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalsCopy {
    heading: String,
    tagline: String,
    lead: String,
    contact_label: String,
    notice: String,
    demo_label: String,
    beta_heading: String,
    beta_lead: String,
    beta_disclosure: String,
    pub beta_receipt: String,
    family_heading: String,
    family_body: String,
    family_action: String,
    demo: String,
    sample: String,
    inquiry: String,
    question: String,
    start: String,
    account: String,
    person: String,
    next: String,
    consent: String,
    authorization: String,
    verify: String,
    provider: String,
    prompt: String,
    correct: String,
    incorrect: String,
    failure: String,
    retry: String,
    support: String,
    verified: String,
    activate: String,
    status: String,
    alert: String,
    yes: String,
    no: String,
    recognized: String,
    guidance: String,
    manage: String,
    cancel: String,
    confirm: String,
    keep: String,
    stopped: String,
    reset: String,
    terms: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Preview,
    Account,
    Consent,
    Check,
    Failed,
    Verified,
    Active,
    Manage,
    Canceled,
}

#[component]
pub fn SignalsHome(
    copy: SignalsCopy,
    #[props(default)] beta_form: Option<(LeadCaptureCopy, LeadCaptureContext)>,
) -> Element {
    use Step::{Account, Active, Canceled, Check, Consent, Failed, Manage, Preview, Verified};
    let mut step = use_signal(|| Preview);
    let mut consent = use_signal(|| false);
    let mut recognized = use_signal(|| None::<bool>);
    let reset = move |_| {
        consent.set(false);
        recognized.set(None);
        step.set(Preview);
    };
    let current = step();
    rsx! {
        div { id: "signals-home", class: "signals",
            section { class: "sg-hero",
                div { class: "sg-message",
                    p { class: "sg-firm", "{copy.tagline}" }
                    h1 { "{copy.heading}" }
                    p { "{copy.lead}" }
                    if beta_form.is_some() {
                        a { class: "sg-primary", href: "#beta", "{copy.contact_label}" }
                    }
                    a { href: "#demo", "{copy.demo_label}" }
                    small { "{copy.notice}" }
                }
                div { class: "sg-field",
                    section { id: "demo", tabindex: "-1", "aria-live": "polite", class: "sg-panel",
                        strong { class: "sg-label", if current == Preview { "{copy.sample}" } else { "{copy.demo}" } }
                        if current == Preview {
                            h2 { "{copy.inquiry}" }
                            p { "{copy.question}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Account), "{copy.start}" }
                        } else if current == Account {
                            h2 { "{copy.account}" }
                            p { "{copy.person}" }
                            p { "{copy.terms}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Consent), "{copy.next}" }
                        } else if current == Consent {
                            h2 { "{copy.consent}" }
                            label {
                                input { class: "nav-checkbox", r#type: "checkbox", checked: consent(), onchange: move |event| consent.set(event.checked()) }
                                "{copy.authorization}"
                            }
                            button {
                                class: "nav-btn nav-btn--primary",
                                disabled: !consent(),
                                onclick: move |_| {
                                    if consent() {
                                        step.set(Check);
                                    }
                                },
                                "{copy.verify}"
                            }
                        } else if current == Check {
                            h2 { "{copy.provider}" }
                            p { "{copy.prompt}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Verified), "{copy.correct}" }
                            button { class: "nav-btn nav-btn--secondary sg-alt", onclick: move |_| step.set(Failed), "{copy.incorrect}" }
                        } else if current == Failed {
                            h2 { "{copy.failure}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Check), "{copy.retry}" }
                            a { href: "https://www.guiebshook.com/contact", "{copy.support}" }
                        } else if current == Verified {
                            h2 { "{copy.verified}" }
                            p { "{copy.terms}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Active), "{copy.activate}" }
                        } else if current == Active {
                            strong { "{copy.status}" }
                            h2 { "{copy.inquiry}" }
                            p { "{copy.alert}" }
                            if let Some(known) = recognized() {
                                p { if known { "{copy.recognized}" } else { "{copy.guidance}" } }
                            } else {
                                p { "{copy.question}" }
                                button { class: "nav-btn nav-btn--primary", onclick: move |_| recognized.set(Some(false)), "{copy.no}" }
                                button { class: "nav-btn nav-btn--secondary sg-alt", onclick: move |_| recognized.set(Some(true)), "{copy.yes}" }
                            }
                            button { class: "nav-btn nav-btn--secondary sg-alt", onclick: move |_| step.set(Manage), "{copy.manage}" }
                        } else if current == Manage {
                            h2 { "{copy.confirm}" }
                            button { class: "nav-btn nav-btn--primary", onclick: move |_| step.set(Canceled), "{copy.cancel}" }
                            button { class: "nav-btn nav-btn--secondary sg-alt", onclick: move |_| step.set(Active), "{copy.keep}" }
                        } else {
                            h2 { "{copy.stopped}" }
                        }
                        if current != Preview {
                            button { class: "nav-btn nav-btn--secondary sg-reset", onclick: reset, "{copy.reset}" }
                        }
                    }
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
            section { class: "sg-family",
                h2 { "{copy.family_heading}" }
                p { "{copy.family_body}" }
                a { href: "https://www.guiebshook.com/contact", "{copy.family_action}" }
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
    fn sample_enrollment_retries_a_failed_check_and_stops_monitoring_on_confirmation() {
        let copy = catalog();
        let mut page = crate::test_events::Mounted::new(VirtualDom::new_with_props(
            SignalsHome,
            SignalsHomeProps {
                copy: copy.clone(),
                beta_form: None,
            },
        ));

        // Each new step appends its listeners. Reset is mounted after Continue
        // on the first transition and stays in place until the demo is reset.
        let click_new = |page: &mut crate::test_events::Mounted, from_end| {
            page.click(page.count("click") - from_end);
        };
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.account));
        click_new(&mut page, 2);
        assert!(page.html().contains("disabled"));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.authorization));
        page.form("change", 0, "true");
        assert!(!page.html().contains("disabled"));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.provider));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.failure));
        click_new(&mut page, 1);
        click_new(&mut page, 2);
        assert!(page.html().contains(&copy.verified));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.alert));

        click_new(&mut page, 3);
        assert!(page.html().contains(&copy.guidance));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.confirm));
        click_new(&mut page, 1);
        assert!(page.html().contains(&copy.guidance));
        click_new(&mut page, 1);
        click_new(&mut page, 2);
        assert!(page.html().contains(&copy.stopped));
        assert!(!page.html().contains(&copy.alert));

        page.click(0);
        assert!(page.html().contains(&copy.sample));
        click_new(&mut page, 1);
        click_new(&mut page, 2);
        assert!(page.html().contains("disabled"));
    }

    #[test]
    fn beta_signup_asks_for_email_and_submits_through_the_protected_lead_form() {
        let copy = catalog();
        let context = LeadCaptureContext {
            csrf_token: "synthetic-csrf".into(),
            source_path: "/".into(),
            ..LeadCaptureContext::default()
        };
        let html = dioxus_ssr::render_element(rsx! {
            SignalsHome { copy, beta_form: Some((LeadCaptureCopy::default(), context)) }
        });
        assert!(html.contains(r##"href="#beta""##));
        assert!(html.contains(r#"action="/leads""#));
        assert!(html.contains(r#"name="email""#));
        assert!(html.contains("synthetic-csrf"));
        assert!(html.contains("Privacy Policy"));
        assert!(!html.contains(r#"name="phone""#));
        assert!(!html.contains(r#"name="sms_consent""#));
    }

    #[test]
    fn preview_offers_a_demo_without_collecting_identity_or_starting_enrollment() {
        let copy = catalog();
        let notice = copy.notice.clone();
        let person = copy.person.clone();
        let html = dioxus_ssr::render_element(rsx! { SignalsHome { copy } });
        assert!(html.contains(&notice));
        assert!(html.contains("href=\"#demo\""));
        assert!(html.contains("href=\"https://www.guiebshook.com/contact\""));
        assert!(!html.contains("<input") && !html.contains("<form"));
        assert!(!html.contains(&person));
    }
}
