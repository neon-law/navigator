//! Versioned, Firm-private Legal Plan Claim Forms.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgRow, types::Json, FromRow, Row as _};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Legal Plan Claim Form not found")]
    NotFound,
    #[error("the provider version is already registered with different content")]
    Conflict,
    #[error("Legal Plan Claim Form store operation failed")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub id: Uuid,
    pub provider_version: String,
    pub sha256: String,
    pub field_mapping: Json<serde_json::Value>,
    pub active: bool,
    pub inserted_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for Version {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            provider_version: row.try_get("provider_version")?,
            sha256: row.try_get("sha256")?,
            field_mapping: row.try_get("field_mapping")?,
            active: row.try_get("active")?,
            inserted_at: row.try_get("inserted_at")?,
        })
    }
}

pub struct ApprovedBlank<'a> {
    pub provider_version: &'a str,
    pub sha256: &'a str,
    pub pdf: &'a [u8],
    pub field_mapping: &'a serde_json::Value,
}

/// Resolve the active registered blank for this claim, with its exact mapping.
pub async fn for_claim(
    pg: &PostgresDb,
    firm: Uuid,
    project: Uuid,
    claim: Uuid,
    version: Uuid,
) -> Result<(Vec<u8>, serde_json::Value), Error> {
    let (blank, mapping) = sqlx::query_as::<_, (Vec<u8>, Json<serde_json::Value>)>(
        "SELECT form.blank_pdf,form.field_mapping FROM legal_plan_claim_form form
         JOIN legal_plan_claim c ON c.legal_plan_id=form.legal_plan_id
         JOIN legal_plan plan ON plan.id=c.legal_plan_id
         WHERE plan.firm_id=$1 AND c.project_id=$2 AND c.id=$3 AND form.id=$4
           AND lower(plan.name)='arag' AND form.active",
    )
    .bind(firm)
    .bind(project)
    .bind(claim)
    .bind(version)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(Error::NotFound)?;
    Ok((blank, mapping.0))
}

/// Register an already validated version and make it active in one transaction.
/// A retry returns the same version without changing the active selection again.
pub async fn register(
    pg: &PostgresDb,
    firm: Uuid,
    plan: Uuid,
    blank: &ApprovedBlank<'_>,
) -> Result<(Version, bool), Error> {
    let mut tx = pg.pool().begin().await?;
    let allowed = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM legal_plan WHERE id=$1 AND firm_id=$2 AND lower(name)='arag' FOR UPDATE",
    )
    .bind(plan)
    .bind(firm)
    .fetch_optional(&mut *tx)
    .await?;
    if allowed.is_none() {
        return Err(Error::NotFound);
    }
    if let Some(version) = sqlx::query_as::<_, Version>(
        "SELECT id,provider_version,sha256,field_mapping,active,inserted_at
         FROM legal_plan_claim_form WHERE legal_plan_id=$1 AND provider_version=$2",
    )
    .bind(plan)
    .bind(blank.provider_version)
    .fetch_optional(&mut *tx)
    .await?
    {
        if version.sha256 != blank.sha256 || &version.field_mapping.0 != blank.field_mapping {
            return Err(Error::Conflict);
        }
        tx.commit().await?;
        return Ok((version, false));
    }
    sqlx::query("UPDATE legal_plan_claim_form SET active=false WHERE legal_plan_id=$1 AND active")
        .bind(plan)
        .execute(&mut *tx)
        .await?;
    let version = sqlx::query_as::<_, Version>(
        "INSERT INTO legal_plan_claim_form
         (legal_plan_id,provider_version,sha256,blank_pdf,field_mapping,active)
         VALUES($1,$2,$3,$4,$5,true)
         RETURNING id,provider_version,sha256,field_mapping,active,inserted_at",
    )
    .bind(plan)
    .bind(blank.provider_version)
    .bind(blank.sha256)
    .bind(blank.pdf)
    .bind(Json(blank.field_mapping))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((version, true))
}

pub async fn list(pg: &PostgresDb, firm: Uuid, plan: Uuid) -> Result<Vec<Version>, Error> {
    let allowed = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM legal_plan WHERE id=$1 AND firm_id=$2 AND lower(name)='arag')",
    )
    .bind(plan)
    .bind(firm)
    .fetch_one(pg.pool())
    .await?;
    if !allowed {
        return Err(Error::NotFound);
    }
    Ok(sqlx::query_as::<_, Version>(
        "SELECT id,provider_version,sha256,field_mapping,active,inserted_at
         FROM legal_plan_claim_form WHERE legal_plan_id=$1 ORDER BY active DESC,inserted_at DESC,id",
    )
    .bind(plan)
    .fetch_all(pg.pool())
    .await?)
}

/// Return the exact blank a draft pinned, including after another version becomes active.
pub async fn blank(
    pg: &PostgresDb,
    firm: Uuid,
    plan: Uuid,
    version: Uuid,
) -> Result<Vec<u8>, Error> {
    sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT form.blank_pdf FROM legal_plan_claim_form form
         JOIN legal_plan plan ON plan.id=form.legal_plan_id
         WHERE plan.id=$1 AND plan.firm_id=$2 AND form.id=$3",
    )
    .bind(plan)
    .bind(firm)
    .bind(version)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(Error::NotFound)
}
