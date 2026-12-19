use super::{linked_attachments, ApiError, ApiState};
use store::inbox::UnprocessedRow;

pub(super) const JURISDICTION: &str = "WA";
pub(super) const COURT: &str = "clark_county_superior_court";
pub(super) const RULE: &str = "clark_wa_cccef";
const SENDER_ENV: &str = "NAVIGATOR_INBOX_CLARK_WA_RECEIPT_SENDER";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceiptKind {
    Received,
    Conformed,
    Rejected,
    Unknown,
}

fn receipt_kind(subject: &str) -> ReceiptKind {
    let subject = subject.trim().to_ascii_lowercase();
    if subject.starts_with("received e-filing ") {
        ReceiptKind::Received
    } else if subject.contains("reject") {
        ReceiptKind::Rejected
    } else if subject.contains("conformed cop") {
        ReceiptKind::Conformed
    } else {
        ReceiptKind::Unknown
    }
}

fn docket_numbers(filename: &str) -> impl Iterator<Item = &str> {
    let bytes = filename.as_bytes();
    bytes
        .windows(13)
        .enumerate()
        .filter_map(move |(start, window)| {
            let end = start + window.len();
            let adjacent_digit = (start > 0 && bytes[start - 1].is_ascii_digit())
                || bytes.get(end).is_some_and(u8::is_ascii_digit);
            let valid = window.iter().enumerate().all(|(index, byte)| {
                if matches!(index, 2 | 4 | 10) {
                    *byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            });
            (valid && !adjacent_digit).then(|| &filename[start..end])
        })
}

fn one_docket_number<'a>(filenames: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut numbers = filenames.into_iter().flat_map(docket_numbers);
    let first = numbers.next()?;
    numbers
        .all(|number| number == first)
        .then(|| first.to_owned())
}

struct ClarkReceipt {
    kind: ReceiptKind,
    docket_number: Option<String>,
}

fn is_clark_sender(channel: &str, from: &str, configured: &str) -> bool {
    let configured = configured.trim();
    channel.eq_ignore_ascii_case("email")
        && !configured.is_empty()
        && from.trim().eq_ignore_ascii_case(configured)
}

async fn clark_receipt(
    state: &ApiState,
    row: &UnprocessedRow,
) -> Result<Option<ClarkReceipt>, ApiError> {
    let Ok(sender) = std::env::var(SENDER_ENV) else {
        return Ok(None);
    };
    if !is_clark_sender(&row.channel, &row.external_address, &sender) {
        return Ok(None);
    }
    let attachments = linked_attachments(state, row).await?;
    Ok(Some(ClarkReceipt {
        kind: receipt_kind(row.subject.as_deref().unwrap_or_default()),
        docket_number: one_docket_number(
            attachments
                .iter()
                .map(|attachment| attachment.filename.as_str()),
        ),
    }))
}

pub(super) struct ClarkDecision {
    pub kind: ReceiptKind,
    pub choices: Vec<store::inbox::ProjectChoice>,
    pub project: Option<uuid::Uuid>,
}

pub(super) async fn lookup(
    state: &ApiState,
    row: &UnprocessedRow,
    scope: Option<&store::inbox::MailboxPreviewScope>,
) -> Result<Option<ClarkDecision>, ApiError> {
    let Some(receipt) = clark_receipt(state, row).await? else {
        return Ok(None);
    };
    let forums = [
        COURT,
        "clark county superior court",
        "clark county superior court (washington)",
    ]
    .map(str::to_owned);
    let (choices, project) = store::inbox::court_assignment_projects(
        row.firm_id,
        scope,
        JURISDICTION,
        &forums,
        receipt.docket_number.as_deref(),
    )
    .await
    .map_err(super::map_inbox)?;
    Ok(Some(ClarkDecision {
        kind: receipt.kind,
        choices,
        project,
    }))
}

