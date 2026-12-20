//! [Project Pinned Tabs](../../docs/glossary/project-pinned-tab.md)
//! (`project_pinned_tabs`): the extra tabs a matter shows after the nine
//! fixed ones.
//!
//! Pins belong to the matter, not to a person: everyone on the Firm side
//! sees the same strip. A matter holds at most [`LIMIT`] pins, kept in the
//! order they were pinned.

use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The most extra tabs one matter may pin.
pub const LIMIT: i64 = 3;

#[derive(Debug, thiserror::Error)]
pub enum PinnedTabError {
    #[error("that is not a tab this matter can pin")]
    InvalidTab,
    #[error("A matter can pin up to three tabs; unpin one first.")]
    Full,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Whether `tab` has the shape the table accepts: a lowercase segment of
/// letters, digits and hyphens, up to 63 characters, starting with a letter
/// or digit.
#[must_use]
pub fn valid_key(tab: &str) -> bool {
    let bytes = tab.as_bytes();
    (1..=63).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The matter's pinned tab keys, oldest pin first.
///
/// # Errors
///
/// [`PinnedTabError::Database`] when the read fails.
pub async fn list(pg: &PostgresDb, project_id: Uuid) -> Result<Vec<String>, PinnedTabError> {
    Ok(sqlx::query(
        "SELECT tab FROM project_pinned_tabs WHERE project_id = $1 ORDER BY pinned_at, tab",
    )
    .bind(project_id)
    .try_map(|row: sqlx::postgres::PgRow| row.try_get::<String, _>("tab"))
    .fetch_all(pg.pool())
    .await?)
}

/// Pin `tab` on the matter. Pinning a tab already pinned changes nothing.
///
/// # Errors
///
/// [`PinnedTabError::InvalidTab`] for a malformed key,
/// [`PinnedTabError::Full`] when the matter already holds [`LIMIT`] pins,
/// [`PinnedTabError::Database`] when the write fails.
pub async fn pin(
    pg: &PostgresDb,
    project_id: Uuid,
    tab: &str,
    actor: Uuid,
) -> Result<(), PinnedTabError> {
    if !valid_key(tab) {
        return Err(PinnedTabError::InvalidTab);
    }
    let mut tx = pg.pool().begin().await?;
    // Lock the matter row so two pins at once cannot both pass the count.
    sqlx::query("SELECT id FROM project WHERE id = $1 FOR UPDATE")
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    let already: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_pinned_tabs WHERE project_id = $1 AND tab = $2)",
    )
    .bind(project_id)
    .bind(tab)
    .fetch_one(&mut *tx)
    .await?;
    if already {
        tx.commit().await?;
        return Ok(());
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_pinned_tabs WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= LIMIT {
        return Err(PinnedTabError::Full);
    }
    sqlx::query("INSERT INTO project_pinned_tabs (project_id, tab, pinned_by) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(tab)
        .bind(actor)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Unpin `tab` from the matter. Unpinning a tab not pinned changes nothing.
///
/// # Errors
///
/// [`PinnedTabError::Database`] when the delete fails.
pub async fn unpin(pg: &PostgresDb, project_id: Uuid, tab: &str) -> Result<(), PinnedTabError> {
    sqlx::query("DELETE FROM project_pinned_tabs WHERE project_id = $1 AND tab = $2")
        .bind(project_id)
        .bind(tab)
        .execute(pg.pool())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::valid_key;

    #[test]
    fn keys_are_lowercase_segments() {
        assert!(valid_key("court-docket"));
        assert!(valid_key("trial-prep"));
        assert!(!valid_key(""));
        assert!(!valid_key("-docket"));
        assert!(!valid_key("Docket"));
        assert!(!valid_key("a/b"));
        assert!(!valid_key(&"a".repeat(64)));
    }

    mod database {
        use super::super::{list, pin, unpin, PinnedTabError};
        use crate::postgres::fixtures::{connect, fresh_schema};

        #[tokio::test]
        async fn pins_keep_order_ignore_repeats_and_stop_at_the_limit() {
            let Some((options, database)) = fresh_schema().await else {
                return;
            };
            let pg = connect(&options, &database).await;
            let matter = crate::firm_side::tests::matter(&pg).await;
            let project = matter.project_id;
            assert!(matches!(
                pin(&pg, project, "Bad Key", matter.lawyer).await,
                Err(PinnedTabError::InvalidTab)
            ));
            for tab in ["court-docket", "trial-prep", "court-docket", "billing"] {
                pin(&pg, project, tab, matter.lawyer).await.unwrap();
            }
            assert_eq!(
                list(&pg, project).await.unwrap(),
                ["court-docket", "trial-prep", "billing"]
            );
            let full = pin(&pg, project, "exhibits", matter.lawyer).await;
            assert!(matches!(full, Err(PinnedTabError::Full)));
            assert_eq!(
                full.unwrap_err().to_string(),
                "A matter can pin up to three tabs; unpin one first."
            );
            unpin(&pg, project, "trial-prep").await.unwrap();
            unpin(&pg, project, "never-pinned").await.unwrap();
            pin(&pg, project, "exhibits", matter.lawyer).await.unwrap();
            assert_eq!(
                list(&pg, project).await.unwrap(),
                ["court-docket", "billing", "exhibits"]
            );
        }
    }
}
