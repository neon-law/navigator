//! `N122` — every questionnaire state a notation declares must be read by
//! its body.
//!
//! [`crate::F115PathResolution`] and [`crate::F120BodyStateGrounding`] walk
//! the body and ask whether each placeholder has a state behind it. This
//! rule walks the other way: it takes each declared state and asks whether
//! anything renders it. Both directions describe one contract — a
//! questionnaire exists to fill a document — and only together do they hold
//! it. A template can lose its `{{person__client.name}}` in a rewrite and
//! keep `person__client` in the state machine: the respondent is still
//! asked who the client is, and the answer reaches nothing. That is an
//! error rather than a warning, because a tree held at zero errors is the
//! only place a real finding stays visible.
//!
//! What counts as a read, mirroring the grammars the two body rules ground:
//!
//! - **A bare token** — `{{custom_text__scope}}` substitutes the whole
//!   answer.
//! - **A dotted path** — `{{person__client.name}}` reads a field off the
//!   answer, and so does `.email`; either one reads `person__client`.
//! - **An iterator source** — `{{#for m in people__members}}` walks the
//!   aggregate, so the iterand is read. The loop variable is a binding, not
//!   a state, and is never treated as one.
//! - **A conditional source** — `{{#if custom_yes_no__approved}}` and each
//!   `{{else if state=value}}` read the answer that decides which branch
//!   renders.
//! - **A signature block** — `{{client.signature}}` is `N107`'s grammar and
//!   renders from the signer's person state, which `N115` requires to be
//!   `person__client`. The block is that state's reader; without this, the
//!   two rules would contradict each other on the same template.
//!
//! `BEGIN` and `END` are the chain's endpoints, not questions, and are
//! exempt. Render context that no questionnaire declares — `{{custom_clauses}}`,
//! a project or product token — fills no state, so it is not a read; this
//! rule only ever names states the frontmatter itself declares, so context
//! cannot be mistaken for one in either direction.
//!
//! **A form notation is exempt.** `output: form` (equivalently, a `form:`
//! key — `N109` binds the two) says the answers fill a named `AcroForm`'s
//! fields, and the body beside them is an intake summary rather than the
//! document. The field map, rather than the body, defines those reads, so
//! this rule leaves them to the form validator:
//! `templates/notations/forms/united_states/federal/uscis/us__naturalization.md`
//! asks a good-moral-character question that reaches a lawyer, not the
//! summary, and it is not a defect.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::{frontmatter, line_byte_range, Rule, SourceFile, Violation};

/// Signature field types — `N107`'s domain, mirrored from
/// [`crate::f115`]. A dotted path whose first field is one of these is a
/// signature block, and it renders from the signer's `person__<role>`
/// state.
const SIGNATURE_FIELDS: &[&str] = &["signature", "initials", "date"];

pub struct F122QuestionnaireStateIsRead;

impl F122QuestionnaireStateIsRead {
    pub const CODE: &'static str = "N122";
}

#[derive(Debug, Deserialize)]
struct FrontmatterShape {
    #[serde(default)]
    questionnaire: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    form: Option<String>,
}

/// One `{{ … }}` token's inner trimmed text, in body order.
fn tokens(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("{{") {
        let Some(end_rel) = rest[start + 2..].find("}}") else {
            break;
        };
        let end = start + 2 + end_rel;
        out.push(rest[start + 2..end].trim().to_string());
        rest = &rest[end + 2..];
    }
    out
}

/// Every questionnaire state the body renders.
fn states_read(body: &str) -> BTreeSet<String> {
    let mut read = BTreeSet::new();
    for token in tokens(body) {
        if let Some(rest) = token.strip_prefix("#for ") {
            if let Some((_, state)) = rest.split_once(" in ") {
                read.insert(state.trim().to_string());
            }
            continue;
        }
        if let Some(rest) = token.strip_prefix("#if ") {
            let state = rest.split_once('=').map_or(rest, |(state, _)| state).trim();
            read.insert(
                state
                    .split_once('.')
                    .map_or(state, |(head, _)| head)
                    .to_string(),
            );
            continue;
        }
        if let Some(rest) = token.strip_prefix("else if ") {
            let state = rest.split_once('=').map_or(rest, |(state, _)| state).trim();
            read.insert(
                state
                    .split_once('.')
                    .map_or(state, |(head, _)| head)
                    .to_string(),
            );
            continue;
        }
        if matches!(token.as_str(), "/for" | "/if" | "else") {
            continue;
        }
        let Some((head, tail)) = token.split_once('.') else {
            read.insert(token);
            continue;
        };
        let (head, field) = (head.trim(), tail.split('.').next().unwrap_or(tail));
        if SIGNATURE_FIELDS.contains(&field) {
            read.insert(format!("person__{head}"));
        }
        read.insert(head.to_string());
    }
    read
}

/// The 1-based line on which `state` is declared inside the
/// `questionnaire:` block, so the diagnostic points at the question rather
/// than at the file's first line.
fn declaration_line(contents: &str, state: &str) -> usize {
    let mut inside = false;
    for (index, line) in contents.lines().enumerate() {
        if line.trim_end() == "questionnaire:" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        if !line.trim().is_empty() && !line.starts_with(char::is_whitespace) {
            break;
        }
        if line.trim_start().starts_with(&format!("{state}:")) {
            return index + 1;
        }
    }
    1
}

