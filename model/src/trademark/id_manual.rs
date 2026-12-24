//! The ID Manual matcher: whether a class's identification is an ID Manual
//! entry as written, an entry with its `{...}` fill-in completed, or
//! free-form text.

use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// One ID Manual entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub class: u8,
    /// The entry's wording; `{...}` marks a fill-in.
    pub text: String,
    pub status: Status,
}

/// The status in the USPTO ID Manual export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum Status {
    #[serde(rename = "A")]
    Added,
    #[serde(rename = "M")]
    Modified,
    #[serde(rename = "X")]
    Example,
    #[serde(rename = "D")]
    Deleted,
}

impl Status {
    /// Published status letter.
    #[must_use]
    pub const fn code(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Example => 'X',
            Self::Deleted => 'D',
        }
    }

    /// The USPTO accepts added, modified and example entries.
    #[must_use]
    pub const fn is_acceptable(self) -> bool {
        !matches!(self, Self::Deleted)
    }
}

/// How an identification reads against the ID Manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdMatchKind {
    /// The identification is an entry's wording as written.
    Exact,
    /// The identification is an entry's wording with each fill-in completed.
    FillIn,
    /// No entry in the class matches.
    FreeForm,
}

/// The classification of one identification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdMatch {
    pub kind: IdMatchKind,
    pub entry_id: Option<String>,
}

/// An ID Manual copy and the date the USPTO published it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manual {
    /// The date of the USPTO export.
    pub version_date: chrono::NaiveDate,
    pub entries: Vec<Entry>,
}

#[cfg(test)]
static EXTRACT: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    serde_yaml::from_str(include_str!("id_manual.yaml"))
        .expect("invariant: the synthetic ID Manual fixture parses; a unit test reads it")
});

/// Synthetic ID Manual entries for matcher and application tests.
#[cfg(test)]
pub(super) fn extract() -> &'static [Entry] {
    &EXTRACT
}

/// Read the USPTO ID Manual export (CSV) into entries.
///
/// Columns are found by header name, case ignored: the entry id (`Term ID`
/// or `ID`), `Class`, and `Description`. An optional `Status` column keeps
/// only active (`A`) entries.
///
/// # Errors
/// A needed column is missing, or a row's class is not a Nice class.
///
/// # Panics
/// Never: rows of any length are read from text in memory.
pub fn parse_export(raw: &str) -> Result<Vec<Entry>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(raw.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .expect("invariant: UTF-8 text in memory has a readable header")
        .iter()
        .map(|header| header.trim().to_lowercase())
        .collect();
    let column = |wanted: &[&str], name: &str| {
        headers
            .iter()
            .position(|header| wanted.contains(&header.as_str()))
            .ok_or_else(|| format!("the export has no `{name}` column"))
    };
    let id = column(&["term id", "id", "record id"], "term id")?;
    let class = column(&["class", "class number"], "class")?;
    let text = column(&["description", "term", "identification"], "description")?;
    let status = column(&["status"], "status")?;
    let mut entries = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.expect("invariant: UTF-8 text in memory has readable rows");
        let field = |at: usize| record.get(at).map_or("", str::trim);
        if matches!(
            field(class),
            "0" | "000" | "A" | "B" | "200" | "00A" | "00B"
        ) {
            continue;
        }
        let number = field(class)
            .parse::<u8>()
            .ok()
            .filter(|number| (1..=45).contains(number))
            .ok_or_else(|| {
                format!(
                    "export row {}: class `{}` is not a Nice class",
                    index + 2,
                    field(class)
                )
            })?;
        let term_id = field(id);
        if !is_term_id(term_id) || field(text).is_empty() {
            return Err(format!(
                "export row {}: invalid Term ID or empty description",
                index + 2
            ));
        }
        let status = match field(status) {
            "A" => Status::Added,
            "M" => Status::Modified,
            "X" => Status::Example,
            "D" => Status::Deleted,
            value => {
                return Err(format!(
                    "export row {}: invalid status `{value}`",
                    index + 2
                ))
            }
        };
        entries.push(Entry {
            id: term_id.to_string(),
            class: number,
            text: field(text).to_string(),
            status,
        });
    }
    Ok(entries)
}

/// Lowercase, collapse whitespace, and drop a trailing period.
fn normalize(text: &str) -> String {
    let joined = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    joined.trim_end_matches('.').trim_end().to_string()
}

/// The fixed segments of an entry's normalized wording, split at each
/// `{...}` fill-in. An entry with no fill-in has one segment.
fn segments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push(rest[..open].to_string());
        rest = rest[open..]
            .find('}')
            .map_or("", |close| &rest[open + close + 1..]);
    }
    out.push(rest.to_string());
    out
}

