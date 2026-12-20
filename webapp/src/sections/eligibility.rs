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
