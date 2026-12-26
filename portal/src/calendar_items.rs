//! The Calendar page's direct edits (Waleed, 2026-12-05: the calendar works like a small Google Calendar). Dragging a
//! deadline or task to another day or time moves it, dragging an appearance's edge changes its length, and clicking
//! an empty slot opens a drawer that creates a deadline or task there. Each change is saved at once, recorded in the
//! item's history, and reaches the matter's Google Calendar through the mirror. A lawyer's own edit takes effect at
//! once, court dates included: lawyers keep full control.

use axum::extract::{Path, Query, RawForm, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{NaiveDate, NaiveTime};
use uuid::Uuid;
use webapp::item_drawer::{NewItemView, NEW_AUTHORITY_KINDS, NEW_DEADLINE_KINDS};

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::item_drawer::{db_error, due_on_matter, pg, visible};

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/app/items/new", get(new_form).post(create))
        .route("/app/items/{kind}/{id}/move", post(move_item))
}

/// The longest an appearance may be dragged to: a full day.
const MAX_MINUTES: u32 = 24 * 60;

fn invalid(message: &str) -> ApiError {
    ApiError::DeadlineInvalid(message.into())
}

fn read_date(raw: &str) -> Result<NaiveDate, ApiError> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .map_err(|_| invalid("That date could not be read."))
}

fn read_time(raw: &str) -> Result<Option<NaiveTime>, ApiError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    NaiveTime::parse_from_str(raw, "%H:%M")
        .map(Some)
        .map_err(|_| invalid("That time could not be read."))
}

/// Where the calendar dropped an item: its day, its time unless it went to the all-day row, and an appearance's new
/// length when its edge was dragged.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MoveForm {
    date: NaiveDate,
    time: Option<NaiveTime>,
    minutes: Option<u32>,
}

impl MoveForm {
    fn read(raw: &[u8]) -> Result<Self, ApiError> {
        let (mut date, mut time, mut minutes) = (None, String::new(), None);
        for (key, value) in url::form_urlencoded::parse(raw) {
            match key.as_ref() {
                "date" => date = Some(read_date(&value)?),
                "time" => time = value.into_owned(),
                "minutes" if !value.trim().is_empty() => {
                    let parsed = value
                        .trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|m| (15..=MAX_MINUTES).contains(m))
                        .ok_or_else(|| invalid("A length must be from 15 minutes to a day."))?;
                    minutes = Some(parsed);
                }
                _ => {}
            }
        }
        Ok(Self {
            date: date.ok_or_else(|| invalid("A move needs a date."))?,
            time: read_time(&time)?,
            minutes,
        })
    }
}

