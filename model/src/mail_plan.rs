//! Pure client-email planning model and readiness evaluator.
//!
//! Owns the request/response contract, placeholder-address check, and
//! deterministic hold-reason rules for planning one unsent client email per
//! Project from a template. Leaves PostgreSQL loading to `store::mail_plan`,
//! HTTP authorization and Brand resolution to `portal::mail_plan_api`, and
//! mailbox drafting to the lawyer's Gmail MCP connector.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::projects::ClosureReason;

/// Project Label key a lawyer assigns to hold client email for safety or a dispute.
pub const DO_NOT_EMAIL_LABEL: &str = "do-not-email";

/// Input payload accepted by the read-only client-email plan verb.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientEmailPlanRequest {
    pub template: String,
    #[serde(default)]
    pub drafts_checked: bool,
    #[serde(default)]
    pub existing_draft_projects: Vec<String>,
    #[serde(default)]
    pub existing_draft_recipients: Vec<String>,
}

/// Complete read-only plan: one row per readable Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientEmailPlan {
    pub template: String,
    pub rows: Vec<ClientEmailPlanRow>,
}

/// One planned client email row for a single Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientEmailPlanRow {
    pub project_id: Uuid,
    pub project_code: String,
    pub project_name: String,
    pub recipient: Option<ClientEmailRecipient>,
    pub brand_cc: Option<String>,
    pub portal_link: Option<String>,
    pub facts: ClientEmailFacts,
    pub readiness: ClientEmailReadiness,
}

/// Resolved client DRI recipient for a Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientEmailRecipient {
    pub person_id: Uuid,
    pub name: String,
    pub email: String,
}

/// Verified facts the email template is permitted to state for this Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientEmailFacts {
    pub project_status: String,
    pub brand: String,
    pub closure_reason: Option<String>,
    pub signed_letter_visible: bool,
    pub signed_letter_name: Option<String>,
    pub visible_documents: Vec<String>,
}

/// Whether a Project's draft is ready to prepare or held with explicit reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ClientEmailReadiness {
    Ready,
    Held { reasons: Vec<ClientEmailHoldReason> },
}

/// Deterministic reasons a Project is held instead of ready for drafting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientEmailHoldReason {
    DoNotEmail,
    ClosedNeverEngaged,
    NoClientDri,
    PlaceholderOrMissingAddress,
    MissingBrandCc,
    MissingPortalLink,
    /// The client DRI cannot sign in and open the Project's page.
    ClientPageUnavailable,
    NoSignedLetterVisible,
    ExistingUnsentDraft,
    DraftsNotChecked,
    SeveralProjectsForClient,
}

/// Pre-loaded Project facts supplied to [`evaluate_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectEmailPlanInput {
    pub project_id: Uuid,
    pub project_code: String,
    pub project_name: String,
    pub project_status: String,
    pub brand: String,
    pub brand_cc: Option<String>,
    pub portal_link: Option<String>,
    pub closure_reason: Option<String>,
    pub recipient: Option<ClientEmailRecipient>,
    pub client_page_available: bool,
    pub signed_letter_visible: bool,
    pub signed_letter_name: Option<String>,
    pub visible_documents: Vec<String>,
    pub do_not_email: bool,
}

