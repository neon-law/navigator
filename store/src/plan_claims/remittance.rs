//! Legal Plan payments matched to their claims (LAW-756).
//!
//! A provider's payment notice names only a payment number. Its Explanation
//! of Payment lists each claim paid, by the provider's claim number, and the
//! amount paid on it. The lawyer's agent reads both, and the bank deposit,
//! through the Gmail connector and the bank export, and hands Navigator the
//! facts. Navigator matches each paid line to the claim whose recorded
//! provider reference it names, checks the deposit against the payment, and
//! records one `payment` event per claim with the payment number as its
//! reference. Approval and submission stay separate events.
use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

use super::{record_change, Change, ClaimError, ClaimState, Event, RemittanceLine, Uuid};
use crate::postgres::PostgresDb;

/// The longest a deposit may trail its payment date.
const DEPOSIT_WINDOW_DAYS: u64 = 14;

/// One payment notice and its Explanation of Payment, as the agent read them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remittance {
    /// The provider's payment number from the payment notice.
    pub payment_number: String,
    /// The payment date on the notice.
    pub paid_on: NaiveDate,
    /// The payment total on the notice.
    pub total_cents: i64,
    /// The payment notice's message id, as evidence.
    #[serde(default)]
    pub notice_message_id: Option<String>,
    /// Each claim the Explanation of Payment lists.
    pub lines: Vec<Line>,
    /// The bank deposit the payment arrived as.
    pub deposit: Deposit,
}

/// One paid line of an Explanation of Payment.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    /// The provider's claim number.
    pub claim_reference: String,
    pub cents: i32,
}

/// The bank deposit, as the bank shows it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deposit {
    pub cents: i64,
    pub deposited_on: NaiveDate,
}

/// What matching does with one paid line.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Record the payment on the claim.
    RecordPayment,
    /// Attach the payment number to the payment entered by hand under
    /// `payment_reference`, without recording a second payment (LAW-757).
    AddReference { payment_reference: String },
    /// The claim already carries this payment.
    AlreadyRecorded,
    /// Nothing is recorded; the lawyer reviews the line.
    Review { reason: &'static str },
}

/// One paid line and the claim it matched.
#[derive(Debug, Clone, Serialize)]
pub struct Matched {
    pub claim_reference: String,
    pub cents: i32,
    #[serde(flatten)]
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<Uuid>,
    /// What the claim still awaited before this line, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outstanding_cents: Option<i64>,
    /// How far the line falls below what the claim still awaited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_by_cents: Option<i64>,
    pub written: bool,
}

/// The whole payment as matched.
#[derive(Debug, Clone, Serialize)]
pub struct Matching {
    pub payment_number: String,
    pub paid_on: NaiveDate,
    pub total_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_message_id: Option<String>,
    /// Why nothing from this payment may be written, if anything stops it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deposit_problems: Vec<&'static str>,
    pub lines: Vec<Matched>,
}

impl Matching {
    /// Whether the payment may be written at all.
    #[must_use]
    pub fn writable(&self) -> bool {
        self.deposit_problems.is_empty()
    }

    /// Every Project a paid line matched.
    #[must_use]
    pub fn projects(&self) -> Vec<Uuid> {
        self.projects_where(|_| true)
    }

    /// The Projects with a line still to record.
    #[must_use]
    pub fn projects_to_write(&self) -> Vec<Uuid> {
        self.projects_where(|line| {
            matches!(
                line.action,
                Action::RecordPayment | Action::AddReference { .. }
            )
        })
    }

