//! Project-scoped court-date proposals. Only a participating lawyer in a browser session
//! can release a reviewed revision for durable publication.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use model::deadline_proposals::{Decision, Draft, Proposal};
use model::ics::IcsEvent;
use serde::Deserialize;
use serde_json::{json, Value};
use store::deadline_proposals as proposals;
use store::postgres::PostgresDb;
use store::project_deadlines::Deadline;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, AuthedSession, JsonOrForm};
use crate::session::{SessionData, SessionSource};

pub(crate) async fn project_reviewer(
    state: &ApiState,
    session: &SessionData,
    project_id: Uuid,
) -> Result<Uuid, ApiError> {
    if session.source == SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    if !session.role.is_lawyer_tier() && !session.role.is_clerk() {
        return Err(ApiError::Forbidden);
    }
    let member = proposals::may_review(&state.application_store, session.role, actor, project_id)
        .await
        .map_err(ApiError::Db)?;
    if member {
        Ok(actor)
    } else {
        Err(ApiError::NotFound)
    }
}

fn can_confirm(session: &SessionData) -> bool {
    session.source == SessionSource::Browser && session.role.is_lawyer_tier()
}

pub(crate) async fn database() -> Result<PostgresDb, ApiError> {
    PostgresDb::application()
        .await
        .map_err(|e| ApiError::Db(e.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    request_id: Uuid,
    target_deadline_id: Option<Uuid>,
    draft: model::deadline_proposals::DraftInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Correction {
    revision: i64,
    draft: model::deadline_proposals::DraftInput,
}

/// A decision arrives as JSON or as the review page's native form, whose
/// CSRF field the middleware has already checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirmation {
    revision: i64,
    #[serde(default)]
    operative_setting: bool,
    #[serde(default, rename = "_csrf")]
    _csrf: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Return {
    revision: i64,
    reason: String,
    #[serde(default, rename = "_csrf")]
    _csrf: Option<String>,
}

/// Answer a decision: the saved proposal as JSON, or, for the native form,
/// a redirect back to the Project's court-date review.
async fn decided(
    state: &ApiState,
    headers: &HeaderMap,
    project: Uuid,
    proposal: Proposal,
) -> Result<Response, ApiError> {
    let form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    if !form {
        return Ok(Json(proposal).into_response());
    }
    let code = store::projects::find_by_id(&state.application_store, project)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)?
        .code;
    Ok(Redirect::to(&format!(
        "/app/projects/{code}/deadlines?review=court-dates"
    ))
    .into_response())
}

fn reviewed_proposal(proposal: &Proposal, can_read_authorities: bool) -> Value {
    let mut row = json!(proposal);
    if !can_read_authorities {
        if let Some(fields) = row.as_object_mut() {
            fields.remove("invitation_uid");
            fields.remove("internal_target_id");
        }
        for (index, evidence) in proposal.draft.evidence.iter().enumerate() {
            if evidence.role.requires_lawyer() {
                row["evidence"][index] = json!({"role":evidence.role});
            }
        }
    }
    row
}

/// Context is drawn from scoped read models and never enters the evidence or publication path.
#[derive(Default)]
struct SchedulingContext {
    invitations: Vec<IcsEvent>,
    deadlines: Vec<Deadline>,
}

impl SchedulingContext {
    async fn load<'a>(
        state: &ApiState,
        pg: &PostgresDb,
        project: Uuid,
        drafts: impl Iterator<Item = &'a Draft> + Clone,
    ) -> Result<Self, ApiError> {
        let invitations = if drafts.clone().any(|draft| draft.invitation_uid.is_some()) {
            store::project_calendar::recorded_events(pg, project)
                .await
                .map_err(|err| ApiError::Db(err.to_string()))?
        } else {
            Vec::new()
        };
        let deadlines = if drafts
            .clone()
            .any(|draft| draft.internal_target_id.is_some())
        {
            store::project_deadlines::list(&state.application_store, project)
                .await
                .map_err(|err| ApiError::Db(err.to_string()))?
        } else {
            Vec::new()
        };
        Ok(Self {
            invitations,
            deadlines,
        })
    }

    fn invitation(&self, uid: &str) -> Option<&IcsEvent> {
        let mut events = self.invitations.iter().filter(|event| event.uid == uid);
        let event = events.next()?;
        events.next().is_none().then_some(event)
    }

    fn target(&self, id: Uuid) -> Option<&Deadline> {
        self.deadlines
            .iter()
            .find(|row| row.id == id && row.authority_kind == "internal")
    }

    fn display(&self, draft: &Draft, row: &mut Value) {
        if let Some(uid) = draft.invitation_uid.as_deref() {
            row["scheduling_context"]["invitation"] =
                self.invitation(uid).map_or(Value::Null, |event| {
                    json!({
                        "summary": event.summary,
                        "start": event.start,
                        "starts_at": event.start.as_ref().and_then(model::ics::IcsTime::instant)
                    })
                });
        }
        if let Some(id) = draft.internal_target_id {
            row["scheduling_context"]["internal_target"] =
                self.target(id).map_or(Value::Null, |target| {
                    json!({
                        "title": target.title,
                        "due_on": target.due_on.as_ref().map(|due| due.date),
                        "due_at": target.due_at,
                        "timezone": target.due_on.as_ref().map(|due| due.timezone),
                    })
                });
        }
    }
}

async fn validate_scheduling_context(
    state: &ApiState,
    pg: &PostgresDb,
    project: Uuid,
    session: &SessionData,
    draft: &Draft,
    request_id: Option<Uuid>,
) -> Result<(), ApiError> {
    if draft.invitation_uid.is_none() && draft.internal_target_id.is_none() {
        return Ok(());
    }
    if !session.role.is_lawyer_tier() {
        return Err(ApiError::Forbidden);
    }
    if let Some(request_id) = request_id {
        if proposals::get(pg, project, request_id)
            .await
            .map_err(map_error)?
            .is_some()
        {
            return Ok(());
        }
    }
    let context = SchedulingContext::load(state, pg, project, std::iter::once(draft)).await?;
    if draft
        .invitation_uid
        .as_deref()
        .is_some_and(|uid| context.invitation(uid).is_none())
        || draft
            .internal_target_id
            .is_some_and(|id| context.target(id).is_none())
    {
        return Err(ApiError::DeadlineInvalid(
            "The linked invitation or internal target is unavailable on this Project.".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path(project): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    project_reviewer(&state, &session, project).await?;
    let pg = database().await?;
    let rows = proposals::list(&pg, project).await.map_err(map_error)?;
    let labels = proposals::source_labels(&pg, project, &rows, session.role.is_lawyer_tier())
        .await
        .map_err(map_error)?;
    let available = proposals::available_evidence(&pg, project, session.role.is_lawyer_tier())
        .await
        .map_err(map_error)?;
    let can_read_context = session.role.is_lawyer_tier();
    let scheduling_context = if can_read_context {
        SchedulingContext::load(&state, &pg, project, rows.iter().map(|row| &row.draft)).await?
    } else {
        SchedulingContext::default()
    };
    let rows: Vec<_> = rows
        .into_iter()
        .map(|proposal| {
            let mut row = reviewed_proposal(&proposal, session.role.is_lawyer_tier());
            for (index, evidence) in proposal.draft.evidence.iter().enumerate() {
                let item = &mut row["evidence"][index];
                if evidence.role.requires_lawyer() && !session.role.is_lawyer_tier() {
                    continue;
                }
                let availability = available.get(&(proposal.id, proposal.revision, index));
                if availability != Some(&true) {
                    if let Some(fields) = item.as_object_mut() {
                        fields.remove("forgejo");
                    }
                }
                if let Some(verified) = availability {
                    let base = format!(
                        "/app/api/projects/{project}/court-date-proposals/{}/evidence/{index}",
                        proposal.id
                    );
                    item["archive_url"] = json!(format!("{base}?revision={}", proposal.revision));
                    if *verified {
                        item["forgejo_url"] =
                            json!(format!("{base}/forgejo?revision={}", proposal.revision));
                    }
                }
                if let Some(label) = labels.get(&(
                    evidence.role == model::deadline_proposals::Role::Authority,
                    evidence.id,
                    evidence.sha256_hex.clone(),
                )) {
                    item["label"] = json!(label);
                }
            }
            if can_read_context {
                scheduling_context.display(&proposal.draft, &mut row);
            }
            row["review_error"] = json!(proposal.draft.reviewed_due().err());
            row
        })
        .collect();
    Ok(Json(
        json!({"proposals":rows,"can_confirm":can_confirm(&session)}),
    ))
}

pub(crate) async fn stage(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path(project): Path<Uuid>,
    Json(input): Json<Submission>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    project_reviewer(&state, &session, project).await?;
    let pg = database().await?;
    let mut draft = proposals::resolve_draft(
        &pg,
        &state.application_store,
        project,
        input.request_id,
        None,
        input.draft,
    )
    .await
    .map_err(map_error)?;
    if input.target_deadline_id.is_none()
        && draft.category == Some(model::project_deadlines::Category::TrialDay)
    {
        if let (Some(start), Some(hearing)) = (draft.due_at, draft.hearing.as_mut()) {
            if hearing.prep.is_none() {
                hearing.prep = Some(hearing.preparation(start));
            }
        }
    }
    validate_scheduling_context(
        &state,
        &pg,
        project,
        &session,
        &draft,
        Some(input.request_id),
    )
    .await?;
    let verified =
        crate::deadline_evidence::verify(&state, project, &draft, session.role.is_lawyer_tier())
            .await?;
    let proposal = proposals::stage_verified(
        &pg,
        project,
        input.request_id,
        input.target_deadline_id,
        &draft,
        &verified,
    )
    .await
    .map_err(|error| {
        if !session.role.is_lawyer_tier() && matches!(
            error, proposals::Error::Deadline(store::project_deadlines::DeadlineError::Invalid(_)),
        ) {
            return ApiError::DeadlineInvalid(
                "The proposed hearing conflicts with the current schedule. Refer it to the supervising lawyer.".into()
            );
        }
        map_error(error)
    })?;
    Ok((
        StatusCode::CREATED,
        Json(reviewed_proposal(&proposal, session.role.is_lawyer_tier())),
    ))
}

pub(crate) async fn correct(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(input): Json<Correction>,
) -> Result<Json<Value>, ApiError> {
    project_reviewer(&state, &session, project).await?;
    let pg = database().await?;
    let draft = proposals::resolve_draft(
        &pg,
        &state.application_store,
        project,
        id,
        Some(input.revision),
        input.draft,
    )
    .await
    .map_err(map_error)?;
    validate_scheduling_context(&state, &pg, project, &session, &draft, None).await?;
    let verified =
        crate::deadline_evidence::verify(&state, project, &draft, session.role.is_lawyer_tier())
            .await?;
    proposals::correct_verified(&pg, project, id, input.revision, &draft, &verified)
        .await
        .map(|proposal| Json(reviewed_proposal(&proposal, session.role.is_lawyer_tier())))
        .map_err(map_error)
}

pub(crate) async fn confirm(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    JsonOrForm(input): JsonOrForm<Confirmation>,
) -> Result<Response, ApiError> {
    if !can_confirm(&session) {
        return Err(ApiError::Forbidden);
    }
    let actor = project_reviewer(&state, &session, project).await?;
    let pg = database().await?;
    let proposal = proposals::get(&pg, project, id)
        .await
        .map_err(map_error)?
        .ok_or(ApiError::NotFound)?;
    if proposal.revision != input.revision {
        return Err(ApiError::CourtDateConflict);
    }
    // The tribunal sets a court date, so a busy calendar hold never refuses its record.
    if proposal.status == model::deadline_proposals::Status::Pending {
        if proposal.draft.kind == model::deadline_proposals::Kind::CourtSetting
            && !input.operative_setting
        {
            return Err(ApiError::DeadlineInvalid(
                "Verify service and origin as applicable, and confirm the hearing setting is operative.".into(),
            ));
        }
        crate::deadline_evidence::verify_confirmation(&state, project, &proposal).await?;
    }
    let proposal = proposals::decide(&pg, project, id, actor, input.revision, Decision::Confirm)
        .await
        .map_err(map_error)?;
    decided(&state, &headers, project, proposal).await
}

pub(crate) async fn return_for_correction(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    JsonOrForm(input): JsonOrForm<Return>,
) -> Result<Response, ApiError> {
    if !can_confirm(&session) {
        return Err(ApiError::Forbidden);
    }
    let actor = project_reviewer(&state, &session, project).await?;
    let proposal = proposals::decide(
        &database().await?,
        project,
        id,
        actor,
        input.revision,
        Decision::Return {
            reason: input.reason,
        },
    )
    .await
    .map_err(map_error)?;
    decided(&state, &headers, project, proposal).await
}

pub(crate) fn map_error(e: proposals::Error) -> ApiError {
    match e {
        proposals::Error::Forbidden => ApiError::Forbidden,
        proposals::Error::NotFound => ApiError::NotFound,
        proposals::Error::Conflict => ApiError::CourtDateConflict,
        proposals::Error::Invalid(reason) => ApiError::DeadlineInvalid(reason.to_string()),
        proposals::Error::Deadline(store::project_deadlines::DeadlineError::Invalid(reason)) => {
            ApiError::DeadlineInvalid(reason)
        }
        other => ApiError::Db(other.to_string()),
    }
}
