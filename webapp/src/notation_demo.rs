//! `/notations/{slug}`'s "Try answering this" section (ENG-452) — a
//! client-side-only walk through the template's real declared questionnaire
//! order, rendered with Navigator's real [`Field`] controls.
//!
//! Preview answers and the current question are saved in the browser under a
//! versioned, per-path `/notations` key. No real records or workflow instances
//! are created. Record questions collect display values for the template.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use dioxus::prelude::*;

use crate::components::{Icon, IconName, Progress};
use crate::notation_preview_storage::{PreviewSnapshot, PreviewStorage};

/// A clearly-synthetic sample matter, named in the demo's chrome so the walk
/// never reads as scoped to nothing — every real Notation has a Project.
pub const SAMPLE_PROJECT_LABEL: &str = "Sample matter: Acme LLC";

/// One step of the demo — the plain-data mirror of
/// `views::questionnaire_preview::PreviewQuestion` that crosses the `neon` →
/// `webapp` boundary, the same pattern
/// [`crate::notation_preview::PreviewDoc`] uses for the rest of this page's
/// content.
#[derive(Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct DemoQuestion {
    pub code: String,
    pub answer_type: String,
    pub prompt: String,
    /// `(value, label)` options — populated only when [`Self::interactive`]
    /// is `true` and the answer type is `custom_single_choice`.
    pub choices: Vec<(String, String)>,
    /// Whether this step has a real control to demo, or is a record/reference
    /// state rendered as a short explanation instead.
    pub interactive: bool,
    /// Title-case role from the state name.
    #[serde(default)]
    pub role_label: String,
    /// Questionnaire group heading, when the author declared one.
    #[serde(default)]
    pub group: String,
    /// Extra guidance under the prompt.
    #[serde(default)]
    pub help: String,
    /// Typed cells when `answer_type` is `schedule`.
    #[serde(default)]
    pub columns: Vec<DemoColumn>,
}

/// One schedule cell the public demo can collect.
#[derive(Clone, PartialEq, Eq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct DemoColumn {
    pub name: String,
    pub label: String,
    pub value_type: String,
}

/// The visible failure panel in place of a silently-missing demo: a
/// template that declares a questionnaire the preview cannot parse renders
/// this instead of an empty section, so degradation is impossible to miss.
/// `role="alert"` announces it; the body still renders below.
pub fn questionnaire_error_panel(error: &str) -> Element {
    rsx! {
        aside { class: "nav-alert notation-demo__parse-error", role: "alert",
            h2 { class: "nav-alert__title", "Questionnaire failed to parse" }
            p { class: "nav-alert__body", "{error}" }
        }
    }
}

