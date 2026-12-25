//! The Inbox composer's Draft with AI switch: one metered completion that proposes reply text for a lawyer's
//! [Reply Review](../../../docs/glossary/reply-review.md). It stores nothing and sends nothing; the lawyer edits the
//! text and sends it through the ordinary reply route.
use std::fmt::Write as _;

use axum::extract::{Extension, Json, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use store::inbox::{direction, IntakeDetail};
use store::postgres::PostgresDb;
use uuid::Uuid;

use super::billing::{MeteredRouter, Payer, OUT_OF_ALLOWANCE};
use super::{ChatState, COMPLETION_FAILED, MAX_PROMPT, UNCONFIGURED};
use crate::agent_router::{AgentRouter, RouterError, Step, Turn};
use crate::SessionData;

/// The most recent Messages the assistant reads; older ones rarely change the next reply.
const RECENT_MESSAGES: usize = 20;
/// Each Message's share of the prompt.
const MESSAGE_CHARS: usize = 4_000;
const SYSTEM: &str = "You draft one reply a lawyer will review, edit, and send in an existing conversation with a \
client or other outside party. Write only the message text: no subject line, no signature block, no notes to the \
lawyer. Match the channel: a text message is short and plain; an email may use short paragraphs. Use only facts \
stated in the conversation or in the lawyer's instructions. Where a fact, date, or amount is missing, write a \
[bracketed placeholder] for the lawyer to fill in. Never promise an outcome or set a deadline the lawyer did not \
state.";

#[derive(Deserialize)]
pub(super) struct DraftRequest {
    #[serde(default)]
    instructions: String,
}

/// `POST /app/inbox/{conversation_id}/assistant-reply` → `{"body": "…"}`.
///
/// Only a Lawyer, Admin, or Owner who may already reply on the thread reaches the model; everyone else, and every
/// thread they could not answer, gets the same `404`.
pub(super) async fn draft(
    State(state): State<ChatState>,
    Extension(session): Extension<SessionData>,
    Path(conversation_id): Path<String>,
    Json(input): Json<DraftRequest>,
) -> Response {
    let Some(person) = session
        .person_id
        .filter(|_| session.source != crate::SessionSource::Ci && session.role.is_lawyer_tier())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(conversation_id) = Uuid::parse_str(&conversation_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if input.instructions.chars().count() > MAX_PROMPT {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Shorten the instructions and try again.",
        );
    }
    let db = &state.mcp.application_store;
    let detail = match store::inbox::intake_detail(db, person, conversation_id).await {
        Ok(detail) if answerable(&detail) => detail,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(pg) = PostgresDb::application().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let meter = MeteredRouter::new(
        state.router.as_ref(),
        db,
        &pg,
        Payer::Firm(person),
        detail.conversation.firm_id,
        SYSTEM,
    );
    let history = [Turn::User(prompt(
        &detail.conversation.channel,
        &detail.messages,
        &input,
    ))];
    let span = super::turn_span(meter.payer);
    let started = std::time::Instant::now();
    let step =
        tracing::Instrument::instrument(meter.measured_step(&history, &[]), span.clone()).await;
    meter.record_totals(&span, started.elapsed());
    match step {
        Ok((Step::Done(text), _)) if text == OUT_OF_ALLOWANCE => {
            refusal(StatusCode::PAYMENT_REQUIRED, OUT_OF_ALLOWANCE)
        }
        Ok((Step::Done(text), _)) if !text.trim().is_empty() && text != COMPLETION_FAILED => {
            Json(json!({ "body": text.trim() })).into_response()
        }
        Err(RouterError::NotConfigured) => refusal(StatusCode::SERVICE_UNAVAILABLE, UNCONFIGURED),
        _ => refusal(StatusCode::BAD_GATEWAY, COMPLETION_FAILED),
    }
}

/// The thread is one this person reads in full and may answer from the Firm Inbox.
fn answerable(detail: &IntakeDetail) -> bool {
    detail.bodies_visible
        && (detail.can_matter_reply || detail.can_sms_reply || detail.can_social_reply)
}

fn refusal(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// The transcript the model reads: the most recent outside-facing Messages, oldest first. Internal notes stay out,
/// so nothing said only inside the firm can surface in a reply.
fn prompt(channel: &str, messages: &[store::inbox::Message], input: &DraftRequest) -> String {
    let channel = if channel == store::inbox::channel::SMS {
        "text message"
    } else {
        channel
    };
    let mut text = format!("Channel: {channel}\n\nConversation, oldest first:\n");
    let shared: Vec<_> = messages
        .iter()
        .filter(|message| message.direction != direction::INTERNAL)
        .collect();
    for message in &shared[shared.len().saturating_sub(RECENT_MESSAGES)..] {
        let who = if message.direction == direction::INBOUND {
            "Them"
        } else {
            "The firm"
        };
        let body: String = message.body.chars().take(MESSAGE_CHARS).collect();
        let _ = write!(
            text,
            "\n[{who}, {}]\n{}\n",
            message.occurred_at,
            body.trim()
        );
    }
    let instructions = input.instructions.trim();
    if !instructions.is_empty() {
        let _ = write!(text, "\nThe lawyer's instructions:\n{instructions}\n");
    }
    text.push_str("\nWrite the reply.");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(direction: &str, body: &str) -> store::inbox::Message {
        store::inbox::Message {
            id: Uuid::nil(),
            gmail_archived_at: None,
            conversation_id: Uuid::nil(),
            parent_message_id: None,
            visibility: None,
            direction: direction.into(),
            body: body.into(),
            author_person_id: None,
            provider_message_id: None,
            provider_ref: None,
            delivery_state: String::new(),
            purpose: String::new(),
            attachment_asset_id: None,
            raw_storage_key: None,
            communication_id: None,
            occurred_at: "2026-12-01T10:00:00Z".into(),
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            correspondence_facts: None,
        }
    }

    #[test]
    fn the_prompt_keeps_internal_notes_out_and_carries_the_lawyers_words() {
        let mut messages = vec![message(
            direction::INBOUND,
            "Is my hearing still on Friday?",
        )];
        messages.push(message(
            direction::INTERNAL,
            "Opposing counsel is stalling.",
        ));
        messages.push(message(direction::OUTBOUND, "Checking with the court."));
        let text = prompt(
            store::inbox::channel::SMS,
            &messages,
            &DraftRequest {
                instructions: "Say it moved to Monday.".into(),
            },
        );
        assert!(text.starts_with("Channel: text message"));
        assert!(text.contains("[Them, 2026-12-01T10:00:00Z]\nIs my hearing still on Friday?"));
        assert!(text.contains("[The firm, "));
        assert!(!text.contains("stalling"), "{text}");
        assert!(text.contains("Say it moved to Monday."));
        let instructions = String::new();
        let email = prompt("email", &messages, &DraftRequest { instructions });
        assert!(email.starts_with("Channel: email"));
    }
}
