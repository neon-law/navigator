//! Write hearing objectives and outcome reports through the Deadline's Project.

use axum::extract::{Path, State};
use axum::response::Redirect;
use axum::{Form, Json};
use model::hearing_work::{CoverageAction, HearingWork, ObjectiveResult, ReportInput};
use model::project_deadlines::HearingMode;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Write {
    Objectives {
        lines: Vec<String>,
        #[serde(default)]
        dry_run: bool,
    },
    OfferCoverage {
        offer_id: Uuid,
        substitute: Uuid,
    },
    AcceptCoverage {
        offer_id: Uuid,
    },
    Report {
        report: ReportInput,
        #[serde(default)]
        dry_run: bool,
    },
}

pub(crate) async fn write(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, deadline)): Path<(Uuid, Uuid)>,
    Json(request): Json<Write>,
) -> Result<Json<HearingWork>, ApiError> {
    Ok(Json(
        apply(&state, &session, project, deadline, request).await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct WorkForm {
    action: String,
    objective1: Option<String>,
    objective2: Option<String>,
    objective3: Option<String>,
    offer_id: Option<Uuid>,
    substitute: Option<Uuid>,
    appeared: Option<bool>,
    mode: Option<HearingMode>,
    appearances: Option<String>,
    order: Option<String>,
    next_at: Option<String>,
    result1: Option<ObjectiveResult>,
    result2: Option<ObjectiveResult>,
    result3: Option<ObjectiveResult>,
}

pub(crate) async fn submit(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(deadline): Path<Uuid>,
    Form(form): Form<WorkForm>,
) -> Result<Redirect, ApiError> {
    let row = store::project_deadlines::find_by_id(&state.application_store, deadline)
        .await
        .map_err(crate::deadlines_api::map_deadline)?
        .ok_or(ApiError::NotFound)?;
    let request = match form.action.as_str() {
        "objectives" => Write::Objectives {
            lines: [form.objective1, form.objective2, form.objective3]
                .into_iter()
                .flatten()
                .filter(|line| !line.trim().is_empty())
                .collect(),
            dry_run: false,
        },
        "offer_coverage" => Write::OfferCoverage {
            offer_id: form.offer_id.ok_or_else(|| {
                ApiError::DeadlineInvalid("reload the Hearing before offering coverage".into())
            })?,
            substitute: form
                .substitute
                .ok_or_else(|| ApiError::DeadlineInvalid("choose a participating lawyer".into()))?,
        },
        "accept_coverage" => Write::AcceptCoverage {
            offer_id: form.offer_id.ok_or_else(|| {
                ApiError::DeadlineInvalid("reload the Hearing before accepting coverage".into())
            })?,
        },
        "report" if form.appeared == Some(true) => {
            let next_at = form
                .next_at
                .as_deref()
                .filter(|date| !date.trim().is_empty())
                .map(chrono::DateTime::parse_from_rfc3339)
                .transpose()
                .map_err(|_| {
                    ApiError::DeadlineInvalid("include the next date's time-zone offset".into())
                })?;
            Write::Report {
                report: ReportInput {
                    mode: form.mode.unwrap_or_default(),
                    appearances: form.appearances.unwrap_or_default(),
                    results: [form.result1, form.result2, form.result3]
                        .into_iter()
                        .flatten()
                        .collect(),
                    order: form.order.unwrap_or_default(),
                    next_at,
                },
                dry_run: false,
            }
        }
        _ => {
            return Err(ApiError::DeadlineInvalid(
                "confirm you appeared before filing the report".into(),
            ))
        }
    };
    apply(&state, &session, row.project_id, deadline, request).await?;
    Ok(Redirect::to(&model::hearing_coverage::hearing_href(
        deadline,
    )))
}

async fn apply(
    state: &ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
    deadline: Uuid,
    request: Write,
) -> Result<HearingWork, ApiError> {
    let actor = crate::court_dates_api::project_reviewer(state, session, project).await?;
    let pg = crate::court_dates_api::database().await?;
    let now = chrono::Utc::now();
    let work = match request {
        Write::OfferCoverage {
            offer_id,
            substitute,
        } => {
            let action = CoverageAction::Offer {
                offer_id,
                substitute,
            };
            store::hearing_work::coverage(&pg, project, deadline, actor, action, now).await
        }
        Write::AcceptCoverage { offer_id } => {
            let action = CoverageAction::Accept { offer_id };
            store::hearing_work::coverage(&pg, project, deadline, actor, action, now).await
        }
        Write::Objectives { lines, dry_run } => {
            store::hearing_work::objectives(&pg, project, deadline, actor, lines, now, dry_run)
                .await
        }
        Write::Report { report, dry_run } => {
            let matter = store::projects::find_by_id(&state.application_store, project)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?
                .ok_or(ApiError::NotFound)?;
            let zone = store::projects::calendar_timezone(&state.application_store, &matter)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?;
            store::hearing_work::report(&pg, project, deadline, actor, report, zone, now, dry_run)
                .await
        }
    };
    work.map_err(map_error)
}

fn map_error(error: store::hearing_work::Error) -> ApiError {
    use store::hearing_work::Error;
    match error {
        Error::NotFound => ApiError::NotFound,
        Error::Forbidden => ApiError::Forbidden,
        Error::Invalid(message) => ApiError::DeadlineInvalid(message.to_owned()),
        Error::Review(error) => crate::court_dates_api::map_error(error),
        Error::Storage(error) => ApiError::Db(error.to_string()),
    }
}
