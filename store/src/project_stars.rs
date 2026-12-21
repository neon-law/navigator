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

#[cfg(test)]
mod tests {
    use super::{set, starred};
    use crate::postgres::fixtures::{connect, fresh_schema};

    #[tokio::test]
    async fn stars_belong_to_one_person_and_toggle_idempotently() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let matter = crate::firm_side::tests::matter(&pg).await;
        let project = matter.project_id;
        assert!(set(&pg, matter.lawyer, project, true).await.unwrap());
        assert!(set(&pg, matter.lawyer, project, true).await.unwrap());
        assert_eq!(
            starred(&pg, matter.lawyer)
                .await
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
            [project]
        );
        assert!(starred(&pg, matter.clerk).await.unwrap().is_empty());
        assert!(!set(&pg, matter.lawyer, project, false).await.unwrap());
        assert!(!set(&pg, matter.clerk, project, false).await.unwrap());
        assert!(starred(&pg, matter.lawyer).await.unwrap().is_empty());
    }
}
