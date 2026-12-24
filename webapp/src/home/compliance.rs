//! The flat-fee compliance-readiness homepage and its fit check.

use super::HomeContent;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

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

/// Copy and destinations for the compliance-readiness homepage. The price
/// follows the included and excluded headings.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ComplianceContent {
    pub price: String,
    pub fit_label: String,
    pub booking_href: String,
    pub booking_label: String,
    pub hero_alt: String,
    pub hero_labels: [String; 4],
    pub frameworks_heading: String,
    pub frameworks: Vec<[String; 2]>,
    pub included_heading: String,
    pub included: Vec<String>,
    pub excluded_heading: String,
    pub excluded: Vec<String>,
    pub fit: FitCheckContent,
    pub addons_heading: String,
    pub addons_note: String,
    pub addons: Vec<[String; 2]>,
    pub questions_heading: String,
    pub questions: Vec<[String; 2]>,
    pub closing_heading: String,
    pub closing_body: String,
    pub notices: Vec<String>,
}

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

/// The fit check. Answers live in this component's state and nowhere else:
/// there is no form to submit and nothing is stored.
#[component]
fn FitCheck(fit: FitCheckContent, booking_href: String, booking_label: String) -> Element {
    let count = fit.questions.len();
    let mut answers = use_signal(|| vec![None::<usize>; count]);
    let result = fit.result(self::fit(&fit.questions, &answers()));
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
            div { class: "cinch-fit__result", role: "status", "aria-live": "polite",
                strong { "{result.title}" }
                p { "{result.body}" }
            }
            a { class: "cinch-btn", href: "{booking_href}", "{booking_label}" }
        }
    }
}

#[component]
pub(super) fn ComplianceHome(content: HomeContent, compliance: ComplianceContent) -> Element {
    rsx! {
        div { class: "cinch-home",
            section { class: "cinch-band cinch-band--sun", "aria-labelledby": "cinch-title",
                div { class: "cinch-hero",
                    div {
                        h1 { id: "cinch-title", "{content.heading}" }
                        p { class: "cinch-price", "{compliance.price}" }
                        p { class: "cinch-lead", "{content.lead}" }
                        a { class: "cinch-btn", href: "#fit", "{compliance.fit_label}" }
                    }
                    Strapped {
                        alt: compliance.hero_alt.clone(),
                        labels: compliance.hero_labels.clone(),
                    }
                }
            }
            section { class: "cinch-band", id: "included",
                h2 { "{compliance.frameworks_heading}" }
                div { class: "cinch-columns cinch-columns--four",
                    for [name, body] in compliance.frameworks.iter() {
                        div {
                            h3 { "{name}" }
                            p { "{body}" }
                        }
                    }
                }
            }
            section { class: "cinch-band cinch-band--soft",
                div { class: "cinch-split",
                    div {
                        h2 { "{compliance.included_heading} {compliance.price}" }
                        ul { for line in compliance.included.iter() { li { "{line}" } } }
                    }
                    div {
                        h2 { "{compliance.excluded_heading} {compliance.price}" }
                        ul { for line in compliance.excluded.iter() { li { "{line}" } } }
                    }
                }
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
            section { class: "cinch-band", id: "extras",
                h2 { "{compliance.addons_heading}" }
                p { class: "cinch-note", "{compliance.addons_note}" }
                div { class: "cinch-columns",
                    for [name, body] in compliance.addons.iter() {
                        div {
                            h3 { "{name}" }
                            p { "{body}" }
                        }
                    }
                }
            }
            section { class: "cinch-band cinch-band--soft", id: "questions",
                h2 { "{compliance.questions_heading}" }
                div { class: "cinch-questions",
                    for (index, [question, answer]) in compliance.questions.iter().enumerate() {
                        details { open: index == 0,
                            summary { "{question}" }
                            p { "{answer}" }
                        }
                    }
                }
            }
            section { class: "cinch-band cinch-band--sun",
                h2 { "{compliance.closing_heading}" }
                p { class: "cinch-note", "{compliance.closing_body}" }
                a { class: "cinch-btn", href: "{compliance.booking_href}", "{compliance.booking_label}" }
            }
            section { class: "cinch-band cinch-notices", "aria-label": "Notices",
                for notice in compliance.notices.iter() { p { "{notice}" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
