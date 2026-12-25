//! The document index over `/app/api`: the read, the refresh request, and
//! search by meaning. Every read takes the caller's own lens on the matter, so
//! a client never receives an internal document, summary, or passage.
use super::{ApiError, ApiState, AuthedSession, LawyerSession};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::Deserialize;
use store::{
    access::ProjectLens,
    document_index::{self, Filter},
    postgres::PostgresDb,
};
use uuid::Uuid;
use workflows::document_models::DocumentModels;

/// A question is a sentence or two; this also bounds what one search embeds.
const MAX_QUESTION_CHARS: usize = 1_000;
const MAX_HITS: i64 = 25;

fn db(error: impl std::fmt::Display) -> ApiError {
    ApiError::Db(error.to_string())
}

fn refused(status: StatusCode, error: &str, reason: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error": error, "reason": reason})),
    )
        .into_response()
}

/// Whether the caller reads this matter as a client.
async fn reads_as_client(
    state: &ApiState,
    session: &crate::SessionData,
    project: Uuid,
) -> Result<bool, ApiError> {
    store::access::matter_lens(
        &state.application_store,
        session.person_id,
        session.role,
        project,
    )
    .await
    .map_err(ApiError::Db)?
    .map(|lens| matches!(lens, ProjectLens::Client))
    .ok_or(ApiError::NotFound)
}

