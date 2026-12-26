//! Read-only PostgreSQL loader for per-Project client email plans.
//!
//! Batch-loads client DRI recipients, client-visible documents and signed
//! letters, and active `do-not-email` Project Labels for an already-authorized
//! set of Projects. Leaves pure readiness evaluation to `model::mail_plan` and
//! HTTP authorization and Brand resolution to `portal::mail_plan_api`.

use std::collections::HashMap;

use sqlx::Row;
use uuid::Uuid;

pub use model::mail_plan::*;

use crate::documents::visibility;
use crate::onboarding::names_signed_letter;
use crate::postgres::PostgresDb;
use crate::project_labels;
use crate::projects::{project_client_dri, PersonProjectRole, Project};

/// Load read-only planning inputs for an already-authorized list of Projects.
///
/// `resolve_brand` maps `(brand, project_code)` to `(brand_cc, portal_link)`.
/// `client_page_available` starts `false`; the caller sets it after checking the client's access.
///
/// # Errors
/// Returns a database error if any read-only query fails.
pub async fn load_project_inputs(
    pg: &PostgresDb,
    projects: &[Project],
    resolve_brand: impl Fn(&str, &str) -> (Option<String>, Option<String>),
) -> Result<Vec<ProjectEmailPlanInput>, sqlx::Error> {
    if projects.is_empty() {
        return Ok(Vec::new());
    }
    let project_ids: Vec<Uuid> = projects.iter().map(|project| project.id).collect();
    let participations = load_participations(pg, &project_ids).await?;
    let mut dri_by_project: HashMap<Uuid, Uuid> = HashMap::new();
    let mut dri_person_ids = Vec::new();
    for project in projects {
        let rows = participations
            .get(&project.id)
            .map_or(&[][..], Vec::as_slice);
        if let Some(person_id) = project_client_dri(project.client_dri_person_id, rows) {
            dri_by_project.insert(project.id, person_id);
            dri_person_ids.push(person_id);
        }
    }
    let recipients = load_recipients(pg, &dri_person_ids).await?;
    let documents = load_visible_documents(pg, &project_ids).await?;
    let labels = project_labels::active_for_projects(pg, &project_ids)
        .await
        .map_err(|error| match error {
            project_labels::LabelError::Database(db) => db,
            other => sqlx::Error::Protocol(other.to_string()),
        })?;

    Ok(projects
        .iter()
        .map(|project| {
            let (brand_cc, portal_link) = resolve_brand(&project.brand, &project.code);
            let recipient = dri_by_project
                .get(&project.id)
                .and_then(|person_id| recipients.get(person_id))
                .cloned();
            let docs = documents.get(&project.id);
            let visible_documents = docs
                .map(|d| d.visible_documents.clone())
                .unwrap_or_default();
            let signed_letter_name = docs.and_then(|d| d.signed_letter_name.clone());
            let signed_letter_visible = signed_letter_name.is_some();
            let do_not_email = labels.get(&project.id).is_some_and(|assigned| {
                assigned.iter().any(|label| label.key == DO_NOT_EMAIL_LABEL)
            });
            ProjectEmailPlanInput {
                project_id: project.id,
                project_code: project.code.clone(),
                project_name: project.name.clone(),
                project_status: project.status.clone(),
                brand: project.brand.clone(),
                brand_cc,
                portal_link,
                closure_reason: project.closure_reason.clone(),
                recipient,
                client_page_available: false,
                signed_letter_visible,
                signed_letter_name,
                visible_documents,
                do_not_email,
            }
        })
        .collect())
}

