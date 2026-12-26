//! `store::working_log` — append-only, firm-internal [Working Log](../../docs/glossary/working-log.md)
//! per Project.
//!
//! Owns the PostgreSQL `working_log` accessors: [`append`] records a new entry and
//! [`latest`] reads entries newest-first, optionally bounded by a positive limit.
//! There is no edit or delete accessor; a database trigger also rejects updates and
//! deletes. Privilege and firm-side Project participation are enforced one layer up
//! in `portal::working_log_api`.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{postgres::PgRow, Row};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;

/// One immutable entry in a Project's Working Log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkingLogEntry {
    pub id: Uuid,
    pub project_id: Uuid,
    pub author_person_id: Option<Uuid>,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

impl WorkingLogEntry {
    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            author_person_id: row.try_get("author_person_id")?,
            body: row.try_get("body")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// Errors returned by Working Log accessors.
#[derive(Debug, thiserror::Error)]
pub enum WorkingLogError {
    #[error("working log entry body must not be empty")]
    EmptyBody,
    #[error("working log limit must be at least 1")]
    InvalidLimit,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Append a new entry to a Project's Working Log.
///
/// # Errors
///
/// Returns [`WorkingLogError::EmptyBody`] when `body` is blank, or
/// [`WorkingLogError::Database`] when PostgreSQL rejects the insert.
pub async fn append(
    pg: &PostgresDb,
    project_id: Uuid,
    author_person_id: Option<Uuid>,
    body: &str,
) -> Result<WorkingLogEntry, WorkingLogError> {
    if body.trim().is_empty() {
        return Err(WorkingLogError::EmptyBody);
    }
    let row = sqlx::query(
        "INSERT INTO working_log (id, project_id, author_person_id, body)
         VALUES ($1, $2, $3, $4)
         RETURNING id, project_id, author_person_id, body, created_at",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(author_person_id)
    .bind(body)
    .fetch_one(pg.pool())
    .await?;
    Ok(WorkingLogEntry::read(&row)?)
}

/// Read a Project's Working Log entries newest-first, optionally capped to `limit`.
///
/// # Errors
///
/// Returns [`WorkingLogError::InvalidLimit`] when `limit` is less than 1, or
/// [`WorkingLogError::Database`] when PostgreSQL fails.
pub async fn latest(
    pg: &PostgresDb,
    project_id: Uuid,
    limit: Option<i64>,
) -> Result<Vec<WorkingLogEntry>, WorkingLogError> {
    if let Some(n) = limit {
        if n < 1 {
            return Err(WorkingLogError::InvalidLimit);
        }
    }
    Ok(sqlx::query(
        "SELECT id, project_id, author_person_id, body, created_at
         FROM working_log
         WHERE project_id = $1
         ORDER BY created_at DESC, sequence DESC
         LIMIT $2",
    )
    .bind(project_id)
    .bind(limit)
    .try_map(|row: PgRow| WorkingLogEntry::read(&row))
    .fetch_all(pg.pool())
    .await?)
}

/// Report whether a Project has any recorded Working Log entries.
///
/// # Errors
///
/// Returns [`WorkingLogError::Database`] when PostgreSQL cannot answer the probe.
pub async fn exists_for_project(
    application_store: &ApplicationStore,
    project_id: Uuid,
) -> Result<bool, WorkingLogError> {
    let pg = application_store
        .postgres()
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM working_log WHERE project_id = $1)")
            .bind(project_id)
            .fetch_one(pg.pool())
            .await?;
    Ok(exists)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::fixtures::{connect, fresh_schema};

    async fn seed_project(pg: &PostgresDb, code: &str) -> (Uuid, Uuid) {
        let firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (name, slug, status)
             VALUES ($1, $2, 'active')
             RETURNING id",
        )
        .bind(format!("Firm {code}"))
        .bind(format!("firm-{code}"))
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let project: Uuid = sqlx::query_scalar(
            "WITH entity_type_row AS (
                INSERT INTO entity_type (name) VALUES ($1) RETURNING id
             ), jurisdiction_row AS (
                INSERT INTO jurisdiction (name, code) VALUES ($2, $3) RETURNING id
             ), entity_row AS (
                INSERT INTO entity (name, entity_type_id, jurisdiction_id)
                SELECT $4, entity_type_row.id, jurisdiction_row.id
                FROM entity_type_row CROSS JOIN jurisdiction_row RETURNING id
             )
             INSERT INTO project (code, name, status, entity_id, firm_id)
             SELECT $5, $6, 'open', id, $7 FROM entity_row RETURNING id",
        )
        .bind(format!("Type {code}"))
        .bind(format!("Jurisdiction {code}"))
        .bind(code.to_uppercase())
        .bind(format!("Entity {code}"))
        .bind(code)
        .bind(format!("Project {code}"))
        .bind(firm)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let person: Uuid = sqlx::query_scalar(
            "INSERT INTO person (name, email, role)
             VALUES ($1, $2, 'lawyer')
             RETURNING id",
        )
        .bind(format!("Lawyer {code}"))
        .bind(format!("lawyer-{code}@example.test"))
        .fetch_one(pg.pool())
        .await
        .unwrap();
        (project, person)
    }

