//! The ID Manual matcher: whether a class's identification is an ID Manual
//! entry as written, an entry with its `{...}` fill-in completed, or
//! free-form text.
//!
//! The compiled-in [`extract`] is a small local extract shaped like the
//! USPTO Trademark ID Manual; its ids are local, not USPTO record numbers.

use std::collections::BTreeSet;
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

static EXTRACT: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    serde_yaml::from_str(include_str!("id_manual.yaml"))
        .expect("invariant: the compiled-in ID Manual extract parses; a unit test reads it")
});

/// The compiled-in ID Manual extract.
#[must_use]
pub fn extract() -> &'static [Entry] {
    &EXTRACT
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

/// Classify `identification` in `class` against `manual`.
#[must_use]
pub fn classify(identification: &str, class: u8, manual: &[Entry]) -> IdMatch {
    let text = normalize(identification);
    let in_class = manual.iter().filter(|entry| entry.class == class);
    let mut fill_in = None;
    for entry in in_class {
        let wording = normalize(&entry.text);
        if !wording.contains('{') {
            if wording == text {
                return IdMatch {
                    kind: IdMatchKind::Exact,
                    entry_id: Some(entry.id.clone()),
                };
            }
        } else if fill_in.is_none() && fills(&text, &segments(&wording)) {
            fill_in = Some(entry.id.clone());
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
        .filter(|entry| class.is_none_or(|class| entry.class == class))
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
    fn the_compiled_in_extract_parses_with_unique_ids_in_nice_classes() {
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
}
