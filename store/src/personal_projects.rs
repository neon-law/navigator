//! A signed-in founder's Project and its individual Nevada LLC questionnaires.

use sqlx::Row as _;
use uuid::Uuid;

use crate::notations::{NewNotation, NotationError};
use crate::postgres::PostgresDb;

pub const FORMATION: &str = "nv__llc_formation";

#[must_use]
pub fn personal_code(owner: Uuid) -> String {
    format!("navigator-{owner}")
}

fn firm_credit_code(owner: Uuid, firm: Uuid) -> String {
    format!("navigator-{}-{}", owner.simple(), firm.simple())
}

const CREDIT_PROJECT: &str = "SELECT id FROM project
    WHERE self_serve AND status='open' AND client_dri_person_id=$1 AND firm_id=$2
      AND code IN ($3,$4)
    ORDER BY (code=$3) DESC LIMIT 1";

/// The owner's principal personal Project at this Firm, if one exists.
pub async fn credit_project(
    pg: &PostgresDb,
    owner: Uuid,
    firm: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    find_credit_project(pg.pool(), owner, firm).await
}

async fn find_credit_project<'a>(
    executor: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
    owner: Uuid,
    firm: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(CREDIT_PROJECT)
        .bind(owner)
        .bind(firm)
        .bind(personal_code(owner))
        .bind(firm_credit_code(owner, firm))
        .fetch_optional(executor)
        .await
}

async fn owner_lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: Uuid,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM person WHERE id=$1 AND role='client' AND is_admitted AND deactivated_at IS NULL FOR UPDATE")
        .bind(owner)
        .fetch_one(&mut **tx)
        .await
}

async fn project_entity(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner_name: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO entity (name,entity_type_id,jurisdiction_id)
         SELECT $1,t.id,j.id FROM entity_type t,jurisdiction j
         WHERE t.name='Human' AND j.code='US' RETURNING id",
    )
    .bind(owner_name)
    .fetch_one(&mut **tx)
    .await
}

/// Create the single personal Project for Workspace Credit at this Firm.
/// Concurrent top-ups use the same Project, with Nevada as its initial trust jurisdiction.
pub async fn ensure_credit_project(
    pg: &PostgresDb,
    owner: Uuid,
    firm: Uuid,
    brand: &str,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pg.pool().begin().await?;
    let owner_name = owner_lock(&mut tx, owner).await?;
    sqlx::query("SELECT firm_id FROM firm_brand WHERE brand_key=$1 AND firm_id=$2 FOR SHARE")
        .bind(brand)
        .bind(firm)
        .fetch_one(&mut *tx)
        .await?;
    let project = if let Some(project) = find_credit_project(&mut *tx, owner, firm).await? {
        project
    } else {
        crate::durable_object_handover::hold_creation_epoch(&mut tx).await?;
        let entity = project_entity(&mut tx, &owner_name).await?;
        let code = available_personal_code(&mut tx, owner, firm).await?;
        let label = personal_label(&mut tx, firm).await?;
        create_owned(&mut tx, &code, &label, owner, entity, firm, brand).await?
    };
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE project SET jurisdiction_id=COALESCE(jurisdiction_id,(SELECT id FROM jurisdiction WHERE code='NV'))
         WHERE id=$1 RETURNING jurisdiction_id",
    )
    .bind(project)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(project)
}

/// A Firm that wears the Signals Brand offers the personal Project under that name.
async fn personal_label(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    firm: Uuid,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM firm_brand WHERE firm_id=$1 AND brand_key='signals')
           THEN 'Signals' ELSE 'My Navigator Project' END",
    )
    .bind(firm)
    .fetch_one(&mut **tx)
    .await
}

async fn available_personal_code(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: Uuid,
    firm: Uuid,
) -> Result<String, sqlx::Error> {
    let code = personal_code(owner);
    let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM project WHERE code=$1)")
        .bind(&code)
        .fetch_one(&mut **tx)
        .await?;
    Ok(if taken {
        firm_credit_code(owner, firm)
    } else {
        code
    })
}