/// Whether `text` is the fixed `segments` with a non-empty fill between each
/// consecutive pair.
fn fills(text: &str, segments: &[String]) -> bool {
    let [first, middle @ .., last] = segments else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(first.as_str()) else {
        return false;
    };
    for segment in middle {
        let Some(at) = rest
            .find(segment.as_str())
            .filter(|at| !rest[..*at].trim().is_empty())
        else {
            return false;
        };
        rest = &rest[at + segment.len()..];
    }
    rest.strip_suffix(last.as_str())
        .is_some_and(|fill| !fill.trim().is_empty())
}

/// Whether an ID uses the USPTO Term ID format.
fn is_term_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(prefix, number)| {
        prefix.len() == 3
            && number.len() >= 4
            && prefix
                .bytes()
                .chain(number.bytes())
                .all(|byte| byte.is_ascii_digit())
    })
}

fn match_kind(text: &str, entry: &Entry) -> Option<IdMatchKind> {
    let wording = normalize(&entry.text);
    if wording.contains('{') {
        (!text.contains(['{', '}']) && fills(text, &segments(&wording)))
            .then_some(IdMatchKind::FillIn)
    } else {
        (wording == text).then_some(IdMatchKind::Exact)
    }
}

/// Match a referenced Term ID against wording in the same Nice class.
pub(super) fn classify_term(identification: &str, class: u8, entry: &Entry) -> Option<IdMatch> {
    if class != entry.class || !entry.status.is_acceptable() {
        return None;
    }
    match_kind(&normalize(identification), entry).map(|kind| IdMatch {
        kind,
        entry_id: Some(entry.id.clone()),
    })
}

/// Classify `identification` in `class` against acceptable entries in `manual`.
#[must_use]
pub fn classify(identification: &str, class: u8, manual: &[Entry]) -> IdMatch {
    let text = normalize(identification);
    let in_class = manual
        .iter()
        .filter(|entry| entry.class == class && entry.status.is_acceptable());
    let mut fill_in = None;
    for entry in in_class {
        match match_kind(&text, entry) {
            Some(IdMatchKind::Exact) => {
                return IdMatch {
                    kind: IdMatchKind::Exact,
                    entry_id: Some(entry.id.clone()),
                };
            }
            Some(IdMatchKind::FillIn) if fill_in.is_none() => fill_in = Some(entry.id.clone()),
            _ => {}
        }
    }
    match fill_in {
        Some(id) => IdMatch {
            kind: IdMatchKind::FillIn,
            entry_id: Some(id),
        },
        None => IdMatch {
            kind: IdMatchKind::FreeForm,
            entry_id: None,
        },
    }
}

/// The words a search compares: lowercase alphanumeric runs outside the
/// fill-in braces, skipping one- and two-letter connectives.
fn words(text: &str) -> BTreeSet<String> {
    segments(&normalize(text))
        .join(" ")
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.len() > 2)
        .map(str::to_string)
        .collect()
}

