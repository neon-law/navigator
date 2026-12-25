//! A pleading's matter, read from the Project's `navigator.yaml`.
//!
//! `matter:` is the one source of the court, case number, judicial officer,
//! parties, and counsel block every pleading in a Project shares. A
//! notation adds only its own title and hearing, from its frontmatter.
//! [`caption_for`] joins them; `notation pdf`, `notation word`, and
//! `project gate` all call it, so a pleading that renders is a pleading
//! that gates, and the reverse.
//!
//! A pleading in a multi-case Project says *which* case it serves with a
//! `docket:` key naming one of the Project's declared `dockets:` (LAW-204).
//! The value is matched case-insensitively against the declarations and the
//! caption carries the declared spelling; a value the Project has not
//! declared refuses, and a pleading with no `docket:` falls back to the
//! `matter:` block's own case number, which a single-case Project needs.

use std::path::{Path, PathBuf};

use word::matter::Matter;

use super::manifest;

/// The manifest key that carries the shared matter.
pub const KEY: &str = "matter";

/// The manifest key listing every case number the Project may file under.
const DOCKETS_KEY: &str = "dockets";

/// The frontmatter key that binds a pleading to a declared docket.
const DOCKET_KEY: &str = "docket";

/// `Y019` — a pleading's matter is missing or malformed.
pub const CODE: &str = "Y019";

/// The nearest `navigator.yaml` at or above `start`'s directory.
#[must_use]
pub fn find_manifest(start: &Path) -> Option<PathBuf> {
    let start = std::fs::canonicalize(start).ok()?;
    let mut dir = start.parent()?;
    loop {
        let candidate = dir.join(manifest::FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = dir.parent()?;
    }
}

/// The `matter:` block exactly as the manifest at `path` declares it, with
/// the manifest's text.
pub(super) fn declared(path: &Path) -> Result<(String, Matter), String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", manifest::FILE))?;
    let document: serde_yaml::Value = serde_yaml::from_str(&contents)
        .map_err(|error| format!("{} is not valid YAML: {error}", manifest::FILE))?;
    let block = document.get(KEY).cloned().ok_or_else(|| {
        format!(
            "a pleading needs a `{KEY}:` block in {} (court, parties, counsel; case_number, \
             judicial_officer, department, and filed_on once the court assigns them)",
            manifest::FILE
        )
    })?;
    let matter = serde_yaml::from_value(block)
        .map_err(|error| format!("`{KEY}:` in {} is malformed: {error}", manifest::FILE))?;
    Ok((contents, matter))
}

/// Read the `matter:` block of the manifest at `path`, with counsel's office
/// details defaulted from the Firm's office in `jurisdiction`
/// ([`with_office_defaults`]).
///
/// # Errors
///
/// A message naming the field to add or fix.
pub fn read(path: &Path, jurisdiction: &str) -> Result<Matter, String> {
    let (contents, mut matter) = declared(path)?;
    with_office_defaults(&mut matter, &contents, jurisdiction);
    let admission = resolve_bar_admission(&mut matter.counsel, &contents, jurisdiction);
    let missing = matter.missing();
    if missing.is_empty() {
        Ok(matter)
    } else {
        Err(format!(
            "{} is missing or has a malformed {}{}",
            manifest::FILE,
            missing.join(", "),
            admission
                .err()
                .map_or_else(String::new, |why| format!(" ({why})")),
        ))
    }
}

fn resolve_bar_admission(
    counsel: &mut word::matter::Counsel,
    manifest_contents: &str,
    jurisdiction: &str,
) -> Result<(), String> {
    if counsel.pro_per || !counsel.bar_number.trim().is_empty() || counsel.name.trim().is_empty() {
        return Ok(());
    }
    let manifest = manifest::parse(manifest_contents)?;
    let host = manifest
        .host
        .as_deref()
        .ok_or("no Project host for the bar admission lookup")?;
    let block = crate::counsel::for_project(host, jurisdiction)
        .map_err(|error| format!("could not verify a bar admission: {error}"))?;
    let Some(admission) = block
        .admission
        .filter(|admission| admission.status != model::counsel::CredentialStatus::Inactive)
    else {
        return Err(format!(
            "the signed-in lawyer has no usable bar admission in {}",
            block.jurisdiction
        ));
    };
    if counsel
        .bar_jurisdiction
        .trim()
        .eq_ignore_ascii_case(jurisdiction)
    {
        counsel.bar_jurisdiction.clone_from(&block.jurisdiction);
    }
    if !apply_bar_admission(
        counsel,
        &block.identity.name,
        &block.jurisdiction,
        &admission.number,
    ) {
        return Err(
            "the bar admission must match the counsel name and jurisdiction in the manifest".into(),
        );
    }
    Ok(())
}

