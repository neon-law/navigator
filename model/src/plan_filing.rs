//! Firm-owned filing rules for covered Legal Plan benefits.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The event that opens a window to submit a covered claim.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FilingTrigger {
    ServiceCompleted,
    HoursExhausted,
    MatterClosed,
    HoursExhaustedOrMatterClosed,
}

impl FilingTrigger {
    /// The stable spelling used in configuration files and storage.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ServiceCompleted => "service_completed",
            Self::HoursExhausted => "hours_exhausted",
            Self::MatterClosed => "matter_closed",
            Self::HoursExhaustedOrMatterClosed => "hours_exhausted_or_matter_closed",
        }
    }
}

/// A dated rule for one exact benefit code on a Legal Plan.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FilingRule {
    pub benefit_code: String,
    pub effective_on: NaiveDate,
    pub trigger: FilingTrigger,
    pub filing_window_days: Option<u32>,
    pub filing_destination: String,
    pub filer: String,
}

/// What a plan pays for one covered benefit in one state from `effective_on`: one
/// [Plan Fee Schedule](../../docs/glossary/plan-fee-schedule.md) row. Amounts are integer cents.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FeeScheduleEntry {
    /// A Plan Matter Type, for example `letter` or `document_review`.
    pub matter_type: String,
    /// Lowercase jurisdiction code, for example `ny`.
    pub state: String,
    pub covered_benefit: String,
    pub effective_on: NaiveDate,
    /// What the plan pays for the covered benefit.
    pub plan_fee_cents: i32,
    /// The hourly amount billed beyond the benefit.
    #[serde(default)]
    pub supplemental_hourly_cents: Option<i32>,
    /// A flat amount billed beyond the benefit.
    #[serde(default)]
    pub supplemental_flat_cents: Option<i32>,
}

/// Plan metadata, explicitly verified benefit rules, and the plan's fee schedule to apply at the Firm.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlanBillingConfiguration {
    pub name: String,
    pub contact: Option<String>,
    pub portal: Option<String>,
    pub acceptance_sla_hours: Option<i32>,
    pub turnaround_sla_days: Option<i32>,
    pub reporting_requirements: Option<String>,
    #[serde(default)]
    pub filing_rules: Vec<FilingRule>,
    #[serde(default)]
    pub fee_schedule: Vec<FeeScheduleEntry>,
}

impl PlanBillingConfiguration {
    /// Validate the full document before it is sent or written.
    ///
    /// # Errors
    /// Returns a static reason when metadata or a filing rule is inconsistent.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !label(self.name.trim(), 200) {
            return Err("name");
        }
        if self.acceptance_sla_hours.is_some_and(|hours| hours <= 0) {
            return Err("acceptance_sla_hours");
        }
        if self.turnaround_sla_days.is_some_and(|days| days <= 0) {
            return Err("turnaround_sla_days");
        }
        for (field, value) in [
            ("contact", &self.contact),
            ("portal", &self.portal),
            ("reporting_requirements", &self.reporting_requirements),
        ] {
            if value.as_deref().is_some_and(|text| text.contains('\0')) {
                return Err(field);
            }
        }

        let mut dates = BTreeSet::new();
        for rule in &self.filing_rules {
            if !label(&rule.benefit_code, 128) {
                return Err("benefit_code");
            }
            if !dates.insert((&rule.benefit_code, rule.effective_on)) {
                return Err("duplicate benefit_code and effective_on");
            }
            if rule.filing_window_days == Some(0) {
                return Err("filing_window_days");
            }
            if !label(&rule.filing_destination, 2048) {
                return Err("filing_destination");
            }
            if !label(&rule.filer, 200) {
                return Err("filer");
            }
        }

        let mut rows = BTreeSet::new();
        for row in &self.fee_schedule {
            if !label(&row.matter_type, 64) {
                return Err("matter_type");
            }
            if !(2..=16).contains(&row.state.len())
                || !row.state.bytes().all(|b| b.is_ascii_lowercase())
            {
                return Err("state");
            }
            if !label(&row.covered_benefit, 500) {
                return Err("covered_benefit");
            }
            if row.plan_fee_cents < 0 {
                return Err("plan_fee_cents");
            }
            if row.supplemental_hourly_cents.is_some_and(|cents| cents < 0) {
                return Err("supplemental_hourly_cents");
            }
            if row.supplemental_flat_cents.is_some_and(|cents| cents < 0) {
                return Err("supplemental_flat_cents");
            }
            if !rows.insert((
                &row.matter_type,
                &row.state,
                &row.covered_benefit,
                row.effective_on,
            )) {
                return Err("duplicate fee_schedule row");
            }
        }
        Ok(())
    }
}

