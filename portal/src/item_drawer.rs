//! The deadline and task drawer's routes (Waleed, 2026-12-05). `GET /app/items/{deadline|task}/{id}` answers the
//! drawer as an HTML fragment ([`webapp::item_drawer`]); `POST .../edit` saves the title, description and date (all
//! day or at a time) and `POST .../delete` deletes the item. A deadline's change reaches its matter's Google Calendar
//! at once through the same mirror every deadline write uses; a deleted deadline is cancelled, so it leaves every view
//! and Google, and keeps its history. Each route answers 404 for a matter the lawyer cannot see.
use axum::extract::{Path, RawForm, State};
use axum::http::{header, HeaderMap};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{NaiveDate, NaiveTime, TimeZone as _};
use store::deadline_clocks::DeadlineClocks;
use uuid::Uuid;
use webapp::item_drawer::{Action, ItemDrawerView};

use crate::api::{ApiError, ApiState, LawyerSession};

/// The drawer's routes, merged into the API router so they share its session, CSRF, policy and audit layers.
pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/app/items/{kind}/{id}", get(show))
        .route("/app/items/{kind}/{id}/edit", post(edit))
        .route("/app/items/{kind}/{id}/delete", post(delete))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Deadline,
    Task,
}

fn kind(raw: &str) -> Result<Kind, ApiError> {
    match raw {
        "deadline" => Ok(Kind::Deadline),
        "task" => Ok(Kind::Task),
        _ => Err(ApiError::NotFound),
    }
}

pub(crate) async fn visible(
    state: &ApiState,
    session: &crate::session::SessionData,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let allowed = store::access::can_see_project(
        &state.application_store,
        session.person_id,
        session.role,
        project_id,
    )
    .await
    .map_err(ApiError::Db)?;
    allowed.then_some(()).ok_or(ApiError::NotFound)
}

pub(crate) async fn pg() -> Result<store::postgres::PostgresDb, ApiError> {
    store::postgres::PostgresDb::from_env()
        .await
        .map_err(|error| ApiError::Db(error.to_string()))
}

pub(crate) fn db_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

pub(crate) async fn project(
    state: &ApiState,
    id: Uuid,
) -> Result<store::projects::Project, ApiError> {
    store::projects::find_by_id(&state.application_store, id)
        .await
        .map_err(db_error)?
        .ok_or(ApiError::NotFound)
}

async fn person_name(state: &ApiState, id: Option<Uuid>) -> Option<String> {
    let id = id?;
    store::persons::find_by_id(&state.application_store, id)
        .await
        .ok()
        .flatten()
        .map(|person| person.name)
}

fn google_href(calendar_id: Option<&str>, date: Option<NaiveDate>) -> Option<String> {
    use chrono::Datelike as _;
    let calendar = calendar_id?;
    let path = date.map_or_else(
        || "https://calendar.google.com/calendar/r".to_string(),
        |d| {
            format!(
                "https://calendar.google.com/calendar/r/day/{}/{}/{}",
                d.year(),
                d.month(),
                d.day()
            )
        },
    );
    let mut link = url::Url::parse(&path).ok()?;
    link.query_pairs_mut().append_pair("cid", calendar);
    Some(link.into())
}

fn stamp(at: chrono::DateTime<chrono::Utc>, zone: chrono_tz::Tz) -> String {
    at.with_timezone(&zone)
        .format("%b %-d, %Y, %-I:%M %p")
        .to_string()
}

fn effort(minutes: i32) -> Option<String> {
    match minutes {
        m if m <= 0 => None,
        m if m % 60 == 0 => Some(format!("{} h", m / 60)),
        m if m < 60 => Some(format!("{m} min")),
        m => Some(format!("{} h {} min", m / 60, m % 60)),
    }
}

/// Effort in hours for the edit form: whole hours bare, otherwise up to two decimals.
fn effort_hours(minutes: i32) -> String {
    let minutes = minutes.max(0);
    if minutes % 60 == 0 {
        return (minutes / 60).to_string();
    }
    let text = format!("{:.2}", f64::from(minutes) / 60.0);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The effort posted from the drawer, in minutes: hours from 0 to 240, to the nearest minute. Blank leaves it as is.
fn posted_effort(raw: Option<&str>) -> Result<Option<i32>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let hours: f64 = raw
        .parse()
        .ok()
        .filter(|hours: &f64| hours.is_finite() && (0.0..=240.0).contains(hours))
        .ok_or_else(|| {
            ApiError::DeadlineInvalid("Effort must be a number of hours from 0 to 240.".into())
        })?;
    #[allow(clippy::cast_possible_truncation)]
    Ok(Some((hours * 60.0).round() as i32))
}

/// The deadline's date, time and wording, as the drawer reads them. The date and time fill the edit form, which saves
/// them on the matter calendar's clock, so only the wording reads the court's.
fn deadline_when(
    row: &store::project_deadlines::Deadline,
    clocks: &DeadlineClocks,
) -> (Option<NaiveDate>, bool, Option<NaiveTime>, String) {
    use webapp::project_deadlines::{local_moment, zone_suffix};
    let shown = local_moment(row, Some(clocks));
    if let Some(day) = &row.due_on {
        let date = day.date.format("%A, %B %-d, %Y");
        let when = match (day.cutoff, shown) {
            (Some(_), Some(local)) => format!(
                "{date} · {} {}",
                local.format("%-I:%M %p"),
                zone_suffix(local)
            ),
            (Some(time), None) => format!("{date} · {}", time.format("%-I:%M %p")),
            (None, _) => format!("{date} · All day"),
        };
        return (Some(day.date), day.cutoff.is_none(), day.cutoff, when);
    }
    match chrono::DateTime::parse_from_rfc3339(&row.due_at) {
        Ok(at) => {
            let local = at.with_timezone(&clocks.calendar());
            let court = shown.unwrap_or(local);
            let mut when = format!(
                "{} · {}",
                court.format("%A, %B %-d, %Y"),
                court.format("%-I:%M %p")
            );
            // An appearance holds a slot on the calendar; show when it ends, as the calendar draws it.
            if store::project_deadlines::is_appearance_role(
                &row.calendar_role,
                row.category.as_deref(),
            ) {
                let minutes = row
                    .hearing
                    .as_ref()
                    .and_then(|hearing| hearing.duration_minutes)
                    .map_or(90, std::num::NonZeroU32::get);
                let end = court + chrono::Duration::minutes(i64::from(minutes));
                when.push_str(" – ");
                when.push_str(&end.format("%-I:%M %p").to_string());
            }
            when.push(' ');
            when.push_str(&zone_suffix(court));
            (Some(local.date_naive()), false, Some(local.time()), when)
        }
        Err(_) => (None, true, None, row.due_at.clone()),
    }
}

/// The zone the edit form's time saves in, abbreviated: a dated deadline's own, else the matter calendar's.
fn time_zone(row: &store::project_deadlines::Deadline, calendar: chrono_tz::Tz) -> String {
    let zone = row.due_on.as_ref().map_or(calendar, |on| on.timezone);
    chrono::DateTime::parse_from_rfc3339(&row.due_at)
        .map(|at| model::project_deadlines::zone_abbreviation(&at.with_timezone(&zone)))
        .unwrap_or_default()
}