    fn projects_where(&self, keep: impl Fn(&Matched) -> bool) -> Vec<Uuid> {
        let mut projects: Vec<Uuid> = self
            .lines
            .iter()
            .filter(|line| keep(line))
            .filter_map(|line| line.project_id)
            .collect();
        projects.sort_unstable();
        projects.dedup();
        projects
    }
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn deposit_problems(remittance: &Remittance) -> Vec<&'static str> {
    let mut problems = Vec::new();
    if !super::label(&remittance.payment_number) {
        problems.push("enter the payment number as the notice shows it");
    }
    if remittance.lines.is_empty() || remittance.lines.iter().any(|line| line.cents <= 0) {
        problems.push("list each paid claim with a positive amount");
    }
    let lines: i64 = remittance
        .lines
        .iter()
        .map(|line| i64::from(line.cents))
        .sum();
    if lines != remittance.total_cents {
        problems.push("the paid lines do not add up to the payment total");
    }
    if remittance.deposit.cents != remittance.total_cents {
        problems.push("the deposit amount does not match the payment total");
    }
    let latest = remittance
        .paid_on
        .checked_add_days(Days::new(DEPOSIT_WINDOW_DAYS));
    if remittance.deposit.deposited_on < remittance.paid_on
        || latest.is_none_or(|latest| remittance.deposit.deposited_on > latest)
    {
        problems.push("the deposit date is not within 14 days after the payment date");
    }
    problems
}

/// A candidate claim: its Project, its current state, and its payments.
struct Candidate {
    project_id: Uuid,
    project: String,
    claim_id: Uuid,
    state: ClaimState,
    payments: Vec<Event>,
}

async fn candidates(
    pg: &PostgresDb,
    firm: Uuid,
    projects: &[Uuid],
    reference: &str,
) -> Result<Vec<Candidate>, ClaimError> {
    let rows: Vec<(Uuid, String, Uuid, Json<ClaimState>)> = sqlx::query_as(
        "SELECT p.id, p.code, c.id, c.state FROM legal_plan_claim c
         JOIN project p ON p.id = c.project_id
         JOIN legal_plan l ON l.id = c.legal_plan_id
         WHERE p.firm_id = $1 AND l.firm_id = $1 AND p.id = ANY($2)
           AND lower(btrim(c.state->>'provider_reference')) = lower(btrim($3))
         ORDER BY p.code, c.id",
    )
    .bind(firm)
    .bind(projects)
    .bind(reference)
    .fetch_all(pg.pool())
    .await?;
    let mut found = Vec::with_capacity(rows.len());
    for (project_id, project, claim_id, state) in rows {
        let payments: Vec<Json<Event>> = sqlx::query_scalar(
            "SELECT event FROM legal_plan_claim_event
             WHERE claim_id = $1 AND event->>'type' IN ('payment', 'payment_referenced')
             ORDER BY recorded_at, id",
        )
        .bind(claim_id)
        .fetch_all(pg.pool())
        .await?;
        found.push(Candidate {
            project_id,
            project,
            claim_id,
            state: state.0,
            payments: payments.into_iter().map(|event| event.0).collect(),
        });
    }
    Ok(found)
}

fn decide(remittance: &Remittance, line: &Line, claim: &Candidate) -> (Action, Option<i64>) {
    let state = &claim.state;
    let number = &remittance.payment_number;
    let recorded = claim.payments.iter().any(|event| match event {
        Event::Payment { reference, .. } => same(reference, number),
        Event::PaymentReferenced { payment_number, .. } => same(payment_number, number),
        _ => false,
    });
    // A payment entered by hand for this amount, not yet tied to a payment number.
    let by_hand = claim.payments.iter().find_map(|event| match event {
        Event::Payment {
            reference,
            cents,
            remittance: None,
        } if *cents == line.cents
            && !claim.payments.iter().any(|linked| {
                matches!(linked, Event::PaymentReferenced { reference: earlier, .. } if same(earlier, reference))
            }) =>
        {
            Some(reference.clone())
        }
        _ => None,
    });
    let expected = state.approved_cents.or(state.claimed_cents).map(i64::from);
    let outstanding = expected.map(|cents| (cents - state.net_cents).max(0));
    let action = if recorded {
        Action::AlreadyRecorded
    } else if let Some(payment_reference) = by_hand {
        Action::AddReference { payment_reference }
    } else if state.submitted_on.is_none() {
        Action::Review {
            reason: "the claim has no recorded submission",
        }
    } else if state
        .submitted_on
        .is_some_and(|submitted| remittance.paid_on < submitted)
    {
        Action::Review {
            reason: "the payment date precedes the claim's submission",
        }
    } else if state.stage == super::Stage::Denied {
        Action::Review {
            reason: "the claim is recorded as denied",
        }
    } else {
        Action::RecordPayment
    };
    (action, outstanding)
}

