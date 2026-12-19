//! Communication doors (LAW-140).
//!
//! The read is the firm view of a Project's conversation log: every row,
//! internal notes and logged calls included, at Lawyer tier and scoped to a
//! participant. A client reads the conversation through
//! `GET .../conversation`, which excludes internal notes in the query. The
//! write logs a call as an internal-note Communication with its structure,
//! or an email with its source, counterparty role, and optional call confirmation or receipt relation.
//! Manually filed SMS records retain the transport channel and stay in the firm view.

pub(crate) mod slack_note;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use store::persons::Role;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCommunicationRequest {
    /// `call`, `email_inbound`, `email_outbound`, `sms`, or `note`.
    channel: String,
    /// `inbound`, `outbound`, or `internal` (a note).
    direction: String,
    /// The other party, as an email or a name. A note has none.
    counterparty: Option<String>,
    /// The counterparty's `opposing_counsel`, `client`, `court`, or `other` role.
    role: Option<String>,
    /// RFC 3339: when the call or email happened.
    at: String,
    /// Opaque client-supplied idempotency key, such as a provider Message-ID.
    /// This value is not proof of provider identity.
    source_ref: Option<String>,
    /// A filed Project document attached to a manually logged text.
    asset_id: Option<Uuid>,
    duration_minutes: Option<i64>,
    body: String,
    subject: Option<String>,
    /// `none` or `all_party_consent`.
    recorded: Option<String>,
    meet_and_confer: Option<String>,
    #[serde(default)]
    agreements: Vec<String>,
    /// The call whose agreements this email confirms.
    confirms: Option<Uuid>,
    /// Outbound email whose receipt this inbound email acknowledges.
    acknowledges: Option<Uuid>,
    #[serde(default)]
    client_visible: bool,
}

async fn require_participant(
    state: &ApiState,
    person_id: Option<Uuid>,
    role: Role,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let viewer =
        store::access::matter_viewer(&state.application_store, person_id, role, project_id)
            .await
            .map_err(ApiError::Db)?;
    if viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

pub(crate) fn map_communication(error: store::communications::CommunicationError) -> ApiError {
    match error {
        store::communications::CommunicationError::Invalid(message) => {
            ApiError::CommunicationInvalid(message)
        }
        store::communications::CommunicationError::NotFound => ApiError::NotFound,
        store::communications::CommunicationError::Postgres(error) => {
            ApiError::Db(error.to_string())
        }
    }
}

fn validate_source_ref<'a>(
    channel: &str,
    source_ref: Option<&'a str>,
) -> Result<Option<&'a str>, ApiError> {
    match channel.trim() {
        store::communications::channel::CALL if source_ref.is_some() => {
            Err(ApiError::CommunicationInvalid(
                "source_ref is only accepted for email and SMS Communications".into(),
            ))
        }
        store::communications::channel::EMAIL_INBOUND
        | store::communications::channel::EMAIL_OUTBOUND
        | "sms" => {
            let source_ref = source_ref.map(str::trim);
            if source_ref.is_some_and(|value| value.is_empty() || value.len() > 512) {
                return Err(ApiError::CommunicationInvalid(
                    "source_ref must contain 1 to 512 bytes".into(),
                ));
            }
            Ok(source_ref)
        }
        _ => Ok(None),
    }
}

fn meeting_response(
    headers: &axum::http::HeaderMap,
    code: &str,
    result: serde_json::Value,
) -> Response {
    if headers
        .get(axum::http::header::ACCEPT)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h.contains("text/html"))
    {
        axum::response::Redirect::to(&format!("/app/projects/{code}/communications"))
            .into_response()
    } else {
        Json(result).into_response()
    }
}

async fn meeting_project(
    state: &ApiState,
    lawyer: &LawyerSession,
    id: Uuid,
) -> Result<store::projects::Project, ApiError> {
    require_participant(state, lawyer.0.person_id, lawyer.0.role, id).await?;
    store::projects::find_by_id(&state.application_store, id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)
}