/// The title the drawer shows: the deadline's own, else its description, else its authority.
fn shown_title(row: &store::project_deadlines::Deadline) -> String {
    row.title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| row.description.clone())
        .unwrap_or_else(|| row.authority.clone())
}

#[allow(clippy::too_many_lines)] // One field per fact the drawer shows.
async fn deadline_view(
    state: &ApiState,
    session: &crate::session::SessionData,
    id: Uuid,
) -> Result<ItemDrawerView, ApiError> {
    let row = store::project_deadlines::find_by_id(&state.application_store, id)
        .await
        .map_err(db_error)?
        .ok_or(ApiError::NotFound)?;
    visible(state, session, row.project_id).await?;
    let project = project(state, row.project_id).await?;
    let zone = store::projects::calendar_timezone(&state.application_store, &project)
        .await
        .unwrap_or(chrono_tz::America::Los_Angeles);
    // The court's zone only words the time, so a failed read still opens the drawer, on the calendar's clock.
    let clocks = DeadlineClocks::for_project(
        &state.application_store,
        &project,
        zone,
        std::slice::from_ref(&row),
    )
    .await
    .unwrap_or_else(|_| DeadlineClocks::calendar_only(zone));
    let (date, all_day, time, when) = deadline_when(&row, &clocks);
    let time_zone = time_zone(&row, zone);
    let history = store::project_deadlines::history(&state.application_store, id)
        .await
        .map_err(db_error)?;
    let mut lines = Vec::new();
    for event in history {
        let who = person_name(state, event.actor_person_id).await;
        let from = match (event.source.as_deref(), who) {
            (Some("google"), _) => " · in Google Calendar".to_string(),
            (_, Some(name)) => format!(" · {name}"),
            _ => String::new(),
        };
        lines.push((
            stamp(event.occurred_at, zone),
            format!("{}{from}", event.changes.join(", ")),
        ));
    }
    let tone = store::deadline_calendar::ItemKind::of_deadline(
        row.category.as_deref(),
        &row.authority_kind,
    );
    let base = format!("/app/api/projects/{}/deadlines/{}", row.project_id, row.id);
    let defaults = model::project_deadlines::default_reminders(
        store::project_deadlines::STATUS_OPEN,
        row.category.as_deref().and_then(|c| c.parse().ok()),
        &row.authority_kind,
        row.internal_lead_days,
    )
    .unwrap_or_default();
    let own = store::reminders::for_deadline(row.id).await.unwrap_or(None);
    let current = own.clone().unwrap_or_else(|| defaults.clone());
    Ok(ItemDrawerView {
        needs_time: row.hearing.is_some()
            || model::project_deadlines::is_appearance(
                &row.calendar_role,
                row.category.as_deref().and_then(|c| c.parse().ok()),
            ),
        reminders_text: store::reminders::text(&current),
        reminder_choices: store::reminders::choices(&current, &defaults),
        default_reminders_text: Some(store::reminders::text(&defaults)),
        own_reminders: own.is_some(),
        kind: "deadline".into(),
        id: row.id.to_string(),
        title: shown_title(&row),
        description: row.description.clone(),
        tone: tone.slug().into(),
        kind_label: row
            .category
            .as_deref()
            .map_or("Deadline", webapp::project_deadlines::category_label)
            .into(),
        date,
        all_day,
        time: time.map(|t| t.format("%H:%M").to_string()),
        time_zone,
        when,
        matter_code: project.code.clone(),
        matter_name: project.name.clone(),
        owner: person_name(state, row.owner_person_id).await,
        owner_id: row
            .owner_person_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        team: team_choices(state, row.project_id).await?,
        authority_kind: row.authority_kind.clone(),
        authority_text: row.authority.clone(),
        effort: effort(row.effort_minutes).map(|duration| {
            row.effort_source.map_or_else(
                || duration.clone(),
                |source| format!("{duration} · {}", source.label()),
            )
        }),
        effort_hours: Some(effort_hours(row.effort_minutes)),
        authority: (!row.authority.trim().is_empty()).then(|| {
            format!(
                "{} · {}",
                webapp::project_deadlines::authority_kind_label(&row.authority_kind),
                row.authority
            )
        }),
        source_href: row
            .source_document_id
            .map(|doc| format!("/app/projects/{}/documents/{doc}/download", project.code)),
        court_page: (row.is_court_hearing() && row.due_on.is_none())
            .then(|| model::hearing_coverage::hearing_href(row.id)),
        location: row
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.location.clone())
            .filter(|place| !place.trim().is_empty()),
        duration: row
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.duration_minutes)
            .map_or_else(String::new, |minutes| minutes.to_string()),
        category: row
            .category
            .clone()
            .filter(|kind| !matches!(kind.as_str(), "trial_day" | "deposition"))
            .unwrap_or_default(),
        done: row.status == store::project_deadlines::STATUS_COMPLETE,
        deleted: row.status == store::project_deadlines::STATUS_CANCELLED,
        complete: Some(Action {
            href: format!("{base}/complete"),
            fields: Vec::new(),
        }),
        reopen: Some(Action {
            href: format!("{base}/reopen"),
            fields: Vec::new(),
        }),
        google_href: google_href(project.calendar_id.as_deref(), date),
        history: lines,
        csrf: String::new(),
    })
}

async fn task_view(
    state: &ApiState,
    session: &crate::session::SessionData,
    id: Uuid,
) -> Result<ItemDrawerView, ApiError> {
    let pg = pg().await?;
    let task = store::tasks::find_by_id(&pg, id)
        .await
        .map_err(|_| ApiError::NotFound)?;
    visible(state, session, task.project_id).await?;
    let project = project(state, task.project_id).await?;
    let zone = store::projects::calendar_timezone(&state.application_store, &project)
        .await
        .unwrap_or(chrono_tz::America::Los_Angeles);
    let events = store::tasks::list_events(&pg, id).await.unwrap_or_default();
    let mut history = Vec::new();
    for event in events {
        let what = match event.event_kind.as_str() {
            "created" => "Created",
            "assignee_changed" => "Assignee changed",
            "state_changed" => match event
                .after_state
                .get("state")
                .and_then(serde_json::Value::as_str)
            {
                Some("done") => "Marked done",
                Some("in_progress") => "Started",
                _ => "Reopened",
            },
            "details_changed" => "Details changed",
            "deleted" => "Deleted",
            _ => "Changed",
        };
        let what = if event.source.as_deref() == Some("google") {
            format!("{what} · in Google Calendar")
        } else {
            let who = person_name(state, Some(event.actor_person_id)).await;
            let by = who.map(|name| format!(" · {name}")).unwrap_or_default();
            format!("{what}{by}")
        };
        history.push((stamp(event.occurred_at, zone), what));
    }
    let base = format!("/app/projects/{}/tasks/{}", project.code, task.id);
    let reminders = store::reminders::for_task(&pg, task.id)
        .await
        .unwrap_or_default();
    Ok(ItemDrawerView {
        reminders_text: store::reminders::text(&reminders),
        reminder_choices: store::reminders::choices(&reminders, &[]),
        kind: "task".into(),
        id: task.id.to_string(),
        title: task.title.clone(),
        description: task.body.clone(),
        tone: "task".into(),
        kind_label: "Task".into(),
        date: task.due_on,
        all_day: true,
        time: None,
        when: task.due_on.map_or_else(
            || "No date".into(),
            |d| d.format("%A, %B %-d, %Y").to_string(),
        ),
        matter_code: project.code.clone(),
        matter_name: project.name.clone(),
        owner: person_name(state, task.assignee_id).await,
        owner_id: task
            .assignee_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        team: team_choices(state, task.project_id).await?,
        done: task.state == store::tasks::TaskState::Done,
        complete: Some(Action {
            href: format!("{base}/transition"),
            fields: vec![
                ("next_state".into(), "done".into()),
                ("finish".into(), "1".into()),
            ],
        }),
        reopen: Some(Action {
            href: format!("{base}/undo"),
            fields: Vec::new(),
        }),
        google_href: google_href(project.calendar_id.as_deref(), task.due_on),
        history,
        ..ItemDrawerView::default()
    })
}

