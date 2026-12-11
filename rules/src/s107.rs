//! `S107` — a court-filing Agent Skill declares searchable metadata.
//!
//! Every `.agents/skills/<name>/SKILL.md` whose name ends in `-efiling`,
//! `-filing`, or `-ecf` declares `metadata.kind`, and a `court-filing` card
//! declares its jurisdiction, court, e-filing system, vendor, whether
//! e-filing is mandatory, and its pleading frame, each from the closed lists
//! in [`crate::court_filing`]. That is what lets `navigator skill list --vendor
//! tyler` find every Tyler court.

use crate::{court_filing, frontmatter, Rule, SourceFile, Violation};

pub struct S107CourtFilingMetadata;

impl S107CourtFilingMetadata {
    pub const CODE: &'static str = "S107";
}

/// The skill directory name when `path` is an Agent Skill's `SKILL.md`.
fn skill_name(path: &str) -> Option<&str> {
    let rest = path.split(".agents/skills/").nth(1)?;
    let (name, file) = rest.split_once('/')?;
    (file == "SKILL.md").then_some(name)
}

impl Rule for S107CourtFilingMetadata {
    fn code(&self) -> &'static str {
        Self::CODE
    }

    fn description(&self) -> &'static str {
        "A court-filing Agent Skill declares its court, e-filing system, vendor, and pleading paper"
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        let path = file.path.to_string_lossy().replace('\\', "/");
        let Some(name) = skill_name(&path) else {
            return Vec::new();
        };
        let metadata = frontmatter::extract(&file.contents).and_then(court_filing::metadata);
        court_filing::problems(name, metadata.as_deref())
            .into_iter()
            .map(|message| Violation {
                code: Self::CODE,
                path: file.path.clone(),
                line: 1,
                range: crate::line_byte_range(&file.contents, 1),
                message,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn lint(path: &str, contents: &str) -> Vec<Violation> {
        S107CourtFilingMetadata.lint(&SourceFile {
            path: PathBuf::from(path),
            contents: contents.to_string(),
        })
    }

    #[test]
    fn a_filing_skill_without_metadata_is_flagged() {
        let found = lint(
            ".agents/skills/kern-county-ca-efiling/SKILL.md",
            "---\nname: kern-county-ca-efiling\ndescription: x\n---\n\n# Kern\n",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "S107");
    }

    #[test]
    fn other_files_and_skills_are_silent() {
        let body = "---\nname: email-draft\ndescription: x\n---\n";
        assert!(lint(".agents/skills/email-draft/SKILL.md", body).is_empty());
        assert!(lint("docs/kern-county-ca-efiling.md", body).is_empty());
        assert!(lint(".agents/skills/kern-county-ca-efiling/notes.md", body).is_empty());
    }

    #[test]
    fn a_declared_card_passes() {
        let body = "---\nname: kern-county-ca-efiling\ndescription: x\nmetadata:\n  kind: court-filing\n  \
            jurisdiction: CA\n  county: Kern\n  court: Superior Court of California, County of Kern\n  \
            efiling-system: california-efsp\n  vendor: tyler\n  efiling-mandatory: unknown\n  \
            pleading-paper: numbered_rail_trial\n---\n";
        assert!(lint(".agents/skills/kern-county-ca-efiling/SKILL.md", body).is_empty());
    }
}
