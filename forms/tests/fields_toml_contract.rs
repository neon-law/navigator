//! Offline contract for the 30 tracked `.fields.toml` maps (ENG-1513).
//!
//! A `.fields.toml` map plus its sibling `.fields` manifest jointly record
//! the original official blank's field names: every name the map maps was
//! renamed to its questionnaire target, and every name the map does not
//! carry was renamed into the `unmapped__` namespace. That makes the pair
//! of files a name-ledger the suite can reconcile offline — no blank bytes,
//! no network: the blank is never in the tree, and the official blank is
//! checked by the opt-in `hudson forms verify-source` (`workflow_dispatch`
//! only), never here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use forms::fieldmap::parse_field_map;
use store::courts::Court;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("forms crate sits one level under the workspace root")
        .to_path_buf()
}

/// The forms shelf: every `.fields.toml` under the U.S. forms tree, with
/// its code and the sibling manifest's names.
struct FieldMapFile {
    code: String,
    path: PathBuf,
    manifest: BTreeSet<String>,
}

fn collect_field_maps(dir: &Path, out: &mut Vec<FieldMapFile>) {
    for entry in std::fs::read_dir(dir).expect("read forms-shelf directory") {
        let path = entry.expect("read forms-shelf entry").path();
        if path.is_dir() {
            collect_field_maps(&path, out);
        } else if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".fields.toml"))
        {
            let raw = std::fs::read_to_string(&path).expect("read .fields.toml sidecar");
            let map =
                parse_field_map(&raw).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let manifest_path = {
                // `with_extension` would replace only `.toml` and produce
                // `<code>.fields.fields`; the re-author writes `<code>.fields`.
                let name = path
                    .file_name()
                    .expect("the walk yields file entries")
                    .to_string_lossy();
                let stem = name.strip_suffix(".fields.toml").expect("matched suffix");
                path.with_file_name(format!("{stem}.fields"))
            };
            let manifest: BTreeSet<String> = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|error| {
                    panic!("{}: cannot read manifest: {error}", manifest_path.display())
                })
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_string)
                .collect();
            out.push(FieldMapFile {
                code: map.form_code.clone(),
                path: path.clone(),
                manifest,
            });
        }
    }
}

/// Filing offices that are agencies rather than courts — the same list the
/// court-registry guard uses. An agency form never joins `COURT_SEEDS`.
const AGENCY_OFFICES: &[&str] = &["irs", "state", "state_bar", "uscis"];

/// The office segment identifies the filing authority, even when a later
/// segment versions an asset — the same rule `cli/tests/court_registry.rs`
/// applies, so both guards read the shelf identically.
fn registry_office(object_path: &str) -> &str {
    let mut parts = object_path
        .strip_prefix("forms/united_states/")
        .expect("government forms are on the U.S. forms shelf")
        .split('/');
    let _jurisdiction = parts.next().expect("forms carry a jurisdiction segment");
    parts
        .next()
        .expect("the form shelf identifies its filing office")
}

/// The registry as parsed by its typed module — the same parse the
/// compile-time consumers run.
fn court_registry() -> Vec<Court> {
    store::courts::embedded().expect("shipped court registry parses and validates")
}

/// The shelf's `.fields.toml` maps, with each map joined to its registry
/// form (and, for court forms, its `COURT_SEEDS` row).
struct JoinedMap {
    file: FieldMapFile,
    office: String,
}

fn joined_maps() -> Vec<JoinedMap> {
    let mut files = Vec::new();
    collect_field_maps(&repo_root().join("templates/notations/forms"), &mut files);
    let by_code: BTreeMap<String, forms::FormMeta> = forms::registry()
        .expect("vendored form registry loads")
        .into_iter()
        .map(|form| (form.code.to_string(), form))
        .collect();
    files
        .into_iter()
        .map(|file| {
            let form = by_code.get(&file.code).unwrap_or_else(|| {
                panic!(
                    "`{}`: a `.fields.toml` map exists but `{}` is not in the \
                     vendored forms registry",
                    file.code,
                    file.path.display()
                )
            });
            JoinedMap {
                file,
                office: registry_office(form.object_path).to_string(),
            }
        })
        .collect()
}

