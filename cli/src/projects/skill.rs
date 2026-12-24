//! Project Skill commands and manifest pins.
//!
//! `list`, `show`, `use`, and `status` read the compiled catalog shared through
//! [`rules::project_skill_catalog`]. Lookups need no network or database connection.

use std::path::Path;
use std::process::ExitCode;

pub use rules::project_skill_catalog::{catalog, find, CatalogEntry};

use super::manifest;
use crate::remote;

/// The message `show`/`use` report when a `(jurisdiction, practice_area)`
/// pair does not resolve: the catalog entries closest to it by edit
/// distance, so a typo is correctable without dumping the whole catalog.
///
/// Deliberately does not echo the caller's raw `jurisdiction`/`practice_area`
/// back into the returned string. Both are eventually written through
/// `eprintln!` in `run_show`/`run_use`, and the `rust/cleartext-logging`
/// `CodeQL` query taints the whole parsed `Command` enum through the unrelated
/// `Commands::Secrets` arm, so any printed value that transitively descends
/// from a clap-parsed argument is flagged — even though these two are
/// plain-text operator input, never a secret. Rather than carry that known
/// false positive, the sink simply never echoes the tainted value: only
/// catalog-derived text (untainted — it comes from the compiled-in catalog,
/// not the parsed argument) reaches the message.
#[must_use]
pub fn unresolved_message(
    entries: &[CatalogEntry],
    jurisdiction: &str,
    practice_area: &str,
) -> String {
    let asked = format!(
        "{}/{}",
        jurisdiction.to_uppercase(),
        practice_area.to_lowercase()
    );
    let mut ranked: Vec<(usize, String)> = entries
        .iter()
        .map(|entry| {
            let pair = format!("{}/{}", entry.jurisdiction, entry.practice_area);
            (levenshtein(&asked, &pair), pair)
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if ranked.is_empty() {
        return "no Project Skill resolves for that jurisdiction and practice area; \
                 the catalog is empty"
            .to_string();
    }
    let closest: Vec<String> = ranked.into_iter().take(3).map(|(_, pair)| pair).collect();
    format!(
        "no Project Skill resolves for that jurisdiction and practice area; \
         closest catalog entries: {}",
        closest.join(", ")
    )
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, &ac) in a.iter().enumerate() {
        let mut curr = vec![i + 1; b.len() + 1];
        curr[0] = i + 1;
        for (j, &bc) in b.iter().enumerate() {
            curr[j + 1] = if ac == bc {
                prev[j]
            } else {
                1 + prev[j].min(prev[j + 1]).min(curr[j])
            };
        }
        prev = curr;
    }
    prev[b.len()]
}

/// `navigator project skill list` — every catalog entry's `jurisdiction`,
/// `practice_area`, and `name`.
#[must_use]
pub fn run_list() -> ExitCode {
    let entries = catalog();
    for entry in &entries {
        println!(
            "{}\t{}\t{}",
            entry.jurisdiction, entry.practice_area, entry.name
        );
    }
    ExitCode::SUCCESS
}

/// `navigator project skill show <jurisdiction> <practice_area>` — the
/// resolved entry's full body.
#[must_use]
pub fn run_show(jurisdiction: &str, practice_area: &str) -> ExitCode {
    let entries = catalog();
    if let Some(entry) = find(&entries, jurisdiction, practice_area) {
        println!("{}", entry.body.trim_end());
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "navigator: {}",
        unresolved_message(&entries, jurisdiction, practice_area)
    );
    ExitCode::from(1)
}

/// `navigator project skill use <jurisdiction> <practice_area>` — pin the
/// resolved entry's version onto the Project rooted at `dir`, and scaffold
/// each Notation `code` it bundles.
#[must_use]
pub fn run_use(dir: &Path, jurisdiction: &str, practice_area: &str) -> ExitCode {
    let entries = catalog();
    let Some(entry) = find(&entries, jurisdiction, practice_area) else {
        eprintln!(
            "navigator: {}",
            unresolved_message(&entries, jurisdiction, practice_area)
        );
        return ExitCode::from(1);
    };

    let manifest_path = dir.join(manifest::FILE);
    let contents = match std::fs::read_to_string(&manifest_path) {
        Ok(contents) => contents,
        Err(error) => {
            eprintln!("navigator: read {}: {error}", manifest_path.display());
            return ExitCode::from(2);
        }
    };
    let (updated, changed) = match manifest::pin_skill(
        &contents,
        &entry.jurisdiction,
        &entry.practice_area,
        &entry.version,
    ) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    if changed {
        if let Err(error) = std::fs::write(&manifest_path, &updated) {
            eprintln!("navigator: write {}: {error}", manifest_path.display());
            return ExitCode::from(2);
        }
    }

    for code in &entry.notations {
        if let Err(error) = scaffold_notation(dir, code) {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }

    if changed {
        println!(
            "pinned {}/{} at {}",
            entry.jurisdiction, entry.practice_area, entry.version
        );
    } else {
        println!(
            "{}/{} already pinned at {}",
            entry.jurisdiction, entry.practice_area, entry.version
        );
    }
    ExitCode::SUCCESS
}

/// The `{jurisdiction}/{practice_area}/{version}` value a matter's live
/// `kit_version` column records for the pin matching `(jurisdiction,
/// practice_area)` case-insensitively, read back from the manifest's pin
/// resolutions. `None` when the pair is not pinned.
#[must_use]
pub fn kit_version_for(
    resolutions: &[PinResolution],
    jurisdiction: &str,
    practice_area: &str,
) -> Option<String> {
    resolutions
        .iter()
        .find(|resolution| {
            resolution.jurisdiction.eq_ignore_ascii_case(jurisdiction)
                && resolution.practice_area.eq_ignore_ascii_case(practice_area)
        })
        .map(|resolution| {
            format!(
                "{}/{}/{}",
                resolution.jurisdiction, resolution.practice_area, resolution.pinned_version
            )
        })
}

/// Record the Kit version a matter used on the live Project row — the
/// write-through half of `navigator project skill use`. The manifest pin in
/// `navigator.yaml` is the offline record; this copies the same
/// `{jurisdiction}/{practice_area}/{version}` onto the matter's
/// `kit_version` column through `PATCH /app/api/projects/{id}`, so matter
/// pages and reports state which Kit produced the work without reading a
/// repository.
///
/// Best effort by design: `skill use` must keep working against a plain
/// repository with no live deployment, and the manifest pin remains the
/// record `navigator project skill status` reads. A failed write-through is
/// therefore a loud warning on stderr, not a failed command — never silent.
///
/// Reads the pinned version back from `<dir>/navigator.yaml` so the caller
/// passes only the pair it pinned.
pub async fn record_kit_version(dir: &Path, jurisdiction: &str, practice_area: &str) {
    let pinned = match resolve_pins(dir) {
        Ok(resolutions) => kit_version_for(&resolutions, jurisdiction, practice_area),
        Err(error) => {
            eprintln!("navigator: warning: kit version not recorded on the live matter: {error}");
            return;
        }
    };
    let Some(kit_version) = pinned else {
        return;
    };
    let (host, project) =
        manifest::read(dir).map_or((None, None), |parsed| (parsed.host, parsed.project));
    let (Some(host), Some(project)) = (host.as_deref(), project.as_deref()) else {
        eprintln!(
            "navigator: warning: kit version not recorded on the live matter: navigator.yaml \
             names no host and project, so the live record is unreachable"
        );
        return;
    };
    let mut patch = serde_json::Map::new();
    patch.insert("kit_version".to_string(), kit_version.clone().into());
    match remote::patch_project_fields(host, project, &patch).await {
        Ok(_) => println!("recorded kit version {kit_version} on matter {project}"),
        Err(error) => eprintln!(
            "navigator: warning: kit version not recorded on the live matter: {error}; the \
             navigator.yaml pin remains the record"
        ),
    }
}

/// Materialize one bundled Notation `code` into this Project's
/// `drafts/<code>.md` (or its `templates/` alias), the flat layout `N110`
/// requires of a Project repository. A no-op when the file already exists —
/// re-running `use` never overwrites an attorney's edits to a scaffolded
/// template. An unedited lifecycle stub is a placeholder, not an edit, so the
/// bundled Notation replaces it. Reads the
/// bundled Notation catalog through [`rules::template_catalog::bundled_files`],
/// the same compiled-in reader `hudson notation preview` resolves a
/// template's body from, so the catalog is embedded exactly once.
fn scaffold_notation(dir: &Path, code: &str) -> Result<(), String> {
    let target = dir
        .join(super::repository::draft_directory(dir))
        .join(format!("{code}.md"));
    match std::fs::read_to_string(&target) {
        Ok(contents) if !super::lifecycle::is_unedited_stub(&contents) => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("read {}: {error}", target.display())),
    }
    // The filename stem is the canonical template code. This works for both
    // government forms and firm notation templates, so no frontmatter parse
    // is needed to resolve a catalog entry.
    let body = rules::template_catalog::bundled_files()
        .into_iter()
        .find(|(path, _)| Path::new(path).file_stem().and_then(|stem| stem.to_str()) == Some(code))
        .map(|(_, bytes)| bytes)
        .ok_or_else(|| format!("bundled Notation `{code}` not found in this binary's catalog"))?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    std::fs::write(&target, body).map_err(|error| format!("write {}: {error}", target.display()))
}

/// `navigator project skill status` — every Project Skill this Project's
/// `navigator.yaml` pins, and whether it still resolves.
#[must_use]
pub fn run_status(dir: &Path) -> ExitCode {
    match resolve_pins(dir) {
        Ok(resolutions) => {
            for resolution in &resolutions {
                let state = if resolution.resolved {
                    "resolvable"
                } else {
                    "unresolvable"
                };
                println!(
                    "{}\t{}\t{}\t{state}",
                    resolution.jurisdiction, resolution.practice_area, resolution.pinned_version
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error}");
            ExitCode::from(2)
        }
    }
}

/// One pinned Project Skill, resolved against the compiled-in catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinResolution {
    pub jurisdiction: String,
    pub practice_area: String,
    pub pinned_version: String,
    /// `true` when the catalog still carries this `(jurisdiction,
    /// practice_area)` pair at exactly `pinned_version`.
    pub resolved: bool,
    /// The version the catalog currently carries for this pair, when the
    /// pair itself still resolves (even if the version has moved on).
    pub catalog_version: Option<String>,
}

/// Resolve every `skills:` pin in `<dir>/navigator.yaml` against the
/// compiled-in catalog. Shared by `navigator project gate --check` (ENG-879)
/// and `navigator project skill status` (ENG-880) so the two report the same
/// verdict for the same fixture rather than reimplementing the check twice.
///
/// # Errors
///
/// A string error if `navigator.yaml` cannot be read or does not parse.
pub fn resolve_pins(dir: &Path) -> Result<Vec<PinResolution>, String> {
    let manifest_path = dir.join(manifest::FILE);
    let contents = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("read {}: {error}", manifest_path.display()))?;
    let parsed = manifest::parse(&contents)?;
    let entries = catalog();
    Ok(parsed
        .skills
        .into_iter()
        .map(|pin| {
            let catalog_entry = find(&entries, &pin.jurisdiction, &pin.practice_area);
            let (resolved, catalog_version) = match catalog_entry {
                Some(entry) if entry.version == pin.version => (true, Some(entry.version.clone())),
                Some(entry) => (false, Some(entry.version.clone())),
                None => (false, None),
            };
            PinResolution {
                jurisdiction: pin.jurisdiction,
                practice_area: pin.practice_area,
                pinned_version: pin.version,
                resolved,
                catalog_version,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{
        catalog, find, kit_version_for, record_kit_version, resolve_pins, run_list, run_show,
        run_status, run_use, scaffold_notation, unresolved_message, PinResolution,
    };

    #[test]
    fn the_catalog_carries_both_seeded_entries() {
        let entries = catalog();
        assert!(
            find(&entries, "NV", "estates").is_some(),
            "nv/estates should be in the catalog: {entries:?}"
        );
        assert!(
            find(&entries, "TX", "probate").is_some(),
            "tx/probate should be in the catalog: {entries:?}"
        );
    }

    #[test]
    fn the_layoff_kit_resolves_and_scaffolds_all_its_notations() {
        let entries = catalog();
        let kit = find(&entries, "NY", "layoff").expect("ny/layoff should be in the catalog");
        assert!(
            !kit.notations.is_empty(),
            "the kit bundles its deliverables: {kit:?}"
        );
        let bundled = rules::template_catalog::bundled_files();
        for code in &kit.notations {
            let found = bundled.iter().any(|(path, _)| {
                std::path::Path::new(path)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    == Some(code.as_str())
            });
            assert!(found, "bundled Notation `{code}` missing from the catalog");
        }
    }

    fn assert_kit_bundles_its_notations(jurisdiction: &str, practice_area: &str) {
        let entries = catalog();
        let kit = find(&entries, jurisdiction, practice_area)
            .unwrap_or_else(|| panic!("{jurisdiction}/{practice_area} should be in the catalog"));
        assert!(
            !kit.notations.is_empty(),
            "the kit bundles its deliverables: {kit:?}"
        );
        let bundled = rules::template_catalog::bundled_files();
        for code in &kit.notations {
            let found = bundled.iter().any(|(path, _)| {
                std::path::Path::new(path)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    == Some(code.as_str())
            });
            assert!(found, "bundled Notation `{code}` missing from the catalog");
        }
    }

    #[test]
    fn the_new_york_document_review_kit_resolves_and_bundles_its_memo() {
        assert_kit_bundles_its_notations("NY", "document_review");
    }

    #[test]
    fn the_new_york_letters_kit_resolves_and_bundles_its_letter() {
        assert_kit_bundles_its_notations("NY", "letters");
    }

    #[test]
    fn the_nevada_document_review_kit_resolves_and_bundles_its_memo() {
        assert_kit_bundles_its_notations("NV", "document_review");
    }

    #[test]
    fn the_nevada_letters_kit_resolves_and_bundles_its_letter() {
        assert_kit_bundles_its_notations("NV", "letters");
    }

    #[test]
    fn the_california_document_review_kit_resolves_and_bundles_its_memo() {
        assert_kit_bundles_its_notations("CA", "document_review");
    }

    #[test]
    fn the_california_letters_kit_resolves_and_bundles_its_letter() {
        assert_kit_bundles_its_notations("CA", "letters");
    }

    #[test]
    fn the_washington_document_review_kit_resolves_and_bundles_its_memo() {
        assert_kit_bundles_its_notations("WA", "document_review");
    }

    #[test]
    fn the_washington_letters_kit_resolves_and_bundles_its_letter() {
        assert_kit_bundles_its_notations("WA", "letters");
    }

    #[test]
    fn the_new_york_uncontested_divorce_kit_resolves_and_bundles_its_notations() {
        assert_kit_bundles_its_notations("NY", "uncontested_divorce");
        let dir = tempfile::tempdir().unwrap();
        scaffold(
            dir.path(),
            concat!(
                "host: www.neonlaw.com\nproject: acme\nskills:\n",
                "  - jurisdiction: NY\n    practice_area: uncontested_divorce\n    version: \"1\"\n",
            ),
        );
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 1);
        assert!(resolutions[0].resolved, "{resolutions:?}");

        let entries = catalog();
        let kit = find(&entries, "NY", "uncontested_divorce").unwrap();
        assert!(kit.body.contains("identifies the spouse it represents"));
        assert!(kit.body.contains("other spouse as the counterparty"));
        assert!(kit.body.contains("pause work outside the agreed scope"));
    }

    #[test]
    fn find_is_case_insensitive_on_jurisdiction() {
        let entries = catalog();
        let upper = find(&entries, "NV", "estates").expect("NV estates resolves");
        let lower = find(&entries, "nv", "estates").expect("nv estates resolves");
        assert_eq!(upper.name, lower.name);
    }

    #[test]
    fn an_unrecognized_jurisdiction_names_the_closest_entries_without_echoing_the_input() {
        // "zz"/"wills" are deliberately not the seeded NV/estates or
        // TX/probate pair, so a coincidental substring match can't hide a
        // regression either way.
        let entries = catalog();
        assert!(find(&entries, "zz", "wills").is_none());
        let message = unresolved_message(&entries, "zz", "wills");
        assert!(
            !message.contains("zz") && !message.contains("wills"),
            "the raw argument must not be echoed back (CodeQL rust/cleartext-logging): {message}"
        );
        assert!(message.contains("NV/estates"), "{message}");
    }

    fn scaffold(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("navigator.yaml"), yaml).unwrap();
    }

    #[test]
    fn kit_version_for_builds_the_recorded_triple_case_insensitively() {
        let resolutions = vec![PinResolution {
            jurisdiction: "NV".to_string(),
            practice_area: "estates".to_string(),
            pinned_version: "1".to_string(),
            resolved: true,
            catalog_version: Some("1".to_string()),
        }];
        assert_eq!(
            kit_version_for(&resolutions, "nv", "estates").as_deref(),
            Some("NV/estates/1")
        );
        assert_eq!(kit_version_for(&resolutions, "tx", "probate"), None);
    }

    #[test]
    fn use_pins_the_entry_and_scaffolds_its_notations() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), "host: www.neonlaw.com\nproject: acme\n");
        let code = run_use(dir.path(), "nv", "estates");
        assert_eq!(code, std::process::ExitCode::SUCCESS);
        let manifest_contents = std::fs::read_to_string(dir.path().join("navigator.yaml")).unwrap();
        assert!(manifest_contents.contains("skills"), "{manifest_contents}");
        assert!(manifest_contents.contains("estates"), "{manifest_contents}");
        assert!(
            dir.path().join("drafts/onboarding__letter.md").is_file(),
            "the bundled onboarding__letter notation should be scaffolded"
        );
    }

    #[test]
    fn use_replaces_the_scaffolds_unedited_stub_but_keeps_a_drafted_letter() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), "host: www.neonlaw.com\nproject: acme\n");
        let (relative, stub) =
            crate::projects::lifecycle::scaffold_draft(crate::projects::lifecycle::ONBOARDING);
        let path = dir.path().join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &stub).unwrap();
        assert_eq!(
            run_use(dir.path(), "nv", "estates"),
            std::process::ExitCode::SUCCESS
        );
        let replaced = std::fs::read_to_string(&path).unwrap();
        assert_ne!(replaced, stub, "the bundled letter replaces the stub");

        std::fs::write(&path, "---\nkind: onboarding\ntitle: Drafted\n---\n").unwrap();
        scaffold_notation(dir.path(), "onboarding__letter").unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("title: Drafted"));
        assert!(!dir.path().join("templates").exists());
    }

    #[test]
    fn an_unreadable_draft_is_refused_without_replacing_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts/onboarding__letter.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = [0xff, 0xfe, b'D', b'r', b'a', b'f', b't'];
        std::fs::write(&path, original).unwrap();

        let result = scaffold_notation(dir.path(), "onboarding__letter");

        assert!(
            std::fs::read(&path).unwrap() == original,
            "an existing Draft must remain byte-identical when it cannot be read"
        );
        assert!(result.is_err(), "the unreadable Draft must be refused");
    }

    #[test]
    fn use_stops_on_a_draft_it_cannot_read_and_an_empty_catalog_names_itself() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), "host: www.neonlaw.com\nproject: acme\n");
        std::fs::create_dir_all(dir.path().join("drafts/onboarding__letter.md")).unwrap();
        assert_eq!(
            run_use(dir.path(), "nv", "estates"),
            std::process::ExitCode::from(2)
        );
        assert!(dir.path().join("drafts/onboarding__letter.md").is_dir());
        assert!(unresolved_message(&[], "nv", "estates").ends_with("the catalog is empty"));
    }

    #[test]
    fn a_second_use_of_the_same_pin_does_not_duplicate_it() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), "host: www.neonlaw.com\nproject: acme\n");
        assert_eq!(
            run_use(dir.path(), "nv", "estates"),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            run_use(dir.path(), "NV", "estates"),
            std::process::ExitCode::SUCCESS
        );
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 1, "{resolutions:?}");
    }

    #[test]
    fn use_of_an_unknown_pair_fails_without_touching_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = "host: www.neonlaw.com\nproject: acme\n";
        scaffold(dir.path(), yaml);
        let code = run_use(dir.path(), "zz", "estates");
        assert_ne!(code, std::process::ExitCode::SUCCESS);
        // A manifest that cannot be written keeps its bytes.
        let path = dir.path().join("navigator.yaml");
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        let code = run_use(dir.path(), "nv", "estates");
        assert_eq!(code, std::process::ExitCode::from(2));
        assert!(!dir.path().join("drafts").exists());
        let after = std::fs::read_to_string(dir.path().join("navigator.yaml")).unwrap();
        assert_eq!(after, yaml, "a failed use must not modify navigator.yaml");
    }

    #[test]
    fn resolve_pins_reports_a_pin_present_at_its_catalog_version() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(
            dir.path(),
            "host: www.neonlaw.com\nproject: acme\nskills:\n  - jurisdiction: NV\n    practice_area: estates\n    version: \"1\"\n",
        );
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 1);
        assert!(resolutions[0].resolved, "{resolutions:?}");
    }

    #[test]
    fn resolve_pins_reports_an_unknown_code_as_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(
            dir.path(),
            "host: www.neonlaw.com\nproject: acme\nskills:\n  - jurisdiction: ZZ\n    practice_area: nowhere\n    version: \"1\"\n",
        );
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 1);
        assert!(!resolutions[0].resolved);
        assert!(resolutions[0].catalog_version.is_none());
    }

    #[test]
    fn resolve_pins_reports_a_stale_version_as_unresolved_naming_both() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(
            dir.path(),
            "host: www.neonlaw.com\nproject: acme\nskills:\n  - jurisdiction: NV\n    practice_area: estates\n    version: \"999\"\n",
        );
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 1);
        assert!(!resolutions[0].resolved);
        assert_eq!(resolutions[0].pinned_version, "999");
        assert_eq!(resolutions[0].catalog_version.as_deref(), Some("1"));
    }

    const TWO_PIN_FIXTURE: &str = concat!(
        "host: www.neonlaw.com\nproject: acme\nskills:\n",
        "  - jurisdiction: NV\n    practice_area: estates\n    version: \"1\"\n",
        "  - jurisdiction: TX\n    practice_area: probate\n    version: \"1\"\n",
    );

    const STALE_PIN_FIXTURE: &str = concat!(
        "host: www.neonlaw.com\nproject: acme\nskills:\n",
        "  - jurisdiction: NV\n    practice_area: estates\n    version: \"999\"\n",
    );

    #[test]
    fn a_fixture_with_two_pins_reports_both_resolvable() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), TWO_PIN_FIXTURE);
        let resolutions = resolve_pins(dir.path()).unwrap();
        assert_eq!(resolutions.len(), 2, "{resolutions:?}");
        assert!(resolutions.iter().all(|r| r.resolved), "{resolutions:?}");
    }

    #[test]
    fn status_and_gate_check_agree_on_the_same_fixture() {
        // `navigator project skill status` (`run_status`, this test) and
        // `navigator project gate --check` (`crate::append_skill_pin_findings`
        // in `cli/src/commands.rs`) both read their verdict from
        // `resolve_pins` — this is the shared-fixture proof ENG-880 asks for:
        // a two-pin fixture reports both resolvable, and a stale pin reports
        // unresolved, the same way on both surfaces because there is only one
        // resolution function.
        let resolvable = tempfile::tempdir().unwrap();
        scaffold(resolvable.path(), TWO_PIN_FIXTURE);
        assert_eq!(
            run_status(resolvable.path()),
            std::process::ExitCode::SUCCESS
        );
        assert!(resolve_pins(resolvable.path())
            .unwrap()
            .iter()
            .all(|r| r.resolved));

        let stale = tempfile::tempdir().unwrap();
        scaffold(stale.path(), STALE_PIN_FIXTURE);
        assert_eq!(run_status(stale.path()), std::process::ExitCode::SUCCESS);
        assert!(!resolve_pins(stale.path()).unwrap()[0].resolved);
    }

    #[test]
    fn list_and_show_read_the_catalog_and_an_unreadable_manifest_is_exit_two() {
        use std::process::ExitCode;
        assert_eq!(run_list(), ExitCode::SUCCESS);
        assert_eq!(run_show("nv", "estates"), ExitCode::SUCCESS);
        assert_eq!(run_show("zz", "wills"), ExitCode::from(1));
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(run_status(empty.path()), ExitCode::from(2));
        assert_eq!(run_use(empty.path(), "nv", "estates"), ExitCode::from(2));
        scaffold(empty.path(), "skills: not-a-list\n");
        assert_eq!(run_use(empty.path(), "nv", "estates"), ExitCode::from(2));
    }

    #[tokio::test]
    async fn the_pinned_kit_version_is_written_through_to_the_live_matter() {
        use crate::projects::test_login::site;
        use wiremock::matchers::{body_json, method, path};
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(serde_json::json!([{"id": id, "code": "acme"}])).await;
        wiremock::Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}")))
            .and(body_json(
                serde_json::json!({"kit_version": "NV/estates/1"}),
            ))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .expect(2)
            .mount(&server)
            .await;
        let pins =
            "skills:\n  - jurisdiction: NV\n    practice_area: estates\n    version: \"1\"\n";
        let dir = tempfile::tempdir().unwrap();
        // No manifest, no matching pin, and no host each leave the live row alone.
        record_kit_version(dir.path(), "nv", "estates").await;
        scaffold(dir.path(), &format!("project: acme\n{pins}"));
        record_kit_version(dir.path(), "nv", "estates").await;
        scaffold(
            dir.path(),
            &format!("host: {}\nproject: acme\n{pins}", server.uri()),
        );
        record_kit_version(dir.path(), "tx", "probate").await;
        record_kit_version(dir.path(), "nv", "estates").await;
        record_kit_version(dir.path(), "NV", "Estates").await;
        // A refused write-through is a warning, never a failed command.
        scaffold(
            dir.path(),
            &format!("host: {}\nproject: absent\n{pins}", server.uri()),
        );
        record_kit_version(dir.path(), "nv", "estates").await;
    }

    #[test]
    fn a_scaffold_blocked_by_an_existing_path_or_an_unknown_code_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let error = scaffold_notation(dir.path(), "no-such-notation").unwrap_err();
        assert!(error.contains("`no-such-notation` not found"), "{error}");
        let drafts = dir.path().join("drafts");
        std::os::unix::fs::symlink(dir.path().join("gone/drafts"), &drafts).unwrap();
        let error = scaffold_notation(dir.path(), "onboarding__letter").unwrap_err();
        assert!(error.starts_with("create "), "{error}");
        std::fs::remove_file(&drafts).unwrap();
        std::fs::create_dir(&drafts).unwrap();
        let target = drafts.join("onboarding__letter.md");
        std::os::unix::fs::symlink(dir.path().join("gone/letter.md"), &target).unwrap();
        let error = scaffold_notation(dir.path(), "onboarding__letter").unwrap_err();
        assert!(error.starts_with("write "), "{error}");
        assert!(error.contains("onboarding__letter.md"), "{error}");
    }
}