pub(crate) async fn import_meetings(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let project = meeting_project(&state, &lawyer, id).await?;
    let firm = project.firm_id.ok_or(ApiError::NotFound)?;
    let pg = state
        .application_store
        .postgres()
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;
    let database = store::firm_assumptions::notion_meetings_database(&pg, firm)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or_else(|| {
            ApiError::CommunicationInvalid(
                "Configure the Firm's private Notion meetings database first.".into(),
            )
        })?;
    let page = project
        .private_notion_page_url
        .as_deref()
        .and_then(cloud::notion::extract_page_id)
        .and_then(|s| Uuid::parse_str(&s).ok())
        .ok_or_else(|| {
            ApiError::CommunicationInvalid(
                "Link this Project to its private Notion Project page first.".into(),
            )
        })?;
    let meetings = state.integration_providers
        .project_meetings(&state.application_store,id,database,&project.code,page)
        .await.map_err(|error| ApiError::CommunicationInvalid(format!(
            "Meeting import failed: {error}. Verify database access, Project codes and Project relations."
        )))?;
    store::communications::import_notion_meetings(id, lawyer.0.person_id, &meetings)
        .await
        .map_err(map_communication)?;
    Ok(meeting_response(
        &headers,
        &project.code,
        serde_json::json!({"matched":meetings.len()}),
    ))
}

#[derive(Deserialize)]
pub(crate) struct ShareSummary {
    meeting: Uuid,
    summary: String,
}

pub(crate) async fn share_summary(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    crate::api::JsonOrForm(input): crate::api::JsonOrForm<ShareSummary>,
) -> Result<Response, ApiError> {
    use store::communications::{self, channel, direction};
    let project = meeting_project(&state, &lawyer, id).await?;
    let meeting = communications::find(&state.application_store, id, input.meeting)
        .await
        .map_err(map_communication)?
        .filter(|r| r.channel == channel::NOTION_MEETING)
        .ok_or(ApiError::NotFound)?;
    let summary = input.summary.trim();
    if summary.is_empty() || summary.len() > 16000 {
        return Err(ApiError::CommunicationInvalid(
            "Enter a summary of 1 to 16000 bytes.".into(),
        ));
    }
    let source = meeting.id.to_string();
    let saved = communications::ingest(
        &state.application_store,
        &communications::IngestArgs {
            project_id: id,
            channel: channel::MEETING_SUMMARY,
            direction: direction::OUTBOUND,
            author_person_id: lawyer.0.person_id,
            counterparty: None,
            subject: Some("Meeting summary"),
            body: summary,
            source_ref: Some(&source),
            asset_id: None,
            occurred_at: &meeting.occurred_at,
        },
    )
    .await
    .map_err(map_communication)?;
    if saved.deduped {
        let existing = communications::find(&state.application_store, id, saved.communication_id)
            .await
            .map_err(map_communication)?
            .ok_or(ApiError::NotFound)?;
        if existing.body != summary {
            return Err(ApiError::CommunicationInvalid(
                "A different summary has already been shared for this meeting.".into(),
            ));
        }
    }
    Ok(meeting_response(
        &headers,
        &project.code,
        serde_json::json!({"shared":true}),
    ))
}

/// The list door's optional filters (LAW-238 D3): `?direction=` narrows to
/// one direction (`inbound`, `outbound`, or `internal`), and
/// `?attachments=true` keeps only rows with a filed attachment. Both
/// compose with each other and with the CLI's `--channel`; unknown
/// direction values are a client error, not a silent empty list.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCommunicationsFilter {
    /// Exact channel match — the filter the CLI's `--channel` has always
    /// applied, now applied server-side so all three compose in one query.
    channel: Option<String>,
    direction: Option<String>,
    attachments: Option<bool>,
    by_thread: Option<bool>,
    unfiled: Option<bool>,
    role: Option<String>,
}

/// One attachment on a Communication, as the list surfaces it (AC10): the
/// asset the bytes live under, its filename, and its kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct AttachmentView {
    pub asset_id: Uuid,
    pub filename: Option<String>,
    pub kind: Option<String>,
}

/// One row of the list response: the Communication plus its attachments —
/// the row's own `asset_id`, and, for rows projected from the Inbox
/// (`source_ref = "inbox:{message-id}"`), the provenance-linked set filed
/// by the import (LAW-238 D1). A read-side join: no schema change.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct CommunicationView {
    #[serde(flatten)]
    pub communication: store::communications::Communication,
    pub attachments: Vec<AttachmentView>,
}

/// `inbox:{message-id}` → the message id; `None` for any other `source_ref`.
fn inbox_message_id(source_ref: &str) -> Option<&str> {
    source_ref
        .strip_prefix("inbox:")
        .filter(|id| Uuid::parse_str(id).is_ok())
}

/// An unknown direction is the caller's mistake — a 400, not a silent empty
/// list. A row projected from the Inbox carries its message direction, and
/// since LAW-424 a call row's `direction` is the call's own, so
/// `direction=internal` selects only internal notes; call sharing lives on
/// the row's `call.client_visible` and the client lens reads it there.
fn validate_direction(direction: Option<&str>) -> Result<Option<&str>, ApiError> {
    let Some(direction) = direction.map(str::trim).filter(|d| !d.is_empty()) else {
        return Ok(None);
    };
    if matches!(
        direction,
        store::communications::direction::INBOUND
            | store::communications::direction::OUTBOUND
            | store::communications::direction::INTERNAL
    ) {
        Ok(Some(direction))
    } else {
        Err(ApiError::CommunicationInvalid(
            "direction must be inbound, outbound, or internal".into(),
        ))
    }
}

