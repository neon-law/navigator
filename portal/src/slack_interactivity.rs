//! Slack interactivity: complete a Deadline from its reminder (LAW-714).
//!
//! A reminder's **Mark complete** button posts here. The door verifies the
//! callback's Slack signature against the Firm's own signing secret, resolves
//! the clicking Slack member to a currently admitted lawyer holding a
//! firm-side participation on the Project, and hands the durable
//! `DeadlineSlackAction` workflow the verified request. Every refusal is a
//! status the worker never sees, so an unauthorized click can never reach
//! the Deadline.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{digest::KeyInit, Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

use crate::api::ApiState;
use workflows::deadline_action::{parse_complete_action_value, COMPLETE_ACTION_ID};

pub(crate) const PATH: &str = "/integrations/slack/interactivity";

/// How far a callback's timestamp may drift from now before the signature
/// counts as expired — Slack's own recommendation.
const SIGNATURE_CLOCK_TOLERANCE_SECONDS: i64 = 300;

/// Verify Slack's `v0` signature over the raw body: HMAC-SHA256 of
/// `v0:{timestamp}:{body}` keyed by the Firm's signing secret.
pub(crate) fn verify_slack_signature(
    signing_secret: &str,
    timestamp: &str,
    body: &[u8],
    signature: &str,
) -> bool {
    let Ok(timestamp) = timestamp.trim().parse::<i64>() else {
        return false;
    };
    let now = chrono::Utc::now().timestamp();
    if now.abs_diff(timestamp) > SIGNATURE_CLOCK_TOLERANCE_SECONDS.unsigned_abs() {
        return false;
    }
    let expected = sign_slack_body(signing_secret, timestamp, body);
    // Compare the full `v0=`-prefixed digests: a signature with a wrong
    // prefix, length, or byte never compares equal. Timing is dominated by
    // the HMAC itself.
    let claimed = signature.trim();
    claimed.len() == expected.len()
        && claimed
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// The `v0=` hex digest of one callback body.
fn sign_slack_body(signing_secret: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_secret.as_bytes())
        .expect("invariant: HMAC accepts any key length");
    mac.update(format!("v0:{timestamp}:").as_bytes());
    mac.update(body);
    format!("v0={}", hex::encode(mac.finalize().into_bytes()))
}

/// The parts of a Slack interactive callback this door reads. Slack sends
/// more; serde ignores the rest.
#[derive(Debug, Deserialize)]
struct InteractivityPayload {
    #[serde(rename = "type")]
    kind: String,
    user: Option<SlackUser>,
    channel: Option<SlackChannelRef>,
    message: Option<SlackMessageRef>,
    #[serde(default)]
    actions: Vec<SlackAction>,
}

#[derive(Debug, Deserialize)]
struct SlackUser {
    id: String,
}

#[derive(Debug, Deserialize)]
struct SlackChannelRef {
    id: String,
}

#[derive(Debug, Deserialize)]
struct SlackMessageRef {
    ts: String,
}

#[derive(Debug, Deserialize)]
struct SlackAction {
    #[serde(rename = "action_id")]
    action_id: String,
    #[serde(default)]
    value: Option<String>,
}

/// Slack posts the whole callback as one urlencoded `payload` field.
fn parse_form_payload(body: &[u8]) -> Option<InteractivityPayload> {
    for (key, value) in url::form_urlencoded::parse(body) {
        if key == "payload" {
            return serde_json::from_slice(value.as_bytes()).ok();
        }
    }
    None
}

