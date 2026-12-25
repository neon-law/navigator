//! Read the responsible attorney's free hours and project a Deadline work plan.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use cloud::calendar::{CalendarEvent, CalendarService, EventTiming};
use model::deadline_schedule::{allocate, working_hours, Window, Work, WorkSchedule};
use model::project_deadlines::Clocks;
use store::application_store::ApplicationStore;
use store::deadline_clocks::DeadlineClocks;
use uuid::Uuid;

use crate::integrations::IntegrationProviders;

const MARKER: &str = "navigator_deadline_work";
const VERSION: &str = "v1";
const KEY: &str = "deadline_work_interval";
const BODY: &str = "deadline_work_body";

#[derive(serde::Serialize)]
pub(crate) struct Plan {
    pub schedule: WorkSchedule,
    pub busy: Vec<Window>,
    pub working_hours: Vec<Window>,
    pub booked: bool,
    /// Each planned Deadline with its Project code and zone, for the focus block's text.
    #[serde(skip)]
    deadlines: BTreeMap<Uuid, FocusDeadline>,
}

type PlanResult<T> = Result<T, String>;

pub(crate) async fn plan(
    db: &ApplicationStore,
    providers: &dyn IntegrationProviders,
    person: Uuid,
    zone: Tz,
    now: DateTime<Utc>,
) -> PlanResult<Plan> {
    let pg = store::attorney_calendars::postgres()
        .await
        .map_err(|e| e.to_string())?;
    let finish = now + TimeDelta::days(30);
    let start = zone
        .from_local_datetime(
            &now.with_timezone(&zone)
                .date_naive()
                .and_time(NaiveTime::MIN),
        )
        .earliest()
        .map_or(now, |time| time.to_utc());
    let horizon = Window { start, end: finish };
    let mut calendars_to_read = store::attorney_calendars::listed(&pg, &[person])
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|row| row.calendar_id)
        .collect::<BTreeSet<_>>();
    if calendars_to_read.is_empty() {
        return Err("record the attorney's calendar for Deadline scheduling".into());
    }
    let inputs = project_schedule_inputs(db, providers, &pg, person, now, finish).await?;
    calendars_to_read.extend(inputs.calendars);
    let person = store::persons::find_by_id(db, person)
        .await
        .map_err(|e| e.to_string())?
        .filter(|person| person.email_confirmed)
        .ok_or_else(|| "the attorney's mailbox is unverified".to_string())?;
    let ids: Vec<_> = calendars_to_read.into_iter().collect();
    let provider = providers
        .attorney_calendars()
        .await
        .map_err(|e| e.to_string())?;
    let mut windows = Vec::new();
    for chunk in ids.chunks(50) {
        let report = provider
            .free_busy(
                &person.email,
                chunk,
                start.fixed_offset(),
                finish.fixed_offset(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let returned = report
            .iter()
            .map(|calendar| calendar.calendar_id.as_str())
            .collect::<BTreeSet<_>>();
        if report.len() != chunk.len()
            || chunk.iter().any(|id| !returned.contains(id.as_str()))
            || report.iter().any(|calendar| calendar.gap.is_some())
        {
            return Err("an attorney or Project Calendar could not report availability".into());
        }
        windows.extend(report);
    }
    let mut busy: Vec<_> = windows
        .into_iter()
        .flat_map(|calendar| calendar.busy)
        .map(|block| Window {
            start: block.start.to_utc(),
            end: block.end.to_utc(),
        })
        .collect();
    busy.extend(inputs.busy);
    let working_hours = working_hours(zone, horizon, inputs.close);
    let schedule = allocate(inputs.work, &working_hours, &busy);
    Ok(Plan {
        schedule,
        busy,
        working_hours,
        booked: false,
        deadlines: inputs.deadlines,
    })
}

struct ProjectInputs {
    calendars: BTreeSet<String>,
    busy: Vec<Window>,
    work: Vec<Work>,
    close: NaiveTime,
    deadlines: BTreeMap<Uuid, FocusDeadline>,
}

/// A Deadline with its Project code and governing zone.
type FocusDeadline = (String, Tz, store::project_deadlines::Deadline);

/// The zone a focus block writes its Deadline's times in.
async fn deadline_zone(
    db: &ApplicationStore,
    row: &store::project_deadlines::Deadline,
) -> PlanResult<Tz> {
    if let Some(day) = &row.due_on {
        return Ok(day.timezone);
    }
    let project = store::projects::find_by_id(db, row.project_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "a Deadline's Project is missing".to_string())?;
    let calendar = store::projects::calendar_timezone(db, &project)
        .await
        .map_err(|e| e.to_string())?;
    let clocks =
        DeadlineClocks::for_project(db, &project, calendar, std::slice::from_ref(row)).await?;
    Ok(clocks.zone(row))
}

async fn project_schedule_inputs(
    db: &ApplicationStore,
    providers: &dyn IntegrationProviders,
    pg: &store::postgres::PostgresDb,
    person: Uuid,
    now: DateTime<Utc>,
    finish: DateTime<Utc>,
) -> PlanResult<ProjectInputs> {
    let memberships = store::firms::memberships_for_person(db, person)
        .await
        .map_err(|e| e.to_string())?;
    let firms: Vec<_> = memberships
        .iter()
        .map(|membership| membership.firm_id)
        .collect();
    let calendars = store::project_calendar::shared_freebusy_calendars(pg, &firms, &[person])
        .await
        .map_err(|e| e.to_string())?;
    let mut calendars_to_read = BTreeSet::new();
    let mut work = Vec::new();
    let mut project_busy = Vec::new();
    let mut close = None;
    let mut deadlines = BTreeMap::new();
    for (firm, projects) in calendars {
        let policy = store::project_deadlines::scheduling_policy(Some(firm))
            .await
            .map_err(|e| e.to_string())?;
        close = Some(
            close.map_or(policy.end_of_business(), |time: chrono::NaiveTime| {
                time.min(policy.end_of_business())
            }),
        );
        let first = projects
            .first()
            .expect("invariant: the store groups each Firm from its Projects' rows");
        let reader = providers
            .calendar(db, first.project_id)
            .await
            .map_err(|e| e.to_string())?;
        let verified = reader
            .owned_calendar_codes()
            .await
            .map_err(|e| e.to_string())?;
        for project in &projects {
            let id = project
                .calendar_id
                .as_ref()
                .filter(|id| verified.get(*id) == Some(&project.code))
                .ok_or_else(|| "a Project Calendar is unavailable".to_string())?;
            calendars_to_read.insert(id.clone());
        }
        let ids: Vec<_> = projects.iter().map(|project| project.project_id).collect();
        for row in store::project_deadlines::open_for_projects(&ids)
            .await
            .map_err(|e| e.to_string())?
        {
            if let Some((start, end)) = row.buffered_window(policy) {
                project_busy.push(Window {
                    start: start.to_utc(),
                    end: end.to_utc(),
                });
            }
            if row.owner_person_id == Some(person) {
                if let Some(task) = row
                    .work(policy, now)
                    .filter(|task| task.window.end <= finish)
                {
                    work.push(task);
                    let project = projects
                        .iter()
                        .find(|project| project.project_id == row.project_id)
                        .expect("invariant: the store reads Deadlines of these Projects only");
                    let zone = deadline_zone(db, &row).await?;
                    deadlines.insert(row.id, (project.code.clone(), zone, row.clone()));
                }
            }
        }
    }
    let close =
        close.ok_or_else(|| "enable Firm Google Calendar for Deadline scheduling".to_string())?;
    Ok(ProjectInputs {
        calendars: calendars_to_read,
        busy: project_busy,
        work,
        close,
        deadlines,
    })
}

type BookingWriter = futures::future::BoxFuture<'static, PlanResult<Arc<dyn CalendarService>>>;

/// The attorney's own Google Calendar, once `target` is proven private to them.
fn google_booking(attorney: String, target: String) -> BookingWriter {
    Box::pin(async move {
        let writer = cloud::calendar::GoogleCalendar::for_owner(&attorney)
            .await
            .map_err(|e| e.to_string())?;
        let private = writer.verify_booking_calendar(&target).await;
        private_writer(writer, private)
    })
}

/// `writer`, only where its booking calendar read back as private to the attorney.
fn private_writer(
    writer: cloud::calendar::GoogleCalendar,
    private: Result<(), cloud::CalendarError>,
) -> PlanResult<Arc<dyn CalendarService>> {
    private.map_err(|e| e.to_string())?;
    Ok(Arc::new(writer))
}

/// Reconcile the private booking calendar against a complete availability read.
pub(crate) async fn sync(
    db: &ApplicationStore,
    providers: &dyn IntegrationProviders,
    person: Uuid,
    zone: Tz,
    base_url: Option<&str>,
) -> PlanResult<Plan> {
    sync_through(db, providers, person, zone, base_url, google_booking).await
}

async fn sync_through(
    db: &ApplicationStore,
    providers: &dyn IntegrationProviders,
    person: Uuid,
    zone: Tz,
    base_url: Option<&str>,
    booking: fn(String, String) -> BookingWriter,
) -> PlanResult<Plan> {
    let _guard = crate::integrations_api::calendar_lock(person)
        .await
        .map_err(|()| "the attorney's scheduling lock is unavailable".to_string())?;
    let pg = store::attorney_calendars::postgres()
        .await
        .map_err(|e| e.to_string())?;
    let mut plan = plan(db, providers, person, zone, Utc::now()).await?;
    let Some(target) = store::attorney_calendars::booking_calendar(&pg, person)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(plan);
    };
    let attorney = store::persons::find_by_id(db, person)
        .await
        .map_err(|e| e.to_string())?
        .filter(|person| person.email_confirmed)
        .ok_or_else(|| "the attorney's mailbox is unverified".to_string())?;
    let writer = booking(attorney.email, target.clone()).await?;
    reconcile_work_blocks(writer.as_ref(), &target, &plan, base_url).await?;
    plan.booked = true;
    Ok(plan)
}

