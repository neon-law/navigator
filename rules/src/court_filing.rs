//! The searchable facts a court-filing Agent Skill declares, and the
//! closed vocabularies a Deadline's or Task's filing record shares with it.
//!
//! A court file (`courts/<court>-efiling.md` and its siblings inside the
//! `court-filing` workspace skill) carries an Agent Skills `metadata:` map so an agent or a lawyer
//! can find every court on one vendor, one e-filing system, or one county
//! without reading 200 cards:
//!
//! ```yaml
//! metadata:
//!   kind: court-filing
//!   jurisdiction: WA
//!   county: Clark
//!   court: Clark County Superior Court
//!   efiling-system: serv-u
//!   vendor: solarwinds
//!   efiling-mandatory: optional
//!   pleading-paper: washington_superior
//! ```
//!
//! Values are strings, as the Agent Skills specification requires of
//! `metadata`. `S107` holds each value to the lists below. How to open an
//! account on each system lives in the `efiling-systems` Agent Skill.

use serde_yaml::{Mapping, Value};

/// `metadata.kind` for one court, or one family of courts that file alike.
pub const KIND_COURT: &str = "court-filing";
/// `metadata.kind` for shared, statewide, or agency filing steps.
pub const KIND_GUIDE: &str = "filing-guide";

/// The electronic filing route a court takes papers through.
pub const EFILING_SYSTEMS: &[(&str, &str)] = &[
    (
        "cm-ecf",
        "CM/ECF, the federal courts' system, through a PACER account",
    ),
    (
        "california-efsp",
        "a California court-approved electronic filing service provider",
    ),
    ("journal-technologies", "Journal Technologies E-Filing"),
    ("efilenv", "Odyssey eFileNV"),
    ("eflex", "eFlex, a Nevada district court's own Tybera site"),
    (
        "efiletexas",
        "eFileTexas, through an approved service provider",
    ),
    ("efilewa", "eFileWA, the Washington AOC's Odyssey e-filing"),
    ("truefiling", "TrueFiling"),
    ("serv-u", "the Clerk's Serv-U upload site"),
    (
        "king-county-script",
        "the King County Clerk's e-filing application",
    ),
    (
        "nyscef",
        "NYSCEF, the New York State Courts Electronic Filing system",
    ),
    ("court-portal", "a filing portal the court runs for itself"),
    ("email", "email to the Clerk's published address"),
    ("none", "no electronic filing: counter, mail, or fax"),
    ("unknown", "not yet confirmed from the court's own page"),
];

/// Who built the system a filer signs in to.
pub const VENDORS: &[&str] = &[
    "tyler",
    "journal-technologies",
    "tybera",
    "imagesoft",
    "solarwinds",
    "nys-ucs",
    "us-courts",
    "court",
    "other",
    "none",
    "unknown",
];

/// Whether an attorney must file electronically.
pub const MANDATORY: &[&str] = &["attorneys", "optional", "none", "unknown"];

/// The pleading frames `pdf::pleading::Variant` renders. A court-filing
/// skill names the frame its papers print on; the `cli` test
/// `court_skill_pleading_paper_matches_the_renderer` keeps the two in step.
pub const PLEADING_PAPERS: &[&str] = &[
    "numbered_rail_trial",
    "no_rail_trial",
    "appellate",
    "washington_superior",
    "washington_limited",
    "washoe_district",
];

/// The keys a `court-filing` skill must carry.
pub const REQUIRED_KEYS: &[&str] = &[
    "jurisdiction",
    "court",
    "efiling-system",
    "vendor",
    "efiling-mandatory",
    "pleading-paper",
];

