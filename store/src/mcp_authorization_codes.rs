//! Expiring authorizations for Navigator's registered ChatGPT public client.
use crate::{git_access_tokens::hash_token, postgres::PostgresDb};
use uuid::Uuid;

pub async fn issue(
    person: Uuid,
    authenticated_at_micros: i64,
    code: &str,
    resource: &str,
    challenge: &str,
) -> anyhow::Result<()> {
    let pg = PostgresDb::application().await?;
    let mut tx = pg.pool().begin().await?;
    sqlx::query("DELETE FROM mcp_authorization_code WHERE expires_at <= now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO mcp_authorization_code (code_hash,person_id,resource,challenge,authenticated_at_micros,expires_at) VALUES ($1,$2,$3,$4,$5,now()+interval '5 minutes')")
        .bind(hash_token(code)).bind(person).bind(resource).bind(challenge).bind(authenticated_at_micros).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn redeem(
    code: &str,
    resource: &str,
    challenge: &str,
) -> anyhow::Result<Option<(Uuid, Option<Uuid>, i64)>> {
    let pg = PostgresDb::application().await?;
    Ok(sqlx::query_as("DELETE FROM mcp_authorization_code WHERE code_hash=$1 AND resource=$2 AND challenge=$3 AND challenge<>'browser-project-approval' AND expires_at>now() AND authenticated_at_micros IS NOT NULL RETURNING person_id,project_id,authenticated_at_micros")
        .bind(hash_token(code)).bind(resource).bind(challenge).fetch_optional(pg.pool()).await?)
}

/// Project approvals occupy a resource namespace that the OAuth exchange
/// never accepts. Hashing a separate key also keeps them apart from codes.
fn project_key(connection: Uuid, project: Uuid) -> String {
    hash_token(&format!("mcp-project:{connection}:{project}"))
}

fn project_resource(brand: &str) -> String {
    format!("urn:navigator:mcp:project:{brand}")
}

/// Request a browser approval or read its existing decision without extending its expiry.
pub async fn request_project(
    pg: &PostgresDb,
    connection: Uuid,
    project: Uuid,
    person: Uuid,
    brand: &str,
    expires_at: i64,
) -> anyhow::Result<Option<bool>> {
    Ok(sqlx::query_scalar(
        "INSERT INTO mcp_authorization_code (code_hash, project_id, person_id, resource, challenge, expires_at)
         SELECT $1, $2, $3, $4, 'browser-project-approval', to_timestamp($5::bigint)
         WHERE to_timestamp($5::bigint) > now()
         ON CONFLICT (code_hash) DO UPDATE SET code_hash = EXCLUDED.code_hash
         WHERE mcp_authorization_code.project_id = EXCLUDED.project_id
           AND mcp_authorization_code.person_id = EXCLUDED.person_id
           AND mcp_authorization_code.resource = EXCLUDED.resource
           AND mcp_authorization_code.expires_at > now()
         RETURNING authenticated_at_micros IS NOT NULL",
    )
    .bind(project_key(connection, project))
    .bind(project)
    .bind(person)
    .bind(project_resource(brand))
    .bind(expires_at)
    .fetch_optional(pg.pool())
    .await?)
}

pub async fn project_approval(
    pg: &PostgresDb,
    connection: Uuid,
    project: Uuid,
    person: Uuid,
    brand: &str,
) -> anyhow::Result<Option<bool>> {
    Ok(sqlx::query_scalar(
        "SELECT authenticated_at_micros IS NOT NULL FROM mcp_authorization_code
         WHERE code_hash = $1 AND project_id = $2 AND person_id = $3 AND resource = $4
           AND expires_at > now()",
    )
    .bind(project_key(connection, project))
    .bind(project)
    .bind(person)
    .bind(project_resource(brand))
    .fetch_optional(pg.pool())
    .await?)
}

pub async fn approve_project(
    pg: &PostgresDb,
    connection: Uuid,
    project: Uuid,
    person: Uuid,
    brand: &str,
    authenticated_at_micros: i64,
) -> anyhow::Result<bool> {
    Ok(sqlx::query(
        "UPDATE mcp_authorization_code
         SET authenticated_at_micros = coalesce(authenticated_at_micros, $5)
         WHERE code_hash = $1 AND project_id = $2 AND person_id = $3 AND resource = $4
           AND expires_at > now()",
    )
    .bind(project_key(connection, project))
    .bind(project)
    .bind(person)
    .bind(project_resource(brand))
    .bind(authenticated_at_micros)
    .execute(pg.pool())
    .await?
    .rows_affected()
        == 1)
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
