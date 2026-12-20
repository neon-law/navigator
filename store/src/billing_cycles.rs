//! Billing Cycles: when each matter's time is invoiced. A matter bills monthly or every two weeks, counted from the
//! day its engagement starts. A matter with no cycle of its own bills monthly from the 1st.
//!
//! A monthly cycle that starts on the 3rd runs from the 3rd to the 2nd of the next month, and its invoice is due on
//! the 3rd. A start day the month does not have (the 31st in November) falls on that month's last day.
//! The cycle schedules nothing by itself: it tells the lawyer, and the billing pages, which period is open and when
//! its invoice is due.
use chrono::{Datelike, Days, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum BillingCycleError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// How often a matter is invoiced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Monthly,
    Biweekly,
}

impl Cadence {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monthly => "monthly",
            Self::Biweekly => "biweekly",
        }
    }

    /// # Errors
    /// [`BillingCycleError::Invalid`] for any other word.
    pub fn parse(raw: &str) -> Result<Self, BillingCycleError> {
        match raw {
            "monthly" => Ok(Self::Monthly),
            "biweekly" => Ok(Self::Biweekly),
            _ => Err(BillingCycleError::Invalid(
                "choose monthly or every two weeks",
            )),
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Monthly => "Monthly",
            Self::Biweekly => "Every two weeks",
        }
    }
}

/// A matter's cycle: its cadence and the day it starts counting from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub cadence: Cadence,
    pub starts_on: NaiveDate,
}

impl Default for Cycle {
    /// Monthly from the 1st.
    fn default() -> Self {
        Self {
            cadence: Cadence::Monthly,
            starts_on: NaiveDate::from_ymd_opt(2000, 1, 1).expect("a fixed date"),
        }
    }
}

/// One billing period: its first and last days, and the day its invoice is due (the day after the last).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub invoice_on: NaiveDate,
}

/// The `day` of the month `months` after `anchor`'s month, or that month's last day when it is shorter.
fn monthly_on(anchor: NaiveDate, months: i64) -> NaiveDate {
    let first = anchor.with_day(1).expect("every month has a 1st");
    let first = if months >= 0 {
        first + Months::new(u32::try_from(months).unwrap_or(u32::MAX))
    } else {
        first - Months::new(u32::try_from(-months).unwrap_or(u32::MAX))
    };
    let last = (first + Months::new(1))
        .pred_opt()
        .expect("a month has a last day");
    first.with_day(anchor.day()).unwrap_or(last)
}

impl Cycle {
    /// The period that contains `day`. Days before the cycle starts fall in the period just before its start, so
    /// time recorded early still has a period.
    #[must_use]
    pub fn period(&self, day: NaiveDate) -> Period {
        let (start, next) = match self.cadence {
            Cadence::Biweekly => {
                let offset = (day - self.starts_on).num_days().div_euclid(14) * 14;
                let start = self.starts_on + chrono::Duration::days(offset);
                (start, start + Days::new(14))
            }
            Cadence::Monthly => {
                let months = i64::from(day.year() - self.starts_on.year()) * 12
                    + i64::from(day.month())
                    - i64::from(self.starts_on.month());
                let mut start = monthly_on(self.starts_on, months);
                let mut k = months;
                if start > day {
                    k -= 1;
                    start = monthly_on(self.starts_on, k);
                }
                (start, monthly_on(self.starts_on, k + 1))
            }
        };
        Period {
            start,
            end: next.pred_opt().unwrap_or(next),
            invoice_on: next,
        }
    }

    /// The period before the one containing `day`.
    #[must_use]
    pub fn previous(&self, day: NaiveDate) -> Period {
        let current = self.period(day);
        self.period(current.start.pred_opt().unwrap_or(current.start))
    }

    /// "Monthly from the 3rd", "Every two weeks from Dec 3".
    #[must_use]
    pub fn describe(&self) -> String {
        match self.cadence {
            Cadence::Monthly => format!("Monthly from the {}", ordinal(self.starts_on.day())),
            Cadence::Biweekly => format!(
                "Every two weeks from {}",
                self.starts_on.format("%b %-d, %Y")
            ),
        }
    }
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Every cycle set on these matters. A matter missing from the map bills on [`Cycle::default`].
///
/// # Errors
/// A database failure.
pub async fn for_projects(
    pg: &PostgresDb,
    projects: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Cycle>, BillingCycleError> {
    sqlx::query(
        "SELECT project_id,cadence,starts_on FROM project_billing_cycle WHERE project_id=ANY($1)",
    )
    .bind(projects)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get("project_id")?,
            Cycle {
                cadence: Cadence::parse(&row.try_get::<String, _>("cadence")?)?,
                starts_on: row.try_get("starts_on")?,
            },
        ))
    })
    .collect()
}

