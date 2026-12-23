//! Brand publication time suggestions. Saved Posts carry their own explicit instant.

use chrono::{DateTime, FixedOffset, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublicationDefaults {
    pub local_time: NaiveTime,
    pub time_zone: Tz,
}

impl PublicationDefaults {
    /// Parse the two Brand edit controls. A pair of blank fields clears the defaults.
    ///
    /// # Errors
    /// An incomplete pair, invalid time, or unknown IANA time zone.
    pub fn from_input(time: &str, zone: &str) -> Result<Option<Self>, &'static str> {
        let (time, zone) = (time.trim(), zone.trim());
        if time.is_empty() && zone.is_empty() {
            return Ok(None);
        }
        let local_time = NaiveTime::parse_from_str(time, "%H:%M")
            .map_err(|_| "Enter the local publication time as HH:MM.")?;
        let time_zone = zone
            .parse::<Tz>()
            .map_err(|_| "Enter an IANA time zone such as America/Los_Angeles or UTC.")?;
        Ok(Some(Self {
            local_time,
            time_zone,
        }))
    }

    /// Suggest a future instant, preserving the offset for review.
    ///
    /// An explicitly chosen date with a skipped or already elapsed local time
    /// needs a manual choice. An unselected date may advance to the next day.
    /// During an overlap, use the earliest occurrence that is still in the future.
    #[must_use]
    pub fn suggest(
        self,
        date: Option<NaiveDate>,
        now: DateTime<Utc>,
    ) -> Option<DateTime<FixedOffset>> {
        let resolve = |date: NaiveDate| {
            let local = date.and_time(self.local_time);
            let candidate = match self.time_zone.from_local_datetime(&local) {
                LocalResult::Single(at) => Some(at),
                LocalResult::Ambiguous(early, late) => [early, late]
                    .into_iter()
                    .filter(|at| at.to_utc() > now)
                    .min(),
                LocalResult::None => None,
            }?;
            (candidate.to_utc() > now).then(|| candidate.fixed_offset())
        };
        if let Some(date) = date {
            return resolve(date);
        }
        let today = now.with_timezone(&self.time_zone).date_naive();
        std::iter::successors(Some(today), NaiveDate::succ_opt).find_map(resolve)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value).unwrap().to_utc()
    }

    #[test]
    fn four_selected_dates_keep_the_explicit_default_time() {
        let defaults = PublicationDefaults::from_input("13:11", "UTC")
            .unwrap()
            .unwrap();
        let now = utc("2030-01-01T12:00:00Z");
        for day in 2..=5 {
            let date = NaiveDate::from_ymd_opt(2030, 1, day).unwrap();
            assert_eq!(
                defaults.suggest(Some(date), now).unwrap().to_rfc3339(),
                format!("2030-01-0{day}T13:11:00+00:00"),
            );
        }
    }

    #[test]
    fn skipped_and_repeated_local_times_have_deterministic_suggestions() {
        let spring = PublicationDefaults::from_input("02:30", "America/Los_Angeles")
            .unwrap()
            .unwrap();
        let now = utc("2026-03-08T09:00:00Z");
        let skipped_day = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        assert_eq!(spring.suggest(Some(skipped_day), now), None);
        assert_eq!(
            spring.suggest(None, now).unwrap().to_rfc3339(),
            "2026-03-09T02:30:00-07:00",
        );

        let fall = PublicationDefaults::from_input("01:30", "America/Los_Angeles")
            .unwrap()
            .unwrap();
        let overlap_day = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        assert_eq!(
            fall.suggest(Some(overlap_day), utc("2026-11-01T07:00:00Z"))
                .unwrap()
                .to_rfc3339(),
            "2026-11-01T01:30:00-07:00",
        );
        assert_eq!(
            fall.suggest(Some(overlap_day), utc("2026-11-01T09:00:00Z"))
                .unwrap()
                .to_rfc3339(),
            "2026-11-01T01:30:00-08:00",
        );
    }

    #[test]
    fn a_blank_pair_clears_the_default_and_a_half_filled_one_is_refused() {
        assert_eq!(PublicationDefaults::from_input(" ", ""), Ok(None));
        assert!(PublicationDefaults::from_input("", "UTC").is_err());
        assert!(PublicationDefaults::from_input("09:00", "").is_err());
    }
}
