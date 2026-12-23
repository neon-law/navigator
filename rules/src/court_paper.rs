//! Court-paper rules `C005`–`C012`: the mechanical shape of a court filing's
//! folder under `documents/`.
//!
//! A Court Paper Folder is one directory directly below a court-paper Matter
//! Folder (`Motions (Work Product)`, `Pleadings (Work Product)`, or
//! `Stipulations (Work Product)`). It holds `Outlines/`, `Drafts/`,
//! `Exhibits/`, and `File-Ready/`, plus loose files such as a memo. The rules
//! read only file names and the text a paper carries, so they make no legal
//! judgment: they find a stray folder, a misnamed file, a second current
//! draft, a non-PDF ready to file, a drafting placeholder, and an exhibit
//! cite that names no exhibit.
//!
//! The rules engine never sees the documents (they are the Git-ignored
//! `documents/` bytes), so, like `C004`, the CLI's document walk applies
//! these and reports the codes. This module holds the text logic.

use chrono::NaiveDate;

/// A Court Paper Folder holds a subfolder other than the four it may.
pub const LAYOUT: &str = "C005";
/// A draft, exhibit set, or File-Ready paper is misnamed.
pub const NAME: &str = "C006";
/// Two versions of one paper sit in `Drafts/`.
pub const ONE_DRAFT: &str = "C007";
/// `File-Ready/` holds a file that is not a PDF.
pub const FILE_READY_PDF: &str = "C008";
/// A File-Ready paper carries a drafting placeholder.
pub const FILE_READY_PLACEHOLDER: &str = "C009";
/// A draft carries a drafting placeholder.
pub const DRAFT_PLACEHOLDER: &str = "C010";
/// A File-Ready exhibit cite names no exhibit or page, or a letter sits in
/// two exhibit sets.
pub const FILE_READY_EXHIBIT: &str = "C011";
/// A draft's exhibit cite names no exhibit or page.
pub const DRAFT_EXHIBIT: &str = "C012";

/// Every court-paper code, in order.
pub const CODES: [&str; 8] = [
    LAYOUT,
    NAME,
    ONE_DRAFT,
    FILE_READY_PDF,
    FILE_READY_PLACEHOLDER,
    DRAFT_PLACEHOLDER,
    FILE_READY_EXHIBIT,
    DRAFT_EXHIBIT,
];

/// The subfolders a Court Paper Folder may hold.
pub const FILING_SUBFOLDERS: [&str; 5] =
    ["Outlines", "Drafts", "Pre-Filing", "Exhibits", "File-Ready"];

/// A draft's name: `YYYY.MM.DD_<kebab-title>-draft-v.N.docx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftName {
    pub title: String,
    pub version: u32,
}

/// The title and version a draft's file name carries, or `None` when it
/// does not follow `YYYY.MM.DD_<kebab-title>-draft-v.N.docx`.
#[must_use]
pub fn draft_name(filename: &str) -> Option<DraftName> {
    let name = dated_name(filename, "docx")?;
    let (title, version) = name.rsplit_once("-draft-v.")?;
    if !is_kebab(title) || version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(DraftName {
        title: title.to_string(),
        version: version.parse().ok()?,
    })
}

/// The exhibit labels an exhibit set's file name declares, or `None` when it
/// does not follow
/// `YYYY.MM.DD_exhibits-<labels>-to-declaration-of-<declarant>.pdf`.
///
/// `<labels>` is hyphenated: `a` is one exhibit, `a-c` (two single letters)
/// is the range A through C, `a-through-f` is a range, and three or more
/// labels (`a-c-e`) or labels joined by `and` are a list.
#[must_use]
pub fn exhibit_set_labels(filename: &str) -> Option<Vec<String>> {
    let name = dated_name(filename, "pdf")?;
    let rest = name
        .strip_prefix("exhibits-")
        .or_else(|| name.strip_prefix("exhibit-"))?;
    let (labels, declarant) = rest.split_once("-to-declaration-of-")?;
    if !is_kebab(declarant) || !is_kebab(labels) {
        return None;
    }
    let tokens: Vec<&str> = labels.split('-').filter(|token| *token != "and").collect();
    if tokens.is_empty()
        || tokens
            .iter()
            .any(|token| *token != "through" && !is_label(token))
    {
        return None;
    }
    let range = match tokens.as_slice() {
        [from, "through", to] => Some((*from, *to)),
        [from, to] if from.len() == 1 && to.len() == 1 => Some((*from, *to)),
        _ => None,
    };
    if let Some((from, to)) = range {
        return label_range(from, to);
    }
    if tokens.contains(&"through") {
        return None;
    }
    Some(
        tokens
            .iter()
            .map(|token| token.to_ascii_uppercase())
            .collect(),
    )
}

