use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

const MAX_NOTE_BYTES: usize = 2_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SlackNoteRequest {
    request_id: Uuid,
    body: String,
}

pub(crate) async fn post_slack_note(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<SlackNoteRequest>,
) -> Result<Json<cloud::slack::NoteReceipt>, ApiError> {
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let body = input.body.trim();
    if body.is_empty() || body.len() > MAX_NOTE_BYTES || input.request_id.is_nil() {
        return Err(ApiError::CommunicationInvalid(
            "supply a request ID and a nonempty Slack note of at most 2,000 bytes".into(),
        ));
    }

    let db = &state.application_store;
    let key =
        model::documents::sha256_hex(format!("{project}/{actor}/{}", input.request_id).as_bytes());
    let Some(lane) = store::project_slack::try_lock_note(db, &key)
        .await
        .map_err(db_error)?
    else {
        return Err(ApiError::CommunicationInvalid(
            "this Slack note request is in progress; retry with the same request ID".into(),
        ));
    };
    let channel = authorized_channel(&state, actor, project).await?;
    let service = state
        .integration_providers
        .slack(db, project)
        .await
        .map_err(|_| {
            ApiError::CommunicationInvalid(
                "connect the Project Firm's Slack integration before posting a note".into(),
            )
        })?;
    let receipt = tokio::time::timeout(
        Duration::from_secs(20),
        service.post_private_note(&channel, &key, body),
    )
    .await
    .map_err(|_| {
        ApiError::CommunicationInvalid(
            "Slack readback timed out; retry with the same request ID".into(),
        )
    })?
    .map_err(|error| note_error(&error))?;
    lane.finish().await.map_err(db_error)?;
    Ok(Json(receipt))
}

async fn authorized_channel(state: &ApiState, actor: Uuid, id: Uuid) -> Result<String, ApiError> {
    use store::firms::FirmMembership;

    let db = &state.application_store;
    let project = store::projects::find_by_id(db, id)
        .await
        .map_err(db_error)?
        .ok_or(ApiError::NotFound)?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    let membership = store::firms::membership_for_person(db, actor, firm)
        .await
        .map_err(db_error)?;
    if !membership.is_some_and(|role| {
        matches!(
            role.membership,
            FirmMembership::Lawyer | FirmMembership::Admin
        )
    }) || !store::projects::has_firm_participation(db, actor, id)
        .await
        .map_err(db_error)?
    {
        return Err(ApiError::NotFound);
    }
    project.internal_slack_channel_id.ok_or_else(|| ApiError::CommunicationInvalid(
        "the Project has no recorded private Slack channel; ask a Firm admin to reconcile its surfaces".into()
    ))
}

fn note_error(error: &cloud::slack::SlackError) -> ApiError {
    use cloud::slack::SlackError;
    let message = match error {
        SlackError::NotPrivate => "the recorded Slack channel must be active, private, and unshared",
        SlackError::NoteKeyConflict => "this Slack note request ID already names different text",
        _ => "Slack could not verify the note; check the Firm bot's channel access and retry with the same request ID",
    };
    ApiError::CommunicationInvalid(message.into())
}

fn db_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_unreachable_store_refuses_the_note_before_slack_is_asked() {
        let state = crate::expense_forms::tests::api_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let mut session =
            crate::SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(Uuid::new_v4());
        let send = |body: &str| {
            post_slack_note(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path(Uuid::new_v4()),
                Json(SlackNoteRequest {
                    request_id: Uuid::new_v4(),
                    body: body.into(),
                }),
            )
        };
        assert!(matches!(send("Synthetic note").await, Err(ApiError::Db(_))));
        assert!(matches!(
            send("   ").await,
            Err(ApiError::CommunicationInvalid(_))
        ));
    }
}
