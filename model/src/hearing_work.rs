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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<HearingBrief>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage: Vec<CoverageOffer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HearingRevision {
    pub starts_at: DateTime<FixedOffset>,
    pub calendar_sequence: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HearingBrief {
    pub recorded_by: Uuid,
    pub recorded_at: DateTime<Utc>,
    pub revision: HearingRevision,
    pub details: BriefInput,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefInput {
    pub source_document_id: Uuid,
    pub department: Option<String>,
    pub meeting_id: Option<String>,
    pub passcode: Option<String>,
    pub dial_in: Option<String>,
    pub client_attendance: Option<String>,
    pub client_confirmed: Option<bool>,
    pub client_phone: Option<String>,
    pub opposition: Option<String>,
    pub hearing_scope: Option<String>,
    pub outside_scope: Option<String>,
    pub what_to_bring: Option<String>,
    pub stipulations: Option<String>,
    #[serde(default)]
    pub paper_ids: Vec<Uuid>,
}

impl BriefInput {
    pub fn validate(mut self) -> Result<Self, &'static str> {
        if self.source_document_id.is_nil() {
            return Err("select a Project source document for the hearing brief");
        }
        let mut distinct = std::collections::HashSet::new();
        if self.paper_ids.len() > 20
            || self
                .paper_ids
                .iter()
                .any(|id| id.is_nil() || !distinct.insert(*id))
        {
            return Err("select up to twenty distinct File-Ready documents");
        }
        for field in [
            &mut self.department,
            &mut self.meeting_id,
            &mut self.passcode,
            &mut self.dial_in,
            &mut self.client_attendance,
            &mut self.client_phone,
            &mut self.opposition,
            &mut self.hearing_scope,
            &mut self.outside_scope,
            &mut self.what_to_bring,
            &mut self.stipulations,
        ] {
            if let Some(value) = field.take() {
                let value = value.trim();
                if value.chars().count() > 500 || value.chars().any(char::is_control) {
                    return Err("use short, single-line hearing details");
                }
                if !value.is_empty() {
                    *field = Some(value.to_owned());
                }
            }
        }
        Ok(self)
    }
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
    pub fn current_brief(
        &self,
        starts_at: DateTime<FixedOffset>,
        calendar_sequence: Option<i64>,
    ) -> Option<&HearingBrief> {
        self.brief.as_ref().filter(|brief| {
            brief.revision.starts_at == starts_at
                && brief.revision.calendar_sequence == calendar_sequence
        })
    }

    /// The lawyer expected to appear once any coverage has been accepted.
    #[must_use]
    pub fn appearance_lawyer(
        &self,
        starts_at: DateTime<FixedOffset>,
        calendar_sequence: Option<i64>,
        responsible: Option<Uuid>,
    ) -> Option<Uuid> {
        self.current_coverage(responsible, calendar_sequence, starts_at)
            .filter(|offer| offer.accepted_at.is_some())
            .map(|offer| offer.substitute)
            .or(responsible)
    }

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
    fn hearing_brief_requires_a_source_and_distinct_papers() {
        let doc = Uuid::new_v4();
        let input = BriefInput {
            source_document_id: Uuid::new_v4(),
            department: Some(" Department A ".into()),
            paper_ids: vec![doc],
            ..BriefInput::default()
        };
        assert_eq!(
            input.clone().validate().unwrap().department.as_deref(),
            Some("Department A")
        );
        assert!(BriefInput {
            source_document_id: Uuid::nil(),
            ..input.clone()
        }
        .validate()
        .is_err());
        assert!(BriefInput {
            paper_ids: vec![doc, doc],
            ..input.clone()
        }
        .validate()
        .is_err());
        assert_eq!(
            BriefInput {
                opposition: Some("first line\nsecond line".into()),
                ..input
            }
            .validate()
            .unwrap_err(),
            "use short, single-line hearing details"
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

    #[test]
    fn a_report_says_who_appeared_what_was_ordered_and_how_each_objective_ended() {
        assert_eq!(
            [
                ObjectiveResult::Met,
                ObjectiveResult::PartlyMet,
                ObjectiveResult::NotMet
            ]
            .map(ObjectiveResult::label),
            ["Met", "Partly met", "Not met"]
        );
        let start = "2030-01-01T20:00:00Z".parse().unwrap();
        let mut report = ReportInput {
            mode: HearingMode::Unknown,
            appearances: "The filing lawyer appeared".into(),
            results: Vec::new(),
            order: " ".into(),
            next_at: None,
        };
        assert_eq!(
            report.validate(0, start),
            Err("record who appeared and how")
        );
        report.mode = HearingMode::InPerson;
        assert_eq!(
            report.validate(0, start),
            Err("record what the court ordered")
        );
    }
}
