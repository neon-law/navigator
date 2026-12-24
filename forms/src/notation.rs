//! Pure Notation template evaluation shared by document assembly and the
//! browser's live preview.

use std::collections::BTreeMap;

/// Both halves of a document with leading frontmatter: the raw YAML,
/// and the Markdown body that follows the closing `---`.
///
/// This is the one delimiter implementation in the workspace that
/// callers should reach for. It is shared by authoring and rendering.
///
/// Returns `None` when either marker is absent. An empty frontmatter
/// block (`---` immediately followed by `---`) is `Some(("", body))`,
/// not `None`: the block is present, it just declares nothing.
///
/// Accepts both LF and CRLF. The body slice is returned verbatim and so
/// may retain interior `\r`; a caller that content-addresses or hashes
/// it wants to normalise first, or the same document will hash
/// differently depending on which checkout produced it.
#[must_use]
pub fn split_frontmatter(contents: &str) -> Option<(&str, &str)> {
    let after_open = contents
        .strip_prefix("---\n")
        .or_else(|| contents.strip_prefix("---\r\n"))?;

    // Empty frontmatter: closer immediately follows the opener.
    if let Some(body) = after_open
        .strip_prefix("---\n")
        .or_else(|| after_open.strip_prefix("---\r\n"))
    {
        return Some(("", body));
    }
    if after_open == "---" || after_open == "---\r" {
        return Some(("", ""));
    }

    if let Some((end, delim_len)) = find_closer(after_open) {
        return Some((&after_open[..end], &after_open[end + delim_len..]));
    }

    // Closer at EOF without a trailing newline, so no body follows.
    let frontmatter = after_open
        .strip_suffix("\r\n---")
        .or_else(|| after_open.strip_suffix("\n---"))?;
    Some((frontmatter, ""))
}

/// Byte offset of the closing `---` delimiter line within the text
/// following the opener, paired with that delimiter's own length so the
/// caller can slice the body starting after it.
///
/// Takes the earlier of the two matches so a file with mixed endings
/// closes at the first delimiter rather than the first *LF* delimiter.
/// `"\n---\n"` cannot match inside `"\r\n---\r\n"`, so the two probes
/// never overlap on one delimiter and the earlier offset is always a
/// genuine closer.
fn find_closer(after_open: &str) -> Option<(usize, usize)> {
    const LF: &str = "\n---\n";
    const CRLF: &str = "\r\n---\r\n";
    match (after_open.find(LF), after_open.find(CRLF)) {
        (Some(lf), Some(crlf)) => {
            if lf <= crlf {
                Some((lf, LF.len()))
            } else {
                Some((crlf, CRLF.len()))
            }
        }
        (Some(lf), None) => Some((lf, LF.len())),
        (None, Some(crlf)) => Some((crlf, CRLF.len())),
        (None, None) => None,
    }
}

const FOR_OPEN: &str = "{{#for ";
const FOR_CLOSE: &str = "{{/for}}";
const IF_OPEN: &str = "{{#if ";
const IF_CLOSE: &str = "{{/if}}";
const ELSE_IF_OPEN: &str = "{{else if ";
const ELSE: &str = "{{else}}";

/// The text a declared Signer Box prints when no answer fills it: the
/// marker `word::paper::SIGNER_BOX` the PDF and Word renders draw as an
/// empty rule. The bytes are repeated here because this crate also compiles
/// to the browser bundle and carries no render dependency; `views` pins the
/// copies together.
pub const SIGNER_BOX: &str = "<!-- signer-box -->";

const USD_STATE: &str = "custom_usd__";

#[must_use]
pub fn fill(body: &str, context: &BTreeMap<String, String>) -> String {
    fill_with_display(body, context, context)
}

/// Evaluate `body` against `context`, printing each declared Signer Box in
/// `boxes` that has no answer as [`SIGNER_BOX`]. An answered box prints its
/// answer like any other state. The marker reaches only the display map, so
/// a `{{#if …}}` on a box state still reads the answer, not the rule.
#[must_use]
pub fn fill_signer_boxes<'a>(
    body: &str,
    context: &BTreeMap<String, String>,
    boxes: impl IntoIterator<Item = &'a str>,
) -> String {
    let display = with_signer_boxes(context, boxes);
    fill_with_display(body, context, &display)
}

