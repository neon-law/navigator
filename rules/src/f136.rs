//! `N136` — an onboarding Draft collects the client's signature.
//!
//! An engagement is official only once the client signs it through the
//! Firm's `DocuSign` (LAW-170). A `kind: onboarding` Draft without a
//! `{{client.signature}}` anchor, or without a `sent_for_signature` state,
//! renders an envelope whose only signer is the Firm; completing it looks
//! like an executed engagement (LAW-657). The gate refuses the Draft here,
//! and the portal refuses to approve a Notation opened from one through
//! [`onboarding_client_signature_gap`].

use crate::{frontmatter, line_byte_range, Kind, Rule, SourceFile, Violation};

pub struct F136OnboardingClientSignature;

impl F136OnboardingClientSignature {
    pub const CODE: &'static str = "N136";
}

/// Why a `kind: onboarding` source cannot collect the client's signature,
/// or `None` when it can or is not an onboarding.
#[must_use]
pub fn onboarding_client_signature_gap(contents: &str) -> Option<&'static str> {
    let fm = frontmatter::extract(contents)?;
    if frontmatter::field(fm, "kind").as_deref() != Some(Kind::Onboarding.as_str()) {
        return None;
    }
    let client_signs = crate::signature_placeholders(contents)
        .iter()
        .any(|placeholder| placeholder.signer == "client" && placeholder.field == "signature");
    if !client_signs {
        return Some("draws no `{{client.signature}}` block");
    }
    if !crate::declares_signing_state(contents) {
        return Some("declares no `sent_for_signature` state");
    }
    None
}

impl Rule for F136OnboardingClientSignature {
    fn code(&self) -> &'static str {
        Self::CODE
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        let Some(gap) = onboarding_client_signature_gap(&file.contents) else {
            return Vec::new();
        };
        vec![Violation {
            code: Self::CODE,
            path: file.path.clone(),
            line: 1,
            range: line_byte_range(&file.contents, 1),
            message: format!(
                "`kind: onboarding` {gap}; the client must sign the engagement, so add \
                 `{{{{client.signature}}}}` and a `sent_for_signature__pending` state"
            ),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNED_WORKFLOW: &str = "workflow:\n  BEGIN:\n    intake_submitted: lawyer_review\n  \
        lawyer_review:\n    approved: generate_pdf__engagement_pdf\n  \
        generate_pdf__engagement_pdf:\n    pdf_persisted: sent_for_signature__pending\n  \
        sent_for_signature__pending:\n    signature_received: END\n  END: {}\n";
    const UNSIGNED_WORKFLOW: &str = "workflow:\n  BEGIN:\n    intake_submitted: lawyer_review\n  \
        lawyer_review:\n    approved: generate_pdf__engagement_pdf\n  \
        generate_pdf__engagement_pdf:\n    pdf_persisted: END\n  END: {}\n";

    fn draft(kind: &str, workflow: &str, body: &str) -> String {
        format!("---\nkind: {kind}\n{workflow}---\n\n{body}\n")
    }

    #[test]
    fn an_onboarding_without_a_client_signature_is_named() {
        for (workflow, body, gap) in [
            (
                UNSIGNED_WORKFLOW,
                "We accept.",
                Some("`{{client.signature}}`"),
            ),
            (
                SIGNED_WORKFLOW,
                "We accept.\n\n{{firm.signature}}",
                Some("`{{client.signature}}`"),
            ),
            (
                UNSIGNED_WORKFLOW,
                "{{client.signature}}",
                Some("`sent_for_signature`"),
            ),
            (SIGNED_WORKFLOW, "{{client.signature}}", None),
        ] {
            let found = onboarding_client_signature_gap(&draft("onboarding", workflow, body));
            match gap {
                Some(needle) => assert!(found.is_some_and(|g| g.contains(needle)), "{found:?}"),
                None => assert_eq!(found, None),
            }
        }
    }

    #[test]
    fn other_kinds_and_bare_markdown_are_not_onboardings() {
        assert_eq!(
            onboarding_client_signature_gap(&draft("letter", UNSIGNED_WORKFLOW, "Hi.")),
            None
        );
        assert_eq!(onboarding_client_signature_gap("# No frontmatter\n"), None);
    }

    #[test]
    fn the_rule_reports_n136_on_the_first_line() {
        let file = SourceFile {
            path: "drafts/onboarding__letter.md".into(),
            contents: draft("onboarding", UNSIGNED_WORKFLOW, "We accept."),
        };
        let violations = F136OnboardingClientSignature.lint(&file);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].code, "N136");
        assert_eq!(violations[0].line, 1);
        assert!(violations[0]
            .message
            .contains("sent_for_signature__pending"));
    }
}
