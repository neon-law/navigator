//! Lawyer-first calls on a Project Brand's registered Twilio Voice number.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use store::communications::outbound_call::{self, Bridge, Terminal};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::communications_api::CallPreviewRequest;
use crate::twilio_resolution::{canonical_host, Lane, Spine};

const VOICE_ACCOUNTS_URL: &str = "https://api.twilio.com/2010-04-01/Accounts";

pub(crate) const STATUS_ROUTE: &str = "/webhook/twilio/voice/outbound/{id}/{phase}";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRequest {
    request_id: Uuid,
    subject: Option<String>,
    preview: CallPreviewRequest,
}

/// Where a call is submitted. Production names only Twilio over HTTPS.
struct Exchange {
    accounts_url: String,
    https_only: bool,
}

pub(crate) async fn start(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Json(request): Json<StartRequest>,
) -> Result<Json<Value>, ApiError> {
    let twilio = Exchange {
        accounts_url: VOICE_ACCOUNTS_URL.into(),
        https_only: true,
    };
    start_through(&twilio, &state, &session, id, &request).await
}

async fn start_through(
    exchange: &Exchange,
    state: &ApiState,
    session: &crate::session::SessionData,
    id: Uuid,
    request: &StartRequest,
) -> Result<Json<Value>, ApiError> {
    let (lawyer_phone, destination) =
        crate::communications_api::resolve_call_preview(state, session, id, &request.preview)
            .await?;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let project = eligible_project(state, actor, id).await?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    let subject = request
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if request.request_id.is_nil() || subject.is_some_and(|value| value.len() > 250) {
        return Err(invalid(
            "supply a request ID and a subject of at most 250 bytes",
        ));
    }
    let db = &state.application_store;
    let provider = state
        .integration_providers
        .twilio_voice(db, &project)
        .await
        .map_err(|_| invalid("configure one verified Voice number for the Project's Brand"))?;
    if provider.number.number_e164 == destination || provider.number.number_e164 == lawyer_phone {
        return Err(invalid(
            "choose numbers different from the Brand's caller ID",
        ));
    }
    let host = callback_host(state.canonical_base_url.as_deref())
        .ok_or_else(|| invalid("configure the public host before placing a call"))?;
    let pg = db.postgres().await.map_err(database)?;
    let bridge = Bridge {
        firm,
        caller_id: provider.number.number_e164.clone(),
        lawyer_phone,
        destination,
        record: request.preview.record,
        subject: subject.map(str::to_owned),
    };
    let (attempt, fresh) = outbound_call::reserve(&pg, id, actor, request.request_id, &bridge)
        .await
        .map_err(database)?;
    if attempt.bridge.0 != bridge {
        return Err(invalid(
            "this call request ID already names a different call",
        ));
    }
    if !fresh {
        let pending = if attempt.call_sid.is_some() {
            "requested"
        } else {
            "submission_unverified"
        };
        let state = attempt.status.as_deref().unwrap_or(pending);
        return Ok(Json(
            json!({"communication_id":attempt.id,"call_sid":attempt.call_sid,"state":state}),
        ));
    }
    let sid = dial(exchange, &provider, &host, attempt.id, &bridge).await?;
    if !outbound_call::record_sid(&pg, attempt.id, &sid)
        .await
        .map_err(database)?
    {
        return Err(invalid(
            "the call receipt could not be matched; review the saved Communication",
        ));
    }
    Ok(Json(
        json!({"communication_id":attempt.id,"call_sid":sid,"state":"requested"}),
    ))
}

async fn eligible_project(
    state: &ApiState,
    actor: Uuid,
    id: Uuid,
) -> Result<store::projects::Project, ApiError> {
    use store::firms::FirmMembership;
    let db = &state.application_store;
    let project = store::projects::find_by_id(db, id)
        .await
        .map_err(database)?
        .filter(|row| matches!(row.status.as_str(), "open" | "pitch"))
        .ok_or(ApiError::NotFound)?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    let membership = store::firms::membership_for_person(db, actor, firm)
        .await
        .map_err(database)?;
    if !membership.is_some_and(|row| {
        matches!(
            row.membership,
            FirmMembership::Lawyer | FirmMembership::Admin
        )
    }) || !store::projects::has_firm_participation(db, actor, id)
        .await
        .map_err(database)?
    {
        return Err(ApiError::NotFound);
    }
    Ok(project)
}

#[derive(Deserialize)]
struct CreatedCall {
    sid: String,
}