/// `POST /app/items/{kind}/{id}/move`: the calendar's drag. Answers 204, or 400 saying why.
async fn move_item(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((kind, id)): Path<(String, Uuid)>,
    RawForm(raw): RawForm,
) -> Result<Response, ApiError> {
    let form = MoveForm::read(&raw)?;
    match kind.as_str() {
        "deadline" => {
            let row = store::project_deadlines::find_by_id(&state.application_store, id)
                .await
                .map_err(db_error)?
                .ok_or(ApiError::NotFound)?;
            visible(&state, &session, row.project_id).await?;
            if row.status != store::project_deadlines::STATUS_OPEN {
                return Err(invalid("A finished or deleted deadline stays where it is."));
            }
            let appearance = row.hearing.is_some()
                || store::project_deadlines::is_appearance_role(
                    &row.calendar_role,
                    row.category.as_deref(),
                );
            // A dated deadline moved to another day keeps its own cutoff; one dropped on the all-day row from a time
            // takes the matter's default.
            let time = form.time.or_else(|| {
                (!appearance)
                    .then(|| row.due_on.as_ref().and_then(|on| on.cutoff))
                    .flatten()
            });
            let (due_at, due_on) = due_on_matter(
                &state,
                row.project_id,
                store::project_deadlines::DeadlineIdentity::Id(row.id),
                appearance,
                form.date,
                time,
            )
            .await?;
            let hearing = form.minutes.filter(|_| appearance).map(|minutes| {
                let mut hearing = row.hearing.clone().unwrap_or_default();
                hearing.duration_minutes = std::num::NonZeroU32::new(minutes);
                hearing
            });
            let row = store::project_deadlines::update_by_lawyer(
                &state.application_store,
                row.project_id,
                id,
                &store::project_deadlines::DeadlinePatch {
                    due_at: Some(due_at),
                    due_on,
                    hearing,
                    ..store::project_deadlines::DeadlinePatch::default()
                },
            )
            .await
            .map_err(crate::deadlines_api::map_deadline)?;
            crate::deadlines_api::stamp_history(&state, id, session.person_id).await;
            crate::deadlines_api::mirror_after_write(&state, row.project_id).await;
            crate::deadlines_api::apply_calendar_schedule(&state, &row, session.person_id).await;
        }
        "task" => {
            let pg = pg().await?;
            let task = store::tasks::find_by_id(&pg, id)
                .await
                .map_err(|_| ApiError::NotFound)?;
            visible(&state, &session, task.project_id).await?;
            if task.state == store::tasks::TaskState::Done {
                return Err(invalid("A finished task stays where it is."));
            }
            let actor = session.person_id.ok_or(ApiError::Forbidden)?;
            store::tasks::update(
                &pg,
                task.project_id,
                id,
                actor,
                &store::tasks::TaskUpdate {
                    due_on: Some(form.date),
                    ..store::tasks::TaskUpdate::default()
                },
            )
            .await
            .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
            crate::deadlines_api::mirror_after_write(&state, task.project_id).await;
        }
        _ => return Err(ApiError::NotFound),
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The new-item drawer's address: the clicked day and time, and the matter chosen on the calendar.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct NewQuery {
    date: Option<String>,
    time: Option<String>,
    matter: Option<String>,
}

/// `GET /app/items/new?date=&time=&matter=`: the drawer for a new deadline or task.
async fn new_form(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Query(query): Query<NewQuery>,
) -> Result<Response, ApiError> {
    let date = query
        .date
        .as_deref()
        .and_then(|raw| read_date(raw).ok())
        .unwrap_or_else(|| chrono::Utc::now().date_naive());
    let time = query
        .time
        .as_deref()
        .and_then(|raw| read_time(raw).ok().flatten())
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let mut matters: Vec<(String, String)> = store::access::active_participating_projects(
        &state.application_store,
        session.person_id,
        session.role,
    )
    .await
    .map_err(ApiError::Db)?
    .into_iter()
    .map(|project| (project.code, project.name))
    .collect();
    matters.sort_by_key(|matter| matter.1.to_lowercase());
    let matter = query
        .matter
        .filter(|code| matters.iter().any(|(c, _)| c == code))
        .unwrap_or_default();
    let view = NewItemView {
        csrf: session.csrf_token.clone(),
        matters,
        matter,
        date: date.to_string(),
        time,
    };
    Ok(Html(webapp::item_drawer::render_new(&view)).into_response())
}

/// What the new-item drawer posted.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NewForm {
    kind: String,
    matter: String,
    title: String,
    date: String,
    time: String,
    all_day: bool,
    category: String,
    authority_kind: String,
    authority: String,
}

impl NewForm {
    fn read(raw: &[u8]) -> Self {
        let mut form = Self::default();
        for (key, value) in url::form_urlencoded::parse(raw) {
            let value = value.trim().to_string();
            match key.as_ref() {
                "kind" => form.kind = value,
                "matter" => form.matter = value,
                "title" => form.title = value,
                "date" => form.date = value,
                "time" => form.time = value,
                "all_day" => form.all_day = true,
                "category" => form.category = value,
                "authority_kind" => form.authority_kind = value,
                "authority" => form.authority = value,
                _ => {}
            }
        }
        form
    }
}

/// A new deadline's category, role and authority, checked: the kinds the drawer offers, a time for an appearance, and
/// a source for anything but the firm's own date.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NewDeadlineKind {
    category: String,
    calendar_role: &'static str,
    authority_kind: String,
    authority: String,
    appearance: bool,
}