/// Whether a File-Ready paper's file name is `YYYY.MM.DD_<kebab-title>.pdf`
/// with no `draft` word and no `-v.N` version.
#[must_use]
pub fn is_file_ready_name(filename: &str) -> bool {
    dated_name(filename, "pdf").is_some_and(|name| {
        is_kebab(name)
            && !name.split('-').any(|word| word == "draft")
            && crate::c004::without_version(name) == name
            && !name.split('-').any(|word| {
                word.len() > 1
                    && word.starts_with('v')
                    && word[1..].bytes().all(|b| b.is_ascii_digit())
            })
    })
}

/// One drafting placeholder found in a paper's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    /// The 1-based line of the extracted text it sits on.
    pub line: usize,
    pub what: String,
}

/// Drafting keywords that open a bracketed note: `[TBD]`, `[Insert date]`.
const NOTE_WORDS: [&str; 12] = [
    "note",
    "todo",
    "tbd",
    "tk",
    "insert",
    "cite",
    "check",
    "confirm",
    "fill",
    "placeholder",
    "draft",
    "xx",
];

/// The drafting placeholders in `text`: an unsigned `/s/ DRAFT`, a
/// `[PROPOSED]` bracket outside an order, a bracketed drafting note, and a
/// run of six or more underscores that is not a case-number or judicial
/// signature line. `is_order` says the paper is a proposed order, whose
/// title keeps `[PROPOSED]` (see the `court-filing-drafts` skill).
#[must_use]
pub fn placeholders(text: &str, is_order: bool) -> Vec<Placeholder> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let mut push = |what: String| {
            found.push(Placeholder {
                line: index + 1,
                what,
            });
        };
        if line.to_ascii_uppercase().contains("/S/ DRAFT") {
            push("an unsigned `/s/ DRAFT` signature".into());
        }
        for bracket in brackets(line) {
            if bracket.eq_ignore_ascii_case("proposed") {
                if !is_order {
                    push("`[PROPOSED]` left as a bracket".into());
                }
            } else if is_drafting_note(bracket) {
                push(format!("the bracketed drafting note `[{bracket}]`"));
            }
        }
        if has_blank(line) && !is_exempt_blank(&lines, index) {
            push("a fill-in blank of six or more underscores".into());
        }
    }
    found
}

/// Whether a Word package's main document part marks text highlighted.
#[must_use]
pub fn has_highlight(document_xml: &str) -> bool {
    document_xml.match_indices("<w:highlight").any(|(at, _)| {
        let tag = &document_xml[at..];
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        !tag.contains("w:val=\"none\"")
    })
}

/// One exhibit cite in a paper: `Ex. A at 2`, `Ex. C-2 to C-4`, `Exhibit F`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExhibitCite {
    pub line: usize,
    pub label: String,
    /// The first and last pin page, when the cite names one.
    pub pages: Option<(u32, u32)>,
}

/// The exhibit cites in `text`. A cite opens with `Ex.`, `Exs.`, `Exhibit`,
/// or `Exhibits` and names an uppercase label of one to three letters; a pin
/// page follows as `at 2`, `at 2-3`, `-2` (`C-2`), or `C-2 to C-4`. Labels
/// joined by `,`, `and`, or `&` after `Exs.` or `Exhibits` are cited each.
#[must_use]
pub fn exhibit_cites(text: &str) -> Vec<ExhibitCite> {
    let mut cites = Vec::new();
    visit_exhibit_cites(text, |cite| cites.push(cite), |_| {});
    cites
}

/// Byte ranges of whole exhibit references, including their opening and pin pages.
#[must_use]
pub fn exhibit_cite_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    visit_exhibit_cites(text, |_| {}, |range| ranges.push(range));
    ranges
}

fn visit_exhibit_cites(
    text: &str,
    mut cite: impl FnMut(ExhibitCite),
    mut span: impl FnMut(std::ops::Range<usize>),
) {
    let mut offset = 0;
    for (index, with_newline) in text.split_inclusive('\n').enumerate() {
        let line = with_newline.trim_end_matches(['\r', '\n']);
        let mut rest = line;
        while let Some((start, plural, after)) = next_cite_opening(rest) {
            let start = offset + line.len() - rest.len() + start;
            let mut cursor = after;
            let mut end = None;
            while let Some((label, tail)) = take_label(cursor) {
                let (pages, tail) = take_pages(&label, tail);
                cite(ExhibitCite {
                    line: index + 1,
                    label,
                    pages,
                });
                end = Some(offset + line.len() - tail.len());
                cursor = tail;
                if !plural {
                    break;
                }
                let joined = [", and ", " and ", ", ", " & "]
                    .iter()
                    .find_map(|joiner| cursor.strip_prefix(joiner));
                match joined {
                    Some(next) => cursor = next,
                    None => break,
                }
            }
            if let Some(end) = end {
                span(start..end);
            }
            rest = cursor;
        }
        offset += with_newline.len();
    }
}

