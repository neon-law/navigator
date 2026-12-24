//! PostgreSQL write guards for Project Slack notes and channel lifecycle.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::PostgresError;
use crate::projects::Project;

/// Holds the relevant PostgreSQL locks through the provider operation.
pub struct ChannelWrite(Transaction<'static, Postgres>);

impl ChannelWrite {
    /// Release the write guard once the provider operation has returned.
    pub async fn finish(self) -> Result<(), PostgresError> {
        self.0.commit().await.map_err(|_| PostgresError::Connection)
    }
}

/// Serialize retries of the same Slack note across replicas without waiting.
pub async fn try_lock_note(
    store: &ApplicationStore,
    key: &str,
) -> Result<Option<ChannelWrite>, PostgresError> {
    let pg = store.postgres().await?;
    let mut tx = pg
        .pool()
        .begin()
        .await
        .map_err(|_| PostgresError::Connection)?;
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtext('project_slack_note'), hashtext($1))",
    )
    .bind(key)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| PostgresError::Connection)?;
    Ok(locked.then_some(ChannelWrite(tx)))
}

/// A recorded-channel archive stays scoped to exactly the authorized coordinates.
pub enum ArchiveAdmission {
    MissingProject,
    CoordinatesChanged,
    ActiveProjectProtected,
    Allowed { status: String, guard: ChannelWrite },
}

/// Lock and re-read the Project's recorded channel before an explicit archive.
pub async fn admit_recorded_archive(
    store: &ApplicationStore,
    project: &Project,
) -> Result<ArchiveAdmission, PostgresError> {
    let pg = store.postgres().await?;
    let mut tx = pg
        .pool()
        .begin()
        .await
        .map_err(|_| PostgresError::Connection)?;
    let Some((status, channel, firm)) =
        sqlx::query_as::<_, (String, Option<String>, Option<Uuid>)>(
            "SELECT status,internal_slack_channel_id,firm_id FROM project WHERE id=$1 FOR NO KEY UPDATE",
        )
        .bind(project.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| PostgresError::Connection)?
    else {
        return Ok(ArchiveAdmission::MissingProject);
    };
    if channel != project.internal_slack_channel_id || firm != project.firm_id {
        return Ok(ArchiveAdmission::CoordinatesChanged);
    }
    if !matches!(status.as_str(), "closed" | "archived") {
        return Ok(ArchiveAdmission::ActiveProjectProtected);
    }
    let active_link = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM project WHERE internal_slack_channel_id=$1 AND id<>$2
         AND status NOT IN ('closed','archived') ORDER BY id LIMIT 1 FOR NO KEY UPDATE",
    )
    .bind(&channel)
    .bind(project.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| PostgresError::Connection)?;
    if active_link.is_some() {
        return Ok(ArchiveAdmission::ActiveProjectProtected);
    }
    Ok(ArchiveAdmission::Allowed {
        status,
        guard: ChannelWrite(tx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_same_note_cannot_post_until_its_previous_attempt_releases_the_guard() {
        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let key = Uuid::new_v4().to_string();
            let first = try_lock_note(&db, &key).await.unwrap().unwrap();
            assert!(try_lock_note(&db, &key).await.unwrap().is_none());
            first.finish().await.unwrap();
            let retry = try_lock_note(&db, &key).await.unwrap().unwrap();
            retry.finish().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn an_archive_requires_the_same_coordinates_and_no_active_project_link() {
        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = db.postgres().await.unwrap();
            let mut target =
                crate::test_support::seed_project_on_firm(&db, None, "Synthetic archive").await;
            let other =
                crate::test_support::seed_project_on_firm(&db, None, "Synthetic active link").await;
            let channel = format!("C{}", Uuid::new_v4().simple());
            sqlx::query("UPDATE project SET internal_slack_channel_id=$2 WHERE id IN ($1,$3)")
                .bind(target.id)
                .bind(&channel)
                .bind(other.id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(matches!(
                admit_recorded_archive(&db, &target).await.unwrap(),
                ArchiveAdmission::CoordinatesChanged
            ));
            target.internal_slack_channel_id = Some(channel);
            assert!(matches!(
                admit_recorded_archive(&db, &target).await.unwrap(),
                ArchiveAdmission::ActiveProjectProtected
            ));
            sqlx::query("UPDATE project SET status='closed' WHERE id=$1")
                .bind(target.id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(matches!(
                admit_recorded_archive(&db, &target).await.unwrap(),
                ArchiveAdmission::ActiveProjectProtected
            ));
            sqlx::query("UPDATE project SET internal_slack_channel_id=NULL WHERE id=$1")
                .bind(other.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let archive = async |target| match admit_recorded_archive(&db, target).await.unwrap() {
                ArchiveAdmission::Allowed { status, guard } => {
                    guard.finish().await.unwrap();
                    Some(status)
                }
                _ => None,
            };
            assert_eq!(archive(&target).await.as_deref(), Some("closed"));
            let missing = Project {
                id: Uuid::new_v4(),
                ..target.clone()
            };
            assert_eq!(archive(&missing).await, None);
            assert!(matches!(
                admit_recorded_archive(&db, &missing).await.unwrap(),
                ArchiveAdmission::MissingProject
            ));
        })
        .await;
    }
}
