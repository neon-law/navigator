//! Single-use grants for Navigator's registered ChatGPT public client.
use crate::{git_access_tokens::hash_token, postgres::PostgresDb};
use uuid::Uuid;

pub async fn issue(
    person: Uuid,
    authenticated_at_micros: i64,
    project: Option<Uuid>,
    code: &str,
    resource: &str,
    challenge: &str,
) -> anyhow::Result<()> {
    let pg = PostgresDb::application().await?;
    let mut tx = pg.pool().begin().await?;
    sqlx::query("DELETE FROM mcp_authorization_code WHERE expires_at <= now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO mcp_authorization_code (code_hash,person_id,resource,challenge,project_id,authenticated_at_micros,expires_at) VALUES ($1,$2,$3,$4,$5,$6,now()+interval '5 minutes')")
        .bind(hash_token(code)).bind(person).bind(resource).bind(challenge).bind(project).bind(authenticated_at_micros).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn redeem(
    code: &str,
    resource: &str,
    challenge: &str,
) -> anyhow::Result<Option<(Uuid, Option<Uuid>, i64)>> {
    let pg = PostgresDb::application().await?;
    Ok(sqlx::query_as("DELETE FROM mcp_authorization_code WHERE code_hash=$1 AND resource=$2 AND challenge=$3 AND expires_at>now() AND authenticated_at_micros IS NOT NULL RETURNING person_id,project_id,authenticated_at_micros")
        .bind(hash_token(code)).bind(resource).bind(challenge).fetch_optional(pg.pool()).await?)
}

/// Firm-side lawyer roles retain their existing MCP access until an Owner overrides it.
/// A self-registered client always needs an explicit grant.
pub async fn allowed(person: Uuid) -> anyhow::Result<bool> {
    let pg = PostgresDb::application().await?;
    Ok(sqlx::query_scalar("SELECT is_admitted AND coalesce(mcp_access, role IN ('lawyer','owner','admin')) FROM person WHERE id=$1")
        .bind(person).fetch_optional(pg.pool()).await?.unwrap_or(false))
}

pub async fn set_access(person: Uuid, allowed: bool) -> anyhow::Result<bool> {
    let pg = PostgresDb::application().await?;
    Ok(
        sqlx::query("UPDATE person SET mcp_access=$2,updated_at=now() WHERE id=$1")
            .bind(person)
            .bind(allowed)
            .execute(pg.pool())
            .await?
            .rows_affected()
            == 1,
    )
}
