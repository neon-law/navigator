use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

const MAX_NOTE_BYTES: usize = 2_000;
const READBACK_LIMIT: Duration = Duration::from_secs(20);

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
    post_note_within(READBACK_LIMIT, &state, &session, project, &input).await
}

async fn post_note_within(
    limit: Duration,
    state: &ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
    input: &SlackNoteRequest,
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
    let channel = authorized_channel(state, actor, project).await?;
    let service = state
        .integration_providers
        .slack(db, project)
        .await
        .map_err(|_| {
            ApiError::CommunicationInvalid(
                "connect the Project Firm's Slack integration before posting a note".into(),
            )
        })?;
    let receipt = tokio::time::timeout(limit, service.post_private_note(&channel, &key, body))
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

    /// A Firm whose Slack is this client.
    struct Connected(std::sync::Arc<cloud::SlackClient>);

    #[async_trait::async_trait]
    impl crate::integrations::IntegrationProviders for Connected {
        async fn slack(
            &self,
            _: &store::application_store::ApplicationStore,
            _: Uuid,
        ) -> Result<std::sync::Arc<dyn cloud::SlackService>, crate::integrations::IntegrationError>
        {
            Ok(self.0.clone())
        }
    }

    /// A Firm that has connected nothing.
    struct Unconnected;

    impl crate::integrations::IntegrationProviders for Unconnected {}

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_silent_slack_or_a_failed_read_leaves_the_note_retryable() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            use store::test_support as fixtures;
            let (firm, admin) = fixtures::seed_firm_with_new_brand(&db, "slack-note").await;
            let project =
                fixtures::seed_project_on_firm(&db, Some(firm), "Slack note matter").await;
            fixtures::grant_project_firm_admin(&db, project.id, admin).await;
            store::projects::add_participation(&db, project.id, admin, "admin")
                .await
                .unwrap();
            let mut session =
                crate::SessionData::fresh("synthetic-admin", store::persons::Role::Admin);
            session.person_id = Some(admin);
            let slack = cloud::FakeSlack::default();
            let channel = cloud::SlackService::create_private_channel(&slack, "sample-note")
                .await
                .unwrap();
            sqlx::query("UPDATE project SET internal_slack_channel_id=$1 WHERE id=$2")
                .bind(&channel.id)
                .bind(project.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let note = SlackNoteRequest {
                request_id: Uuid::new_v4(),
                body: "Synthetic note".into(),
            };

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let silent = format!("http://{}", listener.local_addr().unwrap());
            let mut state = crate::expense_forms::tests::api_state(db.clone()).await;
            // A Clerk of the Firm posts no note.
            let member = async |membership: &'static str| {
                sqlx::query("UPDATE person_firm_role SET membership=$1 WHERE person_id=$2")
                    .bind(membership)
                    .bind(admin)
                    .execute(pg.pool())
                    .await
                    .unwrap();
            };
            member("clerk").await;
            let clerk = authorized_channel(&state, admin, project.id).await;
            member("admin").await;
            assert!(matches!(clerk, Err(ApiError::NotFound)));
            state.integration_providers = std::sync::Arc::new(Unconnected);
            let asked = SlackNoteRequest {
                request_id: Uuid::new_v4(),
                body: "Synthetic note".into(),
            };
            let unconnected =
                post_note_within(READBACK_LIMIT, &state, &session, project.id, &asked).await;
            assert!(matches!(
                unconnected,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("connect")
            ));
            // This Slack accepts the request and never answers.
            state.integration_providers = std::sync::Arc::new(Connected(std::sync::Arc::new(
                cloud::SlackClient::with_base_url("synthetic", &silent),
            )));
            let late = Duration::from_millis(20);
            let timed_out = post_note_within(late, &state, &session, project.id, &note).await;
            assert!(matches!(
                timed_out,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("timed out")
            ));

            let mut providers = crate::integrations::FakeIntegrations::new();
            providers.slack = slack;
            state.integration_providers = std::sync::Arc::new(providers);
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let session = session.clone();
                Box::pin(async move {
                    let note = SlackNoteRequest {
                        request_id: Uuid::new_v4(),
                        body: "Synthetic note".into(),
                    };
                    let posted =
                        post_note_within(READBACK_LIMIT, &state, &session, project.id, &note).await;
                    matches!(posted, Err(ApiError::Db(_)))
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            let sent = post_note_within(READBACK_LIMIT, &state, &session, project.id, &note).await;
            assert!(matches!(
                sent,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("could not verify")
            ));

            let answering = wiremock::MockServer::start().await;
            let id = channel.id.as_str();
            let permalink = "https://example.slack.com/archives/C1/p42000001";
            for (path, body) in [
                (
                    "/conversations.info",
                    serde_json::json!({"ok": true, "channel": {
                        "id": id, "name": "sample-note", "is_private": true
                    }}),
                ),
                (
                    "/conversations.history",
                    serde_json::json!({"ok": true, "messages": []}),
                ),
                (
                    "/chat.postMessage",
                    serde_json::json!({"ok": true, "ts": "42.000001"}),
                ),
                (
                    "/chat.getPermalink",
                    serde_json::json!({"ok": true, "channel": id, "permalink": permalink}),
                ),
            ] {
                wiremock::Mock::given(wiremock::matchers::path(path))
                    .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                    .expect(1)
                    .mount(&answering)
                    .await;
            }
            state.integration_providers = std::sync::Arc::new(Connected(std::sync::Arc::new(
                cloud::SlackClient::with_base_url("synthetic", answering.uri()),
            )));
            // Another request holding this note's key posts nothing.
            let key = format!("{}/{admin}/{}", project.id, note.request_id);
            let key = model::documents::sha256_hex(key.as_bytes());
            let holder = store::project_slack::try_lock_note(&db, &key)
                .await
                .unwrap();
            let busy = post_note_within(READBACK_LIMIT, &state, &session, project.id, &note).await;
            assert!(matches!(
                busy,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("in progress")
            ));
            holder.unwrap().finish().await.unwrap();
            let posted = post_note_within(READBACK_LIMIT, &state, &session, project.id, &note)
                .await
                .unwrap();
            assert_eq!(posted.0.permalink, permalink);
        })
        .await;
    }
}
