//! The Project calendar's local default for new scheduling decisions.

use chrono_tz::{America, Tz};

use super::{Project, ProjectStoreError};
use crate::application_store::ApplicationStore;

fn jurisdiction_zone(label: &str) -> Option<Tz> {
    let label = label.trim();
    include_str!("jurisdiction_timezones.tsv")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(code, rest)| {
            let (name, tz) = rest.split_once('\t')?;
            (code.eq_ignore_ascii_case(label) || name.eq_ignore_ascii_case(label))
                .then(|| tz.parse().ok())
                .flatten()
        })
}

fn court_zone(forum: &str, jurisdiction: Option<&str>) -> Option<Tz> {
    court_zone_in(&crate::court_seeds::COURT_SEEDS, forum, jurisdiction)
}

fn court_zone_in(
    courts: &[crate::courts::Court],
    forum: &str,
    jurisdiction: Option<&str>,
) -> Option<Tz> {
    // A docket can name the courtroom and county instead of using the court's registry label.
    if jurisdiction.is_some_and(|label| {
        let label = label.trim();
        label.eq_ignore_ascii_case("NV") || label.eq_ignore_ascii_case("Nevada")
    }) && forum.split(',').any(|part| {
        let part = part.trim();
        part.eq_ignore_ascii_case("Clark County") || part.eq_ignore_ascii_case("Washoe County")
    }) {
        return Some(America::Los_Angeles);
    }
    let mut matches = courts.iter().filter(|court| {
        (court.key.eq_ignore_ascii_case(forum.trim())
            || court.name.eq_ignore_ascii_case(forum.trim()))
            && jurisdiction.is_none_or(|label| {
                label.trim().eq_ignore_ascii_case(&court.jurisdiction)
                    || crate::courts::jurisdiction_name(&court.jurisdiction)
                        .is_some_and(|name| name.eq_ignore_ascii_case(label.trim()))
            })
    });
    let court = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    match (court.jurisdiction.as_str(), court.county.as_deref()) {
        ("NV", Some("Clark" | "Washoe")) => Some(America::Los_Angeles),
        _ => jurisdiction_zone(&court.jurisdiction),
    }
}

/// The zone of the state a pleading caption names its court by: `SUPERIOR COURT OF THE STATE OF CALIFORNIA, COUNTY OF
/// LOS ANGELES - UNLIMITED JURISDICTION`, or `DISTRICT COURT, CLARK COUNTY, NEVADA`. A county or city that shares a
/// state's name is not that state.
fn caption_zone(forum: &str) -> Option<Tz> {
    let forum = forum.to_uppercase();
    let parts: Vec<Vec<&str>> = forum
        .split([',', '-', '–', '—', '(', ')'])
        .map(|part| part.split_whitespace().collect())
        .filter(|part: &Vec<&str>| !part.is_empty())
        .collect();
    let named = |state: &[&str]| {
        parts.last().is_some_and(|part| part == state)
            || parts.iter().any(|part| {
                (2..=part.len().saturating_sub(state.len())).any(|at| {
                    part[at..].starts_with(state)
                        && part[at - 1] == "OF"
                        && !matches!(part[at - 2], "COUNTY" | "CITY")
                        && matches!(part.get(at + state.len()), None | Some(&("IN" | "FOR")))
                })
            })
    };
    // A two-letter code is a United States jurisdiction; the longer codes are countries.
    include_str!("jurisdiction_timezones.tsv")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(code, _)| code.len() == 2)
        .filter_map(|(_, rest)| rest.split('\t').next())
        .chain(["Nevada"])
        .find(|name| {
            let name = name.to_uppercase();
            named(&name.split_whitespace().collect::<Vec<_>>())
        })
        .and_then(|name| jurisdiction_zone(name).or_else(|| court_zone(&forum, Some(name))))
}