/// The exhibit labels and page counts an exhibit set's pages show: each
/// slip sheet is a page whose only text is `EXHIBIT <label>`, and the
/// exhibit runs to the page before the next slip sheet. Empty when no page
/// reads as a slip sheet.
#[must_use]
pub fn slip_sheet_exhibits(pages: &[String]) -> Vec<(String, u32)> {
    let mut exhibits: Vec<(String, u32)> = Vec::new();
    for page in pages {
        if let Some(label) = slip_sheet_label(page) {
            exhibits.push((label, 0));
        } else if let Some((_, count)) = exhibits.last_mut() {
            *count += 1;
        }
    }
    exhibits
}

fn slip_sheet_label(page: &str) -> Option<String> {
    let words: Vec<&str> = page.split_whitespace().collect();
    match words.as_slice() {
        [exhibit, label] if exhibit.eq_ignore_ascii_case("exhibit") => {
            let label = label.trim_end_matches('.');
            is_label(&label.to_ascii_lowercase()).then(|| label.to_ascii_uppercase())
        }
        _ => None,
    }
}

/// The `<name>` of `YYYY.MM.DD_<name>.<extension>`, when the date parses and
/// the extension matches.
fn dated_name<'a>(filename: &'a str, extension: &str) -> Option<&'a str> {
    let stem = filename.strip_suffix(extension)?.strip_suffix('.')?;
    let (date, name) = stem.split_once('_')?;
    NaiveDate::parse_from_str(date, "%Y.%m.%d").ok()?;
    Some(name)
}

fn is_kebab(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A lowercase exhibit label token: one to three letters.
fn is_label(token: &str) -> bool {
    (1..=3).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// The single-letter labels `from` through `to`, uppercased.
fn label_range(from: &str, to: &str) -> Option<Vec<String>> {
    let ([from], [to]) = (from.as_bytes(), to.as_bytes()) else {
        return None;
    };
    (from <= to).then(|| {
        (*from..=*to)
            .map(|byte| char::from(byte.to_ascii_uppercase()).to_string())
            .collect()
    })
}

/// The text inside each `[...]` on `line`.
fn brackets(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            break;
        };
        found.push(after[..close].trim());
        rest = &after[close + 1..];
    }
    found
}

/// A bracket is a drafting note when it opens with a drafting keyword, or is
/// two or more letters set wholly in capitals (`[DATE]`, `[CLIENT NAME]`).
/// A lowercase alteration (`[t]he`, `[sic]`) and a one-letter one (`[A]ny`)
/// are quotation, not drafting.
fn is_drafting_note(bracket: &str) -> bool {
    let lower = bracket.to_ascii_lowercase();
    let first = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| !word.is_empty())
        .unwrap_or_default();
    let letters = bracket.chars().filter(char::is_ascii_alphabetic).count();
    NOTE_WORDS.contains(&first)
        || bracket.contains("???")
        || (letters >= 2 && !bracket.chars().any(|c| c.is_ascii_lowercase()))
}

fn has_blank(line: &str) -> bool {
    line.split(|c| c != '_').any(|run| run.len() >= 6)
}

/// A case-number line and a judicial officer's signature line are blanks a
/// filed paper keeps: the line, or one of the two after it, names the case
/// number or the judicial officer.
fn is_exempt_blank(lines: &[&str], index: usize) -> bool {
    const MARKERS: [&str; 6] = ["NO.", "CASE", "CAUSE", "JUDGE", "COMMISSIONER", "JUSTICE"];
    lines.iter().skip(index).take(3).any(|line| {
        let upper = line.to_ascii_uppercase();
        MARKERS.iter().any(|marker| upper.contains(marker))
    })
}

/// The next cite opening in `text`: whether it is plural, and the text
/// after it.
fn next_cite_opening(text: &str) -> Option<(usize, bool, &str)> {
    const OPENINGS: [(&str, bool); 6] = [
        ("Exhibits ", true),
        ("Exhibit ", false),
        ("EXHIBITS ", true),
        ("EXHIBIT ", false),
        ("Exs. ", true),
        ("Ex. ", false),
    ];
    OPENINGS
        .iter()
        .filter_map(|(opening, plural)| {
            let mut from = 0;
            while let Some(at) = text[from..].find(opening) {
                let at = from + at;
                let starts_word = text[..at]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric());
                if starts_word {
                    return Some((at, *plural, &text[at + opening.len()..]));
                }
                from = at + opening.len();
            }
            None
        })
        .min_by_key(|(at, _, _)| *at)
}

