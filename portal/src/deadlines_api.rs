//! Project Deadline doors.
//!
//! A write stores the due instant the caller named and returns that stored
//! row. Complete, cancel, and reopen change `status`; they keep the row.
//! Court days are never computed here.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use serde::Deserialize;
use store::persons::Role;
use store::project_deadlines::{
    AuthorityKind, CalendarRole, Category, DeadlineIdentity, DueOnInput, FilingRecord, Hearing,
};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDeadlineRequest {
    title: Option<String>,
    description: Option<String>,
    due_at: Option<String>,
    due_on: Option<DueOnInput>,
    hearing: Option<Hearing>,
    effort_minutes: Option<i32>,
    filing: Option<FilingRecord>,
    authority_kind: AuthorityKind,
    #[serde(default)]
    authority: String,
    #[serde(default)]
    source: String,
    source_document_id: Option<Uuid>,
    owner_person_id: Option<Uuid>,
    calendar_role: CalendarRole,
    #[serde(
        default,
        deserialize_with = "store::project_deadlines::optional_category"
    )]
    category: Option<Category>,
    internal_lead_days: Option<i64>,
    client_lead_days: Option<i64>,
    replay_key: Option<String>,
    /// The deadline's own reminders, in minutes before (at most five, up to four weeks); omitted takes its kind's
    /// default. They are written to its Google Calendar event.
    reminder_minutes: Option<Vec<i64>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::option_option)]
pub(crate) struct UpdateDeadlineRequest {
    /// An empty string clears the title.
    title: Option<String>,
    description: Option<String>,
    due_at: Option<String>,
    due_on: Option<DueOnInput>,
    hearing: Option<Hearing>,
    effort_minutes: Option<i32>,
    /// `null` clears the filing record.
    #[serde(default, deserialize_with = "present")]
    filing: Option<Option<FilingRecord>>,
    authority_kind: Option<String>,
    authority: Option<String>,
    source: Option<String>,
    source_document_id: Option<Option<Uuid>>,
    owner_person_id: Option<Option<Uuid>>,
    calendar_role: Option<String>,
    /// An empty string clears the category.
    category: Option<String>,
    internal_lead_days: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    client_lead_days: Option<Option<i64>>,
    /// New reminders, in minutes before; `null` returns the deadline to its kind's default.
    #[serde(default, deserialize_with = "present")]
    reminder_minutes: Option<Option<Vec<i64>>>,
}

/// A field that is present, `null` included, so `null` clears and an omitted field leaves the value as it is.
#[allow(clippy::option_option)]
pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// A reminder list the API was given, checked before anything is written.
fn checked_reminders(minutes: Option<&[i64]>) -> Result<Option<Vec<i64>>, ApiError> {
    minutes
        .map(|list| {
            store::reminders::clean(list)
                .map_err(|reason| ApiError::DeadlineInvalid(format!("reminder_minutes: {reason}")))
        })
        .transpose()
}

/// Save a deadline's reminders, before the write's mirror pass carries them to Google.
async fn save_reminders(
    deadline_id: Uuid,
    minutes: Option<&[i64]>,
    actor: Option<Uuid>,
) -> Result<(), ApiError> {
    store::reminders::set_for_deadline(deadline_id, minutes, actor)
        .await
        .map_err(map_deadline)
}

