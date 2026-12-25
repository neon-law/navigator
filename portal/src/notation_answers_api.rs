use std::collections::BTreeMap;

use super::{participates_as_firm, ApiError, ApiState, Json, LawyerSession, Path, Query, State};
use serde::{Deserialize, Serialize};
use store::notations::Notation;
use uuid::Uuid;
use workflows::notation_session::{
    localize_prompt_for_state, questionnaire_questions_for_review, NotationSessionError,
    QuestionDescriptor,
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
    let routes =
        questionnaire_questions_for_review(db, &state.storage, notation.id, &answers, &codes).await;
    let routes = published_routes(routes)?;
    if routes.is_none() {
        report.question_routes_unavailable.push(notation.id);
    }
    let route_questions: BTreeMap<_, _> = routes
        .into_iter()
        .flatten()
        .map(|question| (question.code, question.prompt))
        .collect();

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
    let unanswered: Vec<_> = route_questions
        .into_iter()
        .filter(|(code, _)| !rows.contains_key(code))
        .map(|(code, prompt)| {
            let row = Row {
                notation_id: notation.id,
                notation: template.title.clone(),
                prompt,
                question_code: code.clone(),
                answer: None,
                source: None,
                answered_at: None,
            };
            (code, row)
        })
        .collect();
    rows.extend(unanswered);
    report.rows.extend(rows.into_values());
    Ok(())
}

/// The questions a Template asks, or `None` when it has no questionnaire to
/// read and only its saved answers can be listed.
fn published_routes(
    routes: Result<Vec<QuestionDescriptor>, NotationSessionError>,
) -> Result<Option<Vec<QuestionDescriptor>>, ApiError> {
    use store::templates::TemplateBodyError::MissingBody;
    match routes {
        Ok(questions) => Ok(Some(questions)),
        Err(
            NotationSessionError::QuestionnaireAuthorityMissing
            | NotationSessionError::TemplateBody(MissingBody(_)),
        ) => Ok(None),
        Err(error) => Err(ApiError::Db(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a Template without a questionnaire is reported; any other failure fails the report.
    #[test]
    fn a_missing_questionnaire_is_not_confused_with_a_failed_read() {
        let missing = NotationSessionError::QuestionnaireAuthorityMissing;
        assert!(published_routes(Err(missing)).unwrap().is_none());
        let unread = NotationSessionError::QuestionnaireStorageRequired;
        assert!(matches!(
            published_routes(Err(unread)),
            Err(ApiError::Db(_))
        ));
        let empty = published_routes(Ok(Vec::new())).unwrap();
        assert!(empty.is_some_and(|questions| questions.is_empty()));
    }

    /// An answer saved without its state is listed under its Question's own
    /// code, and no failed read leaves an answer out of the report.
    #[tokio::test]
    async fn every_answer_is_listed_or_the_report_fails() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Answered matter",
                "answers-lawyer@example.test",
            )
            .await;
            let lawyer = session.person_id.unwrap();
            let notation =
                store::test_support::seed_project_notation(&db, project.id, lawyer, None).await;
            let question = store::questions::find_or_create(
                &db,
                &store::questions::NewQuestion::new("custom_text", "What terms apply?", "string"),
            )
            .await
            .unwrap();
            let answer = store::answers::NewAnswer::new(
                question.id,
                lawyer,
                store::answers::primitive("Synthetic terms"),
            );
            store::answers::record(&db, &answer.in_notation(notation, "custom_text__terms"))
                .await
                .unwrap();
            sqlx::query("UPDATE answer SET state_name=NULL")
                .execute(pg.pool())
                .await
                .unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let read = |state: ApiState| {
                list(
                    State(state),
                    LawyerSession(session.clone()),
                    Path(project.id),
                    Query(Selection { notation: None }),
                )
            };
            let report = read(state.clone()).await.unwrap().0;
            assert_eq!(report.rows.len(), 1);
            assert_eq!(report.rows[0].question_code, "custom_text");
            assert_eq!(report.rows[0].answer.as_deref(), Some("Synthetic terms"));

            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let read = read(state);
                Box::pin(async move { read.await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);

            // An answer to a Question that is gone fails the report instead of leaving it out.
            sqlx::raw_sql(
                "BEGIN; SET LOCAL session_replication_role=replica;
                 UPDATE answer SET question_id=gen_random_uuid(); COMMIT",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            assert!(matches!(read(state).await, Err(ApiError::Db(_))));
        })
        .await;
    }
}
