//! Search the Projects authorized by the caller and their deadlines and contacts.

use crate::postgres::PostgresDb;
use uuid::Uuid;

/// Return a bounded list of (kind, Project code, title) matches.
pub async fn search(
    pg: &PostgresDb,
    projects: &[Uuid],
    term: &str,
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        "WITH permitted AS (SELECT id, code, name FROM project WHERE id=ANY($1)),
         people AS (
             SELECT p.code, r.person_id FROM permitted p JOIN person_project_role r ON r.project_id=p.id
             UNION
             SELECT p.code, r.person_id FROM permitted p JOIN project_reference r ON r.project_id=p.id
         ), candidates(kind, code, title) AS (
             SELECT 'Matter', code, name FROM permitted
             UNION ALL
             SELECT 'Deadline', p.code, d.title FROM permitted p JOIN project_deadlines d ON d.project_id=p.id
             UNION ALL
             SELECT 'Contact', p.code, c.name FROM people p JOIN person c ON c.id=p.person_id
             UNION ALL
             SELECT 'Contact', p.code, e.name FROM permitted p JOIN project_reference r ON r.project_id=p.id
                 JOIN entity e ON e.id=r.entity_id
         ) SELECT DISTINCT kind, code, title FROM candidates
           WHERE strpos(lower(title),lower($2)) > 0 OR (kind='Matter' AND strpos(lower(code),lower($2)) > 0)
           ORDER BY kind, title, code LIMIT 18",
    )
    .bind(projects)
    .bind(term)
    .fetch_all(pg.pool())
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn results_only_include_records_on_the_supplied_projects() {
        crate::test_support::with_native_application_fixture(|db, pg| async move {
            let permitted =
                crate::test_support::seed_project(&db, "Synthetic allowed matter").await;
            let hidden = crate::test_support::seed_project(&db, "Synthetic hidden matter").await;
            let results = search(&pg, &[permitted.id], "synthetic").await.unwrap();
            assert!(results.iter().any(|(_, code, _)| code == &permitted.code));
            assert!(results.iter().all(|(_, code, _)| code != &hidden.code));
            assert!(search(&pg, &[], "synthetic").await.unwrap().is_empty());
        })
        .await;
    }
}
