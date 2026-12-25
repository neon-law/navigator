//! A Firm's Legal Plans and the plan one Project is paid through. The plan
//! rows are Firm data in PostgreSQL (`docs/legal-plans.md`); a Project links
//! to one by its plan columns, the Plan Case Number first among them.
use super::{ApiError, ApiState, LawyerSession};
use axum::{
    extract::{rejection::JsonRejection, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use model::plan_filing::PlanBillingConfiguration;
use serde::{Deserialize, Serialize};
use store::firm_capability::FirmCapability;
use store::legal_plans::{self, LegalPlan, LegalPlanError, NewLegalPlan, PlanBenefitTerms};
use store::projects::{PlanColumns, Project, ProjectCommandError};
use uuid::Uuid;

/// Refuse with 404 unless the session holds `capability` on `firm` — the
/// same answer as an unknown Firm, so a Firm boundary discloses nothing.
pub(super) async fn authorize(
    state: &ApiState,
    session: &crate::SessionData,
    firm: Uuid,
    capability: FirmCapability,
) -> Result<(), ApiError> {
    let decision = capability
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            firm,
        )
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;
    if !decision.is_allowed() {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Legal Plans are PostgreSQL-native; without PostgreSQL the request fails
/// with `503 legal_plans_unavailable` rather than answering from anywhere
/// else.
pub(super) async fn plan_store() -> Result<store::postgres::PostgresDb, Response> {
    store::postgres::PostgresDb::application()
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({ "error": "legal_plans_unavailable" })),
            )
                .into_response()
        })
}

fn plan_error(error: &LegalPlanError) -> Response {
    let (status, code) = match error {
        LegalPlanError::Invalid(field) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": "legal_plan_invalid", "field": field})),
            )
                .into_response();
        }
        LegalPlanError::PlanNotInFirm => (StatusCode::UNPROCESSABLE_ENTITY, "legal_plan_refused"),
        LegalPlanError::NotFound => (StatusCode::NOT_FOUND, "legal_plan_not_found"),
        LegalPlanError::Exists => (StatusCode::CONFLICT, "legal_plan_exists"),
        LegalPlanError::FilingRuleConflict => {
            (StatusCode::CONFLICT, "legal_plan_filing_rule_conflict")
        }
        LegalPlanError::FeeScheduleConflict => {
            (StatusCode::CONFLICT, "legal_plan_fee_schedule_conflict")
        }
        LegalPlanError::Database(_) => (StatusCode::INTERNAL_SERVER_ERROR, "legal_plan_refused"),
    };
    (status, Json(serde_json::json!({ "error": code }))).into_response()
}

/// `GET /app/api/firms/{id}/legal-plans` — the Firm's plans, name order:
/// where each one is logged into, who to call, and its service levels. Any
/// member of the Firm may read them.
pub(super) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ViewDirectory).await?;
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(match legal_plans::list(&pg, firm).await {
        Ok(plans) => Json(plans).into_response(),
        Err(e) => plan_error(&e),
    })
}

/// `POST /app/api/firms/{id}/legal-plans` — add a plan to the Firm's
/// vocabulary. A name already held by the Firm is a 409.
pub(super) async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(input): Json<NewLegalPlan>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ManageLegalPlans).await?;
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(match legal_plans::create(&pg, firm, &input).await {
        Ok(plan) => (StatusCode::CREATED, Json(plan)).into_response(),
        Err(e) => plan_error(&e),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConfigurationOptions {
    #[serde(default)]
    dry_run: bool,
}

/// Apply Firm-owned plan metadata and filing rules without echoing private terms.
pub(super) async fn configure(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Query(options): Query<ConfigurationOptions>,
    input: Result<Json<PlanBillingConfiguration>, JsonRejection>,
) -> Result<Response, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::NotFound);
    }
    authorize(&state, &session, firm, FirmCapability::ManageLegalPlans).await?;
    let Ok(Json(input)) = input else {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": "legal_plan_configuration_invalid"})),
        )
            .into_response());
    };
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(
        match legal_plans::configure(&pg, firm, &input, options.dry_run).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(error) => plan_error(&error),
        },
    )
}

/// `PUT /app/api/firms/{id}/legal-plans/{plan_id}/claim-filing` — record
/// where and how a plan takes its claims, which the claim packet reads.
pub(super) async fn set_claim_filing(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((firm, plan)): Path<(Uuid, Uuid)>,
    Json(filing): Json<legal_plans::ClaimFiling>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ManageLegalPlans).await?;
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(
        match legal_plans::set_claim_filing(&pg, firm, plan, &filing).await {
            Ok(plan) => Json(plan).into_response(),
            Err(e) => plan_error(&e),
        },
    )
}