// A separately booked work block stays outside automatic plan reconciliation.
const SELECTED_WORK: &str = "navigator_selected_deadline_work";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkBlockRequest {
    start: DateTime<chrono::FixedOffset>,
    timezone: Tz,
    minutes: i64,
    #[serde(default)]
    dry_run: bool,
}

pub(crate) async fn selected_work_block(
    state: &crate::api::ApiState,
    person: Uuid,
    project_id: Uuid,
    deadline_id: Uuid,
    input: WorkBlockRequest,
) -> Result<serde_json::Value, crate::api::ApiError> {
    selected_work_block_through(
        state,
        person,
        project_id,
        deadline_id,
        input,
        google_booking,
    )
    .await
}

async fn selected_work_block_through(
    state: &crate::api::ApiState,
    person: Uuid,
    project_id: Uuid,
    deadline_id: Uuid,
    input: WorkBlockRequest,
    booking: fn(String, String) -> BookingWriter,
) -> Result<serde_json::Value, crate::api::ApiError> {
    use crate::api::ApiError;

    let db = &state.application_store;
    let _guard = crate::integrations_api::calendar_lock(person)
        .await
        .map_err(|()| ApiError::Db("the attorney's scheduling lock is unavailable".into()))?;
    let project = store::projects::find_by_id(db, project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .filter(|project| project.status == "open")
        .ok_or(ApiError::NotFound)?;
    let deadline = store::project_deadlines::find(db, project_id, deadline_id)
        .await
        .map_err(crate::deadlines_api::map_deadline)?
        .filter(|deadline| deadline.status == "open" && deadline.owner_person_id == Some(person))
        .ok_or(ApiError::NotFound)?;
    let (event, end) = selected_work_event(
        &deadline,
        &project.code,
        input.timezone,
        input.start,
        input.minutes,
        state.canonical_base_url.as_deref(),
    )
    .map_err(ApiError::DeadlineInvalid)?;
    let target = async {
        let pg = store::attorney_calendars::postgres().await?;
        store::attorney_calendars::booking_calendar(&pg, person).await
    }
    .await
    .map_err(|error| ApiError::Db(error.to_string()))?;
    let Some(target) = target else {
        return Err(ApiError::DeadlineInvalid(
            "register a private booking calendar first".into(),
        ));
    };
    let attorney = store::persons::find_by_id(db, person)
        .await
        .map_err(ApiError::Person)?
        .filter(|attorney| attorney.email_confirmed)
        .ok_or(ApiError::Forbidden)?;
    let writer = booking(attorney.email, target.clone())
        .await
        .map_err(ApiError::DeadlineInvalid)?;
    let readback = inspect_or_save_work_block(writer.as_ref(), &target, &event, input.dry_run)
        .await
        .map_err(ApiError::DeadlineInvalid)?;
    Ok(serde_json::json!({
        "deadline_id": deadline.id,
        "due_at": deadline.due_at,
        "dry_run": input.dry_run,
        "calendar_id": target,
        "event_id": readback.as_ref().map(|row| &row.id),
        "event_url": readback.as_ref().and_then(|row| row.html_link.as_deref()),
        "start": event.start.to_rfc3339(),
        "end": end.to_rfc3339(),
        "summary": event.summary,
    }))
}

fn selected_work_event(
    deadline: &store::project_deadlines::Deadline,
    code: &str,
    zone: Tz,
    start: DateTime<chrono::FixedOffset>,
    minutes: i64,
    base_url: Option<&str>,
) -> PlanResult<(CalendarEvent, DateTime<chrono::FixedOffset>)> {
    let start = start.with_timezone(&zone).fixed_offset();
    let end = TimeDelta::try_minutes(minutes)
        .filter(|duration| *duration > TimeDelta::zero())
        .and_then(|duration| start.checked_add_signed(duration))
        .map(|time| time.with_timezone(&zone).fixed_offset())
        .ok_or_else(|| {
            "work block needs a positive duration within the Calendar range".to_owned()
        })?;
    let summary = focus_summary(code, deadline);
    let description = focus_description(code, zone, deadline, base_url);
    let body = serde_json::json!([start, end, summary, description]);
    let event = CalendarEvent {
        summary,
        description: Some(description),
        location: None,
        color_id: None,
        start,
        timing: EventTiming::BusyUntil(end),
        sequence: 0,
        cancelled: false,
        reminder_minutes: Vec::new(),
        private_properties: BTreeMap::from([
            (SELECTED_WORK.into(), deadline.id.to_string()),
            (
                BODY.into(),
                model::documents::sha256_hex(body.to_string().as_bytes()),
            ),
        ]),
    };
    Ok((event, end))
}

async fn inspect_or_save_work_block(
    writer: &dyn CalendarService,
    target: &str,
    event: &CalendarEvent,
    dry_run: bool,
) -> PlanResult<Option<cloud::calendar::StoredEvent>> {
    let id = format!(
        "focus{}",
        event.private_properties[SELECTED_WORK].replace('-', "")
    );
    inspect_or_save_work_block_through(writer, target, event, dry_run, &id, &|| {
        writer.event(target, &id)
    })
    .await
}

type WorkBlockReader<'a> = dyn Fn() -> futures::future::BoxFuture<
        'a,
        Result<Option<cloud::calendar::StoredEvent>, cloud::CalendarError>,
    > + Sync
    + 'a;

async fn inspect_or_save_work_block_through(
    writer: &dyn CalendarService,
    target: &str,
    event: &CalendarEvent,
    dry_run: bool,
    id: &str,
    read: &WorkBlockReader<'_>,
) -> PlanResult<Option<cloud::calendar::StoredEvent>> {
    let key = &event.private_properties[SELECTED_WORK];
    let existing = read().await.map_err(|error| error.to_string())?;
    let owned = |saved: &cloud::calendar::StoredEvent| {
        saved.id == id
            && saved.private_properties.get(SELECTED_WORK) == Some(key)
            && !saved.has_guests()
            && !saved.is_cancelled()
    };
    if existing.as_ref().is_some_and(|saved| !owned(saved)) {
        return Err(format!("review Calendar event {id} before changing it"));
    }
    if dry_run {
        return Ok(existing);
    }
    let body = event.private_properties.get(BODY);
    let save = match &existing {
        Some(saved) if saved.can_write() && saved.private_properties.get(BODY) == body => {
            Ok(saved.clone())
        }
        Some(saved) if saved.can_write() => writer.patch_event(target, saved, event).await,
        None => writer.insert_named_work_block(target, id, event).await,
        Some(saved) if !saved.has_baseline() && saved.private_properties.get(BODY) == body => {
            writer.insert_named_work_block(target, id, event).await
        }
        Some(_) => return Err(format!("review Calendar event {id} before changing it")),
    };
    save.map_err(|error| format!("Calendar work block {id} could not be confirmed: {error}"))?;
    let readback = match read().await {
        Ok(readback) => readback,
        Err(error) => {
            return Err(format!(
                "Calendar work block {id} could not be read after saving: {error}"
            ));
        }
    };
    let confirmed = readback
        .filter(|saved| {
            owned(saved) && saved.can_write() && saved.private_properties.get(BODY) == body
        })
        .ok_or_else(|| format!("Calendar work block {id} could not be verified after saving"))?;
    Ok(Some(confirmed))
}

async fn reconcile_work_blocks(
    writer: &dyn CalendarService,
    target: &str,
    plan: &Plan,
    base_url: Option<&str>,
) -> PlanResult<()> {
    let stored = writer
        .mirrored_events(target, MARKER, VERSION)
        .await
        .map_err(|e| e.to_string())?;
    settle_work_blocks(writer, target, plan, base_url, &stored).await
}

/// Write `plan` over the focus blocks last read as `stored`. An event changed since that read is refused.
async fn settle_work_blocks(
    writer: &dyn CalendarService,
    target: &str,
    plan: &Plan,
    base_url: Option<&str>,
    stored: &[cloud::calendar::StoredEvent],
) -> PlanResult<()> {
    // Rule 1: a focus block the attorney edited on their own calendar is theirs. Navigator leaves it exactly as it is,
    // never writes over or removes it, and schedules the rest around it.
    let mut keep: BTreeSet<&str> = stored
        .iter()
        .filter(|row| !row.can_write() || !row.private_properties.contains_key(KEY))
        .map(|row| row.id.as_str())
        .collect();
    for (id, blocks) in &plan.schedule.blocks {
        let (code, zone, row) = plan
            .deadlines
            .get(id)
            .ok_or_else(|| "Deadline Project code is missing".to_owned())?;
        let summary = focus_summary(code, row);
        let description = focus_description(code, *zone, row, base_url);
        let body = store::deadline_calendar::body_sha(row, code, base_url, None, *zone);
        for block in blocks {
            let key = format!("{id}/{}/{}", block.start.timestamp(), block.end.timestamp());
            let event = CalendarEvent {
                summary: summary.clone(),
                description: Some(description.clone()),
                location: None,
                color_id: None,
                start: block.start.fixed_offset(),
                timing: EventTiming::BusyUntil(block.end.fixed_offset()),
                sequence: 0,
                cancelled: false,
                reminder_minutes: Vec::new(),
                private_properties: BTreeMap::from([
                    (MARKER.into(), VERSION.into()),
                    (KEY.into(), key.clone()),
                    (BODY.into(), body.clone()),
                ]),
            };
            if let Some(row) = stored
                .iter()
                .find(|row| row.private_properties.get(KEY) == Some(&key))
            {
                if row.can_write() && row.private_properties.get(BODY) != Some(&body) {
                    writer
                        .patch_event(target, row, &event)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                keep.insert(row.id.as_str());
            } else {
                writer
                    .insert_event(target, &event)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    for row in stored {
        if !keep.contains(row.id.as_str()) {
            writer
                .delete_event(target, row)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// A focus block names the Project and what the time is for.
fn focus_summary(code: &str, row: &store::project_deadlines::Deadline) -> String {
    let clocks = Clocks::with_firm(None);
    store::deadline_calendar::event_details(row, code, None, None, clocks, |details| {
        model::projects::calendar_event_title(code, &format!("Focus — {}", details.what()))
    })
}

/// A focus block carries the Deadline's own description.
fn focus_description(
    code: &str,
    zone: Tz,
    row: &store::project_deadlines::Deadline,
    base_url: Option<&str>,
) -> String {
    format!(
        "Focus time reserved for this Deadline.\n{}",
        store::deadline_calendar::event_description(
            row,
            code,
            base_url,
            None,
            Clocks::with_firm(Some(zone))
        )
    )
}

/// Compare buffered appointments with readable Calendar events. The store checks
/// its own Deadline rows again while committing the schedule.
pub(crate) async fn check_appearance(
    state: &crate::api::ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
    starts: &[DateTime<chrono::FixedOffset>],
    duration: u32,
    policy: model::project_deadlines::SchedulingPolicy,
    replacing: bool,
) -> Result<(), crate::api::ApiError> {
    check_appearance_by(state, session, project, starts, replacing, &|start| {
        policy.appearance(start, duration)
    })
    .await
}

/// The span a start holds on the calendar, or `None` when it holds none.
type HeldSpan<'a> = dyn Fn(
        DateTime<chrono::FixedOffset>,
    ) -> Option<(DateTime<chrono::FixedOffset>, DateTime<chrono::FixedOffset>)>
    + Sync
    + 'a;

async fn check_appearance_by(
    state: &crate::api::ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
    starts: &[DateTime<chrono::FixedOffset>],
    replacing: bool,
    window: &HeldSpan<'_>,
) -> Result<(), crate::api::ApiError> {
    use crate::api::ApiError;
    let Some(first) = starts.first() else {
        return Ok(());
    };
    let windows: Vec<_> = starts.iter().copied().filter_map(window).collect();
    let start = windows
        .iter()
        .map(|(from, _)| *from)
        .min()
        .unwrap_or(*first);
    let end = windows
        .iter()
        .map(|(_, until)| *until)
        .max()
        .unwrap_or(*first);
    if end <= start {
        return Ok(());
    }
    let mut conflicts = BTreeSet::new();
    let mut consider = |event: cloud::ProjectCalendarEvent| {
        if crate::attorney_calendars_api::event_bounds(&event).is_some_and(|(from, until)| {
            windows
                .iter()
                .any(|(start, end)| from < *end && until > *start)
        }) {
            conflicts.insert(
                event
                    .summary
                    .unwrap_or_else(|| "Calendar appointment".into()),
            );
        }
    };
    if let Ok(Some(project)) = store::projects::find_by_id(&state.application_store, project).await
    {
        if let (Some(id), Ok(provider)) = (
            project.calendar_id.as_deref(),
            state
                .integration_providers
                .calendar(&state.application_store, project.id)
                .await,
        ) {
            let managed = if replacing {
                provider
                    .mirrored_events(
                        id,
                        store::deadline_calendar::MARKER_KEY,
                        store::deadline_calendar::MARKER_VALUE,
                    )
                    .await
                    .ok()
                    .map(|rows| rows.into_iter().map(|row| row.id).collect::<BTreeSet<_>>())
            } else {
                Some(BTreeSet::new())
            };
            if let (Some(managed), Ok(Some(events))) = (
                managed,
                provider.project_events(&project.code, id, start, end).await,
            ) {
                events
                    .into_iter()
                    .filter(|event| !managed.contains(&event.id))
                    .for_each(&mut consider);
            }
        }
    }
    if let Some(events) =
        crate::attorney_calendars_api::own_events(state, session, start, end).await
    {
        events.into_iter().for_each(consider);
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(ApiError::DeadlineInvalid(format!(
            "appearance overlaps {}",
            conflicts.into_iter().collect::<Vec<_>>().join(", ")
        )))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::api::ApiError;
    use chrono::FixedOffset;
    use cloud::calendar::{CalendarEvent, EventTiming};

    fn zone() -> Tz {
        chrono_tz::America::Los_Angeles
    }

    async fn api_state(
        db: ApplicationStore,
        providers: Arc<dyn IntegrationProviders>,
    ) -> crate::api::ApiState {
        let app = crate::test_support::app_state(db).await;
        crate::api::ApiState {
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
            integration_providers: providers,
            billing_provider: app.billing_provider,
            canonical_base_url: None,
        }
    }

    fn event(summary: &str, start: DateTime<FixedOffset>, timing: EventTiming) -> CalendarEvent {
        CalendarEvent {
            summary: summary.into(),
            description: None,
            location: None,
            color_id: None,
            start,
            timing,
            sequence: 0,
            cancelled: false,
            reminder_minutes: Vec::new(),
            private_properties: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn selected_work_block_previews_then_moves_the_same_private_calendar_event() {
        let writer = cloud::calendar::FakeCalendar::default();
        let target = writer
            .create_calendar("Synthetic booking", "UTC")
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let start = "2031-03-09T00:30:00-08:00"
            .parse::<DateTime<FixedOffset>>()
            .unwrap();
        let due = "2031-03-10T17:00:00Z";
        let deadline: store::project_deadlines::Deadline = serde_json::from_value(serde_json::json!({
            "id": id, "project_id": Uuid::now_v7(), "title": "Synthetic filing", "due_at": due,
            "authority_kind": "internal", "authority": "Review", "calendar_role": "firm", "status": "open",
            "source": "lawyer", "inserted_at": due, "updated_at": due,
        })).unwrap();
        let zone = chrono_tz::America::Los_Angeles;
        let make = |start, minutes| {
            selected_work_event(&deadline, "sample-litigation", zone, start, minutes, None)
                .map(|(event, _)| event)
        };
        assert!(make(start, 0).is_err());
        let original = make(start, 120).unwrap();
        assert_eq!(
            original.timing,
            EventTiming::BusyUntil("2031-03-09T03:30:00-07:00".parse().unwrap())
        );
        assert_eq!(
            original.summary,
            "sample-litigation: Focus — Synthetic filing"
        );
        assert!(
            inspect_or_save_work_block(&writer, &target.id, &original, true)
                .await
                .unwrap()
                .is_none()
        );
        assert!(writer.events(&target.id).is_empty());
        let created = inspect_or_save_work_block(&writer, &target.id, &original, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(created.id, format!("focus{}", id.simple()));
        let repeated = inspect_or_save_work_block(&writer, &target.id, &original, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repeated.updated(), created.updated());
        let moved = make(start + TimeDelta::minutes(15), 90).unwrap();
        let rescheduled = inspect_or_save_work_block(&writer, &target.id, &moved, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rescheduled.id, created.id);
        assert_eq!(writer.events(&target.id).len(), 1);
        assert_eq!(deadline.due_at, due);
        assert_eq!(
            rescheduled.html_link.as_deref(),
            Some(format!("https://calendar.example.test/event/{}", created.id).as_str())
        );
        writer.set_event_description(&target.id, &rescheduled.id, "Lawyer edited");
        assert!(
            inspect_or_save_work_block(&writer, &target.id, &original, false)
                .await
                .is_err()
        );
        assert_eq!(
            writer.events(&target.id)[0].google_description(),
            Some("Lawyer edited")
        );

        writer.forget_baseline(&target.id, &rescheduled.id);
        assert!(
            inspect_or_save_work_block(&writer, &target.id, &moved, false)
                .await
                .unwrap_err()
                .contains(&rescheduled.id)
        );

        let separate = event("Unrelated appointment", start, original.timing);
        writer.put_event(&target.id, &rescheduled.id, separate);
        assert!(
            inspect_or_save_work_block(&writer, &target.id, &moved, false)
                .await
                .unwrap_err()
                .contains("review Calendar event")
        );
        assert_eq!(
            writer.events(&target.id)[0].in_google().unwrap().summary,
            "Unrelated appointment"
        );
    }

    #[tokio::test]
    async fn a_refused_work_block_read_preserves_any_booking_for_retry() {
        let writer = cloud::FakeCalendar::default();
        let id = Uuid::now_v7();
        let start = "2031-03-09T00:30:00-08:00"
            .parse::<DateTime<FixedOffset>>()
            .unwrap();
        let deadline = work_deadline(id, &serde_json::json!({}));
        let (block, _) = selected_work_event(&deadline, "sample", zone(), start, 60, None).unwrap();
        let event_id = format!("focus{}", id.simple());
        let unavailable = || cloud::CalendarError::Api {
            action: "reading an event",
            status: 503,
        };

        let target = writer
            .create_calendar("Synthetic booking", "UTC")
            .await
            .unwrap()
            .id;
        let error =
            inspect_or_save_work_block_through(&writer, &target, &block, false, &event_id, &|| {
                Box::pin(std::future::ready(Err(unavailable())))
            })
            .await
            .unwrap_err();
        assert!(error.contains("503"));
        assert!(writer.events(&target).is_empty());

        for (readback, message) in [
            (Err(unavailable()), "could not be read after saving"),
            (Ok(None), "could not be verified after saving"),
        ] {
            let target = writer
                .create_calendar("Synthetic booking", "UTC")
                .await
                .unwrap()
                .id;
            let reads = std::sync::Mutex::new([Ok(None), readback].into_iter());
            let error = inspect_or_save_work_block_through(
                &writer,
                &target,
                &block,
                false,
                &event_id,
                &|| Box::pin(std::future::ready(reads.lock().unwrap().next().unwrap())),
            )
            .await
            .unwrap_err();
            assert!(error.contains(message), "{error}");
            assert!(error.contains(&event_id));
            let saved = inspect_or_save_work_block(&writer, &target, &block, false)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.id, event_id);
            assert_eq!(writer.events(&target).len(), 1);
        }
    }

    #[tokio::test]
    async fn focus_block_refreshes_its_details_and_retires_when_work_closes() {
        let writer = cloud::calendar::FakeCalendar::default();
        let target = writer
            .create_calendar("Synthetic booking", "UTC")
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let start = "2030-07-16T17:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let end = start + TimeDelta::hours(2);
        let deadline: store::project_deadlines::Deadline = serde_json::from_value(serde_json::json!({
            "id": id, "project_id": Uuid::now_v7(), "title": "Synthetic filing", "due_at": end,
            "authority_kind": "internal", "authority": "Review", "calendar_role": "firm", "status": "open",
            "source": "lawyer", "inserted_at": start, "updated_at": start,
        })).unwrap();
        let mut plan = Plan {
            schedule: WorkSchedule {
                blocks: BTreeMap::from([(id, vec![Window { start, end }])]),
                ..WorkSchedule::default()
            },
            deadlines: BTreeMap::from([(
                id,
                (
                    "sample-litigation".into(),
                    chrono_tz::America::Los_Angeles,
                    deadline,
                ),
            )]),
            working_hours: Vec::new(),
            busy: Vec::new(),
            booked: false,
        };
        reconcile_work_blocks(&writer, &target.id, &plan, None)
            .await
            .unwrap();
        let initial = writer.events(&target.id);
        assert_eq!(initial.len(), 1);
        reconcile_work_blocks(&writer, &target.id, &plan, None)
            .await
            .unwrap();
        assert_eq!(writer.events(&target.id)[0].updated(), initial[0].updated());

        plan.deadlines.get_mut(&id).unwrap().2.title = Some("Reviewed filing".into());
        reconcile_work_blocks(&writer, &target.id, &plan, None)
            .await
            .unwrap();
        let updated = writer
            .events_in_window(&target.id, start.fixed_offset(), end.fixed_offset())
            .await
            .unwrap();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].id, initial[0].id);
        assert_eq!(
            updated[0].summary.as_deref(),
            Some("sample-litigation: Focus — Reviewed filing")
        );

        plan.schedule.blocks.clear();
        reconcile_work_blocks(&writer, &target.id, &plan, None)
            .await
            .unwrap();
        assert!(writer.events(&target.id).is_empty());
    }

    #[tokio::test]
    async fn plan_and_sync_stop_before_google_when_the_calendar_is_missing() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let providers = crate::integrations::FakeIntegrations::new();
            let person = Uuid::now_v7();
            let err = plan(&db, &providers, person, zone(), Utc::now())
                .await
                .err()
                .expect("expected error");
            assert_eq!(
                err,
                "record the attorney's calendar for Deadline scheduling"
            );
            let err = sync(&db, &providers, person, zone(), None)
                .await
                .err()
                .expect("expected error");
            assert_eq!(
                err,
                "record the attorney's calendar for Deadline scheduling"
            );

            let attorney = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Calendar Lawyer",
                    "deadline-lawyer@calendar.test",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            store::persons::set_email_confirmed(&db, attorney.id, true)
                .await
                .unwrap();
            let pg = store::attorney_calendars::postgres().await.unwrap();
            store::attorney_calendars::register(
                &pg,
                attorney.id,
                "deadline-lawyer@calendar.test",
                store::attorney_calendars::CalendarKind::Primary,
            )
            .await
            .unwrap();
            let err = plan(&db, &providers, attorney.id, zone(), Utc::now())
                .await
                .err()
                .expect("expected error");
            assert_eq!(err, "enable Firm Google Calendar for Deadline scheduling");
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_project_calendar_is_read_or_named_when_it_cannot_be() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (project, firm) = store::test_support::seed_calendar_project().await;
            store::firms::set_calendar_owner(
                &db,
                store::persons::Role::Owner,
                None,
                firm,
                "owner@calendar.test",
            )
            .await
            .unwrap();
            let attorney = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Responsible Lawyer",
                    "responsible@calendar.test",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            store::persons::set_email_confirmed(&db, attorney.id, true)
                .await
                .unwrap();
            store::firms::add_membership(
                &db,
                &store::firms::NewPersonFirmRole {
                    person_id: attorney.id,
                    firm_id: firm,
                    membership: store::firms::FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id: project,
                    person_id: attorney.id,
                    dri: store::participation::DriRequest::Designate(
                        store::projects::DriSide::Lawyer,
                    ),
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
            let pg = store::attorney_calendars::postgres().await.unwrap();
            store::attorney_calendars::register(
                &pg,
                attorney.id,
                "responsible@calendar.test",
                store::attorney_calendars::CalendarKind::Primary,
            )
            .await
            .unwrap();
            store::projects::set_calendar_id(&db, project, "missing@calendar.test")
                .await
                .unwrap();
            let providers = crate::integrations::FakeIntegrations::new();
            let err = plan(&db, &providers, attorney.id, zone(), Utc::now())
                .await
                .err()
                .expect("expected error");
            assert_eq!(err, "a Project Calendar is unavailable");

            let created = providers
                .calendar
                .create_calendar("calendar-test", "UTC")
                .await
                .unwrap();
            store::projects::set_calendar_id(&db, project, &created.id)
                .await
                .unwrap();
            providers
                .attorney_calendars
                .hide("responsible@calendar.test");
            let err = plan(&db, &providers, attorney.id, zone(), Utc::now())
                .await
                .err()
                .expect("expected error");
            assert_eq!(
                err,
                "an attorney or Project Calendar could not report availability"
            );

            let gaps = GapProviders {
                calendar: Arc::new(providers.calendar.clone()),
            };
            let err = plan(&db, &gaps, attorney.id, zone(), Utc::now())
                .await
                .err()
                .expect("expected error");
            assert!(
                err.contains("missing required Calendar configuration"),
                "{err}"
            );

            let unconnected = ProjectCalendarsOnly(providers.calendar.clone());
            let err = plan(&db, &unconnected, attorney.id, zone(), Utc::now()).await;
            assert!(err.err().unwrap().contains("not configured"));

            let providers = crate::integrations::FakeIntegrations::new();
            let created = providers
                .calendar
                .create_calendar("calendar-test", "UTC")
                .await
                .unwrap();
            store::projects::set_calendar_id(&db, project, &created.id)
                .await
                .unwrap();
            // An attorney of two Firms is planned across both.
            let (second, _) = store::test_support::seed_firm_with_new_brand(&db, "second").await;
            store::firms::set_calendar_owner(
                &db,
                store::persons::Role::Owner,
                None,
                second,
                "owner@calendar.test",
            )
            .await
            .unwrap();
            let elsewhere =
                store::test_support::seed_project_on_firm(&db, Some(second), "Elsewhere").await;
            store::firms::add_membership(
                &db,
                &store::firms::NewPersonFirmRole {
                    person_id: attorney.id,
                    firm_id: second,
                    membership: store::firms::FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            store::projects::add_participation(&db, elsewhere.id, attorney.id, "lawyer")
                .await
                .unwrap();
            let half = plan(&db, &providers, attorney.id, zone(), Utc::now()).await;
            assert_eq!(half.err().unwrap(), "a Project Calendar is unavailable");
            let other = providers.calendar.create_calendar(&elsewhere.code, "UTC").await;
            store::projects::set_calendar_id(&db, elsewhere.id, &other.unwrap().id)
                .await
                .unwrap();
            let hearing_at = (Utc::now() + TimeDelta::days(10))
                .with_timezone(&zone())
                .date_naive()
                .and_hms_opt(10, 0, 0)
                .and_then(|time| zone().from_local_datetime(&time).earliest())
                .unwrap();
            let due = store::project_deadlines::NewDeadline {
                    project_id: project,
                    title: Some("Synthetic hearing".into()),
                    description: None,
                    due_at: hearing_at.to_rfc3339(),
                    due_on: None,
                    hearing: Some(store::project_deadlines::Hearing {
                        duration_minutes: std::num::NonZeroU32::new(30),
                        ..store::project_deadlines::Hearing::default()
                    }),
                    effort_minutes: Some(60),
                    filing: None,
                    authority_kind: "court_setting".into(),
                    authority: "Synthetic court setting".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: Some(attorney.id),
                    calendar_role: "hearing".into(),
                    category: Some("hearing".into()),
                    internal_lead_days: Some(3),
                    client_lead_days: None,
                    replay_key: None,
            };
            let hearing = store::project_deadlines::create_reviewed(&db, &due, Some(attorney.id), true)
                .await
                .unwrap();
            // Nobody owns one, and the other falls due after the planned window.
            let mut unowned = due.clone();
            unowned.owner_person_id = None;
            let mut far = due;
            far.due_at = (hearing_at + TimeDelta::days(90)).to_rfc3339();
            for other in [unowned, far] {
                store::project_deadlines::create_reviewed(&db, &other, Some(attorney.id), true)
                    .await
                    .unwrap();
            }
            let busy_from = (Utc::now() + TimeDelta::days(2)).fixed_offset();
            providers.attorney_calendars.record(
                "responsible@calendar.test",
                busy_from,
                busy_from + TimeDelta::hours(1),
                Some("Synthetic busy"),
            );
            let planned = plan(&db, &providers, attorney.id, zone(), Utc::now())
                .await
                .unwrap();
            assert!(!planned.booked);
            assert_eq!(planned.deadlines.keys().collect::<Vec<_>>(), [&hearing.id]);
            let outage = Box::pin(async {
                let planned = plan(&db, &providers, attorney.id, zone(), Utc::now()).await;
                planned.is_err()
            });
            assert!(store::faulty_postgres::refused_while_unavailable(&pg, outage).await);
            assert!(planned
                .busy
                .iter()
                .any(|window| window.start == busy_from.to_utc()));
            let synced = sync(
                &db,
                &providers,
                attorney.id,
                zone(),
                Some("https://example.test/"),
            )
            .await
            .unwrap();
            assert!(!synced.booked);

            // Every failed read stops the plan instead of planning around it.
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let providers = providers.clone();
                Box::pin(async move {
                    sync(&db, &providers, attorney.id, zone(), None)
                        .await
                        .is_err()
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);

            let state = api_state(db.clone(), Arc::new(providers.clone())).await;
            let request = || WorkBlockRequest {
                start: (hearing_at - TimeDelta::days(1)).fixed_offset(),
                timezone: zone(),
                minutes: 60,
                dry_run: false,
            };
            let missing_registration = selected_work_block(&state, attorney.id, project, hearing.id, request()).await;
            assert!(matches!(
                missing_registration,
                Err(ApiError::DeadlineInvalid(message)) if message == "register a private booking calendar first"
            ));

            // The first calendar the fake creates, as if already registered.
            sqlx::query("INSERT INTO person_calendar (person_id,calendar_id,kind) VALUES ($1,'c_1@group.calendar.test','booking')")
                .bind(attorney.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let shared = sync_through(&db, &providers, attorney.id, zone(), None, |_, _| {
                Box::pin(async { Err("the booking calendar is shared".to_string()) })
            })
            .await;
            assert_eq!(shared.err().unwrap(), "the booking calendar is shared");
            let missing = sync_through(&db, &providers, attorney.id, zone(), None, |_, _| {
                Box::pin(async {
                    Ok(Arc::new(cloud::FakeCalendar::default()) as Arc<dyn CalendarService>)
                })
            })
            .await;
            assert!(missing.is_err());
            let booked = sync_through(&db, &providers, attorney.id, zone(), None, |owner, id| {
                Box::pin(async move {
                    assert_eq!(owner, "responsible@calendar.test");
                    let calendar = cloud::FakeCalendar::default();
                    let own = calendar.create_calendar("Synthetic focus", "UTC").await;
                    assert_eq!(own.unwrap().id, id);
                    Ok(Arc::new(calendar) as Arc<dyn CalendarService>)
                })
            })
            .await
            .unwrap();
            assert!(booked.booked);
            let own_calendar: fn(String, String) -> BookingWriter = |_, _| {
                Box::pin(async {
                    let calendar = cloud::FakeCalendar::default();
                    calendar.create_calendar("Synthetic focus", "UTC").await.unwrap();
                    Ok(Arc::new(calendar) as Arc<dyn CalendarService>)
                })
            };
            let work = selected_work_block_through(
                &state, attorney.id, project, hearing.id, request(), own_calendar,
            ).await.unwrap();
            assert_eq!(work["deadline_id"], serde_json::json!(hearing.id));
            assert_eq!(work["event_id"], format!("focus{}", hearing.id.simple()));
            assert_eq!(work["due_at"], hearing.due_at);
            assert!(work["event_url"].as_str().unwrap().starts_with("https://"));
            let saved = store::project_deadlines::find(&db, project, hearing.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.due_at, hearing.due_at);
            let wrong_calendar = selected_work_block_through(
                &state, attorney.id, project, hearing.id, request(), |_, _| {
                    Box::pin(async { Err("the booking calendar is shared".into()) })
                },
            ).await;
            assert!(matches!(
                wrong_calendar,
                Err(ApiError::DeadlineInvalid(message)) if message.contains("shared")
            ));
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let input = request();
                let providers = providers.clone();
                Box::pin(async move {
                    let state = api_state(db, Arc::new(providers)).await;
                    selected_work_block_through(
                        &state, attorney.id, project, hearing.id, input, own_calendar,
                    ).await.is_err()
                })
            }).await;
            assert!(unreported.is_empty(), "{unreported:?}");
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let providers = providers.clone();
                Box::pin(async move {
                    sync_through(&db, &providers, attorney.id, zone(), None, own_calendar)
                        .await
                        .is_err()
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            let closing = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async {
                    sync_through(&db, &providers, attorney.id, zone(), None, own_calendar)
                        .await
                        .is_err()
                })
            })
            .await;
            assert!(closing[0]);
            // The mailbox loses its confirmation between two reads of the attorney.
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "FROM person WHERE id",
                "UPDATE person SET email_confirmed=false",
                &mut |db, _| {
                    let providers = providers.clone();
                    Box::pin(async move {
                        let planned = plan(&db, &providers, attorney.id, zone(), Utc::now()).await;
                        planned.err().as_deref() == Some("the attorney's mailbox is unverified")
                    })
                },
            )
            .await;
            assert!(refused);
            store::persons::set_email_confirmed(&db, attorney.id, true)
                .await
                .unwrap();
            // It loses it after the plan, before the booking calendar opens.
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "SELECT calendar_id FROM person_calendar WHERE kind = 'booking'",
                "UPDATE person SET email_confirmed=false",
                &mut |db, _| {
                    let providers = providers.clone();
                    Box::pin(async move {
                        let run =
                            sync_through(&db, &providers, attorney.id, zone(), None, own_calendar);
                        run.await.err().as_deref() == Some("the attorney's mailbox is unverified")
                    })
                },
            )
            .await;
            assert!(refused);
            store::persons::set_email_confirmed(&db, attorney.id, true)
                .await
                .unwrap();
            sqlx::query("DELETE FROM person_calendar WHERE kind='booking'")
                .execute(pg.pool())
                .await
                .unwrap();

            std::env::remove_var("NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT");
            store::attorney_calendars::register(
                &pg,
                attorney.id,
                &format!("{}@{}", "nav-booking", "group.calendar.google.com"),
                store::attorney_calendars::CalendarKind::Booking,
            )
            .await
            .unwrap();
            let err = sync(&db, &providers, attorney.id, zone(), None)
                .await
                .err()
                .expect("expected error");
            assert!(
                err.contains("missing required Calendar configuration"),
                "{err}"
            );
            let err = plan(
                &db,
                &crate::integrations::UnconfiguredIntegrations::default(),
                attorney.id,
                zone(),
                Utc::now(),
            )
            .await
            .err()
            .expect("expected error");
            assert!(err.contains("not configured"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn an_appearance_reports_an_overlapping_calendar_event() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let providers = crate::integrations::FakeIntegrations::new();
            let state = api_state(db.clone(), Arc::new(providers.clone())).await;
            let session = crate::session::SessionData::fresh("sub", store::persons::Role::Lawyer);
            assert!(check_appearance(
                &state,
                &session,
                Uuid::now_v7(),
                &[],
                60,
                model::project_deadlines::SchedulingPolicy::default(),
                false,
            )
            .await
            .is_ok());
            let far = DateTime::parse_from_rfc3339("9999-12-31T23:00:00+00:00").unwrap();
            assert!(check_appearance(
                &state,
                &session,
                Uuid::now_v7(),
                &[far],
                u32::MAX,
                model::project_deadlines::SchedulingPolicy::default(),
                false,
            )
            .await
            .is_ok());

            let (project, firm) = store::test_support::seed_calendar_project().await;
            // A Project with no calendar has nothing to overlap, and a start with no window is free.
            for timed in [true, false] {
                let free = check_appearance_by(&state, &session, project, &[far], false, &|start| {
                    timed.then(|| (start - TimeDelta::hours(1), start))
                })
                .await;
                assert!(free.is_ok());
            }
            store::firms::set_calendar_owner(
                &db,
                store::persons::Role::Owner,
                None,
                firm,
                "owner@calendar.test",
            )
            .await
            .unwrap();
            let created = providers
                .calendar
                .create_calendar("calendar-test", "UTC")
                .await
                .unwrap();
            store::projects::set_calendar_id(&db, project, &created.id)
                .await
                .unwrap();
            let start = (Utc::now() + TimeDelta::days(2)).fixed_offset();
            let stored = providers
                .calendar
                .insert_event(
                    &created.id,
                    &event(
                        "Hearing",
                        start,
                        EventTiming::BusyUntil(start + TimeDelta::hours(1)),
                    ),
                )
                .await
                .unwrap();
            let err = check_appearance(
                &state,
                &session,
                project,
                &[start],
                60,
                model::project_deadlines::SchedulingPolicy::default(),
                false,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(err, ApiError::DeadlineInvalid(ref message) if message.contains("Hearing")),
                "expected the hearing overlap"
            );
            providers
                .calendar
                .delete_event(&created.id, &stored)
                .await
                .unwrap();
            providers
                .calendar
                .insert_event(&created.id, &event("Call", start, EventTiming::Instant))
                .await
                .unwrap();
            assert!(check_appearance(
                &state,
                &session,
                project,
                &[start],
                60,
                model::project_deadlines::SchedulingPolicy::default(),
                false,
            )
            .await
            .is_ok());

            let mut mirrored = event(
                "Deadline hold",
                start,
                EventTiming::BusyUntil(start + TimeDelta::hours(1)),
            );
            mirrored.private_properties.insert(
                store::deadline_calendar::MARKER_KEY.into(),
                store::deadline_calendar::MARKER_VALUE.into(),
            );
            providers
                .calendar
                .insert_event(&created.id, &mirrored)
                .await
                .unwrap();
            assert!(check_appearance(
                &state,
                &session,
                project,
                &[start],
                60,
                model::project_deadlines::SchedulingPolicy::default(),
                true,
            )
            .await
            .is_ok());
            let err = check_appearance(
                &state,
                &session,
                project,
                &[start],
                60,
                model::project_deadlines::SchedulingPolicy::default(),
                false,
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ApiError::DeadlineInvalid(_)));

            // No length overlaps nothing, and a calendar Google does not hold reports nothing.
            store::projects::set_calendar_id(&db, project, "missing@calendar.test")
                .await
                .unwrap();
            for minutes in [0, 60] {
                let free = check_appearance(
                    &state,
                    &session,
                    project,
                    &[start],
                    minutes,
                    model::project_deadlines::SchedulingPolicy::default(),
                    false,
                )
                .await;
                assert!(free.is_ok());
            }
        })
        .await;
    }

    /// Project Calendars, on a deployment without attorney calendars.
    struct ProjectCalendarsOnly(cloud::FakeCalendar);

    #[async_trait::async_trait]
    impl IntegrationProviders for ProjectCalendarsOnly {
        async fn calendar(
            &self,
            _application_store: &ApplicationStore,
            _project_id: Uuid,
        ) -> Result<Arc<dyn cloud::CalendarService>, crate::integrations::IntegrationError>
        {
            Ok(Arc::new(self.0.clone()))
        }
    }

    struct GapProviders {
        calendar: Arc<dyn CalendarService>,
    }

    #[async_trait::async_trait]
    impl IntegrationProviders for GapProviders {
        async fn calendar(
            &self,
            _application_store: &ApplicationStore,
            _project_id: Uuid,
        ) -> Result<Arc<dyn cloud::CalendarService>, crate::integrations::IntegrationError>
        {
            Ok(self.calendar.clone())
        }

        async fn attorney_calendars(
            &self,
        ) -> Result<Arc<dyn cloud::AttorneyCalendars>, crate::integrations::IntegrationError>
        {
            Ok(Arc::new(GapCalendars))
        }
    }

    struct GapCalendars;

    #[async_trait::async_trait]
    impl cloud::AttorneyCalendars for GapCalendars {
        async fn free_busy(
            &self,
            _attorney_email: &str,
            _calendar_ids: &[String],
            _start: DateTime<FixedOffset>,
            _end: DateTime<FixedOffset>,
        ) -> Result<Vec<cloud::CalendarWindow>, cloud::CalendarError> {
            Err(cloud::CalendarError::MissingConfig("synthetic".into()))
        }

        async fn events(
            &self,
            _attorney_email: &str,
            _calendar_id: &str,
            _start: DateTime<FixedOffset>,
            _end: DateTime<FixedOffset>,
        ) -> Result<cloud::EventRead, cloud::CalendarError> {
            Err(cloud::CalendarError::MissingConfig("synthetic".into()))
        }
    }

    fn work_deadline(id: Uuid, extra: &serde_json::Value) -> store::project_deadlines::Deadline {
        let at = "2030-07-16T17:00:00Z";
        let mut row = serde_json::json!({
            "id": id, "project_id": Uuid::now_v7(), "title": "Synthetic filing", "due_at": at,
            "authority_kind": "internal", "authority": "Review", "calendar_role": "firm",
            "status": "open", "source": "lawyer", "inserted_at": at, "updated_at": at,
        });
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(row).unwrap()
    }

    fn booking_plan(blocks: BTreeMap<Uuid, Vec<Window>>) -> Plan {
        Plan {
            schedule: WorkSchedule {
                blocks,
                ..WorkSchedule::default()
            },
            deadlines: BTreeMap::new(),
            working_hours: Vec::new(),
            busy: Vec::new(),
            booked: false,
        }
    }

    /// A block the attorney made their own on the booking calendar survives a
    /// reconcile, and a block with no Deadline behind it is never written.
    #[tokio::test]
    async fn reconciling_leaves_the_attorneys_own_block_and_refuses_an_unknown_deadline() {
        let writer = cloud::calendar::FakeCalendar::default();
        let target = writer
            .create_calendar("Synthetic booking", "UTC")
            .await
            .unwrap();
        let start = "2030-07-16T17:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let end = start + TimeDelta::hours(1);
        let mut own = event(
            "Moved by the attorney",
            start.fixed_offset(),
            EventTiming::BusyUntil(end.fixed_offset()),
        );
        own.private_properties.insert(MARKER.into(), VERSION.into());
        writer.put_event(&target.id, "own", own);
        reconcile_work_blocks(&writer, &target.id, &booking_plan(BTreeMap::new()), None)
            .await
            .unwrap();
        assert_eq!(writer.events(&target.id).len(), 1);

        let unknown = booking_plan(BTreeMap::from([(
            Uuid::now_v7(),
            vec![Window { start, end }],
        )]));
        let error = reconcile_work_blocks(&writer, &target.id, &unknown, None)
            .await
            .unwrap_err();
        assert_eq!(error, "Deadline Project code is missing");
        assert_eq!(writer.events(&target.id).len(), 1);
    }

    /// A dated Deadline names its own zone; a timed one needs its Project.
    #[tokio::test]
    async fn a_focus_block_reads_the_deadlines_zone_or_names_the_missing_project() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let day = work_deadline(
                Uuid::now_v7(),
                &serde_json::json!({"due_on": {"date": "2030-07-16", "timezone": "America/New_York"}}),
            );
            assert_eq!(
                deadline_zone(&db, &day).await.unwrap(),
                chrono_tz::America::New_York
            );
            let timed = work_deadline(Uuid::now_v7(), &serde_json::json!({}));
            let error = deadline_zone(&db, &timed).await.unwrap_err();
            assert_eq!(error, "a Deadline's Project is missing");
        })
        .await;
    }

    /// An attorney assigned to a Firm's calendared matter.
    pub(crate) async fn calendared_attorney(
        db: &ApplicationStore,
        providers: &crate::integrations::FakeIntegrations,
    ) -> (Uuid, Uuid) {
        let (project, firm) = store::test_support::seed_calendar_project().await;
        store::firms::set_calendar_owner(
            db,
            store::persons::Role::Owner,
            None,
            firm,
            "owner@calendar.test",
        )
        .await
        .unwrap();
        let created = providers
            .calendar
            .create_calendar("calendar-test", "UTC")
            .await
            .unwrap();
        store::projects::set_calendar_id(db, project, &created.id)
            .await
            .unwrap();
        let attorney = store::persons::create(
            db,
            &store::persons::NewPerson::with_role(
                "Calendar Lawyer",
                "calendared@calendar.test",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::firms::add_membership(
            db,
            &store::firms::NewPersonFirmRole {
                person_id: attorney.id,
                firm_id: firm,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        store::participation::add_participant(
            db,
            &store::participation::AddParticipantCommand {
                project_id: project,
                person_id: attorney.id,
                dri: store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let pg = store::attorney_calendars::postgres().await.unwrap();
        store::attorney_calendars::register(
            &pg,
            attorney.id,
            "calendared@calendar.test",
            store::attorney_calendars::CalendarKind::Primary,
        )
        .await
        .unwrap();
        (project, attorney.id)
    }

    /// Focus time is planned only for a verified mailbox and only from a
    /// complete read: any table that cannot be read stops the plan.
    #[tokio::test]
    async fn an_incomplete_read_or_unverified_mailbox_plans_nothing() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let providers = crate::integrations::FakeIntegrations::new();
            let (_, attorney) = calendared_attorney(&db, &providers).await;
            let plan = || plan(&db, &providers, attorney, zone(), Utc::now());
            assert!(plan().await.is_err());
            store::persons::set_email_confirmed(&db, attorney, true)
                .await
                .unwrap();
            assert!(plan().await.is_ok());
            let pg = store::attorney_calendars::postgres().await.unwrap();
            for table in [
                "person_calendar",
                "person_firm_role",
                "person_project_role",
                "project_deadlines",
                "person",
            ] {
                store::test_support::hide_table(&pg, table).await;
                let refused = plan().await.is_err();
                store::test_support::restore_table(&pg, table).await;
                assert!(refused);
            }
            assert!(plan().await.is_ok());
        })
        .await;
    }

    /// An appointment on the lawyer's own calendar conflicts with a new
    /// appearance even when the Project Calendar is free.
    #[tokio::test]
    async fn an_appearance_reports_the_lawyers_own_overlapping_appointment() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let providers = crate::integrations::FakeIntegrations::new();
            let (project, attorney) = calendared_attorney(&db, &providers).await;
            let state = api_state(db.clone(), Arc::new(providers.clone())).await;
            let mut session =
                crate::session::SessionData::fresh("sub", store::persons::Role::Lawyer);
            session.person_id = Some(attorney);
            session.email = Some("calendared@calendar.test".into());
            let start = (Utc::now() + TimeDelta::days(2)).fixed_offset();
            let check_on = |state| {
                check_appearance(
                    state,
                    &session,
                    project,
                    std::slice::from_ref(&start),
                    60,
                    model::project_deadlines::SchedulingPolicy::default(),
                    false,
                )
            };
            let check = || check_on(&state);
            assert!(check().await.is_ok());
            providers.attorney_calendars.record(
                "calendared@calendar.test",
                start,
                start + TimeDelta::hours(1),
                Some("Own appointment"),
            );
            // Calendars that cannot be read report no overlap.
            let calendar = Arc::new(cloud::FakeCalendar::default());
            let unread = api_state(db.clone(), Arc::new(GapProviders { calendar })).await;
            assert!(check_on(&unread).await.is_ok());
            assert!(matches!(
                check().await,
                Err(ApiError::DeadlineInvalid(message)) if message.contains("Own appointment")
            ));
            providers.attorney_calendars.record(
                "calendared@calendar.test",
                start,
                start + TimeDelta::hours(1),
                None,
            );
            assert!(matches!(
                check().await,
                Err(ApiError::DeadlineInvalid(message)) if message.contains("Calendar appointment")
            ));
        })
        .await;
    }

    /// A focus block that changed after the read is refused, never overwritten or removed.
    #[tokio::test]
    async fn a_focus_block_changed_after_the_read_is_left_as_it_is() {
        let writer = cloud::calendar::FakeCalendar::default();
        let target = writer.create_calendar("Synthetic booking", "UTC").await;
        let target = target.unwrap().id;
        let id = Uuid::now_v7();
        let start = "2030-07-16T17:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let end = start + TimeDelta::hours(1);
        let mut plan = booking_plan(BTreeMap::from([(id, vec![Window { start, end }])]));
        let entry = (
            "sample".into(),
            zone(),
            work_deadline(id, &serde_json::json!({})),
        );
        plan.deadlines.insert(id, entry);
        reconcile_work_blocks(&writer, &target, &plan, None)
            .await
            .unwrap();
        let read = writer.events(&target);
        writer.set_event_description(&target, &read[0].id, "Moved while planning");
        let edited = writer.events(&target);

        plan.deadlines.get_mut(&id).unwrap().2.title = Some("Renamed filing".into());
        let renamed = settle_work_blocks(&writer, &target, &plan, None, &read).await;
        assert!(renamed.is_err());
        let closed = booking_plan(BTreeMap::new());
        let removed = settle_work_blocks(&writer, &target, &closed, None, &read).await;
        assert!(removed.is_err());
        assert_eq!(writer.events(&target), edited);
    }

    /// Keeps the identity endpoint up and HTTPS refused while a test uses the calendar.
    pub(crate) struct CutOff {
        #[allow(dead_code)]
        identity: wiremock::MockServer,
        #[allow(dead_code)]
        credential: crate::test_support::ScopedEnv,
        #[allow(dead_code)]
        offline: crate::test_support::ScopedEnv,
    }

    /// Google's own client, signed in through a local identity and unable to reach Google.
    pub(crate) async fn cut_off_google() -> (CutOff, cloud::calendar::GoogleCalendar) {
        let identity = wiremock::MockServer::start().await;
        let bearer = serde_json::json!({
            "access_token": "runtime-identity", "token_type": "Bearer", "expires_in": 3600
        });
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(bearer))
            .mount(&identity)
            .await;
        let credential = serde_json::json!({
            "type": "authorized_user", "client_id": "synthetic-client",
            "client_secret": "synthetic", "refresh_token": "synthetic-refresh",
            "token_uri": identity.uri()
        });
        let credential = crate::test_support::ScopedEnv::set(&[
            (
                "GOOGLE_APPLICATION_CREDENTIALS_JSON",
                &credential.to_string(),
            ),
            (
                "NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT",
                "calendar@example-project.iam.gserviceaccount.com",
            ),
        ]);
        let offline = crate::test_support::refuse_https();
        let calendar = cloud::calendar::GoogleCalendar::for_owner("calendared@calendar.test");
        let calendar = calendar.await.unwrap();
        let cut_off = CutOff {
            identity,
            credential,
            offline,
        };
        (cut_off, calendar)
    }

    /// Focus time is written only to a calendar Google reads back as private,
    /// and nothing is planned or written while Google cannot be read.
    #[tokio::test]
    async fn an_unread_or_unverified_google_calendar_receives_no_focus_time() {
        store::test_support::with_postgres(async {
            let (_identity, google) = cut_off_google().await;
            let nothing = booking_plan(BTreeMap::new());
            let unread = reconcile_work_blocks(&google, "synthetic", &nothing, None).await;
            assert!(unread.is_err());
            let booking = google_booking(
                "calendared@calendar.test".into(),
                "shared@calendar.test".into(),
            );
            assert_eq!(
                booking.await.err(),
                Some(cloud::CalendarError::UnverifiedCalendarMetadata.to_string())
            );
            assert!(private_writer(google, Ok(())).is_ok());

            let db = ApplicationStore::uninitialized();
            let providers = crate::integrations::FakeIntegrations::new();
            let (_, attorney) = calendared_attorney(&db, &providers).await;
            store::persons::set_email_confirmed(&db, attorney, true)
                .await
                .unwrap();
            let (_identity, google) = cut_off_google().await;
            let unread = GapProviders {
                calendar: Arc::new(google),
            };
            let planned = plan(&db, &unread, attorney, zone(), Utc::now()).await;
            // The Project Calendars are read before the attorney's own gap is met.
            assert!(!planned
                .err()
                .unwrap()
                .contains("missing required Calendar configuration"));
        })
        .await;
    }
}
