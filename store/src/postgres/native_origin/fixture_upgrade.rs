//! Fixed future-release transport fixture; no caller-selected migration or SQL.
use super::{admits, upgrade, NativeDatabase, OriginError};
use crate::postgres::{embedded_migrator, PostgresDb};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{AssertSqlSafe, SqlSafeStr};
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

const MIGRATION_GATE: i64 = 617_250_021;

/// True once the aborted runner's session has let go of the upgrade lease.
const LEASE_RELEASED: &str = "SELECT NOT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND database=(SELECT oid FROM pg_database WHERE datname=current_database()) AND classid=1869769063 AND objid=1768846704)";

fn runner() -> Result<Migrator, OriginError> {
    let mut entries = embedded_migrator().iter().cloned().collect::<Vec<_>>();
    let version = entries
        .iter()
        .map(|entry| entry.version)
        .max()
        .and_then(|version| version.checked_add(1))
        .ok_or(OriginError::Upgrade)?;
    entries.push(Migration::new(
        version,
        "fixed origin transport fixture".into(),
        MigrationType::Simple,
        AssertSqlSafe("SELECT pg_advisory_xact_lock(617250021); SELECT 1;").into_sql_str(),
        false,
    ));
    Ok(Migrator::with_migrations(entries))
}

/// Wait until `sql` answers true. A `runner` that ends first will never make it so.
async fn observed(
    pg: &PostgresDb,
    sql: &str,
    runner: Option<&JoinHandle<Result<(), OriginError>>>,
) -> Result<(), OriginError> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let ready: bool = sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_one(pg.pool())
                .await?;
            if ready {
                return Ok::<(), OriginError>(());
            }
            if runner.is_some_and(JoinHandle::is_finished) {
                return Err(OriginError::Upgrade);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| OriginError::Upgrade)?
}

/// Abort the runner. One that already ended was never interrupted, so the
/// upgrade it leaves is not the pending one this fixture promises.
async fn interrupt(runner: JoinHandle<Result<(), OriginError>>) -> Result<(), OriginError> {
    runner.abort();
    match runner.await {
        Err(error) if error.is_cancelled() => Ok(()),
        _ => Err(OriginError::Upgrade),
    }
}

pub(crate) async fn pending(native: &NativeDatabase) -> Result<Uuid, OriginError> {
    if !admits(native.postgres()).await? {
        return Err(OriginError::Authority);
    }
    let operation = Uuid::new_v4();
    let creation = native.operation();
    let pg = native.postgres().clone();
    let tier = native.tier().clone();
    let mut gate = pg.pool().acquire().await?;
    gate.close_on_drop();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(MIGRATION_GATE)
        .execute(&mut *gate)
        .await?;
    let planned = runner()?;
    let version = planned
        .iter()
        .map(|entry| entry.version)
        .max()
        .ok_or(OriginError::Upgrade)?;
    let worker_pg = pg.clone();
    let task = tokio::spawn(async move {
        upgrade::upgrade_with(&worker_pg, creation, &tier, operation, &planned).await
    });
    let blocked=async {
        observed(&pg,"SELECT EXISTS(SELECT 1 FROM database_origin_upgrade WHERE completed_at IS NULL)",Some(&task)).await?;
        let mut receipt=pg.pool().begin().await?;
        sqlx::query("SELECT upgrade_operation FROM database_origin_upgrade WHERE upgrade_operation=$1 FOR UPDATE")
            .bind(operation).fetch_one(&mut *receipt).await?;
        sqlx::query("SELECT pg_advisory_unlock($1)").bind(MIGRATION_GATE).execute(&mut *gate).await?;
        observed(&pg,&format!("SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version={version} AND success)"),Some(&task)).await?;
        let completed:bool=sqlx::query_scalar("SELECT completed_at IS NOT NULL FROM database_origin_upgrade WHERE upgrade_operation=$1")
            .bind(operation).fetch_one(pg.pool()).await?;
        if completed {return Err(OriginError::Upgrade);}
        Ok(receipt)
    }.await;
    // Every exit aborts the owned runner and closes the owned gate;
    // no shared role, database or runtime is stopped or modified.
    let interrupted = interrupt(task).await;
    gate.close().await?;
    let receipt = blocked?;
    interrupted?;
    receipt.rollback().await?;
    observed(&pg, LEASE_RELEASED, None).await?;
    Ok(operation)
}

pub(crate) async fn complete(native: &NativeDatabase, operation: Uuid) -> Result<(), OriginError> {
    upgrade::upgrade_with(
        native.postgres(),
        native.operation(),
        native.tier(),
        operation,
        &runner()?,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_runner_stopped_midway_counts_as_interrupted() {
        let running = tokio::spawn(std::future::pending());
        assert!(interrupt(running).await.is_ok());
        let ended = tokio::spawn(async { Ok(()) });
        while !ended.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(matches!(interrupt(ended).await, Err(OriginError::Upgrade)));
    }
}