/// The zone every venue shares, reading each one with `read`; `None` when any is unreadable or two differ.
fn shared_zone<'a>(
    venues: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
    read: impl Fn(Option<&str>, Option<&str>) -> Option<Tz>,
) -> Option<Tz> {
    let mut selected = None;
    for (forum, jurisdiction) in venues {
        let current = read(forum, jurisdiction)?;
        if selected.is_some_and(|other| other != current) {
            return None;
        }
        selected = Some(current);
    }
    selected
}

fn registered_zone(forum: Option<&str>, jurisdiction: Option<&str>) -> Option<Tz> {
    forum
        .and_then(|forum| court_zone(forum, jurisdiction))
        .or_else(|| jurisdiction.and_then(jurisdiction_zone))
}

fn venue_zone<'a>(venues: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>) -> Option<Tz> {
    shared_zone(venues, registered_zone)
}

/// The zones a Project's open cases share: `registered` selects a calendar default, and `shown` also reads a court
/// from its pleading caption. `shown` only labels a time on a page, so a caption never moves a calendar or a booking.
pub(crate) struct CourtZones {
    pub registered: Option<Tz>,
    pub shown: Option<Tz>,
}

pub(crate) async fn court_zones(
    db: &ApplicationStore,
    project: uuid::Uuid,
) -> Result<CourtZones, ProjectStoreError> {
    let cases = crate::cases::for_project(db, project).await?;
    let venues = || {
        cases
            .iter()
            .filter(|case| case.status != "closed")
            .map(|case| (case.forum.as_deref(), case.jurisdiction.as_deref()))
    };
    Ok(CourtZones {
        registered: venue_zone(venues()),
        shown: shared_zone(venues(), |forum, jurisdiction| {
            registered_zone(forum, jurisdiction).or_else(|| forum.and_then(caption_zone))
        }),
    })
}

pub use model::project_deadlines::FIRM_CLOCK;