pub(crate) fn new_deadline_kind(form: &NewForm) -> Result<NewDeadlineKind, ApiError> {
    let category = form.category.as_str();
    if !NEW_DEADLINE_KINDS
        .iter()
        .any(|(value, _)| *value == category)
    {
        return Err(invalid("Choose a kind of deadline."));
    }
    let authority_kind = if form.authority_kind.is_empty() {
        "internal"
    } else {
        form.authority_kind.as_str()
    };
    if !NEW_AUTHORITY_KINDS
        .iter()
        .any(|(value, _)| *value == authority_kind)
    {
        return Err(invalid("Choose what the deadline rests on."));
    }
    let appearance = store::project_deadlines::is_appearance_role("firm", Some(category));
    let authority = if form.authority.is_empty() {
        if authority_kind != "internal" {
            return Err(invalid("Name the rule, order or source it rests on."));
        }
        "Set on the Navigator calendar".to_string()
    } else {
        form.authority.clone()
    };
    Ok(NewDeadlineKind {
        category: category.to_string(),
        calendar_role: if appearance { "hearing" } else { "firm" },
        authority_kind: authority_kind.to_string(),
        authority,
        appearance,
    })
}

/// `POST /app/items/new`: create the deadline or task, then reopen the page with its drawer.
async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    headers: HeaderMap,
    RawForm(raw): RawForm,
) -> Result<Response, ApiError> {
    let form = NewForm::read(&raw);
    if form.title.is_empty() {
        return Err(invalid("A title is required."));
    }
    if form.title.chars().count() > 300 {
        return Err(invalid("A title is at most 300 characters."));
    }
    let date = read_date(&form.date)?;
    let project = store::projects::find_by_code(&state.application_store, &form.matter)
        .await
        .map_err(db_error)?
        .ok_or_else(|| invalid("Choose a matter."))?;
    visible(&state, &session, project.id).await?;
    if store::projects::active_project_ids(std::slice::from_ref(&project))
        .await
        .map_err(ApiError::Db)?
        .is_empty()
    {
        return Err(invalid("Choose an active matter."));
    }
    let key = if form.kind == "task" {
        let pg = pg().await?;
        let actor = session.person_id.ok_or(ApiError::Forbidden)?;
        let task = store::tasks::create(
            &pg,
            project.id,
            actor,
            &store::tasks::NewProjectTask {
                title: form.title.clone(),
                body: None,
                assignee_id: Some(actor),
                due_on: Some(date),
                filing: None,
            },
        )
        .await
        .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
        format!("task:{}", task.id)
    } else {
        let kind = new_deadline_kind(&form)?;
        let time = if form.all_day && !kind.appearance {
            None
        } else {
            read_time(&form.time)?
        };
        let (due_at, due_on) = due_on_matter(
            &state,
            project.id,
            store::project_deadlines::DeadlineIdentity::Replay(None),
            kind.appearance,
            date,
            time,
        )
        .await?;
        let row = store::project_deadlines::create(
            &state.application_store,
            &store::project_deadlines::NewDeadline {
                project_id: project.id,
                title: Some(form.title.clone()),
                description: None,
                hearing: None,
                effort_minutes: None,
                due_on,
                due_at,
                authority_kind: kind.authority_kind,
                authority: kind.authority,
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: session.person_id,
                calendar_role: kind.calendar_role.into(),
                category: Some(kind.category),
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
                filing: None,
            },
        )
        .await
        .map_err(crate::deadlines_api::map_deadline)?;
        crate::deadlines_api::stamp_history(&state, row.id, session.person_id).await;
        crate::deadlines_api::apply_calendar_schedule(&state, &row, session.person_id).await;
        format!("deadline:{}", row.id)
    };
    crate::deadlines_api::mirror_after_write(&state, project.id).await;
    Ok(Redirect::to(&back_with_item(&headers, &key)).into_response())
}