/// `context` with [`SIGNER_BOX`] under every state in `boxes` that has no
/// answer, or an answer that is only whitespace.
#[must_use]
pub fn with_signer_boxes<'a>(
    context: &BTreeMap<String, String>,
    boxes: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    let mut display = context.clone();
    for state in boxes {
        let answered = display
            .get(state)
            .is_some_and(|answer| !answer.trim().is_empty());
        if !answered {
            display.insert(state.to_string(), SIGNER_BOX.to_string());
        }
    }
    display
}

#[must_use]
pub fn fill_with_display(
    body: &str,
    context: &BTreeMap<String, String>,
    display: &BTreeMap<String, String>,
) -> String {
    fill_with_display_transform(body, context, display, str::to_owned)
}

/// Format inserted answers without changing the values used by conditions and loops.
#[must_use]
pub fn fill_with_display_transform(
    body: &str,
    context: &BTreeMap<String, String>,
    display: &BTreeMap<String, String>,
    format_value: impl Fn(&str) -> String,
) -> String {
    if let Some((yaml, rendered_body)) = split_frontmatter(body) {
        let derived = crate::conditions::values(yaml, context);
        if !derived.is_empty() {
            let mut context = context.clone();
            let mut display = display.clone();
            context.extend(derived.clone());
            display.extend(derived);
            return fill_with_display_transform(rendered_body, &context, &display, format_value);
        }
        return fill_with_display_transform(rendered_body, context, display, format_value);
    }
    let conditional = expand_conditionals(body, context);
    let expanded = expand_loops(&conditional, context, &format_value);
    let mut filled = expanded;
    for (key, value) in display {
        let placeholder = format!("{{{{{key}}}}}");
        let shown = usd_display(key, value).unwrap_or_else(|| value.clone());
        let formatted = format_value(&shown);
        if key.starts_with(USD_STATE) && shown.contains('$') {
            // A body that already writes `$` before the amount keeps one sign.
            filled = filled.replace(&format!("${placeholder}"), &formatted);
        }
        filled = filled.replace(&placeholder, &formatted);
    }
    filled
}

