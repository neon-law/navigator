//! File a whole email Conversation to one Project after one confirmation.
//!
//! Two doors share one action: the Inbox thread's review form and the
//! `navigator inbox file` API. The store lists and approves the items; this
//! module submits the approved Messages to the durable filing worker.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form, Json};
use serde::Deserialize;
use store::application_store::ApplicationStore;
use store::inbox::InboxError;
use store::inbox_triage::thread::{self, AttachmentKind, ThreadApproval};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::session::SessionData;

const WORKER_UNAVAILABLE: &str =
    "The filing workflow is unavailable. File the thread again to finish the items still unfiled.";

/// Approve the listed items and submit each Message still to file. A Message
/// the worker does not accept stays unfiled for the next confirmation.
async fn file(
    db: &ApplicationStore,
    actor: Uuid,
    approval: &ThreadApproval,
) -> Result<(), InboxError> {
    let attachments = workflows::trigger::inbox_attachment_filing_enabled();
    let filings = thread::approve(db, actor, approval, attachments).await?;
    for filing in &filings {
        workflows::trigger::start_approved_inbox_filing(filing)
            .await
            .map_err(|_| InboxError::Invalid(WORKER_UNAVAILABLE.into()))?;
    }
    Ok(())
}

/// The review form's fields: `project_id`, `review_revision`, `messages` as a
/// comma-separated list, and one `kind:<message>:<position>` per attachment.
fn approval_from_form(
    conversation_id: Uuid,
    form: &HashMap<String, String>,
) -> Option<ThreadApproval> {
    let kinds = form
        .iter()
        .filter_map(|(name, kind)| {
            let (message, position) = name.strip_prefix("kind:")?.split_once(':')?;
            Some(AttachmentKind {
                message_id: message.parse().ok()?,
                position: position.parse().ok()?,
                kind: kind.clone(),
            })
        })
        .collect();
    Some(ThreadApproval {
        conversation_id,
        project_id: form.get("project_id")?.parse().ok()?,
        review_revision: form.get("review_revision")?.clone(),
        messages: form
            .get("messages")?
            .split(',')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?,
        kinds,
    })
}

/// `POST /app/inbox/{conversation_id}/file`
pub async fn file_post(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(conversation_id): Path<Uuid>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let Some(actor) = session.and_then(|Extension(session)| session.person_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(approval) = approval_from_form(conversation_id, &form) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let review = format!(
        "/app/inbox/{conversation_id}?file_to={}",
        approval.project_id
    );
    let error = match file(&db, actor, &approval).await {
        Ok(()) => {
            return Redirect::to(&format!("{review}&filing_queued=true")).into_response();
        }
        Err(InboxError::Denied | InboxError::NotFound) => {
            return StatusCode::NOT_FOUND.into_response();
        }
        Err(InboxError::Invalid(reason)) => reason,
        Err(_) => "The thread could not be filed.".into(),
    };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("error", &error)
        .finish();
    Redirect::to(&format!("{review}&{query}")).into_response()
}

/// Which thread and Project to review, and the reviewed list to file.
#[derive(Debug, Deserialize)]
pub(crate) struct FileThreadRequest {
    conversation: Uuid,
    /// Project code.
    project: String,
    #[serde(default)]
    approval: Option<ReviewedList>,
}

#[derive(Debug, Deserialize)]
struct ReviewedList {
    review_revision: String,
    messages: Vec<Uuid>,
    #[serde(default)]
    kinds: Vec<AttachmentKind>,
}

fn refused(error: InboxError) -> Result<Response, ApiError> {
    match error {
        InboxError::Denied | InboxError::NotFound => Err(ApiError::NotFound),
        InboxError::Invalid(reason) => Ok(crate::api::bad_request("thread_not_filed", &reason)),
        other => Err(ApiError::Db(other.to_string())),
    }
}

/// `POST /app/api/inbox/file-thread`: without `approval`, the list to review;
/// with it, file exactly that list and return the list again.
pub(crate) async fn file_thread(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Json(request): Json<FileThreadRequest>,
) -> Result<Response, ApiError> {
    let db = &state.application_store;
    let actor = session.person_id.ok_or(ApiError::NotFound)?;
    let project = store::projects::find_by_code(db, &request.project)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .ok_or(ApiError::NotFound)?;
    if let Some(list) = request.approval {
        let approval = ThreadApproval {
            conversation_id: request.conversation,
            project_id: project.id,
            review_revision: list.review_revision,
            messages: list.messages,
            kinds: list.kinds,
        };
        if let Err(error) = file(db, actor, &approval).await {
            return refused(error);
        }
    }
    match thread::review(db, actor, request.conversation, project.id).await {
        Ok(review) => Ok(Json(review).into_response()),
        Err(error) => refused(error),
    }
}

#[cfg(test)]
mod tests;
