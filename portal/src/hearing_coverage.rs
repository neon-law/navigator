//! Firm-scoped hearing reads over the existing deadline and calendar inventory.

use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use chrono_tz::Tz;
use model::hearing_coverage::{self, Board, Filter, Mode, Row, CALENDAR_STALE_AFTER};
use store::assets::Asset;
use store::calendar_links::LinkedItem;
use store::project_calendar_snapshot::Event;
use store::project_deadlines::{BatchFilter, Deadline};
use store::projects::Project;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

pub(crate) async fn get(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Query(filter): Query<Filter>,
) -> Result<Json<Board>, ApiError> {
    if session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(
        load(
            &state,
            session.person_id,
            session.role,
            views::brand::brand_key().as_str(),
            filter,
            Utc::now(),
        )
        .await?,
    ))
}

pub(crate) fn db_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

#[allow(clippy::too_many_lines)] // Keep the firm-scoped inputs and board assembly together.
pub(crate) async fn load(
    state: &ApiState,
    person: Option<Uuid>,
    role: store::persons::Role,
    brand: &str,
    filter: Filter,
    now: DateTime<Utc>,
) -> Result<Board, ApiError> {
    if !role.is_lawyer_tier() {
        return Err(ApiError::Forbidden);
    }
    let (firm, projects) =
        crate::api::deadline_dashboard_projects(state, person, role, brand, false, false).await?;
    let db = &state.application_store;
    let date_at_utc = |date: NaiveDate| date.and_time(chrono::NaiveTime::MIN).and_utc();
    // Court-local civil dates can straddle either adjacent UTC day.
    let from = filter
        .from
        .and_then(|date| date.pred_opt())
        .map_or(now - TimeDelta::days(1), date_at_utc);
    let through = filter
        .through
        .and_then(|date| date.checked_add_days(chrono::Days::new(2)))
        .map_or(now + TimeDelta::days(15), date_at_utc);
    if through <= from {
        return Ok(Board {
            filter,
            ..Board::default()
        });
    }

    let project_ids: Vec<_> = projects.iter().map(|project| project.id).collect();
    let deadlines = store::project_deadlines::filtered_for_projects(
        &project_ids,
        &BatchFilter {
            statuses: Some(vec!["open".into()]),
            due_from: Some(from),
            due_to: Some(through),
        },
    )
    .await
    .map_err(db_error)?;
    let pg = crate::court_dates_api::database().await?;
    let deadline_ids: Vec<_> = deadlines
        .iter()
        .filter(|row| row.is_court_hearing())
        .map(|row| row.id)
        .collect();
    let hearing_work = store::hearing_work::read(&pg, &deadline_ids)
        .await
        .map_err(db_error)?;
    let published_zones = store::deadline_proposals::published_timezones(&pg, &deadline_ids)
        .await
        .map_err(db_error)?;
    let proposals = store::deadline_proposals::pending_for_projects(&pg, &project_ids)
        .await
        .map_err(db_error)?;
    let policy = store::project_deadlines::scheduling_policy(Some(firm))
        .await
        .map_err(db_error)?;

    let mut rows = Vec::new();
    let mut unreadable_calendars = Vec::new();
    let mut snapshots = store::project_calendar_snapshot::for_projects(&pg, &project_ids)
        .await
        .map_err(db_error)?;
    let current = |synced_at: &DateTime<Utc>| now - *synced_at < CALENDAR_STALE_AFTER;
    let synced = || snapshots.values().map(|snapshot| snapshot.synced_at);
    let calendars_synced_at = synced().filter(current).min().or_else(|| synced().max());
    for project in &projects {
        let snapshot = snapshots.remove(&project.id);
        if project.calendar_id.is_some()
            && !snapshot
                .as_ref()
                .is_some_and(|snapshot| current(&snapshot.synced_at))
        {
            unreadable_calendars.push(project.code.clone());
        }
        let events: Vec<_> = snapshot
            .into_iter()
            .flat_map(|snapshot| snapshot.events)
            .filter(|event| (from..through).contains(&event.starts_at.to_utc()))
            .collect();
        // Most matters have no court date in the window, and need no further reads.
        if events.is_empty()
            && !deadlines.iter().any(|row| row.project_id == project.id)
            && !proposals.iter().any(|row| row.project_id == project.id)
        {
            continue;
        }
        let zone = store::projects::calendar_timezone(db, project)
            .await
            .map_err(db_error)?;
        let cases = store::cases::for_project(db, project.id)
            .await
            .map_err(db_error)?;
        let mut active = cases.iter().filter(|case| case.status != "closed");
        let case = active.next().filter(|_| active.next().is_none());
        let mut proposed_invites = HashMap::new();
        let project_deadlines = deadlines.iter().filter(|row| row.project_id == project.id);
        let assets = if project_deadlines.clone().any(|deadline| {
            hearing_work
                .get(&deadline.id)
                .is_some_and(|work| work.brief.is_some())
        }) {
            store::assets::for_project(db, project.id)
                .await
                .map_err(db_error)?
        } else {
            Vec::new()
        };
        for deadline in project_deadlines {
            let court_zone = published_zones.get(&deadline.id).copied().unwrap_or(zone);
            if let Some(mut row) = deadline_row(project, deadline, court_zone) {
                if let Some(work) = hearing_work.get(&deadline.id) {
                    row.objectives_written = !work.objectives.is_empty();
                    if let Some(brief) = work
                        .current_brief(row.starts_at, deadline.calendar_sequence)
                        .filter(|brief| brief_source(&assets, brief.details.source_document_id))
                    {
                        row.client_confirmed = brief.details.client_confirmed;
                        let papers = &brief.details.paper_ids;
                        row.papers_ready = (!papers.is_empty()).then(|| {
                            papers
                                .iter()
                                .all(|id| file_ready_paper(&assets, *id).is_some())
                        });
                    }
                    if let Some(offer) = work.current_coverage(
                        deadline.owner_person_id,
                        deadline.calendar_sequence,
                        row.starts_at,
                    ) {
                        row.covering = Some(offer.substitute);
                        row.coverage_accepted = offer.accepted_at.is_some();
                    }
                }
                rows.push(row);
            }
        }
        for proposal in proposals.iter().filter(|row| row.project_id == project.id) {
            let draft = &proposal.draft;
            if proposal.deadline_id.is_some()
                || !model::project_deadlines::is_court_hearing(
                    if draft.calendar_role == Some(model::project_deadlines::CalendarRole::Hearing)
                    {
                        "hearing"
                    } else {
                        ""
                    },
                    draft.category,
                )
            {
                continue;
            }
            if let Some(start) = draft.due_at {
                if let Some(uid) = draft.invitation_uid.as_deref() {
                    proposed_invites
                        .entry(uid)
                        .or_insert_with(HashMap::new)
                        .entry(start.to_utc())
                        .and_modify(|value| *value = None)
                        .or_insert(Some(rows.len()));
                }
                rows.push(Row {
                    proposal_id: Some(proposal.id),
                    project: project.code.clone(),
                    title: draft.title.clone(),
                    starts_at: start.with_timezone(&draft.timezone).fixed_offset(),
                    zone: Some(draft.timezone.to_string()),
                    unverified: true,
                    ..Row::default()
                });
            }
        }
        if let Some(calendar_id) = project
            .calendar_id
            .as_deref()
            .filter(|_| !events.is_empty())
        {
            let links: HashMap<_, _> = store::calendar_links::for_calendar(&pg, calendar_id, true)
                .await
                .map_err(db_error)?
                .into_iter()
                .map(|link| (link.event_id, link.item))
                .collect();
            for event in events {
                let linked_id = match links.get(&event.event_id) {
                    Some(LinkedItem::Deadline(id)) => Some(*id),
                    _ => event.deadline_id,
                };
                if let Some(id) = linked_id {
                    if store::project_deadlines::find(db, project.id, id)
                        .await
                        .map_err(db_error)?
                        .is_some()
                    {
                        continue;
                    }
                }
                let row = calendar_row(project, &event, zone);
                let uid = event.ical_uid.as_deref();
                add_calendar_row(&mut rows, &mut proposed_invites, uid, row);
            }
        }
        for row in rows
            .iter_mut()
            .rev()
            .take_while(|row| row.project == project.code)
        {
            row.matter_name.clone_from(&project.name);
            if let Some(case) = case {
                row.court.clone_from(&case.forum);
                row.judicial_officer.clone_from(&case.judge);
                row.state.clone_from(&case.jurisdiction);
            }
        }
    }

    let ids: Vec<_> = rows
        .iter()
        .flat_map(|row| [row.responsible, row.covering].into_iter().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let names: HashMap<_, _> = store::persons::find_by_ids(db, &ids)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|person| (person.id, person.name))
        .collect();
    for row in &mut rows {
        row.responsible_name = row.responsible.and_then(|id| names.get(&id).cloned());
        row.covering_name = row.covering.and_then(|id| names.get(&id).cloned());
    }
    let mut rows: Vec<Row> = hearing_coverage::board(rows, policy)
        .into_iter()
        .filter(|row| filter.includes_date(row, now))
        .collect();
    let mut lawyers: Vec<_> = rows
        .iter()
        .flat_map(|row| [row.responsible, row.covering].into_iter().flatten())
        .filter_map(|id| names.get(&id).map(|name| (id, name.clone())))
        .collect();
    lawyers.sort_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
    lawyers.dedup();
    let states: std::collections::BTreeSet<_> = rows
        .iter()
        .filter_map(|row| row.state.clone())
        .filter(|state| !state.trim().is_empty())
        .collect();
    rows.retain(|row| filter.includes(row));
    for row in &mut rows {
        row.objectives_missing = row.readiness_gap(now);
    }
    Ok(Board {
        filter,
        rows,
        unreadable_calendars,
        calendars_synced_at,
        lawyers,
        states: states.into_iter().collect(),
    })
}

pub(crate) fn deadline_row(project: &Project, deadline: &Deadline, zone: Tz) -> Option<Row> {
    if !deadline.is_court_hearing() || deadline.due_on.is_some() {
        return None;
    }
    let starts_at = DateTime::parse_from_rfc3339(&deadline.due_at).ok()?;
    let details = deadline.hearing.as_ref();
    let attendance = details.and_then(|hearing| hearing.attendance.as_ref());
    Some(Row {
        deadline_id: Some(deadline.id),
        project: project.code.clone(),
        title: deadline
            .title
            .clone()
            .unwrap_or_else(|| "Court date".into()),
        starts_at: starts_at.with_timezone(&zone).fixed_offset(),
        zone: Some(zone.to_string()),
        duration_minutes: details
            .and_then(|hearing| hearing.duration_minutes)
            .map(std::num::NonZero::get),
        mode: Mode::from_hearing(details),
        travel_minutes: attendance
            .filter(|value| value.mode() == model::project_deadlines::HearingMode::InPerson)
            .map(|value| value.travel_minutes),
        responsible: deadline.owner_person_id,
        setting_evidence: (deadline.authority_kind == "court_setting")
            .then(|| deadline.authority.clone()),
        unverified: deadline.calendar_review_pending,
        remote_request_on_time: attendance.and_then(|attendance| {
            Some(attendance.remote_requested_at? <= attendance.request_cutoff?)
        }),
        details: deadline.hearing.clone(),
        ..Row::default()
    })
}

