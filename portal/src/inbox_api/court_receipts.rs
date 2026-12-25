mod federal;
mod odyssey;

use super::{linked_attachments, ApiError, ApiState};
use store::inbox::UnprocessedRow;

#[derive(Clone, Copy)]
struct CourtRule {
    jurisdiction: &'static str,
    state: Option<&'static str>,
    court: &'static str,
    forums: &'static [&'static str],
    name: &'static str,
}

const CLARK: CourtRule = CourtRule {
    jurisdiction: "WA",
    state: None,
    court: "clark_county_superior_court",
    forums: &[
        "clark_county_superior_court",
        "clark county superior court",
        "clark county superior court (washington)",
    ],
    name: "clark_wa_cccef",
};

const WASHOE: CourtRule = CourtRule {
    jurisdiction: "NV",
    state: None,
    court: "second_judicial_district_court",
    forums: &[
        "second_judicial_district_court",
        "second judicial district court",
        "second judicial district court - state of nevada",
    ],
    name: "washoe_eflex",
};

const CLARK_SENDER_ENV: &str = "NAVIGATOR_INBOX_CLARK_WA_RECEIPT_SENDER";
const WASHOE_SENDER_ENV: &str = "NAVIGATOR_INBOX_WASHOE_EFLEX_SENDER";
const ODYSSEY_SENDER_ENV: &str = "NAVIGATOR_INBOX_ODYSSEY_EFILING_SENDER";
const PACER_SENDER_ENV: &str = "NAVIGATOR_INBOX_PACER_ACCOUNT_SENDER";
const PACER_PROJECTS_ENV: &str = "NAVIGATOR_INBOX_PACER_ADMIN_PROJECTS";