/// An uppercase label of one to three letters at the start of `text`, ending
/// at a non-alphanumeric character.
fn take_label(text: &str) -> Option<(String, &str)> {
    let length = text.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&length) {
        return None;
    }
    let tail = &text[length..];
    if tail.chars().next().is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some((text[..length].to_string(), tail))
}

/// The pin pages after a label: `-2`, `-2 to C-4`, ` at 2`, ` at 2-3`.
fn take_pages<'a>(label: &str, text: &'a str) -> (Option<(u32, u32)>, &'a str) {
    if let Some((first, tail)) = text.strip_prefix('-').and_then(take_number) {
        let through = format!(" to {label}-");
        let through_dash = format!("-{label}-");
        for joiner in [through.as_str(), through_dash.as_str()] {
            if let Some((last, tail)) = tail.strip_prefix(joiner).and_then(take_number) {
                return (Some((first, last)), tail);
            }
        }
        return (Some((first, first)), tail);
    }
    if let Some((first, tail)) = text.strip_prefix(" at ").and_then(take_number) {
        for joiner in ["-", "–", " to "] {
            if let Some((last, tail)) = tail.strip_prefix(joiner).and_then(take_number) {
                return (Some((first, last)), tail);
            }
        }
        return (Some((first, first)), tail);
    }
    (None, text)
}