/// The client-side-only questionnaire stepper. Renders nothing for a
/// notation with no declared questionnaire. A template whose declared
/// questionnaire failed to parse never reaches this component silently —
/// the page renders [`questionnaire_error_panel`] above the document.
#[component]
pub fn QuestionnaireDemo(
    questions: Vec<DemoQuestion>,
    #[props(default)] template_html: String,
    /// The public preview puts the live document below the questionnaire. A draft
    /// page already renders that document in its own section.
    #[props(default = true)]
    embed_document: bool,
    /// The Firm's legal name the PDF render would bind (LAW-466), resolved
    /// through the same Brand chain; `None` leaves the token to its wash.
    #[props(default)]
    firm_legal_name: Option<String>,
    /// Where "Download PDF" posts the answers; `None` offers no download.
    #[props(default)]
    pdf_action: Option<String>,
) -> Element {
    let Some(total) = std::num::NonZeroUsize::new(questions.len()) else {
        return rsx! {};
    };
    let total = total.get();
    let mut step = use_signal(|| 0_usize);
    let mut answers = use_signal(BTreeMap::<String, String>::new);
    let storage = use_hook(|| Rc::new(RefCell::new(None::<PreviewStorage>)));
    let mut saved = use_signal(|| false);
    let restore_template = template_html.clone();
    let restore_questions = questions.clone();
    // The first run restores this page's snapshot; every run, which follows
    // each answer and step, saves the current one.
    use_effect(move || {
        let mut storage = storage.borrow_mut();
        let adapter = storage.get_or_insert_with(|| {
            let adapter = PreviewStorage::for_current_page();
            if let Some(mut snapshot) = adapter.load(&restore_template) {
                snapshot.answers.retain(|code, _| {
                    restore_questions
                        .iter()
                        .any(|question| question.code == *code)
                });
                step.set(snapshot.step.min(total - 1));
                answers.set(snapshot.answers);
            }
            adapter
        });
        let snapshot = PreviewSnapshot {
            template: restore_template.clone(),
            step: *step.read(),
            answers: answers.read().clone(),
        };
        saved.set(adapter.save(&snapshot));
    });
    let index = *step.read();
    let question = &questions[index];
    let position = index + 1;
    let show_document = embed_document && !template_html.is_empty();

    rsx! {
        section { class: "notation-demo", "aria-label": "Questionnaire",
            h2 { "Questionnaire" }
            p { "Try answering this" }
            p { class: "nav-muted",
                "{SAMPLE_PROJECT_LABEL} — preview only. "
                if *saved.read() {
                    "Answers and your place are saved in this browser for this notation."
                } else {
                    "Answers remain available on this page; browser storage is unavailable."
                }
            }
            div {
                class: "notation-demo__workspace notation-demo__workspace--stacked",
                div { class: "notation-demo__question",
                    p { class: "notation-demo__count", "Question {position} of {total}" }
                    Progress {
                        label: "Demo question progress".to_string(),
                        value: Some(position),
                        max: total,
                    }
                    if !question.group.is_empty() {
                        p { class: "notation-demo__group", "{question.group}" }
                    }
                    if !question.role_label.is_empty() {
                        p { class: "notation-demo__role", "{question.role_label}" }
                    }
                    div {
                        class: "notation-demo__step",
                        key: "{question.code}",
                        {demo_field(question, answers)}
                    }
                    QuestionOutline {
                        questions: questions.clone(),
                        index,
                        answers: answers.read().clone(),
                        step,
                    }
                    {demo_actions(index, position, total, step)}
                    button {
                        class: "nav-btn nav-btn--secondary",
                        r#type: "button",
                        onclick: move |_| { answers.set(BTreeMap::new()); step.set(0); },
                        "Reset answers"
                    }
                    if let Some(action) = &pdf_action {
                        form { class: "notation-demo__download", method: "post", action: "{action}",
                            for (code, answer) in answers.read().iter() {
                                input { r#type: "hidden", name: "{code}", value: "{answer}" }
                            }
                            button { class: "nav-btn nav-btn--primary", r#type: "submit",
                                "Download PDF"
                            }
                        }
                    }
                }
            }
        }
        if show_document {
            section { class: "notation-template-body", "aria-label": "Template body",
                h2 { "Body" }
                div { class: "notation-live-template",
                    dangerous_inner_html: "{render_live_template(&template_html, &questions, &answers.read(), firm_legal_name.as_deref())}"
                }
            }
        }
    }
}

/// Whether `question` holds a value: whitespace and an empty schedule do not count.
fn is_answered(question: &DemoQuestion, answers: &BTreeMap<String, String>) -> bool {
    answers
        .get(&question.code)
        .is_some_and(|value| !matches!(value.trim(), "" | "[]"))
}

fn answered_count(questions: &[DemoQuestion], answers: &BTreeMap<String, String>) -> usize {
    questions
        .iter()
        .filter(|question| is_answered(question, answers))
        .count()
}

/// Where an arrow key in the outline moves focus from row `from` of `total`.
fn outline_target(key: &Key, from: usize, total: usize) -> Option<usize> {
    match key {
        Key::ArrowDown => Some((from + 1).min(total - 1)),
        Key::ArrowUp => Some(from.saturating_sub(1)),
        Key::Home => Some(0),
        Key::End => Some(total - 1),
        _ => None,
    }
}

/// Every question as one compact row — its short label, an icon for whether
/// it holds an answer — and a button that jumps the walk straight to it.
///
/// The rows are one tab stop: `ArrowUp`/`ArrowDown`, `Home` and `End` move
/// between them and `Enter` or `Space` jumps.
#[component]
fn QuestionOutline(
    questions: Vec<DemoQuestion>,
    index: usize,
    answers: BTreeMap<String, String>,
    step: Signal<usize>,
) -> Element {
    let total = questions.len();
    let answered = answered_count(&questions, &answers);
    let mut focused = use_signal(|| index);
    let mut rows = use_signal(|| vec![None::<std::rc::Rc<MountedData>>; total]);
    use_effect(use_reactive!(|index| focused.set(index)));
    rsx! {
        details { class: "notation-demo__outline",
            summary { "All {total} questions · {answered} answered" }
            div { class: "nav-table-wrap",
                table { class: "nav-table notation-demo__outline-table",
                    caption { class: "nav-visually-hidden", "Questions and whether each is answered" }
                    thead {
                        tr {
                            th { scope: "col", span { class: "nav-visually-hidden", "Current" } }
                            th { scope: "col", "#" }
                            th { scope: "col", "Question" }
                            th { scope: "col", span { class: "nav-visually-hidden", "Answered" } }
                        }
                    }
                    tbody {
                        for (number, question) in questions.iter().enumerate() {
                            {
                                let label = if question.role_label.is_empty() {
                                    question.prompt.clone()
                                } else {
                                    question.role_label.clone()
                                };
                                let position = number + 1;
                                let (icon, status) = if is_answered(question, &answers) {
                                    (IconName::CheckCircleFill, "Answered")
                                } else {
                                    (IconName::Circle, "Not answered")
                                };
                                let mut step = step;
                                rsx! {
                                    tr {
                                        key: "{question.code}-{number}",
                                        "data-answered": if is_answered(question, &answers) { "true" } else { "false" },
                                        aria_current: if number == index { "step" } else { "" },
                                        td { class: "notation-demo__marker",
                                            if number == index {
                                                Icon { name: IconName::CaretRightFill }
                                            }
                                        }
                                        td { "{position}" }
                                        td {
                                            button {
                                                class: "nav-link-button notation-demo__jump",
                                                r#type: "button",
                                                tabindex: if number == focused() { "0" } else { "-1" },
                                                title: "{question.prompt}",
                                                aria_label: "Go to question {position}: {label}",
                                                onmounted: move |event| rows.write()[number] = Some(event.data()),
                                                onclick: move |_| { focused.set(number); step.set(number); },
                                                onkeydown: move |event| {
                                                    let Some(target) = outline_target(&event.key(), number, total) else {
                                                        return;
                                                    };
                                                    event.prevent_default();
                                                    focused.set(target);
                                                    if let Some(row) = rows.peek()[target].clone() {
                                                        spawn(async move { drop(row.set_focus(true).await); });
                                                    }
                                                },
                                                "{label}"
                                            }
                                        }
                                        td { class: "notation-demo__status",
                                            Icon { name: icon, label: status.to_string() }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn demo_actions(index: usize, position: usize, total: usize, mut step: Signal<usize>) -> Element {
    rsx! {
        div { class: "notation-demo__actions",
            if index > 0 {
                button {
                    class: "nav-btn nav-btn--secondary",
                    r#type: "button",
                    onclick: move |_| step.set(index - 1),
                    "Back"
                }
            }
            if position < total {
                button {
                    class: "nav-btn nav-btn--primary",
                    r#type: "button",
                    onclick: move |_| step.set(index + 1),
                    "Continue"
                }
            } else {
                span { class: "nav-muted", "That is every question this notation asks." }
            }
        }
    }
}

fn answer_label(question: &DemoQuestion, value: &str) -> String {
    if question.answer_type == "custom_yes_no" {
        return match value {
            "true" => "Yes".to_string(),
            "false" => "No".to_string(),
            _ => value.to_string(),
        };
    }
    question
        .choices
        .iter()
        .find(|(candidate, _)| candidate == value)
        .map_or_else(|| value.to_string(), |(_, label)| label.clone())
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn replace_unanswered(mut html: String, questions: &[DemoQuestion]) -> String {
    for question in questions {
        let token = format!("{{{{{}}}}}", question.code);
        let blank = format!(
            "<span class=\"notation-live-template__blank\" data-placeholder=\"{}\">{}</span>",
            escape_html(&question.code),
            escape_html(&question.prompt)
        );
        html = html.replace(&token, &blank);
    }
    while let Some(start) = html.find("{{") {
        let Some(end) = html[start + 2..].find("}}") else {
            break;
        };
        html.replace_range(
            start..start + end + 4,
            "<span class=\"notation-live-template__blank\"></span>",
        );
    }
    html
}

/// Render the same template on every answer change. Answer text is escaped
/// before it reaches the template's already-rendered HTML.
///
/// `firm_legal_name` is the Firm's legal name the PDF render would bind
/// (LAW-466), resolved through the same Brand chain; `None` leaves the
/// token to its wash. An answer under `firm.legal_name` wins over it.
pub(crate) fn render_live_template(
    template_html: &str,
    questions: &[DemoQuestion],
    answers: &BTreeMap<String, String>,
    firm_legal_name: Option<&str>,
) -> String {
    let context = preview_context(questions, answers, firm_legal_name);
    let mut display: BTreeMap<String, String> = questions
        .iter()
        .filter_map(|question| {
            answers.get(&question.code).map(|answer| {
                (
                    question.code.clone(),
                    escape_html(&answer_label(question, answer)),
                )
            })
        })
        .collect();
    for (key, value) in &context {
        display
            .entry(key.clone())
            .or_insert_with(|| escape_html(value));
    }
    replace_unanswered(
        forms::notation::fill_with_display(template_html, &context, &display),
        questions,
    )
}

/// Render one interactive demo step, or the explanation for a record state.
fn preview_context(
    questions: &[DemoQuestion],
    answers: &BTreeMap<String, String>,
    firm_legal_name: Option<&str>,
) -> BTreeMap<String, String> {
    let mut context: BTreeMap<String, String> = answers
        .iter()
        .map(|(code, answer)| {
            let value = questions
                .iter()
                .find(|question| question.code == *code && question.answer_type == "schedule")
                .and_then(|_| escaped_schedule_json(answer))
                .unwrap_or_else(|| answer.clone());
            (code.clone(), value)
        })
        .collect();
    for question in questions {
        if matches!(
            question.answer_type.as_str(),
            "person" | "entity" | "project"
        ) {
            if let Some(value) = answers.get(&question.code) {
                context.insert(format!("{}.name", question.code), value.clone());
            }
        }
    }
    // The preview shows the name the PDF will print (LAW-466): the Firm's
    // legal name bound from the same Brand resolution the render uses. With
    // no resolvable Brand the key stays absent and the token washes — the
    // same fallback the PDF body gets, never a separate warning.
    if let Some(name) = firm_legal_name {
        context
            .entry("firm.legal_name".to_string())
            .or_insert_with(|| name.to_string());
    }
    context
}

/// Schedule rows are inserted into the live document by the loop renderer,
/// which copies string cells as written. Escape them here so the public demo
/// cannot treat a cell as markup.
fn escaped_schedule_json(answer: &str) -> Option<String> {
    let mut rows: Vec<BTreeMap<String, serde_json::Value>> = serde_json::from_str(answer).ok()?;
    for row in &mut rows {
        for value in row.values_mut() {
            if let serde_json::Value::String(text) = value {
                *text = escape_html(text);
            }
        }
    }
    serde_json::to_string(&rows).ok()
}

fn prompt_copy(question: &DemoQuestion) -> Element {
    rsx! {
        span { class: "notation-demo__prompt", "{question.prompt}" }
        if !question.help.is_empty() {
            span { class: "notation-demo__help", "{question.help}" }
        }
    }
}

/// Render one interactive demo step, or the explanation for a record state.
fn demo_field(question: &DemoQuestion, mut answers: Signal<BTreeMap<String, String>>) -> Element {
    if !question.interactive
        && !matches!(
            question.answer_type.as_str(),
            "person" | "entity" | "project" | "address"
        )
    {
        return rsx! {
            p { class: "notation-demo__explanation", "{question.prompt}" }
        };
    }
    if question.answer_type == "schedule" {
        return schedule_field(question, answers);
    }
    let code = question.code.clone();
    let current = answers.read().get(&code).cloned().unwrap_or_default();
    let input_type = match question.answer_type.as_str() {
        "custom_datetime" => "date",
        "custom_usd" => "number",
        "custom_phone" => "tel",
        _ => "text",
    };
    if matches!(
        question.answer_type.as_str(),
        "custom_yes_no" | "custom_single_choice"
    ) {
        let choices = if question.answer_type == "custom_yes_no" {
            vec![
                ("true".to_string(), "Yes".to_string()),
                ("false".to_string(), "No".to_string()),
            ]
        } else {
            question.choices.clone()
        };
        return rsx! {
            fieldset { class: "nav-field nav-choice-group",
                legend { {prompt_copy(question)} }
                for (value, label) in choices {
                    label { class: "nav-choice-card",
                        input {
                            class: "nav-control",
                            r#type: "radio",
                            name: "{question.code}",
                            value: "{value}",
                            checked: current == value,
                            onchange: {
                                let code = code.clone();
                                let value = value.clone();
                                move |_| { answers.write().insert(code.clone(), value.clone()); }
                            },
                        }
                        span { "{label}" }
                    }
                }
            }
        };
    }
    if question.answer_type == "custom_text" {
        return rsx! {
            label { class: "nav-field",
                {prompt_copy(question)}
                textarea {
                    class: "nav-control",
                    rows: 4,
                    value: "{current}",
                    oninput: move |event| { answers.write().insert(code.clone(), event.value()); },
                }
            }
        };
    }
    rsx! {
        label { class: "nav-field",
            {prompt_copy(question)}
            input {
                class: "nav-control",
                r#type: input_type,
                value: "{current}",
                step: if question.answer_type == "custom_usd" { "0.01" } else { "" },
                oninput: move |event| { answers.write().insert(code.clone(), event.value()); },
            }
        }
    }
}

fn schedule_field(
    question: &DemoQuestion,
    mut answers: Signal<BTreeMap<String, String>>,
) -> Element {
    let code = question.code.clone();
    let current = answers.read().get(&code).cloned().unwrap_or_default();
    let rows = schedule_rows(&current, &question.columns);
    rsx! {
        div { class: "notation-demo__schedule",
            {prompt_copy(question)}
            for (row_index, row) in rows.iter().enumerate() {
                div { class: "notation-demo__row", key: "{question.code}-{row_index}",
                    for column in question.columns.iter() {
                        label { class: "nav-field",
                            span { "{column.label}" }
                            input {
                                class: "nav-control",
                                r#type: schedule_input_type(&column.value_type),
                                value: "{row.get(&column.name).cloned().unwrap_or_default()}",
                                oninput: {
                                    let code = code.clone();
                                    let name = column.name.clone();
                                    let columns = question.columns.clone();
                                    move |event| {
                                        let mut next = schedule_rows(
                                            answers.read().get(&code).map_or("", String::as_str),
                                            &columns,
                                        );
                                        if let Some(row) = next.get_mut(row_index) {
                                            row.insert(name.clone(), event.value());
                                        }
                                        if let Ok(json) = serde_json::to_string(&next) {
                                            answers.write().insert(code.clone(), json);
                                        }
                                    }
                                },
                            }
                        }
                    }
                    if rows.len() > 1 {
                        button {
                            class: "nav-btn nav-btn--secondary",
                            r#type: "button",
                            onclick: {
                                let code = code.clone();
                                let columns = question.columns.clone();
                                move |_| {
                                    let mut next = schedule_rows(
                                        answers.read().get(&code).map_or("", String::as_str),
                                        &columns,
                                    );
                                    if row_index < next.len() {
                                        next.remove(row_index);
                                    }
                                    if let Ok(json) = serde_json::to_string(&next) {
                                        answers.write().insert(code.clone(), json);
                                    }
                                }
                            },
                            "Remove row"
                        }
                    }
                }
            }
            button {
                class: "nav-btn nav-btn--secondary",
                r#type: "button",
                onclick: {
                    let code = code.clone();
                    let columns = question.columns.clone();
                    move |_| {
                        let mut next = schedule_rows(
                            answers.read().get(&code).map_or("", String::as_str),
                            &columns,
                        );
                        next.push(blank_row(&columns));
                        if let Ok(json) = serde_json::to_string(&next) {
                            answers.write().insert(code.clone(), json);
                        }
                    }
                },
                "Add row"
            }
        }
    }
}

fn schedule_input_type(value_type: &str) -> &'static str {
    match value_type {
        "number" => "number",
        "date" => "date",
        _ => "text",
    }
}

fn blank_row(columns: &[DemoColumn]) -> BTreeMap<String, String> {
    columns
        .iter()
        .map(|column| (column.name.clone(), String::new()))
        .collect()
}

fn schedule_rows(answer: &str, columns: &[DemoColumn]) -> Vec<BTreeMap<String, String>> {
    let parsed: Vec<BTreeMap<String, String>> = serde_json::from_str(answer).unwrap_or_default();
    if parsed.is_empty() {
        vec![blank_row(columns)]
    } else {
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_preview_names_fill_dotted_placeholders_and_escape_markup() {
        let questions = vec![DemoQuestion {
            code: "person__client".into(),
            answer_type: "person".into(),
            interactive: true,
            ..DemoQuestion::default()
        }];
        let answers = BTreeMap::from([("person__client".into(), "<Acme & Co>".into())]);
        let rendered =
            render_live_template("Dear {{person__client.name}}", &questions, &answers, None);
        assert_eq!(rendered, "Dear &lt;Acme &amp; Co&gt;");
    }

    /// LAW-466: the preview binds `firm.legal_name` from the same Brand
    /// resolution the PDF render uses, and when nothing resolves the key
    /// stays absent — the token takes its wash, exactly as the PDF body's
    /// unresolvable name does.
    #[test]
    fn firm_legal_name_is_bound_when_a_brand_resolves_and_absent_otherwise() {
        let questions = Vec::new();
        let answers = BTreeMap::new();
        let template = "Sincerely,\n\n{{firm.legal_name}}";
        let filled =
            render_live_template(template, &questions, &answers, Some("Guieb & Shook P.C."));
        assert!(filled.contains("Guieb &amp; Shook P.C."), "{filled}");
        assert!(!filled.contains("{{"), "{filled}");
        let absent = render_live_template(template, &questions, &answers, None);
        assert!(
            absent.contains("notation-live-template__blank"),
            "the token washes when no Brand resolves: {absent}"
        );
        assert!(!absent.contains("Guieb"), "{absent}");
    }

    fn interactive(answer_type: &str, prompt: &str, choices: Vec<(&str, &str)>) -> DemoQuestion {
        DemoQuestion {
            code: format!("{answer_type}__demo"),
            answer_type: answer_type.to_string(),
            prompt: prompt.to_string(),
            choices: choices
                .into_iter()
                .map(|(v, l)| (v.to_string(), l.to_string()))
                .collect(),
            interactive: true,
            ..DemoQuestion::default()
        }
    }

    fn explanation(prompt: &str) -> DemoQuestion {
        DemoQuestion {
            code: "person__client".to_string(),
            answer_type: "person".to_string(),
            prompt: prompt.to_string(),
            choices: Vec::new(),
            interactive: false,
            ..DemoQuestion::default()
        }
    }

    fn render(questions: Vec<DemoQuestion>) -> String {
        let mut dom = VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions,
                template_html: String::new(),
                embed_document: true,
                firm_legal_name: None,
                pdf_action: None,
            },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    /// The demo after its mount effects have run.
    async fn after_mounting(questions: Vec<DemoQuestion>) -> String {
        let mut dom = VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions,
                template_html: "<p>Sample</p>".to_string(),
                embed_document: true,
                firm_legal_name: None,
                pdf_action: None,
            },
        );
        dom.rebuild_in_place();
        for _ in 0..4 {
            if tokio::time::timeout(std::time::Duration::from_millis(50), dom.wait_for_work())
                .await
                .is_err()
            {
                break;
            }
            let _ = dom.render_immediate_to_vec();
        }
        dioxus_ssr::render(&dom)
    }

    /// After mounting, the demo restores from and saves to this page's
    /// storage. A server render has no browser storage, so nothing is
    /// restored and the progress note stays absent.
    #[tokio::test]
    async fn mounting_without_browser_storage_restores_and_saves_nothing() {
        let question = interactive("custom_text", "Describe the matter.", Vec::new());
        let out = after_mounting(vec![question]).await;
        assert!(out.contains("Describe the matter."), "{out}");
        assert!(out.contains("browser storage is unavailable"), "{out}");
    }

    /// A stored snapshot of the same notation comes back at its question,
    /// without answers to questions the notation no longer asks.
    #[tokio::test]
    async fn mounting_restores_this_pages_answers_and_saves_them_again() {
        use crate::notation_preview_storage::SYNTHETIC_PAGE;
        let answers = [("custom_text__demo", "Tansy"), ("retired", "Prine")];
        let stored = PreviewSnapshot {
            template: "<p>Sample</p>".to_string(),
            step: 9,
            answers: answers
                .map(|(code, said)| (code.into(), said.into()))
                .into(),
        };
        SYNTHETIC_PAGE.set(Some(serde_json::to_string(&stored).unwrap()));
        let out = after_mounting(vec![
            interactive("custom_text", "Describe the matter.", Vec::new()),
            interactive("custom_phone", "Best number?", Vec::new()),
        ])
        .await;
        assert!(out.contains("Question 2 of 2"), "{out}");
        assert!(!out.contains("browser storage is unavailable"), "{out}");
        let saved: PreviewSnapshot = serde_json::from_str(&SYNTHETIC_PAGE.take().unwrap()).unwrap();
        assert_eq!(saved.step, 1);
        let kept: Vec<_> = saved.answers.into_iter().collect();
        assert_eq!(
            kept,
            [("custom_text__demo".to_string(), "Tansy".to_string())]
        );
    }

    #[test]
    fn a_notation_with_no_questionnaire_renders_nothing() {
        let out = render(Vec::new());
        assert!(!out.contains("Try answering this"), "{out}");
    }

    #[test]
    fn the_filled_template_is_not_titled_live_document() {
        let questions = vec![interactive("custom_text", "Client name", vec![])];
        let mut dom = VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions,
                template_html: "<p>Hello</p>".to_string(),
                embed_document: true,
                firm_legal_name: None,
                pdf_action: None,
            },
        );
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        assert!(out.contains("Hello"), "{out}");
        assert!(!out.contains("Live document"), "{out}");
    }

    #[test]
    fn the_download_posts_the_answers_to_the_pdf_route() {
        let questions = vec![interactive("custom_text", "Client name", vec![])];
        let mut dom = VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions: questions.clone(),
                template_html: String::new(),
                embed_document: true,
                firm_legal_name: None,
                pdf_action: Some("/notations/mutual-nda/pdf".to_string()),
            },
        );
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        assert!(
            out.contains(r#"method="post" action="/notations/mutual-nda/pdf""#),
            "{out}"
        );
        assert!(out.contains("Download PDF"), "{out}");
        assert!(!render(questions).contains("Download PDF"));
    }

    #[test]
    fn names_the_sample_matter_and_reports_storage_status() {
        let out = render(vec![interactive(
            "custom_text",
            "What's the scope?",
            vec![],
        )]);
        assert!(out.contains(SAMPLE_PROJECT_LABEL), "{out}");
        assert!(out.contains("browser storage is unavailable"), "{out}");
    }

    #[test]
    fn custom_text_renders_a_textarea() {
        let out = render(vec![interactive(
            "custom_text",
            "Describe the scope.",
            vec![],
        )]);
        assert!(out.contains("<textarea"), "{out}");
        assert!(out.contains("Describe the scope."), "{out}");
    }

    #[test]
    fn custom_single_choice_renders_the_templates_own_radio_options() {
        let out = render(vec![interactive(
            "custom_single_choice",
            "Which state's law governs?",
            vec![("nevada", "Nevada"), ("california", "California")],
        )]);
        assert!(out.contains(r#"type="radio""#), "{out}");
        assert!(
            out.contains("Nevada") && out.contains("California"),
            "{out}"
        );
        // ENG-506: cards, not a compact radio list — matching the real
        // walkers' own ENG-504 treatment.
        assert!(out.contains("nav-choice-group"), "{out}");
    }

    #[test]
    fn custom_yes_no_renders_a_two_card_yes_no_choice() {
        let out = render(vec![interactive(
            "custom_yes_no",
            "Do you have counsel?",
            vec![],
        )]);
        assert!(out.contains("nav-choice-group"), "{out}");
        assert!(out.contains(">Yes<") && out.contains(">No<"), "{out}");
    }

    #[test]
    fn the_outline_tables_every_question_behind_a_closed_disclosure() {
        let mut client = explanation("Who is Client?");
        client.role_label = "Client".to_string();
        let out = render(vec![interactive("custom_text", "First?", vec![]), client]);
        assert!(out.contains("Question 1 of 2"), "{out}");
        assert!(out.contains("All 2 questions · 0 answered"), "{out}");
        assert!(
            out.contains("nav-table notation-demo__outline-table"),
            "{out}"
        );
        assert!(out.contains(r#"aria-current="step""#), "{out}");
        // Status reads as an icon whose accessible name says it.
        assert_eq!(
            out.matches("<title>Not answered</title>").count(),
            2,
            "{out}"
        );
        assert!(
            !out.contains("nav-badge"),
            "status is an icon, not a pill: {out}"
        );
        // One tab stop: the current row; arrows move between the rest.
        assert_eq!(out.matches(r#"tabindex="0""#).count(), 1, "{out}");
        assert_eq!(out.matches(r#"tabindex="-1""#).count(), 1, "{out}");
        // A role label stands in for a long prompt, which stays on hover.
        assert!(out.contains(r#"title="Who is Client?""#), "{out}");
        assert!(out.contains(">Client<"), "{out}");
        assert!(out.contains(">First?<"), "no role label falls back: {out}");
        assert!(
            out.contains(r#"aria-label="Go to question 2: Client""#),
            "{out}"
        );
        assert!(
            !out.contains("notation-demo__outline\" open"),
            "the outline starts closed: {out}"
        );
    }

    #[test]
    fn arrow_keys_move_between_outline_rows_and_stop_at_the_ends() {
        assert_eq!(outline_target(&Key::ArrowDown, 0, 3), Some(1));
        assert_eq!(outline_target(&Key::ArrowDown, 2, 3), Some(2));
        assert_eq!(outline_target(&Key::ArrowUp, 0, 3), Some(0));
        assert_eq!(outline_target(&Key::ArrowUp, 2, 3), Some(1));
        assert_eq!(outline_target(&Key::Home, 2, 3), Some(0));
        assert_eq!(outline_target(&Key::End, 0, 3), Some(2));
        assert_eq!(outline_target(&Key::Enter, 1, 3), None);
    }

    #[test]
    fn a_question_counts_as_answered_only_with_a_value() {
        let named = |code: &str| DemoQuestion {
            code: code.to_string(),
            ..DemoQuestion::default()
        };
        let questions = vec![named("a"), named("b"), named("c"), named("d")];
        let answers = BTreeMap::from([
            ("a".to_string(), "Acme".to_string()),
            ("b".to_string(), "   ".to_string()),
            ("c".to_string(), "[]".to_string()),
            (
                "stale".to_string(),
                "kept from an older template".to_string(),
            ),
        ]);
        assert!(is_answered(&questions[0], &answers));
        assert!(!is_answered(&questions[1], &answers));
        assert!(!is_answered(&questions[2], &answers), "an empty schedule");
        assert!(!is_answered(&questions[3], &answers));
        assert_eq!(answered_count(&questions, &answers), 1);
    }

    #[test]
    fn a_record_state_collects_a_local_display_value() {
        let out = render(vec![explanation("This step records the client.")]);
        assert!(out.contains("This step records the client."), "{out}");
        assert!(
            out.contains("<input") && out.contains("type=\"text\""),
            "a preview name control: {out}"
        );
    }

    #[test]
    fn the_progress_indicator_names_the_first_of_several_steps() {
        let out = render(vec![
            interactive("custom_text", "First?", vec![]),
            interactive("custom_text", "Second?", vec![]),
        ]);
        assert!(out.contains(r#"aria-valuenow="1""#), "{out}");
        assert!(out.contains(r#"aria-valuemax="2""#), "{out}");
    }

    #[test]
    fn a_single_step_notation_has_no_back_button_and_names_the_end() {
        let out = render(vec![interactive("custom_text", "Only question?", vec![])]);
        assert!(!out.contains(">Back<"), "{out}");
        assert!(
            out.contains("That is every question this notation asks."),
            "{out}"
        );
    }

    #[test]
    fn no_form_element_or_action_attribute_exists_anywhere_in_the_demo() {
        let out = render(vec![
            interactive("custom_text", "Free text?", vec![]),
            explanation("This step records the client."),
        ]);
        assert!(!out.contains("<form"), "no <form> in the demo: {out}");
        assert!(!out.contains("action="), "no action= in the demo: {out}");
    }

    #[test]
    fn live_template_hides_tokens_escapes_answers_and_evaluates_clauses() {
        let questions = vec![interactive("custom_text", "Client name", vec![])];
        let code = questions[0].code.clone();
        let token = format!("{{{{{code}}}}}");
        let template = ["Hello ", &token, ". {{#if ", &code, "}}Named.{{/if}}"].concat();
        let empty = render_live_template(&template, &questions, &BTreeMap::new(), None);
        assert!(!empty.contains("{{"), "{empty}");
        assert!(!empty.contains("Named."), "{empty}");
        assert!(empty.contains("Client name"), "{empty}");
        let filled = render_live_template(
            &template,
            &questions,
            &BTreeMap::from([(code, "<Acme>".to_string())]),
            None,
        );
        assert!(filled.contains("&lt;Acme&gt;"), "{filled}");
        assert!(filled.contains("Named."), "{filled}");
    }

    #[test]
    fn a_schedule_renders_typed_rows_and_escapes_cells_in_the_document() {
        let mut question = interactive("schedule", "List each license.", vec![]);
        question.columns = vec![
            DemoColumn {
                name: "product".to_string(),
                label: "Product".to_string(),
                value_type: "text".to_string(),
            },
            DemoColumn {
                name: "seats".to_string(),
                label: "Seats".to_string(),
                value_type: "number".to_string(),
            },
        ];
        question.help = "Add one row per item. Each cell is text, a number, or a date.".to_string();
        let out = render(vec![question.clone()]);
        assert!(out.contains("Add row"), "{out}");
        assert!(out.contains(r#"type="number""#), "{out}");
        assert!(out.contains("Add one row per item"), "{out}");
        let template = format!(
            "{{{{#for row in {}}}}}{{{{row.product}}}}{{{{/for}}}}",
            question.code
        );
        let filled = render_live_template(
            &template,
            &[question.clone()],
            &BTreeMap::from([(
                question.code,
                r#"[{"product":"<script>","seats":"2"}]"#.to_string(),
            )]),
            None,
        );
        assert!(filled.contains("&lt;script&gt;"), "{filled}");
        assert!(!filled.contains("<script>"), "{filled}");
    }

    fn mounted(questions: Vec<DemoQuestion>) -> crate::test_events::Mounted {
        crate::test_events::Mounted::new(VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions,
                template_html: String::new(),
                embed_document: true,
                firm_legal_name: None,
                pdf_action: Some("/pdf".to_string()),
            },
        ))
    }

    #[test]
    fn answering_stepping_and_resetting_move_the_questionnaire() {
        let mut page = mounted(vec![
            interactive("custom_text", "Describe the matter.", Vec::new()),
            interactive("custom_yes_no", "Is it urgent?", Vec::new()),
            interactive("custom_phone", "Best number?", Vec::new()),
        ]);
        for row in 0..3 {
            page.mount(row);
        }
        page.keydown(0, Key::Character("a".to_string()));
        let html = page.html();
        assert!(
            html.contains(r#"tabindex="0" title="Describe the matter.""#),
            "{html}"
        );
        page.keydown(0, Key::ArrowDown);
        let html = page.html();
        assert!(
            html.contains(r#"tabindex="0" title="Is it urgent?""#),
            "{html}"
        );

        page.form("input", 0, "Tansy");
        let html = page.html();
        assert!(html.contains("1 answered"), "{html}");
        assert!(
            html.contains(r#"name="custom_text__demo" value="Tansy""#),
            "{html}"
        );

        page.click(1);
        assert!(page.html().contains("Question 2 of 3"));
        page.form("change", 0, "");
        let html = page.html();
        assert!(
            html.contains(r#"name="custom_yes_no__demo" value="true""#),
            "{html}"
        );
        page.click(5);
        assert!(page.html().contains("Question 1 of 3"));
        page.click(4);
        let html = page.html();
        assert!(html.contains("Question 3 of 3"), "{html}");
        assert!(
            html.contains("That is every question this notation asks."),
            "{html}"
        );
        page.click(0);
        let html = page.html();
        assert!(
            html.contains("Question 1 of 3") && html.contains("0 answered"),
            "{html}"
        );
    }

    #[test]
    fn a_typed_answer_counts_the_question_as_answered() {
        let mut page = mounted(vec![interactive(
            "custom_phone",
            "Best number?",
            Vec::new(),
        )]);
        assert!(page.html().contains("0 answered"));
        // A row the page has not placed yet takes the focus mark without the focus.
        page.keydown(0, Key::ArrowDown);
        assert!(page.html().contains(r#"tabindex="0" title="Best number?""#));
        page.form("input", 0, "555-0100");
        let html = page.html();
        assert!(html.contains("1 answered"), "{html}");
        assert!(
            html.contains(r#"name="custom_phone__demo" value="555-0100""#),
            "{html}"
        );
    }

    #[test]
    fn schedule_rows_are_edited_added_and_removed() {
        let mut question = interactive("schedule", "List each license.", vec![]);
        question.columns = vec![
            DemoColumn {
                name: "product".to_string(),
                label: "Product".to_string(),
                value_type: "text".to_string(),
            },
            DemoColumn {
                name: "seats".to_string(),
                label: "Seats".to_string(),
                value_type: "number".to_string(),
            },
        ];
        let mut page = mounted(vec![question]);
        page.form("input", 0, "Widget");
        let html = page.html();
        assert!(
            html.contains(r#"value="Widget""#) && !html.contains("Remove row"),
            "{html}"
        );
        page.click(2);
        assert_eq!(page.html().matches("Remove row").count(), 2);
        page.form("input", 3, "7");
        let html = page.html();
        assert!(
            html.contains(r#"value="7""#) && html.contains(r#"value="Widget""#),
            "{html}"
        );
        page.click(3);
        let html = page.html();
        assert!(
            html.contains(r#"value="7""#) && !html.contains(r#"value="Widget""#),
            "{html}"
        );
        assert!(!html.contains("Remove row"), "{html}");
    }

    #[test]
    fn helpers_cover_choice_labels_schedule_cells_and_unclosed_tokens() {
        let yes = interactive("custom_yes_no", "Counsel?", vec![]);
        let choice = interactive("custom_single_choice", "State?", vec![("nv", "Nevada")]);
        let entity = DemoQuestion {
            code: "entity__firm".into(),
            answer_type: "entity".into(),
            interactive: false,
            ..DemoQuestion::default()
        };
        let answers = BTreeMap::from([
            (yes.code.clone(), "true".into()),
            (choice.code.clone(), "nv".into()),
            (entity.code.clone(), "Acme".into()),
            ("quoted".into(), "say \"hi\"".into()),
        ]);
        let rendered = render_live_template(
            "{{custom_yes_no__demo}} {{custom_single_choice__demo}} {{entity__firm.name}} {{open",
            &[yes.clone(), choice, entity],
            &answers,
            None,
        );
        assert!(rendered.contains("Yes"), "{rendered}");
        assert!(rendered.contains("Nevada"), "{rendered}");
        assert!(rendered.contains("Acme"), "{rendered}");
        assert!(rendered.contains("{{open"), "{rendered}");
        assert_eq!(escape_html("a<'&"), "a&lt;&#39;&amp;");
        let columns = vec![DemoColumn {
            name: "day".into(),
            label: "Day".into(),
            value_type: "date".into(),
        }];
        assert_eq!(schedule_input_type("date"), "date");
        assert_eq!(schedule_input_type("note"), "text");
        assert_eq!(schedule_rows("not-json", &columns).len(), 1);
        assert_eq!(
            schedule_rows(r#"[{"day":"2026-01-02"}]"#, &columns)[0]["day"],
            "2026-01-02"
        );
        let escaped = escaped_schedule_json(r#"[{"day":"<b>","n":1}]"#).expect("schedule json");
        assert!(escaped.contains("&lt;b&gt;"), "{escaped}");
        assert!(escaped_schedule_json("not-json").is_none());
        assert!(!is_answered(&yes, &BTreeMap::new()));
        assert!(is_answered(
            &yes,
            &BTreeMap::from([(yes.code.clone(), "true".into())])
        ));
        assert!(!is_answered(
            &yes,
            &BTreeMap::from([(yes.code.clone(), "   ".into())])
        ));
        assert!(!is_answered(
            &yes,
            &BTreeMap::from([(yes.code.clone(), "[]".into())])
        ));
    }

    #[component]
    fn ErrorHarness(message: String) -> Element {
        questionnaire_error_panel(&message)
    }

    fn page(questions: Vec<DemoQuestion>, embed_document: bool) -> String {
        let mut dom = VirtualDom::new_with_props(
            QuestionnaireDemo,
            QuestionnaireDemoProps {
                questions,
                template_html: "<p>Hidden body</p>".into(),
                embed_document,
                firm_legal_name: None,
                pdf_action: None,
            },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn typed_inputs_a_closed_document_and_a_parse_alert_render() {
        let mut alert = VirtualDom::new_with_props(
            ErrorHarness,
            ErrorHarnessProps {
                message: "missing choice".into(),
            },
        );
        alert.rebuild_in_place();
        let alert = dioxus_ssr::render(&alert);
        assert!(alert.contains("role=\"alert\""), "{alert}");
        assert!(alert.contains("missing choice"), "{alert}");

        let mut currency = interactive("custom_usd", "Fee?", vec![]);
        currency.group = "Money".into();
        let currency = page(vec![currency], false);
        assert!(currency.contains("type=\"number\""), "{currency}");
        assert!(currency.contains("step=\"0.01\""), "{currency}");
        assert!(currency.contains(">Money<"), "{currency}");
        assert!(!currency.contains("Hidden body"), "{currency}");

        let phone = page(vec![interactive("custom_phone", "Phone?", vec![])], true);
        assert!(phone.contains("type=\"tel\""), "{phone}");
        assert!(phone.contains("Hidden body"), "{phone}");

        let when = page(vec![interactive("custom_datetime", "When?", vec![])], false);
        assert!(when.contains("type=\"date\""), "{when}");

        let address = page(
            vec![DemoQuestion {
                code: "address__office".into(),
                answer_type: "address".into(),
                prompt: "Office?".into(),
                interactive: false,
                ..DemoQuestion::default()
            }],
            false,
        );
        assert!(address.contains("Office?"), "{address}");
        assert!(address.contains("<input"), "{address}");

        let explanation = page(
            vec![DemoQuestion {
                code: "custom_text__note".into(),
                answer_type: "custom_text".into(),
                prompt: "Recorded elsewhere.".into(),
                interactive: false,
                ..DemoQuestion::default()
            }],
            false,
        );
        assert!(explanation.contains("Recorded elsewhere."), "{explanation}");
        assert!(!explanation.contains("<textarea"), "{explanation}");

        let schedule = page(
            vec![DemoQuestion {
                code: "schedule__items".into(),
                answer_type: "schedule".into(),
                prompt: "Items?".into(),
                interactive: true,
                columns: vec![DemoColumn {
                    name: "day".into(),
                    label: "Day".into(),
                    value_type: "date".into(),
                }],
                ..DemoQuestion::default()
            }],
            false,
        );
        assert!(schedule.contains("Add row"), "{schedule}");
        assert!(schedule.contains("Day"), "{schedule}");
    }

    #[test]
    fn a_yes_no_answer_reads_as_a_word_and_anything_else_as_written() {
        let question = DemoQuestion {
            code: "custom_yes_no__signed".into(),
            answer_type: "custom_yes_no".into(),
            ..DemoQuestion::default()
        };
        assert_eq!(answer_label(&question, "true"), "Yes");
        assert_eq!(answer_label(&question, "false"), "No");
        assert_eq!(answer_label(&question, "maybe"), "maybe");
    }
}
