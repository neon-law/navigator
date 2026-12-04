//! [Contact Preferences](../../docs/glossary/contact-preference.md) (`person_contact_preference`): how a person
//! prefers to be reached, by phone, by text or by email.

use std::collections::HashMap;

use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The methods the schema admits, in the order a picker lists them.
pub const METHODS: [&str; 3] = ["phone", "text", "email"];

/// A method as the page names it.
#[must_use]
pub fn label(method: &str) -> &str {
    match method {
        "phone" => "Phone",
        "text" => "Text",
        "email" => "Email",
        other => other,
    }
}

/// The recorded preference of each of `person_ids` that has one.
///
/// # Errors
///
/// When the read fails.
pub async fn for_people(
    pg: &PostgresDb,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT person_id, method FROM person_contact_preference WHERE person_id = ANY($1)",
    )
    .bind(person_ids)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows.into_iter().collect())
}

/// Record `method` for `person_id`, or clear it with `None`. A method outside [`METHODS`] clears it too.
///
/// # Errors
///
/// When the write fails.
pub async fn set(
    pg: &PostgresDb,
    person_id: Uuid,
    method: Option<&str>,
) -> Result<(), sqlx::Error> {
    match method.filter(|m| METHODS.contains(m)) {
        Some(method) => {
            sqlx::query(
                "INSERT INTO person_contact_preference (person_id, method) VALUES ($1, $2) \
                 ON CONFLICT (person_id) DO UPDATE SET method = EXCLUDED.method, updated_at = now()",
            )
            .bind(person_id)
            .bind(method)
            .execute(pg.pool())
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM person_contact_preference WHERE person_id = $1")
                .bind(person_id)
                .execute(pg.pool())
                .await?;
        }
    }
    Ok(())
}