/// An explicit Project setting, its governing jurisdiction, the zone shared by
/// its current case venues, or Eastern Time. This only selects a default.
///
/// # Errors
/// Reports an invalid stored zone or a failed jurisdiction or case read.
pub async fn calendar_timezone(
    db: &ApplicationStore,
    project: &Project,
) -> Result<Tz, ProjectStoreError> {
    if let Some(zone) = &project.calendar_timezone {
        return zone
            .parse()
            .map_err(|_| ProjectStoreError::InvalidCalendarTimezone);
    }
    if let Some(id) = project.jurisdiction_id {
        if let Some(zone) = crate::jurisdictions::governing(db, id)
            .await?
            .and_then(|jurisdiction| jurisdiction_zone(&jurisdiction.code))
        {
            return Ok(zone);
        }
    }
    Ok(court_zones(db, project.id)
        .await?
        .registered
        .unwrap_or(FIRM_CLOCK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_two_courts_share_decides_no_zone() {
        let court = crate::court_seeds::COURT_SEEDS
            .iter()
            .find(|court| court.jurisdiction == "CA")
            .unwrap();
        let one = [court.clone()];
        assert_eq!(
            court_zone_in(&one, &court.name, None),
            Some(America::Los_Angeles)
        );
        let two = [court.clone(), court.clone()];
        assert_eq!(court_zone_in(&two, &court.name, None), None);
    }

    #[test]
    fn ambiguous_jurisdictions_need_consistent_specific_venues() {
        assert_eq!(jurisdiction_zone("California"), Some(America::Los_Angeles));
        assert_eq!(jurisdiction_zone("NV"), None);
        assert_eq!(jurisdiction_zone("USA"), None);
        assert_eq!(jurisdiction_zone("JPN"), Some(chrono_tz::Asia::Tokyo));
        assert_eq!(
            venue_zone([(Some("Eighth Judicial District Court"), Some("Nevada"))].into_iter()),
            Some(America::Los_Angeles)
        );
        assert_eq!(
            venue_zone(
                [(
                    Some("District Court, Family Division, Clark County, Nevada"),
                    Some("Nevada")
                )]
                .into_iter()
            ),
            Some(America::Los_Angeles)
        );
        assert_eq!(
            venue_zone([(None, Some("IL")), (None, Some("CA"))].into_iter()),
            None
        );
        for other in [None, Some("JPN")] {
            assert_eq!(
                venue_zone([(None, Some("CA")), (None, other)].into_iter()),
                None
            );
        }
    }

    #[test]
    fn a_pleading_caption_names_its_courts_state() {
        for (caption, zone) in [
            (
                "SUPERIOR COURT OF THE STATE OF CALIFORNIA, COUNTY OF LOS ANGELES - UNLIMITED JURISDICTION",
                Some(America::Los_Angeles),
            ),
            (
                "Eighth Judicial District Court, Family Division, Clark County, Nevada",
                Some(America::Los_Angeles),
            ),
            (
                "Superior Court of Washington in and for the County of King",
                Some(America::Los_Angeles),
            ),
            (
                "Supreme Court of the State of New York, County of Kings",
                Some(America::New_York),
            ),
            (
                "Superior Court of California, County of Nevada",
                Some(America::Los_Angeles),
            ),
            // None of these settles one civil time.
            ("District Court, Elko County, Nevada", None),
            ("Civil Court of the City of New York", None),
            ("Circuit Court, County of Washington", None),
            ("United States Court of Federal Claims, Washington, D.C.", None),
            ("Department 12", None),
            ("", None),
        ] {
            assert_eq!(caption_zone(caption), zone, "{caption}");
        }
        // A caption labels a page; it never selects the calendar's zone.
        assert_eq!(
            venue_zone([(Some("Superior Court of the State of California"), None)].into_iter()),
            None
        );
    }

    #[test]
    fn every_shipped_jurisdiction_zone_is_a_supported_iana_name() {
        for line in include_str!("jurisdiction_timezones.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
        {
            let (code, _) = line.split_once('\t').unwrap();
            assert!(jurisdiction_zone(code).is_some(), "{code}");
        }
    }
    #[test]
    fn a_named_court_or_disagreeing_states_decide_the_venue_zone() {
        assert_eq!(
            venue_zone([(Some("Los Angeles Superior Court"), None)].into_iter()),
            Some(America::Los_Angeles)
        );
        assert_eq!(
            venue_zone([(None, Some("CA")), (None, Some("JPN"))].into_iter()),
            None
        );
    }

    #[tokio::test]
    async fn a_jurisdiction_that_spans_zones_leaves_the_firm_clock() {
        crate::test_support::with_native_application_fixture(|db, _pg| async move {
            let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
            let mut project = crate::projects::find_by_id(&db, project)
                .await
                .unwrap()
                .unwrap();
            for (name, code, zone) in [
                ("Sample Nevada", "NV", FIRM_CLOCK),
                ("Sample California", "CA", America::Los_Angeles),
            ] {
                let place = crate::jurisdictions::NewJurisdiction::new(name, code, "state");
                let place = crate::jurisdictions::find_or_create(&db, &place)
                    .await
                    .unwrap();
                project.jurisdiction_id = Some(place.id);
                assert_eq!(calendar_timezone(&db, &project).await.unwrap(), zone);
                // A county inside the state keeps the state's zone.
                let county = crate::jurisdictions::NewJurisdiction::new(
                    format!("Example County, {name}"),
                    format!("{code}-EXAMPLE"),
                    "county",
                )
                .under(place.id);
                let county = crate::jurisdictions::find_or_create(&db, &county)
                    .await
                    .unwrap();
                project.jurisdiction_id = Some(county.id);
                assert_eq!(calendar_timezone(&db, &project).await.unwrap(), zone);
            }
        })
        .await;
    }

    #[test]
    fn venues_share_a_zone_only_when_each_is_readable_and_none_differ() {
        for (states, zone) in [
            (vec![], None),
            (vec!["CA", "CA"], Some(America::Los_Angeles)),
            (vec!["CA", "unknown"], None),
            (vec!["CA", "JPN"], None),
        ] {
            let venues = states.iter().map(|state| (None, Some(*state)));
            assert_eq!(
                shared_zone(venues, |_, state| jurisdiction_zone(state?)),
                zone,
                "{states:?}"
            );
        }
    }
}