/// `GET /app/items/{kind}/{id}`: the drawer, as an HTML fragment.
async fn show(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((kind_raw, id)): Path<(String, Uuid)>,
) -> Result<Response, ApiError> {
    let mut view = match kind(&kind_raw)? {
        Kind::Deadline => deadline_view(&state, &session, id).await?,
        Kind::Task => task_view(&state, &session, id).await?,
    };
    view.csrf.clone_from(&session.csrf_token);
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Html(webapp::item_drawer::render(&view)),
    )
        .into_response())
}

/// The drawer's edit form. It is read from the raw body, since its reminder picks repeat one key.
#[derive(Debug, Default)]
pub(crate) struct EditForm {
    title: String,
    description: String,
    date: String,
    time: String,
    all_day: Option<String>,
    effort_hours: Option<String>,
    category: String,
    location: Option<String>,
    duration: String,
    owner: Option<String>,
    authority_kind: String,
    authority: Option<String>,
}

impl EditForm {
    fn read(raw: &[u8]) -> Self {
        let mut form = Self::default();
        for (key, value) in url::form_urlencoded::parse(raw) {
            let value = value.into_owned();
            match key.as_ref() {
                "title" => form.title = value,
                "description" => form.description = value,
                "date" => form.date = value,
                "time" => form.time = value,
                "all_day" => form.all_day = Some(value),
                "effort_hours" => form.effort_hours = Some(value),
                "category" => form.category = value,
                "location" => form.location = Some(value),
                "duration" => form.duration = value,
                "owner" => form.owner = Some(value),
                "authority_kind" => form.authority_kind = value,
                "authority" => form.authority = Some(value),
                _ => {}
            }
        }
        form
    }

    /// The place and length posted for an appearance, when either was. A blank place clears it; a blank length keeps
    /// the one it has.
    fn hearing(&self) -> Result<Option<model::project_deadlines::Hearing>, ApiError> {
        let duration = self.duration.trim();
        let duration_minutes = if duration.is_empty() {
            None
        } else {
            Some(
                duration
                    .parse::<std::num::NonZeroU32>()
                    .ok()
                    .filter(|minutes| minutes.get() <= 1440)
                    .ok_or_else(|| {
                        ApiError::DeadlineInvalid(
                            "Length must be a number of minutes from 1 to 1440.".into(),
                        )
                    })?,
            )
        };
        let location = self
            .location
            .as_deref()
            .map(|place| place.trim().to_string());
        if duration_minutes.is_none() && location.is_none() {
            return Ok(None);
        }
        Ok(Some(model::project_deadlines::Hearing {
            duration_minutes,
            location,
            timezone: None,
            attendance: None,
            appearance: None,
            prep: None,
        }))
    }

    /// The title, description and date every item has.
    fn basics(&self) -> Result<(String, String, Option<NaiveDate>), ApiError> {
        let title = self.title.trim().to_string();
        if title.is_empty() {
            return Err(ApiError::DeadlineInvalid("A title is required.".into()));
        }
        let description = self.description.trim().to_string();
        let date = if self.date.trim().is_empty() {
            None
        } else {
            Some(
                NaiveDate::parse_from_str(self.date.trim(), "%Y-%m-%d").map_err(|_| {
                    ApiError::DeadlineInvalid("That date could not be read.".into())
                })?,
            )
        };
        Ok((title, description, date))
    }

    /// The time of day posted, unless the deadline is all day.
    fn time(&self) -> Result<Option<NaiveTime>, ApiError> {
        let time = self.time.trim();
        if self.all_day.is_some() || time.is_empty() {
            return Ok(None);
        }
        NaiveTime::parse_from_str(time, "%H:%M")
            .map(Some)
            .map_err(|_| ApiError::DeadlineInvalid("That time could not be read.".into()))
    }
}

/// Back to the page the drawer was opened on, its `?item=` included, so the drawer reopens with the saved item.
fn back(headers: &HeaderMap) -> Response {
    Redirect::to(&back_path(headers)).into_response()
}

fn back_path(headers: &HeaderMap) -> String {
    headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<axum::http::Uri>().ok())
        .and_then(|uri| uri.path_and_query().map(ToString::to_string))
        .filter(|path| path.starts_with("/app/"))
        .unwrap_or_else(|| "/app/home".into())
}

