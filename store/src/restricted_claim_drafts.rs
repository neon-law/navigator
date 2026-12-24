//! Sealed Legal Plan Claim drafts. Only their metadata appears in agent reads.
use cloud::kms::{self, KmsContext, RuntimeKms, WrappedDataKey};
use serde::Serialize;
use sqlx::{postgres::PgRow, FromRow, PgConnection, Row as _};
use uuid::Uuid;

use crate::claim_member_birth_date::{member, Error, Member};
use crate::postgres::PostgresDb;

#[derive(Clone, Copy)]
pub struct Request {
    pub project: Uuid,
    pub claim: Uuid,
    pub form: Uuid,
    pub request: Uuid,
}

#[derive(Serialize)]
pub struct Draft {
    pub id: Uuid,
    pub form_id: Uuid,
    pub missing_fields: Vec<String>,
}

impl<'r> FromRow<'r, PgRow> for Draft {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            form_id: row.try_get("form_id")?,
            missing_fields: row.try_get("missing_fields")?,
        })
    }
}

struct SealedPdf {
    id: Uuid,
    form_id: Uuid,
    ciphertext: Vec<u8>,
    wrapped_key: Vec<u8>,
    key_version: String,
}

impl<'r> FromRow<'r, PgRow> for SealedPdf {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            form_id: row.try_get("form_id")?,
            ciphertext: row.try_get("ciphertext")?,
            wrapped_key: row.try_get("wrapped_key")?,
            key_version: row.try_get("key_version")?,
        })
    }
}

fn context(member: Member, project: Uuid, claim: Uuid, form: Uuid, id: Uuid) -> KmsContext {
    KmsContext::new(
        member.firm_id,
        "restricted_claim_pdf",
        format!("{project}/{claim}/{form}/{}/{id}", member.person_id),
    )
}

async fn metadata(
    conn: &mut PgConnection,
    owner: Member,
    request: Request,
) -> Result<Option<Draft>, Error> {
    Ok(sqlx::query_as(
        "SELECT id,form_id,missing_fields FROM restricted_legal_plan_claim_draft
         WHERE firm_id=$1 AND member_id=$2 AND project_id=$3 AND claim_id=$4 AND request_id=$5",
    )
    .bind(owner.firm_id)
    .bind(owner.person_id)
    .bind(request.project)
    .bind(request.claim)
    .bind(request.request)
    .fetch_optional(conn)
    .await?)
}

pub async fn existing(
    db: &PostgresDb,
    actor: Uuid,
    request: Request,
) -> Result<Option<Draft>, Error> {
    let mut tx = db.pool().begin().await?;
    let owner = member(&mut tx, request.project, actor).await?;
    pinned(metadata(&mut tx, owner, request).await?, request.form)
}

fn pinned(draft: Option<Draft>, version: Uuid) -> Result<Option<Draft>, Error> {
    if draft.as_ref().is_some_and(|draft| draft.form_id != version) {
        return Err(Error::Invalid);
    }
    Ok(draft)
}

pub async fn file(
    db: &PostgresDb,
    kms: &dyn RuntimeKms,
    actor: Uuid,
    request: Request,
    expected_member: Uuid,
    pdf: &[u8],
    missing_fields: &[String],
) -> Result<Draft, Error> {
    let mut tx = db.pool().begin().await?;
    let owner = member(&mut tx, request.project, actor).await?;
    if owner.person_id != expected_member {
        return Err(Error::NotFound);
    }
    if let Some(existing) = pinned(metadata(&mut tx, owner, request).await?, request.form)? {
        return Ok(existing);
    }
    let id = Uuid::new_v4();
    let context = context(owner, request.project, request.claim, request.form, id);
    let key: [u8; 32] = rand::random();
    let wrapped = kms.wrap_data_key(&key, &context).await?;
    let ciphertext = kms::seal(pdf, &key, &context)?;
    sqlx::query(
        "INSERT INTO restricted_legal_plan_claim_draft
         (id,request_id,claim_id,form_id,project_id,firm_id,member_id,ciphertext,
          wrapped_key,key_version,missing_fields,recorded_by)
         SELECT $1,$2,c.id,f.id,c.project_id,p.firm_id,$7,$8,$9,$10,$11,$12
         FROM legal_plan_claim c JOIN legal_plan_claim_form f ON f.legal_plan_id=c.legal_plan_id
         JOIN legal_plan p ON p.id=c.legal_plan_id
         WHERE c.id=$3 AND f.id=$4 AND f.active AND c.project_id=$5 AND p.firm_id=$6
         ON CONFLICT (claim_id,request_id) DO NOTHING",
    )
    .bind(id)
    .bind(request.request)
    .bind(request.claim)
    .bind(request.form)
    .bind(request.project)
    .bind(owner.firm_id)
    .bind(owner.person_id)
    .bind(ciphertext)
    .bind(wrapped.ciphertext)
    .bind(wrapped.key_version)
    .bind(missing_fields)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    let draft =
        pinned(metadata(&mut tx, owner, request).await?, request.form)?.ok_or(Error::NotFound)?;
    tx.commit().await?;
    Ok(draft)
}