impl ClarkDecision {
    pub(super) fn steps(
        &self,
        address: &store::inbox::assign_match::MatchOutcome,
        last: &store::inbox::assign_match::MatchOutcome,
        scheduled: bool,
        gate_open: bool,
    ) -> Vec<store::inbox::assign_match::StepLog> {
        use store::inbox::assign_match::{LeftReason, StepLog, StepOutcome, TriageStep};
        let tags = |step, outcome| StepLog {
            step,
            outcome,
            reason: None,
            project_id: None,
            jurisdiction: Some(JURISDICTION),
            court: Some(COURT),
            sender_rule: Some(RULE),
            jev_options: None,
        };
        let mut steps = vec![
            StepLog {
                outcome: StepOutcome::Continue,
                ..StepLog::concluding(TriageStep::AddressMatch, address)
            },
            tags(TriageStep::SenderRule, StepOutcome::Continue),
        ];
        let jev_ran = !scheduled && self.project.is_none();
        if jev_ran {
            steps.push(tags(TriageStep::CaseLookup, StepOutcome::Continue));
        }
        let concluding = if jev_ran {
            TriageStep::JevScoped
        } else {
            TriageStep::CaseLookup
        };
        let mut conclusion = StepLog::concluding(concluding, last);
        if jev_ran && !gate_open && conclusion.reason != Some(LeftReason::NoProjectInJurisdiction) {
            conclusion.reason = Some(LeftReason::JevGateClosed);
        }
        steps.push(StepLog {
            reason: conclusion.reason,
            project_id: conclusion.project_id,
            ..tags(conclusion.step, conclusion.outcome)
        });
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::{is_clark_sender, one_docket_number, receipt_kind, ReceiptKind};

    #[test]
    fn clark_match_ends_the_tree_and_unmatched_receipts_keep_the_jurisdiction() {
        use super::{ClarkDecision, COURT, JURISDICTION, RULE};
        use store::inbox::assign_match::{LeftReason, MatchOutcome, StepOutcome, TriageStep};

        let left = MatchOutcome::LeftInInbox {
            reason: LeftReason::NoMatch,
        };
        let project_id = uuid::Uuid::from_u128(10);
        let mut decision = ClarkDecision {
            kind: ReceiptKind::Received,
            choices: Vec::new(),
            project: Some(project_id),
        };
        let assigned = MatchOutcome::Assigned { project_id };
        let steps = decision.steps(&left, &assigned, false, true);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[2].step, TriageStep::CaseLookup);
        assert_eq!(steps[2].outcome, StepOutcome::Assigned);
        assert_eq!(steps[2].project_id, Some(project_id));
        assert_eq!(steps[2].court, Some(COURT));
        assert_eq!(steps[2].sender_rule, Some(RULE));

        decision.project = None;
        let steps = decision.steps(&left, &left, false, false);
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[3].step, TriageStep::JevScoped);
        assert_eq!(steps[3].jurisdiction, Some(JURISDICTION));
        assert_eq!(steps[3].reason, Some(LeftReason::JevGateClosed));
    }

    #[test]
    fn clark_receipts_use_the_attachment_number_and_subject_kind() {
        assert!(is_clark_sender(
            "email",
            "  court@EXAMPLE.TEST ",
            "court@example.test"
        ));
        assert!(!is_clark_sender(
            "email",
            "court@example.test.invalid",
            "court@example.test"
        ));
        assert!(!is_clark_sender("email", "", ""));
        assert!(!is_clark_sender(
            "sms",
            "court@example.test",
            "court@example.test"
        ));
        assert_eq!(
            receipt_kind("Received E-filing 01/01/2000 (ID: 123)"),
            ReceiptKind::Received
        );
        assert_eq!(receipt_kind("Conformed Copy"), ReceiptKind::Conformed);
        assert_eq!(receipt_kind("E-filing rejected"), ReceiptKind::Rejected);
        assert_eq!(
            one_docket_number(["Filing_00-3-00001-02.pdf", "00-3-00001-02_Receipt.pdf"]).as_deref(),
            Some("00-3-00001-02")
        );
        assert_eq!(
            one_docket_number(["000-3-00001-02.pdf", "00-3-00001-023.pdf"]),
            None
        );
        assert_eq!(
            one_docket_number(["Filing_00-3-00001-02.pdf", "00-2-00002-01_Receipt.pdf"]),
            None
        );
    }
}