/// A plan's logo: the public asset's key, or `null` to clear it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanLogo {
    logo_object_key: Option<String>,
}

/// `PUT /app/api/firms/{id}/legal-plans/{plan_id}/logo` — set the logo every
/// matter linked to the plan shows its lawyers.
pub(super) async fn set_logo(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((firm, plan)): Path<(Uuid, Uuid)>,
    Json(logo): Json<PlanLogo>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ManageLegalPlans).await?;
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(
        match legal_plans::set_logo(&pg, firm, plan, logo.logo_object_key.as_deref()).await {
            Ok(plan) => Json(plan).into_response(),
            Err(e) => plan_error(&e),
        },
    )
}

/// The plan one Project is paid through: the Firm's plan row (portal,
/// contact, service levels) beside the matter's own plan columns.
#[derive(Debug, Serialize)]
struct ProjectPlan {
    project_id: Uuid,
    code: String,
    legal_plan: Option<LegalPlan>,
    /// The Firm's one sending address for this matter; null without a plan.
    plan_contact_email: Option<String>,
    benefit_terms: Option<PlanBenefitTerms>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified_hourly_ceiling_cents: Option<i64>,
    plan_case_number: Option<String>,
    plan_member_id: Option<String>,
    benefit_code: Option<String>,
    plan_matter_type: Option<String>,
    plan_state: Option<String>,
    plan_assigned_on: Option<String>,
    plan_accepted_on: Option<String>,
    plan_closed_on: Option<String>,
}

