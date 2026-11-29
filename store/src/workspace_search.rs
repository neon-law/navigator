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
    async fn a_lawyers_workspace_spans_participating_firms_and_excludes_unassigned_matters() {
        use crate::{access, persons, projects, test_support};
        test_support::with_native_application_fixture(|db, pg| async move {
            test_support::seed_compiled_brands_postgres(&db).await;
            let first_firm = test_support::seed_firm_with_brand(&db, "neon").await;
            let second_firm = test_support::seed_firm_with_brand(&db, "guieb-shook").await;
            let first =
                test_support::seed_project_on_firm(&db, Some(first_firm), "Synthetic first").await;
            let second =
                test_support::seed_project_on_firm(&db, Some(second_firm), "Synthetic second")
                    .await;
            test_support::seed_project_on_firm(&db, Some(second_firm), "Synthetic unassigned")
                .await;
            let lawyer = persons::create(
                &db,
                &persons::NewPerson::with_role(
                    "Synthetic participant",
                    "participant@example.com",
                    persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            for project in [&first, &second] {
                projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                    .await
                    .unwrap();
            }
            let visible =
                access::visible_projects_as_lawyer(&db, Some(lawyer.id), persons::Role::Lawyer)
                    .await
                    .unwrap();
            for (firm, expected) in [
                (None, vec!["Synthetic first", "Synthetic second"]),
                (Some(second_firm), vec!["Synthetic second"]),
            ] {
                let mut scoped = visible.clone();
                access::filter_workspace_projects(&mut scoped, firm);
                let ids: Vec<_> = scoped.iter().map(|p| p.id).collect();
                let rows = search(&pg, &ids, "Synthetic").await.unwrap();
                let titles: Vec<_> = rows
                    .iter()
                    .filter(|(kind, _, _)| kind == "Matter")
                    .map(|(_, _, title)| title.as_str())
                    .collect();
                assert_eq!(titles, expected);
            }
        })
        .await;
    }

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