/// `POST /integrations/slack/interactivity` — Slack's Request URL. Verified by
/// the Firm's signing secret, not a session; a click is never a session.
/// Both sides of the result are responses: every refusal is a status Slack
/// sees, never an axum error body.
pub(crate) async fn slack_interactivity_door(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let Some(payload) = parse_form_payload(&body) else {
        return Err(bad_request("invalid_payload"));
    };
    if payload.kind != "block_actions" {
        // An interaction this door does not implement: acknowledge it so
        // Slack does not retry, and change nothing.
        return Ok((StatusCode::OK, Json(serde_json::json!({"ignored": true}))).into_response());
    }
    let Some(action) = payload
        .actions
        .iter()
        .find(|action| action.action_id == COMPLETE_ACTION_ID)
    else {
        return Err(bad_request("unknown_action"));
    };
    let Some(value) = action
        .value
        .as_deref()
        .and_then(parse_complete_action_value)
    else {
        return Err(bad_request("unknown_action"));
    };
    // The Project row comes first so the signature is verified against the
    // right Firm's secret; a callback naming no Project is refused without
    // saying why.
    let project = store::projects::find_by_id(&state.application_store, value.project_id)
        .await
        .map_err(|error| internal_error(&error.to_string()))?
        .ok_or_else(not_found)?;
    let signing_secret = match state
        .integration_providers
        .slack_signing_secret(&state.application_store, project.id)
        .await
    {
        Ok(secret) => secret,
        Err(error) => {
            tracing::warn!(project_id = %project.id, outcome = %error, "Slack interactivity callback refused: the Firm's signing secret is unavailable");
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "interactivity_not_configured",
                    "message": "the Firm's Slack interactivity signing secret is not available, so the callback cannot be verified",
                })),
            )
                .into_response());
        }
    };
    let signature = headers
        .get("x-slack-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let timestamp = headers
        .get("x-slack-request-timestamp")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !verify_slack_signature(&signing_secret, timestamp, &body, signature) {
        tracing::warn!(project_id = %project.id, "Slack interactivity callback failed signature verification");
        return Err(unauthorized());
    }
    let ingress = workflows::trigger::dbos_ingress_from_env().ok();
    Ok(complete_from_click(&state, &project, &payload, value, ingress).await)
}

/// The verified click: resolve the clicker, authorize the action, dispatch
/// the durable completion.
async fn complete_from_click(
    state: &ApiState,
    project: &store::projects::Project,
    payload: &InteractivityPayload,
    action: workflows::deadline_action::CompleteAction,
    ingress: Option<(String, String)>,
) -> Response {
    let (Some(channel), Some(message)) = (payload.channel.as_ref(), payload.message.as_ref())
    else {
        return bad_request("missing_message");
    };
    if project.internal_slack_channel_id.as_deref() != Some(channel.id.as_str()) {
        return forbidden("the reminder is outside the Project's private Slack channel");
    }
    let Some(user) = payload.user.as_ref() else {
        return unauthorized();
    };
    let identity = store::external_identities::find_by_account(
        &state.application_store,
        store::external_identities::ExternalSystem::Slack,
        &user.id,
    )
    .await;
    let Ok(Some(identity)) = identity else {
        tracing::warn!(project_id = %project.id, "Slack interactivity click from an unlinked Slack member");
        return forbidden("no Navigator person is linked to this Slack member");
    };
    let Ok(Some(person)) =
        store::persons::find_by_id(&state.application_store, identity.person_id).await
    else {
        return internal_error("the clicker's Person could not be read");
    };
    // A currently admitted lawyer: admitted today, a firm tier, and holding
    // a firm-side participation row on this Project.
    let admitted = store::persons::is_admitted(&state.application_store, person.id)
        .await
        .unwrap_or(false);
    if !admitted || !person.role.is_lawyer_tier() {
        return forbidden("only an admitted lawyer may complete a Deadline from Slack");
    }
    match store::projects::has_firm_participation(&state.application_store, person.id, project.id)
        .await
    {
        Ok(true) => (),
        Ok(false) => return forbidden("you do not hold a firm-side participation on this Project"),
        Err(error) => return internal_error(&error.to_string()),
    }
    let Some((ingress, token)) = ingress else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "workflows_unavailable",
                "message": "The durable workflow ingress is unavailable."
            })),
        )
            .into_response();
    };
    let workflow_id =
        workflows::trigger::deadline_slack_action_workflow_id(action.deadline_id, &action.revision);
    let mut body = vec![
        ("project_id", project.id.to_string()),
        ("deadline_id", action.deadline_id.to_string()),
        ("actor_person_id", person.id.to_string()),
        ("actor_name", person.name),
        ("channel_id", channel.id.clone()),
        ("message_ts", message.ts.clone()),
        ("revision", action.revision),
        ("project_code", project.code.clone()),
    ];
    if let Some(origin) = &state.canonical_base_url {
        body.push(("portal_origin", origin.clone()));
    }
    match workflows::trigger::start_dbos_deadline_slack_action(&ingress, &token, &body).await {
        Ok(()) => {
            tracing::info!(
                project_id = %project.id,
                deadline_id = %action.deadline_id,
                workflow_id = %workflow_id,
                "Deadline Slack completion queued"
            );
            (
                StatusCode::OK,
                Json(serde_json::json!({"outcome": "queued"})),
            )
                .into_response()
        }
        Err(error) => {
            tracing::error!(project_id = %project.id, deadline_id = %action.deadline_id, %error, "Deadline Slack completion not queued");
            internal_error("the completion could not be queued")
        }
    }
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error": message})),
    )
        .into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({"error": "unknown_callback"})),
    )
        .into_response()
}

