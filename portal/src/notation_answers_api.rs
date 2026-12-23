use std::collections::BTreeMap;

use super::{participates_as_firm, ApiError, ApiState, Json, LawyerSession, Path, Query, State};
use serde::{Deserialize, Serialize};
use store::notations::Notation;
use uuid::Uuid;
use workflows::notation_session::{
    localize_prompt_for_state, questionnaire_questions_for_review, NotationSessionError,
};

#[derive(Deserialize)]
pub(super) struct Selection {
    notation: Option<Uuid>,
}

#[derive(Serialize)]
struct Row {
    notation_id: Uuid,
    notation: String,
    question_code: String,
    prompt: String,
    answer: Option<String>,
    source: Option<String>,
    answered_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    rows: Vec<Row>,
    question_routes_unavailable: Vec<Uuid>,
}

/// Project-scoped work product. The caller needs a firm-side Project participation row.
pub(super) async fn list(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Query(selection): Query<Selection>,
) -> Result<Json<Report>, ApiError> {
    if !participates_as_firm(&state, &lawyer, project).await {
        return Err(ApiError::NotFound);
    }
    let db = &state.application_store;
    let notations = if let Some(id) = selection.notation {
        vec![store::notations::find_by_id(db, id)
            .await?
            .filter(|notation| notation.project_id == project)
            .ok_or(ApiError::NotFound)?]
    } else {
        store::notations::list_by_project(db, project).await?
    };
    let mut report = Report::default();
    for notation in notations {
        append_notation_answers(&state, &notation, &mut report).await?;
    }
    Ok(Json(report))
}

async fn append_notation_answers(
    state: &ApiState,
    notation: &Notation,
    report: &mut Report,
) -> Result<(), ApiError> {
    let db = &state.application_store;
    let db_error = |error: &dyn std::fmt::Display| ApiError::Db(error.to_string());
    let template = store::templates::find_by_id(db, notation.template_id)
        .await
        .map_err(|error| db_error(&error))?
        .ok_or(ApiError::NotFound)?;
    let answers = store::answers::for_notation(db, notation.id)
        .await
        .map_err(|error| db_error(&error))?;
    let answered_ids: Vec<_> = answers.iter().map(|answer| answer.question_id).collect();
    let answered_questions: BTreeMap<_, _> = store::questions::find_by_ids(db, &answered_ids)
        .await
        .map_err(|error| db_error(&error))?
        .into_iter()
        .map(|question| (question.id, question))
        .collect();
    let codes = answered_questions
        .iter()
        .map(|(id, question)| (*id, question.code.clone()))
        .collect();
    let route_questions: BTreeMap<_, _> =
        match questionnaire_questions_for_review(db, &state.storage, notation.id, &answers, &codes)
            .await
        {
            Ok(questions) => questions
                .into_iter()
                .map(|question| (question.code, question.prompt))
                .collect(),
            Err(
                NotationSessionError::QuestionnaireAuthorityMissing
                | NotationSessionError::TemplateBody(
                    store::templates::TemplateBodyError::MissingBody(_),
                ),
            ) => {
                report.question_routes_unavailable.push(notation.id);
                BTreeMap::new()
            }
            Err(error) => return Err(db_error(&error)),
        };

    // The transcript is oldest first. Later edits replace the display row for that question.
    let mut rows = BTreeMap::new();
    for answer in answers {
        let question = answered_questions
            .get(&answer.question_id)
            .ok_or_else(|| ApiError::Db("Notation Answer has no Question".to_string()))?;
        let code = answer.state_name.unwrap_or_else(|| question.code.clone());
        rows.insert(
            code.clone(),
            Row {
                notation_id: notation.id,
                notation: template.title.clone(),
                prompt: route_questions
                    .get(&code)
                    .cloned()
                    .unwrap_or_else(|| localize_prompt_for_state(&question.prompt, &code)),
                question_code: code,
                answer: Some(store::answers::display_value(&answer.value)),
                source: Some(answer.source),
                answered_at: Some(answer.inserted_at),
            },
        );
    }
    for (code, prompt) in route_questions {
        rows.entry(code.clone()).or_insert_with(|| Row {
            notation_id: notation.id,
            notation: template.title.clone(),
            prompt,
            question_code: code,
            answer: None,
            source: None,
            answered_at: None,
        });
    }
    report.rows.extend(rows.into_values());
    Ok(())
}