fn apply_bar_admission(
    counsel: &mut word::matter::Counsel,
    name: &str,
    jurisdiction: &str,
    number: &str,
) -> bool {
    if counsel.pro_per
        || !counsel.bar_number.trim().is_empty()
        || !counsel.name.trim().eq_ignore_ascii_case(name.trim())
        || (!counsel.bar_jurisdiction.trim().is_empty()
            && !counsel
                .bar_jurisdiction
                .trim()
                .eq_ignore_ascii_case(jurisdiction))
        || number.trim().is_empty()
    {
        return false;
    }
    number.clone_into(&mut counsel.bar_number);
    jurisdiction.clone_into(&mut counsel.bar_jurisdiction);
    true
}

/// A template's `jurisdiction:` code, or blank when it declares none.
#[must_use]
pub fn jurisdiction_of(contents: &str) -> String {
    rules::frontmatter::extract(contents)
        .and_then(|fm| rules::frontmatter::field(fm, "jurisdiction"))
        .unwrap_or_default()
}

/// The court paper the pleading at `file` renders on (LAW-435): the
/// template's `pleading_frame:` when it declares one, else the frame its
/// `jurisdiction:` and the Project's `matter.court` select
/// ([`pdf::pleading::variant_for`]), whose fallback is the standard
/// numbered pleading paper.
///
/// # Errors
///
/// A `pleading_frame:` that names no frame.
pub fn pleading_frame(file: &Path, contents: &str) -> Result<pdf::pleading::Variant, String> {
    let named = rules::frontmatter::extract(contents)
        .and_then(|fm| rules::frontmatter::field(fm, "pleading_frame"))
        .filter(|value| !value.trim().is_empty());
    if let Some(name) = named {
        return pdf::pleading::Variant::parse(&name).ok_or_else(|| {
            let frames: Vec<&str> = pdf::pleading::Variant::ALL
                .iter()
                .map(|variant| variant.as_str())
                .collect();
            format!("`pleading_frame:` must be one of {}", frames.join(", "))
        });
    }
    let court = find_manifest(file)
        .and_then(|path| declared(&path).ok())
        .map(|(_, matter)| matter.court)
        .unwrap_or_default();
    Ok(pdf::pleading::variant_for(
        &jurisdiction_of(contents),
        &court,
    ))
}

/// A Washington pleading's explicit override may lose the GR 14(a) margins.
#[must_use]
pub fn pleading_margin_warning(contents: &str) -> Option<String> {
    use pdf::pleading::Variant::{WashingtonLimited, WashingtonSuperior};

    if jurisdiction_of(contents) != "WA" {
        return None;
    }
    let name = rules::frontmatter::extract(contents)
        .and_then(|fm| rules::frontmatter::field(fm, "pleading_frame"))?;
    let variant = pdf::pleading::Variant::parse(&name)?;
    (!matches!(variant, WashingtonLimited | WashingtonSuperior)).then(|| {
        format!(
            "pleading_frame `{name}` lacks the Washington GR 14 first-page margin; \
             remove the override to select Washington court paper"
        )
    })
}

/// Fill counsel's blank `firm`, `address`, `telephone`, and `email` from the
/// office the Project's Brand publishes for `jurisdiction` (LAW-329), so a
/// Washington pleading carries the Washington office without anyone typing
/// it. A jurisdiction with no office takes the Firm's default office. A
/// party appearing in pro per has no Firm office, and a declared value is
/// never replaced.
pub fn with_office_defaults(matter: &mut Matter, manifest_contents: &str, jurisdiction: &str) {
    if matter.counsel.pro_per {
        return;
    }
    let Ok(parsed) = manifest::parse(manifest_contents) else {
        return;
    };
    let Ok(Some(office)) = crate::letterhead::office_for_project(
        parsed.brand.as_deref(),
        parsed.host.as_deref(),
        parsed.office_selector(jurisdiction),
    ) else {
        return;
    };
    let counsel = &mut matter.counsel;
    if counsel.address.iter().all(|line| line.trim().is_empty()) {
        counsel.address = office.address;
    }
    for (field, value) in [
        (&mut counsel.firm, office.legal_entity),
        (&mut counsel.telephone, office.phone),
        (&mut counsel.email, office.email),
    ] {
        if field.trim().is_empty() {
            *field = value;
        }
    }
}