    #[tokio::test]
    async fn working_log_is_newest_first_project_scoped_and_append_only() {
        let (options, database) = fresh_schema().await;
        let pg = connect(&options, &database).await;
        let (project_a, author) = seed_project(&pg, "wla").await;
        let (project_b, _) = seed_project(&pg, "wlb").await;

        assert!(matches!(
            append(&pg, project_a, Some(author), "   \n ").await,
            Err(WorkingLogError::EmptyBody)
        ));
        assert!(matches!(
            latest(&pg, project_a, Some(0)).await,
            Err(WorkingLogError::InvalidLimit)
        ));
        assert!(matches!(
            latest(&pg, project_a, Some(-2)).await,
            Err(WorkingLogError::InvalidLimit)
        ));
        assert!(latest(&pg, project_a, None).await.unwrap().is_empty());

        let first = append(&pg, project_a, Some(author), "Session 1: reviewed docket.")
            .await
            .unwrap();
        let second = append(&pg, project_a, None, "Session 2: correction to session 1.")
            .await
            .unwrap();
        append(&pg, project_b, Some(author), "Other matter entry.")
            .await
            .unwrap();

        let all = latest(&pg, project_a, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, second.id);
        assert_eq!(all[0].author_person_id, None);
        assert_eq!(all[1].id, first.id);
        assert_eq!(all[1].author_person_id, Some(author));

        let top_one = latest(&pg, project_a, Some(1)).await.unwrap();
        assert_eq!(top_one, vec![second]);

        let update_err = sqlx::query("UPDATE working_log SET body = 'edited' WHERE id = $1")
            .bind(first.id)
            .execute(pg.pool())
            .await
            .unwrap_err();
        assert!(
            update_err.to_string().contains("append-only"),
            "unexpected update error: {update_err}"
        );

        let delete_err = sqlx::query("DELETE FROM working_log WHERE id = $1")
            .bind(first.id)
            .execute(pg.pool())
            .await
            .unwrap_err();
        assert!(
            delete_err.to_string().contains("append-only"),
            "unexpected delete error: {delete_err}"
        );
    }

    #[tokio::test]
    async fn merging_an_author_repoints_author_person_id_and_preserves_immutability() {
        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (firm, _) =
                crate::test_support::seed_firm_with_new_brand(&db, "synthetic-wl-merge").await;
            let project =
                crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic WL merge")
                    .await;
            let kept = crate::persons::create(
                &db,
                &crate::persons::NewPerson::with_role(
                    "Kept Lawyer",
                    "kept-wl-author@example.test",
                    crate::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap()
            .id;
            let dropped = crate::persons::create(
                &db,
                &crate::persons::NewPerson::with_role(
                    "Dropped Author",
                    "dropped-wl-author@example.test",
                    crate::persons::Role::Client,
                ),
            )
            .await
            .unwrap()
            .id;

            let entry = append(
                &pg,
                project.id,
                Some(dropped),
                "Session note authored before Person merge.",
            )
            .await
            .unwrap();
            let sequence_before: i64 =
                sqlx::query_scalar("SELECT sequence FROM working_log WHERE id = $1")
                    .bind(entry.id)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();

            // Direct author repoint outside a Person merge is still rejected.
            let direct_repoint =
                sqlx::query("UPDATE working_log SET author_person_id = $1 WHERE id = $2")
                    .bind(kept)
                    .bind(entry.id)
                    .execute(pg.pool())
                    .await
                    .unwrap_err();
            assert!(
                direct_repoint.to_string().contains("append-only"),
                "unexpected direct repoint error: {direct_repoint}"
            );

            // Even with the merge setting active, mutating body or deleting is rejected.
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::query("SELECT set_config('navigator.merging_person', $1, true)")
                .bind(dropped.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let body_edit = sqlx::query(
                "UPDATE working_log SET author_person_id = $1, body = 'tampered' WHERE id = $2",
            )
            .bind(kept)
            .bind(entry.id)
            .execute(&mut *tx)
            .await
            .unwrap_err();
            assert!(body_edit.to_string().contains("append-only"));
            tx.rollback().await.unwrap();

            // Merging the dropped author into kept succeeds and preserves every immutable column.
            crate::person_merge::merge(&db, kept, dropped)
                .await
                .unwrap();

            let entries = latest(&pg, project.id, None).await.unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].id, entry.id);
            assert_eq!(entries[0].project_id, entry.project_id);
            assert_eq!(entries[0].body, entry.body);
            assert_eq!(entries[0].created_at, entry.created_at);
            assert_eq!(entries[0].author_person_id, Some(kept));
            let sequence_after: i64 =
                sqlx::query_scalar("SELECT sequence FROM working_log WHERE id = $1")
                    .bind(entry.id)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(sequence_after, sequence_before);
        })
        .await;
    }
}