/// `POST /app/items/{kind}/{id}/edit`: save the title, description and date.
async fn edit(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((kind_raw, id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    RawForm(raw): RawForm,
) -> Result<Response, ApiError> {
    let form = EditForm::read(&raw);
    let picked = picked_reminders(&raw)?;
    match kind(&kind_raw)? {
        Kind::Deadline => Box::pin(save_deadline(&state, &session, id, &form, picked)).await?,
        Kind::Task => save_task(&state, &session, id, &form, picked).await?,
    }
    Ok(back(&headers))
}

/// The firm's people on a matter, who can own its deadlines and tasks.
async fn matter_team(state: &ApiState, project: Uuid) -> Result<Vec<(Uuid, String)>, ApiError> {
    let ids: Vec<_> =
        store::projects::participations_for_project(&state.application_store, project)
            .await
            .map_err(db_error)?
            .into_iter()
            .filter(|row| {
                !row.is_client_dri
                    && !store::projects::PARTICIPATION_CLIENT_SIDE
                        .contains(&row.participation.as_str())
            })
            .map(|row| row.person_id)
            .collect();
    let mut team: Vec<_> = store::persons::find_by_ids(&state.application_store, &ids)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|person| (person.id, person.name))
        .collect();
    team.sort_by(|a, b| a.1.cmp(&b.1));
    team.dedup();
    Ok(team)
}

/// The team as the edit form offers it.
async fn team_choices(state: &ApiState, project: Uuid) -> Result<Vec<(String, String)>, ApiError> {
    let team = matter_team(state, project).await?;
    Ok(team
        .into_iter()
        .map(|(id, name)| (id.to_string(), name))
        .collect())
}

/// The owner the form chose, when it changes the item's own: someone on the matter, or no one.
async fn posted_owner(
    state: &ApiState,
    project: Uuid,
    form: &EditForm,
    current: Option<Uuid>,
) -> Result<Option<Option<Uuid>>, ApiError> {
    let Some(raw) = form.owner.as_deref() else {
        return Ok(None);
    };
    let refused = || ApiError::DeadlineInvalid("Choose someone on this matter.".into());
    let owner = if raw.is_empty() {
        None
    } else {
        Some(raw.parse::<Uuid>().map_err(|_| refused())?)
    };
    if owner == current {
        return Ok(None);
    }
    if let Some(id) = owner {
        let team = matter_team(state, project).await?;
        if !team.iter().any(|(person, _)| *person == id) {
            return Err(refused());
        }
    }
    Ok(Some(owner))
}

/// Save a deadline's drawer, then its reminders, Google event and focus blocks.
async fn save_deadline(
    state: &ApiState,
    session: &crate::session::SessionData,
    id: Uuid,
    form: &EditForm,
    picked: Option<PickedReminders>,
) -> Result<(), ApiError> {
    let (title, description, date) = form.basics()?;
    let row = store::project_deadlines::find_by_id(&state.application_store, id)
        .await
        .map_err(db_error)?
        .ok_or(ApiError::NotFound)?;
    visible(state, session, row.project_id).await?;
    let date = date.ok_or_else(|| ApiError::DeadlineInvalid("A deadline needs a date.".into()))?;
    let time = form.time()?;
    let category = posted_kind(&form.category, row.category.as_deref())?;
    let (appearance, calendar_role) = role_for(&row, category);
    let (due_at, due_on) = deadline_due(state, &row, appearance, date, time).await?;
    let effort_minutes = posted_effort(form.effort_hours.as_deref())?
        .filter(|minutes| *minutes != row.effort_minutes);
    let row = store::project_deadlines::update_by_lawyer(
        &state.application_store,
        row.project_id,
        id,
        &store::project_deadlines::DeadlinePatch {
            // The drawer shows an untitled deadline under its description or authority; posting that back
            // unchanged leaves it untitled.
            title: (row.title.is_some() || title != shown_title(&row)).then_some(Some(title)),
            description: Some((!description.is_empty()).then_some(description)),
            due_at: Some(due_at),
            due_on,
            hearing: if appearance { form.hearing()? } else { None },
            effort_minutes,
            owner_person_id: posted_owner(state, row.project_id, form, row.owner_person_id).await?,
            authority_kind: (!form.authority_kind.is_empty()
                && form.authority_kind != row.authority_kind)
                .then(|| form.authority_kind.clone()),
            authority: form
                .authority
                .as_deref()
                .map(|authority| authority.trim().to_string())
                .filter(|authority| *authority != row.authority),
            category: category.map(|kind| Some(kind.to_string())),
            calendar_role,
            ..store::project_deadlines::DeadlinePatch::default()
        },
    )
    .await
    .map_err(crate::deadlines_api::map_deadline)?;
    crate::deadlines_api::stamp_history(state, id, session.person_id).await;
    if let Some(picked) = picked {
        save_deadline_reminders(&row, picked, session.person_id).await?;
    }
    crate::deadlines_api::mirror_after_write(state, row.project_id).await;
    // The owner's focus blocks follow a new effort or date at once.
    crate::deadlines_api::apply_calendar_schedule(state, &row, session.person_id).await;
    Ok(())
}

async fn save_task(
    state: &ApiState,
    session: &crate::session::SessionData,
    id: Uuid,
    form: &EditForm,
    picked: Option<PickedReminders>,
) -> Result<(), ApiError> {
    let (title, description, date) = form.basics()?;
    let pg = pg().await?;
    let task = store::tasks::find_by_id(&pg, id)
        .await
        .map_err(|_| ApiError::NotFound)?;
    visible(state, session, task.project_id).await?;
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    // Checked before anything is saved, so a refused assignee leaves the task as it was.
    let assignee = posted_owner(state, task.project_id, form, task.assignee_id).await?;
    store::tasks::update(
        &pg,
        task.project_id,
        id,
        actor,
        &store::tasks::TaskUpdate {
            title: Some(title),
            body: Some(description),
            due_on: date,
            filing: None,
        },
    )
    .await
    .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
    if let Some(assignee) = assignee {
        store::tasks::assign(&pg, id, actor, assignee)
            .await
            .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
    }
    if let Some(picked) = picked {
        let list = picked.list;
        if store::reminders::for_task(&pg, id)
            .await
            .unwrap_or_default()
            != list
        {
            store::reminders::set_for_task(&pg, id, &list, Some(actor))
                .await
                .map_err(ApiError::DeadlineInvalid)?;
        }
    }
    crate::deadlines_api::mirror_after_write(state, task.project_id).await;
    Ok(())
}

/// The reminders the edit form chose: its checked picks plus a custom amount, or a return to the default.
#[derive(Debug, PartialEq, Eq)]
struct PickedReminders {
    list: Vec<i64>,
    reset: bool,
}

/// `None` when the form carried no reminder controls, so an older form leaves reminders alone.
fn picked_reminders(raw: &[u8]) -> Result<Option<PickedReminders>, ApiError> {
    let invalid = |reason: &str| ApiError::DeadlineInvalid(reason.to_string());
    let mut shown = false;
    let mut reset = false;
    let mut list = Vec::new();
    let mut amount = String::new();
    let mut unit = String::new();
    for (key, value) in url::form_urlencoded::parse(raw) {
        match key.as_ref() {
            "reminders_shown" => shown = true,
            "reminders_reset" => reset = true,
            "reminder" => list.push(
                value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| invalid("That reminder could not be read."))?,
            ),
            "reminder_amount" => amount = value.trim().to_string(),
            "reminder_unit" => unit = value.trim().to_string(),
            _ => {}
        }
    }
    if !shown {
        return Ok(None);
    }
    if !amount.is_empty() {
        let n = amount
            .parse::<i64>()
            .map_err(|_| invalid("That reminder could not be read."))?;
        list.push(
            store::reminders::from_amount(n, &unit)
                .ok_or_else(|| invalid("That reminder could not be read."))?,
        );
    }
    let list = store::reminders::clean(&list)
        .map_err(|reason| invalid(&format!("Reminders: {reason}.")))?;
    Ok(Some(PickedReminders { list, reset }))
}

/// A deadline keeps its kind's default until the lawyer picks something else; going back to the default clears its
/// own list.
async fn save_deadline_reminders(
    row: &store::project_deadlines::Deadline,
    picked: PickedReminders,
    actor: Option<Uuid>,
) -> Result<(), ApiError> {
    let own = store::reminders::for_deadline(row.id)
        .await
        .map_err(db_error)?;
    if picked.reset {
        if own.is_some() {
            store::reminders::set_for_deadline(row.id, None, actor)
                .await
                .map_err(crate::deadlines_api::map_deadline)?;
        }
        return Ok(());
    }
    let defaults = model::project_deadlines::default_reminders(
        store::project_deadlines::STATUS_OPEN,
        row.category.as_deref().and_then(|c| c.parse().ok()),
        &row.authority_kind,
        row.internal_lead_days,
    )
    .unwrap_or_default();
    let current = own.clone().unwrap_or_else(|| defaults.clone());
    if store::reminders::clean(&current).is_ok_and(|current| current == picked.list) {
        return Ok(());
    }
    store::reminders::set_for_deadline(row.id, Some(&picked.list), actor)
        .await
        .map_err(crate::deadlines_api::map_deadline)
}