/// Personal Workspace Credit posts through the project ledger, which also
/// works before any engagement Notation exists.
pub(crate) async fn has_credit_jurisdiction(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM project p JOIN jurisdiction j ON j.id=jurisdiction_governing(p.jurisdiction_id)
         WHERE p.id=$1 AND p.self_serve AND j.jurisdiction_type='state'
           AND p.code IN ('navigator-' || p.client_dri_person_id::text,
             'navigator-' || replace(p.client_dri_person_id::text,'-','') || '-' || replace(p.firm_id::text,'-','')))",
    )
    .bind(project)
    .fetch_one(&mut **tx)
    .await
}

pub struct Formation {
    pub id: Uuid,
    pub project_code: String,
    pub label: String,
}

impl Formation {
    #[must_use]
    pub fn intake_path(&self) -> String {
        format!("/portal/projects/{}/intake/{}", self.project_code, self.id)
    }
}

pub enum Start {
    Intake(String),
    Choose,
}

/// For a personal Project, check the owner and serving Brand. Firm matters use ordinary participation.
pub async fn owner_access(
    project: Uuid,
    person: Uuid,
    brand: &str,
) -> anyhow::Result<Option<bool>> {
    let pg = crate::postgres::tenancy::db().await?;
    Ok(sqlx::query_scalar(
        "SELECT p.client_dri_person_id=$2 AND p.brand=$3 AND EXISTS(
           SELECT 1 FROM firm_brand b WHERE b.firm_id=p.firm_id AND b.brand_key=p.brand)
         FROM project p WHERE p.id=$1 AND p.self_serve",
    )
    .bind(project)
    .bind(person)
    .bind(brand)
    .fetch_optional(pg.pool())
    .await?)
}

/// Resolve an old intake bookmark only while its owner can access the transfer's current destination.
pub async fn moved_intake(
    source: Uuid,
    notation: Uuid,
    owner: Uuid,
    brand: &str,
) -> anyhow::Result<Option<String>> {
    let pg = crate::postgres::tenancy::db().await?;
    let code: Option<String> = sqlx::query_scalar(
        "SELECT p.code FROM notation_project_transfer m JOIN notation n ON n.id=m.notation_id
         JOIN project p ON p.id=n.project_id AND p.id=m.destination_project_id
         JOIN person_project_role r ON r.project_id=p.id AND r.person_id=m.person_id
         JOIN firm_brand b ON b.firm_id=p.firm_id AND b.brand_key=p.brand
         WHERE m.source_project_id=$1 AND m.notation_id=$2 AND m.person_id=$3
           AND n.person_id=$3 AND p.self_serve AND p.client_dri_person_id=$3 AND p.brand=$4
           AND r.participation='client' AND r.is_client_dri AND p.status='open'",
    )
    .bind(source)
    .bind(notation)
    .bind(owner)
    .bind(brand)
    .fetch_optional(pg.pool())
    .await?;
    Ok(code.map(|code| format!("/portal/projects/{code}/intake/{notation}")))
}

/// Find the founder's formations on the serving Brand, including the name saved in the questionnaire.
pub async fn formations(
    pg: &PostgresDb,
    person: Uuid,
    brand: &str,
) -> Result<Vec<Formation>, sqlx::Error> {
    list(pg.pool(), person, brand).await
}

async fn list<'a>(
    executor: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
    person: Uuid,
    brand: &str,
) -> Result<Vec<Formation>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT n.id,p.code,coalesce((
             SELECT nullif(btrim(a.value->>'name'),'') FROM answer a
             WHERE a.notation_id=n.id AND a.state_name='entity__company'
             ORDER BY a.updated_at DESC,a.id DESC LIMIT 1
         ), 'Formation started ' || to_char(n.inserted_at AT TIME ZONE 'UTC','YYYY-MM-DD') || ' · ' || right(n.id::text,8)) AS label
         FROM notation n JOIN template t ON t.id=n.template_id
         JOIN project p ON p.id=n.project_id JOIN firm_brand b ON b.firm_id=p.firm_id AND b.brand_key=p.brand
         JOIN person_project_role r ON r.project_id=p.id AND r.person_id=n.person_id
         WHERE n.person_id=$1 AND p.brand=$2 AND p.self_serve AND p.client_dri_person_id=$1
           AND r.participation='client' AND r.is_client_dri AND p.status='open' AND t.code=$3
         ORDER BY n.inserted_at DESC,n.id DESC",
    ).bind(person).bind(brand).bind(FORMATION).fetch_all(executor).await?;
    rows.iter()
        .map(|row| {
            Ok(Formation {
                id: row.try_get("id")?,
                project_code: row.try_get("code")?,
                label: row.try_get("label")?,
            })
        })
        .collect()
}