async fn dial(
    exchange: &Exchange,
    provider: &crate::integrations::VoiceNumber,
    host: &str,
    attempt: Uuid,
    bridge: &Bridge,
) -> Result<String, ApiError> {
    let account = &provider.number.twilio_account_sid;
    let url = call_endpoint(&exchange.accounts_url, account)
        .ok_or_else(|| invalid("the registered Voice account is invalid"))?;
    let credential = provider
        .credential
        .validated_twilio_token()
        .map_err(|_| invalid("the registered Voice credential is unavailable"))?;
    let dial_callback = format!("https://{host}{}", callback_path(attempt, Phase::Dial));
    let status_callback = format!("https://{host}{}", callback_path(attempt, Phase::Parent));
    let dial_xml = bridge_xml(bridge, &dial_callback);
    let response = reqwest::Client::builder()
        .https_only(exchange.https_only)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(unverified)?
        .post(url)
        .timeout(Duration::from_secs(15))
        .basic_auth(account, Some(credential))
        .form(&[
            ("To", bridge.lawyer_phone.as_str()),
            ("From", bridge.caller_id.as_str()),
            ("Twiml", dial_xml.as_str()),
            ("StatusCallback", status_callback.as_str()),
            ("StatusCallbackEvent", "completed"),
            ("StatusCallbackMethod", "POST"),
        ])
        .send()
        .await
        .map_err(unverified)?;
    if !response.status().is_success() {
        return Err(submission_unverified());
    }
    let created: CreatedCall = response.json().await.map_err(unverified)?;
    if !valid_call_sid(&created.sid) {
        return Err(submission_unverified());
    }
    Ok(created.sid)
}

fn call_endpoint(accounts_url: &str, account: &str) -> Option<reqwest::Url> {
    if !valid_twilio_sid(account, "AC") {
        return None;
    }
    let mut url = reqwest::Url::parse(accounts_url).ok()?;
    url.path_segments_mut()
        .ok()?
        .push(account)
        .push("Calls.json");
    Some(url)
}

fn bridge_xml(bridge: &Bridge, callback: &str) -> String {
    let recording = if bridge.record {
        "record-from-answer"
    } else {
        "do-not-record"
    };
    format!(
        "<Response><Dial callerId=\"{}\" action=\"{callback}\" method=\"POST\" record=\"{recording}\"><Number>{}</Number></Dial></Response>",
        bridge.caller_id, bridge.destination,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Parent,
    Dial,
}

impl Phase {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "parent" => Some(Self::Parent),
            "dial" => Some(Self::Dial),
            _ => None,
        }
    }
}

fn callback_path(id: Uuid, phase: Phase) -> String {
    let phase = match phase {
        Phase::Parent => "parent",
        Phase::Dial => "dial",
    };
    format!("/webhook/twilio/voice/outbound/{id}/{phase}")
}