/// List a calendar event, unless it is the invitation a listed proposal was made from.
fn add_calendar_row(
    rows: &mut Vec<Row>,
    proposed: &mut HashMap<&str, HashMap<DateTime<Utc>, Option<usize>>>,
    uid: Option<&str>,
    row: Row,
) {
    if let Some(index) = proposed_row(proposed, uid, row.starts_at.to_utc()) {
        rows[index].linked_calendar_event = true;
    } else {
        rows.push(row);
    }
}

/// Take the one proposed row that an invitation's occurrence belongs to.
fn proposed_row(
    proposed: &mut HashMap<&str, HashMap<DateTime<Utc>, Option<usize>>>,
    uid: Option<&str>,
    starts_at: DateTime<Utc>,
) -> Option<usize> {
    proposed.get_mut(uid?)?.remove(&starts_at).flatten()
}

fn calendar_row(project: &Project, event: &Event, zone: Tz) -> Row {
    Row {
        project: project.code.clone(),
        title: event.title.clone(),
        starts_at: event.starts_at.with_timezone(&zone).fixed_offset(),
        zone: Some(zone.to_string()),
        duration_minutes: event.duration_minutes,
        ..Row::default()
    }
}

/// The court date a calendar event names, without a private event's own title.
pub(crate) fn court_event(event: &cloud::ProjectCalendarEvent) -> Option<Event> {
    let hidden = matches!(
        event.visibility.as_deref(),
        Some("private" | "confidential")
    );
    let title = event.summary.as_deref()?;
    if !is_court_event(title) {
        return None;
    }
    let starts_at = DateTime::parse_from_rfc3339(event.start.date_time.as_deref()?).ok()?;
    let end = event
        .end
        .date_time
        .as_deref()
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    Some(Event {
        event_id: event.id.clone(),
        ical_uid: event.ical_uid.clone(),
        title: if hidden {
            "Private calendar event".into()
        } else {
            title.to_owned()
        },
        starts_at,
        duration_minutes: end.and_then(|end| u32::try_from((end - starts_at).num_minutes()).ok()),
        deadline_id: event
            .private_property(store::deadline_calendar::DEADLINE_ID_KEY)
            .and_then(|id| id.parse().ok()),
    })
}

fn is_court_event(title: &str) -> bool {
    let title = title.to_ascii_lowercase();
    let words: Vec<_> = title.split(|ch: char| !ch.is_alphanumeric()).collect();
    !words
        .iter()
        .any(|word| matches!(*word, "prep" | "preparation" | "file" | "filing" | "draft"))
        && words
            .iter()
            .any(|word| matches!(*word, "hearing" | "arraignment" | "trial"))
}

pub(crate) fn brief_source(assets: &[Asset], id: Uuid) -> bool {
    assets.iter().any(|asset| asset.id == id)
}

pub(crate) fn file_ready_paper(assets: &[Asset], id: Uuid) -> Option<&Asset> {
    let (index, asset) = assets
        .iter()
        .enumerate()
        .find(|(_, asset)| asset.id == id)?;
    let slug = asset.slug.as_deref()?;
    if assets[..index]
        .iter()
        .any(|current| current.slug.as_deref() == Some(slug))
    {
        return None;
    }
    let path = asset.documents_path();
    let (parent, filename) = path.rsplit_once('/')?;
    (!filename.starts_with('.') && parent.split('/').any(|part| part == "File-Ready"))
        .then_some(asset)
}

// The route admits authenticated sessions. Project participation and the current host's
// client visibility rule decide whether a hearing can be rendered.
#[allow(clippy::too_many_lines)] // Keep the lens checks beside each section that uses them.
pub(crate) async fn show(
    state: &ApiState,
    viewer: webapp::hearing_coverage::Viewer,
    id: Uuid,
) -> Result<Option<webapp::hearing_coverage::Page>, ApiError> {
    use store::access::MatterViewer;
    use webapp::hearing_coverage::{Fact, Page, Section};

    let db = &state.application_store;
    let Some(deadline) = store::project_deadlines::find_by_id(db, id)
        .await
        .map_err(db_error)?
    else {
        return Ok(None);
    };
    let role = store_role(viewer.role);
    let Some(lens) = store::access::matter_viewer(db, viewer.person, role, deadline.project_id)
        .await
        .map_err(ApiError::Db)?
    else {
        return Ok(None);
    };
    let Some(project) = store::projects::find_by_id(db, deadline.project_id)
        .await
        .map_err(db_error)?
    else {
        return Ok(None);
    };
    let client = matches!(lens, MatterViewer::Client | MatterViewer::ClientDri);
    if client && (deadline.client_lead_days.is_none() || project.brand != viewer.brand) {
        return Ok(None);
    }

    let zone = store::projects::calendar_timezone(db, &project)
        .await
        .map_err(db_error)?;
    let pg = crate::court_dates_api::database().await?;
    let zone = store::deadline_proposals::published_timezones(&pg, &[id])
        .await
        .map_err(db_error)?
        .get(&id)
        .copied()
        .unwrap_or(zone);
    let Some(row) = deadline_row(&project, &deadline, zone) else {
        return Ok(None);
    };
    let cases = store::cases::for_project(db, project.id)
        .await
        .map_err(db_error)?;
    let mut active = cases.iter().filter(|case| case.status != "closed");
    let case = active.next().filter(|_| active.next().is_none());
    let lawyer = lens.is_firm_side();
    let work = if lawyer || client {
        store::hearing_work::read(&pg, &[id])
            .await
            .map_err(db_error)?
            .remove(&id)
            .unwrap_or_default()
    } else {
        model::hearing_work::HearingWork::default()
    };
    let brief = work.current_brief(row.starts_at, deadline.calendar_sequence);
    let brief_assets = if brief.is_some() {
        store::assets::for_project(db, project.id)
            .await
            .map_err(db_error)?
    } else {
        Vec::new()
    };
    let brief = brief.filter(|brief| brief_source(&brief_assets, brief.details.source_document_id));
    let details = brief.map(|brief| &brief.details);
    let verified = !deadline.calendar_review_pending
        && (!deadline.authority.trim().is_empty() || deadline.source_document_id.is_some());
    let source = verified.then(|| {
        if (lawyer || deadline.authority_kind == "court_setting")
            && !deadline.authority.trim().is_empty()
        {
            deadline.authority.clone()
        } else {
            "Reviewed Deadline".into()
        }
    });
    let fact = |label: &str, value: Option<String>, source: Option<String>| Fact {
        label: label.into(),
        value,
        source,
        href: None,
    };
    let recorded = |label: &str, value| fact(label, value, source.clone());
    let prepared = |label: &str, value: Option<&String>| {
        fact(label, value.cloned(), Some("Court date details".into()))
    };
    let case_fact = |label, value| fact(label, value, case.map(|_| "Case record".into()));
    let section = |title: &str, facts| Section {
        title: title.into(),
        facts,
        prompt: None,
    };
    let location = deadline
        .hearing
        .as_ref()
        .and_then(|details| details.location.clone());
    let mode = match row.mode {
        Mode::RemoteRequested => Some("Requested, not approved".into()),
        Mode::Unknown => None,
        mode => Some(mode.label().into()),
    };
    // What the appearance lawyer reported; it leads the page once filed.
    let mut outcome = Vec::new();
    let mut sections = vec![section(
        "When and where",
        vec![
            recorded(
                "Start",
                Some(
                    row.starts_at
                        .format("%A, %B %-d, %Y at %-I:%M %p")
                        .to_string(),
                ),
            ),
            recorded("Time zone", row.zone.clone()),
            recorded(
                "Duration",
                row.duration_minutes
                    .map(|minutes| format!("{minutes} minutes")),
            ),
            case_fact("Court", case.and_then(|case| case.forum.clone())),
            prepared(
                "Department",
                details.and_then(|brief| brief.department.as_ref()),
            ),
            case_fact("Judicial officer", case.and_then(|case| case.judge.clone())),
            recorded("Address or remote link", location),
            prepared(
                "Meeting ID",
                details.and_then(|brief| brief.meeting_id.as_ref()),
            ),
            prepared(
                "Passcode",
                details.and_then(|brief| brief.passcode.as_ref()),
            ),
            prepared("Dial-in", details.and_then(|brief| brief.dial_in.as_ref())),
            recorded("Attendance mode", mode.clone()),
        ],
    )];

    if !client {
        let owner = match row.responsible {
            Some(id) => store::persons::find_by_id(db, id)
                .await
                .map_err(db_error)?
                .map(|person| person.name),
            None => None,
        };
        let current_coverage =
            work.current_coverage(row.responsible, deadline.calendar_sequence, row.starts_at);
        let covering = match current_coverage {
            Some(offer) => store::persons::find_by_id(db, offer.substitute)
                .await
                .map_err(db_error)?
                .map(|person| {
                    let status = if offer.accepted_at.is_some() {
                        "Accepted"
                    } else {
                        "Proposed"
                    };
                    format!("{} ({status})", person.name)
                }),
            None => None,
        };
        let mut who = vec![
            fact(
                "Responsible lawyer",
                owner,
                Some("Deadline assignment".into()),
            ),
            fact(
                "Covering lawyer and acceptance",
                covering,
                Some("Coverage offer".into()),
            ),
            prepared(
                "Client attendance",
                details.and_then(|brief| brief.client_attendance.as_ref()),
            ),
            prepared(
                "Opposing party or prosecutor and counsel",
                details.and_then(|brief| brief.opposition.as_ref()),
            ),
        ];
        if lawyer {
            who.push(prepared(
                "Client day-of phone",
                details.and_then(|brief| brief.client_phone.as_ref()),
            ));
        }
        sections.push(section("Who", who));
        sections.push(section(
            "What it’s about",
            vec![
                recorded("Event", deadline.title.clone()),
                prepared(
                    "What the court decides",
                    details.and_then(|brief| brief.hearing_scope.as_ref()),
                ),
                prepared(
                    "What is outside the scope",
                    details.and_then(|brief| brief.outside_scope.as_ref()),
                ),
            ],
        ));
        if lawyer {
            sections.push(Section {
                title: "Objectives".into(),
                facts: work
                    .objectives
                    .iter()
                    .enumerate()
                    .map(|(index, line)| {
                        fact(
                            &format!("Objective {}", index + 1),
                            Some(line.clone()),
                            Some("Responsible lawyer".into()),
                        )
                    })
                    .collect(),
                prompt: work
                    .objectives
                    .is_empty()
                    .then(|| "Add up to three outcomes to pursue.".into()),
            });
        }

        let previous = store::cases::docket_for_project(db, project.id)
            .await
            .map_err(db_error)?;
        let mut dated: Vec<_> = previous
            .into_iter()
            .filter_map(|entry| {
                let date = entry.scheduled_on?;
                if date >= row.starts_at || !matches!(entry.kind.as_str(), "hearing" | "trial") {
                    return None;
                }
                Some((
                    date,
                    entry.document_asset_id,
                    fact(
                        &date.with_timezone(&zone).format("%B %-d, %Y").to_string(),
                        Some(entry.title),
                        Some(entry.entry_number.map_or_else(
                            || "Docket entry".into(),
                            |number| format!("Docket entry {number}"),
                        )),
                    ),
                ))
            })
            .collect();
        if lawyer {
            for (date, evidence, fact) in
                prior_outcomes(&pg, db, project.id, &project.code, row.starts_at, zone).await?
            {
                if evidence.is_some() {
                    dated.retain(|(at, id, _)| *at != date || *id != evidence);
                }
                dated.push((date, evidence, fact));
            }
        }
        dated.sort_by_key(|(date, _, _)| std::cmp::Reverse(*date));
        let mut history: Vec<_> = dated.into_iter().map(|(_, _, fact)| fact).collect();
        if let Some(report) = &work.report {
            let source = Some("Outcome report".into());
            history.insert(
                0,
                Fact {
                    label: row.starts_at.format("%B %-d, %Y").to_string(),
                    value: Some("View filed report".into()),
                    source: source.clone(),
                    href: Some(format!("#{}", webapp::hearing_coverage::OUTCOME_REPORT_ID)),
                },
            );
            outcome.extend([
                fact(
                    "Appearance",
                    Some(report.details.appearances.clone()),
                    source.clone(),
                ),
                fact(
                    "Mode",
                    Some(
                        match report.details.mode {
                            model::project_deadlines::HearingMode::InPerson => "In person",
                            model::project_deadlines::HearingMode::Remote => "Remote",
                            model::project_deadlines::HearingMode::Unknown => "Unverified",
                        }
                        .into(),
                    ),
                    source.clone(),
                ),
                fact(
                    "Court order",
                    Some(report.details.order.clone()),
                    source.clone(),
                ),
            ]);
            for (objective, result) in work.objectives.iter().zip(&report.details.results) {
                outcome.push(fact(objective, Some(result.label().into()), source.clone()));
            }
            if let Some(next) = report.details.next_at {
                outcome.push(fact(
                    "Next date stated in court",
                    Some(
                        next.with_timezone(&zone)
                            .format("%B %-d, %Y at %-I:%M %p")
                            .to_string(),
                    ),
                    Some("Unverified · Court date review".into()),
                ));
            }
        }
        sections.push(section("History", history));
    }

    let mut bring = vec![fact(
        if client {
            "What to bring"
        } else {
            "File-Ready papers and exhibits"
        },
        None,
        None,
    )];
    if client {
        bring[0] = prepared(
            "What to bring",
            details.and_then(|brief| brief.what_to_bring.as_ref()),
        );
        bring.push(recorded("How to attend", mode));
    } else if lawyer {
        if let Some(details) = details {
            bring.clear();
            bring.push(prepared("What to bring", details.what_to_bring.as_ref()));
            let source = brief_assets
                .iter()
                .find(|asset| asset.id == details.source_document_id);
            if let Some(source) = source {
                bring.push(document_fact(
                    "Brief source",
                    "Project document",
                    &project.code,
                    source,
                ));
            }
            bring.extend(details.paper_ids.iter().map(|id| {
                file_ready_paper(&brief_assets, *id).map_or_else(
                    || fact("File-Ready paper or exhibit", None, None),
                    |asset| {
                        document_fact(
                            "File-Ready paper or exhibit",
                            "File-Ready folder",
                            &project.code,
                            asset,
                        )
                    },
                )
            }));
        }
        let console = store::matter_pages::list_for_project(db, project.id)
            .await
            .map_err(db_error)?
            .into_iter()
            .find(|page| page.entry.dashboard_kind() == Some(rules::kind::Kind::HearingConsole));
        if let Some(console) = console {
            let href = format!("/app/projects/{}/{}", project.code, console.entry.slug);
            if let Some(draft) = console.entry.draft.as_deref() {
                use webapp::sections::notations::{load_notations, NotationsSource};
                let preparation = load_notations(
                    db,
                    &state.storage,
                    &NotationsSource {
                        project_id: project.id,
                        code: &project.code,
                        draft: Some(draft),
                        lens: webapp::sections::PageLens::Lawyer,
                        document_on_page: false,
                        workstreams_on_page: false,
                    },
                )
                .await
                .map_err(db_error)?;
                for stage in preparation.stages {
                    bring.push(fact(
                        &stage.label,
                        Some(format!("{} · {}", stage.detail, stage.status)),
                        Some("Trial preparation Notation".into()),
                    ));
                }
                for exchange in preparation.exchanges.exchanges {
                    for (label, turn) in [
                        ("Our point", exchange.point),
                        ("Expected response", exchange.response),
                        ("Our reply", exchange.reply),
                    ] {
                        bring.push(fact(
                            &format!("{} · {label}", exchange.title),
                            Some(turn.text),
                            Some(turn.authority),
                        ));
                    }
                }
            }
            bring.push(Fact {
                label: "Hearing console".into(),
                value: Some(console.entry.title),
                source: Some("Matter Page".into()),
                href: Some(href),
            });
        } else {
            bring.push(fact("Script and Argument Exchange", None, None));
        }
        bring.push(prepared(
            "Stipulations and offers",
            details.and_then(|brief| brief.stipulations.as_ref()),
        ));
    }
    sections.push(section(
        if client {
            "What to bring and how to attend"
        } else {
            "Bring and say"
        },
        bring,
    ));
    if !client {
        sections.push(Section {
            title: "After".into(),
            facts: outcome,
            prompt: (lawyer && work.report.is_none())
                .then(|| "The lawyer who appeared files the outcome report.".into()),
        });
    }
    let back = if lawyer {
        webapp::app_chrome::HEARINGS_PATH.into()
    } else {
        format!("/app/projects/{}", project.code)
    };
    let now = Utc::now();
    let can_edit_objectives = row.responsible == viewer.person && now < row.starts_at;
    let can_report = now >= row.starts_at
        && work
            .appearance_lawyer(row.starts_at, deadline.calendar_sequence, row.responsible)
            .is_none_or(|lawyer| Some(lawyer) == viewer.person);
    let coverage = if lawyer {
        let current =
            work.current_coverage(row.responsible, deadline.calendar_sequence, row.starts_at);
        if deadline.status == store::project_deadlines::STATUS_OPEN && now < row.starts_at {
            coverage_form_options(db, project.id, viewer.person, row.responsible, current).await?
        } else {
            None
        }
    } else {
        None
    };
    let assets = if can_edit_objectives {
        store::assets::for_project(db, project.id)
            .await
            .map_err(db_error)?
    } else {
        Vec::new()
    };
    let named = |asset: &Asset| {
        let name = asset.filename.clone();
        (asset.id, name.unwrap_or_else(|| asset.documents_path()))
    };
    let brief_form = can_edit_objectives.then(|| webapp::hearing_coverage::BriefForm {
        revision: model::hearing_work::HearingRevision {
            starts_at: row.starts_at,
            calendar_sequence: deadline.calendar_sequence,
        },
        details: details.cloned().unwrap_or_default(),
        documents: assets.iter().map(named).collect(),
        papers: assets
            .iter()
            .filter(|asset| file_ready_paper(&assets, asset.id).is_some())
            .map(named)
            .collect(),
    });
    let forms = (lawyer
        && work.report.is_none()
        && deadline.status != store::project_deadlines::STATUS_CANCELLED)
        .then(|| webapp::hearing_coverage::HearingForms {
            action: format!("{}/work", hearing_coverage::hearing_href(id)),
            csrf: String::new(),
            brief: brief_form,
            objectives: work.objectives,
            can_edit_objectives,
            can_report,
            coverage,
        });
    Ok(Some(Page {
        heading: if client {
            "Court date".into()
        } else {
            row.title
        },
        back,
        sections,
        forms,
    }))
}