/// A `custom_usd` answer as a document prints it: `$2,000`, or
/// `$1,250.50` when it carries cents. `None` for any other state, and for
/// an answer that is not a plain dollar amount, which prints as written.
#[must_use]
pub fn usd_display(state: &str, answer: &str) -> Option<String> {
    if !state.starts_with(USD_STATE) {
        return None;
    }
    let cleaned: String = answer
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|ch| *ch != ',')
        .collect();
    let (whole, cents) = cleaned.split_once('.').unwrap_or((&cleaned, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || cents.len() > 2 || !digits(whole) || !digits(cents) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let mut grouped = String::from("$");
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if cents.bytes().any(|byte| byte != b'0') {
        grouped.push('.');
        grouped.push_str(cents);
        if cents.len() == 1 {
            grouped.push('0');
        }
    }
    Some(grouped)
}

fn expand_conditionals(body: &str, context: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find(IF_OPEN) {
        let after_open = &rest[start + IF_OPEN.len()..];
        let Some(header_len) = after_open.find("}}") else {
            break;
        };
        let condition = after_open[..header_len].trim();
        let block_start = start + IF_OPEN.len() + header_len + 2;
        let Some((branches, close_end)) = conditional_branches(rest, block_start, condition) else {
            break;
        };
        out.push_str(&rest[..start]);
        if let Some((_, block)) = branches.iter().find(|(condition, _)| {
            condition
                .as_deref()
                .is_none_or(|condition| matches_condition(condition, context))
        }) {
            out.push_str(&expand_conditionals(block, context));
        }
        rest = &rest[close_end..];
    }
    out.push_str(rest);
    out
}

fn matches_condition(condition: &str, context: &BTreeMap<String, String>) -> bool {
    let (key, expected) = condition
        .split_once('=')
        .map_or((condition, None), |(key, value)| {
            (key.trim(), Some(value.trim()))
        });
    let actual = context.get(key).map(String::as_str).unwrap_or_default();
    expected.map_or_else(
        || !actual.is_empty() && !matches!(actual, "false" | "no" | "0"),
        |expected| actual == expected,
    )
}

#[cfg(test)]
#[test]
fn renders_a_named_condition_from_the_full_notation() {
    let source = "---\nconditions: {eligible: {not: custom_yes_no__excluded}}\n---\n{{#if eligible}}Eligible{{else}}Review{{/if}}";
    let answers = BTreeMap::from([("custom_yes_no__excluded".into(), "false".into())]);
    assert_eq!(fill(source, &answers), "Eligible");
    assert_eq!(fill(source, &BTreeMap::new()), "Review");
}

type ConditionalBranch<'a> = (Option<&'a str>, &'a str);

fn conditional_branches<'a>(
    source: &'a str,
    block_start: usize,
    condition: &'a str,
) -> Option<(Vec<ConditionalBranch<'a>>, usize)> {
    let bytes = source.as_bytes();
    let mut branches = Vec::new();
    let mut active_condition = Some(condition);
    let mut branch_start = block_start;
    let mut depth = 1usize;
    let mut index = block_start;
    while index < bytes.len() {
        if bytes[index..].starts_with(IF_OPEN.as_bytes()) {
            depth += 1;
            index += IF_OPEN.len();
        } else if bytes[index..].starts_with(IF_CLOSE.as_bytes()) {
            depth -= 1;
            if depth == 0 {
                branches.push((active_condition, &source[branch_start..index]));
                return Some((branches, index + IF_CLOSE.len()));
            }
            index += IF_CLOSE.len();
        } else if depth == 1 && bytes[index..].starts_with(ELSE_IF_OPEN.as_bytes()) {
            branches.push((active_condition, &source[branch_start..index]));
            let condition_start = index + ELSE_IF_OPEN.len();
            let condition_end = source[condition_start..].find("}}")? + condition_start;
            active_condition = Some(source[condition_start..condition_end].trim());
            branch_start = condition_end + 2;
            index = branch_start;
        } else if depth == 1 && bytes[index..].starts_with(ELSE.as_bytes()) {
            branches.push((active_condition, &source[branch_start..index]));
            active_condition = None;
            branch_start = index + ELSE.len();
            index = branch_start;
        } else {
            index += 1;
        }
    }
    None
}

fn expand_loops(
    body: &str,
    context: &BTreeMap<String, String>,
    format_value: &impl Fn(&str) -> String,
) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find(FOR_OPEN) {
        let after_open = &rest[start + FOR_OPEN.len()..];
        let Some(header_len) = after_open.find("}}") else {
            break;
        };
        let header = after_open[..header_len].trim();
        let block_start = start + FOR_OPEN.len() + header_len + 2;
        let Some(close_rel) = matching_close(&rest[block_start..], FOR_OPEN, FOR_CLOSE) else {
            break;
        };
        let block = &rest[block_start..block_start + close_rel];
        let close_end = block_start + close_rel + FOR_CLOSE.len();
        out.push_str(&rest[..start]);
        if let Some((var, state)) = header.split_once(" in ") {
            out.push_str(&render_loop(
                var.trim(),
                state.trim(),
                block,
                context,
                format_value,
            ));
        }
        rest = &rest[close_end..];
    }
    out.push_str(rest);
    out
}

fn matching_close(source: &str, open: &str, close: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let open = open.as_bytes();
    let close = close.as_bytes();
    let mut depth = 1usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index..].starts_with(open) {
            depth += 1;
            index += open.len();
        } else if bytes[index..].starts_with(close) {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
            index += close.len();
        } else {
            index += 1;
        }
    }
    None
}

fn render_loop(
    var: &str,
    state: &str,
    block: &str,
    context: &BTreeMap<String, String>,
    format_value: &impl Fn(&str) -> String,
) -> String {
    let Some(json) = context.get(state) else {
        return unanswered_loop(var, state, block);
    };
    let Ok(rows) = serde_json::from_str::<Vec<BTreeMap<String, serde_json::Value>>>(json) else {
        return unanswered_loop(var, state, block);
    };
    if rows.is_empty() {
        return unanswered_loop(var, state, block);
    }
    let mut out = String::new();
    for row in &rows {
        let mut piece = block.to_string();
        for (part, value) in row {
            let needle = format!("{{{{{var}.{part}}}}}");
            piece = piece.replace(&needle, &format_value(&json_scalar(value)));
        }
        out.push_str(&expand_loops(&piece, context, format_value));
    }
    out
}