fn internal_error(message: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": "internal", "message": message})),
    )
        .into_response()
}

fn forbidden(message: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({"error": "forbidden", "message": message})),
    )
        .into_response()
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({"error": "invalid_signature"})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use axum::Router;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use store::application_store::ApplicationStore;
    use store::external_identities::{self, ExternalSystem};
    use store::firm_secrets::{self, IntegrationProvider, IntegrationSecretKind, SecretPutRequest};
    use store::persons::{self, NewPerson, Role};
    use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};
    use tower::ServiceExt as _;
    use uuid::Uuid;

    async fn callback(
        router: &Router,
        payload: &Value,
        secret: Option<&str>,
    ) -> (StatusCode, Value) {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("payload", &payload.to_string())
            .finish();
        let mut request =
            Request::post(PATH).header("content-type", "application/x-www-form-urlencoded");
        if let Some(secret) = secret {
            let now = chrono::Utc::now().timestamp();
            request = request
                .header("x-slack-request-timestamp", now.to_string())
                .header(
                    "x-slack-signature",
                    sign_slack_body(secret, now, body.as_bytes()),
                );
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn the_mounted_slack_callback_validates_the_event_without_a_browser_session() {
        let router =
            crate::router(crate::test_support::app_state(ApplicationStore::uninitialized()).await);
        for (payload, expected) in [
            (json!({}), "invalid_payload"),
            (json!({"type": "block_actions"}), "unknown_action"),
            (
                json!({"type": "block_actions", "actions": [{"action_id": COMPLETE_ACTION_ID, "value": "invalid"}]}),
                "unknown_action",
            ),
        ] {
            let (status, body) = callback(&router, &payload, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body["error"], expected);
        }
        assert_eq!(
            callback(&router, &json!({"type": "view_closed"}), None).await,
            (StatusCode::OK, json!({"ignored": true}))
        );
    }

    fn reminder(project_id: Uuid) -> Value {
        let action = workflows::deadline_action::CompleteAction {
            project_id,
            deadline_id: Uuid::now_v7(),
            revision: "2026-12-12T18:00:00Z".into(),
        };
        json!({
            "type": "block_actions",
            "actions": [{"action_id": COMPLETE_ACTION_ID,
                         "value": workflows::deadline_action::complete_action_value(&action)}],
            "user": {"id": "UEXAMPLE"},
            "channel": {"id": "CEXAMPLE"},
            "message": {"ts": "1700000000.000100"}
        })
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one door walked through each refusal to its success
    async fn signed_callbacks_require_a_project_channel_and_an_admitted_participant() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm, admin) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm), "Synthetic Slack Callback").await;
            store::projects::set_internal_slack_channel_id(&db, project.id, "CEXAMPLE")
                .await
                .unwrap();
            let payload = reminder(project.id);
            let mut app = crate::test_support::app_state(db.clone()).await;
            let unconfigured = crate::router(app.clone());
            assert_eq!(
                callback(&unconfigured, &reminder(Uuid::now_v7()), None)
                    .await
                    .0,
                StatusCode::NOT_FOUND
            );
            let (status, body) = callback(&unconfigured, &payload, None).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body["error"], "interactivity_not_configured");

            let secret = signing_secret();
            let kms = Arc::new(cloud::FakeKms::new(signing_secret()));
            firm_secrets::put(
                &db,
                SecretPutRequest {
                    actor_role: Role::Admin,
                    actor_person_id: Some(admin),
                    firm_id: firm,
                    provider: IntegrationProvider::Slack,
                    kind: IntegrationSecretKind::SlackSigningSecret,
                    value: &secret,
                },
                kms.as_ref(),
            )
            .await
            .unwrap();
            app.integration_providers = Arc::new(crate::integrations::FirmIntegrations::new(kms));
            let router = crate::router(app);

            assert_eq!(
                callback(&router, &payload, None).await.0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                callback(&router, &payload, Some(&signing_secret())).await.0,
                StatusCode::UNAUTHORIZED
            );
            for (field, value, expected) in [
                ("message", Value::Null, StatusCode::BAD_REQUEST),
                ("channel", json!({"id": "COTHER"}), StatusCode::FORBIDDEN),
                ("user", Value::Null, StatusCode::UNAUTHORIZED),
            ] {
                let mut incomplete = payload.clone();
                incomplete[field] = value;
                assert_eq!(
                    callback(&router, &incomplete, Some(&secret)).await.0,
                    expected
                );
            }

            let (status, body) = callback(&router, &payload, Some(&secret)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                body["message"],
                "no Navigator person is linked to this Slack member"
            );

            let lawyer = persons::create(
                &db,
                &NewPerson::with_role(
                    "Synthetic lawyer",
                    "slack-callback@example.test",
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            external_identities::link(&db, lawyer.id, ExternalSystem::Slack, "UEXAMPLE", None)
                .await
                .unwrap();
            persons::set_admitted(&db, lawyer.id, false).await.unwrap();
            let (status, body) = callback(&router, &payload, Some(&secret)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                body["message"],
                "only an admitted lawyer may complete a Deadline from Slack"
            );

            persons::set_admitted(&db, lawyer.id, true).await.unwrap();
            let (status, body) = callback(&router, &payload, Some(&secret)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                body["message"],
                "you do not hold a firm-side participation on this Project"
            );

            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id: project.id,
                    person_id: lawyer.id,
                    dri: store::participation::DriRequest::Designate(
                        store::projects::DriSide::Lawyer,
                    ),
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
            let click = || {
                let body = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("payload", &payload.to_string())
                    .finish();
                let parsed = parse_form_payload(body.as_bytes()).unwrap();
                let value =
                    parse_complete_action_value(parsed.actions[0].value.as_deref().unwrap())
                        .unwrap();
                (parsed, value)
            };
            let project = store::projects::find_by_id(&db, project.id)
                .await
                .unwrap()
                .unwrap();
            let mut state = crate::expense_forms::tests::api_state(db.clone()).await;
            state.canonical_base_url = Some("https://navigator.example.com".into());
            let (parsed, value) = click();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            for table in ["person", "person_project_role"] {
                store::test_support::hide_table(&pg, table).await;
                let (clicked, action) = click();
                let lost = complete_from_click(&state, &project, &clicked, action, None).await;
                store::test_support::restore_table(&pg, table).await;
                assert_eq!(lost.status(), StatusCode::INTERNAL_SERVER_ERROR);
            }
            store::test_support::hide_table(&pg, "project").await;
            let unread = callback(&router, &payload, Some(&secret)).await.0;
            store::test_support::restore_table(&pg, "project").await;
            assert_eq!(unread, StatusCode::INTERNAL_SERVER_ERROR);
            let unavailable = complete_from_click(&state, &project, &parsed, value, None).await;
            assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);

            let worker = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("POST"))
                .and(wiremock::matchers::path(
                    "/internal/dbos/deadline-slack-action",
                ))
                .and(wiremock::matchers::body_string_contains(
                    "portal_origin=https",
                ))
                .respond_with(wiremock::ResponseTemplate::new(202))
                .up_to_n_times(1)
                .mount(&worker)
                .await;
            let ingress = Some((worker.uri(), "synthetic-ingress-token".to_string()));
            let (parsed, value) = click();
            let queued =
                complete_from_click(&state, &project, &parsed, value, ingress.clone()).await;
            assert_eq!(queued.status(), StatusCode::OK);
            let (parsed, value) = click();
            let refused = complete_from_click(&state, &project, &parsed, value, ingress).await;
            assert_eq!(refused.status(), StatusCode::INTERNAL_SERVER_ERROR);
        })
        .await;
    }

    fn signing_secret() -> String {
        hex::encode(rand::random::<[u8; 32]>())
    }

    #[test]
    fn a_fresh_signature_from_the_firm_verifies() {
        let now = chrono::Utc::now().timestamp();
        let body = "payload=%7B%22type%22%3A%22block_actions%22%7D";
        let secret = signing_secret();
        let signature = sign_slack_body(&secret, now, body.as_bytes());
        assert!(verify_slack_signature(
            &secret,
            &now.to_string(),
            body.as_bytes(),
            &signature
        ));
    }

    #[test]
    fn an_expired_signature_is_refused() {
        let stale = chrono::Utc::now().timestamp() - SIGNATURE_CLOCK_TOLERANCE_SECONDS - 1;
        let body = "payload=x";
        let secret = signing_secret();
        let signature = sign_slack_body(&secret, stale, body.as_bytes());
        assert!(!verify_slack_signature(
            &secret,
            &stale.to_string(),
            body.as_bytes(),
            &signature
        ));
    }

    #[test]
    fn an_out_of_range_timestamp_is_refused() {
        assert!(!verify_slack_signature(
            &signing_secret(),
            &i64::MIN.to_string(),
            b"",
            ""
        ));
    }

    #[test]
    fn a_wrong_secret_or_a_tampered_body_is_refused() {
        let now = chrono::Utc::now().timestamp();
        let body = "payload=x";
        let secret = signing_secret();
        let signature = sign_slack_body(&secret, now, body.as_bytes());
        assert!(!verify_slack_signature(
            &signing_secret(),
            &now.to_string(),
            body.as_bytes(),
            &signature
        ));
        assert!(!verify_slack_signature(
            &secret,
            &now.to_string(),
            "payload=changed".as_bytes(),
            &signature
        ));
    }

    #[test]
    fn the_form_payload_is_parsed_with_its_delivery_coordinates() {
        let payload = serde_json::json!({
            "type": "block_actions",
            "user": {"id": "U123"},
            "channel": {"id": "C456"},
            "message": {"ts": "1700000000.000100"},
            "actions": [{"action_id": "deadline_complete",
                         "value": "deadline_complete|00000000-0000-0000-0000-000000000001|00000000-0000-0000-0000-000000000002|2026-12-12T18:00:00Z"}],
            "trigger_id": "ignored"
        });
        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("payload", &payload.to_string())
            .finish();
        let parsed = parse_form_payload(encoded.as_bytes()).expect("parse");
        assert_eq!(parsed.kind, "block_actions");
        assert_eq!(parsed.user.as_ref().expect("user").id, "U123");
        assert_eq!(parsed.channel.as_ref().expect("channel").id, "C456");
        assert_eq!(
            parsed.message.as_ref().expect("message").ts,
            "1700000000.000100"
        );
    }

    #[test]
    fn a_body_without_a_payload_field_is_not_parsed() {
        assert!(parse_form_payload(b"trigger_id=x").is_none());
        assert!(parse_form_payload(b"payload=not-json").is_none());
    }
}
