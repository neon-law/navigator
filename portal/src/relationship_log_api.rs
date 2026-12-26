//! Authenticated Relationship Log, Relationship Edge, and Person–Entity Role
//! writes plus observations attached to graph reads.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{bad_request, graph_store, participates_as_firm, ApiError, ApiState, LawyerSession};

use model::relationship_kinds::{EntityRole as CanonicalEntityRole, RelationshipKind};
use store::relationship_logs::scoped as graph_logs;
use store::relationships::{Endpoint, NewRelationship, RelationshipAttribution, SOURCE_MANUAL};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordRelationshipObservation {
    request_id: Uuid,
    scope: graph_logs::Scope,
    firm_id: Option<Uuid>,
    project_id: Option<Uuid>,
    subject: graph_logs::Subject,
    subject_id: Option<Uuid>,
    person_email: Option<String>,
    action: String,
    detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GraphEndpoint {
    Person,
    Entity,
}

impl From<GraphEndpoint> for Endpoint {
    fn from(endpoint: GraphEndpoint) -> Self {
        match endpoint {
            GraphEndpoint::Person => Self::Person,
            GraphEndpoint::Entity => Self::Entity,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordRelationshipEdge {
    request_id: Uuid,
    from: GraphEndpoint,
    from_id: Uuid,
    to: GraphEndpoint,
    to_id: Uuid,
    kind: String,
    #[serde(default)]
    project_id: Option<Uuid>,
    #[serde(default)]
    firm_id: Option<Uuid>,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Serialize)]
struct RelationshipEdgeReceipt {
    id: Uuid,
    #[serde(flatten)]
    edge: store::relationships::Relationship,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordEntityRole {
    person_id: Uuid,
    entity_id: Uuid,
    role: String,
    #[serde(default)]
    project_id: Option<Uuid>,
    #[serde(default)]
    firm_id: Option<Uuid>,
}

fn interactive_lawyer_actor(lawyer: &LawyerSession) -> Result<Uuid, ApiError> {
    let actor_id = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    if lawyer.0.scope.is_some() || lawyer.0.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    Ok(actor_id)
}

enum ScopeResolution {
    Resolved {
        firm_id: Uuid,
        project_id: Option<Uuid>,
    },
    Rejected(Response),
}

async fn resolve_write_scope(
    state: &ApiState,
    lawyer: &LawyerSession,
    actor_id: Uuid,
    firm_id: Option<Uuid>,
    project_id: Option<Uuid>,
) -> Result<ScopeResolution, ApiError> {
    if let Some(project_id) = project_id {
        if !participates_as_firm(state, lawyer, project_id).await {
            return Err(ApiError::NotFound);
        }
        let project_firm_id = store::projects::find_by_id(&state.application_store, project_id)
            .await
            .map_err(|e| ApiError::Db(e.to_string()))?
            .and_then(|project| project.firm_id)
            .ok_or(ApiError::NotFound)?;
        if let Some(requested_firm) = firm_id {
            if requested_firm != project_firm_id {
                return Ok(ScopeResolution::Rejected(bad_request(
                    "invalid_relationship_scope",
                    "firm_id does not match the Project's Firm.",
                )));
            }
        }
        if !has_relationship_log_membership(state, lawyer, project_firm_id).await {
            return Err(ApiError::NotFound);
        }
        return Ok(ScopeResolution::Resolved {
            firm_id: project_firm_id,
            project_id: Some(project_id),
        });
    }
    if let Some(firm_id) = firm_id {
        if !has_relationship_log_membership(state, lawyer, firm_id).await {
            return Err(ApiError::NotFound);
        }
        return Ok(ScopeResolution::Resolved {
            firm_id,
            project_id: None,
        });
    }
    let memberships = store::firms::memberships_for_person(&state.application_store, actor_id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;
    let mut authorized = Vec::new();
    for membership in memberships {
        if !authorized.contains(&membership.firm_id)
            && has_relationship_log_membership(state, lawyer, membership.firm_id).await
        {
            authorized.push(membership.firm_id);
        }
    }
    match authorized.as_slice() {
        [only] => Ok(ScopeResolution::Resolved {
            firm_id: *only,
            project_id: None,
        }),
        [] => Err(ApiError::NotFound),
        _ => Ok(ScopeResolution::Rejected(bad_request(
            "ambiguous_firm",
            "Supply project_id or firm_id when you belong to more than one Firm.",
        ))),
    }
}

async fn ensure_endpoint_exists(
    application_store: &store::application_store::ApplicationStore,
    endpoint: Endpoint,
    id: Uuid,
) -> Result<(), ApiError> {
    let found = match endpoint {
        Endpoint::Person => store::persons::find_by_id(application_store, id)
            .await
            .map_err(|e| ApiError::Db(e.to_string()))?
            .is_some(),
        Endpoint::Entity => store::entities::find_by_id(application_store, id)
            .await
            .map_err(|e| ApiError::Db(e.to_string()))?
            .is_some(),
    };
    if !found {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

fn endpoints_match_kind(kind: RelationshipKind, from: Endpoint, to: Endpoint) -> bool {
    match kind {
        RelationshipKind::Employs => from == Endpoint::Entity && to == Endpoint::Person,
        RelationshipKind::ReportsTo => from == Endpoint::Person && to == Endpoint::Person,
        RelationshipKind::OfCounselTo => to == Endpoint::Entity,
        _ => true,
    }
}

pub(super) async fn record_relationship_edge(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Json(input): Json<RecordRelationshipEdge>,
) -> Result<Response, ApiError> {
    let actor_id = interactive_lawyer_actor(&lawyer)?;
    let Ok(kind) = input.kind.parse::<RelationshipKind>() else {
        return Ok(bad_request(
            "invalid_relationship_kind",
            "Supply a canonical Relationship Edge kind.",
        ));
    };
    let (from, to) = (Endpoint::from(input.from), Endpoint::from(input.to));
    if (from == to && input.from_id == input.to_id) || !endpoints_match_kind(kind, from, to) {
        return Ok(bad_request(
            "invalid_relationship_endpoints",
            "Endpoint types do not match the Relationship Edge kind.",
        ));
    }
    let detail = match input.detail {
        Some(raw) if raw.len() > 8192 => {
            return Ok(bad_request(
                "invalid_relationship_detail",
                "Supply a detail of up to 8 KiB.",
            ));
        }
        Some(raw) => {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        None => None,
    };
    let (firm_id, project_id) =
        match resolve_write_scope(&state, &lawyer, actor_id, input.firm_id, input.project_id)
            .await?
        {
            ScopeResolution::Resolved {
                firm_id,
                project_id,
            } => (firm_id, project_id),
            ScopeResolution::Rejected(response) => return Ok(response),
        };
    ensure_endpoint_exists(&state.application_store, from, input.from_id).await?;
    ensure_endpoint_exists(&state.application_store, to, input.to_id).await?;
    if let Err(response) = graph_store().await {
        return Ok(response);
    }
    let edge = match store::relationships::record_attributed(
        &state.application_store,
        &NewRelationship {
            from,
            from_id: input.from_id,
            to,
            to_id: input.to_id,
            kind: kind.as_str().to_owned(),
            confidence_pct: 100,
            source_kind: SOURCE_MANUAL.to_owned(),
            source_id: Some(input.request_id),
            detail,
        },
        RelationshipAttribution {
            request_id: input.request_id,
            firm_id,
            project_id,
            actor_person_id: actor_id,
        },
    )
    .await
    {
        Ok(edge) => edge,
        Err(store::relationships::RelationshipError::RequestConflict) => {
            return Ok((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "relationship_request_conflict",
                    "message": "this request_id was already used for a different Relationship Edge."
                })),
            )
                .into_response());
        }
        Err(error) => return Err(ApiError::Db(error.to_string())),
    };
    Ok((
        StatusCode::CREATED,
        Json(RelationshipEdgeReceipt {
            id: input.request_id,
            edge,
        }),
    )
        .into_response())
}

pub(super) async fn record_entity_role(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Json(input): Json<RecordEntityRole>,
) -> Result<Response, ApiError> {
    let actor_id = interactive_lawyer_actor(&lawyer)?;
    let Ok(role) = input.role.parse::<CanonicalEntityRole>() else {
        return Ok(bad_request(
            "invalid_entity_role",
            "Supply a canonical Person-Entity Role.",
        ));
    };
    let firm_id =
        match resolve_write_scope(&state, &lawyer, actor_id, input.firm_id, input.project_id)
            .await?
        {
            ScopeResolution::Resolved { firm_id, .. } => firm_id,
            ScopeResolution::Rejected(response) => return Ok(response),
        };
    ensure_endpoint_exists(&state.application_store, Endpoint::Person, input.person_id).await?;
    ensure_endpoint_exists(&state.application_store, Endpoint::Entity, input.entity_id).await?;
    if let Err(response) = graph_store().await {
        return Ok(response);
    }
    let tie = match store::entity_roles::grant_for_firm(
        &state.application_store,
        input.person_id,
        input.entity_id,
        role.as_str(),
        firm_id,
    )
    .await
    {
        Ok(tie) => tie,
        Err(store::entity_roles::EntityRoleError::AttributionConflict) => {
            return Ok((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "entity_role_conflict",
                    "message": "this Person-Entity Role could not be recorded for this Firm and needs review."
                })),
            )
                .into_response());
        }
        Err(error) => return Err(ApiError::Db(error.to_string())),
    };
    Ok((StatusCode::CREATED, Json(tie)).into_response())
}

pub(super) async fn record_relationship_observation(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Json(input): Json<RecordRelationshipObservation>,
) -> Result<Response, ApiError> {
    let actor_id = interactive_lawyer_actor(&lawyer)?;
    if input.action.is_empty()
        || input.action.len() > 48
        || !input
            .action
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        || input.detail.trim().is_empty()
        || input.detail.len() > 8192
    {
        return Ok(bad_request(
            "invalid_relationship_log",
            "Supply a lower snake_case type and a detail of up to 8 KiB.",
        ));
    }
    // Lawyers write on a Project only; the lawyer and Firm graphs derive from it.
    let (graph_logs::Scope::Project, Some(project_id), None) =
        (input.scope, input.project_id, input.firm_id)
    else {
        return Ok(bad_request(
            "invalid_relationship_scope",
            "Record the observation on a Project; the lawyer and Firm graphs derive from it.",
        ));
    };
    if !participates_as_firm(&state, &lawyer, project_id).await {
        return Err(ApiError::NotFound);
    }
    let firm_id = store::projects::find_by_id(&state.application_store, project_id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .and_then(|project| project.firm_id)
        .ok_or(ApiError::NotFound)?;
    if !has_relationship_log_membership(&state, &lawyer, firm_id).await {
        return Err(ApiError::NotFound);
    }
    let subject_id = match (
        input.subject,
        input.subject_id,
        input.person_email.as_deref(),
    ) {
        (_, Some(id), None) => id,
        (graph_logs::Subject::Person, None, Some(email)) if !email.trim().is_empty() => {
            store::persons::find_by_any_email(&state.application_store, email.trim())
                .await
                .map_err(|_| ApiError::Db("Person lookup failed".into()))?
                .ok_or(ApiError::NotFound)?
                .id
        }
        _ => {
            return Ok(bad_request(
                "invalid_relationship_subject",
                "Supply a subject id or, for a Person, one email address.",
            ));
        }
    };
    let pg = match graph_store().await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let result = graph_logs::append(
        &pg,
        &graph_logs::Append {
            request_id: input.request_id,
            firm_id,
            project_id,
            actor_id,
            subject: input.subject,
            subject_id,
            action: &input.action,
            detail: &input.detail,
        },
    )
    .await
    .map_err(|e| ApiError::Db(e.to_string()))?;
    match result {
        graph_logs::AppendResult::Recorded => Ok((
            StatusCode::CREATED,
            Json(serde_json::json!({"id": input.request_id})),
        )
            .into_response()),
        graph_logs::AppendResult::ScopeOrSubjectUnavailable => Err(ApiError::NotFound),
        graph_logs::AppendResult::RequestIdInUse => Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "request_id_in_use"})),
        )
            .into_response()),
    }
}