async fn require_participant(
    state: &ApiState,
    person_id: Option<Uuid>,
    role: Role,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let allowed =
        store::access::can_see_project(&state.application_store, person_id, role, project_id)
            .await
            .map_err(ApiError::Db)?;
    if allowed {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

pub(crate) fn map_deadline(error: store::project_deadlines::DeadlineError) -> ApiError {
    match error {
        store::project_deadlines::DeadlineError::Invalid(message) => {
            ApiError::DeadlineInvalid(message)
        }
        store::project_deadlines::DeadlineError::NotFound => ApiError::NotFound,
        other => ApiError::Db(other.to_string()),
    }
}

async fn disposition_actor(
    state: &ApiState,
    session: &crate::SessionData,
    project_id: Uuid,
) -> Result<Uuid, ApiError> {
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let viewer = store::access::matter_viewer(
        &state.application_store,
        Some(actor),
        session.role,
        project_id,
    )
    .await
    .map_err(ApiError::Db)?;
    if !viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        return Err(ApiError::NotFound);
    }
    Ok(actor)
}

/// Preview or save the signed-in Deadline owner's one private work block.
pub(crate) async fn work_block(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, deadline_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<crate::deadline_scheduling::WorkBlockRequest>,
) -> Result<Response, ApiError> {
    if session.scope.is_some() || session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    let person = disposition_actor(&state, &session, project_id).await?;
    let report = crate::deadline_scheduling::selected_work_block(
        &state,
        person,
        project_id,
        deadline_id,
        input,
    )
    .await?;
    Ok(Json(report).into_response())
}

#[derive(Deserialize)]
pub(crate) struct DispositionQuery {
    #[serde(default)]
    only_one_minute: bool,
}

pub(crate) async fn preview_task_dispositions(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
    Query(query): Query<DispositionQuery>,
) -> Result<Response, ApiError> {
    disposition_actor(&state, &session, project_id).await?;
    let report = store::deadline_task_disposition::preview(
        &state.application_store,
        project_id,
        query.only_one_minute,
    )
    .await
    .map_err(map_deadline)?;
    Ok(Json(report).into_response())
}

pub(crate) async fn apply_task_disposition(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, deadline_id)): Path<(Uuid, Uuid)>,
    Json(decision): Json<store::deadline_task_disposition::ReviewedDisposition>,
) -> Result<Response, ApiError> {
    let actor = disposition_actor(&state, &session, project_id).await?;
    let receipt = store::deadline_task_disposition::apply(
        &state.application_store,
        project_id,
        deadline_id,
        actor,
        decision,
    )
    .await
    .map_err(|error| match error {
        store::project_deadlines::DeadlineError::Conflict => ApiError::DeadlineDispositionConflict,
        other => map_deadline(other),
    })?;
    mirror_after_write(&state, project_id).await;
    Ok(Json(receipt).into_response())
}

/// The stored Deadline remains authoritative when Google needs a retry.
/// The API state the calendar mirror runs with, installed once when the router is built, so a write made outside the
/// API (a task form on a matter's page) can bring the matter's Google Calendar up to date too.
static MIRROR_STATE: std::sync::OnceLock<ApiState> = std::sync::OnceLock::new();

/// Install the state [`mirror_soon`] uses. A second call keeps the first.
pub(crate) fn install_mirror(state: ApiState) {
    let _ = MIRROR_STATE.set(state);
    mcp::tools::project_deadlines::on_calendar_write(mirror_soon);
}

/// Reconcile a matter's calendar (its deadlines and tasks) in the background, after a write that does not wait for
/// Google. Does nothing before [`install_mirror`] (tests, or a deployment without the API router).
pub(crate) fn mirror_soon(project_id: Uuid) {
    if let Some(state) = MIRROR_STATE.get() {
        let state = state.clone();
        tokio::spawn(async move { mirror_after_write(&state, project_id).await });
    }
}

pub(crate) async fn mirror_after_write(state: &ApiState, project_id: Uuid) {
    match store::projects::find_by_id(&state.application_store, project_id).await {
        Ok(Some(project)) => {
            let result = crate::integrations_api::mirror_one(state, &project, false).await;
            if !matches!(
                result.outcome,
                "mirrored" | "skipped_closed" | "runtime_not_configured" | "calendar_owner_missing"
            ) {
                tracing::warn!(%project_id, outcome = result.outcome, "Deadline Calendar reconcile pending");
            }
        }
        Ok(None) | Err(_) => {
            tracing::warn!(%project_id, "Could not resolve Project for Deadline Calendar reconcile");
        }
    }
}