#[test]
fn every_fields_toml_resolves_in_the_vendored_registry() {
    let maps = joined_maps();
    assert!(
        maps.len() >= 30,
        "expected at least 30 `.fields.toml` maps on the forms shelf, found {}",
        maps.len()
    );
}

/// A court form's map must join a `COURT_SEEDS` row whose `sha256` pin is
/// the vendored pin: the registry row and the vendored asset are the same
/// truth, and a drift between them is exactly the stale-map failure
/// ENG-1513 exists to catch. Agency forms (IRS) join by code only.
#[test]
fn court_form_maps_join_a_registry_row_with_the_vendored_pin() {
    let courts = court_registry();
    let by_code: BTreeMap<String, (&Court, &store::courts::CourtForm)> = courts
        .iter()
        .flat_map(|court| {
            court
                .forms
                .iter()
                .map(move |form| (form.code.clone(), (court, form)))
        })
        .collect();

    for joined in joined_maps() {
        let code = joined.file.code.clone();
        if AGENCY_OFFICES.contains(&joined.office.as_str()) {
            continue;
        }
        let (court, form) = by_code.get(&code).unwrap_or_else(|| {
            panic!(
                "`{code}` is vendored as a court form but has no entry in \
                 store/src/court_seeds.rs under court `{}`",
                joined.office
            )
        });
        assert_eq!(
            court.key, joined.office,
            "`{code}` must resolve to its filing authority"
        );
        let vendored = forms::registry()
            .expect("vendored form registry loads")
            .into_iter()
            .find(|form| form.code == code)
            .expect("joined from the registry");
        assert_eq!(
            form.sha256,
            vendored.pinned_sha256(),
            "`{code}` under `{}`: the registry row's sha256 must be the \
             vendored pin — re-vendor or re-pin, never let them drift",
            court.key
        );
    }
}

/// The name ledger itself: for every tracked map,
///
/// - a mapped rule name must NOT appear as `unmapped__{name}` in the
///   sibling manifest — the manifest recording it as unmapped proves the
///   re-author never consumed the mapping;
/// - conversely, every `unmapped__X` manifest entry must be accounted
///   for: `X` is a rule name the map consumed (the transform renames it
///   away from `unmapped__`, so the pairing means the manifest is stale)
///   or the pair of files does not jointly account for that original
///   field.
#[test]
fn mapped_names_and_unmapped_manifest_entries_reconcile() {
    for joined in joined_maps() {
        let code = &joined.file.code;
        let raw = std::fs::read_to_string(&joined.file.path).expect("read .fields.toml sidecar");
        let map = parse_field_map(&raw)
            .unwrap_or_else(|error| panic!("{}: {error}", joined.file.path.display()));
        let mut rule_names = BTreeSet::new();
        for rule in &map.field {
            assert!(
                rule_names.insert(rule.name.as_str()),
                "{code}: {}: duplicate mapping rule for one field name",
                rule.name
            );
        }
        for name in &rule_names {
            let unmapped = format!("{}{name}", forms::UNMAPPED_PREFIX);
            assert!(
                !joined.file.manifest.contains(&unmapped),
                "{code}: {name}: mapped field is recorded as {unmapped} in the \
                 manifest — the mapping never took; re-run `hudson forms re-author \
                 {code}` and re-vendor"
            );
        }
        for entry in &joined.file.manifest {
            let Some(original) = entry.strip_prefix(forms::UNMAPPED_PREFIX) else {
                continue;
            };
            assert!(
                !rule_names.contains(original),
                "{code}: {entry}: manifest records a mapped field as unmapped — \
                 the map's rule for `{original}` and this manifest entry cannot \
                 both be true; re-run `hudson forms re-author {code}`"
            );
        }
    }
}