/// `Y019`'s warning for a pleading whose declared counsel address is in a
/// different state from the letterhead's Firm Office — `project.firm_office`
/// when named, else the pleading's `jurisdiction:`. `None` when they agree,
/// or when either does not name a two-letter state.
#[must_use]
pub fn counsel_state_mismatch(file: &Path, contents: &str) -> Option<String> {
    let pleading = jurisdiction_of(contents);
    let state_code = |text: &str| -> Option<String> {
        let code = text
            .rsplit(',')
            .next()?
            .split_whitespace()
            .next()?
            .to_string();
        (code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase())).then_some(code)
    };
    let path = find_manifest(file)?;
    let manifest = std::fs::read_to_string(&path).ok()?;
    let parsed = manifest::parse(&manifest).ok()?;
    let office = state_code(parsed.office_selector(&pleading))?;
    let (_, matter) = declared(&path).ok()?;
    let declared = state_code(matter.counsel.address.last()?)?;
    (declared != office).then(|| {
        format!(
            "matter.counsel.address is in {declared}, but the letterhead office is \
             {office}; remove the address to print the Firm's {office} office, or \
             correct it"
        )
    })
}

/// The pleading's declared `docket:` value, exactly as written (blank or
/// not — callers decide what a blank means).
fn docket_of(contents: &str) -> Option<String> {
    rules::frontmatter::extract(contents).and_then(|fm| rules::frontmatter::field(fm, DOCKET_KEY))
}

/// Every case number a pleading in this Project may caption itself with:
/// the manifest's `dockets:` list, plus the matter's own case number.
fn declarable_dockets(path: &Path, matter: &Matter) -> Vec<String> {
    let mut dockets = std::fs::read_to_string(path)
        .ok()
        .and_then(|contents| {
            serde_yaml::from_str::<serde_yaml::Value>(&contents)
                .ok()
                .and_then(|document| document.get(DOCKETS_KEY).cloned())
                .and_then(|value| serde_yaml::from_value::<Vec<String>>(value).ok())
        })
        .unwrap_or_default();
    if !matter.case_number.trim().is_empty() && !dockets.contains(&matter.case_number) {
        dockets.push(matter.case_number.clone());
    }
    dockets
}

/// The case number the caption carries: the pleading's `docket:` value
/// matched (case-insensitively) against the declared spellings, else the
/// matter's own case number.
///
/// # Errors
///
/// A `docket:` value the Project has not declared, naming the value and the
/// declarations it missed.
fn resolve_case_number(
    docket: Option<&str>,
    matter: &Matter,
    declarable: &[String],
) -> Result<String, String> {
    let Some(docket) = docket.map(str::trim).filter(|d| !d.is_empty()) else {
        return Ok(matter.case_number.clone());
    };
    declarable
        .iter()
        .find(|d| d.eq_ignore_ascii_case(docket))
        .cloned()
        .ok_or_else(|| {
            format!(
                "case number {docket} is not declared in the Project's dockets: {}",
                declarable.join(", ")
            )
        })
}

/// [`read`] with the pleading's `docket:` resolved into the case number the
/// caption carries.
///
/// # Errors
///
/// [`read`]'s message, or an undeclared docket value.
fn read_resolved(path: &Path, contents: &str) -> Result<Matter, String> {
    let mut matter = read(path, &jurisdiction_of(contents))?;
    let declarable = declarable_dockets(path, &matter);
    matter.case_number = resolve_case_number(docket_of(contents).as_deref(), &matter, &declarable)?;
    Ok(matter)
}

pub use model::pleading::filing_from;

/// The caption fence for the pleading at `file` whose source is `contents`.
///
/// # Errors
///
/// A message naming every missing manifest or frontmatter field.
pub fn caption_for(file: &Path, contents: &str) -> Result<String, String> {
    caption_for_export(file, contents, false).map(|caption| caption.to_fence())
}