#[derive(Serialize)]
struct GraphWithObservations<T> {
    #[serde(flatten)]
    view: T,
    relationship_logs: Vec<graph_logs::Observation>,
}

pub(super) async fn graph_with_observations(
    pg: &store::postgres::PostgresDb,
    scope: graph_logs::Scope,
    id: Uuid,
    viewer: Option<Uuid>,
    view: impl Serialize,
) -> Result<Response, ApiError> {
    let relationship_logs = if let Some(viewer) = viewer {
        graph_logs::for_graph(pg, scope, id, viewer)
            .await
            .map_err(|e| ApiError::Db(e.to_string()))?
    } else {
        Vec::new()
    };
    Ok(Json(GraphWithObservations {
        view,
        relationship_logs,
    })
    .into_response())
}

pub(super) async fn has_relationship_log_membership(
    state: &ApiState,
    lawyer: &LawyerSession,
    firm_id: Uuid,
) -> bool {
    store::firm_capability::FirmCapability::AccessRelationshipObservations
        .resolve(
            &state.application_store,
            lawyer.0.role,
            lawyer.0.person_id,
            firm_id,
        )
        .await
        .is_ok_and(store::firm_capability::FirmCapabilityDecision::is_allowed)
}

pub(super) async fn may_view_firm_graph(
    state: &ApiState,
    lawyer: &LawyerSession,
    firm_id: Uuid,
) -> bool {
    store::firm_capability::FirmCapability::ViewDirectory
        .resolve(
            &state.application_store,
            lawyer.0.role,
            lawyer.0.person_id,
            firm_id,
        )
        .await
        .is_ok_and(store::firm_capability::FirmCapabilityDecision::is_allowed)
}