impl Rule for F122QuestionnaireStateIsRead {
    fn code(&self) -> &'static str {
        Self::CODE
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        let Some(fm) = frontmatter::extract(&file.contents) else {
            return Vec::new();
        };
        let Ok(parsed) = crate::questionnaire::deserialize_frontmatter::<FrontmatterShape>(fm)
        else {
            return Vec::new();
        };
        if parsed.output.as_deref() == Some("form") || parsed.form.is_some() {
            return Vec::new();
        }
        let Some(questionnaire) = parsed.questionnaire else {
            return Vec::new();
        };

        let compiled =
            crate::clauses::compile(&file.contents).unwrap_or_else(|_| file.contents.clone());
        // Only the composed body carries render placeholders.
        let body = crate::frontmatter::split(&compiled).map_or(compiled.as_str(), |(_, body)| body);
        let mut read = states_read(body);
        for transitions in questionnaire.values() {
            for key in transitions.keys() {
                if key != "_" {
                    read.insert(key.clone());
                }
            }
        }
        if let Err(message) = crate::conditions::validate_reads(fm, &questionnaire, &mut read) {
            return vec![Violation {
                code: Self::CODE,
                path: file.path.clone(),
                line: 1,
                range: line_byte_range(&file.contents, 1),
                message,
            }];
        }
        if let Ok(signers) = crate::f107::signer_set(&compiled) {
            for signer in signers.signers {
                if !matches!(signer.role.as_str(), "client" | "firm") {
                    for binding in [signer.name, signer.email].into_iter().flatten() {
                        if let Some((state, _, _)) = crate::f107::people_signer_binding(&binding) {
                            read.insert(state.to_owned());
                        }
                    }
                }
            }
        }

