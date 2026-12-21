//! The verified cap and rates for the Legal Plan benefit linked to a Project.

use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanCapShape {
    HourlyCap,
    DollarCap,
    ContestedUncontested,
    ConsultOnly,
    FlatFee,
}

impl PlanCapShape {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HourlyCap => "hourly_cap",
            Self::DollarCap => "dollar_cap",
            Self::ContestedUncontested => "contested_uncontested",
            Self::ConsultOnly => "consult_only",
            Self::FlatFee => "flat_fee",
        }
    }
}

impl FromStr for PlanCapShape {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "hourly-cap" | "hourly_cap" => Ok(Self::HourlyCap),
            "dollar-cap" | "dollar_cap" => Ok(Self::DollarCap),
            "contested-uncontested" | "contested_uncontested" => Ok(Self::ContestedUncontested),
            "consult-only" | "consult_only" => Ok(Self::ConsultOnly),
            "flat-fee" | "flat_fee" => Ok(Self::FlatFee),
            _ => {
                Err("use hourly-cap, dollar-cap, contested-uncontested, consult-only, or flat-fee")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanBenefitTerms {
    pub cap_shape: PlanCapShape,
    /// The total cap in cents, or the uncontested cap when both are stated.
    pub cap_cents: Option<i32>,
    pub cap_minutes: Option<i32>,
    pub contested_cap_cents: Option<i32>,
    pub plan_rate_cents_per_hour: Option<i32>,
    pub paralegal_rate_cents_per_hour: Option<i32>,
    /// Verified hourly rate paid by the member for separately agreed uncovered work.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_rate_cents_per_hour: Option<i32>,
}

impl PlanBenefitTerms {
    /// Check the combination of cap units and the nonnegative rates.
    ///
    /// # Errors
    /// Returns a diagnostic when the selected cap shape needs other units or a rate is negative.
    pub fn validate(&self) -> Result<(), &'static str> {
        let no_hours = self.cap_minutes.is_none();
        let no_contested_cap = self.contested_cap_cents.is_none();
        let dollars = self.cap_cents.is_some_and(|amount| amount > 0);
        let valid_cap = match self.cap_shape {
            PlanCapShape::HourlyCap => {
                self.cap_minutes.is_some_and(|minutes| minutes > 0)
                    && self.cap_cents.is_none()
                    && no_contested_cap
            }
            PlanCapShape::DollarCap | PlanCapShape::FlatFee => {
                no_hours && no_contested_cap && dollars
            }
            PlanCapShape::ContestedUncontested => {
                no_hours && dollars && self.contested_cap_cents.is_some_and(|amount| amount > 0)
            }
            PlanCapShape::ConsultOnly => no_hours && self.cap_cents.is_none() && no_contested_cap,
        };
        if !valid_cap {
            return Err("the cap values do not match the Legal Plan cap shape");
        }
        if [
            self.plan_rate_cents_per_hour,
            self.paralegal_rate_cents_per_hour,
            self.member_rate_cents_per_hour,
        ]
        .into_iter()
        .flatten()
        .any(|cents| cents < 0)
        {
            return Err("Legal Plan rates must be nonnegative");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{PlanBenefitTerms, PlanCapShape};

    fn terms(cap_shape: PlanCapShape) -> PlanBenefitTerms {
        PlanBenefitTerms {
            cap_shape,
            cap_cents: None,
            cap_minutes: None,
            contested_cap_cents: None,
            plan_rate_cents_per_hour: None,
            paralegal_rate_cents_per_hour: None,
            member_rate_cents_per_hour: None,
        }
    }

    #[test]
    fn every_shape_spelling_round_trips_and_unknown_names_list_the_choices() {
        for shape in [
            PlanCapShape::HourlyCap,
            PlanCapShape::DollarCap,
            PlanCapShape::ContestedUncontested,
            PlanCapShape::ConsultOnly,
            PlanCapShape::FlatFee,
        ] {
            assert_eq!(shape.as_str().parse::<PlanCapShape>(), Ok(shape));
            assert_eq!(
                shape.as_str().replace('_', "-").parse::<PlanCapShape>(),
                Ok(shape)
            );
        }
        assert!("retainer"
            .parse::<PlanCapShape>()
            .unwrap_err()
            .contains("consult-only"));
    }

    #[test]
    fn cap_units_must_match_the_shape_and_rates_must_be_nonnegative() {
        let mismatch = Err("the cap values do not match the Legal Plan cap shape");
        let mut hourly = terms(PlanCapShape::HourlyCap);
        assert_eq!(hourly.validate(), mismatch);
        hourly.cap_minutes = Some(600);
        assert_eq!(hourly.validate(), Ok(()));
        hourly.member_rate_cents_per_hour = Some(-1);
        assert_eq!(
            hourly.validate(),
            Err("Legal Plan rates must be nonnegative")
        );

        let mut dollars = terms(PlanCapShape::DollarCap);
        dollars.cap_cents = Some(50_000);
        assert_eq!(dollars.validate(), Ok(()));
        let mut contested = terms(PlanCapShape::ContestedUncontested);
        contested.cap_cents = Some(50_000);
        assert_eq!(contested.validate(), mismatch);
        contested.contested_cap_cents = Some(90_000);
        assert_eq!(contested.validate(), Ok(()));
        let mut consult = terms(PlanCapShape::ConsultOnly);
        assert_eq!(consult.validate(), Ok(()));
        consult.cap_cents = Some(1);
        assert_eq!(consult.validate(), mismatch);
    }
}
