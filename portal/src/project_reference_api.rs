//! Authorized reads and corrections of existing Project References.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use store::project_references::{self, Party, ReferenceChange, ReferenceChangeError};
use uuid::Uuid;

use super::{bad_request, participates_as_firm, ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangeReference {
    party: ReferenceParty,
    reason: String,
    change: ReferenceChange,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ReferenceParty {
    Person { id: Uuid },
    Entity { id: Uuid },
}

impl From<ReferenceParty> for Party {
    fn from(input: ReferenceParty) -> Self {
        match input {
            ReferenceParty::Person { id } => Self::person(id),
            ReferenceParty::Entity { id } => Self::entity(id),
        }
    }
}

pub(super) async fn list(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
) -> Result<Json<Vec<project_references::ProjectReference>>, ApiError> {
    require_project(&state, &lawyer, project).await?;
    project_references::for_project(&state.application_store, project)
        .await
        .map(Json)
        .map_err(|error| ApiError::Db(error.to_string()))
}

pub(super) async fn change(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<ChangeReference>,
) -> Result<Response, ApiError> {
    require_project(&state, &lawyer, project).await?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    match project_references::change(
        project,
        actor,
        input.party.into(),
        &input.reason,
        &input.change,
    )
    .await
    {
        Ok(changed) => Ok(Json(serde_json::json!({ "changed": changed })).into_response()),
        Err(ReferenceChangeError::NotFound) => Err(ApiError::NotFound),
        Err(
            error @ (ReferenceChangeError::Duplicate
            | ReferenceChangeError::SharedEntity
            | ReferenceChangeError::EntityTypeConflict),
        ) => Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "reference_conflict",
                "message": error.to_string(),
            })),
        )
            .into_response()),
        Err(
            error @ (ReferenceChangeError::UnknownEntityType(_)
            | ReferenceChangeError::PersonHasNoEntityType
            | ReferenceChangeError::Reference(
                project_references::ProjectReferenceError::UnknownReason(_),
            )),
        ) => Ok(bad_request("invalid_reference", &error.to_string())),
        Err(error) => Err(ApiError::Db(error.to_string())),
    }
}

async fn require_project(
    state: &ApiState,
    lawyer: &LawyerSession,
    project: Uuid,
) -> Result<(), ApiError> {
    if lawyer.0.scope.is_some() || lawyer.0.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    if !participates_as_firm(state, lawyer, project).await {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use store::project_references::{REASON_REGISTERED_AGENT, REASON_SIGNATORY};

    fn body(party: &str, id: Uuid, reason: &str, change: &serde_json::Value) -> ChangeReference {
        serde_json::from_value(serde_json::json!({
            "party": {"kind": party, "id": id},
            "reason": reason,
            "change": change,
        }))
        .unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one correction walked through each refusal
    async fn a_correction_answers_with_the_refusal_the_store_names() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "references").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Reference corrections")
                    .await;
            let lawyer = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Reference Lawyer",
                    "reference-lawyer@example.test",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            let session = crate::SessionData {
                person_id: Some(lawyer.id),
                ..crate::SessionData::fresh("synthetic-references", store::persons::Role::Lawyer)
            };
            let agent = store::test_support::dri_person(&db).await;
            for reason in [REASON_REGISTERED_AGENT, REASON_SIGNATORY] {
                project_references::reference(&db, project.id, Party::person(agent), reason)
                    .await
                    .unwrap();
            }
            let send = |session: crate::SessionData, project: Uuid, input: ChangeReference| {
                change(
                    State(state.clone()),
                    LawyerSession(session),
                    Path(project),
                    Json(input),
                )
            };
            let retype =
                |reason: &str| serde_json::json!({"operation": "retype", "new_reason": reason});
            let agent_body = |change| body("person", agent, REASON_REGISTERED_AGENT, &change);

            let listed = list(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(project.id),
            )
            .await
            .unwrap();
            assert_eq!(listed.0.len(), 2);

            let duplicate = send(
                session.clone(),
                project.id,
                agent_body(retype(REASON_SIGNATORY)),
            )
            .await
            .unwrap();
            assert_eq!(duplicate.status(), StatusCode::CONFLICT);
            let unknown = send(session.clone(), project.id, agent_body(retype("bystander")))
                .await
                .unwrap();
            assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
            let entity_type =
                serde_json::json!({"operation": "correct_entity_type", "entity_type": "LLC"});
            let person_type = send(session.clone(), project.id, agent_body(entity_type))
                .await
                .unwrap();
            assert_eq!(person_type.status(), StatusCode::BAD_REQUEST);

            let remove = || serde_json::json!({"operation": "remove"});
            let absent = send(
                session.clone(),
                project.id,
                body("entity", Uuid::now_v7(), REASON_SIGNATORY, &remove()),
            )
            .await;
            assert!(matches!(absent, Err(ApiError::NotFound)));
            let elsewhere = send(session.clone(), Uuid::now_v7(), agent_body(remove())).await;
            assert!(matches!(elsewhere, Err(ApiError::NotFound)));
            let mut ci = session.clone();
            ci.source = crate::session::SessionSource::Ci;
            let refused = send(ci, project.id, agent_body(remove())).await;
            assert!(matches!(refused, Err(ApiError::Forbidden)));
            let mut anonymous = session.clone();
            anonymous.person_id = None;
            let refused = send(anonymous, project.id, agent_body(remove())).await;
            assert!(matches!(
                refused,
                Err(ApiError::NotFound | ApiError::Forbidden)
            ));

            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::test_support::hide_table(&pg, "project_reference").await;
            let unread = list(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(project.id),
            )
            .await;
            let unchanged = send(session.clone(), project.id, agent_body(remove())).await;
            store::test_support::restore_table(&pg, "project_reference").await;
            assert!(matches!(unread, Err(ApiError::Db(_))));
            assert!(matches!(unchanged, Err(ApiError::Db(_))));

            let removed = send(session, project.id, agent_body(remove()))
                .await
                .unwrap();
            assert_eq!(removed.status(), StatusCode::OK);
            let left = project_references::for_project(&db, project.id)
                .await
                .unwrap();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].reason, REASON_SIGNATORY);
        })
        .await;
    }
}