/// Set a matter's cycle, replacing the one it had. The change is recorded with who made it.
///
/// # Errors
/// A database failure.
pub async fn set(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    cycle: Cycle,
) -> Result<(), BillingCycleError> {
    sqlx::query(
        "INSERT INTO project_billing_cycle (project_id,cadence,starts_on,updated_by,updated_at)
         VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (project_id) DO UPDATE SET cadence=EXCLUDED.cadence,starts_on=EXCLUDED.starts_on,
         updated_by=EXCLUDED.updated_by,updated_at=EXCLUDED.updated_at",
    )
    .bind(project)
    .bind(cycle.cadence.as_str())
    .bind(cycle.starts_on)
    .bind(actor)
    .bind(Utc::now())
    .execute(pg.pool())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn a_monthly_cycle_from_the_third_runs_to_the_second() {
        let cycle = Cycle {
            cadence: Cadence::Monthly,
            starts_on: d(2026, 12, 3),
        };
        let p = cycle.period(d(2026, 12, 20));
        assert_eq!(
            (p.start, p.end, p.invoice_on),
            (d(2026, 12, 3), d(2027, 1, 2), d(2027, 1, 3))
        );
        let p = cycle.period(d(2027, 1, 2));
        assert_eq!(p.start, d(2026, 12, 3));
        let p = cycle.period(d(2027, 1, 3));
        assert_eq!((p.start, p.end), (d(2027, 1, 3), d(2027, 2, 2)));
        assert_eq!(cycle.previous(d(2027, 1, 10)).start, d(2026, 12, 3));
        assert_eq!(cycle.describe(), "Monthly from the 3rd");
    }

    #[test]
    fn the_default_is_monthly_from_the_first() {
        let p = Cycle::default().period(d(2026, 12, 2));
        assert_eq!(
            (p.start, p.end, p.invoice_on),
            (d(2026, 12, 1), d(2026, 12, 31), d(2027, 1, 1))
        );
    }

    #[test]
    fn a_start_on_the_thirty_first_falls_on_short_months_last_day() {
        let cycle = Cycle {
            cadence: Cadence::Monthly,
            starts_on: d(2026, 1, 31),
        };
        let p = cycle.period(d(2026, 2, 15));
        assert_eq!(
            (p.start, p.end, p.invoice_on),
            (d(2026, 1, 31), d(2026, 2, 27), d(2026, 2, 28))
        );
        assert_eq!(cycle.period(d(2026, 3, 31)).start, d(2026, 3, 31));
    }

    #[test]
    fn every_two_weeks_counts_from_the_start_day() {
        let cycle = Cycle {
            cadence: Cadence::Biweekly,
            starts_on: d(2026, 12, 3),
        };
        let p = cycle.period(d(2026, 12, 20));
        assert_eq!(
            (p.start, p.end, p.invoice_on),
            (d(2026, 12, 17), d(2026, 12, 30), d(2026, 12, 31))
        );
        assert_eq!(cycle.period(d(2026, 12, 1)).start, d(2026, 11, 19));
    }

    #[test]
    fn cadences_round_trip_their_words_and_refuse_others() {
        for cadence in [Cadence::Monthly, Cadence::Biweekly] {
            assert_eq!(Cadence::parse(cadence.as_str()).unwrap(), cadence);
        }
        assert_eq!(Cadence::Monthly.label(), "Monthly");
        assert_eq!(Cadence::Biweekly.label(), "Every two weeks");
        assert!(matches!(
            Cadence::parse("weekly"),
            Err(BillingCycleError::Invalid(_))
        ));
    }

    #[test]
    fn cycles_describe_themselves_with_ordinals_and_dates() {
        let monthly = |day| Cycle {
            cadence: Cadence::Monthly,
            starts_on: d(2026, 12, day),
        };
        for (day, text) in [
            (1, "1st"),
            (2, "2nd"),
            (11, "11th"),
            (12, "12th"),
            (13, "13th"),
            (21, "21st"),
            (22, "22nd"),
            (23, "23rd"),
            (30, "30th"),
        ] {
            assert_eq!(monthly(day).describe(), format!("Monthly from the {text}"));
        }
        let biweekly = Cycle {
            cadence: Cadence::Biweekly,
            starts_on: d(2026, 12, 3),
        };
        assert_eq!(biweekly.describe(), "Every two weeks from Dec 3, 2026");
        assert_eq!(biweekly.previous(d(2026, 12, 20)).start, d(2026, 12, 3));
    }

    #[test]
    fn a_monthly_period_before_the_start_counts_backward() {
        let cycle = Cycle {
            cadence: Cadence::Monthly,
            starts_on: d(2026, 12, 15),
        };
        let p = cycle.period(d(2026, 11, 2));
        assert_eq!(
            (p.start, p.end, p.invoice_on),
            (d(2026, 10, 15), d(2026, 11, 14), d(2026, 11, 15))
        );
    }
}
