//! Durable proof of mailing attached to a Project's sent packet.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{authority, channel, CommunicationError, CommunicationsAuthorityError};
use crate::tasks::{self, NewProjectTask};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    MailingReceipt,
    ReturnReceipt,
    Unclaimed,
}

impl Kind {
    const fn label(self) -> &'static str {
        match self {
            Self::MailingReceipt => "Mailing receipt",
            Self::ReturnReceipt => "Return receipt",
            Self::Unclaimed => "Unclaimed return",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub article_number: String,
    pub mailed_on: NaiveDate,
    pub check_on: Option<NaiveDate>,
    pub kind: Kind,
    pub receipt_message: Uuid,
    pub document: Uuid,
}

#[derive(Debug, Serialize)]
pub struct Recorded {
    pub communication: Uuid,
    pub check_task: Option<Uuid>,
}

impl Proof {
    fn validate(&self) -> Result<&str, CommunicationError> {
        let article = self.article_number.trim();
        if !(20..=22).contains(&article.len()) || !article.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(invalid("the article number must have 20 to 22 digits"));
        }
        match (self.kind, self.check_on) {
            (Kind::MailingReceipt, Some(date)) if date >= self.mailed_on => Ok(article),
            (Kind::MailingReceipt, _) => {
                Err(invalid("choose a delivery check on or after mailing"))
            }
            (_, None) => Ok(article),
            (_, Some(_)) => Err(invalid("a delivery check belongs to the mailing receipt")),
        }
    }
}

fn invalid(message: &str) -> CommunicationError {
    CommunicationError::Invalid(message.into())
}

