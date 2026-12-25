//! Sandbox skills: vendored Legal Aid Plugin instruction files, loaded per
//! Legal Sandbox session.
//!
//! The files under `../vendor/legal-aid-plugin/skills/` are open-source
//! (Apache-2.0) markdown instructions from `LawDroid`'s Legal Aid Plugin. They
//! are embedded with `include_str!` at compile time — no filesystem paths, no
//! `LawDroid` service, no client data. A missing skill id degrades to "no
//! skill", never an error.

use std::collections::HashSet;

/// Identifier for one vendored sandbox skill, e.g. `"draft"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SkillId(String);

impl SkillId {
    pub fn new(id: impl Into<String>) -> Self {
        SkillId(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SkillId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One vendored skill: frontmatter metadata plus the full markdown body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSkill {
    pub id: SkillId,
    pub name: String,
    pub description: String,
    /// The complete `SKILL.md` contents, frontmatter included. This is the
    /// text a model gateway renders into the session's system context.
    pub markdown: &'static str,
}

const DRAFT: &str = include_str!("../../vendor/legal-aid-plugin/skills/draft/SKILL.md");
const RESEARCH_START: &str =
    include_str!("../../vendor/legal-aid-plugin/skills/research-start/SKILL.md");
const ELIGIBILITY_SCREENING: &str =
    include_str!("../../vendor/legal-aid-plugin/skills/eligibility-screening/SKILL.md");

/// Every vendored skill, in catalog order.
pub fn catalog() -> &'static [SandboxSkill] {
    static CATALOG: std::sync::OnceLock<[SandboxSkill; 3]> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        [
            skill("draft", DRAFT),
            skill("research-start", RESEARCH_START),
            skill("eligibility-screening", ELIGIBILITY_SCREENING),
        ]
    })
}

const DIVORCE_CLIENT_QUESTIONS: &str =
    include_str!("../workspace/divorce-client-questions/SKILL.md");

/// First-party skills a Brand's Matter Workspace may load, under
/// `../workspace/<id>/SKILL.md`. A Brand declares which of these its workspace
/// loads; see `store::matter_workspace::WORKSPACE_SKILLS`.
pub fn workspace_catalog() -> &'static [SandboxSkill] {
    static CATALOG: std::sync::OnceLock<[SandboxSkill; 1]> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| [skill("divorce-client-questions", DIVORCE_CLIENT_QUESTIONS)])
}

/// Resolve every id against the [`workspace_catalog`]. Unlike the Legal
/// Sandbox, a Matter Workspace fails closed: the first unknown id is
/// returned as the error.
///
/// # Errors
///
/// The first id the catalog does not hold.
pub fn resolve_workspace(ids: &[SkillId]) -> Result<Vec<&'static SandboxSkill>, SkillId> {
    ids.iter()
        .map(|id| {
            workspace_catalog()
                .iter()
                .find(|skill| skill.id == *id)
                .ok_or_else(|| id.clone())
        })
        .collect()
}

fn skill(id: &str, markdown: &'static str) -> SandboxSkill {
    let (name, description) = parse_frontmatter(markdown);
    SandboxSkill {
        id: SkillId::new(id),
        name,
        description,
        markdown,
    }
}

/// Extract `name` and `description` from the YAML frontmatter of a vendored
/// SKILL.md. Unknown metadata falls back to the id-shaped defaults so a
/// malformed upstream file degrades rather than panics.
fn parse_frontmatter(markdown: &str) -> (String, String) {
    let mut name = String::new();
    let mut description = String::new();
    if let Some(rest) = markdown.strip_prefix("---\n") {
        for line in rest.split('\n').take_while(|l| *l != "---") {
            if let Some(v) = line.strip_prefix("name:") {
                name = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("description:") {
                // Multi-line YAML block scalars: keep the first line; the
                // full text is in `markdown` anyway.
                description = v.trim().to_string();
            }
        }
    }
    (name, description)
}

/// Look up one skill by id. `None` for unknown ids — the caller renders no
/// skill rather than erroring.
#[must_use]
pub fn get(id: &SkillId) -> Option<&'static SandboxSkill> {
    catalog().iter().find(|s| s.id == *id)
}

/// Render the selected skills into system-context text. Unknown ids in the
/// request are skipped silently — a session with only unknown ids gets an
/// empty context, never an error.
#[must_use]
pub fn render_system_context(skill_ids: &[SkillId]) -> String {
    let requested: HashSet<&SkillId> = skill_ids.iter().collect();
    let headed = |heading: &'static str| {
        move |skill: &SandboxSkill| {
            format!("# {heading} skill: {}\n\n{}", skill.name, skill.markdown)
        }
    };
    let sections: Vec<String> = catalog()
        .iter()
        .filter(|skill| requested.contains(&skill.id))
        .map(headed("Legal Sandbox"))
        .chain(
            workspace_catalog()
                .iter()
                .filter(|skill| requested.contains(&skill.id))
                .map(headed("Matter Workspace")),
        )
        .collect();
    sections.join("\n\n---\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_without_frontmatter_keeps_its_id_and_body() {
        let bare = skill("sample", "# Sample\n");
        assert_eq!(bare.id.to_string(), "sample");
        assert_eq!((bare.name.as_str(), bare.description.as_str()), ("", ""));
        assert_eq!(bare.markdown, "# Sample\n");
        let titled = "---\nname: Sample\nlicense: MIT\ndescription: One line\n---\nname: body\n";
        let titled = skill("sample", titled);
        assert_eq!(
            (titled.name.as_str(), titled.description.as_str()),
            ("Sample", "One line")
        );
    }
}