/// The page the drawer was opened on, with the new item's drawer open.
fn back_with_item(headers: &HeaderMap, key: &str) -> String {
    let page = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| url::Url::parse(value).ok())
        .filter(|url| url.path().starts_with("/app/"))
        .map_or_else(
            || "/app/calendar".to_string(),
            |url| {
                let query: Vec<(String, String)> = url
                    .query_pairs()
                    .filter(|(k, _)| k != "item")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let mut out = url::form_urlencoded::Serializer::new(String::new());
                out.extend_pairs(query);
                let query = out.finish();
                if query.is_empty() {
                    url.path().to_string()
                } else {
                    format!("{}?{query}", url.path())
                }
            },
        );
    let separator = if page.contains('?') { '&' } else { '?' };
    format!(
        "{page}{separator}item={}",
        url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_reads_its_day_time_and_length() {
        assert_eq!(
            MoveForm::read(b"date=2026-12-08&time=09:30&minutes=120").unwrap(),
            MoveForm {
                date: NaiveDate::from_ymd_opt(2026, 12, 8).unwrap(),
                time: NaiveTime::from_hms_opt(9, 30, 0),
                minutes: Some(120),
            }
        );
        // The all-day row sends no time.
        assert_eq!(MoveForm::read(b"date=2026-12-08&time=").unwrap().time, None);
        for bad in [
            "time=09:30",
            "date=12/8/2026",
            "date=2026-12-08&time=9.30",
            "date=2026-12-08&minutes=5",
        ] {
            assert!(MoveForm::read(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_new_deadline_is_a_real_deadline_or_appointment_with_its_source() {
        let form = |category: &str, authority_kind: &str, authority: &str| NewForm {
            category: category.into(),
            authority_kind: authority_kind.into(),
            authority: authority.into(),
            ..NewForm::default()
        };
        let meeting = new_deadline_kind(&form("conference", "", "")).unwrap();
        assert_eq!(
            (
                meeting.category.as_str(),
                meeting.calendar_role,
                meeting.authority_kind.as_str(),
                meeting.appearance
            ),
            ("conference", "hearing", "internal", true)
        );
        assert_eq!(meeting.authority, "Set on the Navigator calendar");
        // Firm-internal dates and ticklers are tasks now (Waleed, 2026-12-05), and a kind must be chosen.
        for retired in ["", "internal", "tickler"] {
            assert!(
                new_deadline_kind(&form(retired, "", "")).is_err(),
                "{retired:?}"
            );
        }
        let hearing =
            new_deadline_kind(&form("hearing", "court_order", "Order setting hearing")).unwrap();
        assert_eq!(
            (hearing.calendar_role, hearing.appearance),
            ("hearing", true)
        );
        assert!(
            new_deadline_kind(&form("court", "court_rule", "")).is_err(),
            "a court rule needs its source"
        );
        assert!(new_deadline_kind(&form("lunch", "internal", "")).is_err());
        assert!(new_deadline_kind(&form("conference", "vibes", "")).is_err());
    }

    #[test]
    fn the_form_reads_every_field() {
        let form = NewForm::read(
            b"kind=deadline&matter=sample-litigation&title=+Reply+brief+&date=2026-12-08&time=09:30&all_day=1&category=court&authority_kind=court_rule&authority=LR+7-2",
        );
        assert_eq!(form.title, "Reply brief");
        assert!(form.all_day);
        assert_eq!(
            (form.category.as_str(), form.authority.as_str()),
            ("court", "LR 7-2")
        );
    }

    #[test]
    fn a_created_item_reopens_on_the_page_it_came_from() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::REFERER,
            "http://localhost/app/calendar?mode=week&day=2026-12-08&item=task:old"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            back_with_item(&headers, "deadline:abc"),
            "/app/calendar?mode=week&day=2026-12-08&item=deadline%3Aabc"
        );
        headers.insert(
            header::REFERER,
            "http://localhost/app/calendar?item=task:old"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            back_with_item(&headers, "task:x"),
            "/app/calendar?item=task%3Ax"
        );
        headers.insert(
            header::REFERER,
            "https://evil.example/elsewhere".parse().unwrap(),
        );
        assert_eq!(
            back_with_item(&headers, "task:x"),
            "/app/calendar?item=task%3Ax"
        );
    }

    async fn place(
        state: &ApiState,
        session: &crate::session::SessionData,
        item: (&str, uuid::Uuid),
        body: &'static str,
    ) -> Result<StatusCode, ApiError> {
        Box::pin(move_item(
            State(state.clone()),
            LawyerSession(session.clone()),
            Path((item.0.into(), item.1)),
            RawForm(axum::body::Bytes::from_static(body.as_bytes())),
        ))
        .await
        .map(|response| response.status())
    }

    /// A drop moves only what still moves: a finished task stays, an unknown
    /// kind is absent, and a day-long deadline keeps its own cutoff.
    #[tokio::test]
    async fn a_drop_keeps_finished_tasks_and_a_deadlines_own_cutoff() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Calendar matter",
                "calendar-lawyer@example.test",
            )
            .await;
            let actor = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let task = |title: &str| store::tasks::NewProjectTask {
                title: title.into(),
                body: None,
                assignee_id: None,
                due_on: None,
                filing: None,
            };
            let done = store::tasks::create(&pg, project.id, actor, &task("Finished"))
                .await
                .unwrap();
            for next in [
                store::tasks::TaskState::InProgress,
                store::tasks::TaskState::Done,
            ] {
                store::tasks::transition(&pg, done.id, actor, next)
                    .await
                    .unwrap();
            }
            let open = store::tasks::create(&pg, project.id, actor, &task("Open"))
                .await
                .unwrap();
            assert!(matches!(
                place(&state, &session, ("task", done.id), "date=2031-03-04").await,
                Err(ApiError::DeadlineInvalid(_))
            ));
            assert!(matches!(
                place(&state, &session, ("invoice", done.id), "date=2031-03-04").await,
                Err(ApiError::NotFound)
            ));
            store::test_support::refuse_writes(&pg, "project_task").await;
            assert!(matches!(
                place(&state, &session, ("task", open.id), "date=2031-03-04").await,
                Err(ApiError::DeadlineInvalid(_))
            ));
            store::test_support::accept_writes(&pg, "project_task").await;
            for id in [done.id, open.id] {
                let kept = store::tasks::find_by_id(&pg, id).await.unwrap();
                assert_eq!(kept.due_on, None);
            }

            let moved = place(&state, &session, ("task", open.id), "date=2031-03-05").await;
            assert_eq!(moved.unwrap(), StatusCode::NO_CONTENT);
            let moved = store::tasks::find_by_id(&pg, open.id).await.unwrap();
            assert_eq!(moved.due_on, NaiveDate::from_ymd_opt(2031, 3, 5));

            let hearing = crate::item_drawer::drawer_tests::new_deadline(
                project.id,
                ("consult", "hearing"),
                "2031-03-04T21:30:00Z",
            );
            let hearing = store::project_deadlines::create(&db, &hearing)
                .await
                .unwrap();
            let item = ("deadline", hearing.id);
            let resized = "date=2031-03-05&time=09:00&minutes=30";
            place(&state, &session, item, resized).await.unwrap();
            let resized = store::project_deadlines::find(&db, project.id, hearing.id)
                .await
                .unwrap()
                .unwrap();
            let length = resized.hearing.unwrap().duration_minutes;
            assert_eq!(length.map(std::num::NonZeroU32::get), Some(30));
            store::project_deadlines::cancel(&db, project.id, hearing.id)
                .await
                .unwrap();
            assert!(matches!(
                place(&state, &session, item, "date=2031-03-06&time=09:00").await,
                Err(ApiError::DeadlineInvalid(_))
            ));

            let cutoff = NaiveTime::from_hms_opt(16, 30, 0);
            let mut new = crate::item_drawer::drawer_tests::new_deadline(
                project.id,
                ("court", "firm"),
                "2031-03-04T21:30:00Z",
            );
            new.due_on = Some(store::project_deadlines::DueOn {
                date: NaiveDate::from_ymd_opt(2031, 3, 4).unwrap(),
                timezone: chrono_tz::America::New_York,
                cutoff,
            });
            let row = store::project_deadlines::create(&db, &new).await.unwrap();
            let moved = place(&state, &session, ("deadline", row.id), "date=2031-03-05").await;
            assert_eq!(moved.unwrap(), StatusCode::NO_CONTENT);
            let moved = store::project_deadlines::find(&db, project.id, row.id)
                .await
                .unwrap()
                .unwrap();
            let due = moved.due_on.unwrap();
            assert_eq!(due.date, NaiveDate::from_ymd_opt(2031, 3, 5).unwrap());
            assert_eq!(due.cutoff, cutoff);
        })
        .await;
    }

    /// A new item names its title and a matter the lawyer can see, and an
    /// all-day deadline carries no invented time.
    #[tokio::test]
    async fn a_new_item_needs_a_title_and_a_matter_and_may_last_all_day() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "New item matter",
                "new-item-lawyer@example.test",
            )
            .await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let post = |body: String| {
                Box::pin(create(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    HeaderMap::new(),
                    RawForm(axum::body::Bytes::from(body)),
                ))
            };
            let code = &project.code;
            let inactive = post(format!("kind=task&matter={code}&title=Synthetic&date=2031-03-04")).await;
            assert!(matches!(inactive, Err(ApiError::DeadlineInvalid(message)) if message == "Choose an active matter."));
            store::test_support::seed_signed_onboarding(&db, project.id, session.person_id.unwrap()).await;
            let long = "a".repeat(301);
            for body in [
                format!("kind=task&matter={code}&title=+&date=2031-03-04"),
                format!("kind=task&matter={code}&title={long}&date=2031-03-04"),
                "kind=task&matter=no-such-matter&title=Synthetic&date=2031-03-04".to_string(),
            ] {
                assert!(matches!(post(body).await, Err(ApiError::DeadlineInvalid(_))));
            }
            store::test_support::refuse_writes(&pg, "project_task").await;
            let unsaved =
                post(format!("kind=task&matter={code}&title=Synthetic&date=2031-03-04")).await;
            assert!(matches!(unsaved, Err(ApiError::DeadlineInvalid(_))));
            store::test_support::accept_writes(&pg, "project_task").await;
            let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM project_task")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(tasks, 0);

            let made = post(format!("kind=task&matter={code}&title=Synthetic&date=2031-03-04"))
                .await
                .unwrap();
            let shown = made.headers()[header::LOCATION].to_str().unwrap().to_owned();
            assert!(shown.starts_with("/app/calendar?item=task%3A"));
            let timed = post(format!(
                "kind=deadline&matter={code}&title=Timed&date=2031-03-04&time=noon&category=court"
            ))
            .await;
            assert!(matches!(timed, Err(ApiError::DeadlineInvalid(_))));

            let made = post(format!(
                "kind=deadline&matter={code}&title=Synthetic&date=2031-03-04&all_day=1&category=court&authority_kind=internal"
            ))
            .await
            .unwrap();
            assert_eq!(made.status(), StatusCode::SEE_OTHER);
            let rows = store::project_deadlines::list(&db, project.id).await.unwrap();
            let due = rows[0].due_on.as_ref().unwrap();
            assert_eq!(due.date, NaiveDate::from_ymd_opt(2031, 3, 4).unwrap());
        })
        .await;
    }

    /// A new item opens on today when the address names no day, and offers the
    /// lawyer's open matters by name.
    #[tokio::test]
    async fn a_new_item_offers_the_lawyers_active_matters_by_name() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (first, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Zebra matter",
                "offer-lawyer@example.test",
            )
            .await;
            let lawyer = session.person_id.unwrap();
            let second = store::test_support::seed_project(&db, "Alpha matter").await;
            store::projects::add_participation(&db, second.id, lawyer, "lawyer")
                .await
                .unwrap();
            for project in [&first, &second] {
                store::test_support::seed_signed_onboarding(&db, project.id, lawyer).await;
            }
            let pitch = store::test_support::seed_project(&db, "Ineligible pitch").await;
            store::projects::add_participation(&db, pitch.id, lawyer, "lawyer")
                .await
                .unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let query = NewQuery {
                date: Some("someday".into()),
                ..NewQuery::default()
            };
            let before = chrono::Utc::now().date_naive();
            let shown = new_form(State(state), LawyerSession(session), Query(query))
                .await
                .unwrap();
            let body = axum::body::to_bytes(shown.into_body(), usize::MAX)
                .await
                .unwrap();
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert!(!body.contains("Ineligible pitch"));
            assert!(body.find("Alpha matter").unwrap() < body.find("Zebra matter").unwrap());
            let after = chrono::Utc::now().date_naive();
            assert!([before, after]
                .iter()
                .any(|day| body.contains(&day.to_string())));
        })
        .await;
    }
}
