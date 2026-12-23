//! Eligibility-checklist rows from a matter's Derived Conditions.
//!
//! Each Notation that declares `conditions:` contributes every operand
//! answer and the computed result. The condition itself is never treated
//! as an answer.

use std::collections::BTreeMap;

use super::SectionRow;

/// Rows for every Derived Condition on the matter's Notations.
#[cfg(feature = "server")]
pub async fn load(
    application_store: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    project_id: uuid::Uuid,
    lens: super::PageLens,
) -> Result<Vec<SectionRow>, String> {
    let notations = store::notations::list_by_project(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let template_ids: Vec<uuid::Uuid> = notations
        .iter()
        .map(|notation| notation.template_id)
        .collect();
    let templates = store::templates::find_by_ids(application_store, &template_ids)
        .await
        .map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    for notation in notations {
        let kind = templates
            .iter()
            .find(|template| template.id == notation.template_id)
            .and_then(|template| template.kind.as_deref());
        if lens != super::PageLens::Lawyer
            && !kind
                .and_then(rules::kind::Kind::parse)
                .is_none_or(rules::kind::Kind::is_client_visible)
        {
            continue;
        }
        let Ok(body) = store::notations::pinned_body(application_store, storage, &notation).await
        else {
            continue;
        };
        let Some(yaml) = rules::frontmatter::extract(&body) else {
            continue;
        };
        if rules::conditions::declared(yaml).is_empty() {
            continue;
        }
        let answers = answer_map(application_store, notation.id).await?;
        rows.extend(
            rules::conditions::checklist(yaml, &answers)
                .into_iter()
                .map(|row| SectionRow {
                    label: row.label,
                    detail: row.detail,
                    status: row.status,
                }),
        );
    }
    Ok(rows)
}

#[cfg(feature = "server")]
async fn answer_map(
    application_store: &store::application_store::ApplicationStore,
    notation_id: uuid::Uuid,
) -> Result<BTreeMap<String, String>, String> {
    let answers = store::answers::for_notation(application_store, notation_id)
        .await
        .map_err(|error| error.to_string())?;
    let ids: Vec<uuid::Uuid> = answers.iter().map(|answer| answer.question_id).collect();
    let codes: BTreeMap<uuid::Uuid, String> =
        store::questions::find_by_ids(application_store, &ids)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|question| (question.id, question.code))
            .collect();
    Ok(answers
        .into_iter()
        .filter_map(|answer| {
            let state = answer
                .state_name
                .or_else(|| codes.get(&answer.question_id).cloned())?;
            Some((state, store::answers::display_value(&answer.value)))
        })
        .collect())
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use std::sync::Arc;

    use super::super::PageLens;
    use super::load;

    async fn notation_with(
        db: &store::application_store::ApplicationStore,
        storage: &Arc<dyn cloud::StorageService>,
        project_id: uuid::Uuid,
        person: uuid::Uuid,
        code: &str,
        kind: Option<&str>,
        text: &str,
    ) -> uuid::Uuid {
        let asset_id = store::assets::ingest_content(db, storage, text.as_bytes(), "text/markdown")
            .await
            .unwrap();
        let template = store::templates::save_version(
            db,
            Some(project_id),
            code,
            store::templates::Version {
                title: format!("Synthetic {code}"),
                respondent_type: "person".into(),
                asset_id: Some(asset_id),
                form_code: None,
                kind: kind.map(Into::into),
                source_commit_sha: Some(store::test_support::SYNTHETIC_COMMIT_SHA.into()),
            },
        )
        .await
        .unwrap()
        .into_model()
        .id;
        store::notations::create(
            db,
            &store::notations::NewNotation::new(template, person, project_id, "BEGIN"),
        )
        .await
        .unwrap()
        .id
    }

    /// Conditions contribute their operands and result; a trial-prep Notation stays out of the client lens, and
    /// Notations without conditions or without a readable body contribute nothing.
    #[tokio::test]
    async fn rows_follow_declared_conditions_and_the_lens() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(store::test_support::MemoryStorage::default());
            let project = store::test_support::seed_project(&db, "Synthetic eligibility").await;
            let person = store::test_support::dri_person(&db).await;
            assert!(load(&db, &storage, project.id, PageLens::Client)
                .await
                .unwrap()
                .is_empty());

            let eligible = notation_with(
                &db,
                &storage,
                project.id,
                person,
                "synthetic-eligibility",
                None,
                "---\nconditions:\n  eligible:\n    all_of: [custom_yes_no__resident, custom_yes_no__adult]\n---\n\nBody.\n",
            )
            .await;
            for (code, kind, text) in [
                (
                    "synthetic-trial-prep",
                    Some("trial_prep"),
                    "---\nkind: trial_prep\nconditions:\n  ready: custom_yes_no__witness\n---\n\nCards.\n",
                ),
                (
                    "synthetic-plain",
                    None,
                    "---\ntitle: Plain\n---\n\nNo conditions.\n",
                ),
                ("synthetic-bare", None, "No frontmatter at all.\n"),
            ] {
                notation_with(&db, &storage, project.id, person, code, kind, text).await;
            }
            let unread = store::test_support::seed_unpinned_project_template(
                &db,
                project.id,
                "synthetic-unread",
                "Unread",
                "person",
                None,
            )
            .await;
            store::notations::create(
                &db,
                &store::notations::NewNotation::new(unread.id, person, project.id, "BEGIN"),
            )
            .await
            .unwrap();

            for (state, value, named) in [
                ("custom_yes_no__resident", "yes", true),
                ("custom_yes_no__adult", "yes", false),
            ] {
                let question = store::questions::find_or_create(
                    &db,
                    &store::questions::NewQuestion::new(state, "Synthetic", "yes_no"),
                )
                .await
                .unwrap();
                let mut answer = store::answers::NewAnswer::new(
                    question.id,
                    person,
                    store::answers::primitive(value),
                )
                .in_notation(eligible, state);
                if !named {
                    answer.state_name = None;
                }
                store::answers::record(&db, &answer).await.unwrap();
            }

            let client = load(&db, &storage, project.id, PageLens::Client)
                .await
                .unwrap();
            let labels: Vec<&str> = client.iter().map(|row| row.label.as_str()).collect();
            assert_eq!(
                labels,
                ["custom_yes_no__resident", "custom_yes_no__adult", "eligible"]
            );
            assert!(client.iter().all(|row| !row.detail.is_empty()), "{client:?}");

            let lawyer = load(&db, &storage, project.id, PageLens::Lawyer)
                .await
                .unwrap();
            assert!(lawyer.iter().any(|row| row.label == "ready"), "{lawyer:?}");
            assert!(lawyer
                .iter()
                .any(|row| row.label == "custom_yes_no__witness" && row.detail.is_empty()));

            // An unreadable record refuses the rows instead of reporting an unmet condition.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            for table in ["notation", "template", "answer", "question"] {
                store::test_support::hide_table(&pg, table).await;
                assert!(load(&db, &storage, project.id, PageLens::Client).await.is_err());
                store::test_support::restore_table(&pg, table).await;
            }
        })
        .await;
    }
}
