//! The Agent Skills a lawyer's workspace root carries.
//!
//! The workspace root is the directory that holds a lawyer's Project
//! repositories. Work started there spans matters: triaging an inbox, finding
//! which court takes a paper, filing and serving it, researching authority.
//! Every skill here is generic: each instruction holds for any Firm using
//! Navigator. A Firm's own vendors, accounts, people, and voice live in that
//! Firm's companion skills, never in this list.

use include_dir::{include_dir, Dir, DirEntry};

/// The court-filing skill's folder: its `SKILL.md` and one `courts/<name>.md` per surveyed court.
static COURT_FILING: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/skills/court-filing");

/// The files a workspace skill carries beside its `SKILL.md`, as `(path within the skill folder, contents)`.
#[must_use]
pub fn supporting_files(name: &str) -> Vec<(&'static str, &'static str)> {
    fn walk(dir: &'static Dir<'static>, out: &mut Vec<(&'static str, &'static str)>) {
        for entry in dir.entries() {
            match entry {
                DirEntry::Dir(dir) => walk(dir, out),
                DirEntry::File(file) => {
                    let path = file.path().to_str().expect("bundled paths are UTF-8");
                    let contents = file.contents_utf8().expect("bundled skills are UTF-8");
                    if path != "SKILL.md" {
                        out.push((path, contents));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    if name == "court-filing" {
        walk(&COURT_FILING, &mut out);
    }
    out
}

/// `(name, SKILL.md)` for every workspace-level skill, embedded from its canonical file.
pub const WORKSPACE_SKILLS: &[(&str, &str)] = &[
    (
        "browser-handoff",
        include_str!("../../.agents/skills/browser-handoff/SKILL.md"),
    ),
    (
        "calendar-conflict-check",
        include_str!("../../.agents/skills/calendar-conflict-check/SKILL.md"),
    ),
    (
        "california-court-records",
        include_str!("../../.agents/skills/california-court-records/SKILL.md"),
    ),
    (
        "california-second-district-appeal",
        include_str!("../../.agents/skills/california-second-district-appeal/SKILL.md"),
    ),
    (
        "certified-mail",
        include_str!("../../.agents/skills/certified-mail/SKILL.md"),
    ),
    (
        "client-update-email",
        include_str!("../../.agents/skills/client-update-email/SKILL.md"),
    ),
    (
        "efile-and-serve-sync",
        include_str!("../../.agents/skills/efile-and-serve-sync/SKILL.md"),
    ),
    (
        "efiling-systems",
        include_str!("../../.agents/skills/efiling-systems/SKILL.md"),
    ),
    (
        "email-draft",
        include_str!("../../.agents/skills/email-draft/SKILL.md"),
    ),
    (
        "federal-court-records",
        include_str!("../../.agents/skills/federal-court-records/SKILL.md"),
    ),
    (
        "human-readable",
        include_str!("../../.agents/skills/human-readable/SKILL.md"),
    ),
    (
        "legal-authority",
        include_str!("../../.agents/skills/legal-authority/SKILL.md"),
    ),
    (
        "media-transcription",
        include_str!("../../.agents/skills/media-transcription/SKILL.md"),
    ),
    (
        "message-processing",
        include_str!("../../.agents/skills/message-processing/SKILL.md"),
    ),
    (
        "navigator-fleet-bump",
        include_str!("../../.agents/skills/navigator-fleet-bump/SKILL.md"),
    ),
    (
        "navigator-version-bump",
        include_str!("../../.agents/skills/navigator-version-bump/SKILL.md"),
    ),
    (
        "nevada-court-records",
        include_str!("../../.agents/skills/nevada-court-records/SKILL.md"),
    ),
    (
        "nyc-special-education-hearings",
        include_str!("../../.agents/skills/nyc-special-education-hearings/SKILL.md"),
    ),
    (
        "onboarding-retainer",
        include_str!("../../.agents/skills/onboarding-retainer/SKILL.md"),
    ),
    super::PUSH_CHANGES,
    (
        "signer-identity",
        include_str!("../../.agents/skills/signer-identity/SKILL.md"),
    ),
    (
        "texas-court-records",
        include_str!("../../.agents/skills/texas-court-records/SKILL.md"),
    ),
    (
        "texas-entity-lookup",
        include_str!("../../.agents/skills/texas-entity-lookup/SKILL.md"),
    ),
    ("today", include_str!("../../.agents/skills/today/SKILL.md")),
    (
        "triage",
        include_str!("../../.agents/skills/triage/SKILL.md"),
    ),
    (
        "triage-email",
        include_str!("../../.agents/skills/triage-email/SKILL.md"),
    ),
    (
        "washington-court-records",
        include_str!("../../.agents/skills/washington-court-records/SKILL.md"),
    ),
    (
        "case-timeline",
        include_str!("../../.agents/skills/case-timeline/SKILL.md"),
    ),
    (
        "client-council",
        include_str!("../../.agents/skills/client-council/SKILL.md"),
    ),
    (
        "council",
        include_str!("../../.agents/skills/council/SKILL.md"),
    ),
    (
        "court-filing",
        include_str!("../skills/court-filing/SKILL.md"),
    ),
    (
        "court-filing-drafts",
        include_str!("../../.agents/skills/court-filing-drafts/SKILL.md"),
    ),
    ("ocr", include_str!("../../.agents/skills/ocr/SKILL.md")),
    (
        "record-search",
        include_str!("../../.agents/skills/record-search/SKILL.md"),
    ),
    (
        "word-editing",
        include_str!("../../.agents/skills/word-editing/SKILL.md"),
    ),
    (
        "kern-county-california",
        include_str!("../../.agents/skills/kern-county-california/SKILL.md"),
    ),
];

/// Workspace skills that Project checkouts can still carry as previously synced copies.
pub const MIGRATED_WORKSPACE_SKILLS: &[&str] = &[
    "browser-handoff",
    "calendar-conflict-check",
    "case-timeline",
    "client-council",
    "council",
    "court-filing-drafts",
    "human-readable",
    "message-processing",
    "ocr",
    "record-search",
    "word-editing",
];

#[cfg(test)]
mod tests {
    use super::{supporting_files, WORKSPACE_SKILLS};
    use std::collections::HashSet;

    /// The `name:` a skill's frontmatter declares.
    fn frontmatter_name(contents: &str) -> Option<String> {
        let (frontmatter, _) = rules::frontmatter::split(contents)?;
        let parsed: serde_yaml::Value = serde_yaml::from_str(frontmatter).ok()?;
        parsed["name"].as_str().map(str::to_owned)
    }

    #[test]
    fn every_workspace_skill_declares_its_own_name_once() {
        let mut seen = HashSet::new();
        for (name, contents) in WORKSPACE_SKILLS {
            assert_eq!(frontmatter_name(contents).as_deref(), Some(*name));
            assert!(
                seen.insert(*name),
                "{name} is listed twice in the workspace catalog"
            );
            if let Some((_, checkout_contents)) = crate::SYNCED_SKILLS
                .iter()
                .find(|(checkout_name, _)| checkout_name == name)
            {
                assert_eq!(contents, checkout_contents, "{name} differs by scope");
            }
        }
    }

    #[test]
    fn court_filing_carries_one_file_per_court_and_no_other_skill_does() {
        let courts = supporting_files("court-filing");
        assert!(courts.len() > 150, "only {} court files", courts.len());
        for (path, contents) in courts {
            let name = path
                .strip_prefix("courts/")
                .and_then(|rest| rest.strip_suffix(".md"))
                .unwrap_or_default();
            assert!(!name.is_empty(), "{path} is not courts/<name>.md");
            assert_eq!(frontmatter_name(contents).as_deref(), Some(name));
        }
        assert!(supporting_files("deadline").is_empty());
    }
}
