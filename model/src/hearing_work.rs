//! Objectives, coverage decisions, and outcome reports for a hearing.

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::project_deadlines::HearingMode;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HearingWork {
    #[serde(default)]
    pub objectives: Vec<String>,
    pub report: Option<OutcomeReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage: Vec<CoverageOffer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageOffer {
    pub id: Uuid,
    pub responsible: Uuid,
    pub substitute: Uuid,
    pub calendar_sequence: Option<i64>,
    pub starts_at: DateTime<FixedOffset>,
    pub offered_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
}

impl HearingWork {
    #[must_use]
    pub fn current_coverage(
        &self,
        responsible: Option<Uuid>,
        calendar_sequence: Option<i64>,
        starts_at: DateTime<FixedOffset>,
    ) -> Option<&CoverageOffer> {
        self.coverage.last().filter(|offer| {
            Some(offer.responsible) == responsible
                && offer.starts_at == starts_at
                && offer.calendar_sequence == calendar_sequence
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum CoverageAction {
    Offer { offer_id: Uuid, substitute: Uuid },
    Accept { offer_id: Uuid },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeReport {
    pub filed_by: Uuid,
    pub filed_at: DateTime<Utc>,
    pub next_proposal_id: Option<Uuid>,
    pub details: ReportInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectiveResult {
    Met,
    PartlyMet,
    NotMet,
}

impl ObjectiveResult {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Met => "Met",
            Self::PartlyMet => "Partly met",
            Self::NotMet => "Not met",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportInput {
    pub mode: HearingMode,
    pub appearances: String,
    pub results: Vec<ObjectiveResult>,
    pub order: String,
    pub next_at: Option<DateTime<FixedOffset>>,
}

impl ReportInput {
    pub fn validate(
        &self,
        objective_count: usize,
        start: DateTime<FixedOffset>,
    ) -> Result<(), &'static str> {
        let valid = |value: &str, max| !value.trim().is_empty() && value.chars().count() <= max;
        if self.mode == HearingMode::Unknown || !valid(&self.appearances, 500) {
            return Err("record who appeared and how");
        }
        if self.results.len() != objective_count {
            return Err("record one result for each objective");
        }
        if !valid(&self.order, 4000) {
            return Err("record what the court ordered");
        }
        if self.next_at.is_some_and(|next| next <= start) {
            return Err("the next hearing must follow the reported hearing");
        }
        Ok(())
    }
}

/// Validate and normalize the responsible lawyer's ordered objectives.
pub fn objectives(lines: Vec<String>) -> Result<Vec<String>, &'static str> {
    if !(1..=3).contains(&lines.len()) {
        return Err("write one to three objectives");
    }
    lines
        .into_iter()
        .map(|line| {
            let line = line.trim();
            if line.is_empty() || line.chars().count() > 240 || line.contains(['\n', '\r']) {
                return Err("each objective needs one short line");
            }
            Ok(line.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_bound_to_the_responsible_lawyer_and_calendar_revision() {
        let start = "2030-01-01T20:00:00Z".parse().unwrap();
        let offer = CoverageOffer {
            id: Uuid::new_v4(),
            responsible: Uuid::new_v4(),
            substitute: Uuid::new_v4(),
            starts_at: start,
            offered_at: "2029-12-30T09:00:00Z".parse().unwrap(),
            accepted_at: Some("2029-12-30T10:00:00Z".parse().unwrap()),
            calendar_sequence: Some(3),
        };
        let work = HearingWork {
            coverage: vec![offer.clone()],
            ..HearingWork::default()
        };
        assert_eq!(
            work.current_coverage(Some(offer.responsible), Some(3), start),
            Some(&offer)
        );
        assert_eq!(
            work.current_coverage(Some(offer.responsible), Some(4), start),
            None
        );
        assert_eq!(
            work.current_coverage(Some(offer.substitute), Some(3), start),
            None
        );
    }

    #[test]
    fn objectives_preserve_order_and_refuse_empty_or_multiline_values() {
        let lines = [" First outcome ", "Second outcome", "Third outcome"].map(str::to_owned);
        assert_eq!(
            objectives(lines.to_vec()).unwrap(),
            ["First outcome", "Second outcome", "Third outcome"]
        );
        assert!(objectives(Vec::new()).is_err());
        assert!(objectives(vec!["One\nTwo".into()]).is_err());
        assert!(objectives(vec!["Outcome".into(); 4]).is_err());
    }

    #[test]
    fn report_requires_one_result_per_objective_and_a_later_next_date() {
        let start = "2030-01-01T20:00:00Z".parse().unwrap();
        let mut report = ReportInput {
            mode: HearingMode::InPerson,
            appearances: "The filing lawyer appeared".into(),
            results: vec![ObjectiveResult::Met, ObjectiveResult::NotMet],
            order: "Continued for further hearing".into(),
            next_at: Some("2030-01-22T10:00:00-08:00".parse().unwrap()),
        };
        assert!(report.validate(2, start).is_ok());
        assert!(report.validate(3, start).is_err());
        report.next_at = Some(start);
        assert!(report.validate(2, start).is_err());
    }
}
