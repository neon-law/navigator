//! Private notes anchored to one Message, before or after its Conversation is filed.
//!
//! A note is its own row, so no reader of `message` or `communication` can carry it into a client view, a reply, a
//! provider, or a mail archive.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::{inbox_authority, InboxError};
use crate::access::{matter_viewer, MatterViewer};
use crate::application_store::ApplicationStore;
use crate::persons::Role;
use crate::postgres::inbox::{conversation_by_id_on, require_mailbox_access_on};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MessageNote {
    pub id: Uuid,
    pub message_id: Uuid,
    pub author_person_id: Uuid,
    pub author_name: String,
    pub body: String,
    pub inserted_at: DateTime<Utc>,
}

pub struct NewMessageNote<'a> {
    /// Chosen by the form, so a repeated submission reaches the same note.
    pub id: Uuid,
    pub conversation_id: Uuid,
    pub message_id: Uuid,
    pub body: &'a str,
}

/// Save a note on a Message in the named Conversation.
///
/// # Errors
///
/// [`InboxError::Empty`] for a blank body, [`InboxError::NotFound`] when the Message is not in the Conversation or the
/// mailbox is closed to the actor, [`InboxError::Denied`] without firm or Project access, and [`InboxError::Invalid`]
/// when the id already belongs to a different note.
pub async fn add(
    db: &ApplicationStore,
    actor: Uuid,
    note: &NewMessageNote<'_>,
) -> Result<MessageNote, InboxError> {
    let body = note.body.trim();
    if body.is_empty() {
        return Err(InboxError::Empty);
    }
    authorize(db, actor, note.conversation_id).await?;
    let pg = inbox_authority().await?;
    sqlx::query(
        "INSERT INTO inbox_message_note (id, message_id, author_person_id, body)
         SELECT $1, m.id, $4, $5 FROM message m JOIN inbox_conversation c ON c.id = m.conversation_id
         WHERE m.id = $2 AND c.id = $3 AND inbox_mailbox_visible(c, $4)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(note.id)
    .bind(note.message_id)
    .bind(note.conversation_id)
    .bind(actor)
    .bind(body)
    .execute(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?;
    let saved = read(note.conversation_id, Some(note.id))
        .await?
        .pop()
        .ok_or(InboxError::NotFound)?;
    if saved.message_id != note.message_id || saved.author_person_id != actor || saved.body != body
    {
        return Err(InboxError::Invalid(
            "This note was already saved with different text.".into(),
        ));
    }
    Ok(saved)
}

/// The Conversation's notes, oldest first.
///
/// # Errors
///
/// The same access refusals as [`add`].
pub async fn list(
    db: &ApplicationStore,
    actor: Uuid,
    conversation: Uuid,
) -> Result<Vec<MessageNote>, InboxError> {
    authorize(db, actor, conversation).await?;
    read(conversation, None).await
}

async fn read(conversation: Uuid, id: Option<Uuid>) -> Result<Vec<MessageNote>, InboxError> {
    let pg = inbox_authority().await?;
    let rows: Vec<(Uuid, Uuid, Uuid, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT n.id, n.message_id, n.author_person_id, p.name AS author_name, n.body, n.inserted_at
         FROM inbox_message_note n JOIN message m ON m.id = n.message_id
         JOIN person p ON p.id = n.author_person_id
         WHERE m.conversation_id = $1 AND ($2::uuid IS NULL OR n.id = $2)
         ORDER BY n.inserted_at, n.id",
    )
    .bind(conversation)
    .bind(id)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?;
    Ok(rows
        .into_iter()
        .map(
            |(id, message_id, author_person_id, author_name, body, inserted_at)| MessageNote {
                id,
                message_id,
                author_person_id,
                author_name,
                body,
                inserted_at,
            },
        )
        .collect())
}

/// A shared mailbox admits its roster and an unfiled Firm Conversation admits intake. Filing requires a firm-side
/// place on the Project: a lawyer who is the client on their own matter reads it as a client.
async fn authorize(
    db: &ApplicationStore,
    actor: Uuid,
    conversation: Uuid,
) -> Result<(), InboxError> {
    let person = super::load_person(db, actor).await?;
    let pg = inbox_authority().await?;
    require_mailbox_access_on(&pg, actor, conversation).await?;
    let found = conversation_by_id_on(&pg, conversation)
        .await?
        .ok_or(InboxError::NotFound)?;
    let allowed = person.role != Role::Client
        && match found.project_id {
            Some(project) => matter_viewer(db, Some(actor), person.role, project)
                .await
                .map_err(InboxError::Db)?
                .is_some_and(|viewer| {
                    !matches!(viewer, MatterViewer::Client | MatterViewer::ClientDri)
                }),
            None if found.mailbox_id.is_some() || person.role == Role::Owner => true,
            None => crate::firm_membership_records::reaches_intake(actor, found.firm_id)
                .await
                .map_err(|error| InboxError::Db(error.to_string()))?,
        };
    if allowed {
        Ok(())
    } else {
        Err(InboxError::Denied)
    }
}