/// Record evidence after the sent request and the vendor reply with its
/// receipt attachment are filed. Replays share one note and one delivery Task.
///
/// # Errors
///
/// Rejects detached or contradictory proof and propagates storage errors.
#[allow(clippy::too_many_lines)] // Keep proof and Task creation in the same transaction.
pub async fn record(
    project: Uuid,
    packet: Uuid,
    actor: Uuid,
    proof: &Proof,
) -> Result<Recorded, CommunicationError> {
    let article = proof.validate()?;
    let pg = authority::authority().await?;
    let mut tx =
        pg.0.begin()
            .await
            .map_err(CommunicationsAuthorityError::from)?;
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM communication
         WHERE project_id=$1 AND id=$2 AND retired_at IS NULL AND channel=$3
           AND direction='outbound' AND subject LIKE 'Mail job:%'
         FOR UPDATE",
    )
    .bind(project)
    .bind(packet)
    .bind(channel::EMAIL_OUTBOUND)
    .fetch_optional(&mut *tx)
    .await
    .map_err(CommunicationsAuthorityError::from)?
    .ok_or_else(|| {
        invalid("file the sent mail packet on this Project before recording its proof")
    })?;

    let source: String = sqlx::query_scalar(
        "SELECT source_ref FROM communication
         WHERE project_id=$1 AND id=$2 AND channel=$3 AND direction='inbound'
           AND retired_at IS NULL AND source_ref IS NOT NULL",
    )
    .bind(project)
    .bind(proof.receipt_message)
    .bind(channel::EMAIL_INBOUND)
    .fetch_optional(&mut *tx)
    .await
    .map_err(CommunicationsAuthorityError::from)?
    .ok_or_else(|| invalid("file the vendor reply on this Project before recording its proof"))?;
    let provenance = source
        .strip_prefix("inbox:")
        .map(str::to_owned)
        .or_else(|| {
            source
                .strip_prefix("eml:")
                .map(crate::mail_attachments::eml_provenance_id)
        })
        .ok_or_else(|| invalid("the filed reply has no verified attachment provenance"))?;
    let attached: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM asset WHERE project_id=$1 AND id=$2
           AND content_type='application/pdf' AND kind='receipt' AND visibility='internal'
           AND source_message_id=$3 AND slug IS NOT NULL AND deleted_at IS NULL)",
    )
    .bind(project)
    .bind(proof.document)
    .bind(provenance)
    .fetch_one(&mut *tx)
    .await
    .map_err(CommunicationsAuthorityError::from)?;
    if !attached {
        return Err(invalid(
            "file the reply's PDF as an internal receipt document first",
        ));
    }

    let label = proof.kind.label();
    let key = format!("certified-mail:{packet}:{article}:{label}");
    let check = proof
        .check_on
        .map_or_else(String::new, |date| format!(" Delivery check on {date}."));
    let body = format!(
        "{label} for sent packet {packet}. Article {article}, mailed {}. Vendor reply {}.{check}",
        proof.mailed_on, proof.receipt_message
    );
    let existing = sqlx::query_as::<_, (Uuid, String, Option<Uuid>)>(
        "SELECT id,body,asset_id FROM communication WHERE project_id=$1 AND channel='note'
           AND source_ref=$2 AND retired_at IS NULL",
    )
    .bind(project)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(CommunicationsAuthorityError::from)?;
    let id = if let Some((id, recorded_body, recorded_document)) = existing {
        if recorded_body != body || recorded_document != Some(proof.document) {
            return Err(invalid(
                "this packet already has different proof for the article and kind",
            ));
        }
        id
    } else {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO communication
             (id,project_id,channel,direction,author_person_id,subject,body,source_ref,asset_id,
              occurred_at,inserted_at,updated_at)
             VALUES ($1,$2,'note','internal',$3,$4,$5,$6,$7,now(),now(),now())",
        )
        .bind(id)
        .bind(project)
        .bind(actor)
        .bind(label)
        .bind(body)
        .bind(key)
        .bind(proof.document)
        .execute(&mut *tx)
        .await
        .map_err(CommunicationsAuthorityError::from)?;
        if let Some(date) = proof.check_on {
            let task = NewProjectTask {
                title: "Check certified-mail delivery".into(),
                body: Some(format!(
                    "Review delivery for the mailing receipt recorded in Communication {id}."
                )),
                assignee_id: None,
                due_on: Some(date),
                filing: None,
            };
            tasks::insert_task_on(&mut tx, id, project, actor, &task, None)
                .await
                .map_err(|error| invalid(&error.to_string()))?;
        }
        id
    };
    tx.commit()
        .await
        .map_err(CommunicationsAuthorityError::from)?;
    Ok(Recorded {
        communication: id,
        check_task: proof.check_on.map(|_| id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The receipt note and its delivery Task are saved together or not at all.
    #[tokio::test]
    async fn a_receipt_whose_delivery_check_cannot_be_saved_leaves_no_note() {
        crate::test_support::with_postgres(async {
            let pg = authority::authority().await.unwrap();
            let matter = crate::firm_side::tests::matter(&pg).await;
            let (project, actor) = (matter.project_id, matter.lawyer);
            let [packet, reply, document] = std::array::from_fn(|_| Uuid::now_v7());
            let scene = format!(
                "INSERT INTO asset (id,storage_key,filename,content_type,byte_size,sha256_hex,project_id,visibility,kind,slug,source_message_id) \
                 VALUES ('{document}','synthetic/receipt','receipt.pdf','application/pdf',1,repeat('a',64),'{project}','internal','receipt','receipt.pdf','synthetic-reply'); \
                 INSERT INTO communication (id,project_id,channel,direction,subject,body,source_ref,occurred_at,inserted_at,updated_at) VALUES \
                 ('{packet}','{project}','email_outbound','outbound','Mail job: Synthetic','Synthetic',NULL,now(),now(),now()), \
                 ('{reply}','{project}','email_inbound','inbound','Re: Mail job','Synthetic','inbox:synthetic-reply',now(),now(),now())"
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(scene)).execute(pg.pool()).await.unwrap();
            let mailed_on = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
            let proof = Proof {
                article_number: "0".repeat(20),
                mailed_on,
                check_on: mailed_on.succ_opt(),
                kind: Kind::MailingReceipt,
                receipt_message: reply,
                document,
            };
            let notes = async || {
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM communication WHERE channel='note'")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
            };
            crate::test_support::refuse_writes(&pg, "project_task").await;
            let refused = record(project, packet, actor, &proof).await;
            assert!(matches!(refused, Err(CommunicationError::Invalid(_))));
            assert_eq!(notes().await, 0);
            crate::test_support::accept_writes(&pg, "project_task").await;
            let saved = record(project, packet, actor, &proof).await.unwrap();
            assert_eq!(saved.check_task, Some(saved.communication));
            assert_eq!(notes().await, 1);
        })
        .await;
    }

    #[test]
    fn only_mailing_receipts_carry_a_delivery_check() {
        let mut proof = Proof {
            article_number: "0".repeat(20),
            mailed_on: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            check_on: None,
            kind: Kind::MailingReceipt,
            receipt_message: Uuid::nil(),
            document: Uuid::nil(),
        };
        assert!(proof.validate().is_err());
        proof.check_on = proof.mailed_on.succ_opt();
        assert!(proof.validate().is_ok());
        proof.kind = Kind::Unclaimed;
        assert!(proof.validate().is_err());
        proof.check_on = None;
        assert!(proof.validate().is_ok());
        for misread in ["0".repeat(19), "0".repeat(23), "O".repeat(20)] {
            proof.article_number = misread;
            assert!(proof.validate().is_err());
        }
    }
}
