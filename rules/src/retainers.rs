//! Versioned Brand retainer terms, pinned by an onboarding Template.
//!
//! A Firm Library keeps its Brands' retainers in [`LIBRARY_FILE`], one entry per
//! revision named `<brand>_<practice>_retainer@<n>`. Each revision carries its
//! effective date, structured fee fields, and the prose that states them. A
//! revision composes as a library Clause of kind `onboarding`, so the compiled
//! snapshot pins it under `clause_sources:` and never resolves the library
//! again: publishing a later revision leaves every composed engagement on the
//! revision it was generated from.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use crate::clauses::LibraryClause;

/// Where a Firm Library keeps its retainer revisions.
pub const LIBRARY_FILE: &str = "retainers/library.yaml";

/// The body slot an onboarding Template places its retainer in.
pub const SLOT: &str = "{{> retainer}}";

const ALIAS: &str = "retainer";
const KIND: &str = "onboarding";
const SUFFIX: &str = "_retainer";
const VARIANT_SEPARATOR: &str = "__";
const OVERRIDE: &str = "override";

/// One scheduled payment of the flat fee.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Installment {
    /// Whole U.S. dollars.
    pub amount_usd: u64,
    /// When it is due, in the client's words: `on signing`, `30 days after signing`.
    pub due: String,
}

/// The structured terms of one retainer revision or variant.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    /// The flat fee in whole U.S. dollars.
    pub flat_fee_usd: u64,
    /// The payment schedule; the amounts add up to the flat fee.
    pub installments: Vec<Installment>,
    /// The work the flat fee covers.
    pub scope: String,
    /// Work the flat fee does not cover.
    #[serde(default)]
    pub exclusions: Vec<String>,
    /// Costs the client pays in addition to the fee.
    #[serde(default)]
    pub cost_pass_throughs: Vec<String>,
    /// When, and how much of, the fee is refunded.
    pub refund: String,
}

/// Changes to a revision's [`Terms`]: a named variant's, or one Notation's
/// recorded override.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Adjustments {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat_fee_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installments: Option<Vec<Installment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_pass_throughs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund: Option<String>,
}

impl Adjustments {
    fn apply(&self, terms: &Terms) -> Terms {
        Terms {
            flat_fee_usd: self.flat_fee_usd.unwrap_or(terms.flat_fee_usd),
            installments: self
                .installments
                .clone()
                .unwrap_or_else(|| terms.installments.clone()),
            scope: self.scope.clone().unwrap_or_else(|| terms.scope.clone()),
            exclusions: self
                .exclusions
                .clone()
                .unwrap_or_else(|| terms.exclusions.clone()),
            cost_pass_throughs: self
                .cost_pass_throughs
                .clone()
                .unwrap_or_else(|| terms.cost_pass_throughs.clone()),
            refund: self.refund.clone().unwrap_or_else(|| terms.refund.clone()),
        }
    }

    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    effective: chrono::NaiveDate,
    #[serde(default)]
    retired_at: Option<chrono::DateTime<chrono::Utc>>,
    flat_fee_usd: u64,
    installments: Vec<Installment>,
    scope: String,
    #[serde(default)]
    exclusions: Vec<String>,
    #[serde(default)]
    cost_pass_throughs: Vec<String>,
    refund: String,
    #[serde(default)]
    variants: BTreeMap<String, Adjustments>,
    body: String,
}

/// One retainer revision, or one named variant of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// `<brand>_<practice>_retainer`.
    pub key: String,
    /// The revision number pinned by Templates.
    pub version: i32,
    /// The named variant, or `None` for the revision's standard terms.
    pub variant: Option<String>,
    /// The first day new engagements may be generated from it.
    pub effective: chrono::NaiveDate,
    /// When it stopped accepting new references.
    pub retired_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The terms after the variant's adjustments.
    pub terms: Terms,
    /// The prose with `{{flat_fee}}`-style fee placeholders.
    pub template: String,
}

impl Revision {
    /// `key@n` for the standard terms, `key__variant@n` for a variant: the
    /// Clause source a compiled snapshot records.
    #[must_use]
    pub fn source(&self) -> String {
        format!("{}@{}", self.clause_code(), self.version)
    }