/// The attachment set one row lists: the row's own asset first, then the
/// provenance-linked assets the import filed (`mail/{message_id}/{index}`),
/// deduped by asset id — the first attachment occupies both slots (AC8).
fn attachment_views(
    primary: Option<store::assets::Asset>,
    filed: Vec<store::assets::Asset>,
) -> Vec<AttachmentView> {
    let mut attachments = Vec::new();
    let mut seen = Vec::new();
    for asset in primary.into_iter().chain(filed) {
        if seen.contains(&asset.id) {
            continue;
        }
        seen.push(asset.id);
        attachments.push(AttachmentView {
            asset_id: asset.id,
            filename: asset.filename.clone(),
            kind: asset.kind.clone(),
        });
    }
    attachments
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CallPreviewRequest {
    pub(crate) to: Option<String>,
    pub(crate) person_email: Option<String>,
    #[serde(default)]
    pub(crate) record: bool,
    #[serde(default)]
    pub(crate) confirm_consent: bool,
}

fn require_recording_consent(request: &CallPreviewRequest) -> Result<(), ApiError> {
    if request.record && !request.confirm_consent {
        return Err(ApiError::CommunicationInvalid(
            "confirm that every party has consented before choosing call recording".into(),
        ));
    }
    Ok(())
}

/// Describe the lawyer's phone and the proposed destination for review.
pub(crate) async fn preview_call(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Json(request): Json<CallPreviewRequest>,
) -> Result<Response, ApiError> {
    let (lawyer_phone, destination) =
        resolve_call_preview(&state, &session, project, &request).await?;
    Ok(Json(serde_json::json!({
        "bridge_to_lawyer": lawyer_phone,
        "destination": destination,
        "record": request.record,
        "state": "preview",
    }))
    .into_response())
}

pub(crate) async fn resolve_call_preview(
    state: &ApiState,
    session: &crate::SessionData,
    project: Uuid,
    request: &CallPreviewRequest,
) -> Result<(String, String), ApiError> {
    require_participant(state, session.person_id, session.role, project).await?;
    require_recording_consent(request)?;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let db = &state.application_store;
    let actor = store::persons::find_by_id(db, actor)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .ok_or(ApiError::NotFound)?;
    let lawyer_phone = actor
        .phone
        .as_deref()
        .filter(|n| store::brand_phone_numbers::is_e164(n))
        .ok_or_else(|| {
            ApiError::CommunicationInvalid("add an E.164 phone to your Person record first".into())
        })?;
    let person_phone = if let Some(email) = request.person_email.as_deref() {
        let recipient = store::persons::find_by_any_email(db, email)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
            .ok_or(ApiError::NotFound)?;
        if store::projects::participation_for_person(db, recipient.id, project)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
            .is_none()
        {
            return Err(ApiError::NotFound);
        }
        Some(recipient.phone.ok_or_else(|| {
            ApiError::CommunicationInvalid("the selected Person has no phone on file".into())
        })?)
    } else {
        None
    };
    if request
        .to
        .as_ref()
        .zip(person_phone.as_ref())
        .is_some_and(|(entered, recorded)| entered != recorded)
    {
        return Err(ApiError::CommunicationInvalid(
            "the supplied number differs from the Project participant's number".into(),
        ));
    }
    let destination = request
        .to
        .clone()
        .or(person_phone)
        .filter(|n| store::brand_phone_numbers::is_e164(n) && n != lawyer_phone)
        .ok_or_else(|| {
            ApiError::CommunicationInvalid(
                "choose an E.164 destination different from your own phone".into(),
            )
        })?;
    Ok((lawyer_phone.to_owned(), destination))
}

#[cfg(test)]
mod outbound_call_preview_tests {
    use super::*;

    #[test]
    fn a_recording_plan_requires_confirmation_and_defaults_to_off() {
        let mut request: CallPreviewRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!request.record);
        assert!(require_recording_consent(&request).is_ok());
        request.record = true;
        assert!(require_recording_consent(&request).is_err());
        request.confirm_consent = true;
        assert!(require_recording_consent(&request).is_ok());
    }
}