/// The entries sharing the most words with `query`, best first, optionally
/// within one class. An entry sharing no word is left out.
#[must_use]
pub fn nearest<'a>(
    query: &str,
    class: Option<u8>,
    manual: &'a [Entry],
    limit: usize,
) -> Vec<&'a Entry> {
    let wanted = words(query);
    let mut scored: Vec<(usize, &Entry)> = manual
        .iter()
        .filter(|entry| {
            entry.status.is_acceptable() && class.is_none_or(|class| entry.class == class)
        })
        .map(|entry| (words(&entry.text).intersection(&wanted).count(), entry))
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.id.cmp(&right.1.id))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{classify, extract, nearest, IdMatchKind};

    #[test]
    fn the_fixture_parses_with_unique_ids_in_nice_classes() {
        let manual = extract();
        assert!(manual.len() >= 5);
        let ids: std::collections::BTreeSet<_> = manual.iter().map(|entry| &entry.id).collect();
        assert_eq!(ids.len(), manual.len());
        assert!(manual.iter().all(|entry| (1..=45).contains(&entry.class)));
    }

    #[test]
    fn wording_as_written_is_an_exact_match_regardless_of_case_and_period() {
        let found = classify("personal wardrobe styling services.", 45, extract());
        assert_eq!(found.kind, IdMatchKind::Exact);
        assert_eq!(found.entry_id.as_deref(), Some("ex-045-0001"));
    }

    #[test]
    fn a_completed_fill_in_matches_its_entry() {
        let found = classify(
            "Downloadable mobile applications for  booking wardrobe styling appointments",
            9,
            extract(),
        );
        assert_eq!(found.kind, IdMatchKind::FillIn);
        assert_eq!(found.entry_id.as_deref(), Some("ex-009-0001"));
    }

    #[test]
    fn an_empty_fill_in_or_the_braces_themselves_are_not_a_match() {
        for text in [
            "Downloadable mobile applications for",
            "Downloadable mobile applications for ",
        ] {
            assert_eq!(classify(text, 9, extract()).kind, IdMatchKind::FreeForm);
        }
    }

    #[test]
    fn an_entry_in_another_class_does_not_match() {
        assert_eq!(
            classify("Rental of clothing", 35, extract()).kind,
            IdMatchKind::FreeForm
        );
    }

    #[test]
    fn exact_wording_wins_over_a_fill_in_in_the_same_class() {
        let found = classify(
            "Online retail store services featuring clothing",
            35,
            extract(),
        );
        assert_eq!(found.kind, IdMatchKind::Exact);
        assert_eq!(found.entry_id.as_deref(), Some("ex-035-0001"));
    }

    #[test]
    fn a_fill_in_between_two_fixed_segments_needs_text_in_each_slot() {
        let manual = vec![super::Entry {
            id: "t-1".into(),
            class: 1,
            text: "Kits of {a} for {b} use".into(),
            status: super::Status::Added,
        }];
        assert_eq!(
            classify("Kits of glue for home use", 1, &manual).kind,
            IdMatchKind::FillIn
        );
        assert_eq!(
            classify("Kits of  for home use", 1, &manual).kind,
            IdMatchKind::FreeForm
        );
    }

    #[test]
    fn a_uspto_export_keeps_deleted_status_without_matching_the_wording() {
        let export = "Term ID,Class,Description,Type,Status,Effective Date\n\
                      009-0001,009,\"Downloadable mobile applications for {specify the function}\",G,A,2024-01-01\n\
                      045-0002,45,Rental of clothing,S,A,2023-05-01\n\
                      045-0003,45,Retired wording,S,D,2020-01-01\n";
        let entries = super::parse_export(export).unwrap();
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["009-0001", "045-0002", "045-0003"]);
        assert_eq!(entries[0].class, 9);
        assert_eq!(entries[2].status, super::Status::Deleted);
        assert_eq!(
            classify("Retired wording", 45, &entries).kind,
            IdMatchKind::FreeForm
        );
        assert!(nearest("Retired wording", Some(45), &entries, 3).is_empty());
        assert_eq!(
            classify("Rental of clothing", 45, &entries)
                .entry_id
                .as_deref(),
            Some("045-0002")
        );
    }

    #[test]
    fn each_status_has_its_published_letter_and_only_deleted_is_refused() {
        use super::Status;
        let letters: Vec<_> = [
            Status::Added,
            Status::Modified,
            Status::Example,
            Status::Deleted,
        ]
        .into_iter()
        .map(|status| (status.code(), status.is_acceptable()))
        .collect();
        assert_eq!(
            letters,
            [('A', true), ('M', true), ('X', true), ('D', false)]
        );
    }

    #[test]
    fn an_export_skips_headings_and_reads_every_status_letter() {
        let export = "ID,Class,Term,Status\n\
                      000-0001,A,Heading row,A\n\
                      001-0001,1,Added wording,A\n\
                      001-0002,1,Modified wording,M\n\
                      001-0003,1,Example wording,X\n";
        let statuses: Vec<_> = super::parse_export(export)
            .unwrap()
            .into_iter()
            .map(|entry| entry.status)
            .collect();
        assert_eq!(
            statuses,
            [
                super::Status::Added,
                super::Status::Modified,
                super::Status::Example
            ]
        );
    }

    #[test]
    fn an_export_row_with_a_bad_id_class_or_status_is_refused() {
        let header = "Term ID,Class,Description,Status\n";
        for (row, expected) in [
            ("001-0001,abc,Wording,A\n", "is not a Nice class"),
            ("1-0001,1,Wording,A\n", "invalid Term ID"),
            ("001-0001,1,,A\n", "empty description"),
            ("001-0001,1,Wording,Z\n", "invalid status `Z`"),
        ] {
            let error = super::parse_export(&format!("{header}{row}")).unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert!(error.starts_with("export row 2"), "{error}");
        }
    }

    #[test]
    fn an_export_without_the_needed_columns_is_refused() {
        let error = super::parse_export("Name,Value\na,b\n").unwrap_err();
        assert!(error.contains("no `term id` column"), "{error}");
        assert!(
            super::parse_export("Term ID,Class,Description,Status\n099-0001,99,y,A\n").is_err()
        );
    }

    #[test]
    fn nearest_ranks_entries_by_shared_words_within_a_class() {
        let found = nearest(
            "wardrobe styling and clothing rental",
            Some(45),
            extract(),
            3,
        );
        let ids: Vec<_> = found.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["ex-045-0001", "ex-045-0002"]);
        assert!(nearest("clothing", Some(9), extract(), 3).is_empty());
        assert!(nearest("clothing", None, extract(), 5).len() >= 2);
    }

    #[test]
    fn a_manual_entry_with_no_slot_is_matched_only_as_written() {
        assert!(!super::fills("glue", &[]));
        assert!(super::fills(
            "Kits of glue",
            &["Kits of ".into(), String::new()]
        ));
    }
}
