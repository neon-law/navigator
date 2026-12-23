//! The clock each Deadline on a matter is read on.
//!
//! PostgreSQL returns a stored instant in UTC, so its offset never says where a hearing is. This names the governing
//! zone for display only: no date or instant is changed by it.

use std::collections::HashMap;

use chrono_tz::Tz;
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::project_deadlines::Deadline;
use crate::projects::Project;

/// What a matter records about its zones.
#[derive(Clone, Debug)]
pub struct DeadlineClocks {
    calendar: Tz,
    court: Option<Tz>,
    shown_court: Option<Tz>,
    published: HashMap<Uuid, Tz>,
}

impl DeadlineClocks {
    /// One zone for every Deadline that records none.
    #[must_use]
    pub fn calendar_only(calendar: Tz) -> Self {
        Self {
            calendar,
            court: None,
            shown_court: None,
            published: HashMap::new(),
        }
    }

    /// Read the matter's courts and its reviewed court dates. `calendar` is the matter calendar's zone.
    ///
    /// # Errors
    /// The case or review read failed.
    pub async fn for_project(
        db: &ApplicationStore,
        project: &Project,
        calendar: Tz,
        rows: &[Deadline],
    ) -> Result<Self, String> {
        let timed: Vec<Uuid> = rows
            .iter()
            .filter(|row| recorded(row).is_none())
            .map(|row| row.id)
            .collect();
        let published = if timed.is_empty() {
            HashMap::new()
        } else {
            let pg = crate::postgres::PostgresDb::application()
                .await
                .map_err(|error| error.to_string())?;
            crate::deadline_proposals::published_timezones(&pg, &timed)
                .await
                .map_err(|error| error.to_string())?
        };
        let court = crate::projects::court_zones(db, project.id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Self {
            calendar,
            court: court.registered,
            shown_court: court.shown,
            published,
        })
    }

    /// [`Self::for_project`] on the matter calendar's own zone.
    ///
    /// # Errors
    /// The calendar, case or review read failed.
    pub async fn for_matter(
        db: &ApplicationStore,
        project: &Project,
        rows: &[Deadline],
    ) -> Result<Self, String> {
        let calendar = crate::projects::calendar_timezone(db, project)
            .await
            .map_err(|error| error.to_string())?;
        Self::for_project(db, project, calendar, rows).await
    }

    /// The zone that governs `deadline`: the one recorded on it, then the one a lawyer confirmed with the court's
    /// notice, then for a court hearing the zone its matter's open cases share, then the matter calendar's.
    #[must_use]
    pub fn zone(&self, deadline: &Deadline) -> Tz {
        recorded(deadline)
            .or_else(|| self.published.get(&deadline.id).copied())
            .or(self.court.filter(|_| deadline.is_court_hearing()))
            .unwrap_or(self.calendar)
    }

    /// The zone a page shows `deadline` in: one recorded for its hearing or confirmed with the court's notice, then the
    /// court's, for every timed item on the matter, then [`Self::zone`]. Only a label reads this. A time a lawyer edits,
    /// a calendar event and a booking keep their own zones.
    #[must_use]
    pub fn shown(&self, deadline: &Deadline) -> Tz {
        deadline
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.timezone)
            .or_else(|| self.published.get(&deadline.id).copied())
            .or(self.shown_court)
            .unwrap_or_else(|| self.zone(deadline))
    }

    /// The zone of the matter's court, for an appearance on its docket.
    #[must_use]
    pub fn court(&self) -> Tz {
        self.court.unwrap_or(self.calendar)
    }

    /// The matter calendar's zone.
    #[must_use]
    pub const fn calendar(&self) -> Tz {
        self.calendar
    }
}

/// The zone recorded on the Deadline itself.
fn recorded(deadline: &Deadline) -> Option<Tz> {
    deadline.due_on.as_ref().map(|on| on.timezone).or_else(|| {
        deadline
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.timezone)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America;

    #[test]
    fn a_recorded_zone_precedes_the_reviewed_notice_the_court_and_the_calendar() {
        let id = Uuid::now_v7();
        let mut row: Deadline = serde_json::from_value(serde_json::json!({
            "id": id, "project_id": Uuid::now_v7(), "title": null, "description": null,
            "hearing": null, "effort_minutes": 0, "effort_source": null, "due_on": null,
            "due_at": "2026-12-22T18:00:00Z", "authority_kind": "court_order", "authority": "Order",
            "source": "lawyer", "source_document_id": null, "owner_person_id": null, "status": "open",
            "calendar_role": "hearing", "category": "hearing", "internal_lead_days": null,
            "client_lead_days": null, "replay_key": null, "inserted_at": "", "updated_at": "",
            "calendar_sequence": 0, "filing": null
        }))
        .unwrap();
        let mut clocks = DeadlineClocks {
            calendar: America::New_York,
            court: Some(America::Los_Angeles),
            shown_court: Some(America::Los_Angeles),
            published: HashMap::new(),
        };
        assert_eq!(clocks.zone(&row), America::Los_Angeles);
        // A call is not the court's to set: it keeps the matter calendar's clock.
        row.calendar_role = "firm".into();
        row.category = Some("call".into());
        assert_eq!(clocks.zone(&row), America::New_York);
        // A page still shows the court's time beside New York's for it.
        assert_eq!(clocks.shown(&row), America::Los_Angeles);
        clocks.published.insert(id, America::Denver);
        assert_eq!(clocks.zone(&row), America::Denver);
        assert_eq!(clocks.shown(&row), America::Denver);
        row.hearing = Some(model::project_deadlines::Hearing {
            timezone: Some(America::Chicago),
            ..Default::default()
        });
        assert_eq!(clocks.zone(&row), America::Chicago);
        assert_eq!(clocks.shown(&row), America::Chicago);
        assert_eq!(
            DeadlineClocks::calendar_only(America::Phoenix).shown(&row),
            America::Chicago
        );
        assert_eq!(clocks.court(), America::Los_Angeles);
        assert_eq!(
            DeadlineClocks::calendar_only(America::Phoenix).court(),
            America::Phoenix
        );
    }
}