/// Record a filed certified-mail receipt against a sent packet.
pub(crate) async fn record_mailing_proof(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, packet)): Path<(Uuid, Uuid)>,
    Json(proof): Json<store::communications::mailing_proof::Proof>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, project).await?;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let result = store::communications::mailing_proof::record(project, packet, actor, &proof)
        .await
        .map_err(map_communication)?;
    Ok(Json(result).into_response())
}

/// `GET /app/api/projects/{id}/communications`
pub(crate) async fn list_communications(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Query(filter): Query<ListCommunicationsFilter>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let direction = validate_direction(filter.direction.as_deref())?;
    let attachments_only = filter.attachments.unwrap_or(false);
    let rows = store::communications::for_project(&state.application_store, id)
        .await
        .map_err(map_communication)?;
    let mut views = Vec::with_capacity(rows.len());
    for row in &rows {
        // The join, not the row shape, carries attachments: the row's own
        // asset slot plus, for Inbox-projected rows, every provenance-linked
        // asset the import filed (AC10).
        let primary = match row.asset_id {
            Some(asset_id) => store::assets::find_by_id(&state.application_store, asset_id)
                .await
                .map_err(ApiError::Asset)?,
            None => None,
        };
        let filed = match row.source_ref.as_deref().and_then(inbox_message_id) {
            Some(message_id) => {
                store::assets::find_by_source_message_id(&state.application_store, id, message_id)
                    .await
                    .map_err(ApiError::Asset)?
            }
            None => Vec::new(),
        };
        views.push(CommunicationView {
            communication: row.clone(),
            attachments: attachment_views(primary, filed),
        });
    }
    views.retain(|view| {
        filter
            .channel
            .as_deref()
            .is_none_or(|channel| channel_matches(&view.communication.channel, channel))
            && direction.is_none_or(|direction| view.communication.direction == direction)
            && filter
                .role
                .as_deref()
                .is_none_or(|role| view.communication.counterparty_role.as_deref() == Some(role))
            && (!attachments_only || !view.attachments.is_empty())
    });
    if filter.by_thread == Some(true) {
        return grouped_communications(&state, session.person_id, id, &rows, views, &filter).await;
    }
    Ok(Json(views).into_response())
}

/// Group current Communications by the attributed provider Conversation.
async fn grouped_communications(
    state: &ApiState,
    person: Option<Uuid>,
    project: Uuid,
    rows: &[store::communications::Communication],
    mut views: Vec<CommunicationView>,
    filter: &ListCommunicationsFilter,
) -> Result<Response, ApiError> {
    use store::communications::filing::{self, State};
    let person = person.ok_or(ApiError::NotFound)?;
    let db = &state.application_store;
    let mut result = Vec::new();
    for conversation in store::inbox::list_project(db, person, project)
        .await
        .map_err(attachment_inbox_error)?
    {
        let thread = store::inbox::preview_project_thread(db, person, project, conversation.id)
            .await
            .map_err(attachment_inbox_error)?;
        let mut messages = Vec::new();
        for message in thread.messages {
            let ids = filing::matches(&message, &thread.conversation.provider_account, rows);
            let filing = filing::state(ids.len());
            let mut matching = Vec::new();
            views.retain(|view| {
                if ids.contains(&view.communication.id) {
                    matching.push(view.clone());
                    false
                } else {
                    true
                }
            });
            let has_attachments = if filter.attachments == Some(true) {
                message.attachment_asset_id.is_some()
                    || !store::inbox::message_assets(db, conversation.firm_id, message.id)
                        .await
                        .map_err(attachment_inbox_error)?
                        .is_empty()
            } else {
                true
            };
            let show_unfiled = filing == State::Unfiled
                && filter.role.is_none()
                && filter.channel.as_deref().is_none_or(|channel| {
                    channel_matches(&conversation.channel, channel)
                        || (conversation.channel == "email"
                            && channel == format!("email_{}", message.direction))
                })
                && filter
                    .direction
                    .as_ref()
                    .is_none_or(|dir| dir == &message.direction)
                && has_attachments;
            let included = match filter.unfiled {
                Some(true) => show_unfiled,
                _ => show_unfiled || !matching.is_empty(),
            };
            if included {
                messages.push(serde_json::json!({
                    "message_id": message.id,
                    "provider_message_id": message.provider_message_id,
                    "occurred_at": message.occurred_at,
                    "direction": message.direction,
                    "filing": filing,
                    "communications": matching,
                }));
            }
        }
        if !messages.is_empty() {
            result.push(serde_json::json!({
                "conversation_id": conversation.id,
                "subject": conversation.subject,
                "counterparty": conversation.external_name.unwrap_or(conversation.external_address),
                "messages": messages,
            }));
        }
    }
    if filter.unfiled != Some(true) {
        result.extend(views.into_iter().map(|view| {
            serde_json::json!({
                "conversation_id": null,
                "subject": view.communication.subject,
                "messages": [{
                    "occurred_at": view.communication.occurred_at,
                    "direction": view.communication.direction,
                    "filing": State::Filed,
                    "communications": [&view],
                }],
            })
        }));
    }
    result.sort_by_cached_key(|thread| {
        std::cmp::Reverse(
            thread["messages"]
                .as_array()
                .and_then(|rows| rows.last())
                .and_then(|row| row["occurred_at"].as_str())
                .unwrap_or_default()
                .to_owned(),
        )
    });
    Ok(Json(result).into_response())
}

