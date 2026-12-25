//! The flat-fee compliance-readiness homepage and its fit check.

use super::{
    sibling_practice::{SiblingPractice, SiblingPractices},
    HomeContent,
};
use crate::components::{Icon, IconName, TestimonialCard, TestimonialCards};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Marks the server-rendered page the browser bundle hydrates, so the fit
/// check answers.
pub const COMPLIANCE_HOME_ID: &str = "cinch-home";

/// One fit-check question. Answers run from best fit to worst, so an
/// answer's position is its score.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FitQuestion {
    pub legend: String,
    pub options: Vec<String>,
    /// Whether the last answer alone rules out the flat fee.
    #[serde(default)]
    pub decisive: bool,
}

/// The line a fit-check result announces, and the sentence under it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FitResult {
    pub title: String,
    pub body: String,
}

/// Where a set of answers lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Start,
    Remaining(usize),
    Good,
    Possible,
    Unlikely,
}

impl Fit {
    /// The panel modifier and icon that reveal a verdict. An unfinished check
    /// has neither.
    fn verdict(self) -> (&'static str, Option<IconName>) {
        match self {
            Self::Start | Self::Remaining(_) => ("", None),
            Self::Good => (" cinch-fit__result--good", Some(IconName::CheckCircleFill)),
            Self::Possible => (" cinch-fit__result--possible", Some(IconName::ChatDotsFill)),
            Self::Unlikely => (" cinch-fit__result--unlikely", Some(IconName::XLg)),
        }
    }
}

/// Score `answers`, one per question in order.
///
/// A decisive question's last answer rules the flat fee out on its own. So
/// does a total as large as the number of questions. Any other imperfect
/// answer makes the fit possible.
#[must_use]
pub fn fit(questions: &[FitQuestion], answers: &[Option<usize>]) -> Fit {
    let left = answers.iter().filter(|answer| answer.is_none()).count();
    if left == questions.len() {
        return Fit::Start;
    }
    if left > 0 {
        return Fit::Remaining(left);
    }
    let ruled_out = questions.iter().zip(answers).any(|(question, answer)| {
        question.decisive && answer.map(|chosen| chosen + 1) == Some(question.options.len())
    });
    let total: usize = answers.iter().flatten().sum();
    if ruled_out || total >= questions.len() {
        Fit::Unlikely
    } else if total > 0 {
        Fit::Possible
    } else {
        Fit::Good
    }
}

/// The fit check's copy: its questions and the result each outcome announces.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FitCheckContent {
    pub heading: String,
    pub body: String,
    pub questions: Vec<FitQuestion>,
    pub start: FitResult,
    /// The count of unanswered questions leads this title.
    pub remaining: FitResult,
    pub good: FitResult,
    pub possible: FitResult,
    pub unlikely: FitResult,
}

impl FitCheckContent {
    fn result(&self, fit: Fit) -> FitResult {
        match fit {
            Fit::Start => self.start.clone(),
            Fit::Remaining(left) => FitResult {
                title: format!("{left} {}", self.remaining.title),
                body: self.remaining.body.clone(),
            },
            Fit::Good => self.good.clone(),
            Fit::Possible => self.possible.clone(),
            Fit::Unlikely => self.unlikely.clone(),
        }
    }
}

/// Labels for the drawing of cloud setups feeding ongoing compliance.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CloudContent {
    pub alt: String,
    pub sources: [[String; 2]; 2],
    pub target: String,
    pub caption: String,
}

/// Copy and destinations for the compliance-readiness homepage. The price
/// closes the auditor note.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ComplianceContent {
    pub price: String,
    pub fit_label: String,
    pub cpa_note: String,
    pub booking_href: String,
    pub booking_label: String,
    pub hero_alt: String,
    pub hero_labels: [String; 4],
    pub frameworks_heading: String,
    pub frameworks: Vec<[String; 2]>,
    pub auditor_note: String,
    pub fit: FitCheckContent,
    pub testimonials_heading: String,
    pub counsel: SiblingPractice,
    pub cloud: CloudContent,
    pub closing_heading: String,
    pub closing_body: String,
}