/// `GET /app/api/projects/{id}/document-index`
pub(super) async fn list(
    State(state): State<ApiState>,
    authed: AuthedSession,
    Path(project): Path<Uuid>,
    Query(filter): Query<Filter>,
) -> Result<Response, ApiError> {
    let client = reads_as_client(&state, &authed.0, project).await?;
    let pg = PostgresDb::from_env().await.map_err(db)?;
    let documents = document_index::list(&pg, project, client, &filter)
        .await
        .map_err(db)?;
    Ok(Json(serde_json::json!({"documents": documents})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Refresh {
    #[serde(default)]
    all: bool,
    #[serde(default)]
    dry_run: bool,
}

/// `POST /app/api/projects/{id}/document-index/refresh`
pub(super) async fn refresh(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Json(command): Json<Refresh>,
) -> Result<Response, ApiError> {
    if reads_as_client(&state, &lawyer.0, project).await? {
        return Err(ApiError::NotFound);
    }
    let pg = PostgresDb::from_env().await.map_err(db)?;
    let documents = document_index::request_refresh(&pg, project, command.all, command.dry_run)
        .await
        .map_err(db)?;
    let status = if command.dry_run {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((
        status,
        Json(serde_json::json!({"dry_run": command.dry_run, "documents": documents})),
    )
        .into_response())
}

/// The question travels in the body: a query string reaches access logs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    question: String,
    /// Words to rank by as well, making the search hybrid.
    words: Option<String>,
    limit: Option<i64>,
}

/// `POST /app/api/projects/{id}/document-index/search`
pub(super) async fn search(
    State(state): State<ApiState>,
    authed: AuthedSession,
    Path(project): Path<Uuid>,
    models: Option<Extension<DocumentModels>>,
    Json(search): Json<Search>,
) -> Result<Response, ApiError> {
    let client = reads_as_client(&state, &authed.0, project).await?;
    let question = search.question.trim();
    let words = search
        .words
        .as_deref()
        .map(str::trim)
        .filter(|words| !words.is_empty());
    if question.is_empty()
        || [question, words.unwrap_or_default()]
            .iter()
            .any(|text| text.chars().count() > MAX_QUESTION_CHARS)
    {
        return Ok(refused(
            StatusCode::BAD_REQUEST,
            "invalid_question",
            "ask a question of 1 to 1,000 characters",
        ));
    }
    let pg = PostgresDb::from_env().await.map_err(db)?;
    let chosen = document_index::models(&pg, project).await.map_err(db)?;
    let Some(embedding) = chosen.embedding else {
        return Ok(refused(
            StatusCode::CONFLICT,
            "semantic_search_off",
            "this Project's Firm has chosen no embedding model; set the Firm assumptions \
             documents.model_location, documents.embedding_model, and documents.embedding_dimensions",
        ));
    };
    let models = match models {
        Some(Extension(models)) => Some(models),
        None => DocumentModels::from_env().map_err(db)?,
    };
    let Some(models) = models else {
        return Ok(refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "this deployment names no Google Cloud project for document models",
        ));
    };
    let vector = match models
        .embed(
            &chosen.location,
            &embedding,
            cloud::EmbeddingTask::Query,
            question,
        )
        .await
    {
        Ok(vector) => vector,
        Err(error) => {
            // The error is typed and carries no request text.
            tracing::warn!(event = "document_question_embedding_failed", error = %error);
            return Ok(refused(
                StatusCode::BAD_GATEWAY,
                "embedding_failed",
                "the Firm's embedding model did not answer; try again",
            ));
        }
    };
    let hits = document_index::search(
        &pg,
        project,
        client,
        &embedding,
        &vector,
        words,
        search.limit.unwrap_or(10).clamp(1, MAX_HITS),
    )
    .await
    .map_err(db)?;
    Ok(Json(serde_json::json!({"hits": hits})).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::firm_assumptions as keys;

    /// A client reads the index but never asks for a refresh, and a store that
    /// cannot answer is an error for every door.
    #[tokio::test]
    async fn a_client_cannot_refresh_and_a_lost_store_is_an_error() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Indexed matter",
                "index-lawyer@example.test",
            )
            .await;
            let new = store::persons::NewPerson::new("Sample Client", "index-client@example.test");
            let person = store::persons::create(&db, &new).await.unwrap().id;
            store::projects::add_participation(&db, project.id, person, "client")
                .await
                .unwrap();
            let mut client =
                crate::SessionData::fresh("synthetic-client", store::persons::Role::Client);
            client.person_id = Some(person);
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let ask_with = |session: &crate::SessionData, dry_run: bool| {
                let command = Refresh { all: true, dry_run };
                refresh(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path(project.id),
                    Json(command),
                )
            };
            let ask = |session| ask_with(session, true);
            let read = |session: &crate::SessionData| {
                list(
                    State(state.clone()),
                    AuthedSession(session.clone()),
                    Path(project.id),
                    Query(Filter::default()),
                )
            };
            assert!(matches!(ask(&client).await, Err(ApiError::NotFound)));
            assert_eq!(ask(&session).await.unwrap().status(), StatusCode::OK);
            let requested = ask_with(&session, false).await.unwrap();
            assert_eq!(requested.status(), StatusCode::ACCEPTED);
            assert_eq!(read(&client).await.unwrap().status(), StatusCode::OK);
            store::test_support::hide_table(&pg, "document_index").await;
            let (unasked, unread) = (ask(&session).await, read(&client).await);
            store::test_support::restore_table(&pg, "document_index").await;
            assert!(matches!(unasked, Err(ApiError::Db(_))));
            assert!(matches!(unread, Err(ApiError::Db(_))));

            // A Firm that chose a model still needs a deployment that can reach it.
            let firm: Uuid = sqlx::query_scalar(
                "UPDATE project SET firm_id=(SELECT firm_id FROM firm_brand WHERE brand_key=brand)
                 WHERE id=$1 RETURNING firm_id",
            )
            .bind(project.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            for (key, value) in [
                (keys::DOCUMENT_MODEL_LOCATION, serde_json::json!("us")),
                (keys::DOCUMENT_EMBEDDING_MODEL, serde_json::json!("embed-test")),
                (keys::DOCUMENT_EMBEDDING_DIMENSIONS, serde_json::json!(2)),
            ] {
                sqlx::query(
                    "INSERT INTO firm_assumption(id,firm_id,key,value,version,set_by) VALUES ($1,$2,$3,$4,1,$5)",
                )
                .bind(Uuid::now_v7())
                .bind(firm)
                .bind(key)
                .bind(value)
                .bind(session.person_id)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            // Nextest runs each test in its own process.
            std::env::remove_var(workflows::email_summary_config::GCP_PROJECT_ENV);
            let question = Search {
                question: "When is the hearing?".into(),
                words: None,
                limit: None,
            };
            let answer = search(
                State(state.clone()),
                AuthedSession(session.clone()),
                Path(project.id),
                None,
                Json(question),
            )
            .await
            .unwrap();
            assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
            let body = axum::body::to_bytes(answer.into_body(), 4096).await.unwrap();
            assert!(String::from_utf8_lossy(&body).contains("models_unavailable"));
        })
        .await;
    }
}
