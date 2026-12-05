//! The Agent Skills a lawyer's workspace root carries.
//!
//! The workspace root is the directory that holds a lawyer's Project
//! repositories. Work started there spans matters: triaging an inbox, finding
//! which court takes a paper, filing and serving it, researching authority.
//! Every skill here is generic: each instruction holds for any Firm using
//! Navigator. A Firm's own vendors, accounts, people, and voice live in that
//! Firm's companion skills, never in this list.

/// `(name, SKILL.md)` for every workspace-level skill, embedded from its canonical file.
pub const WORKSPACE_SKILLS: &[(&str, &str)] = &[
    (
        "arag-cases",
        include_str!("../../.agents/skills/arag-cases/SKILL.md"),
    ),
    (
        "arag-consult-only",
        include_str!("../../.agents/skills/arag-consult-only/SKILL.md"),
    ),
    (
        "arag-consult-unaccepted",
        include_str!("../../.agents/skills/arag-consult-unaccepted/SKILL.md"),
    ),
    (
        "benton-county-wa-efiling",
        include_str!("../../.agents/skills/benton-county-wa-efiling/SKILL.md"),
    ),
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
        "california-oah-special-ed-filing",
        include_str!("../../.agents/skills/california-oah-special-ed-filing/SKILL.md"),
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
        "clark-county-nv-efiling",
        include_str!("../../.agents/skills/clark-county-nv-efiling/SKILL.md"),
    ),
    (
        "clark-county-wa-efiling",
        include_str!("../../.agents/skills/clark-county-wa-efiling/SKILL.md"),
    ),
    (
        "client-update-email",
        include_str!("../../.agents/skills/client-update-email/SKILL.md"),
    ),
    (
        "cowlitz-county-wa-district-filing",
        include_str!("../../.agents/skills/cowlitz-county-wa-district-filing/SKILL.md"),
    ),
    (
        "delaware-bankruptcy-ecf",
        include_str!("../../.agents/skills/delaware-bankruptcy-ecf/SKILL.md"),
    ),
    (
        "douglas-county-nv-filing",
        include_str!("../../.agents/skills/douglas-county-nv-filing/SKILL.md"),
    ),
    (
        "efile-and-serve-sync",
        include_str!("../../.agents/skills/efile-and-serve-sync/SKILL.md"),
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
        "harris-county-tx-efiling",
        include_str!("../../.agents/skills/harris-county-tx-efiling/SKILL.md"),
    ),
    (
        "human-readable",
        include_str!("../../.agents/skills/human-readable/SKILL.md"),
    ),
    (
        "kern-county-family-efiling",
        include_str!("../../.agents/skills/kern-county-family-efiling/SKILL.md"),
    ),
    (
        "legal-authority",
        include_str!("../../.agents/skills/legal-authority/SKILL.md"),
    ),
    (
        "legal-plan-acceptance",
        include_str!("../../.agents/skills/legal-plan-acceptance/SKILL.md"),
    ),
    (
        "legal-writing",
        include_str!("../../.agents/skills/legal-writing/SKILL.md"),
    ),
    (
        "legalease-claims",
        include_str!("../../.agents/skills/legalease-claims/SKILL.md"),
    ),
    (
        "los-angeles-superior-efiling",
        include_str!("../../.agents/skills/los-angeles-superior-efiling/SKILL.md"),
    ),
    (
        "mercury-receipt-matching",
        include_str!("../../.agents/skills/mercury-receipt-matching/SKILL.md"),
    ),
    (
        "message-processing",
        include_str!("../../.agents/skills/message-processing/SKILL.md"),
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
        "nevada-justice-court-filing",
        include_str!("../../.agents/skills/nevada-justice-court-filing/SKILL.md"),
    ),
    (
        "northern-district-california-ecf",
        include_str!("../../.agents/skills/northern-district-california-ecf/SKILL.md"),
    ),
    (
        "nye-county-nv-filing",
        include_str!("../../.agents/skills/nye-county-nv-filing/SKILL.md"),
    ),
    (
        "nyc-special-education-hearings",
        include_str!("../../.agents/skills/nyc-special-education-hearings/SKILL.md"),
    ),
    (
        "onboarding-retainer",
        include_str!("../../.agents/skills/onboarding-retainer/SKILL.md"),
    ),
    (
        "outlook-triage",
        include_str!("../../.agents/skills/outlook-triage/SKILL.md"),
    ),
    super::PUSH_CHANGES,
    (
        "records-subpoena",
        include_str!("../../.agents/skills/records-subpoena/SKILL.md"),
    ),
    (
        "san-luis-obispo-civil-efiling",
        include_str!("../../.agents/skills/san-luis-obispo-civil-efiling/SKILL.md"),
    ),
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
        "triage-email",
        include_str!("../../.agents/skills/triage-email/SKILL.md"),
    ),
    (
        "washington-court-records",
        include_str!("../../.agents/skills/washington-court-records/SKILL.md"),
    ),
    (
        "washington-oah-special-ed-filing",
        include_str!("../../.agents/skills/washington-oah-special-ed-filing/SKILL.md"),
    ),
    (
        "washington-superior-court-efiling",
        include_str!("../../.agents/skills/washington-superior-court-efiling/SKILL.md"),
    ),
    (
        "washoe-county-nv-efiling",
        include_str!("../../.agents/skills/washoe-county-nv-efiling/SKILL.md"),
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
        "court-filing-drafts",
        include_str!("../../.agents/skills/court-filing-drafts/SKILL.md"),
    ),
    (
        "legal-council",
        include_str!("../../.agents/skills/legal-council/SKILL.md"),
    ),
    ("ocr", include_str!("../../.agents/skills/ocr/SKILL.md")),
    (
        "opposing-communication-review",
        include_str!("../../.agents/skills/opposing-communication-review/SKILL.md"),
    ),
    (
        "record-search",
        include_str!("../../.agents/skills/record-search/SKILL.md"),
    ),
    (
        "word-editing",
        include_str!("../../.agents/skills/word-editing/SKILL.md"),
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
    "legal-council",
    "legal-writing",
    "message-processing",
    "ocr",
    "opposing-communication-review",
    "record-search",
    "word-editing",
];

#[cfg(test)]
mod tests {
    use super::WORKSPACE_SKILLS;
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
}
