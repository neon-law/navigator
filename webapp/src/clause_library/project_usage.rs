//! Project-scoped provenance for the exact Template version a Notation opened from.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{ProjectClausePin, ProjectClauseUsage, ProjectClauseVersion};
use store::application_store::ApplicationStore;
use store::templates::Template;
use uuid::Uuid;

struct ReadTemplate {
    template: Template,
    sources: Vec<String>,
    digest: String,
}

/// Read usage through the firm-side participation ledger, including for Admin and Owner.
pub async fn read(
    db: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    person_id: Option<Uuid>,
    role: store::persons::Role,
    code: &str,
) -> Result<ProjectClauseUsage, String> {
    let projects = store::access::visible_projects_as_lawyer(db, person_id, role)
        .await?
        .into_iter()
        .map(|project| (project.id, project))
        .collect::<BTreeMap<_, _>>();
    if projects.is_empty() {
        return Ok(ProjectClauseUsage::default());
    }
    let ids: Vec<_> = projects.keys().copied().collect();
    let notations = store::notations::list_by_projects(db, &ids)
        .await
        .map_err(|error| error.to_string())?;
    let (verified, unreadable_templates) = verified_templates(db, storage, &ids).await?;

    let mut versions = BTreeMap::<i32, ProjectClauseVersion>::new();
    let mut arbitration_only = Vec::new();
    for read in verified.values() {
        let Some(project) = read.template.project_id.and_then(|id| projects.get(&id)) else {
            continue;
        };
        for version in pinned_versions(&read.sources, code) {
            versions
                .entry(version)
                .or_default()
                .templates
                .push(ProjectClausePin {
                    project: project.code.clone(),
                    title: read.template.title.clone(),
                    template: read.template.code.clone(),
                    notation: None,
                });
        }
    }
    for notation in notations {
        let (Some(read), Some(project)) = (
            verified.get(&notation.template_id),
            projects.get(&notation.project_id),
        ) else {
            continue;
        };
        if read.template.project_id.is_some_and(|id| id != project.id)
            || read
                .template
                .firm_id
                .is_some_and(|firm_id| project.firm_id != Some(firm_id))
            || notation
                .template_body_sha256
                .as_ref()
                .is_some_and(|digest| digest != &read.digest)
        {
            continue;
        }
        let pin = ProjectClausePin {
            project: project.code.clone(),
            title: read.template.title.clone(),
            template: read.template.code.clone(),
            notation: Some(notation.id.to_string()),
        };
        if project.status == "open"
            && read.template.kind.as_deref() == Some("onboarding")
            && read.sources.iter().all(|reference| {
                reference.split_once('@').is_some_and(|(clause, _)| {
                    matches!(
                        clause,
                        rules::clauses::ENGAGEMENT_ARBITRATION | "nevada_engagement_arbitration"
                    )
                })
            })
        {
            arbitration_only.push(pin.clone());
        }
        for version in pinned_versions(&read.sources, code) {
            versions
                .entry(version)
                .or_default()
                .notations
                .push(pin.clone());
        }
    }
    for version in versions.values_mut() {
        version.templates.sort();
        version.notations.sort();
    }
    arbitration_only.sort();
    Ok(ProjectClauseUsage {
        versions,
        arbitration_only,
        unreadable_templates,
    })
}

async fn verified_templates(
    db: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project_ids: &[Uuid],
) -> Result<(BTreeMap<Uuid, ReadTemplate>, usize), String> {
    let templates = store::templates::list_project_usage(db, project_ids)
        .await
        .map_err(|error| error.to_string())?;
    let mut verified = BTreeMap::new();
    let mut unreadable_templates = 0;
    for template in templates {
        let Ok(body) = store::templates::body(db, storage, &template).await else {
            unreadable_templates += 1;
            continue;
        };
        let mut sources = rules::clauses::pinned_sources(&body);
        if sources.is_empty() && template.project_id.is_none() && template.firm_id.is_none() {
            sources = store::seed::seeded_clause_sources(&template.code, &body).unwrap_or_default();
        }
        verified.insert(
            template.id,
            ReadTemplate {
                template,
                sources,
                digest: store::assets::sha256_hex(body.as_bytes()),
            },
        );
    }

    Ok((verified, unreadable_templates))
}