        questionnaire
            .keys()
            .filter(|state| state.as_str() != "BEGIN" && state.as_str() != "END")
            .filter(|state| !read.contains(state.as_str()))
            .map(|state| {
                let line = declaration_line(&file.contents, state);
                Violation {
                    code: Self::CODE,
                    path: file.path.clone(),
                    line,
                    range: line_byte_range(&file.contents, line),
                    message: format!(
                        "Questionnaire state `{state}` is never read by the body — no \
                         `{{{{{state}}}}}`, `{{{{{state}.<field>}}}}`, or `{{{{#for … in {state}}}}}` \
                         renders it, so the respondent is asked a question whose answer reaches \
                         no document"
                    ),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::F122QuestionnaireStateIsRead;
    use crate::{Rule, SourceFile};
    use std::path::PathBuf;

    fn file(contents: &str) -> SourceFile {
        SourceFile {
            path: PathBuf::from("test.md"),
            contents: contents.to_string(),
        }
    }

    fn tmpl(states: &str, body: &str) -> String {
        format!("---\ntitle: T\nquestionnaire:\n{states}---\n\n{body}\n")
    }

    const CLIENT_CHAIN: &str =
        "  BEGIN:\n    _: person__client\n  person__client:\n    _: END\n  END: {}\n";

    #[test]
    fn flags_a_declared_state_the_body_never_reads() {
        let source = tmpl(CLIENT_CHAIN, "The letter says nothing about anyone.");
        let violations = F122QuestionnaireStateIsRead.lint(&file(&source));
        assert!(
            violations
                .iter()
                .any(|v| v.code == "N122" && v.message.contains("person__client")),
            "an unread state must fail N122; got {violations:?}"
        );
    }

    #[test]
    fn a_bare_token_counts_as_a_read() {
        let source = tmpl(CLIENT_CHAIN, "Signed by {{person__client}}.");
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "{:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn a_dotted_field_counts_as_a_read() {
        let source = tmpl(CLIENT_CHAIN, "Attn: {{person__client.name}}.");
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "{:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn an_iterator_source_counts_as_a_read() {
        let source = tmpl(
            "  BEGIN:\n    _: people__members\n  people__members:\n    _: END\n  END: {}\n",
            "{{#for m in people__members}}{{m.name}}\n{{/for}}",
        );
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "{:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn a_questionnaire_route_counts_as_a_condition_read() {
        let source = "---\ntitle: T\nconditions:\n  elements_met:\n    all_of: [custom_yes_no__first, custom_yes_no__second]\nquestionnaire:\n  BEGIN:\n    _: custom_yes_no__first\n  custom_yes_no__first:\n    _: custom_yes_no__second\n  custom_yes_no__second:\n    elements_met: END\n    _: END\n  END: {}\n---\n\n{{custom_yes_no__first}} {{custom_yes_no__second}}\n";
        let violations = F122QuestionnaireStateIsRead.lint(&file(source));
        assert!(
            violations.is_empty(),
            "a condition used as a questionnaire route is read: {violations:?}"
        );
    }

    #[test]
    fn a_conditional_source_counts_as_a_read() {
        let source = tmpl(
            "  BEGIN:\n    _: custom_yes_no__approved\n  custom_yes_no__approved:\n    _: END\n  END: {}\n",
            "{{#if custom_yes_no__approved}}Approved.{{/if}}",
        );
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "{:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn else_if_sources_count_as_reads_and_else_markers_are_not_placeholders() {
        let states = "  BEGIN:\n    _: jurisdiction__law\n  jurisdiction__law:\n    _: custom_text__terms\n  custom_text__terms:\n    _: END\n  END: {}\n";
        let body = "{{#if jurisdiction__law=California}}California{{else if jurisdiction__law=Nevada}}{{custom_text__terms}}{{else}}Other{{/if}}";
        assert!(F122QuestionnaireStateIsRead
            .lint(&file(&tmpl(states, body)))
            .is_empty());
    }

    #[test]
    fn a_signature_block_reads_its_backing_person_state() {
        let source = tmpl(
            CLIENT_CHAIN,
            "Sign here: {{client.signature}} {{client.date}}",
        );
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "a signer's person state is read by its signature block; got {:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn begin_and_end_are_exempt() {
        let source = tmpl(CLIENT_CHAIN, "Attn: {{person__client.name}}.");
        let violations = F122QuestionnaireStateIsRead.lint(&file(&source));
        assert!(
            !violations
                .iter()
                .any(|v| v.message.contains("BEGIN") || v.message.contains("END")),
            "BEGIN and END are not questions; got {violations:?}"
        );
    }

    #[test]
    fn a_form_notation_is_exempt_because_its_answers_fill_an_acroform() {
        let source = format!(
            "---\ntitle: T\noutput: form\nform: us__naturalization\nquestionnaire:\n{CLIENT_CHAIN}---\n\nIntake summary.\n"
        );
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(&source)).is_empty(),
            "a form notation's questionnaire feeds the field map, not the body; got {:?}",
            F122QuestionnaireStateIsRead.lint(&file(&source))
        );
    }

    #[test]
    fn a_context_token_is_not_mistaken_for_a_state_read() {
        let source = tmpl(CLIENT_CHAIN, "{{custom_clauses}} {{project.name}}");
        let violations = F122QuestionnaireStateIsRead.lint(&file(&source));
        assert!(
            violations
                .iter()
                .any(|v| v.message.contains("person__client")),
            "render context fills no questionnaire state; got {violations:?}"
        );
    }

    #[test]
    fn the_violation_points_at_the_declaration_line() {
        let source = tmpl(CLIENT_CHAIN, "Nothing read here.");
        let violations = F122QuestionnaireStateIsRead.lint(&file(&source));
        let declared = source
            .lines()
            .position(|l| l.trim_end() == "  person__client:")
            .expect("the state is declared")
            + 1;
        assert_eq!(violations[0].line, declared, "{violations:?}");
    }

    #[test]
    fn no_frontmatter_means_no_violation() {
        assert!(F122QuestionnaireStateIsRead
            .lint(&file("Just a body line.\n"))
            .is_empty());
    }

    #[test]
    fn no_questionnaire_means_no_violation() {
        assert!(F122QuestionnaireStateIsRead
            .lint(&file("---\ntitle: T\n---\n\nBody.\n"))
            .is_empty());
    }

    #[test]
    fn the_shipped_onboarding_letter_reads_every_state_it_asks() {
        let body = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
        assert!(
            F122QuestionnaireStateIsRead.lint(&file(body)).is_empty(),
            "{:?}",
            F122QuestionnaireStateIsRead.lint(&file(body))
        );
    }
    #[test]
    fn a_form_notation_is_not_held_to_body_reads() {
        let source = "---\ntitle: T\noutput: form\nquestionnaire:\n  BEGIN:\n    _: person__client\n  person__client:\n    _: END\n  END: {}\n---\n\nNo placeholders.\n";
        assert!(F122QuestionnaireStateIsRead.lint(&file(source)).is_empty());
    }

    #[test]
    fn a_declared_condition_the_body_never_reads_is_flagged_on_line_one() {
        let source = "---\ntitle: T\nconditions:\n  ready:\n    all_of: [custom_yes_no__first]\nquestionnaire:\n  BEGIN:\n    _: custom_yes_no__first\n  custom_yes_no__first:\n    _: END\n  END: {}\n---\n\n{{custom_yes_no__first}} and an unclosed {{token\n";
        let violations = F122QuestionnaireStateIsRead.lint(&file(source));
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].line, 1);
        assert!(
            violations[0].message.contains("`ready` is never read"),
            "{}",
            violations[0].message
        );
    }

    #[test]
    fn a_state_whose_key_cannot_be_located_is_reported_on_line_one() {
        let source = "---\nquestionnaire:\n  BEGIN:\n    _: \"person__client\"\n  \"person__client\":\n    _: END\n  END: {}\ntitle: T\n---\n\nNothing here.\n";
        let violations = F122QuestionnaireStateIsRead.lint(&file(source));
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].line, 1, "{violations:?}");
        assert_eq!(F122QuestionnaireStateIsRead.code(), "N122");
    }
}