/// The Project and its Firm, refused as 404 unless the session belongs to
/// that Firm. A Project with no Firm has no plan vocabulary to link into.
pub(super) async fn firm_project(
    state: &ApiState,
    session: &crate::SessionData,
    project_id: Uuid,
) -> Result<(Project, Uuid), ApiError> {
    let project = store::projects::find_by_id(&state.application_store, project_id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    authorize(state, session, firm, FirmCapability::ViewDirectory).await?;
    Ok((project, firm))
}

/// The matter's plan columns beside its Firm plan row. PostgreSQL is read
/// only for a matter that links a plan.
async fn project_plan_view(firm: Uuid, project: Project) -> Result<ProjectPlan, Response> {
    let (legal_plan, plan_contact_email, benefit_terms) = if let Some(id) = project.legal_plan_id {
        let pg = plan_store().await?;
        let legal_plan = legal_plans::find(&pg, firm, id)
            .await
            .map_err(|e| plan_error(&e))?;
        let benefit_terms = legal_plans::project_benefit_terms(&pg, firm, project.id)
            .await
            .map_err(|e| plan_error(&e))?;
        let plan_contact_email = legal_plans::contact_email(&pg, firm)
            .await
            .map_err(|e| plan_error(&e))?;
        (legal_plan, plan_contact_email, benefit_terms)
    } else {
        (None, None, None)
    };
    Ok(ProjectPlan {
        project_id: project.id,
        code: project.code,
        legal_plan,
        plan_contact_email,
        verified_hourly_ceiling_cents: benefit_terms
            .as_ref()
            .and_then(legal_plans::verified_hourly_ceiling),
        benefit_terms,
        plan_case_number: project.plan_case_number,
        plan_member_id: project.plan_member_id,
        benefit_code: project.benefit_code,
        plan_matter_type: project.plan_matter_type,
        plan_state: project.plan_state,
        plan_assigned_on: project.plan_assigned_on,
        plan_accepted_on: project.plan_accepted_on,
        plan_closed_on: project.plan_closed_on,
    })
}

/// The refusal for a plan name the Firm does not hold, naming the verbs that
/// list the Firm's plans and add one.
const PLAN_NOT_IN_FIRM: &str = "legal_plan does not name one of the Firm's legal plans; \
     `navigator legal-plans --firm <firm> list` shows them and \
     `navigator legal-plans --firm <firm> create --name <plan>` adds one";

/// `GET /app/api/projects/{id}/legal-plan` — how this matter is paid: its
/// plan, Plan Case Number, and plan dates. `legal_plan` is null for a matter
/// no plan referred.
pub(super) async fn project(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (project, firm) = firm_project(&state, &session, project_id).await?;
    Ok(match project_plan_view(firm, project).await {
        Ok(view) => Json(view).into_response(),
        Err(refused) => refused,
    })
}

/// The fields a `PATCH` may change. An absent field keeps its value; an
/// empty string clears it. `legal_plan` names one of the Firm's plans,
/// ignoring case.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectPlanPatch {
    legal_plan: Option<String>,
    benefit_terms: Option<PlanBenefitTerms>,
    plan_case_number: Option<String>,
    plan_member_id: Option<String>,
    benefit_code: Option<String>,
    plan_matter_type: Option<String>,
    plan_state: Option<String>,
    plan_assigned_on: Option<String>,
    plan_accepted_on: Option<String>,
    plan_closed_on: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum ProjectPlanUpdate {
    Manifest(ManifestPlanUpdate),
    Fields(ProjectPlanPatch),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManifestPlanUpdate {
    manifest_legal_plan: ManifestPlan,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestPlan {
    name: String,
    firm_id: Uuid,
    brand: String,
    #[serde(default)]
    dry_run: bool,
}

async fn apply_manifest_plan(
    state: &ApiState,
    session: &crate::SessionData,
    project: &Project,
    firm: Uuid,
    request: ManifestPlan,
) -> Result<Response, ApiError> {
    if session.scope.is_some()
        || firm != request.firm_id
        || project.brand != request.brand
        || !store::projects::can_access_as_lawyer(
            &state.application_store,
            session.person_id,
            session.role,
            project.id,
        )
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
    {
        return Err(ApiError::NotFound);
    }
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let plan = match legal_plans::find_by_name(&pg, firm, &request.name).await {
        Ok(Some(plan)) => plan,
        Ok(None) => {
            return Err(ApiError::Project(ProjectCommandError::Invalid(
                PLAN_NOT_IN_FIRM,
            )));
        }
        Err(error) => return Ok(plan_error(&error)),
    };
    store::projects::link_manifest_legal_plan(
        &state.application_store,
        project,
        firm,
        &request.brand,
        plan.id,
        request.dry_run,
    )
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Overlay one supplied value: absent keeps, empty clears, anything else
/// is trimmed and set.
fn overlay(current: &mut Option<String>, supplied: Option<String>) {
    if let Some(value) = supplied {
        let value = value.trim();
        *current = (!value.is_empty()).then(|| value.to_string());
    }
}

/// `PATCH /app/api/projects/{id}/legal-plan` — link the matter to one of
/// the Firm's plans and record its Plan Case Number and plan dates. The
/// fields not supplied keep their values; `store::projects::set_plan_columns`
/// validates the rest and refuses a plan of another Firm.
pub(super) async fn set_project(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
    Json(update): Json<ProjectPlanUpdate>,
) -> Result<Response, ApiError> {
    let (project, firm) = firm_project(&state, &session, project_id).await?;
    let patch = match update {
        ProjectPlanUpdate::Manifest(update) => {
            return apply_manifest_plan(
                &state,
                &session,
                &project,
                firm,
                update.manifest_legal_plan,
            )
            .await;
        }
        ProjectPlanUpdate::Fields(patch) => patch,
    };
    let pg = match plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let mut columns = PlanColumns::of(&project);
    if let Some(name) = patch.legal_plan.as_deref().map(str::trim) {
        columns.legal_plan_id = if name.is_empty() {
            None
        } else {
            match legal_plans::find_by_name(&pg, firm, name).await {
                Ok(Some(plan)) => Some(plan.id),
                Ok(None) => {
                    return Err(ApiError::Project(ProjectCommandError::Invalid(
                        PLAN_NOT_IN_FIRM,
                    )))
                }
                Err(e) => return Ok(plan_error(&e)),
            }
        };
    }
    overlay(&mut columns.plan_case_number, patch.plan_case_number);
    overlay(&mut columns.plan_member_id, patch.plan_member_id);
    overlay(&mut columns.benefit_code, patch.benefit_code);
    overlay(&mut columns.plan_matter_type, patch.plan_matter_type);
    overlay(&mut columns.plan_state, patch.plan_state);
    overlay(&mut columns.plan_assigned_on, patch.plan_assigned_on);
    overlay(&mut columns.plan_accepted_on, patch.plan_accepted_on);
    overlay(&mut columns.plan_closed_on, patch.plan_closed_on);
    let updated = store::projects::set_plan_columns_with_benefit(
        &state.application_store,
        &pg,
        project_id,
        &columns,
        patch.benefit_terms.as_ref(),
    )
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(match project_plan_view(firm, updated).await {
        Ok(view) => Json(view).into_response(),
        Err(refused) => refused,
    })
}

#[cfg(test)]
mod tests {
    use super::overlay;

    #[test]
    fn an_absent_field_keeps_an_empty_one_clears_and_a_value_is_trimmed() {
        let mut kept = Some("4900000-001".to_string());
        overlay(&mut kept, None);
        assert_eq!(kept.as_deref(), Some("4900000-001"));
        overlay(&mut kept, Some("  ".into()));
        assert_eq!(kept, None);
        overlay(&mut kept, Some(" 412590 ".into()));
        assert_eq!(kept.as_deref(), Some("412590"));
    }
}
