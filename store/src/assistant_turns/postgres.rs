//! The PostgreSQL `assistant_turn` table, the transcript's system of record
//! whenever PostgreSQL is configured. Ids are minted UUIDv7s, so ordering by
//! id is the chat's append order.

use std::str::FromStr;

use sqlx::{postgres::PgRow, Row};
use uuid::Uuid;

use super::{AssistantTurn, AssistantTurnError, NewTurn, TurnKind, HISTORY_LIMIT, SELECT, TABLE};
use crate::postgres::PostgresDb;

/// `None` for a kind outside the glossary's four; the table's check refuses
/// one, so only a hand-edited row reaches here.
pub(crate) fn turn(row: &PgRow) -> Result<Option<AssistantTurn>, sqlx::Error> {
    let kind: String = row.try_get("kind")?;
    let Ok(kind) = TurnKind::from_str(&kind) else {
        return Ok(None);
    };
    Ok(Some(AssistantTurn {
        id: row.try_get("id")?,
        person_id: row.try_get("person_id")?,
        kind,
        content: row.try_get("content")?,
        tool_name: row.try_get("tool_name")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    }))
}

/// See [`super::append`].
pub(crate) async fn append(
    pg: &PostgresDb,
    turn_row: &NewTurn,
) -> Result<AssistantTurn, AssistantTurnError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {TABLE} (id, person_id, kind, content, tool_name, input_tokens, \
         output_tokens) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {SELECT}"
    )))
    .bind(Uuid::now_v7())
    .bind(turn_row.person_id)
    .bind(turn_row.kind.to_string())
    .bind(&turn_row.content)
    .bind(&turn_row.tool_name)
    .bind(turn_row.input_tokens)
    .bind(turn_row.output_tokens)
    .fetch_one(&pg.0)
    .await?;
    turn(&row)?.ok_or(AssistantTurnError::WriteReturnedNothing)
}

/// See [`super::history`].
pub(crate) async fn history(
    pg: &PostgresDb,
    person_id: Uuid,
) -> Result<Vec<AssistantTurn>, AssistantTurnError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SELECT} FROM {TABLE} WHERE person_id = $1 AND assistant_chat_id IS NULL ORDER BY id DESC LIMIT $2"
    )))
    .bind(person_id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&pg.0)
    .await?;
    let mut turns = Vec::with_capacity(rows.len());
    for row in rows.iter().rev() {
        turns.extend(turn(row)?);
    }
    Ok(turns)
}

/// See [`super::purge`].
pub(crate) async fn purge(pg: &PostgresDb, person_id: Uuid) -> Result<u64, AssistantTurnError> {
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {TABLE} WHERE person_id = $1 AND assistant_chat_id IS NULL"
    )))
    .bind(person_id)
    .execute(&pg.0)
    .await?
    .rows_affected())
}