/// The icons on the framework cards, in catalog order: SOC 2, ISO 27001,
/// HIPAA, CCPA. These are generic marks, not the auditors' or standards
/// bodies' own seals.
const FRAMEWORK_ICONS: [IconName; 4] = [
    IconName::ShieldFillCheck,
    IconName::AwardFill,
    IconName::HeartFill,
    IconName::Incognito,
];

/// Four labelled boxes held by one buckled strap. The labels are the
/// catalog's, set in the page's own face.
#[component]
fn Strapped(alt: String, labels: [String; 4]) -> Element {
    rsx! {
        svg {
            class: "cinch-strapped",
            view_box: "0 0 560 440",
            role: "img",
            "aria-label": "{alt}",
            path { d: "M52 404H540L510 426H86Z", fill: "#dc9d10" }
            rect { x: "100", y: "46", width: "360", height: "84", rx: "6", fill: "#d9301f" }
            path { d: "M414 46h40a6 6 0 0 1 6 6v72a6 6 0 0 1-6 6h-40Z", fill: "#a81f12" }
            text { x: "126", y: "100", "{labels[0]}" }
            rect { x: "78", y: "132", width: "400", height: "86", rx: "6", fill: "#1d56c9" }
            path { d: "M432 132h40a6 6 0 0 1 6 6v74a6 6 0 0 1-6 6h-40Z", fill: "#123c94" }
            text { x: "104", y: "187", "{labels[1]}" }
            rect { x: "60", y: "220", width: "436", height: "88", rx: "6", fill: "#0f7c80" }
            path { d: "M450 220h40a6 6 0 0 1 6 6v76a6 6 0 0 1-6 6h-40Z", fill: "#095558" }
            text { x: "86", y: "276", "{labels[2]}" }
            rect { x: "46", y: "310", width: "468", height: "94", rx: "6", fill: "#8a3b12" }
            path { d: "M468 310h40a6 6 0 0 1 6 6v82a6 6 0 0 1-6 6h-40Z", fill: "#5f2609" }
            text { x: "72", y: "369", "{labels[3]}" }
            path { d: "M322 38q0-8 8-8h50q8 0 8 8V410H322Z", fill: "#201a17" }
            path { d: "M322 38q0-8 8-8h4V410h-12Z", fill: "#54473f" }
            path {
                d: "M334 44V404M376 44V404",
                stroke: "#ffc62e",
                stroke_width: "2",
                stroke_dasharray: "9 7",
            }
            path { d: "M388 232h74q16 0 16 14t-16 14h-74Z", fill: "#201a17" }
            circle { cx: "418", cy: "246", r: "4", fill: "#ffc62e" }
            circle { cx: "440", cy: "246", r: "4", fill: "#ffc62e" }
            path {
                d: "M314 184h82a12 12 0 0 1 12 12v76a12 12 0 0 1-12 12h-82a12 12 0 0 1-12-12v-76a12 12 0 0 1 12-12Zm6 18v64h70v-64Z",
                fill: "#e9e3da",
                fill_rule: "evenodd",
            }
            path { d: "M314 184h82a12 12 0 0 1 12 12v3H302v-3a12 12 0 0 1 12-12Z", fill: "#fff" }
            path { d: "M302 266h106v6a12 12 0 0 1-12 12h-82a12 12 0 0 1-12-12Z", fill: "#a89f94" }
            rect { x: "349", y: "196", width: "12", height: "60", rx: "6", fill: "#c9c0b5" }
        }
    }
}