pub(crate) fn caption_for_export(
    file: &Path,
    contents: &str,
    final_export: bool,
) -> Result<word::paper::Caption, String> {
    let filing = filing_from(contents);
    let jurisdiction = jurisdiction_of(contents);
    let mut problems = filing.missing(&jurisdiction);
    let matter = match find_manifest(file).ok_or_else(|| {
        format!(
            "no {} found above this pleading; add one with a `{KEY}:` block",
            manifest::FILE
        )
    }) {
        Ok(path) => read_resolved(&path, contents),
        Err(message) => Err(message),
    };
    let matter = match matter {
        Ok(matter) => Some(matter),
        Err(message) => {
            problems.insert(0, message);
            None
        }
    };
    match (matter, problems.is_empty()) {
        (Some(matter), true) => {
            if final_export {
                model::pleading::require_assigned(&matter)?;
                model::pleading::require_court_labels(&matter, &filing)?;
            }
            let style = pleading_frame(file, contents)?.caption_style(&jurisdiction);
            Ok(word::matter::compose(&matter, &filing, style))
        }
        _ => Err(format!(
            "this pleading cannot be captioned: {}",
            problems.join("; ")
        )),
    }
}

/// The name a final render signs counsel's `/s/` line with:
/// `matter.counsel.name` from the Project's manifest.
///
/// # Errors
///
/// The message [`read`] gives for a missing or malformed `matter:`.
pub fn counsel_name(file: &Path) -> Result<String, String> {
    let path = find_manifest(file).ok_or_else(|| {
        format!(
            "no {} found above this pleading; add one with a `{KEY}:` block",
            manifest::FILE
        )
    })?;
    let name = declared(&path)?.1.counsel.name;
    if name.trim().is_empty() {
        return Err(format!("{} is missing counsel.name", manifest::FILE));
    }
    Ok(name.trim().to_owned())
}

/// The matter's signing date, `YYYY-MM-DD` — the only source the signature
/// block's date line takes (LAW-242). `None` when the manifest declares no
/// `signed_on:`, which a preview fills with a placeholder and a final
/// export refuses.
///
/// # Errors
///
/// The message [`read`] gives for a missing or malformed `matter:`.
pub fn signed_on(file: &Path) -> Result<Option<String>, String> {
    let path = find_manifest(file).ok_or_else(|| {
        format!(
            "no {} found above this pleading; add one with a `{KEY}:` block",
            manifest::FILE
        )
    })?;
    Ok(declared(&path)?.1.signed_on)
}

/// A final export requires the court's assignments, even when a draft
/// explicitly declares them pending.
///
/// # Errors
///
/// Names each pending assignment, or a missing caption field.
pub fn caption_for_final(file: &Path, contents: &str) -> Result<String, String> {
    caption_for_export(file, contents, true).map(|caption| caption.to_fence())
}

/// [`caption_for`] for a preview. A preview captions exactly what a final
/// render would, except that it accepts a `pending` assignment.
///
/// # Errors
///
/// The same message [`caption_for`] gives for any missing field.
pub fn caption_for_preview(file: &Path, contents: &str) -> Result<String, String> {
    caption_for(file, contents)
}

#[cfg(test)]
mod tests {
    use super::{docket_of, resolve_case_number};

    #[test]
    fn a_missing_bar_number_is_filled_only_for_the_named_counsel() {
        let mut counsel = word::matter::Counsel {
            name: "TEST COUNSEL".into(),
            ..Default::default()
        };
        assert!(!super::apply_bar_admission(
            &mut counsel,
            "OTHER COUNSEL",
            "Washington",
            "00001"
        ));
        assert!(counsel.bar_number.is_empty());
        assert!(super::apply_bar_admission(
            &mut counsel,
            "Test Counsel",
            "Washington",
            "00002"
        ));
        assert_eq!(counsel.bar_number, "00002");
        assert_eq!(counsel.bar_jurisdiction, "Washington");
        assert!(!super::apply_bar_admission(
            &mut counsel,
            "Test Counsel",
            "Washington",
            "00003"
        ));
        assert_eq!(counsel.bar_number, "00002");
    }

    fn matter() -> word::matter::Matter {
        word::matter::Matter {
            case_number: "00CV000000".into(),
            ..word::matter::Matter::default()
        }
    }

    fn declarable(case_numbers: &[&str]) -> Vec<String> {
        case_numbers.iter().map(|d| (*d).to_string()).collect()
    }

