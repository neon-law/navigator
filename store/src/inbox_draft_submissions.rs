//! One provider mutation per consented Inbox draft submission.

use uuid::Uuid;

use crate::inbox::{inbox_authority, InboxError};

pub enum Submission {
    Pending,
    Claimed,
    Created(String),
}

#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub submission: Uuid,
    pub actor: Uuid,
    pub conversation: Uuid,
    pub mailbox: Uuid,
    pub message: Uuid,
    pub thread: &'a str,
}

pub async fn begin(scope: Scope<'_>, body: &str) -> Result<Submission, InboxError> {
    let pg = inbox_authority().await?;
    sqlx::query("UPDATE inbox_draft_submission SET body = NULL WHERE expires_at <= now() AND body IS NOT NULL")
        .execute(pg.pool())
        .await
        .map_err(|error| db_error(&error))?;
    sqlx::query(
        "INSERT INTO inbox_draft_submission
            (id, actor_person_id, conversation_id, mailbox_id, message_id, thread_id, body, expires_at)
         SELECT $1, $2, c.id, b.id, m.id, $6, $7, now() + interval '10 minutes'
         FROM inbox_conversation c JOIN inbox_mailbox b ON b.id = c.mailbox_id
         JOIN message m ON m.conversation_id = c.id
         WHERE c.id = $3 AND b.id = $4 AND m.id = $5
           AND b.owner_person_id = $2 AND inbox_mailbox_visible(c, $2)
           AND c.channel = 'email' AND c.provider_thread_ref = 'gmail:' || $6
           AND m.direction = 'inbound'
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(scope.submission)
    .bind(scope.actor)
    .bind(scope.conversation)
    .bind(scope.mailbox)
    .bind(scope.message)
    .bind(scope.thread)
    .bind(body)
    .execute(pg.pool())
    .await
    .map_err(|error| db_error(&error))?;
    find(scope).await?.ok_or(InboxError::NotFound)
}

pub async fn find(scope: Scope<'_>) -> Result<Option<Submission>, InboxError> {
    let pg = inbox_authority().await?;
    sqlx::query_as::<_, (bool, Option<String>)>(
        "SELECT a.body IS NOT NULL AND a.expires_at > now(), a.gmail_message_id
         FROM inbox_draft_submission a
         JOIN inbox_conversation c ON c.id = a.conversation_id AND c.mailbox_id = a.mailbox_id
         JOIN inbox_mailbox b ON b.id = a.mailbox_id
         WHERE a.id = $1 AND a.actor_person_id = $2 AND a.conversation_id = $3
           AND a.mailbox_id = $4 AND a.message_id = $5 AND a.thread_id = $6
           AND b.owner_person_id = $2 AND inbox_mailbox_visible(c, $2)
           AND c.provider_thread_ref = 'gmail:' || $6",
    )
    .bind(scope.submission)
    .bind(scope.actor)
    .bind(scope.conversation)
    .bind(scope.mailbox)
    .bind(scope.message)
    .bind(scope.thread)
    .fetch_optional(pg.pool())
    .await
    .map_err(|error| db_error(&error))
    .map(|row| {
        row.map(
            |(pending, gmail_message_id)| match (pending, gmail_message_id) {
                (_, Some(id)) => Submission::Created(id),
                (true, None) => Submission::Pending,
                (false, None) => Submission::Claimed,
            },
        )
    })
}

/// Return the text once. The row survives network and process failures so a
/// retry after an uncertain provider response cannot create another draft.
pub async fn claim(scope: Scope<'_>) -> Result<Option<String>, InboxError> {
    let pg = inbox_authority().await?;
    sqlx::query_scalar(
        "WITH pending AS MATERIALIZED (
            SELECT a.id, a.body
            FROM inbox_draft_submission a
            JOIN inbox_conversation c ON c.id = a.conversation_id AND c.mailbox_id = a.mailbox_id
            JOIN inbox_mailbox b ON b.id = a.mailbox_id
            WHERE a.id = $1 AND a.actor_person_id = $2 AND a.conversation_id = $3
              AND a.mailbox_id = $4 AND a.message_id = $5 AND a.thread_id = $6
              AND b.owner_person_id = $2 AND inbox_mailbox_visible(c, $2)
              AND c.provider_thread_ref = 'gmail:' || $6 AND a.body IS NOT NULL AND a.expires_at > now()
            FOR UPDATE OF a
         )
         UPDATE inbox_draft_submission a SET body = NULL
         FROM pending WHERE a.id = pending.id RETURNING pending.body",
    )
    .bind(scope.submission)
    .bind(scope.actor)
    .bind(scope.conversation)
    .bind(scope.mailbox)
    .bind(scope.message)
    .bind(scope.thread)
    .fetch_optional(pg.pool())
    .await
    .map_err(|error| db_error(&error))
}

/// Erase text when a browser returns from consent without completing it.
/// The signed callback binds this write to the same actor and submission.
pub async fn cancel(scope: Scope<'_>) -> Result<(), InboxError> {
    let pg = inbox_authority().await?;
    sqlx::query(
        "UPDATE inbox_draft_submission SET body = NULL
         WHERE id = $1 AND actor_person_id = $2 AND conversation_id = $3
           AND mailbox_id = $4 AND message_id = $5 AND thread_id = $6 AND body IS NOT NULL",
    )
    .bind(scope.submission)
    .bind(scope.actor)
    .bind(scope.conversation)
    .bind(scope.mailbox)
    .bind(scope.message)
    .bind(scope.thread)
    .execute(pg.pool())
    .await
    .map_err(|error| db_error(&error))?;
    Ok(())
}

pub async fn complete(scope: Scope<'_>, gmail_message_id: &str) -> Result<(), InboxError> {
    let pg = inbox_authority().await?;
    let updated = sqlx::query(
        "UPDATE inbox_draft_submission SET gmail_message_id = $3
         WHERE id = $1 AND actor_person_id = $2 AND body IS NULL AND gmail_message_id IS NULL",
    )
    .bind(scope.submission)
    .bind(scope.actor)
    .bind(gmail_message_id)
    .execute(pg.pool())
    .await
    .map_err(|error| db_error(&error))?;
    if updated.rows_affected() == 1 {
        Ok(())
    } else {
        Err(InboxError::NotFound)
    }
}

fn db_error(error: &sqlx::Error) -> InboxError {
    InboxError::Db(error.to_string())
}