/// Match every paid line to its claim among `projects` in `firm`. Writes
/// nothing.
///
/// # Errors
/// [`ClaimError::Database`] when the claims cannot be read.
pub async fn plan(
    pg: &PostgresDb,
    firm: Uuid,
    projects: &[Uuid],
    remittance: &Remittance,
) -> Result<Matching, ClaimError> {
    let mut lines = Vec::new();
    for line in &remittance.lines {
        let mut found = candidates(pg, firm, projects, &line.claim_reference).await?;
        let mut matched = Matched {
            claim_reference: line.claim_reference.trim().to_owned(),
            cents: line.cents,
            action: Action::Review {
                reason: "no claim carries this claim number",
            },
            project_id: None,
            project: None,
            claim_id: None,
            outstanding_cents: None,
            short_by_cents: None,
            written: false,
        };
        if found.len() > 1 {
            matched.action = Action::Review {
                reason: "more than one claim carries this claim number",
            };
        } else if let Some(claim) = found.pop() {
            let (action, outstanding) = decide(remittance, line, &claim);
            matched.short_by_cents = outstanding
                .map(|owed| owed - i64::from(line.cents))
                .filter(|short| *short > 0 && action == Action::RecordPayment);
            matched.action = action;
            matched.outstanding_cents = outstanding;
            matched.project_id = Some(claim.project_id);
            matched.project = Some(claim.project);
            matched.claim_id = Some(claim.claim_id);
        }
        lines.push(matched);
    }
    Ok(Matching {
        payment_number: remittance.payment_number.trim().to_owned(),
        paid_on: remittance.paid_on,
        total_cents: remittance.total_cents,
        notice_message_id: remittance
            .notice_message_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        deposit_problems: deposit_problems(remittance),
        lines,
    })
}

/// A paid line left for the lawyer, with its payment.
#[derive(Debug, Serialize)]
pub struct ReviewLine<'a> {
    pub payment_number: &'a str,
    pub paid_on: NaiveDate,
    pub notice_message_id: Option<&'a str>,
    pub claim_reference: &'a str,
    pub cents: i32,
    pub reason: &'static str,
}

/// Every line, across all `payments`, that matching left for the lawyer:
/// the orphans a backfill reports (LAW-757).
#[must_use]
pub fn review(payments: &[Matching]) -> Vec<ReviewLine<'_>> {
    payments
        .iter()
        .flat_map(|payment| {
            payment
                .lines
                .iter()
                .filter_map(move |line| match line.action {
                    Action::Review { reason } => Some(ReviewLine {
                        payment_number: &payment.payment_number,
                        paid_on: payment.paid_on,
                        notice_message_id: payment.notice_message_id.as_deref(),
                        claim_reference: &line.claim_reference,
                        cents: line.cents,
                        reason,
                    }),
                    _ => None,
                })
        })
        .collect()
}

/// One event id per (step, payment, claim), so a rerun replays it.
fn event_id(step: &str, payment: &str, claim: Uuid) -> Uuid {
    super::receipt::event_key(&format!(
        "remittance:{step}:{claim}:{}",
        payment.trim().to_ascii_lowercase()
    ))
}