/// Open once under the owner's row lock. A second business requires a confirmation from the current chooser.
/// The Project, owner participation, template pins and first questionnaire commit together.
pub async fn start_formation(
    pg: &PostgresDb,
    owner: Uuid,
    brand: &str,
    template: Uuid,
    snapshot: serde_json::Value,
    seen: Option<Uuid>,
) -> Result<Start, NotationError> {
    let mut tx = pg.pool().begin().await?;
    let owner_name: String =
        sqlx::query_scalar("SELECT name FROM person WHERE id=$1 AND is_admitted FOR UPDATE")
            .bind(owner)
            .fetch_one(&mut *tx)
            .await?;
    let existing = list(&mut *tx, owner, brand).await?;
    if existing.first().map(|row| row.id) != seen {
        return Ok(match existing.as_slice() {
            [only] => Start::Intake(only.intake_path()),
            _ => Start::Choose,
        });
    }
    let firm: Uuid = sqlx::query_scalar(
        "SELECT b.firm_id FROM firm_brand b JOIN template t ON t.id=$2
         WHERE b.brand_key=$1 AND t.code=$3 AND t.project_id IS NULL AND (t.firm_id IS NULL OR t.firm_id=b.firm_id)
         FOR SHARE OF b,t",
    ).bind(brand).bind(template).bind(FORMATION).fetch_one(&mut *tx).await?;
    let existing = find_credit_project(&mut *tx, owner, firm).await?;
    let (project, code) = if let Some(existing) = existing {
        sqlx::query_as("SELECT id,code FROM project WHERE id=$1 AND brand=$2 FOR SHARE")
            .bind(existing)
            .bind(brand)
            .fetch_one(&mut *tx)
            .await?
    } else {
        crate::durable_object_handover::hold_creation_epoch(&mut tx).await?;
        let entity = project_entity(&mut tx, &owner_name).await?;
        let code = available_personal_code(&mut tx, owner, firm).await?;
        let label = personal_label(&mut tx, firm).await?;
        let project = create_owned(&mut tx, &code, &label, owner, entity, firm, brand).await?;
        (project, code)
    };
    let new =
        NewNotation::new(template, owner, project, "BEGIN").with_questionnaire_snapshot(snapshot);
    let notation = crate::postgres::notations::insert(&mut *tx, &new).await?;
    tx.commit().await?;
    Ok(Start::Intake(format!(
        "/portal/projects/{code}/intake/{}",
        notation.id
    )))
}

async fn create_owned(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    code: &str,
    label: &str,
    owner: Uuid,
    entity: Uuid,
    firm: Uuid,
    brand: &str,
) -> Result<Uuid, sqlx::Error> {
    let project: Uuid = sqlx::query_scalar(
        "INSERT INTO project (code,name,status,brand,entity_id,firm_id,client_dri_person_id,self_serve)
         VALUES ($1,$2,'open',$3,$4,$5,$6,true) RETURNING id"
    ).bind(code).bind(label).bind(brand).bind(entity).bind(firm).bind(owner).fetch_one(&mut **tx).await?;
    sqlx::query(
        "INSERT INTO person_project_role (project_id,person_id,participation,is_client_dri)
                 VALUES ($1,$2,'client',true)",
    )
    .bind(project)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    crate::project_slack_deliveries::initialize_fresh(tx, project).await?;
    Ok(project)
}

