//! Notation renderer — fills in a template body with a context map.
//!
//! A template body is plain text with three placeholder grammars, all
//! evaluated by [`fill`] (the shared evaluator this render path and the
//! form-fill path both meet):
//!
//! - **Bare or dotted** — `{{code}}`, `{{type__role}}`, and
//!   `{{type__role.field}}` substitute the context value for that key.
//! - **Conditional** — `{{#if custom_yes_no__approved}} … {{/if}}` includes
//!   a clause only while the answer is truthy. `{{#if state=value}}` matches
//!   one exact answer. `{{else if state=value}}` adds ordered alternatives;
//!   an optional `{{else}}` is the fallback.
//! - **Iterator** — `{{#for x in people__members}} … {{x.name}} … {{/for}}`
//!   walks an aggregate answer (a JSON array stored under the state key) and
//!   renders the inner block once per row, resolving `{{x.part}}` against
//!   that row. A missing or empty aggregate leaves the loop in the filled
//!   text so a preview can highlight it and a final render can refuse it.
//! - **Dotted `row.part`** — inside a loop, `{{x.part}}` reads a field off
//!   the current row (the same `row`/`part` access `forms::resolve_reauthored`
//!   does).
//!
//! Unfilled placeholders are *not* an error; rendering a partly-filled
//! notation is a valid intermediate state. Tests use the "no `{{` left in
//! the output" assertion to detect missing keys.

use std::collections::BTreeMap;

/// Evaluate `body` against `context` — expand `{{#for …}}` iterators over
/// aggregate answers, then substitute every remaining `{{key}}`. The
/// pure string half of [`render_filled_in`], shared so the render path
/// gains the iteration + dotted `row.part` capability of the form-fill path.
#[must_use]
pub fn fill(body: &str, context: &BTreeMap<String, String>) -> String {
    forms::notation::fill(body, context)
}

/// Evaluate conditions against `context` while substituting direct values
/// from `display`. Preview controls use stored choice values for conditions
/// and human-readable choice labels in the document.
#[must_use]
pub fn fill_with_display(
    body: &str,
    context: &BTreeMap<String, String>,
    display: &BTreeMap<String, String>,
) -> String {
    forms::notation::fill_with_display(body, context, display)
}

/// Evaluate `body` against `context`, printing each declared Signer Box in
/// `boxes` that has no answer as the rule marker the PDF and Word renders
/// draw. An answered box prints its answer.
#[must_use]
pub fn fill_signer_boxes<'a>(
    body: &str,
    context: &BTreeMap<String, String>,
    boxes: impl IntoIterator<Item = &'a str>,
) -> String {
    forms::notation::fill_signer_boxes(body, context, boxes)
}

/// Each answer as the document prints it: a choice key resolved to its
/// declared label, then bolded so a reader finds every fact particular to
/// their matter. A multiline answer is Markdown structure (a table, a list)
/// and stays unwrapped so it still parses as blocks.
pub fn display_answers<'a>(
    source: &str,
    answers: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> BTreeMap<String, String> {
    let choices = rules::frontmatter::extract(source)
        .and_then(|fm| model::question_registry::choice_labels_from_yaml(fm).ok())
        .unwrap_or_default();
    answers
        .into_iter()
        .map(|(code, value)| {
            let display = model::question_registry::choice_label(&choices, code, value)
                .or_else(|| forms::notation::usd_display(code, value))
                .unwrap_or_else(|| value.clone());
            let rendered = if display.contains('\n') || is_aggregate_rows(&display) {
                display
            } else {
                pdf::markdown::bold_answer(&display)
            };
            (code.clone(), rendered)
        })
        .collect()
}

/// Render `body` with `context` evaluated into it (bare substitution plus
/// `{{#for …}}` iteration — see [`fill`]). The result is wrapped in an
/// `<article class="notation">` container.
#[must_use]
pub fn render_filled_in(body: &str, context: &BTreeMap<String, String>) -> String {
    render_filled_in_with_display(body, context, context)
}