/// An appearance is read the way the store reads it: by its role or category, with or without hearing details.
fn appears(row: &store::project_deadlines::Deadline) -> bool {
    row.hearing.is_some()
        || store::project_deadlines::is_appearance_role(&row.calendar_role, row.category.as_deref())
}

/// The kind the edit form chose, when it changes the deadline's own.
fn posted_kind<'a>(posted: &'a str, current: Option<&str>) -> Result<Option<&'a str>, ApiError> {
    if posted.is_empty() || Some(posted) == current {
        return Ok(None);
    }
    webapp::item_drawer::editable_kinds()
        .any(|(value, _)| *value == posted)
        .then_some(Some(posted))
        .ok_or_else(|| ApiError::DeadlineInvalid("Choose a kind of deadline.".into()))
}

/// Whether the deadline is an appearance under its new kind, and its new calendar role when that changes.
fn role_for(
    row: &store::project_deadlines::Deadline,
    category: Option<&str>,
) -> (bool, Option<String>) {
    let appearance = category.map_or_else(
        || appears(row),
        |kind| store::project_deadlines::is_appearance_role("firm", Some(kind)),
    );
    let role = (appearance != appears(row))
        .then(|| if appearance { "hearing" } else { "firm" }.to_string());
    (appearance, role)
}

/// The stored due fields for a new date and optional time. A hearing keeps an instant in the matter's zone; any other
/// deadline is a day, all day or with a cutoff time.
async fn deadline_due(
    state: &ApiState,
    row: &store::project_deadlines::Deadline,
    appearance: bool,
    date: NaiveDate,
    time: Option<NaiveTime>,
) -> Result<(String, Option<store::project_deadlines::DueOn>), ApiError> {
    due_on_matter(
        state,
        row.project_id,
        store::project_deadlines::DeadlineIdentity::Id(row.id),
        appearance,
        date,
        time,
    )
    .await
}

/// A deadline's date as the drawer and calendar post it, on its matter: an appearance at its time in the matter's
/// zone; anything else all day, or at its time as a cutoff.
pub(crate) async fn due_on_matter(
    state: &ApiState,
    project_id: Uuid,
    identity: store::project_deadlines::DeadlineIdentity<'_>,
    appearance: bool,
    date: NaiveDate,
    time: Option<NaiveTime>,
) -> Result<(String, Option<store::project_deadlines::DueOn>), ApiError> {
    use store::project_deadlines::DueOnInput;
    let (at, on) = match (appearance, time) {
        (true, None) => {
            return Err(ApiError::DeadlineInvalid(
                "A hearing or other appearance needs a time.".into(),
            ))
        }
        (true, Some(time)) => {
            let project = project(state, project_id).await?;
            let zone = store::projects::calendar_timezone(&state.application_store, &project)
                .await
                .map_err(db_error)?;
            let at = zone
                .from_local_datetime(&date.and_time(time))
                .earliest()
                .ok_or_else(|| {
                    ApiError::DeadlineInvalid("That time does not exist on that day.".into())
                })?;
            (Some(at.to_rfc3339()), None)
        }
        (_, cutoff) => (
            None,
            Some(DueOnInput {
                date,
                timezone: None,
                cutoff,
            }),
        ),
    };
    store::project_deadlines::resolve_due(
        &state.application_store,
        project_id,
        identity,
        at.as_deref(),
        on,
    )
    .await
    .map_err(crate::deadlines_api::map_deadline)
}

