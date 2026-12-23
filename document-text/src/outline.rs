//! The summary and key fields read from text by rule, with no model.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::pages::Page;

/// The most characters a summary holds.
pub const SUMMARY_CHARS: usize = 300;
/// The most values kept per field.
const PER_FIELD: usize = 5;

/// What a lawyer scans an index row for. Values are quoted from the text, so
/// an empty list means the rules found none, not that there is none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyFields {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parties: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instrument_numbers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dates_signed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub amounts: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
}

impl KeyFields {
    /// Trim, drop blanks and repeats, and bound every list, whoever wrote it.
    #[must_use]
    pub fn bounded(mut self) -> Self {
        for field in [
            &mut self.parties,
            &mut self.instrument_numbers,
            &mut self.dates_signed,
            &mut self.amounts,
            &mut self.addresses,
        ] {
            let mut kept: Vec<String> = Vec::new();
            for value in field.drain(..) {
                let value = clip(&value, 120);
                if !value.is_empty() && !kept.contains(&value) && kept.len() < PER_FIELD {
                    kept.push(value);
                }
            }
            *field = kept;
        }
        self
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("invariant: the key-field patterns are valid")
}

const DATE: &str = r"(?:(?:January|February|March|April|May|June|July|August|September|October|November|December)\s+\d{1,2},?\s+\d{4}|\d{1,2}/\d{1,2}/\d{4}|\d{4}-\d{2}-\d{2})";

static AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\$\s?\d{1,3}(?:,\d{3})+(?:\.\d{2})?|\$\s?\d+(?:\.\d{2})?"));
static INSTRUMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:instrument|recording|document|doc\.?|case|policy|account)\s*(?:no\.?|number|#)\s*:?\s*#?\s*([A-Z0-9][A-Z0-9-]*\d[A-Z0-9-]*)",
    )
});
static SIGNED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)\b(?:signed|executed|dated|entered into|effective)\b[^.\n]{{0,40}}?({DATE})"
    ))
});
static PARTIES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i:\bbetween)\s+([A-Z][\w.,&' -]{1,60}?)\s*(?:\([^)]{1,40}\))?,?\s+and\s+([A-Z][\w.&' -]{1,60}?)\s*(?:\(|,|\.|;|\n|$)",
    )
});
static ROLE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?m)\b(?:Grantor|Grantee|Plaintiff|Defendant|Petitioner|Respondent|Landlord|Tenant|Buyer|Seller|Lender|Borrower)s?\s*:\s*([A-Z][^\n;]{1,80})$",
    )
});
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b\d{1,6}\s+(?:[NSEW]\.?\s+)?(?:[A-Z][\w']*\s+){1,4}(?:Street|St|Avenue|Ave|Road|Rd|Boulevard|Blvd|Drive|Dr|Lane|Ln|Court|Ct|Way|Place|Pl|Parkway|Pkwy|Circle|Cir)\b\.?(?:,?\s+(?:[A-Z][a-z]+\s?){1,3},\s+[A-Z]{2}(?:\s+\d{5})?)?",
    )
});

/// The key fields the rules find in `pages`.
#[must_use]
pub fn key_fields(pages: &[Page]) -> KeyFields {
    let mut fields = KeyFields::default();
    for page in pages {
        let text = &page.text;
        let whole = |regex: &Regex| -> Vec<String> {
            regex
                .find_iter(text)
                .map(|found| found.as_str().to_owned())
                .collect()
        };
        let group = |regex: &Regex| -> Vec<String> {
            regex
                .captures_iter(text)
                .flat_map(|found| {
                    found
                        .iter()
                        .skip(1)
                        .flatten()
                        .map(|part| part.as_str().to_owned())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        fields.amounts.extend(whole(&AMOUNT));
        fields.addresses.extend(whole(&ADDRESS));
        fields.instrument_numbers.extend(group(&INSTRUMENT));
        fields.dates_signed.extend(group(&SIGNED));
        fields.parties.extend(group(&PARTIES));
        fields.parties.extend(group(&ROLE));
    }
    fields.bounded()
}

/// The opening words of `pages`, whole sentences where they fit. `None` when
/// there is no text to quote.
#[must_use]
pub fn summary(pages: &[Page]) -> Option<String> {
    let text = &pages
        .iter()
        .find(|page| page.text.chars().any(char::is_alphanumeric))?
        .text;
    let clipped = clip(text, SUMMARY_CHARS);
    let whole = clipped.ends_with('…');
    let sentence = clipped
        .rfind(". ")
        .filter(|end| whole && *end > SUMMARY_CHARS / 3)
        .map(|end| clipped[..=end].to_owned());
    Some(sentence.unwrap_or(clipped))
}

/// `text` on one line, at most `limit` characters, marked where it was cut.
#[must_use]
pub fn clip(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= limit {
        return line;
    }
    let mut cut: String = line.chars().take(limit.saturating_sub(1)).collect();
    if let Some(space) = cut.rfind(' ').filter(|space| *space > limit / 2) {
        cut.truncate(space);
    }
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> Vec<Page> {
        vec![Page {
            number: Some(1),
            text: text.into(),
        }]
    }

    #[test]
    fn key_fields_are_quoted_from_the_text_once_each() {
        let fields = key_fields(&page(
            "This Lease is entered into on March 4, 2026 between Sample Holdings LLC (Landlord) and \
             Example Tenant Inc.\nInstrument No. 2026-000123. Rent is $1,250.00 a month; $1,250.00 is due.\n\
             Premises: 100 Example Street, Sampletown, NV 89000.\nBorrower: Synthetic Borrower\n",
        ));
        assert_eq!(fields.dates_signed, ["March 4, 2026"]);
        assert_eq!(fields.amounts, ["$1,250.00"]);
        assert_eq!(fields.instrument_numbers, ["2026-000123"]);
        assert_eq!(
            fields.addresses,
            ["100 Example Street, Sampletown, NV 89000"]
        );
        assert_eq!(
            fields.parties,
            [
                "Sample Holdings LLC",
                "Example Tenant Inc",
                "Synthetic Borrower"
            ]
        );
        assert_eq!(key_fields(&page("Nothing to see.")), KeyFields::default());
    }

    #[test]
    fn fields_are_bounded_whoever_supplied_them() {
        let fields = KeyFields {
            amounts: (0..20).map(|n| format!(" ${n} ")).collect(),
            parties: vec![String::new(), "A".repeat(500)],
            ..KeyFields::default()
        }
        .bounded();
        assert_eq!(fields.amounts.len(), PER_FIELD);
        assert_eq!(fields.amounts[0], "$0");
        assert!(fields.parties[0].chars().count() <= 120);
        assert_eq!(fields.parties.len(), 1);
    }

    #[test]
    fn a_summary_ends_on_a_sentence_and_never_passes_the_limit() {
        let short = summary(&page("A short\n note.")).unwrap();
        assert_eq!(short, "A short note.");
        let long = summary(&page(&"This sentence repeats itself here. ".repeat(20))).unwrap();
        assert!(long.ends_with('.') && long.chars().count() <= SUMMARY_CHARS);
        let unbroken = summary(&page(&"word ".repeat(200))).unwrap();
        assert!(unbroken.ends_with('…') && unbroken.chars().count() <= SUMMARY_CHARS);
        assert!(summary(&page(" -- ")).is_none());
    }
}