/// Record every line of `project` that matching marked to record, with the
/// Explanation of Payment filed on that Project. A line recorded earlier is
/// replayed, not recorded twice.
///
/// # Errors
/// [`ClaimError`] for a claim that changed since matching or storage.
pub async fn write(
    pg: &PostgresDb,
    firm: Uuid,
    actor: Uuid,
    timezone: chrono_tz::Tz,
    project: Uuid,
    explanation_asset_id: Uuid,
    matching: &mut Matching,
) -> Result<(), ClaimError> {
    if !matching.writable() {
        return Err(ClaimError::Invalid(
            "the deposit does not confirm this payment",
        ));
    }
    let payment = matching.payment_number.clone();
    let notice = matching.notice_message_id.clone();
    let paid_on = matching.paid_on;
    for line in matching
        .lines
        .iter_mut()
        .filter(|line| line.project_id == Some(project))
    {
        let Some(claim) = line.claim_id else { continue };
        let remittance = RemittanceLine {
            claim_reference: line.claim_reference.clone(),
            explanation_asset_id,
            notice_message_id: notice.clone(),
        };
        let (step, event) = match &line.action {
            Action::RecordPayment => (
                "payment",
                Event::Payment {
                    reference: payment.clone(),
                    cents: line.cents,
                    remittance: Some(remittance),
                },
            ),
            Action::AddReference { payment_reference } => (
                "reference",
                Event::PaymentReferenced {
                    reference: payment_reference.clone(),
                    cents: line.cents,
                    payment_number: payment.clone(),
                    remittance,
                },
            ),
            Action::AlreadyRecorded | Action::Review { .. } => continue,
        };
        record_change(
            pg,
            project,
            firm,
            actor,
            timezone,
            Change {
                claim_id: claim,
                event_id: event_id(step, &payment, claim),
                occurred_on: paid_on,
                event,
            },
        )
        .await?;
        line.written = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remittance(total: i64, deposit: i64, deposited_on: &str) -> Remittance {
        Remittance {
            payment_number: "SAMPLE-PAYMENT".into(),
            paid_on: "2026-12-01".parse().unwrap(),
            total_cents: total,
            notice_message_id: None,
            lines: vec![
                Line {
                    claim_reference: "sample-a".into(),
                    cents: 5_000,
                },
                Line {
                    claim_reference: "sample-b".into(),
                    cents: 3_000,
                },
            ],
            deposit: Deposit {
                cents: deposit,
                deposited_on: deposited_on.parse().unwrap(),
            },
        }
    }

    #[test]
    fn a_deposit_confirms_a_payment_only_by_its_total_and_window() {
        assert!(deposit_problems(&remittance(8_000, 8_000, "2026-12-03")).is_empty());
        assert_eq!(
            deposit_problems(&remittance(8_000, 7_900, "2026-12-03")),
            ["the deposit amount does not match the payment total"]
        );
        assert_eq!(
            deposit_problems(&remittance(9_000, 9_000, "2026-12-03")),
            ["the paid lines do not add up to the payment total"]
        );
        for late in ["2026-11-30", "2026-12-16"] {
            assert_eq!(
                deposit_problems(&remittance(8_000, 8_000, late)),
                ["the deposit date is not within 14 days after the payment date"]
            );
        }
        let mut unnamed = remittance(8_000, 8_000, "2026-12-15");
        unnamed.payment_number = " ".into();
        assert_eq!(unnamed.lines.len(), 2);
        assert_eq!(
            deposit_problems(&unnamed),
            ["enter the payment number as the notice shows it"]
        );
    }

    #[test]
    fn a_payment_without_paid_lines_confirms_nothing() {
        let mut empty = remittance(0, 0, "2026-12-03");
        empty.lines.clear();
        let problem = ["list each paid claim with a positive amount"];
        assert_eq!(deposit_problems(&empty), problem);
        let mut reversed = remittance(2_000, 2_000, "2026-12-03");
        reversed.lines[1].cents = -3_000;
        assert_eq!(deposit_problems(&reversed), problem);
    }

    #[test]
    fn a_payment_for_an_unfiled_early_or_denied_claim_is_left_to_the_lawyer() {
        let notice = remittance(8_000, 8_000, "2026-12-03");
        let work = super::super::tests::claim(super::super::Service::AragRepresentation, None);
        let mut claim = Candidate {
            project_id: Uuid::nil(),
            project: "sample-project".into(),
            claim_id: Uuid::nil(),
            state: ClaimState::new(work),
            payments: vec![super::super::Event::Prepared],
        };
        let reason = |claim: &Candidate| match decide(&notice, &notice.lines[0], claim) {
            (Action::Review { reason }, None) => reason,
            _ => "not left for review",
        };
        assert_eq!(reason(&claim), "the claim has no recorded submission");
        claim.state.submitted_on = Some("2026-12-02".parse().unwrap());
        assert_eq!(
            reason(&claim),
            "the payment date precedes the claim's submission"
        );
        claim.state.submitted_on = Some("2026-12-01".parse().unwrap());
        claim.state.stage = super::super::Stage::Denied;
        assert_eq!(reason(&claim), "the claim is recorded as denied");
    }
}