    #[test]
    fn a_docket_key_parses_from_frontmatter() {
        let contents = "---\nkind: pleading\ndocket: 00CV000000\n---\n\n# Body\n";
        assert_eq!(docket_of(contents).as_deref(), Some("00CV000000"));
        assert_eq!(docket_of("---\nkind: pleading\n---\n\n# Body\n"), None);
    }

    #[test]
    fn a_blank_or_absent_docket_falls_back_to_the_matter_case_number() {
        let matter = matter();
        let declared = declarable(&["00CV000000"]);
        assert_eq!(
            resolve_case_number(None, &matter, &declared).unwrap(),
            "00CV000000"
        );
        assert_eq!(
            resolve_case_number(Some("   "), &matter, &declared).unwrap(),
            "00CV000000"
        );
    }

    #[test]
    fn docket_matching_is_case_insensitive_and_prints_the_declared_spelling() {
        let matter = matter();
        let declared = declarable(&["00CV000000", "B327654"]);
        assert_eq!(
            resolve_case_number(Some("b327654"), &matter, &declared).unwrap(),
            "B327654"
        );
        assert_eq!(
            resolve_case_number(Some("00cv000000"), &matter, &declared).unwrap(),
            "00CV000000"
        );
    }

    #[test]
    fn an_undeclared_docket_refuses_by_name() {
        let matter = matter();
        let declared = declarable(&["00CV000000", "B327654"]);
        let error = resolve_case_number(Some("99CV999999"), &matter, &declared).unwrap_err();
        assert!(error.contains("99CV999999"), "{error}");
        assert!(error.contains("dockets: 00CV000000, B327654"), "{error}");
    }