async fn policy(
    state: &ApiState,
    project_id: Uuid,
) -> Result<model::project_deadlines::SchedulingPolicy, ApiError> {
    let project = store::projects::find_by_id(&state.application_store, project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .ok_or(ApiError::NotFound)?;
    store::project_deadlines::scheduling_policy(project.firm_id)
        .await
        .map_err(map_deadline)
}

fn scheduled_row(
    row: &store::project_deadlines::Deadline,
    policy: model::project_deadlines::SchedulingPolicy,
) -> serde_json::Value {
    let mut value = serde_json::json!(row);
    value["scheduling_policy"] = serde_json::json!(policy);
    value["hearing_policy"] = serde_json::json!(policy.hearing_policy());
    value
}

pub(crate) async fn apply_calendar_schedule(
    state: &ApiState,
    row: &store::project_deadlines::Deadline,
    actor: Option<Uuid>,
) -> Option<serde_json::Value> {
    let person = row.owner_person_id.filter(|id| Some(*id) == actor)?;
    let project = store::projects::find_by_id(&state.application_store, row.project_id)
        .await
        .ok()??;
    let zone = store::projects::calendar_timezone(&state.application_store, &project)
        .await
        .ok()?;
    let result = crate::deadline_scheduling::sync(
        &state.application_store,
        state.integration_providers.as_ref(),
        person,
        zone,
        state.canonical_base_url.as_deref(),
    )
    .await;
    Some(match result {
        Ok(plan) => serde_json::json!({
            "booked": plan.booked,
            "work_blocks": plan.schedule.blocks.get(&row.id),
            "at_risk": plan.schedule.at_risk.contains_key(&row.id),
            "competing_deadlines": plan.schedule.at_risk.get(&row.id),
        }),
        Err(_) => serde_json::json!({ "availability": "unverified" }),
    })
}

/// Name the lawyer on the history event their write just recorded. A failure only leaves the event unsigned.
pub(crate) async fn stamp_history(state: &ApiState, deadline_id: Uuid, actor: Option<Uuid>) {
    let Some(actor) = actor else { return };
    if let Err(error) = store::project_deadlines::stamp_latest_event(
        &state.application_store,
        deadline_id,
        actor,
        "navigator",
    )
    .await
    {
        tracing::warn!(%error, %deadline_id, "deadline history event left unsigned");
    }
}

async fn saved_deadline(
    state: &ApiState,
    row: &store::project_deadlines::Deadline,
    policy: model::project_deadlines::SchedulingPolicy,
    actor: Option<Uuid>,
) -> serde_json::Value {
    stamp_history(state, row.id, actor).await;
    mirror_after_write(state, row.project_id).await;
    let schedule = apply_calendar_schedule(state, row, actor).await;
    let mut result = scheduled_row(row, policy);
    if row.status == store::project_deadlines::STATUS_OPEN {
        if let Some(schedule) = schedule {
            result["work_schedule"] = schedule;
        }
    }
    result
}

/// `GET /app/api/projects/{id}/deadlines`
pub(crate) async fn list_deadlines(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let rows = store::project_deadlines::list(&state.application_store, id)
        .await
        .map_err(map_deadline)?;
    let policy = policy(&state, id).await?;
    // Each source document by its path in the matter folder, so an export names it rather than showing an id.
    let names = store::deadline_calendar::source_document_names(&state.application_store, &rows)
        .await
        .unwrap_or_default();
    Ok(Json(
        rows.iter()
            .map(|row| {
                let mut result = scheduled_row(row, policy);
                if let Some(name) = row.source_document_id.and_then(|id| names.get(&id)) {
                    result["source_document_name"] = serde_json::json!(name);
                }
                result
            })
            .collect::<Vec<_>>(),
    )
    .into_response())
}

/// A firm principal (`Owner` or `Admin`) in a person's own session, the browser or the CLI. Rule 1: their edits take
/// effect at once, with no review queue. An automated (CI) session never counts as one.
fn principal(session: &crate::SessionData) -> bool {
    session.role.is_principal() && session.source != crate::session::SessionSource::Ci
}

/// `POST /app/api/projects/{id}/deadlines`
pub(crate) async fn create_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Json(input): Json<CreateDeadlineRequest>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    // Rule 1: a principal enters a court date directly. Anyone else, and any automated (CI) session, queues it for
    // review.
    let attorney = principal(&session);
    if !attorney
        && model::project_deadlines::requires_court_review(
            &input.calendar_role.to_string(),
            &input.authority_kind.to_string(),
            input
                .category
                .map(|category| category.to_string())
                .as_deref(),
        )
    {
        return Err(ApiError::DeadlineInvalid("Queue this court date with navigator project deadline review queue and confirm its evidence in Navigator.".into()));
    }
    let reminders = checked_reminders(input.reminder_minutes.as_deref())?;
    let (due_at, due_on) = store::project_deadlines::resolve_due(
        &state.application_store,
        id,
        DeadlineIdentity::Replay(input.replay_key.as_deref()),
        input.due_at.as_deref(),
        input.due_on,
    )
    .await
    .map_err(map_deadline)?;
    let policy = policy(&state, id).await?;
    // Rule 1: an overlap never stops an attorney docketing an appearance the court set; it is reported with the saved
    // Deadline instead. Only an automated (CI) session is refused.
    let mut overlap = None;
    if input.category.is_some_and(Category::is_appearance) {
        if let Ok(start) = due_at.parse() {
            match crate::deadline_scheduling::check_appearance(
                &state,
                &session,
                id,
                &[start],
                input.hearing.as_ref().map_or(60, Hearing::minutes),
                policy,
                input.replay_key.is_some(),
            )
            .await
            {
                Err(ApiError::DeadlineInvalid(warning)) if attorney => overlap = Some(warning),
                result => result?,
            }
        }
    }

    let prep_actor = if input
        .hearing
        .as_ref()
        .and_then(|hearing| hearing.prep.as_ref())
        .is_some_and(|prep| !prep.is_empty())
    {
        Some(disposition_actor(&state, &session, id).await?)
    } else {
        None
    };
    let row = store::project_deadlines::create_reviewed(
        &state.application_store,
        &store::project_deadlines::NewDeadline {
            project_id: id,
            title: input.title,
            description: input.description,
            due_on,
            hearing: input.hearing,
            effort_minutes: input.effort_minutes,
            filing: input.filing,
            due_at,
            authority_kind: input.authority_kind.to_string(),
            authority: input.authority,
            source: input.source,
            source_document_id: input.source_document_id,
            owner_person_id: input.owner_person_id.or(session.person_id),
            calendar_role: input.calendar_role.to_string(),
            category: input.category.map(|category| category.to_string()),
            internal_lead_days: input.internal_lead_days,
            client_lead_days: input.client_lead_days,
            replay_key: input.replay_key,
        },
        prep_actor,
        attorney,
    )
    .await
    .map_err(map_deadline)?;
    if let Some(list) = &reminders {
        save_reminders(row.id, Some(list), session.person_id).await?;
    }
    let mut result = saved_deadline(&state, &row, policy, session.person_id).await;
    if let Some(list) = reminders {
        result["reminder_minutes"] = serde_json::json!(list);
    }
    if let Some(warning) = overlap {
        result["warning"] = serde_json::json!(warning);
    }
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

/// `PATCH /app/api/projects/{id}/deadlines/{deadline_id}`
pub(crate) async fn update_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<UpdateDeadlineRequest>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let reminders = match &input.reminder_minutes {
        Some(list) => Some(checked_reminders(list.as_deref())?),
        None => None,
    };
    let (due_at, due_on) = if input.due_at.is_some() || input.due_on.is_some() {
        let (at, on) = store::project_deadlines::resolve_due(
            &state.application_store,
            id,
            DeadlineIdentity::Id(deadline_id),
            input.due_at.as_deref(),
            input.due_on,
        )
        .await
        .map_err(map_deadline)?;
        (Some(at), on)
    } else {
        (None, None)
    };
    let policy = policy(&state, id).await?;
    // Interactive lawyers can edit a court date in the API as they can in the drawer.
    let row = store::project_deadlines::update_as(
        &state.application_store,
        id,
        deadline_id,
        &store::project_deadlines::DeadlinePatch {
            title: input.title.map(Some),
            description: input.description.map(Some),
            due_at,
            due_on,
            hearing: input.hearing,
            effort_minutes: input.effort_minutes,
            filing: input.filing,
            authority_kind: input.authority_kind,
            authority: input.authority,
            source: input.source,
            source_document_id: input.source_document_id,
            owner_person_id: input.owner_person_id,
            calendar_role: input.calendar_role,
            category: input
                .category
                .map(|value| if value.is_empty() { None } else { Some(value) }),
            internal_lead_days: input.internal_lead_days,
            client_lead_days: input.client_lead_days,
        },
        session.source != crate::session::SessionSource::Ci,
    )
    .await
    .map_err(map_deadline)?;
    if let Some(list) = &reminders {
        save_reminders(row.id, list.as_deref(), session.person_id).await?;
    }
    let mut result = saved_deadline(&state, &row, policy, session.person_id).await;
    if let Some(list) = reminders {
        result["reminder_minutes"] = serde_json::json!(list);
    }
    Ok(Json(result).into_response())
}

