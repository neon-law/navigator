//! A Legal Plan matter's disengagement letter: the copy the lawyer sent and
//! its delivery evidence, filed on the private Project (LAW-665).
//!
//! The Draft and its Notation are the unsent letter. The sent copy is a
//! separate `offboarding` document, and the delivery evidence a `letter`
//! document; both carry a `legal_plan_disengagement` metadata block so the
//! readback never mistakes a draft for delivery. Claim status and matter
//! closure are read beside them, independently.
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use crate::{
    plan_claims::{self, ClaimError, Stage},
    postgres::PostgresDb,
};

/// The metadata key both filed documents carry.
pub const METADATA_KEY: &str = "legal_plan_disengagement";
pub const SENT_LETTER: &str = "sent_letter";
pub const DELIVERY_EVIDENCE: &str = "delivery_evidence";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FiledCopy {
    pub asset_id: Uuid,
    pub filename: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimStatus {
    pub id: Uuid,
    pub stage: Stage,
    pub provider_reference: Option<String>,
    pub net_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub sent_letter: Option<FiledCopy>,
    pub sent_message_id: Option<String>,
    pub delivery_evidence: Option<FiledCopy>,
    pub delivered_on: Option<NaiveDate>,
    /// The sent copy and its delivery evidence are both filed.
    pub delivered: bool,
    pub claims: Vec<ClaimStatus>,
    pub project_status: String,
    /// What the readback still lacks before the matter may close.
    pub missing: Vec<&'static str>,
}

/// Read the filed copies, claims, and closure status for `project`.
///
/// # Errors
/// [`ClaimError::NotFound`] outside the Firm; a database failure.
pub async fn read(pg: &PostgresDb, project: Uuid, firm: Uuid) -> Result<Status, ClaimError> {
    let project_status: String =
        sqlx::query_scalar("SELECT status FROM project WHERE id=$1 AND firm_id=$2")
            .bind(project)
            .bind(firm)
            .fetch_optional(pg.pool())
            .await?
            .ok_or(ClaimError::NotFound)?;
    let rows = sqlx::query(
        "SELECT id, coalesce(slug,filename) AS name, sha256_hex, metadata->$2 AS block
         FROM asset WHERE project_id=$1 AND deleted_at IS NULL AND metadata ? $2
         ORDER BY inserted_at, id",
    )
    .bind(project)
    .bind(METADATA_KEY)
    .fetch_all(pg.pool())
    .await?;
    let mut status = Status {
        sent_letter: None,
        sent_message_id: None,
        delivery_evidence: None,
        delivered_on: None,
        delivered: false,
        claims: Vec::new(),
        project_status,
        missing: Vec::new(),
    };
    for row in rows {
        let block: serde_json::Value = row.try_get("block")?;
        let copy = FiledCopy {
            asset_id: row.try_get("id")?,
            filename: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            sha256: row.try_get("sha256_hex")?,
        };
        match block["role"].as_str() {
            Some(SENT_LETTER) => {
                status.sent_message_id = block["sent_message_id"].as_str().map(str::to_owned);
                status.sent_letter = Some(copy);
            }
            Some(DELIVERY_EVIDENCE) => {
                status.delivered_on = block["delivered_on"]
                    .as_str()
                    .and_then(|on| on.parse().ok());
                status.delivery_evidence = Some(copy);
            }
            _ => {}
        }
    }
    status.claims = plan_claims::list(pg, project, firm)
        .await?
        .iter()
        .filter(|claim| claim.stage() != plan_claims::Stage::Grouped)
        .map(|claim| ClaimStatus {
            id: claim.id(),
            stage: claim.stage(),
            provider_reference: claim.provider_reference(),
            net_cents: claim.net_cents(),
        })
        .collect();
    if status.sent_letter.is_none() {
        status
            .missing
            .push("the disengagement letter exactly as sent");
    }
    if status.delivery_evidence.is_none() || status.delivered_on.is_none() {
        status
            .missing
            .push("delivery evidence and the lawyer-confirmed delivery date");
    }
    status.delivered = status.missing.is_empty();
    Ok(status)
}