/// Like [`render_filled_in`], but `{{#if}}` / `{{#for}}` read `context`
/// (stored choice keys) while bare `{{state}}` placeholders read `display`
/// (human labels). The public preview already splits those maps; a matter
/// review that used labels for both dropped every `{{#if state=KEY}}` branch.
#[must_use]
pub fn render_filled_in_with_display(
    body: &str,
    context: &BTreeMap<String, String>,
    display: &BTreeMap<String, String>,
) -> String {
    render_filled_in_with_signers(body, context, display, &BTreeMap::new())
}

/// Render the answered draft and show the stored name at each bound signature.
#[must_use]
pub fn render_filled_in_with_signers(
    body: &str,
    context: &BTreeMap<String, String>,
    display: &BTreeMap<String, String>,
    signer_names: &BTreeMap<String, String>,
) -> String {
    let filled =
        forms::notation::fill_with_display_transform(body, context, display, markdown_answer);
    format!(
        "<article class=\"notation\">{}</article>",
        crate::markdown::render_document_with_signers(&filled, signer_names)
    )
}

/// A schedule or people-list answer is a JSON array of rows. The fill reads
/// that array to expand `{{#for …}}`; wrapping it as a bold Markdown fact
/// would make the loop miss every row.
fn is_aggregate_rows(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.starts_with('[') && serde_json::from_str::<Vec<serde_json::Value>>(trimmed).is_ok()
}