    fn clause_code(&self) -> String {
        self.variant.as_ref().map_or_else(
            || self.key.clone(),
            |variant| format!("{}{VARIANT_SEPARATOR}{variant}", self.key),
        )
    }

    /// The revision's prose with its fee fields filled in.
    ///
    /// # Errors
    /// Fee terms that do not add up or refund language Rule 1.5(e) forbids.
    pub fn render(&self) -> Result<String, String> {
        render(&self.source(), &self.template, &self.terms)
    }

    /// The revision as a library Clause of kind `onboarding`.
    ///
    /// # Errors
    /// As [`Self::render`].
    pub fn to_clause(&self) -> Result<LibraryClause, String> {
        Ok(LibraryClause {
            retired_at: self.retired_at,
            code: self.clause_code(),
            version: self.version,
            kind: KIND.into(),
            inputs: BTreeMap::new(),
            body: self.render()?,
            heading: None,
            aliases: Vec::new(),
            retainer: Some(Box::new(self.clone())),
        })
    }
}

/// Parse a Firm's retainer library: every revision and every named variant,
/// ordered by key, version, and variant.
///
/// # Errors
/// A malformed entry, key, variant name, fee schedule, or refund language.
pub fn parse_library(source: &str) -> Result<Vec<Revision>, String> {
    if source.trim().is_empty() {
        return Ok(Vec::new());
    }
    let entries = serde_yaml::from_str::<BTreeMap<String, Entry>>(source)
        .map_err(|error| format!("retainer library: {error}"))?;
    let mut revisions = Vec::new();
    for (source, entry) in entries {
        let (key, version) = parse_source(&source)?;
        let standard = Revision {
            key: key.to_string(),
            version,
            variant: None,
            effective: entry.effective,
            retired_at: entry.retired_at,
            terms: Terms {
                flat_fee_usd: entry.flat_fee_usd,
                installments: entry.installments,
                scope: entry.scope,
                exclusions: entry.exclusions,
                cost_pass_throughs: entry.cost_pass_throughs,
                refund: entry.refund,
            },
            template: entry.body,
        };
        standard.render()?;
        for placeholder in ["{{flat_fee}}", "{{refund}}"] {
            if !standard.template.contains(placeholder) {
                return Err(format!("retainer `{source}` body must state {placeholder}"));
            }
        }
        for (name, adjustments) in entry.variants {
            if !is_snake(&name) || name.contains(VARIANT_SEPARATOR) || name == OVERRIDE {
                return Err(format!(
                    "retainer `{source}` variant `{name}` must be lowercase snake_case and not `{OVERRIDE}`"
                ));
            }
            let variant = Revision {
                variant: Some(name),
                terms: adjustments.apply(&standard.terms),
                ..standard.clone()
            };
            variant.render()?;
            revisions.push(variant);
        }
        revisions.push(standard);
    }
    revisions.sort_by(|left, right| {
        (&left.key, left.version, &left.variant).cmp(&(&right.key, right.version, &right.variant))
    });
    Ok(revisions)
}

/// Every revision of a Firm's retainer library as library Clauses, for
/// composition beside the Firm's own Clauses.
///
/// # Errors
/// As [`parse_library`].
pub fn library_clauses(source: &str) -> Result<Vec<LibraryClause>, String> {
    parse_library(source)?
        .iter()
        .map(Revision::to_clause)
        .collect()
}

/// A Firm Library's composition sources: its Clause library
/// (`clauses/library.yaml`) followed by its retainer revisions
/// ([`LIBRARY_FILE`]). Either file may be absent.
///
/// # Errors
/// A malformed Clause or retainer library.
pub fn firm_library(
    clauses: Option<&str>,
    retainers: Option<&str>,
) -> Result<Vec<LibraryClause>, String> {
    let mut library = clauses.map_or_else(|| Ok(Vec::new()), crate::clauses::parse_library)?;
    library.extend(retainers.map_or_else(|| Ok(Vec::new()), library_clauses)?);
    Ok(library)
}