fn pacer_project(settings: &str, firm_id: uuid::Uuid) -> Option<uuid::Uuid> {
    let projects =
        serde_json::from_str::<std::collections::HashMap<uuid::Uuid, uuid::Uuid>>(settings).ok()?;
    projects.get(&firm_id).copied().filter(|id| !id.is_nil())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceiptKind {
    Received,
    Conformed,
    Submitted,
    Accepted,
    Rejected,
    Served,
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

struct CourtNotice {
    rule: CourtRule,
    kind: Option<ReceiptKind>,
    docket_number: Option<String>,
}

fn matches_sender(channel: &str, from: &str, configured: &str) -> bool {
    let configured = configured.trim();
    channel.eq_ignore_ascii_case("email")
        && !configured.is_empty()
        && from.trim().eq_ignore_ascii_case(configured)
}

fn washoe_notice(subject: &str, body: &str) -> CourtNotice {
    let is_docket = |number: &str| {
        matches!(number.as_bytes(), [a, b, c, d, b'-', tail @ ..]
            if a.is_ascii_alphabetic() && b.is_ascii_alphabetic()
                && c.is_ascii_digit() && d.is_ascii_digit()
                && tail.len() == 5 && tail.iter().all(u8::is_ascii_digit))
    };
    let subject_docket = subject
        .rsplit_once(": ")
        .map(|(_, number)| number.trim())
        .filter(|number| is_docket(number));
    let body_dockets = body.lines().filter_map(|line| {
        line.split_once("RE:")
            .filter(|(prefix, _)| prefix.is_empty() || prefix.ends_with(char::is_whitespace))
            .and_then(|(_, remainder)| remainder.split_whitespace().next())
            .filter(|number| is_docket(number))
    });
    let mut docket_numbers = subject_docket
        .into_iter()
        .chain(body_dockets)
        .map(str::to_ascii_uppercase);
    let docket_number = docket_numbers
        .next()
        .filter(|first| docket_numbers.all(|candidate| &candidate == first));
    CourtNotice {
        rule: WASHOE,
        kind: None,
        docket_number,
    }
}

/// The deployment's sender and routing settings, by name.
type Settings<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

async fn court_notice(
    state: &ApiState,
    row: &UnprocessedRow,
    settings: Settings<'_>,
) -> Result<Option<CourtNotice>, ApiError> {
    let subject = row.subject.as_deref().unwrap_or_default();
    let sender_matches = |setting| {
        settings(setting)
            .is_some_and(|sender| matches_sender(&row.channel, &row.external_address, &sender))
    };
    if sender_matches(WASHOE_SENDER_ENV) {
        return Ok(Some(washoe_notice(subject, &row.body)));
    }
    if sender_matches(ODYSSEY_SENDER_ENV) {
        return Ok(Some(odyssey::notice(subject, &row.body)));
    }
    if sender_matches(PACER_SENDER_ENV) {
        return Ok(Some(CourtNotice {
            rule: federal::PACER,
            kind: None,
            docket_number: None,
        }));
    }
    if !sender_matches(CLARK_SENDER_ENV) {
        return Ok(row
            .channel
            .eq_ignore_ascii_case("email")
            .then(|| federal::notice(&row.external_address, subject, &row.body))
            .flatten());
    }
    let attachments = linked_attachments(state, row).await?;
    Ok(Some(CourtNotice {
        rule: CLARK,
        kind: Some(receipt_kind(subject)),
        docket_number: one_docket_number(
            attachments
                .iter()
                .map(|attachment| attachment.filename.as_str()),
        ),
    }))
}

pub(super) struct CourtDecision {
    rule: CourtRule,
    pub kind: Option<ReceiptKind>,
    pub choices: Option<Vec<store::inbox::ProjectChoice>>,
    case_lookup: bool,
    pub pacer_account: bool,
    pub project: Option<uuid::Uuid>,
}

pub(super) async fn lookup(
    state: &ApiState,
    row: &UnprocessedRow,
    scope: Option<&store::inbox::MailboxPreviewScope>,
) -> Result<Option<CourtDecision>, ApiError> {
    lookup_with(state, row, scope, &|setting| std::env::var(setting).ok()).await
}

async fn lookup_with(
    state: &ApiState,
    row: &UnprocessedRow,
    scope: Option<&store::inbox::MailboxPreviewScope>,
    settings: Settings<'_>,
) -> Result<Option<CourtDecision>, ApiError> {
    let Some(notice) = court_notice(state, row, settings).await? else {
        return Ok(None);
    };
    let pacer_account = notice.rule.name == federal::PACER.name;
    if pacer_account {
        let settings = settings(PACER_PROJECTS_ENV).unwrap_or_default();
        let project = store::inbox::pacer_assignment_project(
            row.firm_id,
            scope,
            pacer_project(&settings, row.firm_id),
        )
        .await
        .map_err(super::map_inbox)?;
        return Ok(Some(CourtDecision {
            rule: notice.rule,
            kind: notice.kind,
            choices: None,
            case_lookup: false,
            pacer_account,
            project,
        }));
    }
    let case_lookup = notice.docket_number.is_some() && !notice.rule.forums.is_empty();
    let (choices, project) = if notice.rule.jurisdiction.is_empty() {
        (None, None)
    } else {
        let forums = notice
            .rule
            .forums
            .iter()
            .map(|forum| (*forum).to_owned())
            .collect::<Vec<_>>();
        let (choices, project) = store::inbox::court_assignment_projects(
            row.firm_id,
            scope,
            notice.rule.jurisdiction,
            notice.rule.state,
            &forums,
            notice.docket_number.as_deref(),
        )
        .await
        .map_err(super::map_inbox)?;
        (Some(choices), project)
    };
    Ok(Some(CourtDecision {
        rule: notice.rule,
        kind: notice.kind,
        choices,
        case_lookup,
        pacer_account,
        project,
    }))
}

impl CourtDecision {
    pub(super) fn steps(
        &self,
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
            jurisdiction: (!self.rule.jurisdiction.is_empty()).then_some(self.rule.jurisdiction),
            court: (!self.rule.court.is_empty()).then_some(self.rule.court),
            court_state: self.rule.state,
            sender_rule: Some(self.rule.name),
            jev_options: None,
        };
        let mut steps = Vec::new();
        let jev_ran = !scheduled && !self.pacer_account && self.project.is_none();
        if self.case_lookup || jev_ran {
            steps.push(tags(TriageStep::SenderRule, StepOutcome::Continue));
        }
        let concluding = if jev_ran {
            if self.case_lookup {
                steps.push(tags(TriageStep::CaseLookup, StepOutcome::Continue));
            }
            if self.choices.is_some() {
                TriageStep::JevScoped
            } else {
                TriageStep::JevFull
            }
        } else if self.case_lookup {
            TriageStep::CaseLookup
        } else {
            TriageStep::SenderRule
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
    use super::{matches_sender, one_docket_number, receipt_kind, washoe_notice, ReceiptKind};

    #[test]
    fn clark_match_ends_the_tree_and_unmatched_receipts_keep_the_jurisdiction() {
        use super::{CourtDecision, CLARK};
        use store::inbox::assign_match::{LeftReason, MatchOutcome, StepOutcome, TriageStep};

        let left = MatchOutcome::LeftInInbox {
            reason: LeftReason::NoMatch,
        };
        let project_id = uuid::Uuid::from_u128(10);
        let mut decision = CourtDecision {
            rule: CLARK,
            kind: Some(ReceiptKind::Received),
            choices: Some(Vec::new()),
            case_lookup: true,
            pacer_account: false,
            project: Some(project_id),
        };
        let assigned = MatchOutcome::Assigned { project_id };
        let steps = decision.steps(&assigned, false, true);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].step, TriageStep::SenderRule);
        assert_eq!(steps[1].step, TriageStep::CaseLookup);
        assert_eq!(steps[1].outcome, StepOutcome::Assigned);
        assert_eq!(steps[1].project_id, Some(project_id));
        assert_eq!(steps[1].court, Some(CLARK.court));
        assert_eq!(steps[1].sender_rule, Some(CLARK.name));

        decision.project = None;
        let steps = decision.steps(&left, false, false);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[2].step, TriageStep::JevScoped);
        assert_eq!(steps[2].jurisdiction, Some(CLARK.jurisdiction));
        assert_eq!(steps[2].reason, Some(LeftReason::JevGateClosed));

        // With no jurisdiction to narrow by, every matter is a candidate.
        decision.choices = None;
        decision.case_lookup = false;
        let steps = decision.steps(&left, false, true);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].step, TriageStep::JevFull);
        // A calendar message ends at the rule that recognized its sender.
        let steps = decision.steps(&left, true, true);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].step, TriageStep::SenderRule);
    }

    #[test]
    fn washoe_receipt_uses_the_last_subject_field_or_the_notice_body() {
        let subject = "NEF: Party A vs Party B: Certificate of Service: FV00-00000";
        let body = "PROOF OF SERVICE OF ELECTRONIC FILING\nA filing was submitted RE: FV00-00000";
        let notice = washoe_notice(subject, body);
        assert_eq!(notice.rule.jurisdiction, "NV");
        assert_eq!(notice.rule.court, "second_judicial_district_court");
        assert_eq!(notice.rule.name, "washoe_eflex");
        assert_eq!(notice.docket_number.as_deref(), Some("FV00-00000"));
        assert_eq!(
            washoe_notice("Notice", body).docket_number.as_deref(),
            Some("FV00-00000")
        );
        assert!(washoe_notice(subject, "RE: DV00-00001")
            .docket_number
            .is_none());
        assert!(washoe_notice("NEF: FV00-000000", "")
            .docket_number
            .is_none());
    }

    #[test]
    fn pacer_account_routing_uses_only_the_receiving_firm_config() {
        let firm = uuid::Uuid::from_u128(10);
        let configured = uuid::Uuid::from_u128(11);
        let settings = format!(r#"{{"{firm}":"{configured}"}}"#);
        assert_eq!(super::pacer_project(&settings, firm), Some(configured));
        assert_eq!(
            super::pacer_project(&settings, uuid::Uuid::from_u128(12)),
            None
        );
        assert_eq!(super::pacer_project("invalid", firm), None);
        assert_eq!(
            super::pacer_project(&format!(r#"{{"{firm}":"{}"}}"#, uuid::Uuid::nil()), firm),
            None
        );
    }

    #[test]
    fn clark_receipts_use_the_attachment_number_and_subject_kind() {
        assert!(matches_sender(
            "email",
            "  court@EXAMPLE.TEST ",
            "court@example.test"
        ));
        assert!(!matches_sender(
            "email",
            "court@example.test.invalid",
            "court@example.test"
        ));
        assert!(!matches_sender("email", "", ""));
        assert!(!matches_sender(
            "sms",
            "court@example.test",
            "court@example.test"
        ));
        assert_eq!(
            receipt_kind("Received E-filing 01/01/2000 (ID: 123)"),
            ReceiptKind::Received
        );
        assert_eq!(receipt_kind("Office closure"), ReceiptKind::Unknown);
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

    /// Each configured court sender routes its notice through its own rule, the receiving Firm's PACER project
    /// setting decides the PACER account route, and an unconfigured sender or a non-email channel matches none.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn configured_court_senders_route_their_notices_through_their_own_rules() {
        use super::{
            lookup_with, CLARK_SENDER_ENV, ODYSSEY_SENDER_ENV, PACER_PROJECTS_ENV,
            PACER_SENDER_ENV, WASHOE_SENDER_ENV,
        };

        store::test_support::with_postgres(async {
            let db = store::test_support::uninitialized_store();
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "court-receipts").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let pacer_projects = format!(r#"{{"{firm}":"{}"}}"#, uuid::Uuid::from_u128(7));
            let configured = std::collections::HashMap::from([
                (CLARK_SENDER_ENV, "clark@example.test"),
                (WASHOE_SENDER_ENV, "washoe@example.test"),
                (ODYSSEY_SENDER_ENV, "odyssey@example.test"),
                (PACER_SENDER_ENV, "pacer@example.test"),
                (PACER_PROJECTS_ENV, &pacer_projects),
            ]);
            let settings = |key: &str| configured.get(key).map(|value| (*value).to_owned());
            let row = |channel: &str, from: &str, subject: &str, body: &str| {
                store::inbox::UnprocessedRow {
                    id: uuid::Uuid::now_v7(),
                    conversation_id: uuid::Uuid::now_v7(),
                    firm_id: firm,
                    project_id: None,
                    channel: channel.into(),
                    provider_message_id: None,
                    external_address: from.into(),
                    external_name: None,
                    subject: Some(subject.into()),
                    body: body.into(),
                    occurred_at: "2026-12-01T00:00:00Z".into(),
                    inserted_at: chrono::Utc::now(),
                }
            };
            let decide = |row: store::inbox::UnprocessedRow| {
                let state = &state;
                let settings = &settings;
                async move {
                    let found = lookup_with(state, &row, None, settings).await;
                    found.map_err(drop).expect("the court lookup answers")
                }
            };

            let washoe = decide(row(
                "email",
                "washoe@example.test",
                "NEF: Party A vs Party B: Motion: FV00-00000",
                "",
            ))
            .await
            .expect("a Washoe notice");
            assert_eq!(washoe.rule.name, "washoe_eflex");
            assert!(washoe.case_lookup && !washoe.pacer_account);
            assert_eq!(washoe.choices.as_deref(), Some(&[][..]));
            assert!(washoe.project.is_none());

            let clark = decide(row(
                "email",
                "CLARK@example.test",
                "Received E-filing 01/01/2000",
                "",
            ))
            .await
            .expect("a Clark receipt");
            assert_eq!(clark.rule.name, "clark_wa_cccef");
            assert_eq!(clark.kind, Some(ReceiptKind::Received));
            assert!(!clark.case_lookup, "no attachment names a docket");

            // The receipt's attachment names the docket to look up.
            let attached = row("email", "clark@example.test", "Received E-filing 01/01/2000", "");
            let receipt = store::test_support::seed_body_asset(&state.application_store, b"synthetic").await;
            let link = format!(
                "BEGIN; SET LOCAL session_replication_role=replica; \
                 INSERT INTO inbox_message_asset \
                 (id,firm_id,message_id,asset_id,filename,position,sha256,inserted_at) \
                 VALUES ('{}','{firm}','{}','{receipt}','Filing_00-3-00001-02.pdf',0,'00',now()); COMMIT",
                uuid::Uuid::now_v7(),
                attached.id
            );
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(link)).execute(pg.pool()).await.unwrap();
            let clark = decide(attached).await.expect("a Clark receipt");
            assert!(clark.case_lookup, "the attachment names a docket");

            let odyssey = decide(row("email", "odyssey@example.test", "Accepted filing", ""))
                .await
                .expect("an Odyssey notice");
            assert_eq!(odyssey.rule.name, "odyssey_efiling");
            assert_eq!(odyssey.kind, Some(ReceiptKind::Accepted));
            assert!(
                odyssey.choices.is_none(),
                "an unmapped court offers no matters"
            );

            let pacer = decide(row("email", "pacer@example.test", "Account notice", ""))
                .await
                .expect("a PACER account notice");
            assert!(pacer.pacer_account && pacer.choices.is_none());
            assert!(
                pacer.project.is_none(),
                "the configured project is not the Firm's"
            );

            assert!(decide(row("sms", "washoe@example.test", "FV00-00000", ""))
                .await
                .is_none());
            assert!(decide(row("email", "someone@example.test", "Hello", ""))
                .await
                .is_none());
        })
        .await;
    }
}