fn is_reserved_example_domain(domain: &str) -> bool {
    ["example.com", "example.org", "example.net"]
        .iter()
        .any(|reserved| {
            domain == *reserved
                || domain
                    .strip_suffix(reserved)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
}

/// Whether an email address is empty, malformed, or a synthetic placeholder.
#[must_use]
pub fn is_missing_or_placeholder_address(address: &str) -> bool {
    let trimmed = address.trim();
    let Some((local, domain)) = trimmed.rsplit_once('@') else {
        return true;
    };
    let domain_lower = domain.to_ascii_lowercase();
    local.is_empty()
        || domain_lower.is_empty()
        || local.contains('@')
        || trimmed.chars().any(char::is_whitespace)
        || domain_lower == "invalid"
        || domain_lower.ends_with(".invalid")
        || is_reserved_example_domain(&domain_lower)
}

fn is_closed_never_engaged(status: &str, closure_reason: Option<&str>) -> bool {
    status == "closed"
        && closure_reason
            .and_then(|reason| reason.parse::<ClosureReason>().ok())
            .is_some_and(ClosureReason::is_pitch)
}

/// Evaluate readiness for every readable Project once, deterministically ordered by code.
#[must_use]
pub fn evaluate_plan(
    template: &str,
    inputs: &[ProjectEmailPlanInput],
    drafts_checked: bool,
    existing_draft_projects: &[String],
    existing_draft_recipients: &[String],
) -> ClientEmailPlan {
    let draft_projects: HashSet<String> = existing_draft_projects
        .iter()
        .map(|code| code.trim().to_ascii_lowercase())
        .filter(|code| !code.is_empty())
        .collect();
    let draft_recipients: HashSet<String> = existing_draft_recipients
        .iter()
        .map(|email| email.trim().to_ascii_lowercase())
        .filter(|email| !email.is_empty())
        .collect();

    let mut client_counts: HashMap<Uuid, usize> = HashMap::new();
    for input in inputs {
        if let Some(recipient) = &input.recipient {
            *client_counts.entry(recipient.person_id).or_insert(0) += 1;
        }
    }

    let mut sorted: Vec<&ProjectEmailPlanInput> = inputs.iter().collect();
    sorted.sort_by(|a, b| {
        a.project_code
            .cmp(&b.project_code)
            .then_with(|| a.project_id.cmp(&b.project_id))
    });

    let rows = sorted
        .into_iter()
        .map(|input| {
            evaluate_row(
                input,
                drafts_checked,
                &draft_projects,
                &draft_recipients,
                &client_counts,
            )
        })
        .collect();

    ClientEmailPlan {
        template: template.trim().to_owned(),
        rows,
    }
}

fn evaluate_row(
    input: &ProjectEmailPlanInput,
    drafts_checked: bool,
    draft_projects: &HashSet<String>,
    draft_recipients: &HashSet<String>,
    client_counts: &HashMap<Uuid, usize>,
) -> ClientEmailPlanRow {
    let mut reasons = Vec::new();
    if input.do_not_email {
        reasons.push(ClientEmailHoldReason::DoNotEmail);
    }
    if is_closed_never_engaged(&input.project_status, input.closure_reason.as_deref()) {
        reasons.push(ClientEmailHoldReason::ClosedNeverEngaged);
    }
    let recipient_email_lower = match &input.recipient {
        None => {
            reasons.push(ClientEmailHoldReason::NoClientDri);
            None
        }
        Some(recipient) => {
            if is_missing_or_placeholder_address(&recipient.email) {
                reasons.push(ClientEmailHoldReason::PlaceholderOrMissingAddress);
            }
            Some(recipient.email.trim().to_ascii_lowercase())
        }
    };
    if input
        .brand_cc
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        reasons.push(ClientEmailHoldReason::MissingBrandCc);
    }
    if input
        .portal_link
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        reasons.push(ClientEmailHoldReason::MissingPortalLink);
    }
    if input.recipient.is_some() && !input.client_page_available {
        reasons.push(ClientEmailHoldReason::ClientPageUnavailable);
    }
    if !input.signed_letter_visible {
        reasons.push(ClientEmailHoldReason::NoSignedLetterVisible);
    }
    let has_draft = draft_projects.contains(&input.project_code.to_ascii_lowercase())
        || recipient_email_lower
            .as_deref()
            .is_some_and(|email| draft_recipients.contains(email));
    if has_draft {
        reasons.push(ClientEmailHoldReason::ExistingUnsentDraft);
    }
    if input.recipient.as_ref().is_some_and(|recipient| {
        client_counts
            .get(&recipient.person_id)
            .copied()
            .unwrap_or(0)
            > 1
    }) {
        reasons.push(ClientEmailHoldReason::SeveralProjectsForClient);
    }
    if !drafts_checked && reasons.is_empty() {
        reasons.push(ClientEmailHoldReason::DraftsNotChecked);
    }
    let readiness = if reasons.is_empty() {
        ClientEmailReadiness::Ready
    } else {
        ClientEmailReadiness::Held { reasons }
    };
    ClientEmailPlanRow {
        project_id: input.project_id,
        project_code: input.project_code.clone(),
        project_name: input.project_name.clone(),
        recipient: input.recipient.clone(),
        brand_cc: input.brand_cc.clone(),
        portal_link: input.portal_link.clone(),
        facts: ClientEmailFacts {
            project_status: input.project_status.clone(),
            brand: input.brand.clone(),
            closure_reason: input.closure_reason.clone(),
            signed_letter_visible: input.signed_letter_visible,
            signed_letter_name: input.signed_letter_name.clone(),
            visible_documents: input.visible_documents.clone(),
        },
        readiness,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_input(code: &str, client_id: Uuid, email: &str) -> ProjectEmailPlanInput {
        ProjectEmailPlanInput {
            project_id: Uuid::new_v4(),
            project_code: code.into(),
            project_name: format!("Matter {code}"),
            project_status: "open".into(),
            brand: "neon".into(),
            brand_cc: Some("contact@neonlaw.com".into()),
            portal_link: Some(format!("https://www.neonlaw.com/portal/projects/{code}")),
            closure_reason: None,
            recipient: Some(ClientEmailRecipient {
                person_id: client_id,
                name: format!("Client {code}"),
                email: email.into(),
            }),
            client_page_available: true,
            signed_letter_visible: true,
            signed_letter_name: Some("2026.12.01_engagement-letter_signed.pdf".into()),
            visible_documents: vec!["2026.12.01_engagement-letter_signed.pdf".into()],
            do_not_email: false,
        }
    }

    #[test]
    fn placeholder_and_missing_addresses_are_detected() {
        for bad in [
            "",
            "   ",
            "no-at-sign",
            "@client.test",
            "client@",
            "a@b@client.test",
            "client name@client.test",
            "client@placeholder.invalid",
            "client@invalid",
            "client@EXAMPLE.COM",
            "client@example.org",
            "client@example.net",
            "client@sub.example.com",
            "client@a.b.example.org",
            "client@mail.example.net",
        ] {
            assert!(
                is_missing_or_placeholder_address(bad),
                "expected hold for {bad:?}"
            );
        }
        assert!(!is_missing_or_placeholder_address("ada@client.test"));
        assert!(!is_missing_or_placeholder_address("ada@example.com.test"));
    }

    fn synthetic_plan_inputs() -> Vec<ProjectEmailPlanInput> {
        let shared_client = Uuid::new_v4();
        let mut do_not_email = ready_input("p-do-not-email", Uuid::new_v4(), "safe@client.test");
        do_not_email.do_not_email = true;

        let mut closed_pitch = ready_input("p-closed-pitch", Uuid::new_v4(), "pitch@client.test");
        closed_pitch.project_status = "closed".into();
        closed_pitch.closure_reason = Some("pitch_declined".into());

        let mut closed_engaged =
            ready_input("p-closed-engaged", Uuid::new_v4(), "done@client.test");
        closed_engaged.project_status = "closed".into();
        closed_engaged.closure_reason = Some("engagement_completed".into());

        let mut no_dri = ready_input("p-no-dri", Uuid::new_v4(), "unused@client.test");
        no_dri.recipient = None;

        let placeholder = ready_input(
            "p-placeholder",
            Uuid::new_v4(),
            "client@placeholder.invalid",
        );

        let mut no_letter = ready_input("p-no-letter", Uuid::new_v4(), "letter@client.test");
        no_letter.signed_letter_visible = false;
        no_letter.signed_letter_name = None;
        no_letter.visible_documents.clear();

        let shared_a = ready_input("p-shared-a", shared_client, "shared@client.test");
        let shared_b = ready_input("p-shared-b", shared_client, "shared@client.test");
        let mut missing_brand = ready_input("p-no-brand", Uuid::new_v4(), "brand@client.test");
        missing_brand.brand_cc = None;
        missing_brand.portal_link = None;
        let ready = ready_input("p-ready", Uuid::new_v4(), "ready@client.test");

        vec![
            shared_b,
            ready,
            missing_brand,
            no_letter,
            placeholder,
            no_dri,
            closed_engaged,
            closed_pitch,
            do_not_email,
            shared_a,
        ]
    }

    #[test]
    fn unchecked_drafts_hold_otherwise_ready_rows_and_preserve_draft_matches() {
        let inputs = synthetic_plan_inputs();
        let unchecked = evaluate_plan(
            "client-update",
            &inputs,
            false,
            &["p-closed-engaged".into()],
            &[],
        );
        let by_code: HashMap<&str, &ClientEmailPlanRow> = unchecked
            .rows
            .iter()
            .map(|row| (row.project_code.as_str(), row))
            .collect();
        assert_eq!(
            by_code["p-ready"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::DraftsNotChecked]
            }
        );
        assert_eq!(
            by_code["p-closed-engaged"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::ExistingUnsentDraft]
            }
        );
        assert_eq!(
            by_code["p-do-not-email"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::DoNotEmail]
            }
        );
        assert_eq!(
            by_code["p-no-brand"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![
                    ClientEmailHoldReason::MissingBrandCc,
                    ClientEmailHoldReason::MissingPortalLink,
                ]
            }
        );
    }

    #[test]
    fn evaluate_plan_covers_ready_and_every_hold_reason_in_order() {
        let inputs = synthetic_plan_inputs();

        let first = evaluate_plan(" client-update ", &inputs, true, &[], &[]);
        assert_eq!(first.template, "client-update");
        assert_eq!(first.rows.len(), inputs.len());

        let by_code: HashMap<&str, &ClientEmailPlanRow> = first
            .rows
            .iter()
            .map(|row| (row.project_code.as_str(), row))
            .collect();
        assert_eq!(by_code["p-ready"].readiness, ClientEmailReadiness::Ready);
        assert_eq!(
            by_code["p-closed-engaged"].readiness,
            ClientEmailReadiness::Ready
        );
        assert_eq!(
            by_code["p-no-brand"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![
                    ClientEmailHoldReason::MissingBrandCc,
                    ClientEmailHoldReason::MissingPortalLink,
                ]
            }
        );
        assert_eq!(
            by_code["p-do-not-email"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::DoNotEmail]
            }
        );
        assert_eq!(
            by_code["p-closed-pitch"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::ClosedNeverEngaged]
            }
        );
        assert_eq!(
            by_code["p-no-dri"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::NoClientDri]
            }
        );
        assert_eq!(
            by_code["p-placeholder"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::PlaceholderOrMissingAddress]
            }
        );
        assert_eq!(
            by_code["p-no-letter"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::NoSignedLetterVisible]
            }
        );
        assert_eq!(
            by_code["p-shared-a"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::SeveralProjectsForClient]
            }
        );
        assert_eq!(
            by_code["p-shared-b"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::SeveralProjectsForClient]
            }
        );

        let second = evaluate_plan(
            "client-update",
            &inputs,
            true,
            &["P-READY".into()],
            &["DONE@CLIENT.TEST".into()],
        );
        let second_by_code: HashMap<&str, &ClientEmailPlanRow> = second
            .rows
            .iter()
            .map(|row| (row.project_code.as_str(), row))
            .collect();
        assert_eq!(
            second_by_code["p-ready"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::ExistingUnsentDraft]
            }
        );
        assert_eq!(
            second_by_code["p-closed-engaged"].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::ExistingUnsentDraft]
            }
        );
    }
}