fn callback_host(configured: Option<&str>) -> Option<String> {
    let host = canonical_host(&|key| {
        configured
            .map(str::to_owned)
            .or_else(|| std::env::var(key).ok())
    })?;
    let url = reqwest::Url::parse(&format!("https://{host}")).ok()?;
    (url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(host)
}

pub(crate) async fn callback(
    State(state): State<crate::AppState>,
    Path((id, phase)): Path<(Uuid, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(phase) = Phase::parse(&phase) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if body.len() > 64 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let Some(registry) = state.twilio_registry.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let params: Vec<_> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some((from, sid)) = field(&params, "From")
        .zip(field(&params, "CallSid"))
        .filter(|(_, sid)| valid_call_sid(sid))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let spine = Spine {
        registry,
        application_store: &state.application_store,
        kms: state.runtime_kms.as_ref(),
    };
    let verified = match spine
        .resolve_at(
            Lane::VoiceStatus,
            |key| {
                state
                    .canonical_host
                    .host()
                    .map(str::to_owned)
                    .or_else(|| std::env::var(key).ok())
            },
            from,
            &params,
            headers
                .get(crate::twilio_sms::SIGNATURE_HEADER)
                .and_then(|value| value.to_str().ok()),
            &callback_path(id, phase),
        )
        .await
    {
        Ok(verified) => verified,
        Err(error) => return error.into_response(),
    };
    let Ok(pg) = state.application_store.postgres().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let attempt = match outbound_call::find(&pg, id).await {
        Ok(Some(attempt)) => attempt,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let bridge = attempt.bridge.0;
    if bridge.firm != verified.firm_id
        || bridge.caller_id != from
        || field(&params, "To") != Some(bridge.lawyer_phone.as_str())
        || field(&params, "AccountSid") != Some(verified.registration.twilio_account_sid.as_str())
        || attempt
            .call_sid
            .as_deref()
            .is_some_and(|expected| expected != sid)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(event) = terminal_event(phase, &params, sid) {
        if outbound_call::complete(&pg, id, &event).await.is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    if phase == Phase::Dial {
        ([(header::CONTENT_TYPE, "text/xml")], "<Response/>").into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}

fn terminal_event<'a>(
    phase: Phase,
    params: &'a [(String, String)],
    sid: &'a str,
) -> Option<Terminal<'a>> {
    let (status_key, duration_key) = match phase {
        Phase::Parent => ("CallStatus", "CallDuration"),
        Phase::Dial => ("DialCallStatus", "DialCallDuration"),
    };
    let status = field(params, status_key)?;
    // A completed lawyer leg does not attest that the second party answered.
    match (phase, status) {
        (_, "failed" | "busy" | "no-answer" | "canceled") | (Phase::Dial, "completed") => {}
        _ => return None,
    }
    let at = ["StartTime", "Timestamp"]
        .into_iter()
        .filter_map(|key| field(params, key))
        .find_map(|value| chrono::DateTime::parse_from_rfc2822(value).ok())
        .map(|value| value.with_timezone(&chrono::Utc));
    let duration_seconds = field(params, duration_key)
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|seconds| *seconds >= 0);
    Some(Terminal {
        sid,
        status,
        at,
        duration_seconds,
    })
}

fn field<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    let mut values = params.iter().filter(|(name, _)| name == key);
    let (_, value) = values.next()?;
    (values.next().is_none() && !value.is_empty()).then_some(value.as_str())
}

fn valid_call_sid(value: &str) -> bool {
    valid_twilio_sid(value, "CA")
}

fn valid_twilio_sid(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|part| part.len() == 32 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn invalid(message: &str) -> ApiError {
    ApiError::CommunicationInvalid(message.into())
}

fn database(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

fn unverified(_: reqwest::Error) -> ApiError {
    submission_unverified()
}

fn submission_unverified() -> ApiError {
    invalid("the call submission could not be verified; reuse the same request ID to read it back")
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use store::application_store::ApplicationStore;
    use store::firms::{self, FirmMembership, NewPersonFirmRole};
    use store::persons::{self, NewPerson, Role};
    use tower::ServiceExt;

    const HOST: &str = "calls.example.test";
    const CALLER: &str = "+12025550175";
    const LAWYER: &str = "+12025550176";
    const CONTACT: &str = "+12025550177";
    const CALL_SID: &str = "CA00112233445566778899aabbccddeeff";

    async fn send_callback(
        app: &axum::Router,
        path: &str,
        fields: &[(&str, &str)],
        token: Option<&str>,
    ) -> Response {
        let fields: Vec<_> = fields
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        let mut request = Request::post(path).header(header::HOST, HOST);
        if let Some(token) = token {
            request = request.header(
                crate::twilio_sms::SIGNATURE_HEADER,
                crate::twilio_sms::twilio_signature(
                    token,
                    &format!("https://{HOST}{path}"),
                    &fields,
                ),
            );
        }
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&fields)
            .finish();
        app.clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap()
    }

    #[test]
    fn a_store_failure_and_an_unverified_submission_name_themselves() {
        assert!(
            matches!(database("synthetic refusal"), ApiError::Db(message) if message == "synthetic refusal")
        );
        assert!(matches!(
            submission_unverified(),
            ApiError::CommunicationInvalid(message) if message.contains("reuse the same request ID")
        ));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_mounted_voice_callback_requires_the_signed_attempt_and_retains_first_terminal_receipt(
    ) {
        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let token = store::test_support::twilio::auth_token();
            let (state, firm) = crate::twilio_resolution::registry_state(
                &db,
                &pg,
                "synthetic-voice-receipt",
                CALLER,
                &token,
                HOST,
            )
            .await;
            let actor = firms::memberships_for_firm(&db, firm).await.unwrap()[0].person_id;
            let project = store::test_support::seed_project_on_firm(
                &db,
                Some(firm),
                "Synthetic voice receipt",
            )
            .await;
            let bridge = Bridge {
                firm,
                caller_id: CALLER.into(),
                lawyer_phone: LAWYER.into(),
                destination: CONTACT.into(),
                record: false,
                subject: None,
            };
            let (attempt, _) =
                outbound_call::reserve(&pg, project.id, actor, Uuid::new_v4(), &bridge)
                    .await
                    .unwrap();
            let registration = store::brand_phone_numbers::find_by_number(&pg, CALLER)
                .await
                .unwrap()
                .unwrap();
            let app = crate::router(state.clone());
            let parent = callback_path(attempt.id, Phase::Parent);
            let dial = callback_path(attempt.id, Phase::Dial);
            let fields = [
                ("From", CALLER),
                ("To", LAWYER),
                ("AccountSid", registration.twilio_account_sid.as_str()),
                ("CallSid", CALL_SID),
                ("CallStatus", "completed"),
                ("DialCallStatus", "completed"),
                ("DialCallDuration", "61"),
                ("Timestamp", "Fri, 30 Oct 2026 18:00:00 +0000"),
            ];
            assert_eq!(
                send_callback(&app, &dial, &fields, None).await.status(),
                StatusCode::UNAUTHORIZED
            );
            let mut wrong_number = fields;
            wrong_number[1].1 = CONTACT;
            assert_eq!(
                send_callback(&app, &dial, &wrong_number, Some(&token))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                send_callback(&app, &parent, &fields, Some(&token))
                    .await
                    .status(),
                StatusCode::NO_CONTENT
            );
            assert!(outbound_call::find(&pg, attempt.id)
                .await
                .unwrap()
                .unwrap()
                .status
                .is_none());
            let other_phase = dial.replace("/dial", "/status");
            let padding = "x".repeat(65 * 1024);
            let mut oversized = fields.to_vec();
            oversized.push(("Padding", padding.as_str()));
            let unknown_attempt = callback_path(Uuid::new_v4(), Phase::Dial);
            for (path, sent, expected) in [
                (&other_phase, &fields[..], StatusCode::NOT_FOUND),
                (&dial, &oversized[..], StatusCode::PAYLOAD_TOO_LARGE),
                (&dial, &fields[..3], StatusCode::BAD_REQUEST),
                (&unknown_attempt, &fields[..], StatusCode::NOT_FOUND),
            ] {
                let refused = send_callback(&app, path, sent, Some(&token)).await;
                assert_eq!(refused.status(), expected, "{path}");
            }
            let unregistered = crate::router(crate::test_support::app_state(db.clone()).await);
            assert_eq!(
                send_callback(&unregistered, &dial, &fields, Some(&token))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            // An unstored receipt answers 503, so Twilio delivers it again.
            store::test_support::refuse_writes(&pg, "communication").await;
            let unsaved = send_callback(&app, &dial, &fields, Some(&token)).await;
            assert_eq!(unsaved.status(), StatusCode::SERVICE_UNAVAILABLE);
            store::test_support::accept_writes(&pg, "communication").await;
            store::test_support::hide_table(&pg, "communication").await;
            let unread = send_callback(&app, &dial, &fields, Some(&token)).await;
            assert_eq!(unread.status(), StatusCode::SERVICE_UNAVAILABLE);
            store::test_support::restore_table(&pg, "communication").await;
            let retried = outbound_call::find(&pg, attempt.id).await.unwrap().unwrap();
            assert!(retried.status.is_none());
            let accepted = send_callback(&app, &dial, &fields, Some(&token)).await;
            assert_eq!(accepted.status(), StatusCode::OK);
            assert_eq!(accepted.headers()[header::CONTENT_TYPE], "text/xml");
            assert_eq!(
                to_bytes(accepted.into_body(), 128).await.unwrap(),
                "<Response/>"
            );

            // A pool that closes at any point leaves the receipt for Twilio to deliver again.
            let closing = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async {
                    let answer = send_callback(&app, &dial, &fields, Some(&token)).await;
                    answer.status() == StatusCode::SERVICE_UNAVAILABLE
                })
            })
            .await;
            assert_eq!(
                closing.iter().position(|refused| !refused),
                Some(closing.len() - 1)
            );
            // The deployment's public host verifies the signature when no canonical host is set.
            let mut unhosted = state.clone();
            unhosted.canonical_host = crate::CanonicalHost::new(None);
            std::env::set_var("NAVIGATOR_PUBLIC_HOST", HOST);
            let unhosted = crate::router(unhosted);
            let repeated = send_callback(&unhosted, &dial, &fields, Some(&token)).await;
            assert_eq!(repeated.status(), StatusCode::OK);

            let mut late = fields;
            late[5].1 = "busy";
            assert_eq!(
                send_callback(&app, &dial, &late, Some(&token))
                    .await
                    .status(),
                StatusCode::OK
            );
            let observed = outbound_call::find(&pg, attempt.id).await.unwrap().unwrap();
            assert_eq!(observed.status.as_deref(), Some("completed"));
            assert_eq!(observed.call_sid.as_deref(), Some(CALL_SID));
        })
        .await;
    }

    async fn start_response(
        app: &axum::Router,
        project: Uuid,
        actor: Uuid,
        request: &Value,
    ) -> (StatusCode, Value) {
        let request = Request::post(format!(
            "/app/api/projects/{project}/communications/outbound-call"
        ))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::HOST, HOST)
        .header(
            header::AUTHORIZATION,
            crate::test_support::bearer_header_with_person(Role::Lawyer, actor),
        )
        .body(Body::from(request.to_string()))
        .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn start_fixture(db: &ApplicationStore) -> (axum::Router, Uuid, Uuid, Uuid) {
        // This registered synthetic legacy value fails before the provider transport is built.
        let (kms, firm, project, actor) =
            registered_matter(db, "synthetic-malformed-account").await;
        let mut state = crate::test_support::app_state(db.clone()).await;
        state.canonical_host = crate::CanonicalHost::new(Some(HOST.to_owned()));
        state.integration_providers = Arc::new(crate::integrations::FirmIntegrations::new(kms));
        state.policy = crate::policy::PolicyClient::embedded().unwrap();
        (crate::router(state), firm, project, actor)
    }

    async fn registered_matter(
        db: &ApplicationStore,
        account_sid: &str,
    ) -> (Arc<cloud::FakeKms>, Uuid, Uuid, Uuid) {
        use store::brand_phone_numbers::{ChannelKinds, NewBrandPhoneNumber};
        use store::firm_secrets::{
            self, IntegrationProvider, IntegrationSecretKind, SecretPutRequest,
        };
        let pg = db.postgres().await.unwrap();
        let brand = "synthetic-voice-start";
        let (firm, admin) = store::test_support::seed_firm_with_new_brand(db, brand).await;
        let project =
            store::test_support::seed_project_on_firm(db, Some(firm), "Synthetic voice start")
                .await;
        let actor = persons::create(
            db,
            &NewPerson {
                phone: Some(LAWYER.into()),
                ..NewPerson::with_role(
                    "Synthetic lawyer",
                    "synthetic-voice-start@example.test",
                    Role::Lawyer,
                )
            },
        )
        .await
        .unwrap();
        store::projects::add_participation(db, project.id, actor.id, "lawyer")
            .await
            .unwrap();
        let kms = Arc::new(cloud::FakeKms::new("voice-start-test"));
        let token = store::test_support::twilio::auth_token();
        let secret = firm_secrets::put_twilio_auth_token(
            db,
            SecretPutRequest {
                actor_role: Role::Admin,
                actor_person_id: Some(admin),
                firm_id: firm,
                provider: IntegrationProvider::Twilio,
                kind: IntegrationSecretKind::TwilioAuthToken,
                value: &token,
            },
            kms.as_ref(),
        )
        .await
        .unwrap();
        store::brand_phone_numbers::put(
            &pg,
            &NewBrandPhoneNumber {
                number_e164: "+12025550178".into(),
                brand_key: brand.into(),
                twilio_account_sid: account_sid.into(),
                auth_token_secret_ref: secret,
                channel_kinds: ChannelKinds::Voice,
            },
        )
        .await
        .unwrap();

        (kms, firm, project.id, actor.id)
    }

    #[tokio::test]
    async fn the_mounted_start_fails_closed_and_reads_the_same_attempt_on_retry() {
        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let (app, firm, project, actor) = start_fixture(&db).await;
            let request = json!({
                "request_id": Uuid::new_v4(),
                "subject": "  Synthetic request  ",
                "preview": {"to":CONTACT},
            });
            assert_eq!(
                start_response(&app, project, actor, &request).await.0,
                StatusCode::NOT_FOUND,
            );
            firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: actor,
                    firm_id: firm,
                    membership: FirmMembership::Clerk,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            // A Clerk places no call for the Firm.
            assert_eq!(
                start_response(&app, project, actor, &request).await.0,
                StatusCode::NOT_FOUND,
            );
            sqlx::query("UPDATE person_firm_role SET membership='lawyer' WHERE person_id=$1")
                .bind(actor)
                .execute(pg.pool())
                .await
                .unwrap();

            let unconfirmed = json!({
                "request_id": Uuid::new_v4(),
                "preview": {"to":CONTACT, "record":true},
            });
            let (status, body) = start_response(&app, project, actor, &unconfirmed).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains("consented"));

            let (status, body) = start_response(&app, project, actor, &request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body
                .to_string()
                .contains("registered Voice account is invalid"));

            let (status, retry) = start_response(&app, project, actor, &request).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(retry["state"], "submission_unverified");
            assert_eq!(retry["call_sid"], Value::Null);
            let id = serde_json::from_value(retry["communication_id"].clone()).unwrap();
            assert_eq!(
                outbound_call::find(&pg, id)
                    .await
                    .unwrap()
                    .unwrap()
                    .bridge
                    .0
                    .subject
                    .as_deref(),
                Some("Synthetic request"),
            );
            assert!(outbound_call::record_sid(&pg, id, CALL_SID).await.unwrap());
            let (status, placed) = start_response(&app, project, actor, &request).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(placed["state"], "requested");
            assert_eq!(placed["call_sid"], CALL_SID);

            let unidentified = json!({"request_id": Uuid::nil(), "preview": {"to":CONTACT}});
            let (status, body) = start_response(&app, project, actor, &unidentified).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains("supply a request ID"));
            let own_number = json!({
                "request_id": Uuid::new_v4(),
                "preview": {"to":"+12025550178"},
            });
            let (status, body) = start_response(&app, project, actor, &own_number).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains("different from the Brand"));

            let mut changed = request;
            changed["preview"]["to"] = json!("+12025550179");
            let (status, body) = start_response(&app, project, actor, &changed).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains("already names a different call"));
        })
        .await;
    }

    #[test]
    fn the_voice_account_selects_only_a_path_on_the_https_provider_origin() {
        let account = format!("AC{}", Uuid::new_v4().simple());
        let url = call_endpoint(VOICE_ACCOUNTS_URL, &account).unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("api.twilio.com"));
        assert_eq!(
            url.path_segments().unwrap().collect::<Vec<_>>(),
            ["2010-04-01", "Accounts", account.as_str(), "Calls.json"]
        );
        assert!(call_endpoint(VOICE_ACCOUNTS_URL, "AC//outside.example.test/Calls.json").is_none());
        assert!(call_endpoint(VOICE_ACCOUNTS_URL, CALL_SID).is_none());
        let malformed = format!("AC{}/", "0".repeat(31));
        assert!(call_endpoint(VOICE_ACCOUNTS_URL, &malformed).is_none());
    }

    #[test]
    fn dial_attributes_preserve_the_reviewed_party_and_recording_choice() {
        let mut bridge = Bridge {
            firm: Uuid::from_u128(7),
            caller_id: "+12025550100".into(),
            destination: "+12025550101".into(),
            lawyer_phone: "+12025550102".into(),
            record: false,
            subject: None,
        };
        let callback = "https://example.test/webhook/twilio/voice/outbound/synthetic/dial";
        assert!(bridge_xml(&bridge, callback).contains("record=\"do-not-record\""));
        assert!(bridge_xml(&bridge, callback).contains("<Number>+12025550101</Number>"));
        bridge.record = true;
        assert!(bridge_xml(&bridge, callback).contains("record=\"record-from-answer\""));
    }

    #[test]
    fn a_completed_lawyer_leg_is_not_evidence_the_counterparty_answered() {
        let parent = vec![("CallStatus".into(), "completed".into())];
        assert!(terminal_event(Phase::Parent, &parent, "sid").is_none());
        let dial = vec![("DialCallStatus".into(), "no-answer".into())];
        assert_eq!(
            terminal_event(Phase::Dial, &dial, "sid").unwrap().status,
            "no-answer"
        );
    }

    #[test]
    fn the_callback_host_must_be_a_bare_https_authority() {
        assert_eq!(
            callback_host(Some("https://calls.example.test/")).as_deref(),
            Some("calls.example.test")
        );
        assert_eq!(
            callback_host(Some("calls.example.test:8443")).as_deref(),
            Some("calls.example.test:8443")
        );
        for refused in [
            "calls.example.test/path",
            "user:secret@calls.example.test",
            "calls.example.test?query=1",
            "calls.example.test#fragment",
            "https://",
            "   ",
        ] {
            assert!(callback_host(Some(refused)).is_none(), "{refused}");
        }
    }

    #[test]
    fn each_phase_round_trips_through_its_callback_path() {
        let id = Uuid::from_u128(9);
        for phase in [Phase::Parent, Phase::Dial] {
            let path = callback_path(id, phase);
            let segment = path.rsplit('/').next().unwrap();
            assert!(Phase::parse(segment) == Some(phase), "{path}");
            assert!(path.starts_with(&format!("/webhook/twilio/voice/outbound/{id}/")));
        }
        assert!(Phase::parse("status").is_none());
    }

    #[test]
    fn a_terminal_receipt_reads_its_time_and_a_non_negative_duration() {
        let params = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect()
        };
        let busy = params(&[
            ("CallStatus", "busy"),
            ("StartTime", "not a date"),
            ("Timestamp", "Tue, 15 Dec 2026 10:00:00 +0000"),
            ("CallDuration", "42"),
        ]);
        let event = terminal_event(Phase::Parent, &busy, "sid").unwrap();
        assert_eq!(event.duration_seconds, Some(42));
        assert_eq!(event.at.unwrap().to_rfc3339(), "2026-12-15T10:00:00+00:00");
        let completed = params(&[("DialCallStatus", "completed"), ("DialCallDuration", "-3")]);
        let event = terminal_event(Phase::Dial, &completed, "sid").unwrap();
        assert_eq!(event.duration_seconds, None);
        assert_eq!(event.at, None);
        let ringing = params(&[("DialCallStatus", "ringing")]);
        assert!(terminal_event(Phase::Dial, &ringing, "sid").is_none());
        assert!(terminal_event(Phase::Dial, &params(&[]), "sid").is_none());
    }

    #[test]
    fn a_repeated_or_empty_field_reads_as_absent() {
        let params: Vec<(String, String)> = vec![
            ("To".into(), "+12025550100".into()),
            ("To".into(), "+12025550101".into()),
            ("From".into(), String::new()),
            ("CallSid".into(), CALL_SID.into()),
        ];
        assert_eq!(field(&params, "To"), None);
        assert_eq!(field(&params, "From"), None);
        assert_eq!(field(&params, "Missing"), None);
        assert_eq!(field(&params, "CallSid"), Some(CALL_SID));
        assert!(valid_call_sid(CALL_SID));
        assert!(!valid_call_sid("CA00112233445566778899aabbccddeefg"));
    }

    /// A loopback HTTP proxy that refuses every tunnel and records the
    /// requests it saw, so no provider call leaves the host.
    async fn refusing_proxy() -> (String, Arc<tokio::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0; 4096];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                log.lock()
                    .await
                    .push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let _ = stream
                    .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        (address, seen)
    }

    /// A call the provider never confirmed keeps its attempt, tells the
    /// lawyer to reuse the same request ID, and never sends the credential or
    /// either party's number outside the provider's TLS tunnel.
    #[tokio::test]
    async fn an_unreachable_provider_keeps_the_attempt_and_reveals_nothing() {
        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let (app, firm, project, actor) = start_fixture(&db).await;
            firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: actor,
                    firm_id: firm,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            let account = format!("AC{}", Uuid::new_v4().simple());
            sqlx::query("UPDATE brand_phone_number SET twilio_account_sid=$1")
                .bind(&account)
                .execute(pg.pool())
                .await
                .unwrap();
            let (proxy, seen) = refusing_proxy().await;
            // Nextest runs each test in its own process.
            for key in ["NO_PROXY", "no_proxy", "ALL_PROXY", "all_proxy"] {
                std::env::remove_var(key);
            }
            for key in ["HTTPS_PROXY", "https_proxy"] {
                std::env::set_var(key, &proxy);
            }
            let request = json!({"request_id": Uuid::new_v4(), "preview": {"to": CONTACT}});
            let (status, body) = start_response(&app, project, actor, &request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains("reuse the same request ID"));
            let seen = seen.lock().await.join("\n");
            assert!(seen.starts_with("CONNECT api.twilio.com:443"));
            assert!(!seen.contains(&account) && !seen.contains(CONTACT));

            let (status, retry) = start_response(&app, project, actor, &request).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(retry["state"], "submission_unverified");
            assert_eq!(retry["call_sid"], Value::Null);
            let attempts: i64 =
                sqlx::query_scalar("SELECT count(*) FROM communication WHERE call IS NOT NULL")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(attempts, 1);
        })
        .await;
    }

    /// A deployment with no public host, or a Brand with no Voice number,
    /// refuses before it reserves an attempt.
    #[tokio::test]
    async fn a_call_without_a_host_or_voice_number_reserves_nothing() {
        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let (_, firm, project, actor) = start_fixture(&db).await;
            firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: actor,
                    firm_id: firm,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            std::env::remove_var("CANONICAL_HOST");
            let session = crate::SessionData {
                person_id: Some(actor),
                ..crate::SessionData::fresh("synthetic-voice", Role::Lawyer)
            };
            let mut state = crate::expense_forms::tests::api_state(db.clone()).await;
            let call = |state: &ApiState| {
                start(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path(project),
                    Json(
                        serde_json::from_value(json!({
                            "request_id": Uuid::new_v4(), "preview": {"to": CONTACT}
                        }))
                        .unwrap(),
                    ),
                )
            };
            let refused_with = |error: ApiError, reason: &str| {
                matches!(error, ApiError::CommunicationInvalid(message) if message.contains(reason))
            };
            let error = call(&state).await.unwrap_err();
            assert!(refused_with(error, "one verified Voice number"));
            // The registry reads the number; the deployment names no host.
            let kms = Arc::new(cloud::FakeKms::new("voice-start-test"));
            state.integration_providers = Arc::new(crate::integrations::FirmIntegrations::new(kms));
            let error = call(&state).await.unwrap_err();
            assert!(refused_with(error, "configure the public host"));
            let attempts: i64 =
                sqlx::query_scalar("SELECT count(*) FROM communication WHERE call IS NOT NULL")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(attempts, 0);
        })
        .await;
    }
    /// A provider answer that does not prove the call leaves the saved attempt
    /// unverified; only an accepted call records its SID.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_call_is_requested_only_once_the_provider_names_it() {
        use wiremock::matchers::{header_exists, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let account = format!("AC{}", Uuid::new_v4().simple());
            let (kms, firm, project, actor) = registered_matter(&db, &account).await;
            firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: actor,
                    firm_id: firm,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            let mut state = crate::expense_forms::tests::api_state(db.clone()).await;
            state.integration_providers = Arc::new(crate::integrations::FirmIntegrations::new(kms.clone()));
            state.canonical_base_url = Some(HOST.into());
            let mut session = crate::session::SessionData::fresh("synthetic", Role::Lawyer);
            session.person_id = Some(actor);
            let request = |id: Uuid| -> StartRequest {
                serde_json::from_value(json!({"request_id": id, "preview": {"to": CONTACT}})).unwrap()
            };
            let read_back = |id: Uuid| {
                let (state, session) = (state.clone(), session.clone());
                async move {
                    start(State(state), LawyerSession(session), Path(project), Json(request(id)))
                        .await
                        .unwrap()
                        .0
                }
            };

            for (status, body) in [
                (500, json!({"sid": CALL_SID})),
                (201, json!({})),
                (201, json!({"sid": "not a call"})),
            ] {
                let server = MockServer::start().await;
                Mock::given(method("POST"))
                    .respond_with(ResponseTemplate::new(status).set_body_json(body))
                    .mount(&server)
                    .await;
                let exchange = Exchange { accounts_url: server.uri(), https_only: false };
                let id = Uuid::new_v4();
                let refused =
                    start_through(&exchange, &state, &session, project, &request(id)).await;
                assert!(matches!(refused, Err(ApiError::CommunicationInvalid(_))));
                assert_eq!(read_back(id).await["state"], "submission_unverified");
            }

            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(header_exists("authorization"))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({"sid": CALL_SID})))
                .mount(&server)
                .await;
            let exchange = Exchange { accounts_url: server.uri(), https_only: false };
            let id = Uuid::new_v4();
            let placed = start_through(&exchange, &state, &session, project, &request(id))
                .await
                .unwrap();
            assert_eq!(placed.0["state"], "requested");
            assert_eq!(read_back(id).await["call_sid"], CALL_SID);
            let sent = server.received_requests().await.unwrap();
            assert!(sent[0].url.path().ends_with("/Calls.json"));

            // A plaintext exchange is unreachable through the production transport.
            let secure = Exchange { accounts_url: server.uri(), https_only: true };
            let blocked =
                start_through(&secure, &state, &session, project, &request(Uuid::new_v4())).await;
            assert!(blocked.is_err());

            // A credential that opens to nothing never signs a call.
            let sent = server.received_requests().await.unwrap().len();
            let context = cloud::KmsContext::new(firm, "twilio", "twilio_auth_token");
            let data_key: [u8; 32] = rand::random();
            let sealed = cloud::seal(b" ", &data_key, &context).unwrap();
            let wrapped = cloud::RuntimeKms::wrap_data_key(kms.as_ref(), &data_key, &context)
                .await
                .unwrap();
            let encode = |bytes: Vec<u8>| {
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
            };
            let good: (String, String, String) = sqlx::query_as(
                "SELECT ciphertext, wrapped_dek, kms_key_version FROM firm_integration_secret",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let store_secret = async |(ciphertext, wrapped, version): (String, String, String)| {
                sqlx::query(
                    "UPDATE firm_integration_secret SET ciphertext=$1, wrapped_dek=$2, kms_key_version=$3",
                )
                .bind(ciphertext)
                .bind(wrapped)
                .bind(version)
                .execute(pg.pool())
                .await
                .unwrap();
            };
            store_secret((encode(sealed), encode(wrapped.ciphertext), wrapped.key_version)).await;
            let blank =
                start_through(&exchange, &state, &session, project, &request(Uuid::new_v4())).await;
            store_secret(good).await;
            assert!(matches!(
                blank,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("credential is unavailable")
            ));
            assert_eq!(server.received_requests().await.unwrap().len(), sent);

            // A receipt for another call than the one on record is named, not lost.
            sqlx::raw_sql(
                "CREATE FUNCTION other_call() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN NEW.call := jsonb_set(NEW.call, '{provider_call_sid}', \
                 to_jsonb('CA' || repeat('9', 32))); RETURN NEW; END $$; \
                 CREATE TRIGGER other_call BEFORE INSERT ON communication \
                 FOR EACH ROW EXECUTE FUNCTION other_call();",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            let unmatched =
                start_through(&exchange, &state, &session, project, &request(Uuid::new_v4())).await;
            assert!(matches!(
                unmatched,
                Err(ApiError::CommunicationInvalid(message)) if message.contains("could not be matched")
            ));
            sqlx::raw_sql("DROP TRIGGER other_call ON communication")
                .execute(pg.pool())
                .await
                .unwrap();

            let accounts_url = server.uri();
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let session = session.clone();
                let request = request(Uuid::new_v4());
                let exchange = Exchange { accounts_url: accounts_url.clone(), https_only: false };
                Box::pin(async move {
                    start_through(&exchange, &state, &session, project, &request).await.is_err()
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }
}