/// Two cloud setups feeding one compliance record. `cinch.css` moves it, and
/// holds it still for a reader who asks for reduced motion.
#[component]
fn CloudFlow(cloud: CloudContent) -> Element {
    let [kubernetes, [vendors, examples]] = cloud.sources;
    rsx! {
        figure { class: "cinch-cloud",
            svg { view_box: "0 0 560 300", role: "img", "aria-label": "{cloud.alt}",
                path { class: "cinch-cloud__wire", d: "M232 72H296V150H350" }
                path { class: "cinch-cloud__wire", d: "M232 228H296V150H350" }
                path { class: "cinch-cloud__flow", d: "M232 72H296V150H350" }
                path { class: "cinch-cloud__flow cinch-cloud__flow--late", d: "M232 228H296V150H350" }
                rect { class: "cinch-cloud__box", x: "2", y: "12", width: "230", height: "120", rx: "12" }
                text { class: "cinch-cloud__name", x: "20", y: "46", "{kubernetes[0]}" }
                text { x: "20", y: "70", "{kubernetes[1]}" }
                for (index, x) in [20, 56, 92, 128].into_iter().enumerate() {
                    rect {
                        class: "cinch-cloud__pod cinch-cloud__step--{index}",
                        x: "{x}",
                        y: "88",
                        width: "26",
                        height: "26",
                        rx: "6",
                    }
                }
                rect { class: "cinch-cloud__box", x: "2", y: "168", width: "230", height: "120", rx: "12" }
                text { class: "cinch-cloud__name", x: "20", y: "198", "{vendors}" }
                for (index, line) in examples.lines().enumerate() {
                    text { x: "20", y: "{219 + index * 19}", "{line}" }
                }
                rect { class: "cinch-cloud__track", x: "20", y: "269", width: "134", height: "8", rx: "4" }
                rect { class: "cinch-cloud__bar", x: "20", y: "269", width: "134", height: "8", rx: "4" }
                rect { class: "cinch-cloud__box cinch-cloud__box--target", x: "350", y: "70", width: "208", height: "160", rx: "12" }
                text { class: "cinch-cloud__name", x: "368", y: "106", "{cloud.target}" }
                for (index, y) in [130, 160, 190].into_iter().enumerate() {
                    g { class: "cinch-cloud__check cinch-cloud__step--{index}",
                        circle { cx: "378", cy: "{y + 6}", r: "10" }
                        path { d: "M373 {y + 6}l4 4 7-8" }
                        rect { x: "398", y: "{y + 1}", width: "{130 - index * 24}", height: "10", rx: "5" }
                    }
                }
            }
            figcaption { "{cloud.caption}" }
        }
    }
}

/// The fit check. Answers live in this component's state and nowhere else:
/// there is no form to submit and nothing is stored.
#[component]
fn FitCheck(fit: FitCheckContent, booking_href: String, booking_label: String) -> Element {
    let count = fit.questions.len();
    let mut answers = use_signal(|| vec![None::<usize>; count]);
    let outcome = self::fit(&fit.questions, &answers());
    let result = fit.result(outcome);
    let (class, icon) = outcome.verdict();
    rsx! {
        div { class: "cinch-fit__check",
            for (index, question) in fit.questions.iter().enumerate() {
                fieldset { class: "cinch-fit__question",
                    legend { "{question.legend}" }
                    div { class: "cinch-fit__options",
                        for (choice, option) in question.options.iter().enumerate() {
                            label {
                                input {
                                    class: "nav-radio__input",
                                    r#type: "radio",
                                    name: "fit-{index}",
                                    checked: answers()[index] == Some(choice),
                                    onchange: move |_| answers.write()[index] = Some(choice),
                                }
                                "{option}"
                            }
                        }
                    }
                }
            }
            div { class: "cinch-fit__result{class}", role: "status", "aria-live": "polite",
                strong {
                    if let Some(name) = icon { Icon { name } }
                    "{result.title}"
                }
                p { "{result.body}" }
            }
            a { class: "cinch-btn", href: "{booking_href}", "{booking_label}" }
        }
    }
}

