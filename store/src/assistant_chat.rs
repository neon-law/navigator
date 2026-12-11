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
    pub firm_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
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
            firm_id: row.try_get("firm_id")?,
            project_id: row.try_get("project_id")?,
            title: row.try_get("title")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            expires_at: row.try_get("expires_at")?,
        })
    }
}

/// Create a chat with a fixed expiry measured in elapsed hours.
#[cfg(any(test, feature = "test-support"))]
pub async fn create(pg: &PostgresDb, person_id: Uuid) -> Result<AssistantChat, sqlx::Error> {
    insert(pg.pool(), person_id, None, None).await
}

/// Open a chat bound to one Firm and optionally one of its Projects.
pub async fn create_scoped(
    pg: &PostgresDb,
    person_id: Uuid,
    firm_id: Uuid,
    project_id: Option<Uuid>,
) -> Result<AssistantChat, sqlx::Error> {
    insert(pg.pool(), person_id, Some(firm_id), project_id).await
}

async fn insert<'a>(
    executor: impl sqlx::PgExecutor<'a>,
    person_id: Uuid,
    firm_id: Option<Uuid>,
    project_id: Option<Uuid>,
) -> Result<AssistantChat, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO assistant_chat (id, person_id, firm_id, project_id, created_at, updated_at, expires_at)
         VALUES ($1, $2, $3, $4, statement_timestamp(), statement_timestamp(),
                 statement_timestamp() + INTERVAL '720 hours')
         RETURNING id, person_id, firm_id, project_id, title, created_at, updated_at, expires_at",
    )
    .bind(Uuid::now_v7())
    .bind(person_id)
    .bind(firm_id)
    .bind(project_id)
    .fetch_one(executor)
    .await
}

/// Open or reuse the Person's active chat for a Project.
pub async fn open_narrowed(
    pg: &PostgresDb,
    person: Uuid,
    firm: Uuid,
    project: Uuid,
) -> Result<AssistantChat, sqlx::Error> {
    let mut tx = pg.pool().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("assistant_chat:{person}:{project}"))
        .execute(&mut *tx)
        .await?;
    let existing = sqlx::query_as(
        "SELECT id, person_id, firm_id, project_id, title, created_at, updated_at, expires_at FROM assistant_chat
         WHERE person_id=$1 AND firm_id=$2 AND project_id=$3 AND expires_at>statement_timestamp()
         ORDER BY updated_at DESC, id DESC LIMIT 1",
    )
    .bind(person)
    .bind(firm)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let chat = match existing {
        Some(chat) => chat,
        None => insert(&mut *tx, person, Some(firm), Some(project)).await?,
    };
    tx.commit().await?;
    Ok(chat)
}

/// List a Person's unexpired chats in descending activity order.
pub async fn list_for(
    pg: &PostgresDb,
    person_id: Uuid,
    firm_id: Option<Uuid>,
) -> Result<Vec<AssistantChat>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, person_id, firm_id, project_id, title, created_at, updated_at, expires_at FROM assistant_chat
         WHERE person_id = $1 AND (firm_id = $2 OR firm_id IS NULL)
           AND expires_at > statement_timestamp()
         ORDER BY updated_at DESC, id DESC",
    )
    .bind(person_id)
    .bind(firm_id)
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
        "SELECT id, person_id, firm_id, project_id, title, created_at, updated_at, expires_at FROM assistant_chat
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

// Reserve enough positions for one model exchange so concurrent completions
// stay with their prompts even when the provider returns out of order.
const EXCHANGE_WIDTH: i64 = 32;

#[derive(Clone, Copy)]
enum Placement {
    End,
    Prompt,
    Answer { prompt_id: Uuid },
}

/// Append entries atomically, serializing writers through the chat row.
pub async fn append_turns(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
    entries: &[NewTurn],
) -> Result<Option<Vec<AssistantTurn>>, AssistantTurnError> {
    append_at(pg, person_id, chat_id, entries, Placement::End).await
}

/// Record a prompt before requesting an answer. Its reserved positions keep
/// the answer and its tool calls together in the transcript.
pub async fn start_exchange(
    pg: &PostgresDb,
    chat_id: Uuid,
    prompt: NewTurn,
) -> Result<Option<AssistantTurn>, AssistantTurnError> {
    if prompt.kind != crate::assistant_turns::TurnKind::Prompt {
        return Ok(None);
    }
    Ok(
        append_at(pg, prompt.person_id, chat_id, &[prompt], Placement::Prompt)
            .await?
            .and_then(|turns| turns.into_iter().next()),
    )
}

