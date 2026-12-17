//! Regression coverage for safeguards and current commands in the canonical Project contract.

const AGENT_CONTRACT: &str = include_str!("../src/projects/agent_contract.md");

fn unwrapped(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn canonical_contract_preserves_project_boundaries_and_current_tool_guidance() {
    for required in [
        "navigator project sync",
        "navigator project gate",
        "`client:` lens",
        "navigator glossary list",
        "navigator glossary show \"<Term>\"",
        "Use available MCP servers and the `navigator` CLI",
        "Document bytes, archived authorities, and answers go through Navigator and never into Git.",
        "Use placeholders for client data and matter facts",
        "Google Drive** — meeting notes, transcripts, and large document intake.",
        "Keep client identities and matter facts out of",
        "notes/HANDOFF-<topic>.md.local",
        "never append a contradiction",
        "## Final documents only",
        "Never deliver a fill-in-the-blank document",
        "Matter Pages",
        "do not\nwrite application code",
    ] {
        assert!(
            unwrapped(AGENT_CONTRACT).contains(&unwrapped(required)),
            "canonical contract is missing required guidance: {required}"
        );
    }

    for retired_detail in [
        "verify` job",
        "documents` job",
        "project gate --ci",
        "--check --ci",
    ] {
        assert!(
            !AGENT_CONTRACT.contains(retired_detail),
            "canonical contract contains volatile CI implementation detail: {retired_detail}"
        );
    }
}

#[test]
fn canonical_contract_makes_all_email_draft_only() {
    for required in [
        "## Critical: email is draft-only",
        "Every email must remain a draft.",
        "An agent never sends, replies to, or forwards email.",
        "The lawyer reviews each draft",
        "and sends it personally.",
    ] {
        assert!(
            unwrapped(AGENT_CONTRACT).contains(&unwrapped(required)),
            "canonical contract is missing critical email guidance: {required}"
        );
    }
}

/// Feedback filed in an outside tracker is scrubbed locally first.
#[test]
fn contract_requires_pii_removal_before_filing_feedback() {
    for required in [
        "Remove personal and matter identifiers",
        "`<claim number>`",
        "navigator project feedback-check",
    ] {
        assert!(
            unwrapped(AGENT_CONTRACT).contains(&unwrapped(required)),
            "AGENTS.md missing {required:?}"
        );
    }
}

/// The per-Project branch contract, stated in the canonical `AGENTS.md` every
/// Project repository syncs and in the repository contract doc. The forge
/// enforces it; a hook is a convenience, so neither surface names one as the
/// enforcement.
#[test]
fn both_surfaces_state_the_branch_contract() {
    let doc = include_str!("../../docs/project-repositories.md");
    for (surface, contents) in [("AGENTS.md", AGENT_CONTRACT), ("docs", doc)] {
        for required in ["`main` is the only long-lived branch", "convenience only"] {
            assert!(
                contents.contains(required),
                "{surface} is missing the branch contract's {required:?}"
            );
        }
        assert!(
            !contents.contains("hooks install"),
            "{surface} names a hook installer that does not exist"
        );
    }
    for required in [
        "squash-merged",
        "deleted on merge",
        "Open pull requests ready for review by default",
        "merges a ready pull request when its required checks pass",
        "if the merge is not scheduled, inspect and report the blocker",
        "retain `visibility: internal`",
        "visibility: client",
        "`client:` lens",
        "Deadline",
    ] {
        assert!(
            unwrapped(AGENT_CONTRACT).contains(&unwrapped(required)),
            "AGENTS.md missing {required:?}"
        );
    }
    assert!(!AGENT_CONTRACT.contains("gh pr merge"));
    assert!(!AGENT_CONTRACT.contains("autoMergeRequest"));
    assert!(!doc.contains("gh pr merge"));
    for required in [
        "squash-merged",
        "Open pull requests ready for review by default",
        "schedules Forgejo's merge when checks succeed",
        "The required check is `gate / gate (pull_request)`, which runs `navigator project gate`",
        "retain `visibility: internal`",
        "visibility: client",
        "Claude Code Gmail send, reply and forward tools while preserving draft creation",
        "Deadline",
        "`hudson ops forgejo setup` reconciles each repository's `main` protection",
        "Forgejo",
    ] {
        assert!(
            doc.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(required),
            "docs missing {required:?}"
        );
    }
}
