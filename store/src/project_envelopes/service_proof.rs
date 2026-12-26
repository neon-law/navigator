//! Lawyer Review, release, and court-filing handoff for a service-proof Project Envelope.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use uuid::Uuid;

use crate::postgres::PostgresDb;
use crate::tasks::{self, NewProjectTask, ProjectTaskError};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Review {
    pub pdf_sha256: String,
    pub document_name: String,
    pub recipients: Value,
}

impl Review {
    #[must_use]
    pub fn digest(&self) -> String {
        crate::documents::sha256_hex(&serde_json::to_vec(self).expect("review is JSON"))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Approval {
    pub lawyer_id: Uuid,
    pub approved_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ServiceProof {
    pub envelope_id: Uuid,
    pub status: String,
    pub review_digest: String,
    pub review: Review,
    pub approval: Option<Approval>,
    pub next_action: &'static str,
}

type SavedProof = (Uuid, String, Json<Review>, Option<Json<Approval>>);

impl From<SavedProof> for ServiceProof {
    fn from((envelope_id, provider_status, Json(review), approval): SavedProof) -> Self {
        let approval = approval.map(|value| value.0);
        let (status, next_action) = match (provider_status.as_str(), approval.is_some()) {
            ("created", false) => ("created", "Review the exact proof and approve dispatch."),
            ("created", true) => (
                "dispatch_uncertain",
                "Reconcile the original envelope in DocuSign before taking another action.",
            ),
            ("completed", _) => (
                "completed",
                "Verify filing and court acceptance of the proof.",
            ),
            ("declined" | "voided", _) => (
                provider_status.as_str(),
                "Review the provider outcome and determine whether a replacement is needed.",
            ),
            _ => (
                provider_status.as_str(),
                "Check the declarant’s signature progress.",
            ),
        };
        Self {
            envelope_id,
            status: status.to_owned(),
            review_digest: review.digest(),
            review,
            approval,
            next_action,
        }
    }
}

const PROOFS: &str = "SELECT e.envelope_id, e.evidence->>'status',
    e.evidence->'serviceProofReview', e.evidence->'serviceProofApproval'
    FROM project_envelope e JOIN project p ON p.id=e.project_id AND p.firm_id=e.firm_id
    WHERE e.project_id=$1 AND ($2::uuid IS NULL OR e.envelope_id=$2)
      AND e.evidence ? 'serviceProofReview'
    ORDER BY e.observed_at DESC, e.envelope_id";

pub async fn for_project(db: &PostgresDb, project: Uuid) -> Result<Vec<ServiceProof>, sqlx::Error> {
    Ok(sqlx::query_as::<_, SavedProof>(PROOFS)
        .bind(project)
        .bind(None::<Uuid>)
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(Into::into)
        .collect())
}

pub async fn find(
    db: &PostgresDb,
    project: Uuid,
    envelope: Uuid,
) -> Result<Option<ServiceProof>, sqlx::Error> {
    Ok(sqlx::query_as::<_, SavedProof>(PROOFS)
        .bind(project)
        .bind(envelope)
        .fetch_optional(db.pool())
        .await?
        .map(Into::into))
}

/// Create the manual court-filing Task after both completion Documents have been filed.
/// The envelope's row lock and Task link make completion retries share one audited Task.
pub async fn queue_filing_task(
    db: &PostgresDb,
    firm: Uuid,
    account: Uuid,
    project: Uuid,
    envelope: Uuid,
    [signed, certificate]: [Uuid; 2],
) -> Result<(), ProjectTaskError> {
    let mut tx = db.pool().begin().await?;
    let approval = sqlx::query_scalar::<_, Json<Approval>>(
        "SELECT e.evidence->'serviceProofApproval' FROM project_envelope e
         JOIN project p ON p.id=e.project_id AND p.firm_id=e.firm_id
         WHERE e.firm_id=$1 AND e.account_id=$2 AND e.project_id=$3 AND e.envelope_id=$4
           AND e.evidence->>'status'='completed' AND e.evidence ? 'serviceProofApproval'
           AND NOT (e.evidence ? 'serviceProofFilingTask')
         FOR UPDATE OF e FOR SHARE OF p",
    )
    .bind(firm)
    .bind(account)
    .bind(project)
    .bind(envelope)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(Json(approval)) = approval else {
        return Ok(());
    };
    let assignee_id = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.person_id FROM person_project_role r JOIN person p ON p.id=r.person_id
         WHERE r.project_id=$1 AND r.is_lawyer_dri AND p.role IN ('owner','admin','lawyer')
         ORDER BY (r.person_id=$2) DESC, r.inserted_at, r.id LIMIT 1 FOR SHARE OF r,p",
    )
    .bind(project)
    .bind(approval.lawyer_id)
    .fetch_optional(&mut *tx)
    .await?;
    let assign = if assignee_id.is_none() {
        " Assign a lawyer DRI to file the proof."
    } else {
        ""
    };
    let task = tasks::create_task_on(
        &mut tx,
        project,
        approval.lawyer_id,
        &NewProjectTask {
            title: "File signed proof of service".into(),
            body: Some(format!(
                "Verify the signed proof against the mailing record and file it through the court's filing channel. \
                 Keep this task open through court acceptance.{assign}\n\n\
                 Signed proof: {signed}\nDocuSign certificate: {certificate}\nEnvelope: {envelope}"
            )),
            assignee_id,
            due_on: None,
            filing: None,
        },
        None,
    )
    .await?;
    sqlx::query(
        "UPDATE project_envelope SET evidence=evidence || jsonb_build_object('serviceProofFilingTask',$5::uuid)
         WHERE firm_id=$1 AND account_id=$2 AND project_id=$3 AND envelope_id=$4",
    )
    .bind(firm)
    .bind(account)
    .bind(project)
    .bind(envelope)
    .bind(task.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Persist the review alongside the draft's immutable Project and account binding.
pub async fn record_review(
    db: &PostgresDb,
    project: Uuid,
    account: Uuid,
    envelope: Uuid,
    review: &Review,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE project_envelope SET evidence=evidence ||
          jsonb_build_object('serviceProofReview',$4::jsonb)
          WHERE project_id=$1 AND account_id=$2 AND envelope_id=$3
            AND evidence @> '{\"navigatorPacket\":true,\"navigatorFiling\":true,\"status\":\"created\"}'
            AND NOT (evidence ? 'serviceProofReview')")
        .bind(project).bind(account).bind(envelope).bind(Json(review))
        .execute(db.pool()).await?.rows_affected() == 1)
}

/// Reserve the single provider write before crossing the network. The audit
/// survives a lost provider response and prevents a second dispatch attempt.
pub async fn claim(
    db: &PostgresDb,
    project: Uuid,
    account: Uuid,
    envelope: Uuid,
    review: &Review,
    approval: &Approval,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE project_envelope SET evidence=evidence ||
          jsonb_build_object('serviceProofApproval',$5::jsonb)
          WHERE project_id=$1 AND account_id=$2 AND envelope_id=$3
            AND evidence->'serviceProofReview'=$4::jsonb AND evidence->>'status'='created'
            AND NOT (evidence ? 'serviceProofApproval')",
    )
    .bind(project)
    .bind(account)
    .bind(envelope)
    .bind(Json(review))
    .bind(Json(approval))
    .execute(db.pool())
    .await?
    .rows_affected()
        == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_provider_status_names_the_lawyers_next_step() {
        let review = || Review {
            pdf_sha256: "ab".repeat(32),
            document_name: "Proof of Service".into(),
            recipients: serde_json::json!([]),
        };
        let approval = || Approval {
            lawyer_id: Uuid::nil(),
            approved_at: Utc::now(),
        };
        for (provider, approved, status, next) in [
            ("created", false, "created", "approve dispatch"),
            (
                "created",
                true,
                "dispatch_uncertain",
                "Reconcile the original",
            ),
            ("sent", true, "sent", "signature progress"),
            ("completed", true, "completed", "court acceptance"),
            ("declined", true, "declined", "replacement is needed"),
            ("voided", true, "voided", "replacement is needed"),
        ] {
            let approval = approved.then(|| Json(approval()));
            let proof =
                ServiceProof::from((Uuid::nil(), provider.into(), Json(review()), approval));
            assert_eq!(proof.status, status);
            assert!(proof.next_action.contains(next), "{}", proof.next_action);
            assert_eq!(proof.review_digest, review().digest());
            assert_eq!(proof.approval.is_some(), approved);
        }
    }
}