pub async fn download(
    db: &PostgresDb,
    kms: &dyn RuntimeKms,
    actor: Uuid,
    project: Uuid,
    claim: Uuid,
    id: Uuid,
) -> Result<Vec<u8>, Error> {
    let mut tx = db.pool().begin().await?;
    let owner = member(&mut tx, project, actor).await?;
    let pdf = sqlx::query_as::<_, SealedPdf>(
        "SELECT id,form_id,ciphertext,wrapped_key,key_version FROM restricted_legal_plan_claim_draft
         WHERE id=$1 AND project_id=$2 AND claim_id=$3 AND firm_id=$4 AND member_id=$5",
    )
    .bind(id)
    .bind(project)
    .bind(claim)
    .bind(owner.firm_id)
    .bind(owner.person_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let context = context(owner, project, claim, pdf.form_id, pdf.id);
    let key = kms
        .unwrap_data_key(
            &WrappedDataKey {
                ciphertext: pdf.wrapped_key,
                key_version: pdf.key_version,
            },
            &context,
        )
        .await?;
    Ok(kms::open(&pdf.ciphertext, &key, &context)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{claim_member_birth_date, postgres::fixtures, test_support};

    struct RotatedKms {
        previous: cloud::FakeKms,
        current: cloud::FakeKms,
    }

    #[async_trait::async_trait]
    impl RuntimeKms for RotatedKms {
        async fn wrap_data_key(
            &self,
            data_key: &[u8],
            context: &KmsContext,
        ) -> Result<WrappedDataKey, cloud::kms::KmsError> {
            self.current.wrap_data_key(data_key, context).await
        }

        async fn unwrap_data_key(
            &self,
            wrapped: &WrappedDataKey,
            context: &KmsContext,
        ) -> Result<Vec<u8>, cloud::kms::KmsError> {
            if wrapped.key_version == "synthetic-previous" {
                self.previous.unwrap_data_key(wrapped, context).await
            } else {
                self.current.unwrap_data_key(wrapped, context).await
            }
        }
    }

    #[tokio::test]
    async fn claim_member_date_history_records_only_metadata_across_key_rollover() {
        test_support::with_postgres(async {
            let db = PostgresDb::application().await.unwrap();
            let (person, notation, _) = fixtures::workflow_fixture(&db).await;
            let (firm, project) = fixtures::firm_for_notation(&db, notation).await;
            let attorney = Uuid::new_v4();
            let request = Request {
                project,
                claim: Uuid::new_v4(),
                form: Uuid::new_v4(),
                request: Uuid::new_v4(),
            };
            seed_claim(&db, request, firm, person, attorney, Uuid::new_v4()).await;
            let previous = cloud::FakeKms::new("synthetic-previous");
            let original = "1970-01-01".parse().unwrap();
            let replacement = "1970-01-02".parse().unwrap();
            claim_member_birth_date::save(&db, &previous, project, attorney, original)
                .await
                .unwrap();

            let rotated = RotatedKms {
                previous,
                current: cloud::FakeKms::new("synthetic-current"),
            };
            assert_eq!(
                claim_member_birth_date::open(&db, &rotated, project, attorney)
                    .await
                    .unwrap(),
                (person, Some(original))
            );
            claim_member_birth_date::save(&db, &rotated, project, attorney, replacement)
                .await
                .unwrap();
            assert_eq!(
                claim_member_birth_date::open(&db, &rotated.current, project, attorney)
                    .await
                    .unwrap(),
                (person, Some(replacement))
            );
            assert!(matches!(
                claim_member_birth_date::save(&db, &rotated, project, person, original).await,
                Err(Error::NotFound)
            ));
            let history: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
                "SELECT actor_person_id, event_kind,
                 to_jsonb(event) - ARRAY['id','firm_id','person_id','actor_person_id','event_kind','occurred_at']
                 FROM claim_member_birth_date_event event
                 WHERE firm_id=$1 AND person_id=$2 ORDER BY occurred_at, id",
            )
            .bind(firm)
            .bind(person)
            .fetch_all(db.pool())
            .await
            .unwrap();
            assert_eq!(
                history,
                [
                    (attorney, "recorded".into(), serde_json::json!({})),
                    (attorney, "replaced".into(), serde_json::json!({})),
                ]
            );
            let error = sqlx::query("DELETE FROM claim_member_birth_date_event WHERE firm_id=$1 AND person_id=$2")
                .bind(firm)
                .bind(person)
                .execute(db.pool())
                .await
                .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().message(),
                "Claim Member Birth Date Events are immutable"
            );
        })
        .await;
    }

    /// Hands the Project to another client while the date is being sealed.
    struct ReassigningKms(PostgresDb, Uuid);

    #[async_trait::async_trait]
    impl RuntimeKms for ReassigningKms {
        async fn wrap_data_key(
            &self,
            data_key: &[u8],
            context: &KmsContext,
        ) -> Result<WrappedDataKey, cloud::kms::KmsError> {
            sqlx::query("UPDATE project SET client_dri_person_id=$2 WHERE id=$1")
                .bind(self.1)
                .bind(
                    sqlx::query_scalar::<_, Uuid>(
                        "INSERT INTO person(name,email,role)
                         VALUES ('Synthetic Successor','successor@example.invalid','client') RETURNING id",
                    )
                    .fetch_one(self.0.pool())
                    .await
                    .unwrap(),
                )
                .execute(self.0.pool())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO person_project_role(project_id,person_id,participation)
                 SELECT id,client_dri_person_id,'client' FROM project WHERE id=$1",
            )
            .bind(self.1)
            .execute(self.0.pool())
            .await
            .unwrap();
            cloud::FakeKms::new("synthetic")
                .wrap_data_key(data_key, context)
                .await
        }

        async fn unwrap_data_key(
            &self,
            wrapped: &WrappedDataKey,
            context: &KmsContext,
        ) -> Result<Vec<u8>, cloud::kms::KmsError> {
            cloud::FakeKms::new("synthetic")
                .unwrap_data_key(wrapped, context)
                .await
        }
    }

    #[tokio::test]
    async fn a_date_sealed_for_one_member_is_not_saved_after_the_client_changes() {
        test_support::with_postgres(async {
            let db = PostgresDb::application().await.unwrap();
            let (person, notation, _) = fixtures::workflow_fixture(&db).await;
            let (firm, project) = fixtures::firm_for_notation(&db, notation).await;
            let attorney = Uuid::new_v4();
            let request = Request {
                project,
                claim: Uuid::new_v4(),
                form: Uuid::new_v4(),
                request: Uuid::new_v4(),
            };
            seed_claim(&db, request, firm, person, attorney, Uuid::new_v4()).await;
            let date = "1970-01-01".parse().unwrap();
            let kms = ReassigningKms(db.clone(), project);
            claim_member_birth_date::save(
                &db,
                &cloud::FakeKms::new("synthetic"),
                project,
                attorney,
                date,
            )
            .await
            .unwrap();
            assert_eq!(
                claim_member_birth_date::open(&db, &kms, project, attorney)
                    .await
                    .unwrap(),
                (person, Some(date))
            );
            let later = "1970-01-02".parse().unwrap();
            assert!(matches!(
                claim_member_birth_date::save(&db, &kms, project, attorney, later).await,
                Err(Error::NotFound)
            ));
            let holders: Vec<Uuid> =
                sqlx::query_scalar("SELECT person_id FROM claim_member_birth_date")
                    .fetch_all(db.pool())
                    .await
                    .unwrap();
            assert_eq!(holders, [person]);
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn files_an_encrypted_browser_only_claim_with_idempotent_retry() {
        test_support::with_postgres(async {
            let db = PostgresDb::application().await.unwrap();
            let (person, notation, _) = fixtures::workflow_fixture(&db).await;
            let (firm, project) = fixtures::firm_for_notation(&db, notation).await;
            let attorney = Uuid::new_v4();
            let plan = Uuid::new_v4();
            let request = Request {
                project,
                claim: Uuid::new_v4(),
                form: Uuid::new_v4(),
                request: Uuid::new_v4(),
            };
            seed_claim(&db, request, firm, person, attorney, plan).await;
            let kms = cloud::FakeKms::new("synthetic-claim-key");
            let date = "1970-01-01".parse().unwrap();
            assert!(!claim_member_birth_date::present(&db, project, attorney)
                .await
                .unwrap());
            assert_eq!(
                claim_member_birth_date::open(&db, &kms, project, attorney)
                    .await
                    .unwrap(),
                (person, None)
            );
            claim_member_birth_date::save(&db, &kms, project, attorney, date)
                .await
                .unwrap();
            assert_eq!(
                claim_member_birth_date::open(&db, &kms, project, attorney)
                    .await
                    .unwrap(),
                (person, Some(date))
            );
            assert!(matches!(
                claim_member_birth_date::present(&db, project, person).await,
                Err(Error::NotFound)
            ));
            let sealed: Vec<u8> = sqlx::query_scalar(
                "SELECT ciphertext FROM claim_member_birth_date WHERE firm_id=$1",
            )
            .bind(firm)
            .fetch_one(db.pool())
            .await
            .unwrap();
            assert!(!sealed.windows(10).any(|window| window == b"1970-01-01"));
            let bytes = b"%PDF-1.7 synthetic claim";
            assert!(matches!(
                file(&db, &kms, attorney, request, attorney, bytes, &[]).await,
                Err(Error::NotFound)
            ));
            let filed = file(&db, &kms, attorney, request, person, bytes, &[])
                .await
                .unwrap();
            let replay = file(&db, &kms, attorney, request, person, b"other", &[])
                .await
                .unwrap();
            assert_eq!(filed.id, replay.id);
            assert!(matches!(
                existing(
                    &db,
                    attorney,
                    Request {
                        form: Uuid::new_v4(),
                        ..request
                    }
                )
                .await,
                Err(Error::Invalid)
            ));
            let sealed: Vec<u8> = sqlx::query_scalar(
                "SELECT ciphertext FROM restricted_legal_plan_claim_draft WHERE id=$1",
            )
            .bind(filed.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
            assert!(!sealed.starts_with(b"%PDF-"));
            let opened = download(&db, &kms, attorney, project, request.claim, filed.id)
                .await
                .unwrap();
            assert_eq!(opened, bytes);
            assert!(matches!(
                download(&db, &kms, person, project, request.claim, filed.id).await,
                Err(Error::NotFound)
            ));
            assert!(matches!(
                download(&db, &kms, attorney, Uuid::new_v4(), request.claim, filed.id).await,
                Err(Error::NotFound)
            ));
            sqlx::query("DELETE FROM person_firm_role WHERE firm_id=$1 AND person_id=$2")
                .bind(firm)
                .bind(attorney)
                .execute(db.pool())
                .await
                .unwrap();
            assert!(matches!(
                download(&db, &kms, attorney, project, request.claim, filed.id).await,
                Err(Error::NotFound)
            ));
        })
        .await;
    }

    async fn seed_claim(
        db: &PostgresDb,
        request: Request,
        firm: Uuid,
        person: Uuid,
        attorney: Uuid,
        plan: Uuid,
    ) {
        sqlx::query(
            "INSERT INTO person(id,name,email,role) VALUES ($1,'Synthetic Attorney',$2,'lawyer')",
        )
        .bind(attorney)
        .bind(format!("{attorney}@example.invalid"))
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person_firm_role(firm_id,person_id,membership) VALUES ($1,$2,'lawyer')",
        )
        .bind(firm)
        .bind(attorney)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person_project_role(project_id,person_id,participation,is_client_dri)
                    VALUES ($1,$2,'client',true),($1,$3,'lawyer',false)",
        )
        .bind(request.project)
        .bind(person)
        .bind(attorney)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO legal_plan(id,firm_id,name) VALUES ($1,$2,'ARAG')")
            .bind(plan)
            .bind(firm)
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE project SET client_dri_person_id=$2,legal_plan_id=$3 WHERE id=$1")
            .bind(request.project)
            .bind(person)
            .bind(plan)
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO legal_plan_claim(id,project_id,legal_plan_id,plan_case_number,state)
                    VALUES ($1,$2,$3,'SYNTHETIC','{}')",
        )
        .bind(request.claim)
        .bind(request.project)
        .bind(plan)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO legal_plan_claim_form(id,legal_plan_id,provider_version,sha256,blank_pdf,field_mapping,active)
                    VALUES ($1,$2,'sample',repeat('a',64),$3,'[]',true)")
            .bind(request.form).bind(plan).bind(b"%PDF".as_slice()).execute(db.pool()).await.unwrap();
    }
}
