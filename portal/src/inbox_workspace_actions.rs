//! Mutations for Inbox ownership and mailbox access.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use serde::Deserialize;
use store::application_store::ApplicationStore;
use store::inbox::{self, mailboxes, work::WorkChange, InboxError};
use uuid::Uuid;

use crate::inbox::{actor_id, redirect_error};
use crate::session::SessionData;

#[derive(Debug, Deserialize)]
pub struct CreateMailboxForm {
    firm_id: Uuid,
    address: String,
    receiving_route: String,
}

pub async fn create_mailbox(
    session: Option<Extension<SessionData>>,
    Form(form): Form<CreateMailboxForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match mailboxes::create_shared_mailbox(
        actor,
        form.firm_id,
        &form.address,
        &form.receiving_route,
    )
    .await
    {
        Ok(mailbox) => Redirect::to(&format!("/app/inbox?mailbox={}", mailbox.id)).into_response(),
        Err(_) => redirect_error("/app/inbox", "The shared Inbox could not be configured."),
    }
}

#[derive(Debug, Deserialize)]
pub struct GrantForm {
    email: Option<String>,
    person_id: Option<Uuid>,
    conversation_id: Option<Uuid>,
    revoke: Option<bool>,
}

pub async fn set_grant(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(mailbox): Path<Uuid>,
    Form(form): Form<GrantForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if mailboxes::mailbox_grants(actor, mailbox).await.is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let back = form.conversation_id.map_or_else(
        || format!("/app/inbox?mailbox={mailbox}"),
        |id| format!("/app/inbox/{id}"),
    );
    let revoke = form.revoke.unwrap_or(false);
    let person = if revoke {
        form.person_id
    } else if let Some(address) = &form.email {
        store::persons::find_by_any_email(&db, address.trim())
            .await
            .ok()
            .flatten()
            .map(|person| person.id)
    } else {
        None
    };
    let Some(person) = person else {
        return redirect_error(&back, "Choose an eligible teammate.");
    };
    match mailboxes::set_mailbox_grant(actor, mailbox, person, form.conversation_id, !revoke).await
    {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(_) => redirect_error(&back, "Mailbox access could not be updated."),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkAction {
    Claim,
    Assign,
    Unassign,
    Tags,
    Review,
}

#[derive(Debug, Deserialize)]
pub struct WorkForm {
    action: WorkAction,
    email: Option<String>,
    receipt_tag: Option<String>,
    enabled: Option<bool>,
    review_revision: Option<i64>,
    needs_review: Option<bool>,
}

pub async fn update_work(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(conversation): Path<Uuid>,
    Form(form): Form<WorkForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let back = format!("/app/inbox/{conversation}");
    if inbox::require_mailbox_access(actor, conversation)
        .await
        .is_err()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let change = match form.action {
        WorkAction::Claim => WorkChange::Assign {
            person_id: Some(actor),
        },
        WorkAction::Unassign => WorkChange::Assign { person_id: None },
        WorkAction::Assign => {
            let person_id = match form.email {
                Some(email) => store::persons::find_by_any_email(&db, email.trim())
                    .await
                    .ok()
                    .flatten()
                    .map(|person| person.id),
                None => None,
            };
            let Some(person_id) = person_id else {
                return redirect_error(&back, "Choose an eligible teammate.");
            };
            WorkChange::Assign {
                person_id: Some(person_id),
            }
        }
        WorkAction::Tags => WorkChange::ReceiptTag {
            tag: form.receipt_tag.unwrap_or_default(),
            enabled: form.enabled.unwrap_or(false),
        },
        WorkAction::Review => WorkChange::Review {
            needs_review: form.needs_review.unwrap_or(true),
            revision: form.review_revision.unwrap_or(-1),
        },
    };
    match inbox::work::update_work(actor, conversation, change).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(InboxError::NotFound | InboxError::Denied) => {
            if inbox::require_mailbox_access(actor, conversation)
                .await
                .is_err()
            {
                StatusCode::NOT_FOUND.into_response()
            } else {
                redirect_error(
                    &back,
                    "Inbox work changed or the teammate is outside this mailbox. Review and retry.",
                )
            }
        }
        Err(_) => redirect_error(&back, "Inbox work could not be updated."),
    }
}