/// `--channel` names a stored channel exactly, except `sms`: the create door
/// accepts `sms` and stores the text's direction in the channel, so the same
/// name lists both `sms_inbound` and `sms_outbound` (LAW-587).
fn channel_matches(stored: &str, requested: &str) -> bool {
    match requested.trim() {
        "sms" => matches!(
            stored,
            store::communications::channel::SMS_INBOUND
                | store::communications::channel::SMS_OUTBOUND
        ),
        requested => stored == requested,
    }
}

/// Download a linked Message attachment after resolving its Project thread.
/// Bare Inbox assets have no document identity; their authority comes from
/// this Message association, not from an invented Project document route.
pub(crate) async fn download_message_attachment(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, conversation_id, message_id, asset_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::NotFound)?;
    let thread = store::inbox::project_thread(
        &state.application_store,
        actor_id,
        project_id,
        conversation_id,
    )
    .await
    .map_err(attachment_inbox_error)?;
    let message = thread
        .messages
        .iter()
        .find(|message| message.id == message_id)
        .ok_or(ApiError::NotFound)?;
    let links = store::inbox::message_assets(
        &state.application_store,
        thread.conversation.firm_id,
        message_id,
    )
    .await
    .map_err(attachment_inbox_error)?;
    let linked = links.into_iter().find(|link| link.asset_id == asset_id);
    if linked.is_none() && message.attachment_asset_id != Some(asset_id) {
        return Err(ApiError::NotFound);
    }
    let asset = store::assets::inbox_attachment_metadata(&state.application_store, asset_id)
        .await
        .map_err(ApiError::Asset)?
        .ok_or(ApiError::NotFound)?;
    if asset.project_id.is_some_and(|id| id != project_id) {
        return Err(ApiError::NotFound);
    }
    let filename = linked
        .map(|link| link.filename)
        .or_else(|| asset.filename.clone())
        .unwrap_or_else(|| "attachment".into());
    let bytes = match state.storage.get(&asset.storage_key).await {
        Ok(object) => object.bytes,
        Err(cloud::StorageError::NotFound(_)) => return Err(ApiError::NotFound),
        Err(error) => return Err(ApiError::Db(error.to_string())),
    };
    Ok(crate::project_documents::attachment_bytes_response(
        bytes,
        &asset.content_type,
        &filename,
    ))
}

fn attachment_inbox_error(error: store::inbox::InboxError) -> ApiError {
    match error {
        store::inbox::InboxError::Denied
        | store::inbox::InboxError::NotFound
        | store::inbox::InboxError::CrossFirm => ApiError::NotFound,
        error => ApiError::Db(error.to_string()),
    }
}

/// A call or email names who it was with; a note has no counterparty.
fn require_counterparty(value: Option<&str>, channel: &str) -> Result<String, ApiError> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ApiError::CommunicationInvalid(format!("{channel} names its counterparty")))
}

fn message_timestamp(at: &str) -> Result<String, ApiError> {
    chrono::DateTime::parse_from_rfc3339(at.trim())
        .map(|at| at.to_rfc3339())
        .map_err(|_| {
            ApiError::CommunicationInvalid(
                "at must be an RFC 3339 timestamp with an explicit offset".into(),
            )
        })
}