async fn load_participations(
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PersonProjectRole>>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, project_id, person_id, participation, is_lawyer_dri, is_client_dri, role_label
         FROM person_project_role
         WHERE project_id = ANY($1)
         ORDER BY id",
    )
    .bind(project_ids)
    .fetch_all(pg.pool())
    .await?;
    let mut by_project: HashMap<Uuid, Vec<PersonProjectRole>> = HashMap::new();
    for row in rows {
        let project_id: Uuid = row.try_get("project_id")?;
        by_project
            .entry(project_id)
            .or_default()
            .push(PersonProjectRole {
                id: row.try_get("id")?,
                person_id: row.try_get("person_id")?,
                project_id,
                participation: row.try_get("participation")?,
                is_lawyer_dri: row.try_get("is_lawyer_dri")?,
                is_client_dri: row.try_get("is_client_dri")?,
                role_label: row.try_get("role_label")?,
                inserted_at: String::new(),
                updated_at: String::new(),
            });
    }
    Ok(by_project)
}

async fn load_recipients(
    pg: &PostgresDb,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, ClientEmailRecipient>, sqlx::Error> {
    if person_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query("SELECT id, name, email FROM person WHERE id = ANY($1)")
        .bind(person_ids)
        .fetch_all(pg.pool())
        .await?;
    let mut by_id = HashMap::new();
    for row in rows {
        let person_id: Uuid = row.try_get("id")?;
        by_id.insert(
            person_id,
            ClientEmailRecipient {
                person_id,
                name: row.try_get("name")?,
                email: row.try_get("email")?,
            },
        );
    }
    Ok(by_id)
}

#[derive(Default)]
struct ProjectVisibleDocs {
    visible_documents: Vec<String>,
    signed_letter_name: Option<String>,
}

async fn load_visible_documents(
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, ProjectVisibleDocs>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT a.project_id,
                coalesce(a.slug, a.filename, '') AS name,
                a.kind,
                a.content_type,
                a.signing IS NOT NULL AS has_signing
         FROM asset a
         WHERE a.project_id = ANY($1)
           AND a.deleted_at IS NULL
           AND a.published_at IS NOT NULL
           AND a.visibility = $2
           AND (
               a.slug IS NULL
               OR NOT EXISTS (
                   SELECT 1 FROM asset newer
                   WHERE newer.project_id = a.project_id
                     AND newer.slug = a.slug
                     AND newer.deleted_at IS NULL
                     AND newer.published_at IS NOT NULL
                     AND newer.visibility = $2
                     AND newer.id > a.id
               )
           )
         ORDER BY name, a.id",
    )
    .bind(project_ids)
    .bind(visibility::CLIENT)
    .fetch_all(pg.pool())
    .await?;

    let mut by_project: HashMap<Uuid, ProjectVisibleDocs> = HashMap::new();
    for row in rows {
        let project_id: Uuid = row.try_get("project_id")?;
        let name: String = row.try_get("name")?;
        if name.is_empty() {
            continue;
        }
        let kind: Option<String> = row.try_get("kind")?;
        let content_type: String = row.try_get("content_type")?;
        let has_signing: bool = row.try_get("has_signing")?;
        let entry = by_project.entry(project_id).or_default();
        entry.visible_documents.push(name.clone());
        let is_pdf =
            content_type == "application/pdf" || name.to_ascii_lowercase().ends_with(".pdf");
        if entry.signed_letter_name.is_none()
            && kind.as_deref() == Some("onboarding")
            && is_pdf
            && names_signed_letter(&name, has_signing)
        {
            entry.signed_letter_name = Some(name);
        }
    }
    Ok(by_project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::fixtures::{connect, fresh_schema};

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn load_project_inputs_reads_dri_visible_letters_and_do_not_email_label() {
        let (options, database) = fresh_schema().await;
        let pg = connect(&options, &database).await;

        let empty = load_project_inputs(&pg, &[], |_, code| (None, Some(code.into())))
            .await
            .unwrap();
        assert!(empty.is_empty());

        let firm_id: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (name, slug, status) VALUES ('Synthetic Firm', 'synthetic-firm', 'active') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO brand (name, brand_key, firm_id) VALUES ('Neon Law', 'neon', $1)")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO firm_brand (firm_id, brand_key) VALUES ($1, 'neon')")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        let client_entity: Uuid = sqlx::query_scalar(
            "WITH entity_type_row AS (
                INSERT INTO entity_type (name) VALUES ('Synthetic Type') RETURNING id
             ), jurisdiction_row AS (
                INSERT INTO jurisdiction (name, code) VALUES ('Synthetic Jurisdiction', 'SYN') RETURNING id
             )
             INSERT INTO entity (name, entity_type_id, jurisdiction_id)
             SELECT 'Synthetic Client', entity_type_row.id, jurisdiction_row.id
             FROM entity_type_row CROSS JOIN jurisdiction_row RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let client_id = Uuid::new_v4();
        let ready_id = Uuid::new_v4();
        let held_id = Uuid::new_v4();

        sqlx::query("INSERT INTO person (id, name, email, role) VALUES ($1, 'Ada Synthetic', 'ada@client.test', 'client')")
            .bind(client_id)
            .execute(pg.pool())
            .await
            .unwrap();
        for (id, code, name) in [
            (ready_id, "syn-ready", "Synthetic Ready"),
            (held_id, "syn-held", "Synthetic Held"),
        ] {
            sqlx::query("INSERT INTO project (id, code, name, status, brand, entity_id, firm_id) VALUES ($1, $2, $3, 'open', 'neon', $4, $5)")
                .bind(id)
                .bind(code)
                .bind(name)
                .bind(client_entity)
                .bind(firm_id)
                .execute(pg.pool())
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO person_project_role (project_id, person_id, participation, is_client_dri) VALUES ($1, $2, 'client', true)")
            .bind(ready_id)
            .bind(client_id)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO asset (storage_key, content_type, byte_size, sha256_hex, project_id, filename, kind, visibility, slug, published_at)
             VALUES
               ('k1', 'application/pdf', 10, 'sha1', $1, '2026.12.01_engagement-letter_signed.pdf', 'onboarding', 'client', '2026.12.01_engagement-letter_signed.pdf', '2026-12-01T00:00:00Z'),
               ('k2', 'application/pdf', 10, 'sha2', $2, '2026.12.01_engagement-letter_signed.pdf', 'onboarding', 'internal', '2026.12.01_engagement-letter_signed.pdf', '2026-12-01T00:00:00Z')",
        )
        .bind(ready_id)
        .bind(held_id)
        .execute(pg.pool())
        .await
        .unwrap();

        project_labels::create(&pg, firm_id, DO_NOT_EMAIL_LABEL, "Do Not Email", "Safety")
            .await
            .unwrap();
        project_labels::set_assigned(&pg, firm_id, held_id, &[DO_NOT_EMAIL_LABEL.into()], true)
            .await
            .unwrap();

        let ready = crate::postgres::projects::find_by_id_on(&pg, ready_id)
            .await
            .unwrap()
            .unwrap();
        let held = crate::postgres::projects::find_by_id_on(&pg, held_id)
            .await
            .unwrap()
            .unwrap();

        let mut inputs = load_project_inputs(&pg, &[ready, held], |_, code| {
            (
                Some("contact@neonlaw.com".into()),
                Some(format!("https://www.neonlaw.com/portal/projects/{code}")),
            )
        })
        .await
        .unwrap();
        for input in &mut inputs {
            input.client_page_available = true;
        }
        let plan = evaluate_plan("client-update", &inputs, true, &[], &[]);
        assert_eq!(plan.rows.len(), 2);
        assert_eq!(plan.rows[0].project_code, "syn-held");
        assert_eq!(
            plan.rows[0].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![
                    ClientEmailHoldReason::DoNotEmail,
                    ClientEmailHoldReason::NoClientDri,
                    ClientEmailHoldReason::NoSignedLetterVisible,
                ]
            }
        );
        assert_eq!(plan.rows[1].project_code, "syn-ready");
        assert_eq!(plan.rows[1].readiness, ClientEmailReadiness::Ready);
        assert!(plan.rows[1].facts.signed_letter_visible);
        assert_eq!(
            plan.rows[1].recipient.as_ref().map(|r| r.email.as_str()),
            Some("ada@client.test")
        );
    }
}
