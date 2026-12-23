//! Court-filing skill profile guard (LAW-709): every agent skill that
//! declares `kind: court-filing` and a `court-key` must resolve that key
//! in the shipped court registry (`store::court_seeds::COURT_SEEDS`) and
//! carry the three profile sections — Common motions, Notices, Service
//! and proof of service. A profile for a court that leaves the registry,
//! or a section renamed out of contract, fails here exactly the way an
//! orphaned template does in `court_registry.rs`. The guard checks
//! structure, not legal accuracy: accuracy comes from the court-published
//! sources each profile cites. The coverage test reports court-filing
//! skills without a catalog.

use std::path::{Path, PathBuf};

use store::courts;

/// The three profile sections every `court-key`-carrying court-filing
/// skill must contain, as rendered headings.
const PROFILE_SECTIONS: [&str; 3] = [
    "## Common motions",
    "## Notices",
    "## Service and proof of service",
];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("cli crate lives below the repo root")
        .to_path_buf()
}

/// The YAML frontmatter block of a skill file, without its `---` fences.
fn frontmatter(body: &str) -> Option<&str> {
    let rest = body.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

/// A metadata value from the frontmatter, matched on a
/// leading-whitespace-indented `key: value` line.
fn metadata_value(front: &str, key: &str) -> Option<String> {
    front
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(key))
        .filter_map(|value| value.strip_prefix(':'))
        .map(str::trim)
        .map(str::to_string)
        .next()
}

/// One court-filing skill that declares a `court-key`.
struct Profile {
    name: String,
    body: String,
    court_key: Option<String>,
}

fn profiles(root: &Path) -> Vec<Profile> {
    let mut out = Vec::new();
    let courts = root.join("project-scaffold/skills/court-filing/courts");
    let entries = std::fs::read_dir(&courts).expect("read the court files");
    for entry in entries {
        let path = entry.expect("read court entry").path();
        let Ok(body) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Some(front) = frontmatter(&body) else {
            continue;
        };
        let kind = metadata_value(front, "kind");
        if kind.as_deref() != Some("court-filing") {
            continue;
        }
        let court_key = metadata_value(front, "court-key");
        let name = path
            .file_stem()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        out.push(Profile {
            name,
            body,
            court_key,
        });
    }
    out
}

#[test]
fn every_profile_court_key_resolves_in_the_court_registry() {
    let keys: Vec<String> = courts::embedded()
        .expect("shipped court registry parses and validates")
        .into_iter()
        .map(|court| court.key)
        .collect();
    for profile in profiles(&repo_root()) {
        let Some(court_key) = profile.court_key else {
            continue;
        };
        assert!(
            keys.contains(&court_key),
            "skill {}: court-key `{}` does not resolve in COURT_SEEDS",
            profile.name,
            court_key
        );
    }
}

#[test]
fn every_profile_carries_the_three_sections() {
    for profile in profiles(&repo_root()) {
        if profile.court_key.is_none() {
            continue;
        }
        for section in PROFILE_SECTIONS {
            assert!(
                profile.body.contains(section),
                "skill {}: missing section \"{}\"",
                profile.name,
                section
            );
        }
    }
}

#[test]
fn report_uncataloged_court_filing_skills() {
    let skills = profiles(&repo_root());
    for (skill, key) in [
        ("benton-county-wa-efiling", "benton_county_superior_court"),
        ("clark-county-wa-efiling", "clark_county_superior_court"),
        (
            "clark-county-wa-district-filing",
            "clark_county_district_court",
        ),
        ("clark-county-nv-efiling", "eighth_judicial_district_court"),
        ("king-county-wa-efiling", "king_county_superior_court"),
        ("las-vegas-justice-court-filing", "las_vegas_justice_court"),
        ("los-angeles-superior-efiling", "los_angeles_superior_court"),
        ("pierce-county-wa-efiling", "pierce_county_superior_court"),
        ("washoe-county-nv-efiling", "second_judicial_district_court"),
    ] {
        let catalog = skills.iter().find(|row| row.name == skill);
        assert_eq!(catalog.and_then(|row| row.court_key.as_deref()), Some(key));
    }
    let mut uncataloged: Vec<_> = skills
        .iter()
        .filter(|row| row.court_key.is_none())
        .map(|row| row.name.as_str())
        .collect();
    uncataloged.sort_unstable();
    println!("{} court-filing skills need a catalog", uncataloged.len());
    for skill in uncataloged {
        println!("{skill}");
    }
}