async fn create_sms(
    state: &ApiState,
    author_person_id: Option<Uuid>,
    project_id: Uuid,
    source_ref: Option<&str>,
    input: &CreateCommunicationRequest,
) -> Result<store::communications::Communication, ApiError> {
    use store::communications::{self, channel, direction};

    let channel = match input.direction.trim() {
        direction::INBOUND => channel::SMS_INBOUND,
        direction::OUTBOUND => channel::SMS_OUTBOUND,
        _ => {
            return Err(ApiError::CommunicationInvalid(
                "SMS direction must be inbound or outbound".into(),
            ))
        }
    };
    if input.client_visible || input.acknowledges.is_some() || input.confirms.is_some() {
        return Err(ApiError::CommunicationInvalid(
            "manually logged SMS is firm-internal and does not confirm calls or acknowledge emails"
                .into(),
        ));
    }
    let counterparty = require_counterparty(input.counterparty.as_deref(), "an SMS")?;
    let at = message_timestamp(&input.at)?;
    let body = input.body.trim();
    if body.is_empty() && input.asset_id.is_none() {
        return Err(ApiError::CommunicationInvalid(
            "SMS needs a body or attachment".into(),
        ));
    }
    if let Some(asset_id) = input.asset_id {
        store::assets::find_by_id(&state.application_store, asset_id)
            .await
            .map_err(ApiError::Asset)?
            .filter(|asset| asset.project_id == Some(project_id) && asset.deleted_at.is_none())
            .ok_or(ApiError::NotFound)?;
    }

    // Keep user-supplied identifiers out of the Inbox projection's keyspace.
    let source_ref = source_ref.map(|value| format!("manual-sms:{value}"));
    let ingested = communications::ingest_sms(
        &state.application_store,
        &communications::IngestArgs {
            project_id,
            channel,
            direction: direction::INTERNAL,
            author_person_id,
            counterparty: Some(&counterparty),
            subject: input.subject.as_deref(),
            body,
            source_ref: source_ref.as_deref(),
            asset_id: input.asset_id,
            occurred_at: &at,
        },
        input.role.as_deref().map(str::trim),
    )
    .await
    .map_err(map_communication)?;
    let row = communications::find(
        &state.application_store,
        project_id,
        ingested.communication_id,
    )
    .await
    .map_err(map_communication)?
    .ok_or_else(|| ApiError::Db("the SMS could not be read back".into()))?;
    if row.asset_id != input.asset_id {
        return Err(ApiError::CommunicationInvalid(
            "source reference already has a different attachment".into(),
        ));
    }
    Ok(row)
}

/// Logs an email Communication, then links any call it confirms.
async fn create_email(
    state: &ApiState,
    author_person_id: Option<Uuid>,
    project_id: Uuid,
    channel: &str,
    counterparty: &str,
    source_ref: Option<&str>,
    input: &CreateCommunicationRequest,
) -> Result<store::communications::Communication, ApiError> {
    let direction = match input.direction.trim() {
        "inbound" => store::communications::direction::INBOUND,
        "outbound" => store::communications::direction::OUTBOUND,
        _ => {
            return Err(ApiError::CommunicationInvalid(
                "direction must be inbound or outbound".into(),
            ))
        }
    };
    let at = message_timestamp(&input.at)?;
    if input.body.trim().is_empty() {
        return Err(ApiError::CommunicationInvalid("the body is empty".into()));
    }
    let ingested = store::communications::ingest_email(
        &state.application_store,
        &store::communications::IngestArgs {
            project_id,
            channel,
            direction,
            author_person_id,
            counterparty: Some(counterparty),
            subject: input.subject.as_deref(),
            body: input.body.trim(),
            source_ref,
            asset_id: None,
            occurred_at: &at,
        },
        store::communications::EmailDetails {
            counterparty_role: input.role.as_deref().map(str::trim),
            acknowledges: input.acknowledges,
            ..store::communications::EmailDetails::default()
        },
    )
    .await
    .map_err(map_communication)?;
    if let Some(call_id) = input.confirms {
        store::communications::confirm_agreements(
            &state.application_store,
            project_id,
            call_id,
            ingested.communication_id,
        )
        .await
        .map_err(map_communication)?;
    }
    store::communications::find(
        &state.application_store,
        project_id,
        ingested.communication_id,
    )
    .await
    .map_err(map_communication)?
    .ok_or_else(|| ApiError::Db("the email could not be read back".into()))
}

