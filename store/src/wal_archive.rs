//! What the server reports about its continuous WAL archive.

use crate::postgres::PostgresDb;

/// The physical replication slot the WAL receiver streams through.
pub const SLOT: &str = "navigator_wal_archive";

#[derive(Debug, PartialEq, Eq)]
pub struct ArchiveSlot {
    pub active: bool,
    /// `reserved` while the server keeps every segment the receiver needs.
    pub wal_status: Option<String>,
}

/// The archive slot, absent when it does not exist.
///
/// `pg_replication_slots` is readable by every login, so the application login
/// reads it with no added grant. Revoking that view from PUBLIC breaks this.
pub async fn archive_slot(pg: &PostgresDb) -> Result<Option<ArchiveSlot>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (bool, Option<String>)>(
        "SELECT active, wal_status FROM pg_catalog.pg_replication_slots WHERE slot_name = $1",
    )
    .bind(SLOT)
    .fetch_optional(pg.pool())
    .await?
    .map(|(active, wal_status)| ArchiveSlot { active, wal_status }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_the_archive_slot() -> anyhow::Result<()> {
        // Slots belong to the whole server, so the maintenance database will do.
        let pg = PostgresDb::connect(
            sqlx::postgres::PgConnectOptions::new()
                .host("127.0.0.1")
                .port(crate::test_support::postgres_test_port())
                .username("postgres")
                .password("synthetic")
                .database("postgres")
                .ssl_mode(sqlx::postgres::PgSslMode::Disable),
        )
        .await?;
        assert_eq!(archive_slot(&pg).await?, None);
        sqlx::query("SELECT pg_create_physical_replication_slot($1, true)")
            .bind(SLOT)
            .execute(pg.pool())
            .await?;
        let read = archive_slot(&pg).await;
        sqlx::query("SELECT pg_drop_replication_slot($1)")
            .bind(SLOT)
            .execute(pg.pool())
            .await?;
        assert_eq!(
            read?,
            Some(ArchiveSlot {
                active: false,
                wal_status: Some("reserved".into())
            })
        );
        Ok(())
    }
}