/// Skill directory names that are filing skills and so declare a `kind`.
#[must_use]
pub fn is_filing_skill_name(name: &str) -> bool {
    ["-efiling", "-filing", "-ecf"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// Whether `value` names a known e-filing system.
#[must_use]
pub fn is_efiling_system(value: &str) -> bool {
    EFILING_SYSTEMS.iter().any(|(id, _)| *id == value)
}

/// The `metadata:` map of a skill's frontmatter, as string pairs. `None`
/// when the frontmatter has no `metadata` mapping; a non-string value reads
/// as an empty string so the rule can name it.
#[must_use]
pub fn metadata(frontmatter: &str) -> Option<Vec<(String, String)>> {
    let parsed: Value = serde_yaml::from_str(frontmatter).ok()?;
    let map: &Mapping = parsed.get("metadata")?.as_mapping()?;
    Some(
        map.iter()
            .filter_map(|(key, value)| {
                let value = match value {
                    Value::String(text) => text.trim().to_string(),
                    _ => String::new(),
                };
                Some((key.as_str()?.to_string(), value))
            })
            .collect(),
    )
}

/// What is wrong with one skill's metadata, as messages. `name` is the
/// skill's directory name.
#[must_use]
pub fn problems(name: &str, metadata: Option<&[(String, String)]>) -> Vec<String> {
    let get = |key: &str| {
        metadata
            .and_then(|pairs| pairs.iter().find(|(k, _)| k == key))
            .map(|(_, value)| value.as_str())
    };
    let kind = get("kind");
    if kind.is_none() {
        return if is_filing_skill_name(name) {
            vec![format!(
                "filing skill `{name}` must declare `metadata.kind: {KIND_COURT}` or `{KIND_GUIDE}`"
            )]
        } else {
            Vec::new()
        };
    }
    let mut out = Vec::new();
    match kind {
        Some(KIND_GUIDE) | None => {}
        Some(KIND_COURT) => {
            for key in REQUIRED_KEYS {
                if get(key).is_none_or(str::is_empty) {
                    out.push(format!("court-filing skill must declare `metadata.{key}`"));
                }
            }
        }
        Some(other) => out.push(format!(
            "`metadata.kind: {other}` is not `{KIND_COURT}` or `{KIND_GUIDE}`"
        )),
    }
    let mut check = |key: &str, allowed: &mut dyn Iterator<Item = &str>| {
        if let Some(value) = get(key).filter(|value| !value.is_empty()) {
            let allowed: Vec<&str> = allowed.collect();
            if !allowed.contains(&value) {
                out.push(format!(
                    "`metadata.{key}: {value}` is not one of: {}",
                    allowed.join(", ")
                ));
            }
        }
    };
    check(
        "efiling-system",
        &mut EFILING_SYSTEMS.iter().map(|(id, _)| *id),
    );
    check("vendor", &mut VENDORS.iter().copied());
    check("efiling-mandatory", &mut MANDATORY.iter().copied());
    check("pleading-paper", &mut PLEADING_PAPERS.iter().copied());
    if let Some(code) = get("jurisdiction").filter(|code| !code.is_empty()) {
        if !crate::f110::JURISDICTIONS
            .iter()
            .any(|(known, _)| known == code)
        {
            out.push(format!(
                "`metadata.jurisdiction: {code}` is not a seeded jurisdiction code"
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(yaml: &str) -> Vec<(String, String)> {
        metadata(yaml).expect("metadata")
    }

    const COURT: &str =
        "name: x\nmetadata:\n  kind: court-filing\n  jurisdiction: WA\n  county: Clark\n  \
        court: Clark County Superior Court\n  efiling-system: serv-u\n  vendor: solarwinds\n  \
        efiling-mandatory: optional\n  pleading-paper: washington_superior\n";

    #[test]
    fn a_complete_court_card_passes() {
        assert!(problems("clark-county-wa-efiling", Some(&pairs(COURT))).is_empty());
    }

    #[test]
    fn a_filing_skill_without_a_kind_is_named() {
        let found = problems("clark-county-wa-efiling", None);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("clark-county-wa-efiling"));
        assert!(problems("email-draft", None).is_empty());
    }

    #[test]
    fn unknown_values_and_missing_keys_are_named() {
        let yaml = COURT
            .replace("serv-u", "fax-machine")
            .replace("  vendor: solarwinds\n", "")
            .replace("WA", "Washington");
        let found = problems("clark-county-wa-efiling", Some(&pairs(&yaml)));
        assert!(found.iter().any(|m| m.contains("fax-machine")), "{found:?}");
        assert!(
            found.iter().any(|m| m.contains("metadata.vendor")),
            "{found:?}"
        );
        assert!(found.iter().any(|m| m.contains("Washington")), "{found:?}");
    }

    #[test]
    fn a_guide_needs_only_its_kind() {
        let yaml = "metadata:\n  kind: filing-guide\n";
        assert!(problems("washington-court-filing", Some(&pairs(yaml))).is_empty());
    }

    #[test]
    fn an_unknown_kind_and_a_non_string_value_are_named() {
        assert!(is_efiling_system("cm-ecf"));
        assert!(!is_efiling_system("fax-machine"));
        let card = pairs("metadata:\n  kind: brochure\n  county: 7\n");
        assert!(card.contains(&("county".to_string(), String::new())));
        let found = problems("sample-county-efiling", Some(&card));
        assert!(
            found
                .iter()
                .any(|m| m.contains("`metadata.kind: brochure`")),
            "{found:?}"
        );
    }
}