/// `POST /app/api/projects/{id}/deadlines/{deadline_id}/complete`
pub(crate) async fn complete_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let from_form = crate::csrf::content_type(&headers) == "application/x-www-form-urlencoded";
    require_participant(&state, session.person_id, session.role, id).await?;
    let policy = policy(&state, id).await?;
    let row = store::project_deadlines::complete(&state.application_store, id, deadline_id)
        .await
        .map_err(map_deadline)?;
    let result = saved_deadline(&state, &row, policy, session.person_id).await;
    if from_form {
        let path = webapp::workspace_agenda::Surface::Deadlines.path();
        let referer = headers
            .get(header::REFERER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<Uri>().ok());
        // Back to whichever page the deadline was checked off on: Home, Calendar, Deadlines, Tasks or the matter.
        let destination = referer
            .as_ref()
            .and_then(Uri::path_and_query)
            .and_then(|value| webapp::workspace_agenda::return_path(value.as_str()))
            .unwrap_or(path);
        return Ok(Redirect::to(destination).into_response());
    }
    Ok(Json(result).into_response())
}

/// `POST /app/api/projects/{id}/deadlines/{deadline_id}/cancel`
pub(crate) async fn cancel_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let policy = policy(&state, id).await?;
    let row = store::project_deadlines::cancel(&state.application_store, id, deadline_id)
        .await
        .map_err(map_deadline)?;
    let result = saved_deadline(&state, &row, policy, session.person_id).await;
    Ok(Json(result).into_response())
}