fn take_number(text: &str) -> Option<(u32, &str)> {
    let length = text.bytes().take_while(u8::is_ascii_digit).count();
    let number = text[..length].parse().ok()?;
    Some((number, &text[length..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_name_carries_its_title_and_version() {
        assert_eq!(
            draft_name("2026.12.01_motion-to-compel-draft-v.3.docx"),
            Some(DraftName {
                title: "motion-to-compel".into(),
                version: 3
            })
        );
        for refused in [
            "2026.12.01_motion-to-compel.docx",
            "2026.12.01_motion-to-compel-draft-v.3.pdf",
            "2026.12.01_motion-to-compel-draft-v3.docx",
            "2026.12.01_Motion-draft-v.1.docx",
            "motion-to-compel-draft-v.1.docx",
        ] {
            assert_eq!(draft_name(refused), None, "{refused}");
        }
    }

    #[test]
    fn an_exhibit_set_name_declares_its_labels() {
        let labels = exhibit_set_labels;
        assert_eq!(
            labels("2026.12.01_exhibits-a-c-to-declaration-of-sample-declarant.pdf"),
            Some(vec!["A".into(), "B".into(), "C".into()])
        );
        assert_eq!(
            labels("2026.12.01_exhibit-d-to-declaration-of-sample.pdf"),
            Some(vec!["D".into()])
        );
        assert_eq!(
            labels("2026.12.01_exhibits-a-through-d-to-declaration-of-sample.pdf"),
            Some(vec!["A".into(), "B".into(), "C".into(), "D".into()])
        );
        assert_eq!(
            labels("2026.12.01_exhibits-a-c-e-to-declaration-of-sample.pdf"),
            Some(vec!["A".into(), "C".into(), "E".into()])
        );
        assert_eq!(
            labels("2026.12.01_exhibits-aa-and-ab-to-declaration-of-sample.pdf"),
            Some(vec!["AA".into(), "AB".into()])
        );
        for refused in [
            "2026.12.01_exhibits-a-c.pdf",
            "2026.12.01_exhibits-c-a-to-declaration-of-sample.pdf",
            "2026.12.01_exhibits-a-c-to-declaration-of-sample.docx",
            "2026.12.01_declaration-of-sample.pdf",
            "2026.12.01_exhibits-1-2-to-declaration-of-sample.pdf",
        ] {
            assert_eq!(labels(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_file_ready_name_has_no_draft_or_version() {
        assert!(is_file_ready_name("2026.12.01_motion-to-compel.pdf"));
        for refused in [
            "2026.12.01_motion-to-compel-draft.pdf",
            "2026.12.01_motion-to-compel-v.2.pdf",
            "2026.12.01_motion-to-compel-v2.pdf",
            "2026.12.01_motion-to-compel.docx",
            "motion-to-compel.pdf",
        ] {
            assert!(!is_file_ready_name(refused), "{refused}");
        }
    }

    #[test]
    fn placeholders_name_each_drafting_mark() {
        let text = "Respectfully submitted,\n/s/ DRAFT\n[PROPOSED] ORDER\nOn [DATE] the [t]he court [sic] \
                    ruled.\n[Note: confirm cite] and [A]ny party\nDated: ________\n";
        let found = placeholders(text, false);
        let lines: Vec<(usize, &str)> = found.iter().map(|p| (p.line, p.what.as_str())).collect();
        assert_eq!(
            lines,
            vec![
                (2, "an unsigned `/s/ DRAFT` signature"),
                (3, "`[PROPOSED]` left as a bracket"),
                (4, "the bracketed drafting note `[DATE]`"),
                (5, "the bracketed drafting note `[Note: confirm cite]`"),
                (6, "a fill-in blank of six or more underscores"),
            ]
        );
        assert!(placeholders("[PROPOSED] ORDER GRANTING MOTION", true).is_empty());
    }

    #[test]
    fn a_case_number_or_judicial_signature_blank_is_kept() {
        let text = "Case No. __________\n\n______________________\nJUDGE OF THE DISTRICT COURT\n";
        assert!(placeholders(text, true).is_empty());
        assert_eq!(
            placeholders("Signed: ________\n\n\n\nJUDGE", false).len(),
            1
        );
    }

    #[test]
    fn highlight_is_any_color_but_none() {
        assert!(has_highlight(
            r#"<w:r><w:rPr><w:highlight w:val="yellow"/></w:rPr>"#
        ));
        assert!(!has_highlight(
            r#"<w:r><w:rPr><w:highlight w:val="none"/></w:rPr>"#
        ));
        assert!(!has_highlight("<w:r><w:t>plain</w:t></w:r>"));
    }

    #[test]
    fn exhibit_cites_read_each_form() {
        let text = "See Ex. A at 2; Ex. C-2 to C-4; Exhibit F. Ex parte relief.\n\
                    Exs. B, D, and G at 3-5. Exhibit List. Ex. AB-7.";
        let cites: Vec<(String, Option<(u32, u32)>)> = exhibit_cites(text)
            .into_iter()
            .map(|cite| (cite.label, cite.pages))
            .collect();
        assert_eq!(
            cites,
            vec![
                ("A".into(), Some((2, 2))),
                ("C".into(), Some((2, 4))),
                ("F".into(), None),
                ("B".into(), None),
                ("D".into(), None),
                ("G".into(), Some((3, 5))),
                ("AB".into(), Some((7, 7))),
            ]
        );
    }

    #[test]
    fn slip_sheets_count_each_exhibit_s_pages() {
        let pages: Vec<String> = ["Index", "EXHIBIT A", "a1", "a2", "Exhibit B", "b1"]
            .iter()
            .map(|page| (*page).to_string())
            .collect();
        assert_eq!(
            slip_sheet_exhibits(&pages),
            vec![("A".into(), 2), ("B".into(), 1)]
        );
        assert!(slip_sheet_exhibits(&["no slip sheet".into()]).is_empty());
    }
    #[test]
    fn malformed_set_names_unclosed_brackets_and_embedded_openings_are_refused() {
        for refused in [
            "2026.12.01_exhibits-a--b-to-declaration-of-sample.pdf",
            "2026.12.01_exhibits-aa-through-ac-to-declaration-of-sample.pdf",
            "2026.12.01_exhibits-a-through-to-declaration-of-sample.pdf",
        ] {
            assert_eq!(exhibit_set_labels(refused), None, "{refused}");
        }
        assert!(placeholders("Filed on [date of hearing", false).is_empty());
        assert!(exhibit_cites("Reflex. A shows nothing; NoExhibit B either.").is_empty());
        let cites = exhibit_cites("See ReEx. Q then Ex. B at 4.");
        assert_eq!(cites.len(), 1, "{cites:?}");
        assert_eq!(cites[0].label, "B");
    }

    #[test]
    fn an_exhibit_reference_range_starts_at_its_abbreviation() {
        let text = "See Ex. B at 4.";
        let ranges = exhibit_cite_ranges(text);
        assert_eq!(ranges.len(), 1, "{ranges:?}");
        assert!(text[ranges[0].clone()].starts_with("Ex. B"));
    }

    #[test]
    fn a_run_of_four_capitals_is_a_word_and_not_an_exhibit_label() {
        assert!(super::take_label("ABCD at 2").is_none());
        assert!(super::take_label("at 2").is_none());
        assert_eq!(super::take_label("AB at 2").unwrap().0, "AB");
    }
}