/// `POST /app/items/{kind}/{id}/delete`: delete the item. A deadline is cancelled, so it leaves every view and its
/// matter's Google Calendar; a task is soft-deleted. Both keep their history.
async fn delete(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((kind_raw, id)): Path<(String, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    match kind(&kind_raw)? {
        Kind::Deadline => {
            let row = store::project_deadlines::find_by_id(&state.application_store, id)
                .await
                .map_err(db_error)?
                .ok_or(ApiError::NotFound)?;
            visible(&state, &session, row.project_id).await?;
            if row.status != store::project_deadlines::STATUS_CANCELLED {
                store::project_deadlines::cancel(&state.application_store, row.project_id, id)
                    .await
                    .map_err(crate::deadlines_api::map_deadline)?;
                crate::deadlines_api::stamp_history(&state, id, session.person_id).await;
            }
            crate::deadlines_api::mirror_after_write(&state, row.project_id).await;
        }
        Kind::Task => {
            let pg = pg().await?;
            let task = store::tasks::find_by_id(&pg, id)
                .await
                .map_err(|_| ApiError::NotFound)?;
            visible(&state, &session, task.project_id).await?;
            let actor = session.person_id.ok_or(ApiError::Forbidden)?;
            store::tasks::delete(&pg, task.project_id, id, actor)
                .await
                .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
            crate::deadlines_api::mirror_after_write(&state, task.project_id).await;
        }
    }
    // The drawer closes: back to the page without its `?item=`.
    let mut url = url::Url::parse(&format!("http://x{}", back_path(&headers))).map_err(db_error)?;
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != "item")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.query_pairs_mut().clear().extend_pairs(kept);
    let mut path = url.path().to_string();
    if let Some(query) = url.query().filter(|q| !q.is_empty()) {
        path = format!("{path}?{query}");
    }
    Ok(Redirect::to(&path).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_reads_in_hours_and_minutes() {
        assert_eq!(effort(0), None);
        assert_eq!(effort(30), Some("30 min".into()));
        assert_eq!(effort(120), Some("2 h".into()));
        assert_eq!(effort(90), Some("1 h 30 min".into()));
    }

    #[test]
    fn the_google_link_opens_the_matter_calendar_on_the_day() {
        assert_eq!(
            google_href(Some("c_abc@calendar.example.test"), NaiveDate::from_ymd_opt(2026, 11, 5)).as_deref(),
            Some("https://calendar.google.com/calendar/r/day/2026/11/5?cid=c_abc%40calendar.example.test")
        );
        assert_eq!(google_href(None, None), None);
    }

    fn row(due_at: &str, calendar_role: &str) -> store::project_deadlines::Deadline {
        store::project_deadlines::Deadline {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            title: None,
            description: None,
            due_at: due_at.into(),
            due_on: None,
            hearing: None,
            effort_minutes: 0,
            effort_source: None,
            filing: None,
            authority_kind: "lawyer_set".into(),
            authority: "Scheduling order".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: None,
            status: store::project_deadlines::STATUS_OPEN.into(),
            calendar_role: calendar_role.into(),
            category: None,
            internal_lead_days: None,
            client_lead_days: None,
            replay_key: None,
            inserted_at: String::new(),
            updated_at: String::new(),
            calendar_sequence: None,
            calendar_review_pending: false,
            satisfied_by_efiling_id: None,
        }
    }

    #[test]
    fn a_civil_due_date_reads_as_its_day_with_or_without_a_cutoff() {
        let zone = chrono_tz::America::Los_Angeles;
        let clocks = DeadlineClocks::calendar_only(zone);
        let date = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let mut all_day = row("2026-11-02T00:00:00Z", "deadline");
        all_day.due_on = Some(store::project_deadlines::DueOn {
            date,
            timezone: zone,
            cutoff: None,
        });
        let (day, is_all_day, cutoff, when) = deadline_when(&all_day, &clocks);
        assert_eq!(day, Some(date));
        assert!(is_all_day);
        assert_eq!(cutoff, None);
        assert_eq!(when, "Monday, November 2, 2026 · All day");

        let five = NaiveTime::from_hms_opt(17, 0, 0).unwrap();
        let mut with_cutoff = all_day.clone();
        with_cutoff.due_on.as_mut().unwrap().cutoff = Some(five);
        let (day, is_all_day, cutoff, when) = deadline_when(&with_cutoff, &clocks);
        assert_eq!(day, Some(date));
        assert!(!is_all_day);
        assert_eq!(cutoff, Some(five));
        assert!(
            when.starts_with("Monday, November 2, 2026 · 5:00 PM "),
            "{when}"
        );

        // Clocks go forward past this cutoff, so it names no zone.
        let skipped = with_cutoff.due_on.as_mut().unwrap();
        skipped.date = NaiveDate::from_ymd_opt(2027, 3, 14).unwrap();
        skipped.cutoff = NaiveTime::from_hms_opt(2, 30, 0);
        assert_eq!(
            deadline_when(&with_cutoff, &clocks).3,
            "Sunday, March 14, 2027 · 2:30 AM"
        );
    }

    #[test]
    fn an_appearance_shows_when_its_slot_ends_and_other_instants_do_not() {
        let zone = chrono_tz::America::Los_Angeles;
        let clocks = DeadlineClocks::calendar_only(zone);
        let hearing = row("2026-11-02T17:30:00Z", "hearing");
        let (day, is_all_day, time, when) = deadline_when(&hearing, &clocks);
        assert_eq!(day, NaiveDate::from_ymd_opt(2026, 11, 2));
        assert!(!is_all_day);
        assert_eq!(time, NaiveTime::from_hms_opt(9, 30, 0));
        assert!(
            when.starts_with("Monday, November 2, 2026 · 9:30 AM – 11:00 AM "),
            "{when}"
        );

        let mut short = hearing.clone();
        short.hearing = Some(store::project_deadlines::Hearing {
            timezone: None,
            duration_minutes: std::num::NonZeroU32::new(30),
            location: None,
            attendance: None,
            appearance: None,
            prep: None,
        });
        assert!(deadline_when(&short, &clocks)
            .3
            .contains("9:30 AM – 10:00 AM"));

        let filing = row("2026-11-02T17:30:00Z", "deadline");
        let when = deadline_when(&filing, &clocks).3;
        assert!(
            when.starts_with("Monday, November 2, 2026 · 9:30 AM "),
            "{when}"
        );
        assert!(!when.contains('–'), "{when}");
    }

    #[test]
    fn an_unreadable_instant_is_shown_as_stored() {
        let broken = row("sometime next week", "deadline");
        assert_eq!(
            deadline_when(&broken, &DeadlineClocks::calendar_only(chrono_tz::UTC)),
            (None, true, None, "sometime next week".to_string())
        );
    }

    #[test]
    fn the_shown_title_falls_back_to_the_description_then_the_authority() {
        let mut deadline = row("2026-11-02T17:30:00Z", "deadline");
        assert_eq!(shown_title(&deadline), "Scheduling order");
        deadline.title = Some("  ".into());
        deadline.description = Some("Answer the complaint".into());
        assert_eq!(shown_title(&deadline), "Answer the complaint");
        deadline.title = Some("Opposition".into());
        assert_eq!(shown_title(&deadline), "Opposition");
    }

    #[test]
    fn a_stamp_reads_in_the_matter_zone() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-02T17:05:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            stamp(at, chrono_tz::America::New_York),
            "Nov 2, 2026, 12:05 PM"
        );
    }

    #[test]
    fn only_deadlines_and_tasks_have_drawers() {
        assert_eq!(kind("deadline").ok(), Some(Kind::Deadline));
        assert_eq!(kind("task").ok(), Some(Kind::Task));
        assert!(kind("invoice").is_err());
    }
}

#[cfg(test)]
mod reminder_form_tests {
    use super::*;

    #[test]
    fn effort_is_edited_in_hours_and_saved_in_minutes() {
        assert_eq!(effort_hours(240), "4");
        assert_eq!(effort_hours(30), "0.5");
        assert_eq!(effort_hours(75), "1.25");
        assert_eq!(effort_hours(0), "0");
        assert_eq!(posted_effort(Some("4")).unwrap(), Some(240));
        assert_eq!(posted_effort(Some(" 1.25 ")).unwrap(), Some(75));
        assert_eq!(posted_effort(Some("0")).unwrap(), Some(0));
        assert_eq!(posted_effort(Some("")).unwrap(), None);
        assert_eq!(posted_effort(None).unwrap(), None);
        for bad in ["-1", "241", "four", "NaN", "inf"] {
            assert!(posted_effort(Some(bad)).is_err(), "{bad}");
        }
        let form = EditForm::read(b"title=Answer&effort_hours=2.5");
        assert_eq!(form.effort_hours.as_deref(), Some("2.5"));
    }

    #[test]
    fn the_edit_form_reads_its_reminder_picks_and_custom_time() {
        let raw = b"title=Answer&reminders_shown=1&reminder=10080&reminder=1440&reminder_amount=2&reminder_unit=hours";
        assert_eq!(
            picked_reminders(raw).unwrap(),
            Some(PickedReminders {
                list: vec![10_080, 1_440, 120],
                reset: false
            })
        );
        assert_eq!(EditForm::read(raw).title, "Answer");
        assert_eq!(
            picked_reminders(b"title=Answer").unwrap(),
            None,
            "an older form leaves reminders alone"
        );
        assert_eq!(
            picked_reminders(b"reminders_shown=1&reminders_reset=1").unwrap(),
            Some(PickedReminders {
                list: Vec::new(),
                reset: true
            })
        );
        assert!(
            picked_reminders(b"reminders_shown=1&reminder_amount=5&reminder_unit=weeks").is_err()
        );
        for unreadable in [
            b"reminders_shown=1&reminder=soon".as_slice(),
            b"reminders_shown=1&reminder_amount=two&reminder_unit=hours",
            b"reminders_shown=1&reminder_amount=2&reminder_unit=fortnights",
        ] {
            assert!(picked_reminders(unreadable).is_err());
        }
        assert!(picked_reminders(
            b"reminders_shown=1&reminder=1&reminder=2&reminder=3&reminder=4&reminder=5&reminder=6"
        )
        .is_err());
    }
}