/// Record one reply and its tool turns in the associated prompt's range.
pub async fn finish_exchange(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
    prompt_id: Uuid,
    entries: &[NewTurn],
) -> Result<bool, AssistantTurnError> {
    if entries.is_empty() || entries.len() >= usize::try_from(EXCHANGE_WIDTH).unwrap_or(0) {
        return Ok(false);
    }
    Ok(append_at(
        pg,
        person_id,
        chat_id,
        entries,
        Placement::Answer { prompt_id },
    )
    .await?
    .is_some())
}

async fn append_at(
    pg: &PostgresDb,
    person_id: Uuid,
    chat_id: Uuid,
    entries: &[NewTurn],
    placement: Placement,
) -> Result<Option<Vec<AssistantTurn>>, AssistantTurnError> {
    if entries.iter().any(|entry| entry.person_id != person_id) {
        return Ok(None);
    }
    let title = match placement {
        Placement::Prompt => entries
            .first()
            .map(|entry| entry.content.chars().take(60).collect::<String>()),
        _ => None,
    };
    let mut transaction = pg.pool().begin().await?;
    let updated = sqlx::query(
        "UPDATE assistant_chat SET updated_at = clock_timestamp(), title = COALESCE(title, $3)
         WHERE id = $1 AND person_id = $2 AND expires_at > clock_timestamp()",
    )
    .bind(chat_id)
    .bind(person_id)
    .bind(title)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }

    let Some(mut position) = first_position(&mut transaction, chat_id, placement).await? else {
        return Ok(None);
    };
    let mut written = Vec::with_capacity(entries.len());
    for entry in entries {
        let row = sqlx::query(
            "INSERT INTO assistant_turn (id, person_id, assistant_chat_id, position, kind,
                                         content, tool_name, input_tokens, output_tokens)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, person_id, kind, content, tool_name, input_tokens, output_tokens,
                       inserted_at, updated_at",
        )
        .bind(Uuid::now_v7())
        .bind(person_id)
        .bind(chat_id)
        .bind(position)
        .bind(entry.kind.to_string())
        .bind(&entry.content)
        .bind(&entry.tool_name)
        .bind(entry.input_tokens)
        .bind(entry.output_tokens)
        .fetch_one(&mut *transaction)
        .await?;
        written.push(turn(&row)?.ok_or(AssistantTurnError::WriteReturnedNothing)?);
        position += 1;
    }
    transaction.commit().await?;
    Ok(Some(written))
}

async fn first_position(
    transaction: &mut sqlx::PgTransaction<'_>,
    chat_id: Uuid,
    placement: Placement,
) -> Result<Option<i64>, sqlx::Error> {
    if let Placement::Answer { prompt_id } = placement {
        return sqlx::query_scalar(
            "SELECT prompt.position + 1 FROM assistant_turn prompt
             WHERE prompt.id = $1 AND prompt.assistant_chat_id = $2 AND prompt.kind = 'prompt'
               AND NOT EXISTS (SELECT 1 FROM assistant_turn answer
                   WHERE answer.assistant_chat_id = $2 AND answer.position = prompt.position + 1)",
        )
        .bind(prompt_id)
        .bind(chat_id)
        .fetch_optional(&mut **transaction)
        .await;
    }
    let last: Option<i64> =
        sqlx::query_scalar("SELECT MAX(position) FROM assistant_turn WHERE assistant_chat_id = $1")
            .bind(chat_id)
            .fetch_one(&mut **transaction)
            .await?;
    let next = match (placement, last) {
        (Placement::Prompt, Some(last)) => ((last - 1) / EXCHANGE_WIDTH + 1) * EXCHANGE_WIDTH + 1,
        (_, last) => last.unwrap_or(0) + 1,
    };
    Ok(Some(next))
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
        sqlx::query("DELETE FROM assistant_chat c WHERE expires_at <= $1
         AND NOT EXISTS (SELECT 1 FROM asset a WHERE a.project_id=c.project_id AND a.legal_hold_at IS NOT NULL)")
            .bind(cutoff)
            .execute(pg.pool())
            .await?
            .rows_affected(),
    )
}

#[cfg(test)]
mod tests;
