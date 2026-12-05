//! Owner-scoped conversations and ordered entries in PostgreSQL.
use chrono::{DateTime, Utc};
use sqlx::{postgres::PgRow, FromRow, Row as _};
use uuid::Uuid;

use crate::assistant_turns::{postgres::turn, AssistantTurn, AssistantTurnError, NewTurn};
use crate::postgres::PostgresDb;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantChat {
    pub id: Uuid,
    pub person_id: Uuid,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl FromRow<'_, PgRow> for AssistantChat {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            person_id: row.try_get("person_id")?,
            title: row.try_get("title")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            expires_at: row.try_get("expires_at")?,
        })
    }
}

/// Create a chat with a fixed expiry measured in elapsed hours.
pub async fn create(pg: &PostgresDb, person_id: Uuid) -> Result<AssistantChat, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO assistant_chat (id, person_id, created_at, updated_at, expires_at)
         VALUES ($1, $2, statement_timestamp(), statement_timestamp(),
                 statement_timestamp() + INTERVAL '720 hours')
         RETURNING id, person_id, title, created_at, updated_at, expires_at",
    )
    .bind(Uuid::now_v7())
    .bind(person_id)
    .fetch_one(pg.pool())
    .await
}

/// List a Person's unexpired chats in descending activity order.
pub async fn list_for(pg: &PostgresDb, person_id: Uuid) -> Result<Vec<AssistantChat>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, person_id, title, created_at, updated_at, expires_at FROM assistant_chat
         WHERE person_id = $1 AND expires_at > statement_timestamp()
         ORDER BY updated_at DESC, id DESC",
    )
    .bind(person_id)
    .fetch_all(pg.pool())
    .await
}

/// Read an unexpired chat belonging to the caller.
pub async fn get_for(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
) -> Result<Option<AssistantChat>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, person_id, title, created_at, updated_at, expires_at FROM assistant_chat
         WHERE person_id = $1 AND id = $2 AND expires_at > statement_timestamp()",
    )
    .bind(person_id)
    .bind(chat_id)
    .fetch_optional(pg.pool())
    .await
}

/// Read entries in their committed order. A missing, expired, or foreign chat
/// returns `None`; an owned chat can have an empty transcript.
pub async fn turns(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
) -> Result<Option<Vec<AssistantTurn>>, AssistantTurnError> {
    let rows = sqlx::query(
        "SELECT assistant_turn.* FROM assistant_chat
         LEFT JOIN assistant_turn ON assistant_turn.assistant_chat_id = assistant_chat.id
         WHERE assistant_chat.person_id = $1 AND assistant_chat.id = $2
           AND assistant_chat.expires_at > statement_timestamp()
         ORDER BY assistant_turn.position",
    )
    .bind(person_id)
    .bind(chat_id)
    .fetch_all(pg.pool())
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut transcript = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.try_get::<Option<Uuid>, _>("id")?.is_some() {
            transcript.push(turn(row)?.ok_or(AssistantTurnError::UnrepresentableRow)?);
        }
    }
    Ok(Some(transcript))
}

/// Append entries atomically, serializing writers through the chat row.
pub async fn append_turns(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
    entries: &[NewTurn],
) -> Result<Option<Vec<AssistantTurn>>, AssistantTurnError> {
    if entries.iter().any(|entry| entry.person_id != person_id) {
        return Ok(None);
    }
    let mut transaction = pg.pool().begin().await?;
    let updated = sqlx::query(
        "UPDATE assistant_chat SET updated_at = clock_timestamp()
         WHERE id = $1 AND person_id = $2 AND expires_at > clock_timestamp()",
    )
    .bind(chat_id)
    .bind(person_id)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }

    let mut written = Vec::with_capacity(entries.len());
    for entry in entries {
        let row = sqlx::query(
            "INSERT INTO assistant_turn (id, person_id, assistant_chat_id, position, kind,
                                         content, tool_name, input_tokens, output_tokens)
             VALUES ($1, $2, $3, (
                 SELECT COALESCE(MAX(position), 0) + 1 FROM assistant_turn WHERE assistant_chat_id = $3
             ), $4, $5, $6, $7, $8)
             RETURNING id, person_id, kind, content, tool_name, input_tokens, output_tokens,
                       inserted_at, updated_at",
        )
        .bind(Uuid::now_v7())
        .bind(person_id)
        .bind(chat_id)
        .bind(entry.kind.to_string())
        .bind(&entry.content)
        .bind(&entry.tool_name)
        .bind(entry.input_tokens)
        .bind(entry.output_tokens)
        .fetch_one(&mut *transaction)
        .await?;
        written.push(turn(&row)?.ok_or(AssistantTurnError::WriteReturnedNothing)?);
    }
    transaction.commit().await?;
    Ok(Some(written))
}

/// Delete one chat and its Assistant Turns for the owning Person.
pub async fn delete_for(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM assistant_chat WHERE id = $1 AND person_id = $2")
        .bind(chat_id)
        .bind(person_id)
        .execute(pg.pool())
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Hard-delete expired chats and their turns, returning the number of chats removed.
/// The caller supplies a fixed UTC cutoff for durable retries.
pub async fn purge_expired(pg: &PostgresDb, cutoff: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM assistant_chat WHERE expires_at <= $1")
            .bind(cutoff)
            .execute(pg.pool())
            .await?
            .rows_affected(),
    )
}

#[cfg(test)]
mod tests;