type DatedFact = (DateTime<Utc>, Option<Uuid>, webapp::hearing_coverage::Fact);

async fn prior_outcomes(
    pg: &store::postgres::PostgresDb,
    db: &store::application_store::ApplicationStore,
    project: Uuid,
    code: &str,
    start: DateTime<chrono::FixedOffset>,
    zone: Tz,
) -> Result<Vec<DatedFact>, ApiError> {
    let hearings: Vec<_> =
        store::project_deadlines::list(db, project)
            .await
            .map_err(db_error)?
            .into_iter()
            .filter_map(|deadline| {
                let time = DateTime::parse_from_rfc3339(&deadline.due_at).ok()?;
                (deadline.is_court_hearing() && deadline.due_on.is_none() && time < start)
                    .then_some((time.to_utc(), deadline.id, deadline.source_document_id))
            })
            .collect();
    let ids: Vec<_> = hearings.iter().map(|(_, id, _)| *id).collect();
    let mut work = store::hearing_work::read(pg, &ids)
        .await
        .map_err(db_error)?;
    Ok(hearings
        .into_iter()
        .filter_map(|(time, id, evidence)| {
            let report = work.remove(&id)?.report?;
            Some((
                time,
                evidence,
                webapp::hearing_coverage::Fact {
                    label: time.with_timezone(&zone).format("%B %-d, %Y").to_string(),
                    value: Some(report.details.order),
                    source: Some("Outcome report".into()),
                    href: Some(format!("/app/projects/{code}/deadlines#deadline-{id}")),
                },
            ))
        })
        .collect())
}

fn document_fact(
    label: &str,
    source: &str,
    code: &str,
    asset: &Asset,
) -> webapp::hearing_coverage::Fact {
    webapp::hearing_coverage::Fact {
        label: label.into(),
        value: Some(
            asset
                .filename
                .clone()
                .unwrap_or_else(|| "Open document".into()),
        ),
        source: Some(source.into()),
        href: Some(format!("/app/projects/{code}/documents/{}", asset.id)),
    }
}

async fn coverage_form_options(
    db: &store::application_store::ApplicationStore,
    project: Uuid,
    actor: Option<Uuid>,
    responsible: Option<Uuid>,
    current: Option<&model::hearing_work::CoverageOffer>,
) -> Result<Option<webapp::hearing_coverage::CoverageForms>, ApiError> {
    let candidates = if actor.is_some() && actor == responsible {
        let ids: Vec<_> = store::projects::participations_for_project(db, project)
            .await
            .map_err(db_error)?
            .into_iter()
            .filter(|row| {
                Some(row.person_id) != actor
                    && !row.is_client_dri
                    && !store::projects::PARTICIPATION_CLIENT_SIDE
                        .contains(&row.participation.as_str())
            })
            .map(|row| row.person_id)
            .collect();
        store::persons::find_by_ids(db, &ids)
            .await
            .map_err(db_error)?
            .into_iter()
            .filter(|person| person.role.is_lawyer_tier())
            .map(|person| (person.id, person.name))
            .collect()
    } else {
        Vec::new()
    };
    let accept_offer_id = current
        .filter(|offer| actor == Some(offer.substitute) && offer.accepted_at.is_none())
        .map(|offer| offer.id);
    Ok(
        (!candidates.is_empty() || accept_offer_id.is_some()).then(|| {
            webapp::hearing_coverage::CoverageForms {
                offer_id: Uuid::now_v7(),
                candidates,
                accept_offer_id,
            }
        }),
    )
}