    #[test]
    fn a_declared_matter_names_an_unreadable_invalid_absent_or_malformed_block() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("navigator.yaml");
        let unreadable = super::declared(&manifest).unwrap_err();
        assert!(
            unreadable.starts_with("read navigator.yaml"),
            "{unreadable}"
        );
        std::fs::write(&manifest, "matter: [unclosed\n").unwrap();
        let invalid = super::declared(&manifest).unwrap_err();
        assert!(invalid.contains("is not valid YAML"), "{invalid}");
        std::fs::write(&manifest, "version: v1\n").unwrap();
        let absent = super::declared(&manifest).unwrap_err();
        assert!(absent.contains("needs a `matter:` block"), "{absent}");
        std::fs::write(&manifest, "matter:\n  court: 7\n  parties: nope\n").unwrap();
        let malformed = super::declared(&manifest).unwrap_err();
        assert!(
            malformed.contains("`matter:` in navigator.yaml is malformed"),
            "{malformed}"
        );
    }

    #[test]
    fn counsel_name_and_signed_on_read_the_nearest_manifest() {
        let (_dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        assert_eq!(super::counsel_name(&notice).unwrap(), "Pat Sample");
        assert_eq!(
            super::signed_on(&notice).unwrap().as_deref(),
            Some("2026-11-12")
        );
        let unnamed = "    name: \"  \"\n    appears_for: Respondent\n";
        let (_unnamed_dir, unnamed_notice) = washington_tree(unnamed, "WA");
        assert_eq!(
            super::counsel_name(&unnamed_notice).unwrap_err(),
            "navigator.yaml is missing counsel.name"
        );
    }

    #[test]
    fn a_named_pleading_frame_wins_and_an_unknown_one_lists_the_frames() {
        use pdf::pleading::Variant;
        let (_dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let named = "---\nkind: pleading\npleading_frame: appellate\n---\n";
        assert_eq!(
            super::pleading_frame(&notice, named),
            Ok(Variant::Appellate)
        );
        let unknown = "---\nkind: pleading\npleading_frame: parchment\n---\n";
        let refused = super::pleading_frame(&notice, unknown).unwrap_err();
        assert!(
            refused.starts_with("`pleading_frame:` must be one of "),
            "{refused}"
        );
        assert!(refused.contains("washoe_district"), "{refused}");
    }

    #[test]
    fn only_a_washington_override_without_the_first_page_margin_warns() {
        let wa = |frame: &str| format!("---\njurisdiction: WA\npleading_frame: {frame}\n---\n");
        let warning = super::pleading_margin_warning(&wa("appellate")).expect("a warning");
        assert!(warning.contains("pleading_frame `appellate`"), "{warning}");
        assert_eq!(
            super::pleading_margin_warning(&wa("washington_limited")),
            None
        );
        assert_eq!(super::pleading_margin_warning(&wa("parchment")), None);
        assert_eq!(
            super::pleading_margin_warning("---\njurisdiction: WA\n---\n"),
            None
        );
        assert_eq!(
            super::pleading_margin_warning(
                "---\njurisdiction: NV\npleading_frame: appellate\n---\n"
            ),
            None
        );
    }

    #[test]
    fn a_pleading_without_a_manifest_or_with_an_undeclared_docket_is_not_captioned() {
        let orphan = tempfile::tempdir().unwrap();
        let alone = orphan.path().join("alone.md");
        let contents = "---\nkind: pleading\njurisdiction: WA\ncaption_title: NOTICE\n---\n";
        std::fs::write(&alone, contents).unwrap();
        let refused = super::caption_for(&alone, contents).unwrap_err();
        assert!(refused.contains("no navigator.yaml found"), "{refused}");
        assert!(super::counsel_name(&alone)
            .unwrap_err()
            .contains("no navigator.yaml"));
        assert!(super::signed_on(&alone)
            .unwrap_err()
            .contains("no navigator.yaml"));
        let (dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let manifest = dir.path().join("navigator.yaml");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text.push_str("dockets:\n  - 26-3-00001-00\n");
        std::fs::write(&manifest, text).unwrap();
        let docketed = std::fs::read_to_string(&notice).unwrap().replacen(
            "kind: pleading\n",
            "kind: pleading\ndocket: 26-3-00001-00\n",
            1,
        );
        let caption = super::caption_for_preview(&notice, &docketed).unwrap();
        assert!(caption.contains("26-3-00001-00"), "{caption}");
        let stray = docketed.replace("docket: 26-3-00001-00", "docket: 26-3-99999-00");
        let refused = super::caption_for(&notice, &stray).unwrap_err();
        assert!(
            refused.contains("26-3-99999-00 is not declared"),
            "{refused}"
        );
        // The fixture's court assignments are complete, so a final export
        // captions exactly what the preview did.
        assert_eq!(super::caption_for_final(&notice, &docketed), Ok(caption));
    }

    /// The synthetic Washington matter in a tempdir, its counsel block
    /// replaced by `counsel`, and a pleading declaring `jurisdiction`.
    fn washington_tree(
        counsel: &str,
        jurisdiction: &str,
    ) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic_washington_matter/navigator.yaml");
        let manifest = std::fs::read_to_string(fixture).unwrap();
        let head = &manifest[..manifest.find("  counsel:\n").unwrap()];
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("{head}  counsel:\n{counsel}"),
        )
        .unwrap();
        let notice = dir.path().join("notice.md");
        std::fs::write(
            &notice,
            format!(
                "---\nkind: pleading\njurisdiction: {jurisdiction}\ncaption_title: NOTICE\n\
                 footer_title: NOTICE\n---\n\n# NOTICE\n"
            ),
        )
        .unwrap();
        (dir, notice)
    }

    const NAMED_COUNSEL: &str = "    name: Pat Sample\n    bar_jurisdiction: Washington\n    \
        bar_number: \"00000\"\n    appears_for: Respondent SAM SYNTHETIC TWO\n";

    /// Both Washington frames reserve the first-page margin. A district court
    /// keeps its counsel block above the caption.
    #[test]
    fn a_washington_district_court_pleading_keeps_counsel_and_the_first_page_margin() {
        use pdf::pleading::Variant;
        let (dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let contents = std::fs::read_to_string(&notice).unwrap();
        assert_eq!(
            super::pleading_frame(&notice, &contents),
            Ok(Variant::WashingtonSuperior)
        );
        let manifest = dir.path().join("navigator.yaml");
        let district = std::fs::read_to_string(&manifest).unwrap().replace(
            "SUPERIOR COURT OF WASHINGTON",
            "DISTRICT COURT OF WASHINGTON",
        );
        std::fs::write(&manifest, district).unwrap();
        assert_eq!(
            super::pleading_frame(&notice, &contents),
            Ok(Variant::WashingtonLimited)
        );
        let caption = super::caption_for(&notice, &contents).unwrap();
        assert!(caption.contains("counsel:"), "{caption}");
        assert!(!caption.contains("office:"), "{caption}");
    }

    /// A Project that names a Firm Office fills counsel from that office,
    /// even when the pleading's `jurisdiction:` is another state.
    #[test]
    fn counsel_s_office_defaults_to_the_project_s_firm_office() {
        let (dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let manifest = dir.path().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap().replacen(
            "  name:",
            "  firm_office: NV\n  name:",
            1,
        );
        std::fs::write(&manifest, text).unwrap();
        let matter = super::read(&manifest, "WA").expect("the named office fills counsel");
        assert!(
            matter.counsel.address.last().unwrap().contains("NV"),
            "{:?}",
            matter.counsel.address
        );
        assert!(
            !matter
                .counsel
                .address
                .iter()
                .any(|line| line.contains("WA")),
            "{:?}",
            matter.counsel.address
        );
        let caption =
            super::caption_for(&notice, &std::fs::read_to_string(&notice).unwrap()).unwrap();
        assert!(caption.contains("office: Reno, NV 89523"), "{caption}");
        assert!(!caption.contains("Vancouver, WA"), "{caption}");
    }

    /// LAW-329: a pleading whose counsel block names only the lawyer takes
    /// the Firm's office in the pleading's jurisdiction — never the Nevada
    /// default when a Washington office exists — and a jurisdiction with no
    /// office takes the default one.
    #[test]
    fn counsel_s_office_defaults_to_the_firm_s_office_in_the_jurisdiction() {
        let (dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let manifest = dir.path().join("navigator.yaml");
        let matter = super::read(&manifest, "WA").expect("the office fills counsel's block");
        assert_eq!(
            matter.counsel.address,
            ["1111 Main St", "Ste 201E", "Vancouver, WA 98660"]
        );
        assert!(!matter.counsel.firm.is_empty());
        assert!(!matter.counsel.telephone.is_empty());
        assert!(matter.counsel.email.contains('@'));
        let caption =
            super::caption_for(&notice, &std::fs::read_to_string(&notice).unwrap()).unwrap();
        assert!(caption.contains("office: Vancouver, WA 98660"), "{caption}");

        let texas = super::read(&manifest, "TX").unwrap();
        assert!(texas.counsel.address.last().unwrap().contains("NV"));

        let declared = format!(
            "{NAMED_COUNSEL}    address:\n      - 1 Example Way\n      - Sampleton, WA 99000\n"
        );
        let (dir, _) = washington_tree(&declared, "WA");
        let matter = super::read(&dir.path().join("navigator.yaml"), "WA").unwrap();
        assert_eq!(
            matter.counsel.address,
            ["1 Example Way", "Sampleton, WA 99000"]
        );

        let pro_per = "    name: Sam Two\n    appears_for: Respondent\n    pro_per: true\n";
        let (dir, _) = washington_tree(pro_per, "WA");
        let refused = super::read(&dir.path().join("navigator.yaml"), "WA").unwrap_err();
        assert!(refused.contains("matter.counsel.address"), "{refused}");
    }

    /// A declared counsel address in another state than the letterhead's
    /// Firm Office is a warning; an agreeing one is not. The pleading's
    /// `jurisdiction:` is not the comparison when `project.firm_office` names
    /// the office.
    #[test]
    fn a_counsel_address_in_another_state_is_named() {
        let nevada = format!(
            "{NAMED_COUNSEL}    address:\n      - 5150 Example Ave\n      - Reno, NV 89523\n"
        );
        let (_dir, notice) = washington_tree(&nevada, "WA");
        let contents = std::fs::read_to_string(&notice).unwrap();
        let message = super::counsel_state_mismatch(&notice, &contents).expect("a mismatch");
        assert!(
            message.contains("in NV") && message.contains("WA"),
            "{message}"
        );

        let (_dir, notice) = washington_tree(&nevada, "NV");
        let contents = std::fs::read_to_string(&notice).unwrap();
        assert_eq!(super::counsel_state_mismatch(&notice, &contents), None);
        let (_dir, notice) = washington_tree(NAMED_COUNSEL, "WA");
        let contents = std::fs::read_to_string(&notice).unwrap();
        assert_eq!(super::counsel_state_mismatch(&notice, &contents), None);

        let (dir, notice) = washington_tree(&nevada, "WA");
        let manifest = dir.path().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap().replacen(
            "  name:",
            "  firm_office: NV\n  name:",
            1,
        );
        std::fs::write(&manifest, text).unwrap();
        let contents = std::fs::read_to_string(&notice).unwrap();
        assert_eq!(super::counsel_state_mismatch(&notice, &contents), None);

        let washington = format!(
            "{NAMED_COUNSEL}    address:\n      - 1111 Main St\n      - Vancouver, WA 98660\n"
        );
        let (dir, notice) = washington_tree(&washington, "WA");
        let manifest = dir.path().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap().replacen(
            "  name:",
            "  firm_office: NV\n  name:",
            1,
        );
        std::fs::write(&manifest, text).unwrap();
        let contents = std::fs::read_to_string(&notice).unwrap();
        let message = super::counsel_state_mismatch(&notice, &contents).expect("a mismatch");
        assert!(
            message.contains("in WA") && message.contains("NV"),
            "{message}"
        );
    }

    /// A blank bar number is filled from the signed-in lawyer's admission in
    /// the Project's jurisdiction, and each reason it cannot be is named.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_blank_bar_number_reads_the_signed_in_admission() {
        use crate::projects::test_login::{answer, site};
        use serde_json::json;
        let (server, _login) = site(json!([])).await;
        let manifest = format!(
            "project:\n  host: {}\n  name: sample-matter\n",
            server.uri()
        );
        let block = |number: &str, status: &str| {
            json!({
                "identity": {
                    "person_id": uuid::Uuid::nil(), "name": "Test Counsel",
                    "email": "counsel@example.test", "firm": "Sample Firm",
                    "brand": "neon", "booking_url": null,
                },
                "jurisdiction": "NV",
                "admission": {"number": number, "status": status, "license_url": null},
                "office": null,
            })
        };
        answer(
            &server,
            "GET",
            "/app/api/counsel/NV",
            200,
            block("00042", "active"),
        )
        .await;
        answer(
            &server,
            "GET",
            "/app/api/counsel/WA",
            200,
            block("00043", "inactive"),
        )
        .await;
        let counsel = |name: &str| word::matter::Counsel {
            name: name.into(),
            bar_jurisdiction: "nv".into(),
            ..Default::default()
        };
        let mut named = counsel("Test Counsel");
        super::resolve_bar_admission(&mut named, &manifest, "NV").unwrap();
        assert_eq!(
            (named.bar_number.as_str(), named.bar_jurisdiction.as_str()),
            ("00042", "NV")
        );

        let mut other = counsel("Other Counsel");
        let error = super::resolve_bar_admission(&mut other, &manifest, "NV").unwrap_err();
        assert!(error.contains("must match the counsel name"), "{error}");

        let mut inactive = counsel("Test Counsel");
        let error = super::resolve_bar_admission(&mut inactive, &manifest, "WA").unwrap_err();
        assert!(error.contains("no usable bar admission"), "{error}");

        let error = super::resolve_bar_admission(&mut counsel("Test Counsel"), &manifest, "CA")
            .unwrap_err();
        assert!(
            error.contains("could not verify a bar admission"),
            "{error}"
        );

        let error = super::resolve_bar_admission(
            &mut counsel("Test Counsel"),
            "project:\n  name: sample-matter\n",
            "NV",
        )
        .unwrap_err();
        assert!(error.contains("host"), "{error}");

        let mut pro_per = counsel("");
        assert!(super::resolve_bar_admission(&mut pro_per, "not: [yaml", "NV").is_ok());
    }

    #[test]
    fn a_manifest_that_cannot_be_read_leaves_only_the_matters_own_docket() {
        let mut matter = matter();
        matter.case_number = "26-10042".into();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.yaml");
        assert_eq!(super::declarable_dockets(&path, &matter), ["26-10042"]);
        std::fs::write(&path, "dockets: 7\n").unwrap();
        assert_eq!(super::declarable_dockets(&path, &matter), ["26-10042"]);
        let before = matter.counsel.address.clone();
        super::with_office_defaults(&mut matter, "- a list\n", "Nevada");
        let unknown = "brand: no-such-brand\n";
        super::with_office_defaults(&mut matter, unknown, "Nevada");
        assert_eq!(matter.counsel.address, before);
    }

    /// A matter with gaps names each one, and why no bar number was found.
    #[test]
    fn an_incomplete_matter_says_why_its_bar_number_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(super::manifest::FILE);
        let contents = "project: sample-matter\nmatter:\n  counsel:\n    name: Test Counsel\n";
        std::fs::write(&file, contents).unwrap();
        let error = super::read(&file, "NV").unwrap_err();
        assert!(error.contains("is missing or has a malformed"), "{error}");
        assert!(
            error.ends_with("(no Project host for the bar admission lookup)"),
            "{error}"
        );
    }
}