fn markdown_answer(value: &str) -> String {
    use std::fmt::Write;
    // Preserve a URL that can safely occupy a CommonMark autolink.
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b":/.-_~?=&%#@+".contains(&byte))
        && url::Url::parse(value)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
    {
        return value.to_owned();
    }
    let mut escaped = String::new();
    for character in value.chars() {
        if character.is_ascii_punctuation() {
            let _ = write!(escaped, "&#{};", u32::from(character));
        } else if character.is_whitespace() {
            escaped.push(' ');
        } else {
            escaped.push(character);
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::render_filled_in;
    use rules::Rule;
    use std::path::PathBuf;

    #[test]
    fn review_preserves_markdown_structure_and_signing_fields() {
        let source = "# Title\n\n## Section\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n\n> First\n> continued\n>\n> Second\n>\n> Third\n\n1. **Bold**\n2. *Italic*\n\n- [Link](https://example.test)\n\n{{client.signature}} {{firm.initials}} {{firm.date}}";
        let html = render_filled_in(source, &BTreeMap::new());
        for level in 1..=6 {
            assert!(html.contains(&format!("<h{level}>")), "{html}");
        }
        let quote = html
            .split_once("<blockquote>")
            .unwrap()
            .1
            .split_once("</blockquote>")
            .unwrap()
            .0;
        assert_eq!(html.matches("<blockquote>").count(), 1);
        assert_eq!(quote.matches("<p>").count(), 3);
        for expected in [
            "<ol>",
            "<ul>",
            "<strong>",
            "<em>",
            "<a ",
            "Client signature",
            "Firm initials",
            "Firm date",
        ] {
            assert!(html.contains(expected), "{html}");
        }
        assert!(!html.contains("{{"), "{html}");
    }

    #[test]
    fn stored_template_preview_excludes_source_metadata() {
        let source = "---\nkind: onboarding\nquestionnaire:\n  BEGIN: {}\n---\n\nThe law of {{law}} governs.";
        let html = render_filled_in(source, &ctx(&[("law", "Nevada")]));
        assert!(html.contains("The law of Nevada governs."));
        assert!(!html.contains("questionnaire"));
        assert!(!html.contains("onboarding"));
        assert!(!html.contains("---"));
    }

    #[test]
    fn a_usd_answer_displays_as_bold_currency() {
        let answers = ctx(&[("custom_usd__cap", "2000")]);
        let display = super::display_answers("The cap is {{custom_usd__cap}}.", &answers);
        assert_eq!(display["custom_usd__cap"], "**$2,000**");
        let html = super::render_filled_in_with_display(
            "The cap is ${{custom_usd__cap}}.",
            &answers,
            &display,
        );
        assert!(html.contains("The cap is **$2,000**."), "{html}");
    }

    fn ctx(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn substitutes_single_placeholder() {
        let html = render_filled_in("Hello {{client_name}}.", &ctx(&[("client_name", "Libra")]));
        assert!(html.contains("Hello Libra."), "got: {html}");
        assert!(!html.contains("{{"));
    }

    #[test]
    fn renders_nested_conditional_branches_with_the_inner_binding() {
        let body = "{{#if governing_law=California}}CA: {{jurisdiction__court}}{{else if governing_law=Nevada}}{{#if arbitration__required}}Nevada arbitration{{else}}Nevada court{{/if}}{{else}}Other{{/if}}";
        let html = render_filled_in(
            body,
            &ctx(&[
                ("governing_law", "Nevada"),
                ("arbitration__required", "yes"),
                ("jurisdiction__court", "Supreme Court"),
            ]),
        );
        assert!(html.contains("Nevada arbitration"), "got: {html}");
        assert!(!html.contains("Supreme Court"));
        assert!(!html.contains("Other"));
    }

    #[test]
    fn substitutes_a_dotted_placeholder() {
        let filled = super::fill(
            "Client: {{person__client.name}} <{{person__client.email}}>.",
            &ctx(&[
                ("person__client.name", "Libra Prime"),
                ("person__client.email", "libra@example.com"),
            ]),
        );
        assert_eq!(filled, "Client: Libra Prime <libra@example.com>.");
    }

    #[test]
    fn substitutes_multiple_placeholders_across_paragraphs() {
        let body = "\
I, {{client_name}}, hire the firm for {{product_description}}.

The retainer covers the project {{project_name}}.";
        let html = render_filled_in(
            body,
            &ctx(&[
                ("client_name", "Libra"),
                ("product_description", "estate planning"),
                ("project_name", "Estate planning — Libra"),
            ]),
        );
        assert!(html.contains("I, Libra, hire the firm for estate planning."));
        assert!(html.contains("The retainer covers the project Estate planning — Libra."));
        // Two paragraphs → two <p> tags.
        let p_count = html.matches("<p>").count();
        assert_eq!(p_count, 2, "two paragraphs expected, html: {html}");
    }

    #[test]
    fn collapses_intra_paragraph_newlines_into_single_spaces() {
        let body = "I,\n{{client_name}},\nhire the firm.";
        let html = render_filled_in(body, &ctx(&[("client_name", "Libra")]));
        assert!(html.contains("I, Libra, hire the firm."));
    }

    #[test]
    fn leaves_unfilled_placeholders_in_output_for_grep() {
        let html = render_filled_in("Hi {{missing}}.", &ctx(&[]));
        assert!(html.contains("{{missing}}"));
    }

    #[test]
    fn empty_body_renders_empty_article() {
        let html = render_filled_in("", &ctx(&[]));
        assert!(html.contains("<article class=\"notation\">"));
        assert!(!html.contains("<p>"));
    }

    #[test]
    fn wraps_in_notation_article_class() {
        let html = render_filled_in("body", &ctx(&[]));
        assert!(html.contains("<article class=\"notation\">"), "got: {html}");
    }

    #[test]
    fn escapes_filled_template_text() {
        let html = render_filled_in(
            "Hello {{client_name}}.",
            &ctx(&[("client_name", "<Libra & Co.>")]),
        );
        assert!(
            html.contains("Hello &lt;Libra &amp; Co.&gt;."),
            "got: {html}"
        );
    }

    #[test]
    fn a_resolved_portal_url_stays_a_clickable_markdown_autolink() {
        let origin = "https://example.test/app/projects";
        let html = render_filled_in(
            "Sign in at <{{firm.portal_url}}>.",
            &ctx(&[("firm.portal_url", origin)]),
        );
        assert!(html.contains(&format!("<a href=\"{origin}\">{origin}</a>")));
    }

    #[test]
    fn for_loop_iterates_an_aggregate_answer_with_dotted_row_part() {
        let body = "Members: {{#for m in people__members}}{{m.name}} of {{m.city}}; {{/for}}done.";
        let context = ctx(&[(
            "people__members",
            r#"[{"name": "Aries", "city": "Las Vegas"}, {"name": "Libra", "city": "Reno"}]"#,
        )]);
        let filled = super::fill(body, &context);
        assert_eq!(
            filled, "Members: Aries of Las Vegas; Libra of Reno; done.",
            "got: {filled}"
        );
    }

    #[test]
    fn for_loop_over_a_missing_aggregate_keeps_the_empty_loop() {
        let filled = super::fill(
            "[{{#for m in people__members}}{{m.name}}{{/for}}]",
            &ctx(&[]),
        );
        assert_eq!(filled, "[{{#for m in people__members}}{{m.name}}{{/for}}]");
    }

    #[test]
    fn display_answers_keeps_schedule_rows_as_json_the_loop_can_read() {
        let answers = ctx(&[("schedule__items", r#"[{"label":"Alpha"},{"label":"Beta"}]"#)]);
        let display = super::display_answers(
            "{{#for row in schedule__items}}{{row.label}}{{/for}}",
            &answers,
        );
        assert_eq!(
            display["schedule__items"],
            r#"[{"label":"Alpha"},{"label":"Beta"}]"#
        );
        let filled = super::fill(
            "{{#for row in schedule__items}}- {{row.label}}.{{/for}}",
            &display,
        );
        assert_eq!(filled, "- Alpha.- Beta.");
    }

    #[test]
    fn nested_for_loops_match_balanced_closes() {
        // The inner `{{/for}}` must not terminate the outer loop.
        let body =
            "{{#for g in groups}}[{{g.title}}: {{#for m in groups}}{{m.title}} {{/for}}]{{/for}}";
        let context = ctx(&[("groups", r#"[{"title": "A"}, {"title": "B"}]"#)]);
        let filled = super::fill(body, &context);
        assert_eq!(filled, "[A: A B ][B: A B ]", "got: {filled}");
    }

    #[test]
    fn for_loop_body_with_non_ascii_does_not_panic() {
        // A loop body carrying non-ASCII bytes (em-dash, curly quote,
        // accented letter — routine in legal copy) once panicked the
        // byte-at-a-time close scan mid-codepoint. It must render.
        let body = "{{#for m in people__members}}— {{m.name}} “résumé” … {{/for}}";
        let context = ctx(&[(
            "people__members",
            r#"[{"name": "Aríes"}, {"name": "Libra"}]"#,
        )]);
        let filled = super::fill(body, &context);
        assert_eq!(filled, "— Aríes “résumé” … — Libra “résumé” … ");
    }

    #[test]
    fn nested_for_loops_with_non_ascii_match_balanced_closes() {
        // The mid-codepoint hazard also has to stay safe when a non-ASCII
        // byte sits between a nested open and the balancing close.
        let body = "{{#for g in groups}}«{{#for m in groups}}{{m.title}}·{{/for}}»{{/for}}";
        let context = ctx(&[("groups", r#"[{"title": "Á"}, {"title": "B"}]"#)]);
        let filled = super::fill(body, &context);
        assert_eq!(filled, "«Á·B·»«Á·B·»", "got: {filled}");
    }

    #[test]
    fn bare_and_loop_placeholders_compose() {
        let body = "{{title}}: {{#for m in people__members}}{{m.name}} {{/for}}";
        let context = ctx(&[
            ("title", "Roster"),
            ("people__members", r#"[{"name": "Aries"}]"#),
        ]);
        assert_eq!(super::fill(body, &context), "Roster: Aries ");
    }

    #[test]
    fn assembled_html_matches_conditions_on_keys_and_prints_labels() {
        let body = "{{#if custom_single_choice__law=NV}}\n\n### A. Nevada provisions\n\n{{custom_single_choice__law}}\n\n{{/if}}";
        let keys = ctx(&[("custom_single_choice__law", "NV")]);
        let labels = ctx(&[("custom_single_choice__law", "Nevada")]);
        let html = super::render_filled_in_with_display(body, &keys, &labels);
        assert!(
            html.contains("Nevada provisions") && html.contains("Nevada"),
            "got: {html}"
        );
        let labels_only = super::render_filled_in(body, &labels);
        assert!(
            !labels_only.contains("Nevada provisions"),
            "labels in the condition map must not satisfy a key equality: {labels_only}"
        );
    }

    #[test]
    fn conditional_clauses_follow_truthy_and_exact_answers() {
        let body = "{{#if custom_yes_no__approved}}Approved.{{/if}}{{#if custom_single_choice__law=nevada}} Nevada.{{/if}}";
        assert_eq!(super::fill(body, &ctx(&[])), "");
        assert_eq!(
            super::fill(
                body,
                &ctx(&[
                    ("custom_yes_no__approved", "true"),
                    ("custom_single_choice__law", "nevada"),
                ]),
            ),
            "Approved. Nevada."
        );
        assert_eq!(
            super::fill(
                body,
                &ctx(&[
                    ("custom_yes_no__approved", "false"),
                    ("custom_single_choice__law", "california"),
                ]),
            ),
            ""
        );
    }

    #[test]
    fn nested_conditionals_match_balanced_closes() {
        let body = "{{#if outer}}A{{#if inner}}B{{/if}}C{{/if}}";
        assert_eq!(
            super::fill(body, &ctx(&[("outer", "yes"), ("inner", "yes")])),
            "ABC"
        );
        assert_eq!(super::fill(body, &ctx(&[("outer", "yes")])), "AC");
    }

    /// LAW-141: the fill, the final-document scan, and the renders agree on
    /// the one marker a Signer Box prints, so a rule can never be read as a
    /// forgotten blank by one of them and drawn by another.
    #[test]
    fn the_signer_box_marker_is_one_string_across_fill_scan_and_render() {
        assert_eq!(forms::notation::SIGNER_BOX, word::paper::SIGNER_BOX);
        assert_eq!(rules::final_document::SIGNER_BOX, word::paper::SIGNER_BOX);
        assert!(word::paper::is_signer_box(
            rules::final_document::SIGNER_BOX
        ));
        let filled = super::fill_signer_boxes(
            "Shares: {{custom_text__shares}}",
            &ctx(&[]),
            ["custom_text__shares"],
        );
        assert!(rules::final_document::scan(&filled).is_empty());
    }

    #[test]
    fn n115_valid_body_uses_the_shared_evaluator() {
        let body = "Client: {{person__client.name}}\n\
Members:\n{{#for m in people__members}}- {{m.name}} from {{m.city}}\n{{/for}}";
        let source = rules::SourceFile {
            path: PathBuf::from("test.md"),
            contents: format!(
                "---\nquestionnaire:\n  BEGIN:\n    _: person__client\n  \
person__client:\n    _: people__members\n  people__members:\n    _: END\n  END: {{}}\n---\n\n{body}\n"
            ),
        };
        assert!(
            rules::F115PathResolution.lint(&source).is_empty(),
            "fixture must be accepted by N115"
        );

        let filled = super::fill(
            body,
            &ctx(&[
                ("person__client.name", "Libra Prime"),
                (
                    "people__members",
                    r#"[{"name":"Aries","city":"Las Vegas"},{"name":"Virgo","city":"Reno"}]"#,
                ),
            ]),
        );

        assert!(filled.contains("Client: Libra Prime"));
        assert!(filled.contains("- Aries from Las Vegas"));
        assert!(filled.contains("- Virgo from Reno"));
        assert!(
            !filled.contains("{{"),
            "all N115-valid data grammar should render: {filled}"
        );
    }
}