/// Put one working formation in its own owner-only Project. Its ID, questionnaire pins and answers follow it.
/// A retry returns the same destination. An ineligible or inaccessible formation returns no destination.
pub async fn separate_formation(
    pg: &PostgresDb,
    owner: Uuid,
    brand: &str,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let mut tx = pg.pool().begin().await?;
    sqlx::query("SELECT id FROM person WHERE id=$1 AND is_admitted FOR UPDATE")
        .bind(owner)
        .fetch_one(&mut *tx)
        .await?;
    let Some(formation) = list(&mut *tx, owner, brand)
        .await?
        .into_iter()
        .find(|f| f.id == id)
    else {
        return Ok(None);
    };
    let destination = format!("navigator-llc-{id}");
    if formation.project_code == destination {
        return Ok(Some(formation.intake_path()));
    }
    let source: Option<(Uuid,Uuid,Uuid)> = sqlx::query_as(
        "SELECT p.id,p.entity_id,p.firm_id FROM project p JOIN notation n ON n.project_id=p.id
         JOIN person_project_role r ON r.project_id=p.id AND r.person_id=n.person_id
         JOIN firm_brand b ON b.brand_key=p.brand AND b.firm_id=p.firm_id
         WHERE n.id=$1 AND n.state='BEGIN' AND n.person_id=$2 AND p.client_dri_person_id=$2
           AND r.is_client_dri AND r.participation='client' AND p.code=$3 AND p.self_serve AND p.status='open'
           AND p.brand=$4 AND n.package_id IS NULL
           AND p.code IN ('navigator-' || $2::uuid::text,
             'navigator-' || replace($2::uuid::text,'-','') || '-' || replace(p.firm_id::text,'-',''))
         FOR UPDATE OF n,p,r,b",
    ).bind(id).bind(owner).bind(&formation.project_code).bind(brand).fetch_optional(&mut *tx).await?;
    let Some((source, entity, firm)) = source else {
        return Ok(None);
    };
    let (document, signature): (bool, bool) =
        sqlx::query_as(crate::postgres::notations::DRAFT_FACTS_SQL)
            .bind(id)
            .bind(format!("notations/{id}/"))
            .fetch_one(&mut *tx)
            .await?;
    if document || signature {
        return Ok(None);
    }
    crate::durable_object_handover::hold_creation_epoch(&mut tx).await?;
    let project = create_owned(
        &mut tx,
        &destination,
        &formation.label,
        owner,
        entity,
        firm,
        brand,
    )
    .await?;
    sqlx::query("UPDATE notation SET project_id=$2,updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(project)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO notation_project_transfer (notation_id,source_project_id,destination_project_id,person_id)
                 VALUES ($1,$2,$3,$4)").bind(id).bind(source).bind(project).bind(owner).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(format!("/portal/projects/{destination}/intake/{id}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{seed_firm_with_new_brand, with_native_application_fixture};

    /// A formation leaves the shared personal Project once, and only while it is a plain draft.
    #[tokio::test]
    async fn only_a_working_formation_moves_to_its_own_project() {
        with_native_application_fixture(|db, pg| async move {
            let person = crate::persons::NewPerson::with_role(
                "Synthetic Founder",
                "founder@example.test",
                crate::persons::Role::Client,
            );
            let owner = crate::persons::create(&db, &person).await.unwrap().id;
            let brand = "synthetic-formation";
            seed_firm_with_new_brand(&db, brand).await;
            let template: Uuid = sqlx::query_scalar(
                "WITH kind AS (INSERT INTO entity_type (name) VALUES ('Human') ON CONFLICT DO NOTHING),
                      place AS (INSERT INTO jurisdiction (name,code,jurisdiction_type) VALUES ('United States','US','country'))
                 INSERT INTO template (id,code,title,respondent_type,is_current,inserted_at,updated_at)
                 VALUES (gen_random_uuid(),$1,'Synthetic Formation','person',true,now(),now()) RETURNING id",
            )
            .bind(FORMATION)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let started = start_formation(&pg, owner, brand, template, serde_json::json!({}), None);
            assert!(matches!(started.await.unwrap(), Start::Intake(_)));
            let id = formations(&pg, owner, brand).await.unwrap()[0].id;
            let separate = || separate_formation(&pg, owner, brand, id);
            let set_state = async |state: &str| {
                sqlx::query("UPDATE notation SET state=$2 WHERE id=$1")
                    .bind(id)
                    .bind(state)
                    .execute(pg.pool())
                    .await
                    .unwrap();
            };
            let unknown = separate_formation(&pg, owner, brand, Uuid::new_v4()).await;
            assert_eq!(unknown.unwrap(), None);
            set_state("END").await;
            assert_eq!(separate().await.unwrap(), None);
            set_state("BEGIN").await;

            let asset: Uuid = sqlx::query_scalar(
                "INSERT INTO asset (id,storage_key,filename,content_type,byte_size,sha256_hex,visibility)
                 VALUES (gen_random_uuid(),$1,'draft.pdf','application/pdf',1,repeat('a',64),'internal') RETURNING id",
            )
            .bind(format!("notations/{id}/draft.pdf"))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert_eq!(separate().await.unwrap(), None);
            sqlx::query("DELETE FROM asset WHERE id=$1")
                .bind(asset)
                .execute(pg.pool())
                .await
                .unwrap();

            let moved = separate().await.unwrap().unwrap();
            assert_eq!(moved, format!("/portal/projects/navigator-llc-{id}/intake/{id}"));
            assert_eq!(separate().await.unwrap(), Some(moved));
        })
        .await;
    }

    #[tokio::test]
    async fn workspace_credit_reuses_one_personal_project_per_firm_and_posts_to_trust() {
        with_native_application_fixture(|db, pg| async move {
            let owner = crate::persons::create(
                &db,
                &crate::persons::NewPerson::with_role(
                    "Synthetic chat owner",
                    "chat-owner@example.test",
                    crate::persons::Role::Client,
                ),
            )
            .await
            .unwrap();
            let (first, _) = seed_firm_with_new_brand(&db, "synthetic-credit-a").await;
            let (second, outsider) = seed_firm_with_new_brand(&db, "synthetic-credit-b").await;
            crate::entity_types::find_or_create(&db, "Human").await.unwrap();
            for (name, code, kind) in [
                ("United States", "US", "country"),
                ("Nevada", "NV", "state"),
            ] {
                crate::jurisdictions::create(
                    &db,
                    &crate::jurisdictions::NewJurisdiction::new(name, code, kind),
                )
                .await
                .unwrap();
            }

            let (a, replay) = tokio::join!(
                ensure_credit_project(&pg, owner.id, first, "synthetic-credit-a"),
                ensure_credit_project(&pg, owner.id, first, "synthetic-credit-a"),
            );
            let a = a.unwrap();
            assert_eq!(a, replay.unwrap());
            let b = ensure_credit_project(&pg, owner.id, second, "synthetic-credit-b")
                .await.unwrap();
            assert_ne!(a, b);

            for (firm, project, amount) in [(first, a, 10_000_000), (second, b, 15_000_000)] {
                assert_eq!(credit_project(&pg, owner.id, firm).await.unwrap(), Some(project));
                crate::workspace_credit::top_up(&db, &pg, firm, project, amount, "fixture-top-up")
                    .await.unwrap();
                let balance = crate::workspace_credit::balance(&pg, firm, project).await.unwrap();
                let trust = crate::workspace_credit::trust_position(&db, project).await.unwrap();
                assert_eq!(balance.settled_micros, amount);
                assert_eq!(trust.held_cents(), amount / 10_000);
            }
            let state: String = sqlx::query_scalar(
                "SELECT j.code FROM project p JOIN jurisdiction j ON j.id=p.jurisdiction_id WHERE p.id=$1",
            ).bind(a).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(state, "NV");
            let err = sqlx::query(
                "INSERT INTO person_project_role (project_id,person_id,participation) VALUES ($1,$2,'admin')",
            ).bind(a).bind(outsider).execute(pg.pool()).await.unwrap_err();
            assert!(err.to_string().contains("personal Project requires owner participation"));
        }).await;
    }
}