/// `POST /app/api/projects/{id}/deadlines/{deadline_id}/undo` — the check-off
/// toast's Undo: reopen a deadline completed in the last few minutes.
pub(crate) async fn undo_complete_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let policy = policy(&state, id).await?;
    let row = store::project_deadlines::undo_complete(&state.application_store, id, deadline_id)
        .await
        .map_err(map_deadline)?;
    let result = saved_deadline(&state, &row, policy, session.person_id).await;
    Ok(Json(result).into_response())
}

/// `POST /app/api/projects/{id}/deadlines/{deadline_id}/reopen`
pub(crate) async fn reopen_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let policy = policy(&state, id).await?;
    let row = store::project_deadlines::reopen(&state.application_store, id, deadline_id)
        .await
        .map_err(map_deadline)?;
    let result = saved_deadline(&state, &row, policy, session.person_id).await;
    Ok(Json(result).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TriageAction {
    Complete,
    Cancel,
    Defer,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TriageDeadlineRequest {
    action: TriageAction,
    #[serde(default)]
    confirmed: bool,
    expected_due_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    target_due_on: Option<chrono::NaiveDate>,
    relative_days: Option<u64>,
    #[serde(default)]
    preview: bool,
    /// The accepted e-filing that satisfied a court-filing Deadline; lets `complete` run before the due date.
    filing: Option<String>,
}

fn triage_conflict() -> Response {
    (StatusCode::CONFLICT, Json(serde_json::json!({
        "error": "deadline_changed", "message": "The Deadline changed; review the current plan before retrying."
    }))).into_response()
}

/// Apply a reviewed bulk-triage action to one overdue Deadline.
pub(crate) async fn triage_deadline(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((id, deadline_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<TriageDeadlineRequest>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let policy = policy(&state, id).await?;
    let result = match input.action {
        TriageAction::Defer => {
            use store::project_deadlines::DeferralTarget;
            let expected = input
                .expected_due_at
                .ok_or_else(|| ApiError::DeadlineInvalid("supply the expected due time".into()))?;
            if input.preview {
                let target = match (input.target_due_on, input.relative_days) {
                    (Some(date), None) => DeferralTarget::Date(date),
                    (None, Some(days)) => DeferralTarget::AfterDays(days),
                    _ => {
                        return Err(ApiError::DeadlineInvalid(
                            "supply one target date or relative day count".into(),
                        ))
                    }
                };
                return match store::project_deadlines::preview_deferral(
                    &state.application_store,
                    id,
                    deadline_id,
                    expected,
                    target,
                )
                .await
                {
                    Ok(plan) => Ok(Json(plan).into_response()),
                    Err(store::project_deadlines::DeadlineError::Conflict) => Ok(triage_conflict()),
                    Err(error) => Err(map_deadline(error)),
                };
            }
            let (Some(date), None) = (input.target_due_on, input.relative_days) else {
                return Err(ApiError::DeadlineInvalid(
                    "apply an absolute date from the deferral preview".into(),
                ));
            };
            store::project_deadlines::defer_overdue(
                &state.application_store,
                id,
                deadline_id,
                expected,
                date,
                input.confirmed,
            )
            .await
        }
        TriageAction::Complete if input.filing.is_some() => {
            store::project_deadlines::complete_with_filing(
                &state.application_store,
                id,
                deadline_id,
                input.filing.as_deref().unwrap_or_default(),
                input.confirmed,
            )
            .await
        }
        action => {
            store::project_deadlines::triage_overdue(
                &state.application_store,
                id,
                deadline_id,
                matches!(action, TriageAction::Cancel),
                input.confirmed,
            )
            .await
        }
    };
    let row = match result {
        Ok(row) => row,
        Err(store::project_deadlines::DeadlineError::Conflict) => return Ok(triage_conflict()),
        Err(error) => return Err(map_deadline(error)),
    };
    let result = saved_deadline(&state, &row, policy, session.person_id).await;
    Ok(Json(result).into_response())
}