fn label(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value == value.trim()
        && value.len() <= max_bytes
        && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_refuses_unknown_fields_and_duplicate_rule_keys() {
        let yaml = r"
name: Sample Plan
filing_rules:
  - benefit_code: EXAMPLE
    effective_on: 2026-01-01
    trigger: service_completed
    filing_window_days: 30
    filing_destination: https://filing.example/
    filer: responsible lawyer
";
        let mut config: PlanBillingConfiguration = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.validate(), Ok(()));
        let unknown = format!("{yaml}member_id: not-a-plan-field\n");
        assert!(serde_yaml::from_str::<PlanBillingConfiguration>(&unknown).is_err());
        let unknown_rule = yaml.replace("    filer:", "    evidence: unknown\n    filer:");
        assert!(serde_yaml::from_str::<PlanBillingConfiguration>(&unknown_rule).is_err());

        config.filing_rules.push(config.filing_rules[0].clone());
        assert_eq!(
            config.validate(),
            Err("duplicate benefit_code and effective_on")
        );
        config.filing_rules.pop();
        config.filing_rules[0].filing_window_days = Some(0);
        assert_eq!(config.validate(), Err("filing_window_days"));
    }

    #[test]
    fn fee_schedule_rows_are_dated_non_negative_and_unique() {
        let yaml = r"
name: Sample Plan
fee_schedule:
  - matter_type: letter
    state: ny
    covered_benefit: Demand letter
    effective_on: 2026-01-01
    plan_fee_cents: 15000
    supplemental_hourly_cents: 20000
";
        let mut config: PlanBillingConfiguration = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.validate(), Ok(()));
        assert_eq!(config.fee_schedule[0].supplemental_flat_cents, None);
        let unknown = yaml.replace(
            "    plan_fee_cents:",
            "    member_id: x\n    plan_fee_cents:",
        );
        assert!(serde_yaml::from_str::<PlanBillingConfiguration>(&unknown).is_err());

        config.fee_schedule.push(config.fee_schedule[0].clone());
        assert_eq!(config.validate(), Err("duplicate fee_schedule row"));
        config.fee_schedule.pop();
        config.fee_schedule[0].state = "NY".into();
        assert_eq!(config.validate(), Err("state"));
        config.fee_schedule[0].state = "ny".into();
        config.fee_schedule[0].plan_fee_cents = -1;
        assert_eq!(config.validate(), Err("plan_fee_cents"));
        config.fee_schedule[0].plan_fee_cents = 0;
        config.fee_schedule[0].supplemental_hourly_cents = Some(-1);
        assert_eq!(config.validate(), Err("supplemental_hourly_cents"));
        config.fee_schedule[0].supplemental_hourly_cents = None;
        config.fee_schedule[0].covered_benefit = " padded".into();
        assert_eq!(config.validate(), Err("covered_benefit"));
    }
    type Mutation = fn(&mut PlanBillingConfiguration);

    #[test]
    fn metadata_and_rule_labels_are_checked_field_by_field() {
        let valid: PlanBillingConfiguration = serde_yaml::from_str(
            "name: Sample Plan\nfiling_rules:\n  - benefit_code: EXAMPLE\n    effective_on: 2026-01-01\n    trigger: hours_exhausted_or_matter_closed\n    filing_window_days: null\n    filing_destination: https://filing.example/\n    filer: responsible lawyer\nfee_schedule:\n  - matter_type: letter\n    state: ny\n    covered_benefit: Demand letter\n    effective_on: 2026-01-01\n    plan_fee_cents: 0\n",
        )
        .unwrap();
        assert_eq!(valid.validate(), Ok(()));
        assert_eq!(
            valid.filing_rules[0].trigger.as_str(),
            "hours_exhausted_or_matter_closed"
        );
        let cases: [(Mutation, &str); 9] = [
            (|c| c.name = "  ".into(), "name"),
            (|c| c.acceptance_sla_hours = Some(0), "acceptance_sla_hours"),
            (|c| c.turnaround_sla_days = Some(-1), "turnaround_sla_days"),
            (|c| c.portal = Some("a\0b".into()), "portal"),
            (
                |c| c.filing_rules[0].benefit_code = String::new(),
                "benefit_code",
            ),
            (
                |c| c.filing_rules[0].filing_destination = "line\nbreak".into(),
                "filing_destination",
            ),
            (|c| c.filing_rules[0].filer = String::new(), "filer"),
            (
                |c| c.fee_schedule[0].matter_type = String::new(),
                "matter_type",
            ),
            (
                |c| c.fee_schedule[0].supplemental_flat_cents = Some(-1),
                "supplemental_flat_cents",
            ),
        ];
        for (break_it, field) in cases {
            let mut config = valid.clone();
            break_it(&mut config);
            assert_eq!(config.validate(), Err(field));
        }
        for trigger in [
            FilingTrigger::ServiceCompleted,
            FilingTrigger::HoursExhausted,
            FilingTrigger::MatterClosed,
        ] {
            let spelled: FilingTrigger =
                serde_yaml::from_str(trigger.as_str()).expect("the stored spelling parses");
            assert_eq!(spelled, trigger);
        }
    }
}