#[cfg(test)]
pub(crate) mod drawer_tests {
    use super::*;
    use crate::session::SessionData;
    use axum::body::to_bytes;

    async fn page(state: &ApiState, session: &SessionData, kind: &str, id: Uuid) -> String {
        let response = show(
            State(state.clone()),
            LawyerSession(session.clone()),
            Path((kind.into(), id)),
        )
        .await
        .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    async fn save(
        state: &ApiState,
        session: &SessionData,
        item: (&str, Uuid),
        body: &'static str,
    ) -> Result<Response, ApiError> {
        Box::pin(edit(
            State(state.clone()),
            LawyerSession(session.clone()),
            Path((item.0.into(), item.1)),
            HeaderMap::new(),
            RawForm(axum::body::Bytes::from_static(body.as_bytes())),
        ))
        .await
    }

    fn new_task(title: &str) -> store::tasks::NewProjectTask {
        store::tasks::NewProjectTask {
            title: title.into(),
            body: None,
            assignee_id: None,
            due_on: None,
            filing: None,
        }
    }

    pub(crate) fn new_deadline(
        project: Uuid,
        (category, role): (&str, &str),
        due_at: &str,
    ) -> store::project_deadlines::NewDeadline {
        store::project_deadlines::NewDeadline {
            project_id: project,
            title: Some("Synthetic item".into()),
            description: None,
            due_at: due_at.into(),
            due_on: None,
            hearing: None,
            effort_minutes: None,
            filing: None,
            authority_kind: "internal".into(),
            authority: "Set by the lawyer".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: None,
            calendar_role: role.into(),
            category: Some(category.into()),
            internal_lead_days: None,
            client_lead_days: None,
            replay_key: None,
        }
    }

    /// The task drawer says who changed what, and shows a task without a day as having none.
    #[tokio::test]
    async fn a_task_drawer_tells_its_history_in_words() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Drawer matter",
                "drawer-lawyer@example.test",
            )
            .await;
            let actor = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let task = store::tasks::create(&pg, project.id, actor, &new_task("Synthetic task"))
                .await
                .unwrap();
            let shown = page(&state, &session, "task", task.id).await;
            assert!(shown.contains("No date"));
            store::tasks::transition(&pg, task.id, actor, store::tasks::TaskState::InProgress)
                .await
                .unwrap();
            store::tasks::complete_from_google(&pg, project.id, task.id, "Synthetic note")
                .await
                .unwrap();
            store::tasks::undo_done(&pg, task.id, actor).await.unwrap();
            for kind in ["deleted", "blocker_noted"] {
                sqlx::query(
                    "INSERT INTO project_task_events
                     (id, project_task_id, actor_person_id, event_kind, after_state, occurred_at)
                     VALUES ($1, $2, $3, $4, '{}', now())",
                )
                .bind(Uuid::now_v7())
                .bind(task.id)
                .bind(actor)
                .bind(kind)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let shown = page(&state, &session, "task", task.id).await;
            for line in [
                "Deleted · ",
                "Changed · ",
                "Started · ",
                "Marked done · in Google Calendar",
                "Reopened · ",
            ] {
                assert!(shown.contains(line));
            }
            let away = Box::pin(async {
                let path = Path(("task".into(), task.id));
                let lost = show(State(state.clone()), LawyerSession(session.clone()), path).await;
                matches!(lost, Err(ApiError::Db(_)))
            });
            assert!(store::faulty_postgres::refused_while_unavailable(&pg, away).await);
            store::tasks::delete(&pg, project.id, task.id, actor)
                .await
                .unwrap();
            let gone = show(
                State(state),
                LawyerSession(session),
                Path(("task".into(), task.id)),
            )
            .await;
            assert!(matches!(gone, Err(ApiError::NotFound)));
        })
        .await;
    }

    /// Picking the reminders a deadline already has changes nothing, and
    /// returning to the default clears its own list.
    #[tokio::test]
    async fn deadline_reminders_keep_reset_and_refuse_a_missing_hour() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Reminder matter",
                "reminder-lawyer@example.test",
            )
            .await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let mut new = new_deadline(project.id, ("consult", "hearing"), "2031-03-10T14:00:00Z");
            new.hearing = Some(store::project_deadlines::Hearing {
                timezone: Some(chrono_tz::America::New_York),
                duration_minutes: None,
                location: None,
                attendance: None,
                appearance: None,
                prep: None,
            });
            let row = store::project_deadlines::create(&db, &new).await.unwrap();
            let picked = |list: Vec<i64>, reset: bool| PickedReminders { list, reset };
            let set = |picked| save_deadline_reminders(&row, picked, session.person_id);
            set(picked(vec![45], false)).await.unwrap();
            assert_eq!(
                store::reminders::for_deadline(row.id).await.unwrap(),
                Some(vec![45])
            );
            set(picked(vec![45], false)).await.unwrap();
            assert_eq!(
                store::reminders::for_deadline(row.id).await.unwrap(),
                Some(vec![45])
            );
            for _ in 0..2 {
                set(picked(Vec::new(), true)).await.unwrap();
                assert_eq!(store::reminders::for_deadline(row.id).await.unwrap(), None);
            }

            // Clocks go forward past 2:30 on this day.
            let refused = save(
                &state,
                &session,
                ("deadline", row.id),
                "title=Synthetic&date=2031-03-09&time=02:30",
            )
            .await;
            assert!(matches!(
                refused,
                Err(ApiError::DeadlineInvalid(message)) if message.contains("does not exist")
            ));
        })
        .await;
    }

    /// A task's edit saves its picked reminders once and refuses a title the
    /// store will not hold.
    #[tokio::test]
    async fn a_task_edit_saves_its_reminders_and_reports_a_refused_write() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Task matter",
                "task-lawyer@example.test",
            )
            .await;
            let actor = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let task = store::tasks::create(&pg, project.id, actor, &new_task("Synthetic task"))
                .await
                .unwrap();
            let item = ("task", task.id);
            let body = "title=Renamed&date=2031-03-04&reminders_shown=1&reminder=1440";
            for _ in 0..2 {
                save(&state, &session, item, body).await.unwrap();
                assert_eq!(
                    store::reminders::for_task(&pg, task.id).await.unwrap(),
                    [1_440]
                );
            }
            store::test_support::refuse_writes(&pg, "project_task").await;
            let refused = save(&state, &session, item, "title=Again&date=2031-03-05").await;
            assert!(matches!(refused, Err(ApiError::DeadlineInvalid(_))));
            let deleted = Box::pin(delete(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(("task".into(), task.id)),
                HeaderMap::new(),
            ))
            .await;
            assert!(matches!(deleted, Err(ApiError::DeadlineInvalid(_))));
            store::test_support::accept_writes(&pg, "project_task").await;
            let kept = store::tasks::find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(kept.title, "Renamed");
        })
        .await;
    }

    /// A deadline's drawer saves what it can hold, refuses the rest before
    /// anything changes, and never reads a failed store as an empty one.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One appearance walked through every field of its drawer.
    async fn a_deadline_edit_saves_its_owner_length_and_authority_or_refuses() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Edited matter",
                "edit-lawyer@example.test",
            )
            .await;
            let lawyer = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let mut new = new_deadline(project.id, ("consult", "hearing"), "2031-03-10T14:00:00Z");
            let source = store::test_support::seed_body_asset(&db, b"synthetic notice").await;
            sqlx::query("UPDATE asset SET project_id=$1 WHERE id=$2")
                .bind(project.id)
                .bind(source)
                .execute(pg.pool())
                .await
                .unwrap();
            new.source_document_id = Some(source);
            let row = store::project_deadlines::create(&db, &new).await.unwrap();
            let item = ("deadline", row.id);
            let read = || async {
                store::project_deadlines::find_by_id(&db, row.id)
                    .await
                    .unwrap()
                    .unwrap()
            };
            for (body, reason) in [
                ("title=Edited&date=2031-03-11&time=09:00&owner=someone", "on this matter"),
                (
                    "title=Edited&date=2031-03-11&time=09:00&owner=0190a5b0-0000-7000-8000-000000000001",
                    "on this matter",
                ),
                ("title=Edited&date=2031-03-11&time=09:00&duration=1441", "1 to 1440"),
                ("title=Edited&date=2031-03-11&time=09:00&duration=long", "1 to 1440"),
                ("title=Edited&date=2031-03-11", "needs a time"),
                ("title=Edited&date=2031-03-11&time=noon", "time could not be read"),
                ("title=Edited&date=soon", "date could not be read"),
                ("title=Edited", "needs a date"),
            ] {
                let refused = save(&state, &session, item, body).await;
                assert!(matches!(
                    refused,
                    Err(ApiError::DeadlineInvalid(message)) if message.contains(reason)
                ));
            }
            assert_eq!(read().await.title.as_deref(), Some("Synthetic item"));

            let body: &'static str = Box::leak(
                format!(
                    "title=Edited&date=2031-03-11&time=09:00&duration=45&location=Room+1&owner={lawyer}\
                     &authority_kind=court_order&authority=Synthetic+order&effort_hours=2\
                     &reminders_shown=1&reminder=1440"
                )
                .into_boxed_str(),
            );
            for _ in 0..2 {
                save(&state, &session, item, body).await.unwrap();
                let saved = read().await;
                assert_eq!(saved.owner_person_id, Some(lawyer));
                assert_eq!(saved.authority_kind, "court_order");
                assert_eq!(saved.authority, "Synthetic order");
                assert_eq!(saved.effort_minutes, 120);
                let length = saved.hearing.unwrap().duration_minutes;
                assert_eq!(length.map(std::num::NonZeroU32::get), Some(45));
                assert_eq!(
                    store::reminders::for_deadline(row.id).await.unwrap(),
                    Some(vec![1_440])
                );
            }
            sqlx::query("UPDATE project_deadlines SET effort_source=NULL WHERE id=$1")
                .bind(row.id)
                .execute(pg.pool())
                .await
                .unwrap();
            // The court's zone only words the time, so losing it still opens the drawer.
            let rename = |sql: &'static str| sqlx::query(sql).execute(pg.pool());
            rename("ALTER TABLE \"case\" RENAME TO hidden_case")
                .await
                .unwrap();
            let shown = page(&state, &session, "deadline", row.id).await;
            rename("ALTER TABLE hidden_case RENAME TO \"case\"")
                .await
                .unwrap();
            assert!(shown.contains("2 h"));
            assert!(shown.contains(&format!("/documents/{source}/download")));

            // An appearance changed to a filing leaves the hearing calendar.
            let filing = "title=Edited&date=2031-03-12&all_day=1&category=court&owner=";
            save(&state, &session, item, filing).await.unwrap();
            let saved = read().await;
            assert_eq!(saved.calendar_role, "firm");
            assert_eq!(saved.owner_person_id, None);
            assert!(saved.due_on.unwrap().cutoff.is_none());

            store::test_support::hide_table(&pg, "project_deadlines").await;
            let unread = show(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(("deadline".into(), row.id)),
            )
            .await;
            let unsaved = save(&state, &session, item, filing).await;
            store::test_support::restore_table(&pg, "project_deadlines").await;
            assert!(matches!(unread, Err(ApiError::Db(_))));
            assert!(matches!(unsaved, Err(ApiError::Db(_))));

            // A deadline deletes to a cancelled row, and the drawer closes.
            let mut headers = HeaderMap::new();
            headers.insert(
                header::REFERER,
                "http://localhost/app/calendar?mode=week&item=deadline:1".parse().unwrap(),
            );
            for _ in 0..2 {
                let closed = Box::pin(delete(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path(("deadline".into(), row.id)),
                    headers.clone(),
                ))
                .await
                .unwrap();
                assert_eq!(closed.headers()[header::LOCATION], "/app/calendar?mode=week");
                assert_eq!(read().await.status, store::project_deadlines::STATUS_CANCELLED);
            }
        })
        .await;
    }

    /// A task's assignee is someone on its matter, and a refused assignment is
    /// reported.
    #[tokio::test]
    async fn a_task_is_assigned_only_to_someone_on_its_matter() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Assigned matter",
                "assign-lawyer@example.test",
            )
            .await;
            let lawyer = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let task = store::tasks::create(&pg, project.id, lawyer, &new_task("Synthetic task"))
                .await
                .unwrap();
            let item = ("task", task.id);
            let refused = save(&state, &session, item, "title=Renamed&owner=someone").await;
            assert!(matches!(refused, Err(ApiError::DeadlineInvalid(_))));
            let kept = store::tasks::find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(kept.title, "Synthetic task");
            let body: &'static str =
                Box::leak(format!("title=Renamed&owner={lawyer}").into_boxed_str());
            for _ in 0..2 {
                save(&state, &session, item, body).await.unwrap();
                let saved = store::tasks::find_by_id(&pg, task.id).await.unwrap();
                assert_eq!(saved.assignee_id, Some(lawyer));
            }
            store::test_support::hide_table(&pg, "project_task").await;
            let unread = save(&state, &session, item, body).await;
            store::test_support::restore_table(&pg, "project_task").await;
            assert!(matches!(unread, Err(ApiError::NotFound)));

            // The assignee leaves the task between its save and its assignment.
            store::tasks::assign(&pg, task.id, lawyer, None)
                .await
                .unwrap();
            let mut left = state.clone();
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "SELECT id FROM person_project_role WHERE project_id=$1 AND person_id=$2",
                "DELETE FROM person_project_role",
                &mut |db, _| {
                    left.application_store = db;
                    let (state, session) = (left.clone(), session.clone());
                    Box::pin(async move {
                        let saved = save(&state, &session, item, body).await;
                        matches!(saved, Err(ApiError::DeadlineInvalid(_)))
                    })
                },
            )
            .await;
            assert!(refused);
        })
        .await;
    }

    #[test]
    fn a_calendar_link_without_a_day_opens_the_calendar_itself() {
        assert_eq!(
            google_href(Some("sample"), None).as_deref(),
            Some("https://calendar.google.com/calendar/r?cid=sample")
        );
    }
}
