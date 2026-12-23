//! Read-only billing views used by Navigator and the portal.
use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Claims with verified fee terms awaiting a lawyer's filing review.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct FilingReviewTotal {
    pub eligible_unsubmitted_count: usize,
    pub eligible_unsubmitted_cents: i64,
}

/// Reporting both carriers makes an empty queue visible in the requested scope.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct FilingReview {
    #[serde(rename = "ARAG")]
    pub arag: FilingReviewTotal,
    #[serde(rename = "LegalEASE")]
    pub legal_ease: FilingReviewTotal,
    #[serde(flatten)]
    pub other_plans: BTreeMap<String, FilingReviewTotal>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BillingReport {
    pub needs_my_action: Vec<BillingAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accruing_claims: Vec<ClaimBilling>,
    pub my_time: Vec<BillingTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_time: Option<Vec<BillingTime>>,
    pub verified_projected_fees: Vec<FeeProjection>,
    pub unverified_fees: Vec<UnverifiedFee>,
    pub contingency: Vec<ContingencyBilling>,
    pub other_claims: Vec<ClaimBilling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_coverage: Option<PlanCoverageReport>,
}

/// Recorded hourly benefit ceilings for the authorized open Projects in this report.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PlanCoverageReport {
    pub projects: Vec<ProjectPlanCoverage>,
    pub verified_ceiling_cents: i64,
    pub verified_remaining_cents: i64,
    pub unverified_projects: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProjectPlanCoverage {
    pub project: String,
    pub benefit: Option<String>,
    pub ceiling_cents: Option<i64>,
    pub recorded_cents: i64,
    pub claimed_cents: i64,
    pub remaining_cents: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BillingAction {
    Claim(ClaimBilling),
    PendingAnnotation {
        project: String,
        annotation_id: Uuid,
        change_id: String,
        performed_on: NaiveDate,
        next_action: String,
    },
    /// Time Entry Proposals awaiting the lawyer's review.
    PendingProposals {
        project: String,
        pending_proposals: usize,
        next_action: String,
    },
    UnallocatedWork {
        project: String,
        next_action: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClaimBilling {
    pub project: String,
    pub id: Uuid,
    pub benefit: String,
    pub performed_on: NaiveDate,
    pub status: String,
    pub next_action: Option<String>,
    pub projected_fee_cents: Option<i64>,
    pub filed_cents: Option<i32>,
    pub approved_outstanding_cents: Option<i64>,
    pub net_cash_received_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filing: Option<ClaimFilingInstructions>,
}

impl ClaimBilling {
    /// The filing label to show in place of the recorded stage when it clarifies eligibility.
    #[must_use]
    pub fn filing_label(&self) -> Option<&'static str> {
        match self.filing.as_ref()?.status {
            ClaimFilingStatus::Accruing => Some("Accruing"),
            ClaimFilingStatus::Ready if self.status == "completed" => Some("Fileable"),
            ClaimFilingStatus::Expired => Some("Filing window expired"),
            _ => None,
        }
    }
}

/// Instructions from the verified benefit rule recorded on an unfiled claim.
#[derive(Debug, Serialize, Deserialize)]
pub struct ClaimFilingInstructions {
    pub status: ClaimFilingStatus,
    pub destination: String,
    pub filer: String,
    pub due_on: Option<NaiveDate>,
    pub fileable_on: Option<NaiveDate>,
    pub covered_minutes_used: Option<i32>,
    pub covered_minutes_remaining: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimFilingStatus {
    VerifyTerms,
    Accruing,
    Ready,
    Expired,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BillingTime {
    pub project: String,
    pub id: Uuid,
    pub performed_on: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timekeeper: Option<Uuid>,
    pub minutes: i32,
    pub description: String,
    pub status: String,
    /// Recorded after the day the work was done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backfilled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FeeProjection {
    pub project: String,
    pub basis: String,
    pub projected_fee_cents: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UnverifiedFee {
    pub project: String,
    pub basis: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ContingencyBilling {
    pub project: String,
    pub fee_agreement_notation_id: Uuid,
    pub effective_on: NaiveDate,
    pub costs_deducted: String,
    pub recovery_basis: String,
    pub tiers: Vec<ContingencyTier>,
    pub hybrid_rate_cents_per_hour: Option<i32>,
    pub estimate_recorded_on: Option<NaiveDate>,
    pub stale_estimate: bool,
    pub outcomes: Vec<ContingencyScenario>,
    pub projected_fee_cents: Option<i64>,
    pub expected_cash_cents: Option<i64>,
    pub fee_received_cents: Option<i64>,
    pub costs_recovered_cents: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ContingencyScenario {
    pub outcome: String,
    pub probability_bps: i32,
    pub gross_recovery_cents: Option<i64>,
    pub fee_bps: i32,
    pub fee_cents: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ContingencyTier {
    pub stage: String,
    pub fee_bps: i32,
}

#[cfg(test)]
mod tests {
    use super::ClaimBilling;

    fn label(filing: &str, status: &str) -> Option<&'static str> {
        let claim: ClaimBilling = serde_json::from_value(serde_json::json!({
            "project": "sample-estate", "id": uuid::Uuid::nil(), "benefit": "Consultation",
            "performed_on": "2030-01-02", "status": status, "net_cash_received_cents": 0,
            "filing": {"status": filing, "destination": "Plan portal", "filer": "Firm"},
        }))
        .unwrap();
        claim.filing_label()
    }

    #[test]
    fn a_claim_label_says_when_it_can_be_filed_and_when_that_window_has_closed() {
        assert_eq!(label("accruing", "completed"), Some("Accruing"));
        assert_eq!(label("ready", "completed"), Some("Fileable"));
        assert_eq!(label("ready", "scheduled"), None);
        assert_eq!(label("expired", "completed"), Some("Filing window expired"));
    }
}