fn unanswered_loop(var: &str, state: &str, block: &str) -> String {
    format!("{{{{#for {var} in {state}}}}}{block}{{{{/for}}}}")
}

fn json_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{fill, fill_signer_boxes, with_signer_boxes, SIGNER_BOX};

    #[test]
    fn the_closing_delimiter_is_found_in_either_line_ending() {
        for (text, closer) in [
            ("a: b\n---\nBody", Some((4, 5))),
            ("a: b\r\n---\r\nBody", Some((4, 7))),
            ("a: b", None),
        ] {
            assert_eq!(super::find_closer(text), closer);
        }
    }

    #[test]
    fn an_unreadable_loop_answer_renders_like_a_missing_one() {
        let body = "{{#for row in schedule__items}}{{row.name}};{{/for}}";
        let filled = |rows: &[(&str, &str)]| fill(body, &ctx(rows));
        assert_eq!(
            filled(&[("schedule__items", r#"[{"name":"One"}]"#)]),
            "One;"
        );
        assert_eq!(filled(&[("schedule__items", "not json")]), filled(&[]));
    }

    #[test]
    fn a_usd_answer_prints_once_as_currency() {
        let body = "Fee {{custom_usd__fee}}; retainer ${{custom_usd__retainer}}; \
                    deposit {{custom_usd__deposit}}; note {{custom_text__note}}.";
        let filled = fill(
            body,
            &ctx(&[
                ("custom_usd__fee", "2000"),
                ("custom_usd__retainer", "$1,250.5"),
                ("custom_usd__deposit", "about 70"),
                ("custom_text__note", "1000"),
            ]),
        );
        assert_eq!(
            filled,
            "Fee $2,000; retainer $1,250.50; deposit about 70; note 1000."
        );
    }

    fn ctx(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// LAW-141: an answered box prints its answer; a signer-completed box
    /// with no answer prints the rule marker; a state that is not a box is
    /// left to the ordinary fill.
    #[test]
    fn an_answered_box_prints_its_answer_and_an_unanswered_one_the_rule() {
        let body = "Shares: {{custom_text__shares}}; initials ({{custom_text__initials_l}}); \
                    fee {{custom_usd__fee}}.";
        let filled = fill_signer_boxes(
            body,
            &ctx(&[
                ("custom_text__shares", "1,000"),
                ("custom_text__initials_l", "  "),
            ]),
            ["custom_text__shares", "custom_text__initials_l"],
        );
        assert_eq!(
            filled,
            format!("Shares: 1,000; initials ({SIGNER_BOX}); fee {{{{custom_usd__fee}}}}.")
        );
    }

    #[test]
    fn a_box_marker_does_not_satisfy_a_conditional_on_its_state() {
        let body = "{{#if custom_text__shares}}Shares: {{custom_text__shares}}{{/if}}end";
        assert_eq!(
            fill_signer_boxes(body, &ctx(&[]), ["custom_text__shares"]),
            "end"
        );
        let display = with_signer_boxes(&ctx(&[("other", "x")]), ["custom_text__shares"]);
        assert_eq!(display["custom_text__shares"], SIGNER_BOX);
        assert_eq!(display["other"], "x");
    }

    #[test]
    fn conditional_branches_select_the_first_matching_body_or_else() {
        let body = "{{#if jurisdiction__law=California}}California terms.{{else if jurisdiction__law=Nevada}}Nevada terms.{{else}}Other law terms.{{/if}}";
        assert_eq!(
            super::fill(body, &ctx(&[("jurisdiction__law", "California")])),
            "California terms."
        );
        assert_eq!(
            super::fill(body, &ctx(&[("jurisdiction__law", "Nevada")])),
            "Nevada terms."
        );
        assert_eq!(
            super::fill(body, &ctx(&[("jurisdiction__law", "Washington")])),
            "Other law terms."
        );
        assert_eq!(super::fill(body, &ctx(&[])), "Other law terms.");
    }

    #[test]
    fn nested_conditional_branches_match_their_own_else_markers() {
        let body = "{{#if outer=yes}}A{{#if inner=yes}}B{{else}}C{{/if}}D{{else}}E{{/if}}";
        assert_eq!(
            super::fill(body, &ctx(&[("outer", "yes"), ("inner", "no")])),
            "ACD"
        );
        assert_eq!(super::fill(body, &ctx(&[("outer", "no")])), "E");
    }

    #[test]
    fn the_marker_is_the_one_the_renders_draw() {
        assert_eq!(SIGNER_BOX, word::paper::SIGNER_BOX);
    }

    #[test]
    fn frontmatter_splits_across_line_endings_and_empty_blocks() {
        use super::split_frontmatter;
        assert_eq!(split_frontmatter("---\n---\nbody"), Some(("", "body")));
        assert_eq!(split_frontmatter("---\n---"), Some(("", "")));
        assert_eq!(split_frontmatter("---\r\n---\r"), Some(("", "")));
        assert_eq!(split_frontmatter("---\na: 1\n---"), Some(("a: 1", "")));
        assert_eq!(split_frontmatter("---\r\na: 1\r\n---"), Some(("a: 1", "")));
        assert_eq!(
            split_frontmatter("---\r\na: 1\r\n---\r\nbody\n---\nmore"),
            Some(("a: 1", "body\n---\nmore"))
        );
        assert_eq!(
            split_frontmatter("---\na: 1\n---\nbody\r\n---\r\n"),
            Some(("a: 1", "body\r\n---\r\n"))
        );
        assert_eq!(split_frontmatter("---\na: 1\nno closer"), None);
        assert_eq!(split_frontmatter("plain"), None);
    }

    #[test]
    fn loops_nest_print_scalars_and_tolerate_unclosed_tags() {
        let rows = r#"[{"name":"Ada","age":30,"active":true,"note":null,"tags":["x"]}]"#;
        let context = ctx(&[("list__people", rows)]);
        assert_eq!(
            fill(
                "{{#for p in list__people}}{{p.name}} {{p.age}} {{p.active}} [{{p.note}}] {{p.tags}}{{#for q in list__people}}/{{q.name}}{{/for}}{{/for}}",
                &context,
            ),
            "Ada 30 true [] [\"x\"]/Ada"
        );
        assert_eq!(
            fill("{{#for p in missing}}x{{/for}}!", &context),
            "{{#for p in missing}}x{{/for}}!"
        );
        assert_eq!(fill("{{#for p list__people}}x{{/for}}!", &context), "!");
        assert_eq!(
            fill(
                "{{#for p in list__people}}{{p.name}}{{/for}}",
                &ctx(&[("list__people", "[]")])
            ),
            "{{#for p in list__people}}{{p.name}}{{/for}}"
        );
        assert_eq!(
            fill("a {{#for p in list__people", &context),
            "a {{#for p in list__people"
        );
        assert_eq!(
            fill("a {{#for p in list__people}}never closed", &context),
            "a {{#for p in list__people}}never closed"
        );
        assert_eq!(fill("a {{#if x", &context), "a {{#if x");
        assert_eq!(fill("a {{#if x}}open", &context), "a {{#if x}}open");
    }

    #[test]
    fn frontmatter_conditions_feed_the_body() {
        let body = "---\nconditions:\n  adult:\n    all_of:\n      - custom_yes_no__grown\n---\n{{#if adult=true}}grown{{else}}minor{{/if}}";
        assert_eq!(
            fill(body, &ctx(&[("custom_yes_no__grown", "yes")])),
            "grown"
        );
        assert_eq!(fill(body, &ctx(&[("custom_yes_no__grown", "no")])), "minor");
        let plain = "---\ntitle: x\n---\nhello {{custom_text__age}}";
        assert_eq!(
            fill(plain, &ctx(&[("custom_text__age", "adult")])),
            "hello adult"
        );
    }
}
