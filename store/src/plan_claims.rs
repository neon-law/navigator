//! Private Legal Plan Claims and their lawyer-confirmed evidence.
use std::{cmp::Reverse, collections::BTreeMap};

use chrono::{DateTime, Days, NaiveDate, Utc};
use model::billing_report::{
    ClaimFilingInstructions, ClaimFilingStatus as FilingStatus, FilingReview, FilingReviewTotal,
};
use model::plan_filing::{FilingRule, FilingTrigger};
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    legal_plans::filing_rule,
    plan_assignment::{provider_for_plan_name, PlanProvider},
    postgres::PostgresDb,
};

mod group;
pub mod receipt;
pub mod remittance;
pub mod review;

#[derive(Debug, thiserror::Error)]
pub enum ClaimError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the configured filing milestone has not occurred ({0} covered minutes remaining)")]
    AccruingHours(i32),
    #[error("claim or plan case not found")]
    NotFound,
    #[error("claim key or provider reference already used")]
    Duplicate,
    #[error("claim storage failed")]
    Database(#[from] sqlx::Error),
    #[error("claim filing Deadline could not be recorded")]
    Deadline(#[from] crate::project_deadlines::DeadlineError),
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    AragAdviceOnly,
    AragRepresentation,
    LegalEaseLegalGuard,
    LegalEasePaymentAuthorization,
    Manual,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Authorization {
    FixedFee {
        reference: String,
        cents: i32,
    },
    CappedHours {
        reference: String,
        rate_cents_per_hour: i32,
        covered_minutes: i32,
        pending_minutes: i32,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Work {
    pub service: Service,
    pub benefit: String,
    pub performed_on: NaiveDate,
    pub attorney_minutes: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_entry_ids: Vec<Uuid>,
    pub authorization: Option<Authorization>,
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && value.len() <= 128
        && !value.chars().any(char::is_control)
}

impl Work {
    fn covered_time(&self) -> Option<(i32, i32)> {
        let Some(Authorization::CappedHours {
            covered_minutes, ..
        }) = self.authorization
        else {
            return None;
        };
        let used = self.attorney_minutes?.min(covered_minutes);
        Some((used, covered_minutes - used))
    }

    fn validate(&self, plan: &str, today: NaiveDate, configured: bool) -> Result<(), ClaimError> {
        let provider = provider_for_plan_name(plan);
        let valid_service = match self.service {
            Service::AragAdviceOnly | Service::AragRepresentation => {
                provider == Some(PlanProvider::Arag)
            }
            Service::LegalEaseLegalGuard | Service::LegalEasePaymentAuthorization => {
                provider == Some(PlanProvider::LegalEase)
            }
            Service::Manual => {
                configured
                    && !matches!(provider, Some(PlanProvider::Arag | PlanProvider::LegalEase))
            }
        };
        if !valid_service {
            return Err(ClaimError::Invalid(
                "service path does not match the Project's Legal Plan or benefit configuration",
            ));
        }
        if !label(&self.benefit)
            || self.performed_on > today
            || self.attorney_minutes.is_some_and(|minutes| minutes <= 0)
        {
            return Err(ClaimError::Invalid(
                "check benefit, service date, and actual attorney minutes",
            ));
        }
        self.estimate()?;
        Ok(())
    }

    fn filing(
        &self,
        rule: Option<&FilingRule>,
        closed_on: Option<NaiveDate>,
        as_of: NaiveDate,
    ) -> Result<Filing, ClaimError> {
        let Some(rule) = rule else {
            let status = if self.service == Service::Manual || self.estimate()?.is_none() {
                FilingStatus::VerifyTerms
            } else {
                FilingStatus::Ready
            };
            return Ok(Filing {
                status,
                due_on: None,
                fileable_on: None,
            });
        };
        let hours_exhausted = self
            .covered_time()
            .is_some_and(|(_, remaining)| remaining == 0);
        let completed_on = Some(self.performed_on);
        let hours_on = completed_on.filter(|_| hours_exhausted);
        let closed_on = closed_on.map(|date| date.max(self.performed_on));
        let trigger_on = match rule.trigger {
            FilingTrigger::ServiceCompleted => completed_on,
            FilingTrigger::HoursExhausted => hours_on,
            FilingTrigger::MatterClosed => closed_on,
            FilingTrigger::HoursExhaustedOrMatterClosed => hours_on.or(closed_on),
        }
        .filter(|date| *date <= as_of);
        let due_on = match (trigger_on, rule.filing_window_days) {
            (Some(start), Some(days)) => {
                Some(start.checked_add_days(Days::new(u64::from(days))).ok_or(
                    ClaimError::Invalid("claim filing date is outside the supported range"),
                )?)
            }
            _ => None,
        };
        let status = if due_on.is_some_and(|date| date < as_of) {
            FilingStatus::Expired
        } else if self.estimate()?.is_none() {
            FilingStatus::VerifyTerms
        } else if trigger_on.is_none() {
            FilingStatus::Accruing
        } else {
            FilingStatus::Ready
        };
        Ok(Filing {
            status,
            due_on,
            fileable_on: trigger_on.filter(|_| status != FilingStatus::VerifyTerms),
        })
    }

    fn estimate(&self) -> Result<Option<i64>, ClaimError> {
        match &self.authorization {
            None => Ok(None),
            Some(Authorization::FixedFee { reference, cents })
                if label(reference) && *cents > 0 =>
            {
                let time_confirmed =
                    self.service != Service::AragAdviceOnly || self.attorney_minutes.is_some();
                Ok(time_confirmed.then_some(i64::from(*cents)))
            }
            Some(Authorization::CappedHours {
                reference,
                rate_cents_per_hour,
                covered_minutes,
                pending_minutes,
            }) if label(reference)
                && *rate_cents_per_hour > 0
                && *covered_minutes > 0
                && *pending_minutes >= 0 =>
            {
                let Some(actual) = self.attorney_minutes else {
                    return Ok(None);
                };
                let eligible = actual.min(*covered_minutes);
                let cents = crate::time_entries::entry_amount_cents(eligible, *rate_cents_per_hour);
                Ok((cents > 0).then_some(cents))
            }
            _ => Err(ClaimError::Invalid(
                "invalid verified fee or authorization reference",
            )),
        }
    }
}

struct Filing {
    status: FilingStatus,
    due_on: Option<NaiveDate>,
    fileable_on: Option<NaiveDate>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    WorkRecorded {
        work: Work,
    },
    Prepared,
    PreparedWithInterimAuthorization {
        authorization_reference: String,
    },
    AuthorizationConfirmed {
        authorization: Authorization,
    },
    /// The lawyer filed the claim. A claim filed by email may carry only the
    /// sent message's id; its provider reference is recorded later.
    Submission {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_reference: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_message_id: Option<String>,
        claimed_cents: Option<i32>,
    },
    GroupSubmission {
        provider_reference: String,
        claimed_cents: i32,
        allocations: BTreeMap<Uuid, i32>,
    },
    GroupedInto {
        claim_id: Uuid,
    },
    /// The provider's claim reference for a claim filed without one.
    ProviderReference {
        provider_reference: String,
    },
    /// The claim packet filed on the Project for this claim. Recorded by the
    /// packet command, never from the wire.
    PacketFiled {
        asset_id: Uuid,
        sha256: String,
    },
    /// The provider's original submission confirmation, filed on the
    /// Project. Recorded by the receipt command, never from the wire.
    ReceiptFiled {
        asset_id: Uuid,
        sha256: String,
        provider_reference: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    Approval {
        reference: String,
        cents: i32,
    },
    Denial {
        reference: String,
    },
    Correction {
        provider_reference: String,
        claimed_cents: Option<i32>,
    },
    /// Cash received. `reference` is the provider's payment number or other
    /// remittance evidence.
    Payment {
        reference: String,
        cents: i32,
        /// The Explanation of Payment line this payment was matched from.
        /// Recorded by payment matching, never from the wire.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remittance: Option<RemittanceLine>,
    },
    /// The provider's payment number, matched to a payment entered by hand
    /// under another `reference`. Changes no cash. Recorded by payment
    /// matching, never from the wire.
    PaymentReferenced {
        reference: String,
        cents: i32,
        payment_number: String,
        remittance: RemittanceLine,
    },
    Reversal {
        reference: String,
        cents: i32,
    },
}

/// Where a matched payment came from: the claim's line on the provider's
/// Explanation of Payment, filed on the Project, and the payment notice.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemittanceLine {
    pub claim_reference: String,
    pub explanation_asset_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_message_id: Option<String>,
}

impl Event {
    fn reference(&self) -> Result<Option<(&'static str, String)>, ClaimError> {
        let message;
        let (kind, value) = match self {
            Self::Submission {
                provider_reference: None,
                sent_message_id: None,
                ..
            } => {
                return Err(ClaimError::Invalid(
                    "enter the provider reference or the sent message id",
                ))
            }
            Self::Submission {
                provider_reference: Some(provider_reference),
                ..
            }
            | Self::ProviderReference { provider_reference }
            | Self::GroupSubmission {
                provider_reference, ..
            }
            | Self::Correction {
                provider_reference, ..
            } => ("claim", provider_reference),
            Self::Submission {
                sent_message_id: Some(sent),
                ..
            } => {
                // The message is the filing's evidence until the provider
                // answers with a reference; it may evidence one claim only.
                message = format!("message:{}", sent.trim());
                if !label(sent) {
                    return Err(ClaimError::Invalid("enter the sent message id as sent"));
                }
                ("claim", &message)
            }
            // One payment may pay several claims of the same plan: each
            // claim's line reserves the payment number with its claim number.
            Self::Payment {
                reference,
                remittance: Some(line),
                ..
            } if label(reference) => {
                message = format!("{} {}", reference.trim(), line.claim_reference.trim());
                ("payment", &message)
            }
            Self::PaymentReferenced {
                payment_number,
                remittance,
                ..
            } if label(payment_number) => {
                message = format!(
                    "{} {}",
                    payment_number.trim(),
                    remittance.claim_reference.trim()
                );
                ("payment", &message)
            }
            Self::Payment { reference, .. } | Self::Reversal { reference, .. } => {
                ("payment", reference)
            }
            Self::Denial { reference } | Self::Approval { reference, .. } if !label(reference) => {
                return Err(ClaimError::Invalid(
                    "enter a provider decision evidence reference",
                ))
            }
            Self::PreparedWithInterimAuthorization {
                authorization_reference,
            } if !label(authorization_reference) => {
                return Err(ClaimError::Invalid(
                    "enter the verified interim authorization reference",
                ));
            }
            _ => return Ok(None),
        };
        if !label(value) {
            return Err(ClaimError::Invalid(
                "enter a distinct provider or payment evidence reference",
            ));
        }
        Ok(Some((kind, value.to_ascii_lowercase())))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Completed,
    Prepared,
    Submitted,
    Approved,
    Denied,
    Grouped,
}

impl Stage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Prepared => "prepared",
            Self::Submitted => "submitted",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Grouped => "grouped",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct ClaimState {
    work: Work,
    stage: Stage,
    provider_reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    packet_asset_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_asset_id: Option<Uuid>,
    submitted_on: Option<NaiveDate>,
    claimed_cents: Option<i32>,
    approved_cents: Option<i32>,
    net_cents: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filing_rule: Option<FilingRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filing_due_on: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interim_filing_on: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    grouped_allocations: BTreeMap<Uuid, i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grouped_into: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grouped_allocation_cents: Option<i32>,
}

impl ClaimState {
    fn new(work: Work) -> Self {
        Self {
            work,
            stage: Stage::Completed,
            provider_reference: None,
            sent_message_id: None,
            packet_asset_id: None,
            receipt_asset_id: None,
            submitted_on: None,
            claimed_cents: None,
            approved_cents: None,
            net_cents: 0,
            filing_rule: None,
            filing_due_on: None,
            interim_filing_on: None,
            grouped_allocations: BTreeMap::new(),
            grouped_into: None,
            grouped_allocation_cents: None,
        }
    }

    fn filing(
        &self,
        current_rule: Option<&FilingRule>,
        closed_on: Option<NaiveDate>,
        as_of: NaiveDate,
    ) -> Result<Filing, ClaimError> {
        let rule = self.filing_rule.as_ref().or(current_rule);
        if let Some(due_on) = self.filing_due_on {
            let status = if due_on < as_of {
                FilingStatus::Expired
            } else if self.work.estimate()?.is_none() {
                FilingStatus::VerifyTerms
            } else {
                FilingStatus::Ready
            };
            return Ok(Filing {
                status,
                due_on: Some(due_on),
                fileable_on: rule
                    .filter(|_| status != FilingStatus::VerifyTerms)
                    .and_then(|rule| rule.filing_window_days)
                    .and_then(|days| due_on.checked_sub_days(Days::new(u64::from(days)))),
            });
        }
        let mut filing = self.work.filing(rule, closed_on, as_of)?;
        if filing.status == FilingStatus::Accruing {
            if let Some(on) = self.interim_filing_on.filter(|on| *on <= as_of) {
                filing.status = FilingStatus::Ready;
                filing.fileable_on = Some(on);
            }
        }
        Ok(filing)
    }

    async fn resolve_filing_rule(
        &self,
        connection: &mut sqlx::PgConnection,
        plan: Uuid,
    ) -> Result<Option<FilingRule>, sqlx::Error> {
        if let Some(rule) = &self.filing_rule {
            return Ok(Some(rule.clone()));
        }
        filing_rule(connection, plan, &self.work.benefit, self.work.performed_on).await
    }

    fn outstanding(&self) -> Option<i64> {
        self.approved_cents
            .map(|cents| (i64::from(cents) - self.net_cents).max(0))
    }

    fn estimate_for_filing(&self) -> Result<Option<i64>, ClaimError> {
        if self.stage == Stage::Grouped {
            return Ok(None);
        }
        if !self.grouped_allocations.is_empty() {
            return Ok(self.claimed_cents.map(i64::from));
        }
        self.work.estimate()
    }

    fn apply(&mut self, on: NaiveDate, event: &Event) -> Result<(), ClaimError> {
        if self.grouped_into.is_some() {
            return Err(ClaimError::Invalid(
                "record provider evidence on the claim that includes this work",
            ));
        }
        if on < self.work.performed_on || self.submitted_on.is_some_and(|submitted| on < submitted)
        {
            return Err(ClaimError::Invalid(
                "event date precedes service or submission",
            ));
        }
        match event {
            Event::WorkRecorded { work } if self.stage == Stage::Completed => {
                self.work = work.clone();
            }
            Event::AuthorizationConfirmed { authorization } => {
                self.work.authorization = Some(authorization.clone());
                self.work.estimate()?;
            }
            Event::Prepared | Event::PreparedWithInterimAuthorization { .. }
                if self.stage == Stage::Completed && self.work.estimate()?.is_some() =>
            {
                self.stage = Stage::Prepared;
                if matches!(event, Event::PreparedWithInterimAuthorization { .. }) {
                    self.interim_filing_on = Some(on);
                }
            }
            Event::Submission {
                provider_reference,
                sent_message_id,
                claimed_cents,
            } if self.stage == Stage::Prepared
                || (self.stage == Stage::Completed && claimed_cents.is_none()) =>
            {
                self.submit(on, provider_reference.as_deref(), *claimed_cents)?;
                self.sent_message_id.clone_from(sent_message_id);
            }
            Event::ProviderReference { provider_reference }
                if self.submitted_on.is_some() && self.provider_reference.is_none() =>
            {
                self.provider_reference = Some(provider_reference.clone());
            }
            Event::PacketFiled { asset_id, .. }
                if self.grouped_allocations.is_empty()
                    && matches!(
                        self.stage,
                        Stage::Completed | Stage::Prepared | Stage::Submitted
                    ) =>
            {
                self.packet_asset_id = Some(*asset_id);
            }
            Event::ReceiptFiled {
                asset_id,
                provider_reference,
                ..
            } if self.submitted_on.is_some()
                && self.provider_reference.as_deref().is_some_and(|reference| {
                    reference.eq_ignore_ascii_case(provider_reference)
                }) =>
            {
                self.receipt_asset_id = Some(*asset_id);
            }
            Event::Correction {
                provider_reference,
                claimed_cents,
            } if self.submitted_on.is_some() && self.grouped_allocations.is_empty() => {
                self.submit(on, Some(provider_reference), *claimed_cents)?;
            }
            Event::Approval { cents, .. } if self.stage == Stage::Submitted && *cents > 0 => {
                self.stage = Stage::Approved;
                self.approved_cents = Some(*cents);
            }
            Event::Denial { .. } if matches!(self.stage, Stage::Submitted | Stage::Approved) => {
                self.stage = Stage::Denied;
                self.approved_cents = None;
            }
            Event::Payment { cents, .. } if self.submitted_on.is_some() && *cents > 0 => {
                self.net_cents = self
                    .net_cents
                    .checked_add(i64::from(*cents))
                    .ok_or(ClaimError::Invalid("payment total is too large"))?;
            }
            Event::PaymentReferenced { cents, .. }
                if *cents > 0 && self.net_cents >= i64::from(*cents) => {}
            Event::Reversal { cents, .. } if *cents > 0 && self.net_cents >= i64::from(*cents) => {
                self.net_cents -= i64::from(*cents);
            }
            _ => {
                return Err(ClaimError::Invalid(
                    "claim stage, evidence, or amount does not permit this action",
                ))
            }
        }
        Ok(())
    }

    fn submit(
        &mut self,
        on: NaiveDate,
        reference: Option<&str>,
        cents: Option<i32>,
    ) -> Result<(), ClaimError> {
        if let Some(cents) = cents {
            let estimate = self.work.estimate()?;
            if cents <= 0 || estimate.is_none_or(|estimate| i64::from(cents) > estimate) {
                return Err(ClaimError::Invalid(
                    "claimed amount exceeds verified terms or is not positive",
                ));
            }
        }
        self.stage = Stage::Submitted;
        self.provider_reference = reference.map(str::to_owned);
        self.submitted_on.get_or_insert(on);
        self.claimed_cents = cents;
        self.approved_cents = None;
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub claim_id: Uuid,
    pub event_id: Uuid,
    pub occurred_on: NaiveDate,
    pub event: Event,
}

#[derive(Debug, Serialize)]
struct Evidence {
    id: Uuid,
    claim_id: Uuid,
    occurred_on: NaiveDate,
    recorded_at: DateTime<Utc>,
    actor_id: Uuid,
    event: Json<Event>,
}

#[derive(Debug, Serialize)]
pub struct Claim {
    id: Uuid,
    project_id: Uuid,
    legal_plan_id: Uuid,
    plan_case_number: String,
    state: Json<ClaimState>,
    estimated_cents: Option<i64>,
    approved_outstanding_cents: Option<i64>,
    evidence: Vec<Evidence>,
}

impl Claim {
    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.id
    }

    #[must_use]
    pub fn stage(&self) -> Stage {
        self.state.stage
    }

    #[must_use]
    pub fn provider_reference(&self) -> Option<String> {
        self.state.provider_reference.clone()
    }

    /// Confirmed cash received net of reversals.
    #[must_use]
    pub fn net_cents(&self) -> i64 {
        self.state.net_cents
    }
}

type ClaimRow = (Uuid, Uuid, Uuid, String, Json<ClaimState>);
type EvidenceRow = (Uuid, Uuid, NaiveDate, DateTime<Utc>, Uuid, Json<Event>);
type WorklistRow = (
    Uuid,
    String,
    String,
    Json<ClaimState>,
    bool,
    i64,
    Option<NaiveDate>,
    Option<Json<FilingRule>>,
);

impl From<ClaimRow> for Claim {
    fn from((id, project_id, legal_plan_id, plan_case_number, state): ClaimRow) -> Self {
        Self {
            id,
            project_id,
            legal_plan_id,
            plan_case_number,
            state,
            estimated_cents: None,
            approved_outstanding_cents: None,
            evidence: Vec::new(),
        }
    }
}

async fn read_evidence(
    tx: &mut Transaction<'_, Postgres>,
    claim: &mut Claim,
) -> Result<(), ClaimError> {
    claim.estimated_cents = claim.state.estimate_for_filing()?;
    claim.approved_outstanding_cents = claim.state.outstanding();
    let rows: Vec<EvidenceRow> = sqlx::query_as(
        "SELECT id, claim_id, occurred_on, recorded_at, actor_id, event FROM legal_plan_claim_event
         WHERE claim_id = $1 ORDER BY recorded_at, id",
    )
    .bind(claim.id)
    .fetch_all(&mut **tx)
    .await?;
    claim.evidence = rows
        .into_iter()
        .map(
            |(id, claim_id, occurred_on, recorded_at, actor_id, event)| Evidence {
                id,
                claim_id,
                occurred_on,
                recorded_at,
                actor_id,
                event,
            },
        )
        .collect();
    Ok(())
}

/// One dated exchange with the plan about a claim, in display order fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanExchange {
    pub occurred_on: NaiveDate,
    /// The Firm sent it; otherwise the plan did.
    pub to_plan: bool,
    pub what: &'static str,
    pub benefit: String,
    pub cents: Option<i64>,
    pub reference: Option<String>,
}

impl Event {
    /// What this event says passed between the Firm and the plan: who sent
    /// it, what it was, its amount and reference. `None` for the Firm's own
    /// bookkeeping.
    fn exchange(&self) -> Option<(bool, &'static str, Option<i32>, Option<&str>)> {
        Some(match self {
            Self::Submission {
                provider_reference,
                claimed_cents,
                ..
            } => (
                true,
                "Claim filed",
                *claimed_cents,
                provider_reference.as_deref(),
            ),
            Self::GroupSubmission {
                provider_reference,
                claimed_cents,
                ..
            } => (
                true,
                "Claim filed",
                Some(*claimed_cents),
                Some(provider_reference),
            ),
            Self::Correction {
                provider_reference,
                claimed_cents,
            } => (
                true,
                "Corrected claim filed",
                *claimed_cents,
                Some(provider_reference),
            ),
            Self::Approval { reference, cents } => {
                (false, "Claim approved", Some(*cents), Some(reference))
            }
            Self::Denial { reference } => (false, "Claim denied", None, Some(reference)),
            Self::Payment {
                reference, cents, ..
            } => (false, "Payment received", Some(*cents), Some(reference)),
            Self::Reversal { reference, cents } => {
                (false, "Payment reversed", Some(*cents), Some(reference))
            }
            _ => return None,
        })
    }
}

/// Every claim filing, decision and payment recorded with the plan on a
/// Project, oldest first.
///
/// # Errors
/// [`ClaimError`] when the Project's claims cannot be read.
pub async fn exchanges(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
) -> Result<Vec<PlanExchange>, ClaimError> {
    let mut rows = Vec::new();
    for claim in list(pg, project, firm).await? {
        let grouped = claim
            .evidence
            .iter()
            .any(|evidence| matches!(*evidence.event, Event::GroupSubmission { .. }));
        for evidence in &claim.evidence {
            // A group filing carries the same receipt as the entry it began from.
            if grouped && matches!(*evidence.event, Event::Submission { .. }) {
                continue;
            }
            if let Some((to_plan, what, cents, reference)) = evidence.event.exchange() {
                rows.push(PlanExchange {
                    occurred_on: evidence.occurred_on,
                    to_plan,
                    what,
                    benefit: claim.state.work.benefit.clone(),
                    cents: cents.map(i64::from),
                    reference: reference.map(str::to_owned),
                });
            }
        }
    }
    rows.sort_by_key(|row| row.occurred_on);
    Ok(rows)
}

pub async fn list(pg: &PostgresDb, project: Uuid, firm: Uuid) -> Result<Vec<Claim>, ClaimError> {
    let mut tx = pg.pool().begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let rows = claim_rows(&mut tx, project, firm).await?;
    let mut claims = rows
        .into_iter()
        .map(|(row, _)| Claim::from(row))
        .collect::<Vec<_>>();
    for claim in &mut claims {
        read_evidence(&mut tx, claim).await?;
    }
    tx.commit().await?;
    Ok(claims)
}

async fn claim_rows(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    firm: Uuid,
) -> Result<Vec<(ClaimRow, String)>, ClaimError> {
    use sqlx::{FromRow, Row};

    Ok(sqlx::query(
        "SELECT c.id, c.project_id, c.legal_plan_id, c.plan_case_number, c.state, l.name AS plan_name
         FROM legal_plan_claim c JOIN legal_plan l ON l.id = c.legal_plan_id
         JOIN project p ON p.id = c.project_id
         WHERE c.project_id = $1 AND l.firm_id = $2 AND p.firm_id = $2
         ORDER BY c.id",
    )
    .bind(project)
    .bind(firm)
    .try_map(|row| Ok((ClaimRow::from_row(&row)?, row.try_get("plan_name")?)))
    .fetch_all(connection)
    .await?)
}

/// Recorded claim amounts and the Time Entries already included in its actual minutes.
pub struct MatterClaim {
    pub plan_name: String,
    pub plan_case_number: String,
    pub attorney_minutes: Option<i32>,
    pub time_entry_ids: Vec<Uuid>,
    pub covered_minutes: Option<i32>,
    /// The verified hourly rate for approval, with zero for an authorized fixed fee.
    pub annotation_rate: Option<i32>,
    pub billing: model::billing_report::ClaimBilling,
    pub(crate) current_case: bool,
    pub(crate) filed_allocation_cents: Option<i32>,
}

/// Read claim snapshots for a Project after its participation and Firm capability checks.
pub async fn for_matter_billing(
    connection: &mut sqlx::PgConnection,
    project: &crate::projects::Project,
    firm: Uuid,
) -> Result<Vec<MatterClaim>, ClaimError> {
    let mut claims = Vec::new();
    let today = Utc::now().date_naive();
    for ((id, _, plan_id, plan_case_number, state), plan_name) in
        claim_rows(connection, project.id, firm).await?
    {
        let current_case = project.legal_plan_id == Some(plan_id)
            && project.plan_case_number.as_deref() == Some(plan_case_number.as_str());
        let mut billing = state.billing(id, &project.code)?;
        if matches!(state.stage, Stage::Completed | Stage::Prepared) {
            if let Some(rule) = state.resolve_filing_rule(connection, plan_id).await? {
                let closed_on = project
                    .plan_closed_on
                    .as_deref()
                    .filter(|_| current_case)
                    .and_then(|date| date.parse().ok());
                let filing = state.filing(Some(&rule), closed_on, today)?;
                let covered = state.work.covered_time();
                billing.filing = Some(ClaimFilingInstructions {
                    status: filing.status,
                    destination: rule.filing_destination,
                    filer: rule.filer,
                    due_on: filing.due_on,
                    fileable_on: filing.fileable_on,
                    covered_minutes_used: covered.map(|(used, _)| used),
                    covered_minutes_remaining: covered.map(|(_, remaining)| remaining),
                });
                billing.next_action = match filing.status {
                    FilingStatus::Accruing => {
                        Some("Wait for the configured filing milestone".to_owned())
                    }
                    FilingStatus::Expired => Some("Review the expired filing window".to_owned()),
                    _ => billing.next_action,
                };
            }
        }
        claims.push(MatterClaim {
            billing,
            plan_name,
            plan_case_number,
            attorney_minutes: state.work.attorney_minutes,
            covered_minutes: match state.work.authorization.as_ref() {
                Some(Authorization::CappedHours {
                    covered_minutes, ..
                }) => Some(*covered_minutes),
                _ => None,
            },
            annotation_rate: current_case.then(|| state.annotation_rate()).flatten(),
            time_entry_ids: state.0.work.time_entry_ids,
            current_case,
            filed_allocation_cents: state
                .0
                .grouped_allocation_cents
                .or_else(|| state.0.grouped_allocations.get(&id).copied()),
        });
    }
    Ok(claims)
}

impl ClaimState {
    fn annotation_rate(&self) -> Option<i32> {
        if self.stage != Stage::Completed || !self.work.time_entry_ids.is_empty() {
            return None;
        }
        match self.work.authorization.as_ref()? {
            Authorization::FixedFee { .. } => Some(0),
            Authorization::CappedHours {
                rate_cents_per_hour,
                ..
            } => Some(*rate_cents_per_hour),
        }
    }

    fn billing(
        &self,
        id: Uuid,
        project: &str,
    ) -> Result<model::billing_report::ClaimBilling, ClaimError> {
        let estimate = self.estimate_for_filing()?;
        let expected = self
            .approved_cents
            .or(self.claimed_cents)
            .map(i64::from)
            .or(estimate);
        let follow_up = match self.stage {
            Stage::Grouped => None,
            Stage::Denied => Some("Review denial"),
            _ if expected.is_some_and(|cents| self.net_cents >= cents) => None,
            Stage::Approved => Some("Check payment"),
            _ if estimate.is_none() => Some("Verify fee terms and completed work"),
            Stage::Completed => Some("Prepare claim"),
            Stage::Prepared => Some("File claim and record submission"),
            Stage::Submitted => Some("Check provider decision or payment"),
        };
        Ok(model::billing_report::ClaimBilling {
            project: project.to_owned(),
            id,
            benefit: self.work.benefit.clone(),
            performed_on: self.work.performed_on,
            status: self.stage.as_str().to_owned(),
            next_action: follow_up.map(str::to_owned),
            projected_fee_cents: estimate,
            filed_cents: self.claimed_cents,
            approved_outstanding_cents: self.outstanding(),
            net_cash_received_cents: self.net_cents,
            filing: None,
        })
    }
}

/// Lock the current plan case before loading a claim for explicit approval.
pub(crate) async fn for_annotation(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    claim_id: Uuid,
    date: NaiveDate,
    minutes: i32,
) -> Result<(Claim, i32), crate::time_entries::TimeEntryError> {
    use crate::time_entries::TimeEntryError;
    sqlx::query("SELECT id FROM project WHERE id=$1 FOR UPDATE")
        .bind(project)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(TimeEntryError::NotFound)?;
    let row: ClaimRow = sqlx::query_as(
        "SELECT c.id, c.project_id, c.legal_plan_id, c.plan_case_number, c.state
         FROM legal_plan_claim c JOIN project p ON p.id=c.project_id
         JOIN legal_plan l ON l.id=c.legal_plan_id AND l.firm_id=p.firm_id
         WHERE c.id=$1 AND p.id=$2 AND c.legal_plan_id=p.legal_plan_id
           AND c.plan_case_number=p.plan_case_number",
    )
    .bind(claim_id)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(TimeEntryError::NotFound)?;
    let claim = Claim::from(row);
    let rate = claim
        .state
        .annotation_rate()
        .filter(|_| {
            claim.state.work.performed_on == date
                && claim
                    .state
                    .work
                    .attorney_minutes
                    .is_none_or(|attested| attested == minutes)
        })
        .ok_or(TimeEntryError::Invalid("claim does not match this time"))?;
    Ok((claim, rate))
}

/// Replace attested claim minutes with their Time Entry evidence in the same transaction.
pub(crate) async fn link_annotation(
    tx: &mut Transaction<'_, Postgres>,
    mut claim: Claim,
    actor: Uuid,
    entry: Uuid,
    minutes: i32,
) -> Result<(), sqlx::Error> {
    let work = &mut claim.state.0.work;
    work.time_entry_ids.push(entry);
    work.attorney_minutes = Some(minutes);
    let mut evidence = work.clone();
    evidence.attorney_minutes = None;
    sqlx::query("UPDATE legal_plan_claim SET state=$1 WHERE id=$2")
        .bind(&claim.state)
        .bind(claim.id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO legal_plan_claim_event (id,claim_id,legal_plan_id,actor_id,occurred_on,event)
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(Uuid::new_v4())
    .bind(claim.id)
    .bind(claim.legal_plan_id)
    .bind(actor)
    .bind(Utc::now().date_naive())
    .bind(Json(Event::WorkRecorded { work: evidence }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Record one lawyer-confirmed claim event. A retry with the same event id
/// and payload returns the claim unchanged.
///
/// # Errors
/// [`ClaimError`] for an invalid transition, a reused reference, or a
/// database failure.
pub async fn record(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    actor: Uuid,
    timezone: chrono_tz::Tz,
    change: Change,
) -> Result<Claim, ClaimError> {
    if matches!(change.event, Event::GroupSubmission { .. }) {
        return group::record(pg, project, firm, actor, timezone, change).await;
    }
    if matches!(change.event, Event::GroupedInto { .. }) {
        return Err(ClaimError::Invalid(
            "group the work from the claim that holds the provider reference",
        ));
    }
    if matches!(change.event, Event::PacketFiled { .. }) {
        return Err(ClaimError::Invalid(
            "file a claim packet with `navigator project billing packet`",
        ));
    }
    if matches!(
        change.event,
        Event::Payment {
            remittance: Some(_),
            ..
        } | Event::PaymentReferenced { .. }
    ) {
        return Err(ClaimError::Invalid(
            "match a provider payment with `navigator legal-plans payments match`",
        ));
    }
    if matches!(change.event, Event::ReceiptFiled { .. }) {
        return Err(ClaimError::Invalid(
            "file a submission receipt with `navigator project billing receipt`",
        ));
    }
    record_change(pg, project, firm, actor, timezone, change).await
}

#[allow(clippy::too_many_lines)] // Transaction keeps claim snapshot, evidence, and retry checks together.
async fn record_change(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    actor: Uuid,
    timezone: chrono_tz::Tz,
    change: Change,
) -> Result<Claim, ClaimError> {
    let today = Utc::now().date_naive();
    if change.occurred_on > today {
        return Err(ClaimError::Invalid("event date is in the future"));
    }
    let mut reference = change.event.reference()?;
    let mut tx = pg.pool().begin().await?;
    // Serialize creation and changes against this Project and its plan link.
    let link = lock_project(&mut tx, project, firm).await?;
    let existing: Option<ClaimRow> = sqlx::query_as(
        "SELECT c.id, c.project_id, c.legal_plan_id, c.plan_case_number, c.state
         FROM legal_plan_claim c JOIN legal_plan l ON l.id = c.legal_plan_id
         WHERE c.id = $1 AND c.project_id = $2 AND l.firm_id = $3",
    )
    .bind(change.claim_id)
    .bind(project)
    .bind(firm)
    .fetch_optional(&mut *tx)
    .await?;
    let creating = existing.is_none();
    let mut claim = if let Some(row) = existing {
        let mut claim = Claim::from(row);
        read_evidence(&mut tx, &mut claim).await?;
        if let Some(event) = claim
            .evidence
            .iter()
            .find(|event| event.id == change.event_id)
        {
            if event.occurred_on == change.occurred_on && event.event.0 == change.event {
                return Ok(claim);
            }
            return Err(ClaimError::Duplicate);
        }
        let applied_event = if let Event::WorkRecorded { work } = &change.event {
            let plan = plan_name(&mut tx, firm, claim.legal_plan_id).await?;
            let changed_identity = work.benefit != claim.state.work.benefit
                || work.performed_on != claim.state.work.performed_on;
            if changed_identity && claim.state.filing_due_on.is_some() {
                return Err(ClaimError::Invalid(
                    "the docketed claim's benefit and service date are fixed",
                ));
            }
            if changed_identity || claim.state.filing_rule.is_none() {
                claim.state.filing_rule = filing_rule(
                    &mut tx,
                    claim.legal_plan_id,
                    &work.benefit,
                    work.performed_on,
                )
                .await?;
            }
            let work = verified_work(
                &mut tx,
                project,
                claim.id,
                work,
                &plan,
                today,
                claim.state.filing_rule.is_some(),
            )
            .await?;
            Event::WorkRecorded { work }
        } else {
            change.event.clone()
        };
        if matches!(&applied_event, Event::WorkRecorded { work } if change.occurred_on < work.performed_on)
        {
            return Err(ClaimError::Invalid("work record predates service"));
        }
        if reference.as_ref().is_some_and(|(kind, value)| {
            *kind == "claim" && claim.plan_case_number.eq_ignore_ascii_case(value)
        }) {
            return Err(ClaimError::Invalid(
                "a claim reference must identify the filing, not the plan case",
            ));
        }
        if matches!(change.event, Event::Correction { .. })
            && reference.is_some()
            && claim
                .evidence
                .iter()
                .any(|item| item.event.reference().ok().flatten() == reference)
        {
            // The reference is already exclusively reserved to this claim.
            reference = None;
        }
        let interim = matches!(
            applied_event,
            Event::PreparedWithInterimAuthorization { .. }
        );
        if interim || matches!(applied_event, Event::Prepared) {
            adopt_filing_rule(&mut tx, &mut claim).await?;
            let closed_on = plan_case_closed(&link, &claim);
            let filing = claim.state.filing(None, closed_on, change.occurred_on)?;
            let awaiting_hours = claim.state.work.covered_time().filter(|(_, remaining)| {
                *remaining > 0
                    && claim.state.filing_rule.as_ref().is_some_and(|rule| {
                        matches!(
                            rule.trigger,
                            FilingTrigger::HoursExhausted
                                | FilingTrigger::HoursExhaustedOrMatterClosed
                        )
                    })
            });
            match (filing.status, interim, awaiting_hours) {
                (FilingStatus::Ready, false, _) | (FilingStatus::Accruing, true, Some(_)) => {}
                (FilingStatus::Ready | FilingStatus::Accruing, true, _) => {
                    return Err(ClaimError::Invalid(
                        "interim authorization applies only to a claim still accruing covered hours",
                    ))
                }
                (FilingStatus::VerifyTerms, _, _) => {
                    return Err(ClaimError::Invalid(
                        "verify the claim's fee and filing terms before preparing",
                    ))
                }
                (FilingStatus::Accruing, false, Some((_, remaining))) => {
                    return Err(ClaimError::AccruingHours(remaining))
                }
                (FilingStatus::Accruing, false, None) => {
                    return Err(ClaimError::Invalid(
                        "the configured claim filing milestone has not occurred",
                    ))
                }
                (FilingStatus::Expired, _, _) => {
                    return Err(ClaimError::Invalid(
                        "the configured claim filing window has elapsed",
                    ))
                }
            }
        }
        claim.state.apply(change.occurred_on, &applied_event)?;
        claim
    } else {
        let Event::WorkRecorded { work } = &change.event else {
            return Err(ClaimError::NotFound);
        };
        let (Some(plan_id), Some(ref case_number), _) = link else {
            return Err(ClaimError::NotFound);
        };
        let plan = plan_name(&mut tx, firm, plan_id).await?;
        let rule = filing_rule(&mut tx, plan_id, &work.benefit, work.performed_on).await?;
        let work = verified_work(
            &mut tx,
            project,
            change.claim_id,
            work,
            &plan,
            today,
            rule.is_some(),
        )
        .await?;
        if change.occurred_on < work.performed_on {
            return Err(ClaimError::Invalid("work record predates service"));
        }
        let mut state = ClaimState::new(work);
        state.filing_rule = rule;
        Claim::from((
            change.claim_id,
            project,
            plan_id,
            case_number.clone(),
            Json(state),
        ))
    };
    let filed = matches!(&change.event, Event::Submission { .. });
    if filed || matches!(claim.state.stage, Stage::Completed | Stage::Prepared) {
        adopt_filing_rule(&mut tx, &mut claim).await?;
        if claim.state.filing_rule.is_some() {
            let filing =
                claim
                    .state
                    .filing(None, plan_case_closed(&link, &claim), change.occurred_on)?;
            claim.state.filing_due_on = filing.due_on;
            let due_on = filing.due_on.map(|date| crate::project_deadlines::DueOn {
                date,
                timezone,
                cutoff: None,
            });
            crate::project_deadlines::record_claim_filing(
                &mut tx, project, claim.id, due_on, filed,
            )
            .await?;
        }
    }
    if creating {
        sqlx::query(
            "INSERT INTO legal_plan_claim (id, project_id, legal_plan_id, plan_case_number, state)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(claim.id)
        .bind(project)
        .bind(claim.legal_plan_id)
        .bind(&claim.plan_case_number)
        .bind(&claim.state)
        .execute(&mut *tx)
        .await
        .map_err(write_error)?;
    } else {
        update_snapshot(&mut tx, &claim).await?;
    }
    insert_evidence(&mut tx, &claim, actor, change, reference).await?;
    read_evidence(&mut tx, &mut claim).await?;
    tx.commit().await?;
    Ok(claim)
}

type PlanLink = (Option<Uuid>, Option<String>, Option<NaiveDate>);

async fn lock_project(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    firm: Uuid,
) -> Result<PlanLink, ClaimError> {
    sqlx::query_as(
        "SELECT legal_plan_id, plan_case_number, plan_closed_on
         FROM project WHERE id = $1 AND firm_id = $2 FOR UPDATE",
    )
    .bind(project)
    .bind(firm)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ClaimError::NotFound)
}

async fn update_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    claim: &Claim,
) -> Result<(), ClaimError> {
    sqlx::query("UPDATE legal_plan_claim SET state = $1 WHERE id = $2")
        .bind(&claim.state)
        .bind(claim.id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn insert_evidence(
    tx: &mut Transaction<'_, Postgres>,
    claim: &Claim,
    actor: Uuid,
    change: Change,
    reference: Option<(&str, String)>,
) -> Result<(), ClaimError> {
    let (kind, reference) = reference.unzip();
    sqlx::query(
        "INSERT INTO legal_plan_claim_event
         (id, claim_id, legal_plan_id, actor_id, occurred_on, event, reference_kind, reference)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(change.event_id)
    .bind(claim.id)
    .bind(claim.legal_plan_id)
    .bind(actor)
    .bind(change.occurred_on)
    .bind(Json(change.event))
    .bind(kind)
    .bind(reference)
    .execute(&mut **tx)
    .await
    .map_err(write_error)?;
    Ok(())
}

fn plan_case_closed(link: &PlanLink, claim: &Claim) -> Option<NaiveDate> {
    link.2.filter(|_| {
        link.0 == Some(claim.legal_plan_id)
            && link.1.as_deref() == Some(claim.plan_case_number.as_str())
    })
}

async fn adopt_filing_rule(
    connection: &mut sqlx::PgConnection,
    claim: &mut Claim,
) -> Result<(), ClaimError> {
    if claim.state.filing_rule.is_none() {
        let work = &claim.state.work;
        claim.state.filing_rule = filing_rule(
            connection,
            claim.legal_plan_id,
            &work.benefit,
            work.performed_on,
        )
        .await?;
    }
    Ok(())
}

/// Link a filed claim packet to its claim. Filing the same packet again
/// changes nothing.
///
/// # Errors
/// [`ClaimError`] when the claim is not on the Project or its stage is past
/// filing.
pub async fn record_packet(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    actor: Uuid,
    claim: Uuid,
    (asset_id, sha256): (Uuid, &str),
    timezone: chrono_tz::Tz,
) -> Result<Claim, ClaimError> {
    let event = Event::PacketFiled {
        asset_id,
        sha256: sha256.to_owned(),
    };
    // One event per (claim, packet): a repeated filing replays it.
    let digest = <sha2::Sha256 as sha2::Digest>::digest(format!("packet:{claim}:{asset_id}"));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let event_id = uuid::Builder::from_random_bytes(bytes).into_uuid();
    record_change(
        pg,
        project,
        firm,
        actor,
        timezone,
        Change {
            claim_id: claim,
            event_id,
            occurred_on: Utc::now().date_naive(),
            event,
        },
    )
    .await
}

/// The claim and its plan for a packet: the verified work, its plan case,
/// and the stage it stands at.
pub struct PacketClaim {
    pub id: Uuid,
    pub plan_id: Uuid,
    pub plan_name: String,
    pub plan_case_number: String,
    pub work: Work,
    pub stage: &'static str,
    pub covered_cents: Option<i64>,
    pub claimed_cents: Option<i32>,
    pub(crate) filing_rule: Option<FilingRule>,
}

/// Read one claim on `project` for its packet.
///
/// # Errors
/// [`ClaimError::NotFound`] outside the Project and Firm.
pub async fn for_packet(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
) -> Result<PacketClaim, ClaimError> {
    let mut connection = pg.pool().acquire().await?;
    let ((id, _, plan_id, plan_case_number, state), plan_name) =
        claim_rows(&mut connection, project, firm)
            .await?
            .into_iter()
            .find(|((id, ..), _)| *id == claim)
            .ok_or(ClaimError::NotFound)?;
    let state = state.0;
    if state.stage == Stage::Grouped {
        return Err(ClaimError::Invalid("use the claim that includes this work"));
    }
    if !state.grouped_allocations.is_empty() {
        return Err(ClaimError::Invalid(
            "use the original provider evidence for a grouped filing",
        ));
    }
    Ok(PacketClaim {
        id,
        plan_id,
        plan_name,
        plan_case_number,
        covered_cents: state.work.estimate()?,
        claimed_cents: state.claimed_cents,
        filing_rule: state.resolve_filing_rule(&mut connection, plan_id).await?,
        stage: state.stage.as_str(),
        work: state.work,
    })
}

async fn verified_work(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    claim: Uuid,
    work: &Work,
    plan: &str,
    today: NaiveDate,
    configured: bool,
) -> Result<Work, ClaimError> {
    let mut work = work.clone();
    if !work.time_entry_ids.is_empty() {
        if work.attorney_minutes.is_some() || work.time_entry_ids.len() > 1_000 {
            return Err(ClaimError::Invalid(
                "supply Time Entry IDs or attested minutes",
            ));
        }
        let minutes: Vec<i32> = sqlx::query_scalar(
            "SELECT t.minutes FROM time_entry t
             WHERE t.id = ANY($1) AND t.project_id = $2 AND t.performed_on <= $3
             AND t.billing_status = 'unbilled'
             AND NOT EXISTS (
                 SELECT 1 FROM legal_plan_claim c WHERE c.project_id = $2 AND c.id <> $4
                 AND (c.state->'work'->'time_entry_ids') ? t.id::text
             ) ORDER BY t.performed_on, t.id FOR UPDATE OF t",
        )
        .bind(&work.time_entry_ids)
        .bind(project)
        .bind(work.performed_on)
        .bind(claim)
        .fetch_all(&mut **tx)
        .await?;
        if minutes.len() != work.time_entry_ids.len() {
            return Err(ClaimError::Invalid(
                "Time Entries must be distinct, unused, and on this Project",
            ));
        }
        work.attorney_minutes = Some(minutes.into_iter().sum());
    }
    work.validate(plan, today, configured)?;
    Ok(work)
}

fn write_error(error: sqlx::Error) -> ClaimError {
    if error
        .as_database_error()
        .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
    {
        ClaimError::Duplicate
    } else {
        error.into()
    }
}

async fn plan_name(
    tx: &mut Transaction<'_, Postgres>,
    firm: Uuid,
    id: Uuid,
) -> Result<String, ClaimError> {
    sqlx::query_scalar("SELECT name FROM legal_plan WHERE id = $1 AND firm_id = $2")
        .bind(id)
        .bind(firm)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ClaimError::NotFound)
}

#[derive(Debug)]
struct ReviewRow {
    id: Uuid,
    code: String,
    plan: String,
    state: Json<ClaimState>,
    recorded_this_week: bool,
    net_collected_this_week_cents: i64,
    closed_on: Option<NaiveDate>,
    filing_rule: Option<FilingRule>,
}

#[derive(Debug, Serialize)]
struct FollowUp {
    claim_id: Uuid,
    project: String,
    status: Stage,
    service_date: NaiveDate,
    days_since_submission: Option<i64>,
    provider_reference: Option<String>,
    net_collected_cents: i64,
    estimated_cents: Option<i64>,
    claimed_cents: Option<i32>,
    approved_outstanding_cents: Option<i64>,
    pending_minutes: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filing_status: Option<FilingStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filing_due_on: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filing_destination: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filer: Option<String>,
}

impl FollowUp {
    fn priority(&self) -> (u8, NaiveDate, Reverse<i64>, Reverse<i64>, Uuid) {
        let group = match (self.filing_status, self.status) {
            (Some(FilingStatus::Ready), _) => 0,
            (_, Stage::Submitted | Stage::Approved) => 1,
            (Some(FilingStatus::Accruing), _) => 3,
            _ => 2,
        };
        let amount = self
            .approved_outstanding_cents
            .or_else(|| {
                self.claimed_cents
                    .map(|cents| i64::from(cents) - self.net_collected_cents)
            })
            .or(self.estimated_cents)
            .unwrap_or_default();
        (
            group,
            self.filing_due_on.unwrap_or(NaiveDate::MAX),
            Reverse(amount),
            Reverse(self.days_since_submission.unwrap_or_default()),
            self.claim_id,
        )
    }
}

#[derive(Debug, Default, Serialize)]
struct PlanTotals {
    work_count: usize,
    touched_this_week: usize,
    attorney_minutes: i64,
    claims_missing_attorney_time: usize,
    net_collected_cents: i64,
    net_collected_this_week_cents: i64,
    net_collected_without_attorney_time_cents: i64,
    net_collected_per_attorney_hour_cents: Option<i64>,
    #[serde(flatten)]
    filing_review: FilingReviewTotal,
    needs_verification_count: usize,
    accruing_count: usize,
    expired_count: usize,
    submitted_unpaid_count: usize,
    denied_count: usize,
    approved_outstanding_cents: i64,
    pending_attorney_minutes: i64,
    items: Vec<FollowUp>,
    closed_projects_without_claim_count: usize,
    closed_projects_without_claim: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Worklist {
    as_of: NaiveDate,
    plans: BTreeMap<String, PlanTotals>,
    filing_review: FilingReview,
}

pub async fn worklist(
    pg: &PostgresDb,
    firm: Uuid,
    visible_projects: Option<&[Uuid]>,
) -> Result<Worklist, ClaimError> {
    let mut tx = pg.pool().begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let rows: Vec<WorklistRow> = sqlx::query_as(
        "SELECT c.id, p.code, l.name AS plan, c.state,
         EXISTS (SELECT 1 FROM legal_plan_claim_event e WHERE e.claim_id = c.id
         AND e.recorded_at >= now() - interval '7 days') AS recorded_this_week,
         COALESCE((SELECT sum(CASE e.event->>'type'
             WHEN 'payment' THEN (e.event->>'cents')::integer
             WHEN 'reversal' THEN -(e.event->>'cents')::integer END)
         FROM legal_plan_claim_event e WHERE e.claim_id = c.id
         AND e.occurred_on > CURRENT_DATE - 7), 0) AS net_collected_this_week_cents,
         CASE WHEN c.legal_plan_id = p.legal_plan_id AND c.plan_case_number = p.plan_case_number
              THEN p.plan_closed_on END,
         to_jsonb(rule) - 'legal_plan_id'
         FROM legal_plan_claim c JOIN project p ON p.id = c.project_id
         JOIN legal_plan l ON l.id = c.legal_plan_id
         LEFT JOIN LATERAL (
             SELECT r.* FROM legal_plan_filing_rule r
             WHERE r.legal_plan_id=c.legal_plan_id
               AND r.benefit_code=c.state->'work'->>'benefit'
               AND r.effective_on <= (c.state->'work'->>'performed_on')::date
             ORDER BY r.effective_on DESC LIMIT 1
         ) rule ON TRUE
         WHERE p.firm_id = $1 AND l.firm_id = $1 AND ($2::uuid[] IS NULL OR p.id = ANY($2))
         ORDER BY (c.state->>'submitted_on') NULLS FIRST, c.state->'work'->>'performed_on', c.id",
    )
    .bind(firm)
    .bind(visible_projects)
    .fetch_all(&mut *tx)
    .await?;
    let closed: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT l.name, p.code,
                EXISTS (SELECT 1 FROM legal_plan_filing_rule r WHERE r.legal_plan_id = l.id)
         FROM project p JOIN legal_plan l ON l.id = p.legal_plan_id
         WHERE p.firm_id = $1 AND l.firm_id = $1 AND ($2::uuid[] IS NULL OR p.id = ANY($2))
         AND (p.status = 'closed' OR p.plan_closed_on IS NOT NULL)
         AND NOT EXISTS (SELECT 1 FROM legal_plan_claim c WHERE c.project_id = p.id
             AND c.legal_plan_id = l.id AND c.plan_case_number = p.plan_case_number)
         ORDER BY l.name, p.code",
    )
    .bind(firm)
    .bind(visible_projects)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let rows = rows
        .into_iter()
        .map(
            |(
                id,
                code,
                plan,
                state,
                recorded_this_week,
                net_collected_this_week_cents,
                closed_on,
                rule,
            )| {
                ReviewRow {
                    id,
                    code,
                    plan,
                    state,
                    recorded_this_week,
                    net_collected_this_week_cents,
                    closed_on,
                    filing_rule: rule.map(|rule| rule.0),
                }
            },
        )
        .collect();
    let mut report = summarize(Utc::now().date_naive(), rows, visible_projects.is_some())?;
    for (plan, code, configured) in closed {
        if !configured
            && !matches!(
                provider_for_plan_name(&plan),
                Some(PlanProvider::Arag | PlanProvider::LegalEase)
            )
        {
            continue;
        }
        let totals = report.plans.entry(plan).or_default();
        totals.closed_projects_without_claim_count += 1;
        if visible_projects.is_some() {
            totals.closed_projects_without_claim.push(code);
        }
    }
    Ok(report)
}

fn tally_filing(
    totals: &mut PlanTotals,
    review: &mut FilingReview,
    plan: &str,
    service: Service,
    filing: Option<&Filing>,
    estimate: Option<i64>,
) -> Result<(), ClaimError> {
    match (filing.map(|item| item.status), estimate) {
        (Some(FilingStatus::Ready), Some(cents)) => {
            let carrier = match service {
                Service::AragAdviceOnly | Service::AragRepresentation => &mut review.arag,
                Service::LegalEaseLegalGuard | Service::LegalEasePaymentAuthorization => {
                    &mut review.legal_ease
                }
                Service::Manual => review.other_plans.entry(plan.to_owned()).or_default(),
            };
            for subtotal in [&mut totals.filing_review, carrier] {
                subtotal.eligible_unsubmitted_count += 1;
                subtotal.eligible_unsubmitted_cents = subtotal
                    .eligible_unsubmitted_cents
                    .checked_add(cents)
                    .ok_or(ClaimError::Invalid("filing review total is too large"))?;
            }
        }
        (Some(FilingStatus::Accruing), _) => totals.accruing_count += 1,
        (Some(FilingStatus::Expired), _) => totals.expired_count += 1,
        _ => totals.needs_verification_count += 1,
    }
    Ok(())
}

fn summarize(
    today: NaiveDate,
    rows: Vec<ReviewRow>,
    show_projects: bool,
) -> Result<Worklist, ClaimError> {
    let mut plans = BTreeMap::<String, PlanTotals>::new();
    let mut filing_review = FilingReview::default();
    for row in rows {
        let totals = plans.entry(row.plan.clone()).or_default();
        let state = row.state.0;
        let selected_rule = state.filing_rule.as_ref().or(row.filing_rule.as_ref());
        totals.work_count += 1;
        totals.touched_this_week += usize::from(row.recorded_this_week);
        totals.net_collected_cents += state.net_cents;
        totals.net_collected_this_week_cents += row.net_collected_this_week_cents;
        if let Some(minutes) = state.work.attorney_minutes {
            totals.attorney_minutes += i64::from(minutes);
        } else {
            totals.claims_missing_attorney_time += 1;
            totals.net_collected_without_attorney_time_cents += state.net_cents;
        }
        if state.stage == Stage::Grouped {
            continue;
        }
        let estimate = state.estimate_for_filing()?;
        let outstanding = state.outstanding();
        let pending_minutes = match state.work.authorization {
            Some(Authorization::CappedHours {
                pending_minutes, ..
            }) => pending_minutes,
            _ => 0,
        };
        totals.pending_attorney_minutes += i64::from(pending_minutes);
        let filing = matches!(state.stage, Stage::Completed | Stage::Prepared)
            .then(|| state.filing(row.filing_rule.as_ref(), row.closed_on, today))
            .transpose()?;
        match state.stage {
            Stage::Completed | Stage::Prepared => tally_filing(
                totals,
                &mut filing_review,
                &row.plan,
                state.work.service,
                filing.as_ref(),
                estimate,
            )?,
            Stage::Denied => totals.denied_count += 1,
            Stage::Submitted
                if state.net_cents == 0
                    || state
                        .claimed_cents
                        .is_none_or(|claimed| state.net_cents < i64::from(claimed)) =>
            {
                totals.submitted_unpaid_count += 1;
            }
            Stage::Approved => totals.approved_outstanding_cents += outstanding.unwrap_or_default(),
            Stage::Submitted | Stage::Grouped => {}
        }
        if show_projects && (outstanding != Some(0) || pending_minutes > 0) {
            totals.items.push(FollowUp {
                claim_id: row.id,
                project: row.code,
                status: state.stage,
                service_date: state.work.performed_on,
                days_since_submission: state.submitted_on.map(|date| (today - date).num_days()),
                provider_reference: state.provider_reference,
                net_collected_cents: state.net_cents,
                estimated_cents: estimate,
                claimed_cents: state.claimed_cents,
                approved_outstanding_cents: outstanding,
                pending_minutes: (pending_minutes > 0).then_some(pending_minutes),
                filing_status: filing.as_ref().map(|item| item.status),
                filing_due_on: filing.and_then(|item| item.due_on),
                filing_destination: selected_rule.map(|rule| rule.filing_destination.clone()),
                filer: selected_rule.map(|rule| rule.filer.clone()),
            });
        }
    }
    for totals in plans.values_mut() {
        totals.items.sort_by_key(FollowUp::priority);
        if totals.attorney_minutes > 0 {
            let known_cash =
                totals.net_collected_cents - totals.net_collected_without_attorney_time_cents;
            let numerator = known_cash
                .checked_mul(60)
                .ok_or(ClaimError::Invalid("collection total is too large"))?;
            totals.net_collected_per_attorney_hour_cents = Some(
                crate::plan_metrics::round_half_away_from_zero(numerator, totals.attorney_minutes),
            );
        }
    }
    Ok(Worklist {
        as_of: today,
        plans,
        filing_review,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lifecycle_tests {
    use super::tests::{claim, date};
    use super::*;

    fn fixed_fee(service: Service, cents: i32) -> Work {
        claim(
            service,
            Some(Authorization::FixedFee {
                reference: "sample-fixed-fee".into(),
                cents,
            }),
        )
    }

    fn capped(covered_minutes: i32, pending_minutes: i32) -> Work {
        claim(
            Service::LegalEasePaymentAuthorization,
            Some(Authorization::CappedHours {
                reference: "sample-authorization".into(),
                rate_cents_per_hour: 6_000,
                covered_minutes,
                pending_minutes,
            }),
        )
    }

    fn invalid(result: Result<(), ClaimError>) -> String {
        let refused = result.unwrap_err();
        assert!(matches!(refused, ClaimError::Invalid(_)), "{refused:?}");
        refused.to_string()
    }

    #[test]
    fn labels_reject_blank_padded_long_or_control_text() {
        assert!(label("sample-reference"));
        assert!(!label(""));
        assert!(!label(" padded"));
        assert!(!label(&"x".repeat(129)));
        assert!(label(&"x".repeat(128)));
        assert!(!label("line\u{7}bell"));
    }

    #[test]
    fn estimates_refuse_malformed_authorizations_and_wait_for_confirmed_time() {
        for authorization in [
            Authorization::FixedFee {
                reference: String::new(),
                cents: 100,
            },
            Authorization::FixedFee {
                reference: "sample".into(),
                cents: 0,
            },
            Authorization::CappedHours {
                reference: "sample".into(),
                rate_cents_per_hour: 0,
                covered_minutes: 60,
                pending_minutes: 0,
            },
            Authorization::CappedHours {
                reference: "sample".into(),
                rate_cents_per_hour: 100,
                covered_minutes: 0,
                pending_minutes: 0,
            },
            Authorization::CappedHours {
                reference: "sample".into(),
                rate_cents_per_hour: 100,
                covered_minutes: 60,
                pending_minutes: -1,
            },
        ] {
            let work = claim(Service::LegalEaseLegalGuard, Some(authorization));
            assert!(matches!(work.estimate(), Err(ClaimError::Invalid(_))));
            assert!(work
                .validate("LegalEASE", date("2026-11-21"), false)
                .is_err());
        }
        let mut advice = fixed_fee(Service::AragAdviceOnly, 5_000);
        advice.attorney_minutes = None;
        assert_eq!(advice.estimate().unwrap(), None, "advice needs its time");
        let mut representation = fixed_fee(Service::AragRepresentation, 5_000);
        representation.attorney_minutes = None;
        assert_eq!(representation.estimate().unwrap(), Some(5_000));
        let mut hours = capped(60, 0);
        hours.attorney_minutes = None;
        assert_eq!(hours.estimate().unwrap(), None);
        assert_eq!(hours.covered_time(), None);
        hours.attorney_minutes = Some(30);
        assert_eq!(hours.covered_time(), Some((30, 30)));
        hours.attorney_minutes = Some(600);
        assert_eq!(hours.covered_time(), Some((60, 0)));
        assert_eq!(hours.estimate().unwrap(), Some(6_000));
        assert_eq!(fixed_fee(Service::Manual, 100).covered_time(), None);
    }

    #[test]
    fn validation_refuses_future_service_blank_benefits_and_nonpositive_minutes() {
        let today = date("2026-11-21");
        let mut work = fixed_fee(Service::LegalEaseLegalGuard, 9_000);
        work.performed_on = date("2026-11-22");
        assert!(invalid(work.validate("LegalEASE", today, false)).contains("service date"));
        work.performed_on = date("2026-11-01");
        work.benefit = " padded".into();
        assert!(work.validate("LegalEASE", today, false).is_err());
        work.benefit = "SYNTHETIC".into();
        work.attorney_minutes = Some(0);
        assert!(work.validate("LegalEASE", today, false).is_err());
        work.attorney_minutes = None;
        assert!(work.validate("LegalEASE", today, false).is_ok());
    }

    #[test]
    fn an_unconfigured_benefit_is_ready_only_with_a_verified_carrier_fee() {
        let as_of = date("2026-11-21");
        let ready = fixed_fee(Service::LegalEaseLegalGuard, 9_000)
            .filing(None, None, as_of)
            .unwrap();
        assert_eq!(ready.status, FilingStatus::Ready);
        assert_eq!(ready.due_on, None);
        assert_eq!(ready.fileable_on, None);
        for work in [
            fixed_fee(Service::Manual, 9_000),
            claim(Service::LegalEaseLegalGuard, None),
        ] {
            assert_eq!(
                work.filing(None, None, as_of).unwrap().status,
                FilingStatus::VerifyTerms
            );
        }
    }

    #[test]
    fn filing_triggers_follow_service_hours_and_closure() {
        let mut rule = FilingRule {
            benefit_code: "SYNTHETIC".into(),
            effective_on: date("2026-10-01"),
            trigger: FilingTrigger::ServiceCompleted,
            filing_window_days: None,
            filing_destination: "https://plan.example/claims".into(),
            filer: "Handling lawyer".into(),
        };
        let work = capped(60, 0);
        let as_of = date("2026-11-21");
        let filing = work.filing(Some(&rule), None, as_of).unwrap();
        assert_eq!(filing.status, FilingStatus::Ready);
        assert_eq!(filing.due_on, None, "no window, no due date");
        assert_eq!(filing.fileable_on, Some(date("2026-11-01")));
        rule.trigger = FilingTrigger::HoursExhausted;
        assert_eq!(
            work.filing(Some(&rule), None, as_of).unwrap().fileable_on,
            Some(date("2026-11-01")),
            "90 minutes exhaust a 60-minute cap"
        );
        assert_eq!(
            capped(120, 0)
                .filing(Some(&rule), None, as_of)
                .unwrap()
                .status,
            FilingStatus::Accruing
        );
        rule.trigger = FilingTrigger::MatterClosed;
        let closed = work
            .filing(Some(&rule), Some(date("2026-10-15")), as_of)
            .unwrap();
        assert_eq!(
            closed.fileable_on,
            Some(date("2026-11-01")),
            "closure before service counts from the service date"
        );
        assert_eq!(
            work.filing(Some(&rule), Some(date("2026-11-30")), as_of)
                .unwrap()
                .status,
            FilingStatus::Accruing,
            "a future closure has not occurred"
        );
        rule.filing_window_days = Some(u32::MAX);
        let far = Work {
            performed_on: NaiveDate::MAX - Days::new(1),
            ..work.clone()
        };
        rule.trigger = FilingTrigger::ServiceCompleted;
        assert!(far.filing(Some(&rule), None, NaiveDate::MAX).is_err());
    }

    #[test]
    fn a_recorded_due_date_and_interim_authorization_govern_the_stored_claim() {
        let rule = FilingRule {
            benefit_code: "SYNTHETIC".into(),
            effective_on: date("2026-10-01"),
            trigger: FilingTrigger::MatterClosed,
            filing_window_days: Some(10),
            filing_destination: "https://plan.example/claims".into(),
            filer: "Handling lawyer".into(),
        };
        let mut state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        state.filing_due_on = Some(date("2026-11-20"));
        let due = state.filing(Some(&rule), None, date("2026-11-19")).unwrap();
        assert_eq!(due.status, FilingStatus::Ready);
        assert_eq!(due.fileable_on, Some(date("2026-11-10")));
        assert_eq!(
            state
                .filing(Some(&rule), None, date("2026-11-21"))
                .unwrap()
                .status,
            FilingStatus::Expired
        );
        let unpriced = ClaimState {
            filing_due_on: Some(date("2026-11-20")),
            ..ClaimState::new(claim(Service::LegalEaseLegalGuard, None))
        };
        let verify = unpriced
            .filing(Some(&rule), None, date("2026-11-19"))
            .unwrap();
        assert_eq!(verify.status, FilingStatus::VerifyTerms);
        assert_eq!(verify.fileable_on, None);

        let mut interim = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        let as_of = date("2026-11-21");
        assert_eq!(
            interim.filing(Some(&rule), None, as_of).unwrap().status,
            FilingStatus::Accruing
        );
        interim
            .apply(
                date("2026-11-05"),
                &Event::PreparedWithInterimAuthorization {
                    authorization_reference: "sample-interim".into(),
                },
            )
            .unwrap();
        let filing = interim.filing(Some(&rule), None, as_of).unwrap();
        assert_eq!(filing.status, FilingStatus::Ready);
        assert_eq!(filing.fileable_on, Some(date("2026-11-05")));
        assert_eq!(
            interim
                .filing(Some(&rule), None, date("2026-11-04"))
                .unwrap()
                .status,
            FilingStatus::Accruing,
            "the interim authorization is not yet in effect"
        );
    }

    #[test]
    fn event_references_are_normalized_and_blank_evidence_is_refused() {
        let line = RemittanceLine {
            claim_reference: " CLAIM-7 ".into(),
            explanation_asset_id: Uuid::nil(),
            notice_message_id: None,
        };
        let cases = [
            (
                Event::ProviderReference {
                    provider_reference: "SAMPLE-Claim".into(),
                },
                Some(("claim", "sample-claim")),
            ),
            (
                Event::Correction {
                    provider_reference: "Sample-Corrected".into(),
                    claimed_cents: None,
                },
                Some(("claim", "sample-corrected")),
            ),
            (
                Event::Payment {
                    reference: "PAY-1".into(),
                    cents: 100,
                    remittance: Some(line.clone()),
                },
                Some(("payment", "pay-1 claim-7")),
            ),
            (
                Event::PaymentReferenced {
                    reference: "hand-entered".into(),
                    cents: 100,
                    payment_number: "PAY-2".into(),
                    remittance: line,
                },
                Some(("payment", "pay-2 claim-7")),
            ),
            (
                Event::Reversal {
                    reference: "Reversal-1".into(),
                    cents: 100,
                },
                Some(("payment", "reversal-1")),
            ),
            (Event::Prepared, None),
            (
                Event::Approval {
                    reference: "approval".into(),
                    cents: 100,
                },
                None,
            ),
            (
                Event::PreparedWithInterimAuthorization {
                    authorization_reference: "interim".into(),
                },
                None,
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(
                event.reference().unwrap(),
                expected.map(|(kind, value)| (kind, value.to_owned())),
                "{event:?}"
            );
        }
        for event in [
            Event::Denial {
                reference: String::new(),
            },
            Event::Approval {
                reference: " padded".into(),
                cents: 100,
            },
            Event::PreparedWithInterimAuthorization {
                authorization_reference: String::new(),
            },
            Event::Submission {
                provider_reference: None,
                sent_message_id: Some(" padded".into()),
                claimed_cents: None,
            },
            Event::Payment {
                reference: String::new(),
                cents: 100,
                remittance: None,
            },
        ] {
            assert!(
                matches!(event.reference(), Err(ClaimError::Invalid(_))),
                "{event:?}"
            );
        }
    }

    #[test]
    fn claim_transitions_refuse_out_of_order_dates_stages_and_amounts() {
        let on = date("2026-11-21");
        let mut state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        assert!(invalid(state.apply(date("2026-10-01"), &Event::Prepared)).contains("precedes"));
        let mut revised = fixed_fee(Service::LegalEaseLegalGuard, 8_000);
        revised.benefit = "REVISED".into();
        state
            .apply(
                on,
                &Event::WorkRecorded {
                    work: revised.clone(),
                },
            )
            .unwrap();
        assert_eq!(state.work.benefit, "REVISED");
        state
            .apply(
                on,
                &Event::AuthorizationConfirmed {
                    authorization: Authorization::FixedFee {
                        reference: "sample-confirmed".into(),
                        cents: 9_000,
                    },
                },
            )
            .unwrap();
        assert!(state
            .apply(
                on,
                &Event::AuthorizationConfirmed {
                    authorization: Authorization::FixedFee {
                        reference: "sample-confirmed".into(),
                        cents: -1,
                    },
                },
            )
            .is_err());
        state.work.authorization = Some(Authorization::FixedFee {
            reference: "sample-confirmed".into(),
            cents: 9_000,
        });
        assert!(
            state
                .apply(
                    on,
                    &Event::Approval {
                        reference: "early".into(),
                        cents: 100
                    }
                )
                .is_err(),
            "no approval before submission"
        );
        assert!(state
            .apply(
                on,
                &Event::Payment {
                    reference: "early".into(),
                    cents: 100,
                    remittance: None
                }
            )
            .is_err());
        state.apply(on, &Event::Prepared).unwrap();
        assert!(
            state
                .apply(on, &Event::WorkRecorded { work: revised })
                .is_err(),
            "work is fixed once prepared"
        );
        assert!(invalid(state.apply(
            on,
            &Event::Submission {
                provider_reference: Some("sample-claim".into()),
                sent_message_id: None,
                claimed_cents: Some(9_001),
            },
        ))
        .contains("exceeds"));
        assert!(state
            .apply(
                on,
                &Event::Submission {
                    provider_reference: Some("sample-claim".into()),
                    sent_message_id: None,
                    claimed_cents: Some(0),
                },
            )
            .is_err());
        state
            .apply(
                on,
                &Event::Submission {
                    provider_reference: Some("sample-claim".into()),
                    sent_message_id: None,
                    claimed_cents: Some(9_000),
                },
            )
            .unwrap();
        assert_eq!(state.stage, Stage::Submitted);
    }

    #[test]
    fn a_submitted_claim_takes_receipts_corrections_approval_and_cash_in_order() {
        let on = date("2026-11-21");
        let mut state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        state
            .apply(
                on,
                &Event::Submission {
                    provider_reference: Some("sample-claim".into()),
                    sent_message_id: None,
                    claimed_cents: None,
                },
            )
            .unwrap();
        assert!(state
            .apply(
                date("2026-11-20"),
                &Event::Approval {
                    reference: "late".into(),
                    cents: 100
                }
            )
            .is_err());
        let receipt = |reference: &str| Event::ReceiptFiled {
            asset_id: Uuid::nil(),
            sha256: "0".repeat(64),
            provider_reference: reference.into(),
            message_id: None,
        };
        assert!(state.apply(on, &receipt("other-claim")).is_err());
        state.apply(on, &receipt("SAMPLE-CLAIM")).unwrap();
        assert_eq!(state.receipt_asset_id, Some(Uuid::nil()));
        state
            .apply(
                date("2026-11-22"),
                &Event::Correction {
                    provider_reference: "sample-corrected".into(),
                    claimed_cents: Some(8_500),
                },
            )
            .unwrap();
        assert_eq!(
            state.submitted_on,
            Some(on),
            "a correction keeps the filing date"
        );
        assert_eq!(state.claimed_cents, Some(8_500));
        assert!(state
            .apply(
                on,
                &Event::Approval {
                    reference: "zero".into(),
                    cents: 0
                }
            )
            .is_err());
        state
            .apply(
                on,
                &Event::Approval {
                    reference: "approval".into(),
                    cents: 8_500,
                },
            )
            .unwrap();
        assert_eq!(state.stage, Stage::Approved);
        assert_eq!(state.outstanding(), Some(8_500));
        state
            .apply(
                on,
                &Event::Payment {
                    reference: "pay".into(),
                    cents: 9_000,
                    remittance: None,
                },
            )
            .unwrap();
        assert_eq!(state.outstanding(), Some(0), "overpayment floors at zero");
    }

    #[test]
    fn a_matched_payment_number_and_reversals_never_exceed_the_cash_received() {
        let on = date("2026-11-21");
        let mut state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        state.submitted_on = Some(on);
        state.stage = Stage::Submitted;
        state.net_cents = 9_000;
        let referenced = |cents| Event::PaymentReferenced {
            reference: "pay".into(),
            cents,
            payment_number: "PAY-9".into(),
            remittance: RemittanceLine {
                claim_reference: "sample-corrected".into(),
                explanation_asset_id: Uuid::nil(),
                notice_message_id: None,
            },
        };
        state.apply(on, &referenced(9_000)).unwrap();
        assert_eq!(state.net_cents, 9_000, "a referenced payment moves no cash");
        assert!(state.apply(on, &referenced(9_001)).is_err());
        assert!(state
            .apply(
                on,
                &Event::Reversal {
                    reference: "rev".into(),
                    cents: 9_001
                }
            )
            .is_err());
        state.net_cents = i64::MAX;
        assert!(invalid(state.apply(
            on,
            &Event::Payment {
                reference: "pay".into(),
                cents: 1,
                remittance: None
            }
        ))
        .contains("too large"));
    }

    #[test]
    fn billing_names_the_next_action_for_each_stage() {
        let next = |state: &ClaimState| {
            state
                .billing(Uuid::nil(), "sample-matter")
                .unwrap()
                .next_action
        };
        let mut state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        assert_eq!(next(&state).as_deref(), Some("Prepare claim"));
        state.stage = Stage::Prepared;
        assert_eq!(
            next(&state).as_deref(),
            Some("File claim and record submission")
        );
        state.stage = Stage::Approved;
        state.approved_cents = Some(9_000);
        assert_eq!(next(&state).as_deref(), Some("Check payment"));
        state.net_cents = 9_000;
        assert_eq!(next(&state), None, "paid in full");
        let billing = state.billing(Uuid::nil(), "sample-matter").unwrap();
        assert_eq!(billing.status, "approved");
        assert_eq!(billing.approved_outstanding_cents, Some(0));
        state.stage = Stage::Denied;
        assert_eq!(next(&state).as_deref(), Some("Review denial"));
        assert_eq!(state.billing(Uuid::nil(), "x").unwrap().status, "denied");
        let unpriced = ClaimState::new(claim(Service::LegalEaseLegalGuard, None));
        assert_eq!(
            next(&unpriced).as_deref(),
            Some("Verify fee terms and completed work")
        );
        let mut approved = ClaimState::new(claim(Service::LegalEaseLegalGuard, None));
        approved.stage = Stage::Approved;
        approved.approved_cents = Some(100);
        assert_eq!(next(&approved).as_deref(), Some("Check payment"));
        let broken = ClaimState::new(claim(
            Service::LegalEaseLegalGuard,
            Some(Authorization::FixedFee {
                reference: String::new(),
                cents: 1,
            }),
        ));
        assert!(broken.billing(Uuid::nil(), "x").is_err());
    }

    #[test]
    fn only_an_unlinked_completed_claim_offers_a_time_annotation_rate() {
        let mut fixed = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        assert_eq!(fixed.annotation_rate(), Some(0));
        let hours = ClaimState::new(capped(60, 0));
        assert_eq!(hours.annotation_rate(), Some(6_000));
        assert_eq!(
            ClaimState::new(claim(Service::LegalEaseLegalGuard, None)).annotation_rate(),
            None
        );
        fixed.work.time_entry_ids.push(Uuid::nil());
        assert_eq!(fixed.annotation_rate(), None);
        fixed.work.time_entry_ids.clear();
        fixed.stage = Stage::Prepared;
        assert_eq!(fixed.annotation_rate(), None);
    }

    #[test]
    fn a_closed_plan_case_counts_only_for_the_claims_own_case() {
        let state = ClaimState::new(fixed_fee(Service::LegalEaseLegalGuard, 9_000));
        let plan = Uuid::new_v4();
        let claim = Claim::from((
            Uuid::nil(),
            Uuid::nil(),
            plan,
            "CASE-1".to_owned(),
            Json(state),
        ));
        assert_eq!(claim.id(), Uuid::nil());
        assert_eq!(claim.stage(), Stage::Completed);
        assert_eq!(claim.provider_reference(), None);
        assert_eq!(claim.net_cents(), 0);
        let closed = Some(date("2026-11-30"));
        assert_eq!(
            plan_case_closed(&(Some(plan), Some("CASE-1".into()), closed), &claim),
            closed
        );
        assert_eq!(
            plan_case_closed(&(Some(plan), Some("CASE-2".into()), closed), &claim),
            None
        );
        assert_eq!(
            plan_case_closed(
                &(Some(Uuid::new_v4()), Some("CASE-1".into()), closed),
                &claim
            ),
            None
        );
        assert_eq!(
            plan_case_closed(&(Some(plan), Some("CASE-1".into()), None), &claim),
            None
        );
    }

    #[test]
    fn the_worklist_lists_follow_ups_and_counts_each_stage() {
        let today = date("2026-11-21");
        let rule = FilingRule {
            benefit_code: "SYNTHETIC".into(),
            effective_on: date("2026-10-01"),
            trigger: FilingTrigger::MatterClosed,
            filing_window_days: Some(5),
            filing_destination: "https://plan.example/claims".into(),
            filer: "Handling lawyer".into(),
        };
        let row =
            |plan: &str, state: ClaimState, closed_on, filing_rule: Option<FilingRule>| ReviewRow {
                id: Uuid::new_v4(),
                code: "sample-matter".into(),
                plan: plan.into(),
                state: Json(state),
                recorded_this_week: false,
                net_collected_this_week_cents: 0,
                closed_on,
                filing_rule,
            };
        let fee = || fixed_fee(Service::Manual, 4_000);
        let mut denied = ClaimState::new(fee());
        denied.stage = Stage::Denied;
        let mut approved = ClaimState::new(fee());
        approved.stage = Stage::Approved;
        approved.submitted_on = Some(date("2026-11-11"));
        approved.approved_cents = Some(4_000);
        approved.net_cents = 1_000;
        let mut submitted = ClaimState::new(fee());
        submitted.stage = Stage::Submitted;
        submitted.claimed_cents = Some(4_000);
        submitted.net_cents = 1_000;
        let mut paid = ClaimState::new(fee());
        paid.stage = Stage::Submitted;
        paid.claimed_cents = Some(4_000);
        paid.net_cents = 4_000;
        paid.approved_cents = None;
        let report = summarize(
            today,
            vec![
                row("Example Plan", ClaimState::new(fee()), None, None),
                row(
                    "Example Plan",
                    ClaimState::new(fee()),
                    None,
                    Some(rule.clone()),
                ),
                row(
                    "Example Plan",
                    ClaimState::new(fee()),
                    Some(date("2026-11-02")),
                    Some(rule.clone()),
                ),
                row(
                    "Example Plan",
                    ClaimState::new(fee()),
                    Some(date("2026-11-20")),
                    Some(rule),
                ),
                row("Example Plan", denied, None, None),
                row("Example Plan", approved, None, None),
                row("Example Plan", submitted, None, None),
                row("Example Plan", paid, None, None),
                row("LegalEASE", ClaimState::new(capped(60, 45)), None, None),
            ],
            true,
        )
        .unwrap();
        let json = serde_json::to_value(&report).unwrap();
        let plan = &json["plans"]["Example Plan"];
        assert_eq!(plan["items"][0]["filing_status"], "ready");
        assert_eq!(plan["items"][0]["filing_due_on"], "2026-11-25");
        assert_eq!(plan["work_count"], 8);
        assert_eq!(plan["needs_verification_count"], 1);
        assert_eq!(plan["accruing_count"], 1);
        assert_eq!(plan["expired_count"], 1);
        assert_eq!(plan["eligible_unsubmitted_count"], 1);
        assert_eq!(plan["denied_count"], 1);
        assert_eq!(plan["submitted_unpaid_count"], 1);
        assert_eq!(plan["approved_outstanding_cents"], 3_000);
        assert_eq!(
            json["filing_review"]["Example Plan"]["eligible_unsubmitted_cents"],
            4_000
        );
        let items = plan["items"].as_array().unwrap();
        let approved_item = items
            .iter()
            .find(|item| item["status"] == "approved")
            .unwrap();
        assert_eq!(approved_item["days_since_submission"], 10);
        assert_eq!(approved_item["approved_outstanding_cents"], 3_000);
        let expired = items
            .iter()
            .find(|item| item["filing_status"] == "expired")
            .unwrap();
        assert_eq!(expired["filing_due_on"], "2026-11-07");
        assert_eq!(expired["filer"], "Handling lawyer");
        let legal_ease = &json["plans"]["LegalEASE"];
        assert_eq!(legal_ease["pending_attorney_minutes"], 45);
        assert_eq!(legal_ease["items"][0]["pending_minutes"], 45);
    }
}