#[component]
pub(super) fn ComplianceHome(
    content: HomeContent,
    compliance: ComplianceContent,
    testimonials: Vec<TestimonialCard>,
) -> Element {
    rsx! {
        div { class: "cinch-home", id: COMPLIANCE_HOME_ID,
            section { class: "cinch-band cinch-band--sun", "aria-labelledby": "cinch-title",
                div { class: "cinch-hero",
                    div {
                        h1 { id: "cinch-title", "{content.heading}" }
                        p { class: "cinch-price", "{compliance.price}" }
                        p { class: "cinch-lead", "{content.lead}" }
                        a { class: "cinch-btn", href: "#fit", "{compliance.fit_label}" }
                        p { class: "cinch-hero__note", "{compliance.cpa_note}" }
                    }
                    Strapped {
                        alt: compliance.hero_alt.clone(),
                        labels: compliance.hero_labels.clone(),
                    }
                }
            }
            section { class: "cinch-band", id: "included",
                h2 { "{compliance.frameworks_heading}" }
                div { class: "cinch-cards",
                    for ([name, body], icon) in compliance.frameworks.iter().zip(FRAMEWORK_ICONS) {
                        div { class: "cinch-card",
                            span { class: "cinch-card__icon", Icon { name: icon } }
                            h3 { "{name}" }
                            p { "{body}" }
                        }
                    }
                }
                p { class: "cinch-note cinch-auditor", "{compliance.auditor_note} {compliance.price}." }
            }
            section { class: "cinch-band cinch-band--sun", id: "fit",
                div { class: "cinch-fit",
                    div {
                        h2 { "{compliance.fit.heading}" }
                        p { "{compliance.fit.body}" }
                    }
                    FitCheck {
                        fit: compliance.fit.clone(),
                        booking_href: compliance.booking_href.clone(),
                        booking_label: compliance.booking_label.clone(),
                    }
                }
            }
            if testimonials.len() >= 3 {
                section { class: "cinch-band", id: "testimonials", "aria-labelledby": "cinch-testimonials-title",
                    h2 { id: "cinch-testimonials-title", "{compliance.testimonials_heading}" }
                    div { class: "cinch-testimonials", TestimonialCards { cards: testimonials } }
                }
            }
            div { class: "cinch-band cinch-counsel", id: "counsel",
                SiblingPractices { cards: vec![compliance.counsel.clone()] }
                CloudFlow { cloud: compliance.cloud.clone() }
            }
            section { class: "cinch-band cinch-band--sun",
                h2 { "{compliance.closing_heading}" }
                p { class: "cinch-note", "{compliance.closing_body}" }
                a { class: "cinch-btn", href: "{compliance.booking_href}", "{compliance.booking_label}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testimonials_get_a_homepage_section_starting_at_three() {
        let testimonial = TestimonialCard {
            quote: "We knew what to prepare for the audit.".into(),
            attribution: "Sample Client".into(),
            detail: None,
            profile_image_url: None,
            product_label: None,
        };
        for count in [2, 3] {
            let mut dom = VirtualDom::new_with_props(
                ComplianceHome,
                ComplianceHomeProps {
                    content: HomeContent::default(),
                    compliance: ComplianceContent {
                        testimonials_heading: "Testimonials".into(),
                        ..Default::default()
                    },
                    testimonials: vec![testimonial.clone(); count],
                },
            );
            dom.rebuild_in_place();
            let html = dioxus_ssr::render(&dom);
            let section = html
                .split_once(r#"id="testimonials""#)
                .and_then(|(_, rest)| rest.split_once("</section>"))
                .map(|(section, _)| section);
            if count == 3 {
                let section = section.expect("testimonials section");
                assert!(section.contains("Testimonials"));
                assert_eq!(section.matches(&testimonial.quote).count(), count);
            } else {
                assert!(section.is_none());
                assert!(!html.contains(&testimonial.quote));
            }
        }
    }

    fn questions() -> Vec<FitQuestion> {
        let question = |options: &[&str], decisive| FitQuestion {
            legend: String::new(),
            options: options.iter().map(ToString::to_string).collect(),
            decisive,
        };
        vec![
            question(&["Yes", "Partly", "No"], true),
            question(&["One", "Two", "Three or more"], true),
            question(&["Yes", "Partly", "No"], false),
            question(&["Yes", "Not really"], false),
        ]
    }

    #[test]
    fn the_fit_check_scores_every_kind_of_answer() {
        let questions = questions();
        let score = |answers: [Option<usize>; 4]| fit(&questions, &answers);
        assert_eq!(score([None; 4]), Fit::Start);
        assert_eq!(score([Some(0), None, None, Some(0)]), Fit::Remaining(2));
        assert_eq!(score([Some(0); 4]), Fit::Good);
        assert_eq!(score([Some(1), Some(0), Some(0), Some(0)]), Fit::Possible);
        assert_eq!(score([Some(1), Some(1), Some(1), Some(0)]), Fit::Possible);
        // No Kubernetes, or three or more clouds, decides it alone.
        assert_eq!(score([Some(2), Some(0), Some(0), Some(0)]), Fit::Unlikely);
        assert_eq!(score([Some(0), Some(2), Some(0), Some(0)]), Fit::Unlikely);
        // No infrastructure as code does not, until the total reaches four.
        assert_eq!(score([Some(0), Some(0), Some(2), Some(0)]), Fit::Possible);
        assert_eq!(score([Some(1), Some(1), Some(1), Some(1)]), Fit::Unlikely);
    }

    #[test]
    fn only_a_complete_check_reveals_a_verdict() {
        assert_eq!(Fit::Start.verdict(), ("", None));
        assert_eq!(Fit::Remaining(1).verdict(), ("", None));
        for (fit, name) in [
            (Fit::Good, "good"),
            (Fit::Possible, "possible"),
            (Fit::Unlikely, "unlikely"),
        ] {
            let (class, icon) = fit.verdict();
            assert!(class.ends_with(name) && icon.is_some(), "{class}");
        }
    }

    fn html() -> String {
        fn app() -> Element {
            let result = |title: &str| FitResult {
                title: title.into(),
                body: String::new(),
            };
            rsx! {
                FitCheck {
                    fit: FitCheckContent {
                        questions: questions(),
                        start: result("Answer four quick questions"),
                        ..Default::default()
                    },
                    booking_href: "https://booking.example/call",
                    booking_label: "Book a call",
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    /// Native radios in labelled groups, a polite live region, and no form:
    /// the keyboard reaches every answer, the result is announced, and there
    /// is nothing to submit.
    #[test]
    fn the_fit_check_is_keyboard_operable_announced_and_sends_nothing() {
        let html = html();
        assert_eq!(html.matches("<fieldset").count(), 4, "{html}");
        assert_eq!(html.matches("<legend").count(), 4);
        assert_eq!(html.matches(r#"type="radio""#).count(), 11);
        assert!(html.contains(r#"role="status""#) && html.contains(r#"aria-live="polite""#));
        assert!(html.contains("Answer four quick questions"));
        assert!(!html.contains("<form") && !html.contains("action="));
        assert!(html.contains(r#"href="https://booking.example/call""#));
    }

    #[test]
    fn a_partial_result_counts_what_is_left() {
        let content = FitCheckContent {
            remaining: FitResult {
                title: "to go".into(),
                body: "Stays here.".into(),
            },
            ..Default::default()
        };
        assert_eq!(content.result(Fit::Remaining(3)).title, "3 to go");
    }

    #[test]
    fn answering_the_check_announces_each_result() {
        fn app() -> Element {
            let result = |title: &str| FitResult {
                title: title.into(),
                body: String::new(),
            };
            rsx! {
                FitCheck {
                    fit: FitCheckContent {
                        questions: questions(),
                        good: result("A good fit"),
                        possible: result("A possible fit"),
                        unlikely: result("An unlikely fit"),
                        ..Default::default()
                    },
                    booking_href: "https://booking.example/call",
                    booking_label: "Book a call",
                }
            }
        }
        let mut page = crate::test_events::Mounted::new(VirtualDom::new(app));
        // The options of each question are listed in order: 3, 3, 3, 2.
        let mut answer = |choices: &[usize]| {
            for choice in choices {
                page.form("change", *choice, "on");
            }
            page.html()
        };
        let good = answer(&[0, 3, 6, 9]);
        let possible = answer(&[1]);
        let unlikely = answer(&[2]);
        let titles = [&good, &possible, &unlikely].map(|html| {
            ["A good fit", "A possible fit", "An unlikely fit"].map(|title| html.contains(title))
        });
        assert_eq!(
            titles,
            [
                [true, false, false],
                [false, true, false],
                [false, false, true]
            ],
            "{good}"
        );
    }
}