fn store_role(role: webapp::people::ViewerRole) -> store::persons::Role {
    use store::persons::Role;
    use webapp::people::ViewerRole;
    match role {
        ViewerRole::Owner => Role::Owner,
        ViewerRole::Admin => Role::Admin,
        ViewerRole::Lawyer => Role::Lawyer,
        ViewerRole::Clerk => Role::Clerk,
        ViewerRole::Client => Role::Client,
    }
}

pub(crate) fn reader(state: ApiState) -> webapp::hearing_coverage::Reader {
    let board = state.clone();
    webapp::hearing_coverage::Reader {
        board: Box::new(move |viewer, filter| {
            let state = board.clone();
            Box::pin(async move {
                load(
                    &state,
                    viewer.person,
                    store_role(viewer.role),
                    &viewer.brand,
                    filter,
                    Utc::now(),
                )
                .await
                .map_err(|_| "The hearing board is unavailable.".into())
            })
        }),
        page: Box::new(move |viewer, id| {
            let state = state.clone();
            Box::pin(async move {
                show(&state, viewer, id)
                    .await
                    .map_err(|_| "The court date page is unavailable.".into())
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_court_appearances_are_distinct_from_preparation() {
        assert!(is_court_event("Status hearing"));
        assert!(is_court_event("Arraignment"));
        assert!(!is_court_event("Consultation"));
        assert!(!is_court_event("Pretrial filing"));
        assert!(!is_court_event("Hearing preparation"));
    }

    /// An invitation joins the one proposal made from it, once. Two proposals
    /// for the same occurrence stay apart.
    #[test]
    fn an_invitation_joins_only_the_single_proposal_for_its_occurrence() {
        let at = DateTime::<Utc>::from_timestamp(1_796_400_000, 0).unwrap();
        let later = at + TimeDelta::days(1);
        let occurrences = HashMap::from([(at, Some(3)), (later, None)]);
        let mut proposed = HashMap::from([("sample@example.test", occurrences)]);
        assert_eq!(proposed_row(&mut proposed, None, at), None);
        assert_eq!(proposed_row(&mut proposed, Some("other"), at), None);
        let uid = Some("sample@example.test");
        assert_eq!(proposed_row(&mut proposed, uid, later), None);
        assert_eq!(proposed_row(&mut proposed, uid, at), Some(3));
        assert_eq!(proposed_row(&mut proposed, uid, at), None);
    }

    /// The event of a proposal's own invitation marks that proposal; any other event is its own row.
    #[test]
    fn a_calendar_event_marks_the_proposal_made_from_its_invitation() {
        let zone = chrono_tz::America::Los_Angeles;
        let row = || {
            let event = court_event(&synthetic_event("Hearing", None)).unwrap();
            calendar_row(&synthetic_project(), &event, zone)
        };
        let mut rows = vec![Row::default()];
        let uid = "sample@example.test";
        let occurrence = HashMap::from([(row().starts_at.to_utc(), Some(0))]);
        let mut proposed = HashMap::from([(uid, occurrence)]);
        add_calendar_row(&mut rows, &mut proposed, Some(uid), row());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].linked_calendar_event);
        add_calendar_row(&mut rows, &mut proposed, None, row());
        assert_eq!(rows.len(), 2);
        assert!(!rows[1].linked_calendar_event);
    }

    fn synthetic_project() -> Project {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(1), "code": "synthetic-matter", "name": "Synthetic matter",
            "status": "open", "brand": "neon", "entity_id": Uuid::from_u128(2),
            "inserted_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn synthetic_event(summary: &str, visibility: Option<&str>) -> cloud::ProjectCalendarEvent {
        serde_json::from_value(serde_json::json!({
            "id": "synthetic-event", "summary": summary, "visibility": visibility,
            "start": {"dateTime": "2030-07-16T17:00:00Z"},
            "end": {"dateTime": "2030-07-16T17:45:00Z"},
        }))
        .unwrap()
    }

    #[test]
    fn a_private_court_event_is_titled_without_its_summary() {
        let project = synthetic_project();
        let zone = chrono_tz::America::Los_Angeles;
        let private = court_event(&synthetic_event("Sealed hearing", Some("private"))).unwrap();
        let private = calendar_row(&project, &private, zone);
        assert_eq!(private.title, "Private calendar event");
        assert_eq!(private.duration_minutes, Some(45));
        assert_eq!(private.project, "synthetic-matter");
        let open = court_event(&synthetic_event("Jury trial", None)).unwrap();
        assert_eq!(open.title, "Jury trial");
        assert_eq!(open.deadline_id, None);
        for other in ["Client lunch", "Hearing preparation"] {
            assert!(court_event(&synthetic_event(other, None)).is_none());
        }
        let deadline = Uuid::from_u128(3);
        let mirror = serde_json::from_value(serde_json::json!({
            "id": "synthetic-mirror", "summary": "Mirrored hearing",
            "start": {"dateTime": "2030-07-16T17:00:00Z"},
            "end": {"dateTime": "2030-07-16T17:45:00Z"},
            "extendedProperties": {"private": {store::deadline_calendar::DEADLINE_ID_KEY: deadline}},
        }))
        .unwrap();
        assert_eq!(court_event(&mirror).unwrap().deadline_id, Some(deadline));
        assert!(matches!(db_error("synthetic"), ApiError::Db(message) if message == "synthetic"));
    }

    #[test]
    fn a_dated_only_or_non_hearing_deadline_has_no_board_row() {
        let project = synthetic_project();
        let deadline = |calendar_role: &str, category: Option<&str>| -> Deadline {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::from_u128(3), "project_id": project.id, "title": null,
                "due_at": "2030-07-16T17:00:00Z",
                "authority_kind": "court_setting", "authority": "Synthetic setting",
                "calendar_role": calendar_role, "category": category, "status": "open",
                "source": "lawyer", "inserted_at": "2030-01-01T00:00:00Z",
                "updated_at": "2030-01-01T00:00:00Z",
            }))
            .unwrap()
        };
        let zone = chrono_tz::America::Los_Angeles;
        let row = deadline_row(&project, &deadline("hearing", Some("hearing")), zone).unwrap();
        assert_eq!(row.title, "Court date");
        assert_eq!(row.setting_evidence.as_deref(), Some("Synthetic setting"));
        assert_eq!(row.remote_request_on_time, None);
        assert!(deadline_row(&project, &deadline("firm", None), zone).is_none());
    }

    #[test]
    fn a_remote_request_is_on_time_only_when_filed_by_the_cutoff() {
        let project = synthetic_project();
        let requested = |at: &str| -> Deadline {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::from_u128(4), "project_id": project.id, "title": "Motion hearing",
                "due_at": "2030-07-16T17:00:00Z",
                "authority_kind": "court_setting", "authority": "Synthetic setting",
                "calendar_role": "hearing", "category": "hearing", "status": "open",
                "source": "lawyer", "inserted_at": "2030-01-01T00:00:00Z",
                "updated_at": "2030-01-01T00:00:00Z",
                "hearing": {
                    "duration_minutes": 30, "location": null,
                    "attendance": {
                        "mode": null, "remote_allowed": true, "in_person_reason": null,
                        "request_cutoff": "2030-07-09T17:00:00Z", "remote_requested_at": at,
                    },
                },
            }))
            .unwrap()
        };
        let zone = chrono_tz::America::Los_Angeles;
        let row = |at: &str| deadline_row(&project, &requested(at), zone).unwrap();
        let early = row("2030-07-08T17:00:00Z");
        assert_eq!(early.remote_request_on_time, Some(true));
        assert_eq!(early.duration_minutes, Some(30));
        assert_eq!(early.travel_minutes, None);
        assert_eq!(
            row("2030-07-10T17:00:00Z").remote_request_on_time,
            Some(false)
        );
    }

    mod store_backed {
        use super::*;
        use model::hearing_work::{BriefInput, CoverageAction, HearingRevision, ReportInput};
        use store::persons::{NewPerson, Role};
        use store::project_deadlines::{Hearing, NewDeadline};
        use webapp::hearing_coverage::{Page, Viewer};
        use webapp::people::ViewerRole;

        struct Scene {
            state: ApiState,
            pg: store::postgres::PostgresDb,
            brand: String,
            project: Project,
            lawyer: Uuid,
            colleague: Uuid,
        }

        async fn api_state(db: store::application_store::ApplicationStore) -> ApiState {
            let app = crate::test_support::app_state(db).await;
            with_providers(app, None)
        }

        fn with_providers(
            app: crate::AppState,
            providers: Option<std::sync::Arc<dyn crate::integrations::IntegrationProviders>>,
        ) -> ApiState {
            ApiState {
                jev: None,
                application_store: app.application_store,
                email: app.email,
                bootstrap_owner_email: app.bootstrap_owner_email,
                bootstrap_company: "Synthetic Firm".into(),
                questionnaire_runtime: app.questionnaire_runtime,
                storage: app.storage,
                workflow_runtime: app.workflow_runtime,
                assets_storage: app.assets_storage,
                forms_registry: app.forms_registry,
                signature_provider: app.signature_provider,
                contract_reviewer: app.contract_reviewer,
                integration_providers: providers.unwrap_or(app.integration_providers),
                billing_provider: app.billing_provider,
                canonical_base_url: None,
            }
        }

        async fn person(scene_project: Option<Uuid>, name: &str, role: Role) -> Uuid {
            let db = store::application_store::ApplicationStore::uninitialized();
            let person = store::persons::create(
                &db,
                &NewPerson::with_role(
                    name,
                    format!("hearing-{}@example.com", Uuid::now_v7().simple()),
                    role,
                ),
            )
            .await
            .unwrap();
            if let Some(project_id) = scene_project {
                store::participation::add_participant(
                    &db,
                    &store::participation::AddParticipantCommand {
                        project_id,
                        person_id: person.id,
                        dri: store::participation::DriRequest::Unchanged,
                        actor: store::participation::DriActor::System,
                    },
                )
                .await
                .unwrap();
            }
            person.id
        }

        async fn scene() -> Scene {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let brand = format!("hearing{}", &Uuid::new_v4().simple().to_string()[..8]);
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, &brand).await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Hearing matter").await;
            let lawyer = person(Some(project.id), "Synthetic Responsible", Role::Lawyer).await;
            let colleague = person(Some(project.id), "Synthetic Colleague", Role::Lawyer).await;
            Scene {
                state: api_state(db).await,
                pg: store::postgres::PostgresDb::application().await.unwrap(),
                brand,
                project,
                lawyer,
                colleague,
            }
        }

        impl Scene {
            async fn hearing(
                &self,
                title: &str,
                start: DateTime<Utc>,
                client_lead_days: Option<i64>,
            ) -> Deadline {
                store::project_deadlines::create(
                    &self.state.application_store,
                    &NewDeadline {
                        project_id: self.project.id,
                        title: Some(title.into()),
                        description: None,
                        due_at: start.to_rfc3339(),
                        due_on: None,
                        hearing: Some(Hearing {
                            duration_minutes: std::num::NonZeroU32::new(30),
                            location: Some("Example courtroom".into()),
                            ..Hearing::default()
                        }),
                        effort_minutes: None,
                        filing: None,
                        authority_kind: "court_setting".into(),
                        authority: "Synthetic court setting".into(),
                        source: "lawyer".into(),
                        source_document_id: None,
                        owner_person_id: Some(self.lawyer),
                        calendar_role: "hearing".into(),
                        category: Some("hearing".into()),
                        internal_lead_days: Some(3),
                        client_lead_days,
                        replay_key: None,
                    },
                )
                .await
                .unwrap()
            }

            async fn asset(&self, filename: &str, folder: Option<&str>) -> Uuid {
                let id = Uuid::now_v7();
                let sha = store::assets::sha256_hex(filename.as_bytes());
                sqlx::query(
                    "INSERT INTO asset (id,storage_key,content_type,byte_size,sha256_hex,visibility,project_id,filename,slug) \
                     VALUES ($1,$2,'application/pdf',1,$3,'internal',$4,$5,$5)",
                )
                .bind(id)
                .bind(format!("blobs/{sha}"))
                .bind(&sha)
                .bind(self.project.id)
                .bind(filename)
                .execute(self.pg.pool())
                .await
                .unwrap();
                if folder.is_some() {
                    store::assets::set_folder(
                        &self.state.application_store,
                        self.project.id,
                        id,
                        folder,
                    )
                    .await
                    .unwrap();
                }
                id
            }

            fn viewer(&self, person: Uuid, role: ViewerRole) -> Viewer {
                Viewer {
                    role,
                    person: Some(person),
                    brand: self.project.brand.clone(),
                }
            }

            async fn page(&self, person: Uuid, role: ViewerRole, id: Uuid) -> Option<Page> {
                show(&self.state, self.viewer(person, role), id)
                    .await
                    .unwrap()
            }

            async fn sync_calendars(&self) {
                let firm = self.project.firm_id.unwrap();
                let report = crate::calendar_snapshot::sync(
                    &self.state.application_store,
                    self.state.integration_providers.as_ref(),
                    firm,
                    Utc::now(),
                )
                .await
                .unwrap();
                assert_eq!(report.failed, 0);
            }

            async fn board(&self, person: Uuid, role: Role, filter: Filter) -> Board {
                load(
                    &self.state,
                    Some(person),
                    role,
                    &self.brand,
                    filter,
                    Utc::now(),
                )
                .await
                .unwrap()
            }
        }

        fn revision(deadline: &Deadline) -> HearingRevision {
            HearingRevision {
                starts_at: DateTime::parse_from_rfc3339(&deadline.due_at).unwrap(),
                calendar_sequence: deadline.calendar_sequence,
            }
        }

        fn section<'a>(page: &'a Page, title: &str) -> &'a webapp::hearing_coverage::Section {
            let mut sections = page.sections.iter();
            sections
                .find(|section| section.title == title)
                .expect(title)
        }

        fn value(section: &webapp::hearing_coverage::Section, label: &str) -> Option<String> {
            section
                .facts
                .iter()
                .find(|fact| fact.label == label)
                .and_then(|fact| fact.value.clone())
        }

        /// A held hearing reads the same facts to both sides: the client sees
        /// that the date was reviewed, never the Firm's own authority note.
        #[tokio::test]
        async fn a_held_hearing_names_an_unverified_mode_and_hides_the_firms_authority() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let now = Utc::now();
                let held = s
                    .hearing("Held hearing", now - TimeDelta::days(2), Some(1))
                    .await;
                let input = ReportInput {
                    mode: model::project_deadlines::HearingMode::Remote,
                    appearances: "Counsel appeared".into(),
                    results: Vec::new(),
                    order: "Taken under submission".into(),
                    next_at: None,
                };
                let zone = chrono_tz::America::Los_Angeles;
                let (project, id) = (s.project.id, held.id);
                store::hearing_work::report(&s.pg, project, id, s.lawyer, input, zone, now, false)
                    .await
                    .unwrap();
                // A report may predate the check that asks for its mode.
                sqlx::query(
                    r#"UPDATE project_deadlines SET authority_kind='internal', calendar_review_pending=false,
                       hearing_work=jsonb_set(hearing_work, '{report,details,mode}', '"unknown"') WHERE id=$1"#,
                )
                    .bind(id)
                    .execute(s.pg.pool())
                    .await
                    .unwrap();
                let facts = |page: Page| {
                    let sections = page.sections.into_iter();
                    sections
                        .flat_map(|section| section.facts)
                        .collect::<Vec<_>>()
                };
                let lawyer = facts(s.page(s.lawyer, ViewerRole::Lawyer, id).await.unwrap());
                assert!(lawyer.iter().any(
                    |fact| fact.label == "Mode" && fact.value.as_deref() == Some("Unverified")
                ));
                let client = person(Some(project), "Synthetic Client", Role::Client).await;
                let client = facts(s.page(client, ViewerRole::Client, id).await.unwrap());
                let named = |source: &str| {
                    client
                        .iter()
                        .any(|fact| fact.source.as_deref() == Some(source))
                };
                assert!(named("Reviewed Deadline"), "{client:?}");
                assert!(!named("Synthetic court setting"));
            })
            .await;
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)] // One scene feeds every section the lawyer page assembles.
        async fn the_lawyer_page_assembles_brief_case_history_and_coverage() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let db = &s.state.application_store;
                let now = Utc::now();
                let case = store::cases::open_case(
                    db,
                    &store::cases::NewCase {
                        project_id: s.project.id,
                        caption: "Synthetic v. Example",
                        forum: Some("Example District Court"),
                        jurisdiction: Some("NV"),
                        docket_number: Some("A-00-000001-C"),
                        judge: Some("Judge Example"),
                        posture: "petitioner",
                    },
                )
                .await
                .unwrap();
                store::cases::record_entry(
                    db,
                    &store::cases::NewDocketEntry {
                        case_id: case.id,
                        entry_number: Some("7"),
                        kind: store::cases::EntryKind::Hearing,
                        title: "Docketed status hearing",
                        party: None,
                        filed_or_served_on: None,
                        scheduled_on: Some(now - TimeDelta::days(5)),
                        supersedes: None,
                        document_asset_id: None,
                        notation_id: None,
                    },
                )
                .await
                .unwrap();

                let prior = s
                    .hearing("Earlier hearing", now - TimeDelta::days(2), None)
                    .await;
                store::hearing_work::report(
                    &s.pg,
                    s.project.id,
                    prior.id,
                    s.lawyer,
                    ReportInput {
                        mode: model::project_deadlines::HearingMode::Remote,
                        appearances: "Counsel appeared".into(),
                        results: Vec::new(),
                        order: "The court took the matter under submission".into(),
                        next_at: None,
                    },
                    chrono_tz::America::Los_Angeles,
                    now,
                    false,
                )
                .await
                .unwrap();

                let hearing = s
                    .hearing("Motion hearing", now + TimeDelta::days(3), Some(1))
                    .await;
                let source = s.asset("hearing-notice.pdf", None).await;
                let paper = s.asset("opposition.pdf", Some("Pretrial/File-Ready")).await;
                let missing_paper = s.asset("exhibit.pdf", None).await;
                store::hearing_work::brief(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    revision(&hearing),
                    BriefInput {
                        source_document_id: source,
                        department: Some("Department 4".into()),
                        meeting_id: Some("000 000 0000".into()),
                        passcode: None,
                        dial_in: None,
                        client_attendance: Some("In person".into()),
                        client_confirmed: Some(true),
                        client_phone: Some("+1 702 555 0100".into()),
                        opposition: Some("Example counsel".into()),
                        hearing_scope: Some("The motion".into()),
                        outside_scope: None,
                        what_to_bring: Some("Photo identification".into()),
                        stipulations: Some("None offered".into()),
                        paper_ids: vec![paper, missing_paper],
                    },
                    now,
                )
                .await
                .unwrap();
                store::hearing_work::objectives(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    vec!["Defeat the motion".into()],
                    now,
                    false,
                )
                .await
                .unwrap();
                let offer = Uuid::now_v7();
                store::hearing_work::coverage(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    CoverageAction::Offer {
                        offer_id: offer,
                        substitute: s.colleague,
                    },
                    now,
                )
                .await
                .unwrap();

                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                assert_eq!(page.heading, "Motion hearing");
                assert_eq!(page.back, webapp::app_chrome::HEARINGS_PATH);
                let when = section(&page, "When and where");
                assert_eq!(
                    value(when, "Court").as_deref(),
                    Some("Example District Court")
                );
                assert_eq!(value(when, "Department").as_deref(), Some("Department 4"));
                let who = section(&page, "Who");
                assert_eq!(
                    value(who, "Responsible lawyer").as_deref(),
                    Some("Synthetic Responsible")
                );
                assert_eq!(
                    value(who, "Covering lawyer and acceptance").as_deref(),
                    Some("Synthetic Colleague (Proposed)")
                );
                assert_eq!(
                    value(who, "Client day-of phone").as_deref(),
                    Some("+1 702 555 0100")
                );
                let objectives = section(&page, "Objectives");
                assert_eq!(
                    value(objectives, "Objective 1").as_deref(),
                    Some("Defeat the motion")
                );
                assert!(objectives.prompt.is_none());
                let history = section(&page, "History");
                assert!(history.facts.iter().any(|fact| fact.value.as_deref()
                    == Some("The court took the matter under submission")
                    && fact.href.is_some()));
                assert!(history.facts.iter().any(|fact| fact.value.as_deref()
                    == Some("Docketed status hearing")
                    && fact.source.as_deref() == Some("Docket entry 7")));
                let bring = section(&page, "Bring and say");
                let brief_source = bring
                    .facts
                    .iter()
                    .find(|fact| fact.label == "Brief source")
                    .unwrap();
                assert_eq!(
                    brief_source.href.as_deref(),
                    Some(format!("/app/projects/{}/documents/{source}", s.project.code).as_str())
                );
                let papers: Vec<_> = bring
                    .facts
                    .iter()
                    .filter(|fact| fact.label == "File-Ready paper or exhibit")
                    .collect();
                assert_eq!(papers.len(), 2);
                assert_eq!(papers[0].value.as_deref(), Some("opposition.pdf"));
                assert!(papers[1].value.is_none());
                assert_eq!(
                    value(bring, "Stipulations and offers").as_deref(),
                    Some("None offered")
                );
                assert!(bring
                    .facts
                    .iter()
                    .any(|fact| fact.label == "Script and Argument Exchange"));
                let after = section(&page, "After");
                assert!(after.prompt.is_some());
                let forms = page.forms.unwrap();
                assert!(forms.can_edit_objectives);
                assert!(!forms.can_report);
                assert_eq!(
                    forms.brief.unwrap().details.department.as_deref(),
                    Some("Department 4")
                );
                let coverage = forms.coverage.unwrap();
                assert_eq!(
                    coverage.candidates,
                    vec![(s.colleague, "Synthetic Colleague".into())]
                );
                assert!(coverage.accept_offer_id.is_none());

                let substitute = s
                    .page(s.colleague, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                let forms = substitute.forms.unwrap();
                assert!(!forms.can_edit_objectives);
                assert_eq!(forms.coverage.unwrap().accept_offer_id, Some(offer));

                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                let row = board
                    .rows
                    .iter()
                    .find(|row| row.deadline_id == Some(hearing.id))
                    .unwrap();
                assert_eq!(row.court.as_deref(), Some("Example District Court"));
                assert_eq!(row.judicial_officer.as_deref(), Some("Judge Example"));
                assert_eq!(row.papers_ready, Some(false));
                assert_eq!(row.client_confirmed, Some(true));
                assert!(row.objectives_written);
                assert_eq!(row.covering, Some(s.colleague));
                assert_eq!(row.covering_name.as_deref(), Some("Synthetic Colleague"));
                assert_eq!(
                    row.responsible_name.as_deref(),
                    Some("Synthetic Responsible")
                );
                assert!(!row.matter_name.is_empty());
                // The filters keep offering every lawyer on these dates when the list is narrowed to none of them.
                let narrowed = s
                    .board(
                        s.lawyer,
                        Role::Lawyer,
                        Filter {
                            lawyer: Some(uuid::Uuid::now_v7()),
                            ..Filter::default()
                        },
                    )
                    .await;
                assert!(narrowed.rows.is_empty());
                assert_eq!(narrowed.lawyers, board.lawyers);
                assert_eq!(narrowed.states, board.states);
                assert!(board
                    .lawyers
                    .contains(&(s.colleague, "Synthetic Colleague".into())));
            })
            .await;
        }

        #[tokio::test]
        async fn a_reported_hearing_lists_its_outcome_and_closes_the_forms() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let now = Utc::now();
                let start = now + TimeDelta::days(1);
                let hearing = s.hearing("Reported hearing", start, None).await;
                store::hearing_work::objectives(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    vec!["Obtain a ruling".into()],
                    now,
                    false,
                )
                .await
                .unwrap();
                store::hearing_work::report(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    ReportInput {
                        mode: model::project_deadlines::HearingMode::InPerson,
                        appearances: "Counsel appeared in person".into(),
                        results: vec![model::hearing_work::ObjectiveResult::PartlyMet],
                        order: "Continued for further briefing".into(),
                        next_at: Some((start + TimeDelta::days(30)).fixed_offset()),
                    },
                    chrono_tz::America::Los_Angeles,
                    start + TimeDelta::hours(1),
                    false,
                )
                .await
                .unwrap();
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                let outcome = section(&page, "After");
                assert_eq!(
                    value(outcome, "Appearance").as_deref(),
                    Some("Counsel appeared in person")
                );
                assert_eq!(value(outcome, "Mode").as_deref(), Some("In person"));
                assert_eq!(
                    value(outcome, "Court order").as_deref(),
                    Some("Continued for further briefing")
                );
                assert!(value(outcome, "Obtain a ruling").is_some());
                assert!(value(outcome, "Next date stated in court").is_some());
                assert!(section(&page, "After").prompt.is_none());
                assert!(page.forms.is_none());

                let board = s
                    .board(
                        s.lawyer,
                        Role::Lawyer,
                        Filter {
                            from: Some((start + TimeDelta::days(29)).date_naive()),
                            through: Some((start + TimeDelta::days(31)).date_naive()),
                            ..Filter::default()
                        },
                    )
                    .await;
                assert!(
                    board
                        .rows
                        .iter()
                        .any(|row| row.proposal_id.is_some() && row.unverified),
                    "{:?}",
                    board.rows
                );
            })
            .await;
        }

        #[tokio::test]
        async fn clients_and_clerks_see_narrower_pages_and_outsiders_none() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let start = Utc::now() + TimeDelta::days(2);
                let shared = s.hearing("Shared hearing", start, Some(1)).await;
                let internal = s.hearing("Internal hearing", start, None).await;
                let client = person(Some(s.project.id), "Synthetic Client", Role::Client).await;

                let page = s.page(client, ViewerRole::Client, shared.id).await.unwrap();
                assert_eq!(page.heading, "Court date");
                assert_eq!(page.back, format!("/app/projects/{}", s.project.code));
                assert!(page.forms.is_none());
                let titles: Vec<_> = page.sections.iter().map(|s| s.title.as_str()).collect();
                assert_eq!(
                    titles,
                    ["When and where", "What to bring and how to attend"]
                );
                assert!(s
                    .page(client, ViewerRole::Client, internal.id)
                    .await
                    .is_none());
                let elsewhere = Viewer {
                    brand: "another-brand".into(),
                    ..s.viewer(client, ViewerRole::Client)
                };
                assert!(show(&s.state, elsewhere, shared.id)
                    .await
                    .unwrap()
                    .is_none());

                let outsider = person(None, "Synthetic Outsider", Role::Lawyer).await;
                assert!(s
                    .page(outsider, ViewerRole::Lawyer, shared.id)
                    .await
                    .is_none());
                assert!(s
                    .page(s.lawyer, ViewerRole::Lawyer, Uuid::now_v7())
                    .await
                    .is_none());

                let clerk = person(Some(s.project.id), "Synthetic Clerk", Role::Clerk).await;
                assert!(s.page(clerk, ViewerRole::Clerk, shared.id).await.is_none());
            })
            .await;
        }

        #[tokio::test]
        async fn the_board_refuses_non_lawyers_and_names_unreadable_calendars() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let start = Utc::now() + TimeDelta::days(2);
                s.hearing("Calendar hearing", start, None).await;
                let error = load(
                    &s.state,
                    Some(s.lawyer),
                    Role::Client,
                    &s.brand,
                    Filter::default(),
                    Utc::now(),
                )
                .await
                .unwrap_err();
                assert!(matches!(error, ApiError::Forbidden));

                let empty = s
                    .board(
                        s.lawyer,
                        Role::Lawyer,
                        Filter {
                            from: Some(NaiveDate::from_ymd_opt(2030, 1, 10).unwrap()),
                            through: Some(NaiveDate::from_ymd_opt(2030, 1, 1).unwrap()),
                            ..Filter::default()
                        },
                    )
                    .await;
                assert!(empty.rows.is_empty());

                store::projects::set_calendar_id(
                    &s.state.application_store,
                    s.project.id,
                    "synthetic-calendar@example.com",
                )
                .await
                .unwrap();
                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert_eq!(board.unreadable_calendars, vec![s.project.code.clone()]);
                assert_eq!(board.rows.len(), 1);
            })
            .await;
        }

        /// One calendar client serves the whole Firm, and the board says when it last ran.
        #[tokio::test]
        async fn one_sync_reads_every_matter_calendar_and_dates_the_board() {
            use cloud::calendar::CalendarService;

            store::test_support::with_postgres(async {
                let mut s = scene().await;
                let integrations =
                    std::sync::Arc::new(crate::integrations::FakeIntegrations::new());
                let app = crate::test_support::app_state(s.state.application_store.clone()).await;
                s.state = with_providers(app, Some(integrations.clone()));
                let db = &s.state.application_store;
                let mut projects = vec![s.project.clone()];
                for name in ["Second matter", "Third matter"] {
                    let project =
                        store::test_support::seed_project_on_firm(db, s.project.firm_id, name)
                            .await;
                    store::participation::add_participant(
                        db,
                        &store::participation::AddParticipantCommand {
                            project_id: project.id,
                            person_id: s.lawyer,
                            dri: store::participation::DriRequest::Unchanged,
                            actor: store::participation::DriActor::System,
                        },
                    )
                    .await
                    .unwrap();
                    projects.push(project);
                }
                for project in &projects {
                    let calendar = integrations
                        .calendar
                        .create_calendar(&project.code, "America/Los_Angeles")
                        .await
                        .unwrap();
                    store::projects::set_calendar_id(db, project.id, &calendar.id)
                        .await
                        .unwrap();
                }
                let before = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert_eq!(before.unreadable_calendars.len(), 3);
                assert_eq!(before.calendars_synced_at, None);
                s.sync_calendars().await;
                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert!(board.unreadable_calendars.is_empty());
                assert!(board.calendars_synced_at.is_some());
                assert_eq!(integrations.calendar_calls(), 1);

                sqlx::query(
                    "UPDATE project_calendar_snapshot SET synced_at = synced_at - interval '3 hours'",
                )
                .execute(s.pg.pool())
                .await
                .unwrap();
                let stale = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert_eq!(stale.unreadable_calendars.len(), 3);
                assert!(stale.calendars_synced_at < board.calendars_synced_at);
            })
            .await;
        }

        fn console_page() -> rules::pages::PageEntry {
            let lens = |sections: &[&str]| sections.iter().map(|&name| name.to_owned()).collect();
            rules::pages::PageEntry {
                slug: "trial-prep".into(),
                kind: "hearing_console".into(),
                title: "Trial prep".into(),
                draft: Some("drafts/trial_preparation.md".into()),
                document_revision: None,
                media: Vec::new(),
                lenses: [
                    (
                        "lawyer".to_owned(),
                        lens(&[
                            "case_caption",
                            "key_dates_strip",
                            "stage_list",
                            "authority_table",
                            "boundary_note",
                            "provenance_statement",
                        ]),
                    ),
                    (
                        "client".to_owned(),
                        lens(&[
                            "case_caption",
                            "key_dates_strip",
                            "boundary_note",
                            "provenance_statement",
                        ]),
                    ),
                ]
                .into(),
            }
        }

        #[tokio::test]
        async fn the_board_adds_calendar_only_court_events_and_a_console_link() {
            use cloud::calendar::{CalendarEvent, CalendarService, EventTiming};

            store::test_support::with_postgres(async {
                let mut s = scene().await;
                let integrations = crate::integrations::FakeIntegrations::new();
                let calendar = integrations.calendar.clone();
                let app = crate::test_support::app_state(s.state.application_store.clone()).await;
                s.state = with_providers(app, Some(std::sync::Arc::new(integrations)));
                let db = &s.state.application_store;
                let project_calendar = calendar
                    .create_calendar(&s.project.code, "America/Los_Angeles")
                    .await
                    .unwrap();
                store::projects::set_calendar_id(db, s.project.id, &project_calendar.id)
                    .await
                    .unwrap();
                let start = Utc::now() + TimeDelta::days(4);
                let recorded = s.hearing("Recorded hearing", start, None).await;
                let event = CalendarEvent {
                    summary: "Evidentiary hearing".into(),
                    description: None,
                    location: None,
                    color_id: None,
                    start: start.fixed_offset(),
                    timing: EventTiming::Hearing(90),
                    sequence: 0,
                    cancelled: false,
                    reminder_minutes: Vec::new(),
                    private_properties: std::collections::BTreeMap::new(),
                };
                let mut mirror = event.clone();
                mirror.summary = "Recorded hearing".into();
                mirror.private_properties.insert(
                    store::deadline_calendar::DEADLINE_ID_KEY.into(),
                    recorded.id.to_string(),
                );
                let filing = CalendarEvent {
                    summary: "Draft the hearing brief".into(),
                    ..event.clone()
                };
                // An event whose recorded deadline is gone is listed for what it is.
                let mut stray = event.clone();
                stray.summary = "Status hearing".into();
                stray.private_properties.insert(
                    store::deadline_calendar::DEADLINE_ID_KEY.into(),
                    Uuid::now_v7().to_string(),
                );
                let linked = event.clone();
                for (id, event) in [
                    ("stray", stray),
                    ("court", event),
                    ("mirror", mirror),
                    ("filing", filing),
                    ("linked", linked),
                ] {
                    calendar.put_event(&project_calendar.id, id, event);
                }
                // A lawyer's own event linked to the recorded hearing is that hearing.
                store::calendar_links::record(
                    &s.pg,
                    s.project.id,
                    &project_calendar.id,
                    "linked",
                    LinkedItem::Deadline(recorded.id),
                )
                .await
                .unwrap();
                s.sync_calendars().await;

                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert!(board.unreadable_calendars.is_empty());
                assert_eq!(board.rows.len(), 3, "{:?}", board.rows);
                assert!(board.rows.iter().any(|row| row.title == "Status hearing"));
                let unrecorded = board
                    .rows
                    .iter()
                    .find(|row| row.deadline_id.is_none() && row.title != "Status hearing")
                    .unwrap();
                assert_eq!(unrecorded.title, "Evidentiary hearing");
                assert_eq!(unrecorded.duration_minutes, Some(90));

                let mut undrafted = console_page();
                undrafted.draft = None;
                store::matter_pages::replace_for_project(db, s.project.id, &[undrafted])
                    .await
                    .unwrap();
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, recorded.id)
                    .await
                    .unwrap();
                let console = section(&page, "Bring and say")
                    .facts
                    .iter()
                    .find(|fact| fact.label == "Hearing console")
                    .unwrap();
                assert_eq!(
                    console.href.as_deref(),
                    Some(format!("/app/projects/{}/trial-prep", s.project.code).as_str())
                );
            })
            .await;
        }

        #[tokio::test]
        async fn a_started_hearing_without_a_report_invites_the_report() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let hearing = s
                    .hearing("Started hearing", Utc::now() - TimeDelta::hours(1), None)
                    .await;
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                assert_eq!(
                    section(&page, "Objectives").prompt.as_deref(),
                    Some("Add up to three outcomes to pursue.")
                );
                let forms = page.forms.unwrap();
                assert!(forms.can_report);
                assert!(!forms.can_edit_objectives);
                assert!(forms.coverage.is_none());
            })
            .await;
        }

        #[tokio::test]
        async fn the_board_route_refuses_ci_sessions_and_non_lawyers() {
            store::test_support::with_postgres(async {
                let state =
                    api_state(store::application_store::ApplicationStore::uninitialized()).await;
                let mut ci = crate::SessionData::fresh("ci@example.com", Role::Lawyer);
                ci.source = crate::session::SessionSource::Ci;
                let clerk = crate::SessionData::fresh("clerk@example.com", Role::Clerk);
                for session in [ci, clerk] {
                    let refused = get(
                        State(state.clone()),
                        LawyerSession(session),
                        Query(Filter::default()),
                    )
                    .await;
                    assert!(matches!(refused, Err(ApiError::Forbidden)));
                }
            })
            .await;
        }

        #[tokio::test]
        async fn the_reader_serves_the_board_and_page_through_the_same_reads() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let hearing = s
                    .hearing("Read hearing", Utc::now() + TimeDelta::days(2), None)
                    .await;
                let reader = reader(s.state.clone());
                let board =
                    (reader.board)(s.viewer(s.lawyer, ViewerRole::Lawyer), Filter::default())
                        .await
                        .unwrap();
                assert_eq!(board.rows.len(), 1);
                let page = (reader.page)(s.viewer(s.lawyer, ViewerRole::Owner), hearing.id)
                    .await
                    .unwrap();
                assert!(page.is_some());
                let refused =
                    (reader.board)(s.viewer(s.lawyer, ViewerRole::Client), Filter::default())
                        .await
                        .unwrap_err();
                assert_eq!(refused, "The hearing board is unavailable.");
                assert_eq!(store_role(ViewerRole::Admin), Role::Admin);
            })
            .await;
        }

        fn attendance(
            value: model::project_deadlines::HearingAttendance,
        ) -> store::project_deadlines::Hearing {
            Hearing {
                location: Some("Example courtroom".into()),
                attendance: Some(value),
                ..Hearing::default()
            }
        }

        /// A lawyer-reviewed hearing, so its authority is verified evidence.
        async fn reviewed_hearing(
            s: &Scene,
            title: &str,
            start: DateTime<Utc>,
            hearing: Hearing,
            owner: Option<Uuid>,
        ) -> Deadline {
            store::project_deadlines::create_reviewed(
                &s.state.application_store,
                &NewDeadline {
                    project_id: s.project.id,
                    title: Some(title.into()),
                    description: None,
                    due_at: start.to_rfc3339(),
                    due_on: None,
                    hearing: Some(hearing),
                    effort_minutes: None,
                    filing: None,
                    authority_kind: "court_setting".into(),
                    authority: "Synthetic court setting".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: owner,
                    calendar_role: "hearing".into(),
                    category: Some("hearing".into()),
                    internal_lead_days: Some(3),
                    client_lead_days: Some(1),
                    replay_key: None,
                },
                Some(s.lawyer),
                true,
            )
            .await
            .unwrap()
        }

        fn fact_source(section: &webapp::hearing_coverage::Section, label: &str) -> Option<String> {
            section
                .facts
                .iter()
                .find(|fact| fact.label == label)
                .and_then(|fact| fact.source.clone())
        }

        /// A page states how far a remote appearance got, who accepted
        /// coverage, and which authority set the hearing.
        #[tokio::test]
        async fn a_reviewed_hearing_names_its_authority_mode_and_accepted_coverage() {
            use model::project_deadlines::{HearingAttendance, HearingMode};
            store::test_support::with_postgres(async {
                let s = scene().await;
                let now = Utc::now();
                let start = now + TimeDelta::days(3);
                let requested = reviewed_hearing(
                    &s,
                    "Requested hearing",
                    start,
                    attendance(HearingAttendance {
                        remote_requested_at: Some(now.fixed_offset()),
                        ..HearingAttendance::default()
                    }),
                    Some(s.lawyer),
                )
                .await;
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, requested.id)
                    .await
                    .unwrap();
                let when = section(&page, "When and where");
                assert!(when
                    .facts
                    .iter()
                    .any(|fact| fact.value.as_deref() == Some("Requested, not approved")));
                assert!(when
                    .facts
                    .iter()
                    .any(|fact| fact.source.as_deref() == Some("Synthetic court setting")));

                let offer = Uuid::now_v7();
                for (actor, action) in [
                    (
                        s.lawyer,
                        CoverageAction::Offer {
                            offer_id: offer,
                            substitute: s.colleague,
                        },
                    ),
                    (s.colleague, CoverageAction::Accept { offer_id: offer }),
                ] {
                    store::hearing_work::coverage(
                        &s.pg,
                        s.project.id,
                        requested.id,
                        actor,
                        action,
                        now,
                    )
                    .await
                    .unwrap();
                }
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, requested.id)
                    .await
                    .unwrap();
                assert_eq!(
                    value(section(&page, "Who"), "Covering lawyer and acceptance").as_deref(),
                    Some("Synthetic Colleague (Accepted)")
                );

                let in_person = reviewed_hearing(
                    &s,
                    "Unassigned hearing",
                    start,
                    attendance(HearingAttendance {
                        mode: Some(HearingMode::InPerson),
                        in_person_reason: Some("Witness testimony".into()),
                        ..HearingAttendance::default()
                    }),
                    None,
                )
                .await;
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, in_person.id)
                    .await
                    .unwrap();
                assert_eq!(value(section(&page, "Who"), "Responsible lawyer"), None);
                assert!(section(&page, "When and where")
                    .facts
                    .iter()
                    .any(|fact| fact.value.as_deref() == Some("In person")));
            })
            .await;
        }

        /// The client's page carries the brief's packing note and nothing
        /// internal; the brief's own paper is a link to the Project document.
        #[tokio::test]
        async fn the_client_page_says_what_to_bring_from_the_current_brief() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let now = Utc::now();
                let hearing = s
                    .hearing("Shared hearing", now + TimeDelta::days(2), Some(1))
                    .await;
                let source = s.asset("notice.pdf", None).await;
                let first = s.asset("reply.pdf", Some("Pretrial/File-Ready")).await;
                let current = s.asset("reply-current.pdf", None).await;
                sqlx::query("UPDATE asset SET slug='reply.pdf' WHERE id=$1")
                    .bind(current)
                    .execute(s.pg.pool())
                    .await
                    .unwrap();
                store::hearing_work::brief(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    revision(&hearing),
                    BriefInput {
                        source_document_id: source,
                        department: None,
                        meeting_id: None,
                        passcode: None,
                        dial_in: None,
                        client_attendance: None,
                        client_confirmed: None,
                        client_phone: None,
                        opposition: None,
                        hearing_scope: None,
                        outside_scope: None,
                        what_to_bring: Some("Photo identification".into()),
                        stipulations: None,
                        paper_ids: vec![first],
                    },
                    now,
                )
                .await
                .unwrap();
                sqlx::query("UPDATE asset SET filename=NULL WHERE id=$1")
                    .bind(source)
                    .execute(s.pg.pool())
                    .await
                    .unwrap();

                let client = person(Some(s.project.id), "Synthetic Client", Role::Client).await;
                let page = s
                    .page(client, ViewerRole::Client, hearing.id)
                    .await
                    .unwrap();
                let bring = section(&page, "What to bring and how to attend");
                assert_eq!(
                    value(bring, "What to bring").as_deref(),
                    Some("Photo identification")
                );

                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                let say = section(&page, "Bring and say");
                assert_eq!(value(say, "Brief source").as_deref(), Some("Open document"));
                // A superseded revision in File-Ready is not a filed paper.
                assert_eq!(value(say, "File-Ready paper or exhibit"), None);
                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                assert_eq!(board.rows[0].papers_ready, Some(false));
            })
            .await;
        }

        /// A supervised Clerk reads the page without objectives, outcomes,
        /// scripts, or forms.
        #[tokio::test]
        async fn a_supervised_clerk_reads_the_hearing_without_the_lawyers_work() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let db = &s.state.application_store;
                let now = Utc::now();
                let hearing = s
                    .hearing("Clerked hearing", now + TimeDelta::days(2), None)
                    .await;
                store::hearing_work::objectives(
                    &s.pg,
                    s.project.id,
                    hearing.id,
                    s.lawyer,
                    vec!["Defeat the motion".into()],
                    now,
                    false,
                )
                .await
                .unwrap();
                let clerk = person(Some(s.project.id), "Synthetic Clerk", Role::Clerk).await;
                store::projects::designate_dri(
                    db,
                    s.project.id,
                    s.lawyer,
                    store::projects::DriSide::Lawyer,
                )
                .await
                .unwrap();
                assert_eq!(
                    store::access::matter_viewer(db, Some(clerk), Role::Clerk, s.project.id)
                        .await
                        .unwrap(),
                    Some(store::access::MatterViewer::Clerk)
                );
                let page = s.page(clerk, ViewerRole::Clerk, hearing.id).await.unwrap();
                assert!(page.forms.is_none());
                assert!(page.sections.iter().all(|s| s.title != "Objectives"));
                assert_eq!(value(section(&page, "Who"), "Client day-of phone"), None);
                assert!(!format!("{page:?}").contains("Defeat the motion"));
            })
            .await;
        }

        /// History merges earlier docket entries with reported outcomes, and
        /// a reported outcome replaces the docket entry it cites.
        #[tokio::test]
        #[allow(clippy::too_many_lines)] // One matter's history across its docket and reports.
        async fn history_lists_only_earlier_appearances_and_prefers_the_reported_outcome() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let db = &s.state.application_store;
                let now = Utc::now();
                let earlier = DateTime::from_timestamp(now.timestamp() - 86_400, 0).unwrap();
                let case = store::cases::open_case(
                    db,
                    &store::cases::NewCase {
                        project_id: s.project.id,
                        caption: "Synthetic v. Example",
                        forum: Some("Example District Court"),
                        jurisdiction: Some("NV"),
                        docket_number: Some("A-00-000001-C"),
                        judge: None,
                        posture: "petitioner",
                    },
                )
                .await
                .unwrap();
                let minutes = s.asset("minutes.pdf", None).await;
                for (kind, title, at, evidence) in [
                    (
                        store::cases::EntryKind::Hearing,
                        "Docketed hearing",
                        earlier,
                        Some(minutes),
                    ),
                    (
                        store::cases::EntryKind::Hearing,
                        "Unnumbered conference",
                        earlier - TimeDelta::days(5),
                        None,
                    ),
                    (
                        store::cases::EntryKind::Hearing,
                        "Later hearing",
                        now + TimeDelta::days(20),
                        None,
                    ),
                ] {
                    store::cases::record_entry(
                        db,
                        &store::cases::NewDocketEntry {
                            case_id: case.id,
                            entry_number: None,
                            kind,
                            title,
                            party: None,
                            filed_or_served_on: None,
                            scheduled_on: Some(at),
                            supersedes: None,
                            document_asset_id: evidence,
                            notation_id: None,
                        },
                    )
                    .await
                    .unwrap();
                }
                let prior = s.hearing("Earlier hearing", earlier, None).await;
                sqlx::query("UPDATE project_deadlines SET source_document_id=$2 WHERE id=$1")
                    .bind(prior.id)
                    .bind(minutes)
                    .execute(s.pg.pool())
                    .await
                    .unwrap();
                let report = |mode| ReportInput {
                    mode,
                    appearances: "Counsel appeared".into(),
                    results: Vec::new(),
                    order: "Taken under submission".into(),
                    next_at: None,
                };
                let zone = chrono_tz::America::Los_Angeles;
                store::hearing_work::report(
                    &s.pg,
                    s.project.id,
                    prior.id,
                    s.lawyer,
                    report(model::project_deadlines::HearingMode::Remote),
                    zone,
                    now,
                    false,
                )
                .await
                .unwrap();
                let current = s
                    .hearing("Current hearing", now + TimeDelta::days(2), None)
                    .await;
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, current.id)
                    .await
                    .unwrap();
                let history = section(&page, "History");
                let shown: Vec<_> = history
                    .facts
                    .iter()
                    .filter_map(|fact| fact.value.as_deref())
                    .collect();
                assert_eq!(shown, ["Taken under submission", "Unnumbered conference"]);
                assert!(history
                    .facts
                    .iter()
                    .any(|fact| fact.source.as_deref() == Some("Docket entry")));

                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, prior.id)
                    .await
                    .unwrap();
                assert_eq!(
                    value(section(&page, "After"), "Mode").as_deref(),
                    Some("Remote")
                );
            })
            .await;
        }

        fn proposal(
            title: &str,
            role: Option<model::project_deadlines::CalendarRole>,
            category: model::project_deadlines::Category,
        ) -> model::deadline_proposals::Draft {
            model::deadline_proposals::Draft {
                kind: model::deadline_proposals::Kind::SignedOrder,
                title: title.into(),
                timezone: chrono_tz::America::Los_Angeles,
                due_on: None,
                due_at: None,
                cutoff: None,
                category: Some(category),
                calendar_role: role,
                hearing: None,
                calculation: None,
                invitation_uid: None,
                internal_target_id: None,
                evidence: Vec::new(),
            }
        }

        /// The board lists proposed timed hearings as unverified, and leaves
        /// out filing dates and hearings with no time.
        #[tokio::test]
        async fn the_board_lists_only_timed_hearing_proposals_and_recorded_hearings() {
            use model::project_deadlines::{CalendarRole, Category};
            store::test_support::with_postgres(async {
                let s = scene().await;
                let now = Utc::now();
                let start = now + TimeDelta::days(4);
                let day = start.date_naive();
                let mut timed = proposal(
                    "Proposed hearing",
                    Some(CalendarRole::Hearing),
                    Category::Hearing,
                );
                timed.due_at = Some(start.fixed_offset());
                timed.invitation_uid = Some("synthetic-invitation@example.test".into());
                let mut repeated = timed.clone();
                repeated.title = "Repeated hearing".into();
                let mut untimed = proposal(
                    "Untimed hearing",
                    Some(CalendarRole::Hearing),
                    Category::Hearing,
                );
                untimed.due_on = Some(day);
                let mut filing = proposal("Proposed filing", None, Category::Court);
                filing.due_on = Some(day);
                for draft in [&timed, &repeated, &untimed, &filing] {
                    store::deadline_proposals::stage(
                        &s.pg,
                        s.project.id,
                        Uuid::now_v7(),
                        None,
                        draft,
                    )
                    .await
                    .unwrap();
                }
                let recorded = s.hearing("Recorded hearing", start, None).await;
                store::hearing_work::objectives(
                    &s.pg,
                    s.project.id,
                    recorded.id,
                    s.lawyer,
                    vec!["Obtain a ruling".into()],
                    now,
                    false,
                )
                .await
                .unwrap();
                let task = store::project_deadlines::create(
                    &s.state.application_store,
                    &NewDeadline {
                        project_id: s.project.id,
                        title: Some("Internal draft".into()),
                        description: None,
                        due_at: start.to_rfc3339(),
                        due_on: None,
                        hearing: None,
                        effort_minutes: None,
                        filing: None,
                        authority_kind: "internal".into(),
                        authority: "Review".into(),
                        source: "lawyer".into(),
                        source_document_id: None,
                        owner_person_id: Some(s.lawyer),
                        calendar_role: "firm".into(),
                        category: None,
                        internal_lead_days: None,
                        client_lead_days: None,
                        replay_key: None,
                    },
                )
                .await
                .unwrap();
                let board = s.board(s.lawyer, Role::Lawyer, Filter::default()).await;
                let mut titles: Vec<_> = board.rows.iter().map(|row| row.title.as_str()).collect();
                titles.sort_unstable();
                assert_eq!(
                    titles,
                    ["Proposed hearing", "Recorded hearing", "Repeated hearing"]
                );
                let row = board
                    .rows
                    .iter()
                    .find(|row| row.deadline_id == Some(recorded.id))
                    .unwrap();
                assert!(row.objectives_written);
                assert_eq!(row.client_confirmed, None);
                assert!(s
                    .page(s.lawyer, ViewerRole::Lawyer, task.id)
                    .await
                    .is_none());
            })
            .await;
        }

        /// The hearing console brings the trial preparation's stages and each
        /// argument exchange onto the page with the authority it cites.
        #[tokio::test]
        async fn a_console_page_brings_the_trial_preparation_and_its_authority() {
            const PREPARATION: &str = "| Question | Asked by | Difficulty |\n| --- | --- | --- |\n\
                | Why now? | Judge | High |\n\n```argument_exchange\n- title: Standing\n  \
                point: {text: 'Our point text', authority: 'Rule A'}\n  \
                response: {text: 'Their response text', authority: 'Rule B'}\n  \
                reply: {text: 'Our reply text', authority: 'Rule C'}\n```\n";
            store::test_support::with_postgres(async {
                let s = scene().await;
                let db = &s.state.application_store;
                let body = store::assets::ingest_content(
                    db,
                    &s.state.storage,
                    PREPARATION.as_bytes(),
                    "text/markdown",
                )
                .await
                .unwrap();
                let template = store::templates::save_version(
                    db,
                    None,
                    "trial_preparation",
                    store::templates::Version {
                        title: "Trial preparation".into(),
                        respondent_type: "person".into(),
                        asset_id: Some(body),
                        form_code: None,
                        kind: Some("trial_prep".into()),
                        source_commit_sha: None,
                    },
                )
                .await
                .unwrap()
                .into_model();
                store::notations::create(
                    db,
                    &store::notations::NewNotation::new(
                        template.id,
                        s.lawyer,
                        s.project.id,
                        "BEGIN",
                    ),
                )
                .await
                .unwrap();
                store::matter_pages::replace_for_project(db, s.project.id, &[console_page()])
                    .await
                    .unwrap();
                let hearing = s
                    .hearing("Trial", Utc::now() + TimeDelta::days(2), None)
                    .await;
                let page = s
                    .page(s.lawyer, ViewerRole::Lawyer, hearing.id)
                    .await
                    .unwrap();
                let say = section(&page, "Bring and say");
                assert!(say.facts.iter().any(|fact| {
                    fact.source.as_deref() == Some("Trial preparation Notation")
                        && fact.label.contains("Why now?")
                }));
                for (label, text, authority) in [
                    ("Standing · Our point", "Our point text", "Rule A"),
                    (
                        "Standing · Expected response",
                        "Their response text",
                        "Rule B",
                    ),
                    ("Standing · Our reply", "Our reply text", "Rule C"),
                ] {
                    assert_eq!(value(say, label).as_deref(), Some(text));
                    assert_eq!(fact_source(say, label).as_deref(), Some(authority));
                }
            })
            .await;
        }

        /// A read that fails refuses the page and the board with one sentence
        /// and no stored detail.
        #[tokio::test]
        async fn an_unreadable_store_refuses_the_page_without_detail() {
            store::test_support::with_postgres(async {
                let s = scene().await;
                let hearing = s
                    .hearing("Guarded hearing", Utc::now() + TimeDelta::days(2), None)
                    .await;
                let reader = reader(s.state.clone());
                store::test_support::hide_table(&s.pg, "project_deadlines").await;
                let page = (reader.page)(s.viewer(s.lawyer, ViewerRole::Lawyer), hearing.id).await;
                assert_eq!(page.unwrap_err(), "The court date page is unavailable.");
                store::test_support::restore_table(&s.pg, "project_deadlines").await;
                let page = (reader.page)(s.viewer(s.lawyer, ViewerRole::Lawyer), hearing.id).await;
                assert!(page.unwrap().is_some());

                // A matter purged while its page is read shows nothing.
                let purge = format!(
                    "BEGIN; SET LOCAL session_replication_role=replica; \
                     DELETE FROM project WHERE id='{}'; COMMIT",
                    s.project.id
                );
                let gone = store::faulty_postgres::refused_after_interleaving(
                    &s.pg,
                    "SELECT * FROM project WHERE id=$1",
                    &purge,
                    &mut |db, _| {
                        let mut state = s.state.clone();
                        state.application_store = db;
                        let viewer = s.viewer(s.lawyer, ViewerRole::Lawyer);
                        Box::pin(async move {
                            show(&state, viewer, hearing.id).await.unwrap().is_none()
                        })
                    },
                )
                .await;
                assert!(gone);
            })
            .await;
        }
    }
}
