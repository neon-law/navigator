//! The encrypted date used by a Firm's Legal Plan Claim workflow.
use chrono::NaiveDate;
use cloud::kms::{self, KmsContext, KmsError, RuntimeKms, WrappedDataKey};
use sqlx::{postgres::PgRow, FromRow, PgConnection, Row as _};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the claim member is unavailable")]
    NotFound,
    #[error("the claim member date could not be opened")]
    Invalid,
    #[error("the claim member date store is unavailable")]
    Database(#[from] sqlx::Error),
    #[error("the claim member date encryption is unavailable")]
    Encryption(#[from] KmsError),
}

/// Re-resolve the current client DRI and the caller's Firm participation.
/// Never accept an independent Person identifier from a claim caller.
#[derive(Copy, Clone)]
pub(crate) struct Member {
    pub(crate) firm_id: Uuid,
    pub(crate) person_id: Uuid,
}

impl<'r> FromRow<'r, PgRow> for Member {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            firm_id: row.try_get("firm_id")?,
            person_id: row.try_get("person_id")?,
        })
    }
}

pub(crate) async fn member(
    conn: &mut PgConnection,
    project: Uuid,
    actor: Uuid,
) -> Result<Member, Error> {
    sqlx::query_as(
        "SELECT p.firm_id, client.person_id FROM project p
         JOIN person_project_role attorney ON attorney.project_id=p.id
           AND attorney.person_id=$2 AND attorney.participation IN ('owner','admin','lawyer')
         JOIN person_project_role client ON client.project_id=p.id
           AND client.participation='client' AND (client.person_id=p.client_dri_person_id
               OR (p.client_dri_person_id IS NULL AND client.is_client_dri))
         JOIN person_firm_role membership ON membership.firm_id=p.firm_id
           AND membership.person_id=$2 AND membership.membership IN ('admin','lawyer')
         JOIN person actor ON actor.id=$2 AND actor.role IN ('owner','admin','lawyer')
           AND actor.is_admitted
         JOIN legal_plan plan ON plan.id=p.legal_plan_id AND plan.firm_id=p.firm_id
         WHERE p.id=$1 AND lower(plan.name)='arag'
         FOR SHARE OF p, attorney, client, membership, actor, plan",
    )
    .bind(project)
    .bind(actor)
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}

struct SealedDate {
    ciphertext: Vec<u8>,
    wrapped_key: Vec<u8>,
    key_version: String,
}

impl<'r> FromRow<'r, PgRow> for SealedDate {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            ciphertext: row.try_get("ciphertext")?,
            wrapped_key: row.try_get("wrapped_key")?,
            key_version: row.try_get("key_version")?,
        })
    }
}

impl Member {
    fn context(self) -> KmsContext {
        KmsContext::new(
            self.firm_id,
            "claim_member",
            format!("date_of_birth/{}", self.person_id),
        )
    }

    async fn seal(self, kms: &dyn RuntimeKms, date: NaiveDate) -> Result<SealedDate, Error> {
        let context = self.context();
        let key: [u8; 32] = rand::random();
        let wrapped = kms.wrap_data_key(&key, &context).await?;
        Ok(SealedDate {
            ciphertext: kms::seal(date.to_string().as_bytes(), &key, &context)?,
            wrapped_key: wrapped.ciphertext,
            key_version: wrapped.key_version,
        })
    }

    async fn open(self, kms: &dyn RuntimeKms, date: SealedDate) -> Result<NaiveDate, Error> {
        let context = self.context();
        let key = kms
            .unwrap_data_key(
                &WrappedDataKey {
                    ciphertext: date.wrapped_key,
                    key_version: date.key_version,
                },
                &context,
            )
            .await?;
        let plaintext = kms::open(&date.ciphertext, &key, &context)?;
        std::str::from_utf8(&plaintext)
            .ok()
            .and_then(|date| date.parse().ok())
            .ok_or(Error::Invalid)
    }
}