/// A note is a firm-internal observation: no other party, no linkage.
fn ensure_note_is_unlinked(input: &CreateCommunicationRequest) -> Result<(), ApiError> {
    for (flag, value) in [
        ("counterparty", input.counterparty.as_deref()),
        ("role", input.role.as_deref()),
        ("source_ref", input.source_ref.as_deref()),
    ] {
        if value.is_some_and(|value| !value.trim().is_empty()) {
            return Err(ApiError::CommunicationInvalid(format!(
                "a note has no {flag}; it is a firm-internal observation"
            )));
        }
    }
    if input.client_visible || input.direction.trim() != "internal" {
        return Err(ApiError::CommunicationInvalid(
            "a note is always internal; it never reaches a client view".into(),
        ));
    }
    if input.acknowledges.is_some() || input.confirms.is_some() {
        return Err(ApiError::CommunicationInvalid(
            "a note acknowledges and confirms nothing; only email does".into(),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetireCommunication {
    reason: String,
}

/// `POST /app/api/projects/{id}/communications/{communication_id}/retire`
pub(crate) async fn retire_communication(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, communication)): Path<(Uuid, Uuid)>,
    Json(input): Json<RetireCommunication>,
) -> Result<Json<store::communications::Retirement>, ApiError> {
    require_participant(&state, session.person_id, session.role, project).await?;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    store::communications::retire(project, communication, actor, &input.reason)
        .await
        .map_err(map_communication)?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CorrectCommunication {
    direction: String,
    counterparty: Option<String>,
    reason: String,
}

/// `POST /app/api/projects/{id}/communications/{communication_id}/correct`
pub(crate) async fn correct_communication(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, communication)): Path<(Uuid, Uuid)>,
    Json(input): Json<CorrectCommunication>,
) -> Result<Json<store::communications::Correction>, ApiError> {
    require_participant(&state, session.person_id, session.role, project).await?;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    store::communications::correct(
        project,
        communication,
        actor,
        input.direction.trim(),
        input.counterparty.as_deref(),
        &input.reason,
    )
    .await
    .map_err(map_communication)?
    .map(Json)
    .ok_or(ApiError::NotFound)
}

/// `POST /app/api/projects/{id}/communications`
pub(crate) async fn create_communication(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Json(input): Json<CreateCommunicationRequest>,
) -> Result<Response, ApiError> {
    require_participant(&state, session.person_id, session.role, id).await?;
    let channel = input.channel.trim();
    if input.asset_id.is_some() && channel != "sms" {
        return Err(ApiError::CommunicationInvalid(
            "asset_id is only accepted for SMS Communications".into(),
        ));
    }
    let source_ref = validate_source_ref(channel, input.source_ref.as_deref())?;
    if input.channel.trim() == store::communications::channel::CALL && input.acknowledges.is_some()
    {
        return Err(ApiError::CommunicationInvalid(
            "only inbound email can acknowledge receipt".into(),
        ));
    }
    let row = match channel {
        store::communications::channel::CALL => {
            let counterparty = require_counterparty(input.counterparty.as_deref(), "a call")?;
            store::communications::record_call(
                &state.application_store,
                &store::communications::NewCall {
                    project_id: id,
                    author_person_id: session.person_id,
                    counterparty,
                    subject: input.subject,
                    body: input.body,
                    at: input.at,
                    call: store::communications::CallDetails {
                        direction: input.direction.trim().to_string(),
                        counterparty_role: input
                            .role
                            .unwrap_or_else(|| {
                                store::communications::counterparty_role::OTHER.to_string()
                            })
                            .trim()
                            .to_string(),
                        duration_minutes: input.duration_minutes,
                        recorded: input
                            .recorded
                            .unwrap_or_else(|| store::communications::recorded::NONE.to_string())
                            .trim()
                            .to_string(),
                        meet_and_confer: input.meet_and_confer,
                        client_visible: input.client_visible,
                    },
                    agreements: input.agreements,
                    client_visible: input.client_visible,
                },
            )
            .await
            .map_err(map_communication)?
        }
        store::communications::channel::NOTE => {
            ensure_note_is_unlinked(&input)?;
            store::communications::log_note(
                &state.application_store,
                &store::communications::NewNote {
                    project_id: id,
                    author_person_id: session.person_id,
                    subject: input.subject,
                    body: input.body,
                },
            )
            .await
            .map_err(map_communication)?
        }
        channel @ (store::communications::channel::EMAIL_INBOUND
        | store::communications::channel::EMAIL_OUTBOUND) => {
            let counterparty = require_counterparty(input.counterparty.as_deref(), "an email")?;
            create_email(
                &state,
                session.person_id,
                id,
                channel,
                &counterparty,
                source_ref,
                &input,
            )
            .await?
        }
        "sms" => create_sms(&state, session.person_id, id, source_ref, &input).await?,
        other => {
            return Err(ApiError::CommunicationInvalid(format!(
                "`{other}` cannot be logged here; use `call`, `email_inbound`, `email_outbound`, `sms`, or `note`"
            )))
        }
    };
    created_communication_response(&row, channel).await
}

async fn created_communication_response(
    row: &store::communications::Communication,
    channel: &str,
) -> Result<Response, ApiError> {
    let mut response =
        serde_json::to_value(row).map_err(|error| ApiError::Db(error.to_string()))?;
    if matches!(
        channel,
        store::communications::channel::EMAIL_INBOUND
            | store::communications::channel::EMAIL_OUTBOUND
    ) {
        let duplicates = store::communications::possible_email_duplicates(row)
            .await
            .map_err(map_communication)?;
        if !duplicates.is_empty() {
            response["possible_duplicate_ids"] = serde_json::json!(duplicates);
        }
    }
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

#[cfg(test)]
mod tests {
    use super::{
        attachment_views, channel_matches, inbox_message_id, map_communication, validate_direction,
        validate_source_ref,
    };

    /// LAW-587: `--channel sms` lists both stored SMS channels.
    #[test]
    fn the_sms_channel_filter_lists_both_stored_text_channels() {
        assert!(channel_matches("sms_outbound", "sms"));
        assert!(channel_matches("sms_inbound", " sms "));
        assert!(!channel_matches("email_inbound", "sms"));
        assert!(channel_matches("email_inbound", "email_inbound"));
        assert!(!channel_matches("sms_inbound", "sms_outbound"));
    }
    use axum::{http::StatusCode, response::IntoResponse};
    use uuid::Uuid;

    #[test]
    fn cross_project_source_reference_conflict_is_a_client_error() {
        let response = map_communication(store::communications::CommunicationError::Invalid(
            "source reference already belongs to another Project".into(),
        ))
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn source_reference_is_bounded_and_supported_for_email_and_sms() {
        assert_eq!(
            validate_source_ref("email_inbound", Some(" ref ")).unwrap(),
            Some("ref")
        );
        assert!(validate_source_ref("email_outbound", Some(" ")).is_err());
        assert!(validate_source_ref("email_inbound", Some(&"x".repeat(513))).is_err());
        assert!(validate_source_ref("call", Some("ref")).is_err());
        assert_eq!(validate_source_ref("call", None).unwrap(), None);
    }

    #[test]
    fn direction_filter_accepts_only_the_three_directions() {
        for direction in ["inbound", "outbound", "internal"] {
            assert_eq!(
                validate_direction(Some(direction)).unwrap(),
                Some(direction)
            );
        }
        assert_eq!(
            validate_direction(Some(" inbound ")).unwrap(),
            Some("inbound")
        );
        assert_eq!(validate_direction(None).unwrap(), None);
        assert_eq!(validate_direction(Some("")).unwrap(), None);
        // Unknown values are a client error, not a silent empty list.
        assert!(validate_direction(Some("sent")).is_err());
    }

    #[test]
    fn only_inbox_projections_carry_a_message_id() {
        let id = Uuid::now_v7();
        assert_eq!(
            inbox_message_id(&format!("inbox:{id}")).map(str::to_string),
            Some(id.to_string())
        );
        assert_eq!(inbox_message_id("gmail:synthetic/receipt"), None);
        assert_eq!(inbox_message_id("inbox:not-a-uuid"), None);
        assert_eq!(inbox_message_id("inbox:"), None);
    }

    #[test]
    fn attachments_dedupe_the_first_slot_and_keep_list_order() {
        let primary_id = Uuid::now_v7();
        let filed_id = Uuid::now_v7();
        let primary = store::assets::Asset {
            id: primary_id,
            filename: Some("exhibit-a.pdf".into()),
            kind: Some("unclassified".into()),
            ..asset_fixture()
        };
        let second = store::assets::Asset {
            id: filed_id,
            filename: Some("exhibit-b.pdf".into()),
            kind: Some("unclassified".into()),
            ..asset_fixture()
        };
        // The first attachment occupies both the row's asset slot and the
        // provenance set (AC8) — it must list once.
        let filed = vec![primary.clone(), second.clone()];
        let attachments = attachment_views(Some(primary.clone()), filed);
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].asset_id, primary_id);
        assert_eq!(attachments[0].filename.as_deref(), Some("exhibit-a.pdf"));
        assert_eq!(attachments[1].asset_id, filed_id);

        // A row with no Inbox projection lists only its own asset.
        assert_eq!(attachment_views(Some(primary.clone()), Vec::new()).len(), 1);
        assert!(attachment_views(None, Vec::new()).is_empty());
    }

    fn asset_fixture() -> store::assets::Asset {
        // Only the fields attachment_views reads are load-bearing; the
        // struct is a plain record, so the rest holds neutral values.
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "storage_key": "assets/test",
            "content_type": "application/pdf",
            "byte_size": 1,
            "sha256_hex": "abc",
            "visibility": "internal",
            "notarization": [],
            "inserted_at": "2026-10-30T00:00:00Z",
            "updated_at": "2026-10-30T00:00:00Z"
        }))
        .unwrap()
    }
}
