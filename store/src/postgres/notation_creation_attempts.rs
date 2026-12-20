//! Project-scoped history of failed Notation creation.

use super::{PostgresDb, PostgresError};
use uuid::Uuid;

/// Admit creation history through the same PostgreSQL proof as the application.
pub async fn database() -> Result<PostgresDb, PostgresError> {
    PostgresDb::application().await
}

pub async fn record_failure(
    db: &PostgresDb,
    project_id: Uuid,
    template_code: &str,
    respondent_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO notation_creation_attempt (id, project_id, template_code, respondent_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(template_code)
    .bind(respondent_id)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub async fn link_retry(
    db: &PostgresDb,
    project_id: Uuid,
    template_code: &str,
    respondent_id: Uuid,
    notation_id: Uuid,
    started_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE notation_creation_attempt SET notation_id = $4
         WHERE project_id = $1 AND template_code = $2 AND respondent_id = $3
           AND notation_id IS NULL AND failed_at <= $5",
    )
    .bind(project_id)
    .bind(template_code)
    .bind(respondent_id)
    .bind(notation_id)
    .bind(started_at)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub async fn unresolved(
    db: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT template_code, max(failed_at) FROM notation_creation_attempt
         WHERE project_id = $1 AND notation_id IS NULL GROUP BY template_code",
    )
    .bind(project_id)
    .fetch_all(db.pool())
    .await
}

#[cfg(test)]
mod tests {
    use super::{link_retry, record_failure, unresolved};
    use crate::postgres::fixtures::{connect, fresh_schema};
    use uuid::Uuid;

    #[tokio::test]
    async fn a_retry_resolves_only_failures_recorded_before_it_started() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let (project, respondent) = (Uuid::now_v7(), Uuid::now_v7());
        record_failure(&pg, project, "synthetic_intake", respondent)
            .await
            .unwrap();
        record_failure(&pg, project, "synthetic_letter", respondent)
            .await
            .unwrap();
        let before = chrono::Utc::now() - chrono::Duration::hours(1);
        link_retry(
            &pg,
            project,
            "synthetic_intake",
            respondent,
            Uuid::now_v7(),
            before,
        )
        .await
        .unwrap();
        assert_eq!(
            unresolved(&pg, project).await.unwrap().len(),
            2,
            "a retry that started before the failure does not resolve it"
        );
        link_retry(
            &pg,
            project,
            "synthetic_intake",
            respondent,
            Uuid::now_v7(),
            chrono::Utc::now() + chrono::Duration::seconds(1),
        )
        .await
        .unwrap();
        let open: Vec<String> = unresolved(&pg, project)
            .await
            .unwrap()
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        assert_eq!(open, vec!["synthetic_letter".to_string()]);
        pg.pool().close().await;
    }
}