fn pinned_versions<'a>(sources: &'a [String], code: &'a str) -> impl Iterator<Item = i32> + 'a {
    sources.iter().filter_map(move |reference| {
        let (clause, version) = reference.split_once('@')?;
        (clause == code).then(|| version.parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::test_support::{
        hide_table, restore_table, seed_firm_with_new_brand, seed_project_on_firm,
        seed_unpinned_project_template,
    };

    /// A Template whose body cannot be read is counted, not silently dropped, and an unreadable ledger is an error
    /// rather than an empty list.
    #[tokio::test]
    async fn an_unreadable_template_is_counted_and_an_unreadable_ledger_is_an_error() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "clause-usage").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Clause matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            seed_unpinned_project_template(
                &db,
                matter.id,
                "sample-letter",
                "Letter",
                "person",
                None,
            )
            .await;
            let unread = store::templates::list_for_project(&db, matter.id)
                .await
                .unwrap()
                .remove(0);
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(store::test_support::MemoryStorage::default());
            let usage = || {
                read(
                    &db,
                    &storage,
                    Some(lawyer),
                    store::persons::Role::Admin,
                    "governing_law",
                )
            };
            let read = usage().await.unwrap();
            assert_eq!(read.unreadable_templates, 1);
            assert!(read.versions.is_empty());

            // A run counts only when its Template reads, belongs to the matter's own Firm, and still has the text the
            // run opened from.
            let (other, _) = seed_firm_with_new_brand(&db, "clause-usage-other").await;
            let text = "---\ntitle: Letter\nclause_sources:\n  scope:\n    source: governing_law@2\n---\n\nText.\n";
            let asset_id =
                store::assets::ingest_content(&db, &storage, text.as_bytes(), "text/markdown")
                    .await
                    .unwrap();
            let mut runs = vec![unread.id];
            for (code, firm_id) in [
                ("synthetic-shared", None),
                ("synthetic-firm", Some(firm)),
                ("synthetic-other", Some(other)),
                ("synthetic-changed", Some(firm)),
            ] {
                let row = seed_unpinned_project_template(&db, matter.id, code, code, "person", None);
                let id = row.await.id;
                sqlx::query(
                    "UPDATE template SET project_id = NULL, firm_id = $2, asset_id = $3 WHERE id = $1",
                )
                .bind(id)
                .bind(firm_id)
                .bind(asset_id)
                .execute(pg.pool())
                .await
                .unwrap();
                runs.push(id);
            }
            for template in &runs {
                let run =
                    store::notations::NewNotation::new(*template, lawyer, matter.id, "BEGIN");
                store::notations::create(&db, &run).await.unwrap();
            }
            sqlx::query("UPDATE notation SET template_body_sha256 = $2 WHERE template_id = $1")
                .bind(runs[4])
                .bind("0".repeat(64))
                .execute(pg.pool())
                .await
                .unwrap();
            let read = usage().await.unwrap();
            let pins: Vec<_> = read.versions[&2]
                .notations
                .iter()
                .map(|pin| pin.template.as_str())
                .collect();
            assert_eq!(pins, ["synthetic-firm", "synthetic-shared"]);
            // A shared Template that pins no clause and matches no seeded text adds nothing.
            let plain = store::assets::ingest_content(&db, &storage, b"Text.\n", "text/markdown")
                .await
                .unwrap();
            sqlx::query("UPDATE template SET asset_id = $2 WHERE id = $1")
                .bind(runs[1])
                .bind(plain)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(usage().await.unwrap().versions[&2].notations.len(), 1);
            assert!(read.versions[&2].templates.is_empty());
            for table in ["notation", "template"] {
                hide_table(&pg, table).await;
                assert!(usage().await.is_err());
                restore_table(&pg, table).await;
            }
        })
        .await;
    }

    /// A matter's own Template counts by itself, an open matter's retainer that pins only an arbitration clause is
    /// listed apart, and a reader with no matter sees nothing.
    #[tokio::test]
    async fn a_matters_own_template_counts_and_an_arbitration_only_retainer_is_listed_apart() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "clause-owned").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Owned clause matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(store::test_support::MemoryStorage::default());
            for (code, kind, source) in [
                ("synthetic-letter", None, "governing_law@2"),
                (
                    "synthetic-retainer",
                    Some("onboarding"),
                    "engagement_arbitration@1",
                ),
            ] {
                let text = format!(
                    "---\ntitle: Letter\nclause_sources:\n  scope:\n    source: {source}\n---\n\nText.\n"
                );
                let asset =
                    store::assets::ingest_content(&db, &storage, text.as_bytes(), "text/markdown")
                        .await
                        .unwrap();
                let template =
                    seed_unpinned_project_template(&db, matter.id, code, code, "person", kind)
                        .await
                        .id;
                sqlx::query("UPDATE template SET asset_id = $2 WHERE id = $1")
                    .bind(template)
                    .bind(asset)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                let run = store::notations::NewNotation::new(template, lawyer, matter.id, "BEGIN");
                store::notations::create(&db, &run).await.unwrap();
            }
            let stranger = store::test_support::dri_person(&db).await;
            let usage = |person, role| read(&db, &storage, Some(person), role, "governing_law");
            let owned = usage(lawyer, store::persons::Role::Admin).await.unwrap();
            assert_eq!(owned.versions[&2].templates[0].template, "synthetic-letter");
            assert_eq!(owned.versions[&2].notations.len(), 1);
            assert_eq!(owned.arbitration_only[0].template, "synthetic-retainer");
            let none = usage(stranger, store::persons::Role::Lawyer).await;
            assert_eq!(none.unwrap(), ProjectClauseUsage::default());
        })
        .await;
    }
}