pub async fn present(db: &PostgresDb, project: Uuid, actor: Uuid) -> Result<bool, Error> {
    let mut conn = db.pool().acquire().await?;
    let member = member(&mut conn, project, actor).await?;
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM claim_member_birth_date WHERE firm_id=$1 AND person_id=$2)",
    )
    .bind(member.firm_id)
    .bind(member.person_id)
    .fetch_one(&mut *conn)
    .await?)
}

pub async fn save(
    db: &PostgresDb,
    kms: &dyn RuntimeKms,
    project: Uuid,
    actor: Uuid,
    date: NaiveDate,
) -> Result<(), Error> {
    let mut conn = db.pool().acquire().await?;
    let original = member(&mut conn, project, actor).await?;
    drop(conn);
    let sealed = original.seal(kms, date).await?;
    let mut tx = db.pool().begin().await?;
    let current = member(&mut tx, project, actor).await?;
    if current.firm_id != original.firm_id || current.person_id != original.person_id {
        return Err(Error::NotFound);
    }
    sqlx::query(
        "WITH saved AS (
             INSERT INTO claim_member_birth_date
             (firm_id,person_id,ciphertext,wrapped_key,key_version,recorded_by)
             VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (firm_id,person_id) DO UPDATE SET
                 ciphertext=EXCLUDED.ciphertext, wrapped_key=EXCLUDED.wrapped_key,
                 key_version=EXCLUDED.key_version, recorded_by=EXCLUDED.recorded_by,
                 recorded_at=clock_timestamp()
             RETURNING NEW.firm_id, NEW.person_id, NEW.recorded_by, NEW.recorded_at,
                 CASE WHEN OLD.person_id IS NULL THEN 'recorded' ELSE 'replaced' END AS event_kind
         )
         INSERT INTO claim_member_birth_date_event
         (firm_id,person_id,actor_person_id,occurred_at,event_kind)
         SELECT firm_id,person_id,recorded_by,recorded_at,event_kind FROM saved",
    )
    .bind(current.firm_id)
    .bind(current.person_id)
    .bind(sealed.ciphertext)
    .bind(sealed.wrapped_key)
    .bind(sealed.key_version)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Called by the protected claim renderer. A status read uses [`present`].
pub async fn open(
    db: &PostgresDb,
    kms: &dyn RuntimeKms,
    project: Uuid,
    actor: Uuid,
) -> Result<(Uuid, Option<NaiveDate>), Error> {
    let mut conn = db.pool().acquire().await?;
    let member = member(&mut conn, project, actor).await?;
    let sealed = sqlx::query_as(
        "SELECT ciphertext,wrapped_key,key_version FROM claim_member_birth_date
         WHERE firm_id=$1 AND person_id=$2",
    )
    .bind(member.firm_id)
    .bind(member.person_id)
    .fetch_optional(&mut *conn)
    .await?;
    drop(conn);
    let date = match sealed {
        Some(date) => Some(member.open(kms, date).await?),
        None => None,
    };
    Ok((member.person_id, date))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replacement_uses_fresh_encryption_and_is_bound_to_firm_and_person() {
        let member = Member {
            firm_id: Uuid::new_v4(),
            person_id: Uuid::new_v4(),
        };
        let other_firm = Member {
            firm_id: Uuid::new_v4(),
            ..member
        };
        let other_person = Member {
            person_id: Uuid::new_v4(),
            ..member
        };
        let kms = cloud::FakeKms::new("synthetic-current-version");
        let date = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let original = member.seal(&kms, date).await.unwrap();
        let replacement = member.seal(&kms, date).await.unwrap();
        assert_ne!(original.ciphertext, replacement.ciphertext);
        assert_ne!(original.wrapped_key, replacement.wrapped_key);
        assert!(other_firm.open(&kms, original).await.is_err());
        assert!(other_person
            .open(&kms, member.seal(&kms, date).await.unwrap())
            .await
            .is_err());
        assert_eq!(member.open(&kms, replacement).await.unwrap(), date);
    }
}