fn is_snake(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn parse_source(source: &str) -> Result<(&str, i32), String> {
    source
        .split_once('@')
        .and_then(|(key, version)| Some((key, version.parse::<i32>().ok()?)))
        .filter(|(key, version)| {
            *version > 0
                && is_snake(key)
                && !key.contains(VARIANT_SEPARATOR)
                && key
                    .strip_suffix(SUFFIX)
                    .is_some_and(|brand_practice| brand_practice.contains('_'))
        })
        .ok_or_else(|| {
            format!("invalid retainer `{source}`; use <brand>_<practice>_retainer@<version>")
        })
}

fn usd(amount: u64) -> String {
    let digits = amount.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("${grouped}")
}

fn bullets(items: &[String]) -> String {
    if items.is_empty() {
        return "- None.".into();
    }
    items
        .iter()
        .map(|item| format!("- {}", item.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render(source: &str, template: &str, terms: &Terms) -> Result<String, String> {
    if terms.installments.is_empty() {
        return Err(format!(
            "retainer `{source}` must schedule the flat fee in at least one installment"
        ));
    }
    let scheduled: u64 = terms.installments.iter().map(|i| i.amount_usd).sum();
    if scheduled != terms.flat_fee_usd {
        return Err(format!(
            "retainer `{source}` installments add up to {} but the flat fee is {}",
            usd(scheduled),
            usd(terms.flat_fee_usd)
        ));
    }
    if terms.scope.trim().is_empty() || terms.refund.trim().is_empty() {
        return Err(format!(
            "retainer `{source}` must state its scope and refund terms"
        ));
    }
    let installments = terms
        .installments
        .iter()
        .map(|installment| format!("{} {}", usd(installment.amount_usd), installment.due.trim()))
        .collect::<Vec<_>>();
    let rendered = template
        .replace("{{flat_fee}}", &usd(terms.flat_fee_usd))
        .replace("{{installments}}", &bullets(&installments))
        .replace("{{scope}}", terms.scope.trim())
        .replace("{{exclusions}}", &bullets(&terms.exclusions))
        .replace(
            "{{cost_pass_throughs}}",
            &bullets(&terms.cost_pass_throughs),
        )
        .replace("{{refund}}", terms.refund.trim());
    check_flat_fee_refund(source, &rendered)?;
    Ok(rendered)
}

/// California Rule of Professional Conduct 1.5(e): a flat fee may be
/// nonrefundable only when the client agrees in writing after being told the
/// fee is nonrefundable and that the client may discharge the lawyer at any
/// time and may be entitled to a refund of all or part of the fee. A retainer
/// that calls its fee nonrefundable must carry that disclosure; one that calls
/// it unconditionally nonrefundable is refused.
fn check_flat_fee_refund(source: &str, prose: &str) -> Result<(), String> {
    let text = prose.to_lowercase().replace(['\n', '\u{2011}'], " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let nonrefundable = ["nonrefundable", "non-refundable", "not refundable"]
        .iter()
        .any(|word| text.contains(word));
    if !nonrefundable {
        return Ok(());
    }
    let unconditional = ["unconditionally", "under no circumstances", "in all events"]
        .iter()
        .any(|word| text.contains(word));
    if unconditional || !(text.contains("discharge") && text.contains("refund of all or part")) {
        return Err(format!(
            "retainer `{source}` calls the flat fee nonrefundable without the California Rule 1.5(e) \
             disclosure: the client may discharge the lawyer at any time and may be entitled to a \
             refund of all or part of the fee"
        ));
    }
    Ok(())
}

/// What one onboarding Template pins, as authored or as compiled.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// `key@n`.
    pub source: String,
    /// A named variant of that revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// One-off terms, recorded with their reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Override>,
}

/// One Notation's recorded departure from a revision's terms.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Override {
    /// Why these terms differ, in the lawyer's words.
    pub reason: String,
    #[serde(flatten)]
    pub terms: Adjustments,
}

impl Pin {
    /// `key@n`, `key@n variant`, or `key@n override`, for reports.
    #[must_use]
    pub fn label(&self) -> String {
        match (&self.variant, &self.overrides) {
            (_, Some(_)) => format!("{} {OVERRIDE}", self.source),
            (Some(variant), None) => format!("{} {variant}", self.source),
            (None, None) => self.source.clone(),
        }
    }
}

fn read_pin(value: &Value) -> Result<Pin, String> {
    match value {
        Value::String(source) => Ok(Pin {
            source: source.clone(),
            ..Pin::default()
        }),
        other => serde_yaml::from_value(other.clone())
            .map_err(|error| format!("invalid `retainer:`: {error}")),
    }
}

/// The retainer an onboarding Template pins: its authored `retainer:` or its
/// compiled `retainer_source:`. `None` when it pins none or the frontmatter
/// is unreadable.
#[must_use]
pub fn pinned(markdown: &str) -> Option<Pin> {
    let (yaml, _) = crate::frontmatter::split(markdown)?;
    let doc: Value = serde_yaml::from_str(yaml).ok()?;
    doc.get("retainer_source")
        .or_else(|| doc.get(ALIAS))
        .and_then(|value| read_pin(value).ok())
}

/// Replace an authored `retainer:` with the Clause reference it composes
/// through, and record the pin as `retainer_source:`. Returns the Clause an
/// override composes from, which the caller adds to the library it selects
/// from. Called by Clause composition before Clauses are selected.
///
/// # Errors
/// An unknown, retired, or malformed pin, an override without a reason, or a
/// Template that also declares a `retainer` Clause.
pub(crate) fn desugar(
    doc: &mut Value,
    library: &[LibraryClause],
) -> Result<Option<LibraryClause>, String> {
    let Some(value) = doc.get(ALIAS).cloned() else {
        return Ok(None);
    };
    let pin = read_pin(&value)?;
    let (key, version) = parse_source(&pin.source)?;
    let code = pin.variant.as_ref().map_or_else(
        || key.to_string(),
        |variant| format!("{key}{VARIANT_SEPARATOR}{variant}"),
    );
    let revision = library
        .iter()
        .find(|clause| clause.code == code && clause.version == version)
        .and_then(|clause| clause.retainer.as_deref())
        .ok_or_else(|| match &pin.variant {
            Some(variant) => format!("unknown retainer variant `{}` `{variant}`", pin.source),
            None => format!(
                "unknown retainer `{}`; publish it in the Firm Library's {LIBRARY_FILE}",
                pin.source
            ),
        })?;
    if revision.retired_at.is_some() {
        return Err(format!(
            "retainer `{}` is retired; re-pin a current revision",
            pin.source
        ));
    }
    let override_clause = match &pin.overrides {
        None => None,
        Some(overrides) if overrides.reason.trim().is_empty() || overrides.terms.is_empty() => {
            return Err(
                "a retainer override must name the terms it changes and its `reason`".into(),
            );
        }
        Some(overrides) => {
            let adjusted = Revision {
                variant: Some(OVERRIDE.into()),
                terms: overrides.terms.apply(&revision.terms),
                ..revision.clone()
            };
            Some(adjusted.to_clause()?)
        }
    };
    let selected = override_clause.as_ref().map_or_else(
        || revision.source(),
        |clause| format!("{}@{}", clause.code, clause.version),
    );
    let root = doc.as_mapping_mut().ok_or("frontmatter must be a map")?;
    root.remove(Value::String(ALIAS.into()));
    let clauses = root
        .entry(Value::String("clauses".into()))
        .or_insert_with(|| Value::Mapping(serde_yaml::Mapping::new()))
        .as_mapping_mut()
        .ok_or("`clauses:` must be a map")?;
    if clauses.contains_key(Value::String(ALIAS.into())) {
        return Err("`retainer` is reserved for the pinned retainer; rename that Clause".into());
    }
    clauses.insert(
        Value::String(ALIAS.into()),
        Value::Mapping(serde_yaml::Mapping::from_iter([(
            "source".into(),
            selected.into(),
        )])),
    );
    root.insert(
        Value::String("retainer_source".into()),
        serde_yaml::to_value(&pin).expect("invariant: a pin is maps of text and numbers"),
    );
    Ok(override_clause)
}

/// The highest active revision of `key` with its effective date.
#[must_use]
pub fn current(library: &[LibraryClause], key: &str) -> Option<(i32, chrono::NaiveDate)> {
    library
        .iter()
        .filter_map(|clause| clause.retainer.as_deref())
        .filter(|revision| {
            revision.key == key && revision.variant.is_none() && revision.retired_at.is_none()
        })
        .map(|revision| (revision.version, revision.effective))
        .max()
}

/// Gate advisories for an unsigned onboarding Template: a newer revision of
/// the retainer it pins, or fee terms written by hand that a retainer in the
/// Firm Library supplies. Executed engagements are the caller's to exempt.
#[must_use]
pub fn advisories(markdown: &str, library: &[LibraryClause]) -> Vec<String> {
    let Some((yaml, body)) = crate::frontmatter::split(markdown) else {
        return Vec::new();
    };
    let Ok(doc) = serde_yaml::from_str::<Value>(yaml) else {
        return Vec::new();
    };
    if doc.get("kind").and_then(Value::as_str) != Some(KIND) || doc.get("retainer_source").is_some()
    {
        return Vec::new();
    }
    let pin = doc.get(ALIAS).and_then(|value| read_pin(value).ok());
    let mut findings = Vec::new();
    if let Some((key, version)) = pin.as_ref().and_then(|pin| parse_source(&pin.source).ok()) {
        if let Some((latest, effective)) =
            current(library, key).filter(|(latest, _)| *latest > version)
        {
            findings.push(format!(
                "a newer revision `{key}@{latest}` (effective {effective}) is available; \
                 `navigator notation retainer repin <draft>` re-pins this unsigned draft"
            ));
        }
    }
    let hand_written = hand_written_fee_line(body);
    match (&pin, hand_written) {
        (Some(pin), Some(line)) => findings.push(format!(
            "the body writes fee terms by hand (`{line}`) that `{}` supplies; keep only `{SLOT}`",
            pin.source
        )),
        (None, Some(line)) => {
            if let Some(example) = library
                .iter()
                .filter_map(|clause| clause.retainer.as_deref())
                .find(|revision| revision.variant.is_none() && revision.retired_at.is_none())
            {
                findings.push(format!(
                    "the body writes fee terms by hand (`{line}`); pin a Brand retainer such as \
                     `retainer: {}` and place `{SLOT}` instead",
                    example.source()
                ));
            }
        }
        _ => {}
    }
    findings
}

/// The first body line that states a fee by hand: a dollar amount, or a
/// heading about fees.
fn hand_written_fee_line(body: &str) -> Option<&str> {
    body.lines().map(str::trim).find(|line| {
        let bytes = line.as_bytes();
        let amount = bytes
            .windows(2)
            .any(|pair| pair[0] == b'$' && pair[1].is_ascii_digit());
        let heading = line.starts_with('#') && line.to_lowercase().contains("fee");
        amount || heading
    })
}

/// Re-pin an unsigned onboarding draft to the current revision of the
/// retainer it pins. `Ok(None)` when it already pins the current revision.
///
/// # Errors
/// A draft that pins no retainer, already composed, or names a key the
/// library does not hold.
pub fn repin(
    markdown: &str,
    library: &[LibraryClause],
) -> Result<Option<(String, String)>, String> {
    let (yaml, _) = crate::frontmatter::split(markdown).ok_or("the draft has no frontmatter")?;
    let doc: Value = serde_yaml::from_str(yaml).map_err(|error| error.to_string())?;
    if doc.get("retainer_source").is_some() {
        return Err("a compiled snapshot is the record of what was sent; re-pin its draft".into());
    }
    let pin = doc
        .get(ALIAS)
        .ok_or("the draft pins no retainer")
        .and_then(|value| read_pin(value).map_err(|_| "the draft's `retainer:` is malformed"))?;
    let (key, version) = parse_source(&pin.source)?;
    let (latest, _) =
        current(library, key).ok_or_else(|| format!("the Firm Library has no `{key}`"))?;
    if latest <= version {
        return Ok(None);
    }
    let to = format!("{key}@{latest}");
    let start = markdown.find(yaml).ok_or("the draft has no frontmatter")?;
    let end = start + yaml.len();
    let edited = yaml.replacen(&pin.source, &to, 1);
    Ok(Some((
        to,
        format!("{}{edited}{}", &markdown[..start], &markdown[end..]),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const SAMPLE: &str = r"
sample_divorce_retainer@1:
  effective: 2026-01-01
  flat_fee_usd: 1500
  installments:
  - amount_usd: 1500
    due: on signing
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  body: |
    ## Fees

    The flat fee is {{flat_fee}}, payable:

    {{installments}}

    It covers {{scope}} It does not cover:

    {{exclusions}}

    {{refund}}
sample_divorce_retainer@2:
  effective: 2026-06-01
  flat_fee_usd: 2500
  installments:
  - amount_usd: 1250
    due: on signing
  - amount_usd: 1250
    due: 30 days after signing
  scope: An uncontested dissolution.
  exclusions:
  - Trial.
  cost_pass_throughs:
  - Court filing fees.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  variants:
    negotiation:
      flat_fee_usd: 1
      installments:
      - amount_usd: 1
        due: on signing
      scope: A limited-scope fee negotiation.
  body: |
    ## Fees

    The flat fee is {{flat_fee}}, payable:

    {{installments}}

    It covers {{scope}} Costs passed through:

    {{cost_pass_throughs}}

    {{refund}}
";

    fn library() -> Vec<LibraryClause> {
        library_clauses(SAMPLE).unwrap()
    }

    fn letter(pin: &str) -> String {
        format!(
            "---\nkind: onboarding\ntitle: Sample\nquestionnaire:\n  BEGIN:\n    _: person__client\n  person__client:\n    _: END\n  END: {{}}\n{pin}---\n\nDear {{{{person__client.name}}}}:\n\n{SLOT}\n"
        )
    }

    #[test]
    fn each_revision_and_variant_renders_its_own_fee_fields() {
        let revisions = parse_library(SAMPLE).unwrap();
        let sources: Vec<_> = revisions.iter().map(Revision::source).collect();
        assert_eq!(
            sources,
            [
                "sample_divorce_retainer@1",
                "sample_divorce_retainer@2",
                "sample_divorce_retainer__negotiation@2"
            ]
        );
        let second = revisions[1].render().unwrap();
        assert!(second.contains("The flat fee is $2,500"));
        assert!(second.contains("- $1,250 30 days after signing"));
        assert!(second.contains("- Court filing fees."));
        assert!(revisions[2]
            .render()
            .unwrap()
            .contains("The flat fee is $1,"));
    }

    #[test]
    fn a_library_refuses_bad_keys_schedules_and_missing_fields() {
        let refused = |source: &str| parse_library(source).unwrap_err();
        assert!(
            refused(&SAMPLE.replace("sample_divorce_retainer@1", "sample@1"))
                .contains("<brand>_<practice>_retainer")
        );
        assert!(
            refused(&SAMPLE.replacen("amount_usd: 1500", "amount_usd: 1400", 1))
                .contains("add up to $1,400")
        );
        assert!(refused(&SAMPLE.replacen("{{flat_fee}}", "a fee", 1)).contains("{{flat_fee}}"));
        assert!(refused(&SAMPLE.replace("negotiation:", "override:")).contains("variant"));
    }

    #[test]
    fn a_flat_fee_is_never_unconditionally_nonrefundable() {
        let with_refund = |refund: &str| {
            SAMPLE.replacen(
                "refund: Any unearned part of the fee is refunded if the engagement ends early.",
                &format!("refund: {refund}"),
                1,
            )
        };
        assert!(
            parse_library(&with_refund("The flat fee is nonrefundable."))
                .unwrap_err()
                .contains("1.5(e)")
        );
        assert!(parse_library(&with_refund(
            "The flat fee is unconditionally nonrefundable, though you may discharge us and \
             may be entitled to a refund of all or part of the fee."
        ))
        .is_err());
        assert!(parse_library(&with_refund(
            "The flat fee is nonrefundable. You may discharge us at any time and may be \
             entitled to a refund of all or part of the fee."
        ))
        .is_ok());
        let variant_override = SAMPLE.replace(
            "      scope: A limited-scope fee negotiation.",
            "      scope: A limited-scope fee negotiation.\n      refund: Not refundable.",
        );
        assert!(parse_library(&variant_override).is_err());
    }

    #[test]
    fn a_pinned_letter_composes_the_revision_and_records_it() {
        let composed = crate::clauses::compile_for_firm(
            &letter("retainer: sample_divorce_retainer@2\n"),
            &library(),
        )
        .unwrap();
        assert!(composed.contains("The flat fee is $2,500"));
        assert!(!composed.contains(SLOT));
        assert_eq!(
            pinned(&composed).unwrap().source,
            "sample_divorce_retainer@2"
        );
        assert_eq!(
            crate::clauses::pinned_sources(&composed),
            ["sample_divorce_retainer@2"]
        );
    }

    #[test]
    fn a_variant_and_an_override_are_recorded_as_such() {
        let variant = crate::clauses::compile_for_firm(
            &letter("retainer:\n  source: sample_divorce_retainer@2\n  variant: negotiation\n"),
            &library(),
        )
        .unwrap();
        assert!(variant.contains("The flat fee is $1,"));
        assert_eq!(
            pinned(&variant).unwrap().label(),
            "sample_divorce_retainer@2 negotiation"
        );

        let overridden = crate::clauses::compile_for_firm(
            &letter(
                "retainer:\n  source: sample_divorce_retainer@1\n  overrides:\n    reason: Agreed reduced fee.\n    flat_fee_usd: 900\n    installments:\n    - amount_usd: 900\n      due: on signing\n",
            ),
            &library(),
        )
        .unwrap();
        assert!(overridden.contains("The flat fee is $900"));
        let pin = pinned(&overridden).unwrap();
        assert_eq!(pin.overrides.unwrap().reason, "Agreed reduced fee.");
        assert_eq!(
            crate::clauses::pinned_sources(&overridden),
            ["sample_divorce_retainer__override@1"]
        );

        let silent = letter(
            "retainer:\n  source: sample_divorce_retainer@1\n  overrides:\n    flat_fee_usd: 900\n",
        );
        assert!(crate::clauses::compile_for_firm(&silent, &library()).is_err());
    }

    #[test]
    fn an_unknown_or_retired_revision_is_refused() {
        assert!(crate::clauses::compile_for_firm(
            &letter("retainer: sample_divorce_retainer@9\n"),
            &library()
        )
        .unwrap_err()
        .contains("unknown retainer"));
        let retired = library_clauses(&SAMPLE.replacen(
            "  effective: 2026-01-01\n",
            "  effective: 2026-01-01\n  retired_at: 2026-06-01T00:00:00Z\n",
            1,
        ))
        .unwrap();
        assert!(crate::clauses::compile_for_firm(
            &letter("retainer: sample_divorce_retainer@1\n"),
            &retired
        )
        .unwrap_err()
        .contains("retired"));
    }

    #[test]
    fn an_unsigned_draft_learns_of_a_newer_revision_and_repins_in_one_step() {
        let draft = letter("retainer: sample_divorce_retainer@1\n");
        let findings = advisories(&draft, &library());
        assert_eq!(findings.len(), 1);
        assert!(findings[0].contains("sample_divorce_retainer@2"));

        let (to, repinned) = repin(&draft, &library()).unwrap().unwrap();
        assert_eq!(to, "sample_divorce_retainer@2");
        assert_eq!(
            pinned(&repinned).unwrap().source,
            "sample_divorce_retainer@2"
        );
        assert!(advisories(&repinned, &library()).is_empty());
        assert_eq!(repin(&repinned, &library()).unwrap(), None);

        let compiled = crate::clauses::compile_for_firm(&draft, &library()).unwrap();
        assert!(advisories(&compiled, &library()).is_empty());
        assert!(repin(&compiled, &library()).is_err());
    }

    #[test]
    fn hand_written_fee_terms_are_flagged_when_a_retainer_supplies_them() {
        let pinned_and_hand_written = letter("retainer: sample_divorce_retainer@2\n")
            .replace(SLOT, &format!("{SLOT}\n\nThe fee is $3,000."));
        assert!(advisories(&pinned_and_hand_written, &library())
            .iter()
            .any(|finding| finding.contains("$3,000")));

        let unpinned = letter("").replace(SLOT, "## Fees\n\nWe charge a flat fee.");
        let findings = advisories(&unpinned, &library());
        assert!(findings[0].contains("retainer: sample_divorce_retainer@"));
        assert!(advisories(&unpinned, &[]).is_empty());
    }

    #[test]
    fn an_empty_library_is_empty_and_malformed_terms_are_refused() {
        assert!(parse_library("  \n").unwrap().is_empty());
        assert!(firm_library(None, None).unwrap().is_empty());
        assert_eq!(firm_library(None, Some(SAMPLE)).unwrap().len(), 3);
        assert!(parse_library("sample_divorce_retainer@1: [")
            .unwrap_err()
            .starts_with("retainer library:"));
        assert!(parse_library(&SAMPLE.replacen(
            "installments:\n  - amount_usd: 1500\n    due: on signing\n",
            "installments: []\n",
            1
        ))
        .unwrap_err()
        .contains("at least one installment"));
        assert!(parse_library(&SAMPLE.replacen(
            "scope: An uncontested dissolution.",
            "scope: \" \"",
            1
        ))
        .unwrap_err()
        .contains("scope and refund"));
        assert!(
            parse_library(&SAMPLE.replace("negotiation:", "Negotiation:"))
                .unwrap_err()
                .contains("snake_case")
        );
    }

    #[test]
    fn a_pin_that_cannot_compose_is_refused_with_its_reason() {
        let refused =
            |pin: &str| crate::clauses::compile_for_firm(&letter(pin), &library()).unwrap_err();
        assert!(
            refused("retainer:\n  source: sample_divorce_retainer@2\n  variant: trial\n")
                .contains("unknown retainer variant")
        );
        assert!(
            refused("retainer:\n  source: sample_divorce_retainer@2\n  bogus: 1\n")
                .contains("invalid `retainer:`")
        );
        assert!(refused(
            "retainer:\n  source: sample_divorce_retainer@1\n  overrides:\n    reason: Agreed.\n"
        )
        .contains("`reason`"));
        assert!(refused(
            "retainer: sample_divorce_retainer@2\nclauses:\n  retainer:\n    source: sample_divorce_retainer@1\n"
        )
        .contains("reserved"));
        assert!(refused("retainer: sample@1\n").contains("<brand>_<practice>_retainer"));
    }

    #[test]
    fn a_draft_without_a_readable_pin_gets_no_advice_and_cannot_repin() {
        let plain = letter("");
        assert_eq!(pinned(&plain), None);
        assert_eq!(pinned("no frontmatter"), None);
        assert!(advisories("no frontmatter", &library()).is_empty());
        assert!(advisories("---\nkind: [\n---\nbody\n", &library()).is_empty());
        assert!(advisories(
            &letter("retainer: sample_divorce_retainer@1\n")
                .replace("kind: onboarding", "kind: letter"),
            &library()
        )
        .is_empty());
        assert_eq!(
            Pin {
                source: "sample_divorce_retainer@1".into(),
                ..Pin::default()
            }
            .label(),
            "sample_divorce_retainer@1"
        );

        let refused = |markdown: &str| repin(markdown, &library()).unwrap_err();
        assert_eq!(refused("no frontmatter"), "the draft has no frontmatter");
        assert!(!refused("---\nkind: [\n---\nbody\n").is_empty());
        assert_eq!(refused(&plain), "the draft pins no retainer");
        assert_eq!(
            refused(&letter("retainer:\n  bogus: 1\n")),
            "the draft's `retainer:` is malformed"
        );
        assert!(refused(&letter("retainer: other_brand_retainer@1\n"))
            .contains("has no `other_brand_retainer`"));
    }

    #[test]
    fn a_pin_label_says_when_its_terms_depart_from_the_revision() {
        let pin = |variant: Option<&str>, reason: Option<&str>| Pin {
            source: "sample_retainer@1".into(),
            variant: variant.map(Into::into),
            overrides: reason.map(|reason| Override {
                reason: reason.into(),
                terms: Adjustments::default(),
            }),
        };
        assert_eq!(pin(None, None).label(), "sample_retainer@1");
        assert_eq!(pin(Some("short"), None).label(), "sample_retainer@1 short");
        assert_eq!(
            pin(Some("short"), Some("Agreed fee")).label(),
            format!("sample_retainer@1 {OVERRIDE}")
        );
    }

    #[test]
    fn an_adjustment_keeps_every_term_it_does_not_name() {
        let terms = parse_library(SAMPLE).unwrap()[0].terms.clone();
        let adjusted = Adjustments {
            scope: Some("A narrower scope.".into()),
            ..Adjustments::default()
        }
        .apply(&terms);
        assert_eq!(adjusted.installments, terms.installments);
        assert_eq!(adjusted.flat_fee_usd, terms.flat_fee_usd);
        assert_eq!(adjusted.scope, "A narrower scope.");
    }
}
