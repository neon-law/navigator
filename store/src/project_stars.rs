//! [Project Stars](../../docs/glossary/project-star.md) (`project_stars`): the
//! matters one person has starred, for the Matters page's Starred view.
//!
//! A star belongs to one person. Starring a matter twice changes nothing, and
//! so does unstarring one that is not starred.

use std::collections::HashSet;

use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The matters `person_id` has starred.
///
/// # Errors
///
/// When the read fails.
pub async fn starred(pg: &PostgresDb, person_id: Uuid) -> Result<HashSet<Uuid>, sqlx::Error> {
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT project_id FROM project_stars WHERE person_id = $1")
            .bind(person_id)
            .fetch_all(pg.pool())
            .await?;
    Ok(ids.into_iter().collect())
}

/// Star or unstar `project_id` for `person_id`; returns whether it is now starred.
///
/// # Errors
///
/// When the write fails.
pub async fn set(
    pg: &PostgresDb,
    person_id: Uuid,
    project_id: Uuid,
    on: bool,
) -> Result<bool, sqlx::Error> {
    if on {
        sqlx::query(
            "INSERT INTO project_stars (person_id, project_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(person_id)
        .bind(project_id)
        .execute(pg.pool())
        .await?;
    } else {
        sqlx::query("DELETE FROM project_stars WHERE person_id = $1 AND project_id = $2")
            .bind(person_id)
            .bind(project_id)
            .execute(pg.pool())
            .await?;
    }
    Ok(on)
}
