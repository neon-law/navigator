//! Archive Receipt doors: request a paired Iceberg capture around a fleet rollout, and read its receipt.
//!
//! Admin tier. The deployment names its own environment; the caller never does. A request records durable intent
//! and returns `202`; the archive worker captures, verifies, and records the receipt. Repeating a request under the
//! same rollout ID and phase returns the same attempt. Receipts carry aggregates and identities only.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::archive_receipts::{self as receipts, Phase, ReceiptError};

use crate::api::{AdminSession, ApiError, ApiState};

/// Body of `POST /app/api/archive-receipts`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestReceipt {
    release: String,
    rollout_id: String,
    phase: Phase,
}

fn answer(status: StatusCode, code: &'static str) -> Response {
    (status, Json(serde_json::json!({ "error": code }))).into_response()
}

/// `staging` exactly when this deployment runs with `NAVIGATOR_STAGING=true`.
fn environment() -> Option<&'static str> {
    match store::config::staging_from(|key| std::env::var(key).ok()) {
        Ok(true) => Some("staging"),
        Ok(false) => Some("production"),
        Err(_) => None,
    }
}

/// `POST /app/api/archive-receipts`
pub(crate) async fn request(
    State(_state): State<ApiState>,
    admin: AdminSession,
    Json(input): Json<RequestReceipt>,
) -> Result<Response, ApiError> {
    let person = admin.0.person_id.ok_or(ApiError::Forbidden)?;
    let Some(environment) = environment() else {
        return Ok(answer(
            StatusCode::SERVICE_UNAVAILABLE,
            "deployment_environment_unknown",
        ));
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return Ok(answer(
            StatusCode::SERVICE_UNAVAILABLE,
            "archive_receipt_store_unavailable",
        ));
    };
    match receipts::request(
        &pg,
        environment,
        &input.release,
        &input.rollout_id,
        input.phase,
        person,
        chrono::Utc::now(),
    )
    .await
    {
        Ok(receipt) => Ok((StatusCode::ACCEPTED, Json(receipt)).into_response()),
        Err(
            ReceiptError::InvalidRolloutId
            | ReceiptError::InvalidRelease
            | ReceiptError::ReservedSchedule,
        ) => Ok(answer(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_archive_receipt_request",
        )),
        Err(ReceiptError::ReleaseConflict(_)) => {
            Ok(answer(StatusCode::CONFLICT, "rollout_release_conflict"))
        }
        Err(error) => {
            tracing::error!(%error, "archive receipt request failed");
            Ok(answer(
                StatusCode::SERVICE_UNAVAILABLE,
                "archive_receipt_store_unavailable",
            ))
        }
    }
}

/// `GET /app/api/archive-receipts/{rollout_id}/{phase}`: the latest attempt.
pub(crate) async fn read(
    State(_state): State<ApiState>,
    _admin: AdminSession,
    Path((rollout_id, phase)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let phase = Phase::parse(&phase).ok_or(ApiError::NotFound)?;
    if !receipts::valid_rollout_id(&rollout_id) {
        return Err(ApiError::NotFound);
    }
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return Ok(answer(
            StatusCode::SERVICE_UNAVAILABLE,
            "archive_receipt_store_unavailable",
        ));
    };
    match receipts::latest(&pg, &rollout_id, phase).await {
        Ok(Some(receipt)) => Ok(Json(receipt).into_response()),
        Ok(None) => Err(ApiError::NotFound),
        Err(error) => {
            tracing::error!(%error, "archive receipt read failed");
            Ok(answer(
                StatusCode::SERVICE_UNAVAILABLE,
                "archive_receipt_store_unavailable",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(person: Option<uuid::Uuid>) -> AdminSession {
        let mut session =
            crate::session::SessionData::fresh("synthetic-admin", store::persons::Role::Admin);
        session.person_id = person;
        AdminSession(session)
    }

    /// The doors refuse a Person-less admin, an unknown phase or rollout ID, and a malformed request.
    #[tokio::test]
    async fn the_doors_refuse_what_they_cannot_record_or_find() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let state = crate::expense_forms::tests::api_state(db).await;
            let body = |release: &str| {
                Json(RequestReceipt {
                    release: release.into(),
                    rollout_id: "synthetic-rollout".into(),
                    phase: Phase::Pre,
                })
            };
            assert!(matches!(
                request(State(state.clone()), admin(None), body("26.12.20")).await,
                Err(ApiError::Forbidden)
            ));
            let malformed = request(
                State(state.clone()),
                admin(Some(uuid::Uuid::now_v7())),
                body("not a release"),
            )
            .await
            .unwrap();
            assert!(
                matches!(
                    malformed.status(),
                    StatusCode::UNPROCESSABLE_ENTITY | StatusCode::SERVICE_UNAVAILABLE
                ),
                "{}",
                malformed.status()
            );
            for (rollout, phase) in [("synthetic-rollout", "during"), ("x", "pre")] {
                assert!(matches!(
                    read(
                        State(state.clone()),
                        admin(None),
                        Path((rollout.into(), phase.into()))
                    )
                    .await,
                    Err(ApiError::NotFound)
                ));
            }
            let requester = store::persons::create(
                &state.application_store,
                &store::persons::NewPerson::with_role(
                    "Archive Admin",
                    "archive-admin@example.test",
                    store::persons::Role::Admin,
                ),
            )
            .await
            .unwrap();
            let accepted = request(
                State(state.clone()),
                admin(Some(requester.id)),
                body("26.12.20"),
            )
            .await
            .unwrap();
            assert_eq!(accepted.status(), StatusCode::ACCEPTED);
            let conflict = request(
                State(state.clone()),
                admin(Some(requester.id)),
                body("26.12.21"),
            )
            .await
            .unwrap();
            assert_eq!(conflict.status(), StatusCode::CONFLICT);
            let recorded = read(
                State(state.clone()),
                admin(None),
                Path(("synthetic-rollout".into(), "pre".into())),
            )
            .await
            .unwrap();
            assert_eq!(recorded.status(), StatusCode::OK);
            match read(
                State(state),
                admin(None),
                Path(("synthetic-unknown-rollout".into(), "post".into())),
            )
            .await
            {
                Err(ApiError::NotFound) => {}
                Ok(response) => assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE),
                Err(other) => panic!("unexpected refusal: {other:?}"),
            }
        })
        .await;
    }

    async fn error_code(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        (
            status,
            value["error"].as_str().unwrap_or_default().to_owned(),
        )
    }

    /// An unreadable deployment environment refuses before any store read, and
    /// a deployment without a reachable receipt store answers 503 on both doors.
    /// Nextest runs each test in its own process, so the environment is this
    /// test's alone; a spawned task does not inherit the fixture's pool.
    #[tokio::test]
    async fn the_doors_answer_503_without_an_environment_or_a_store() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let state = crate::expense_forms::tests::api_state(db).await;
            let person = Some(uuid::Uuid::now_v7());
            let body = || {
                Json(RequestReceipt {
                    release: "26.12.20".into(),
                    rollout_id: "synthetic-rollout".into(),
                    phase: Phase::Post,
                })
            };
            std::env::set_var(store::config::NAVIGATOR_STAGING, "sometimes");
            let unknown = request(State(state.clone()), admin(person), body())
                .await
                .unwrap();
            assert_eq!(
                error_code(unknown).await,
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "deployment_environment_unknown".to_owned()
                )
            );

            std::env::set_var(store::config::NAVIGATOR_STAGING, "true");
            std::env::remove_var("NAVIGATOR_POSTGRES_HOST");
            let detached = state.clone();
            let (requested, read_back) = tokio::spawn(async move {
                let requested = request(State(detached.clone()), admin(person), body())
                    .await
                    .unwrap();
                let read_back = read(
                    State(detached),
                    admin(person),
                    Path(("synthetic-rollout".into(), "post".into())),
                )
                .await
                .unwrap();
                (requested, read_back)
            })
            .await
            .unwrap();
            for response in [requested, read_back] {
                assert_eq!(
                    error_code(response).await,
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "archive_receipt_store_unavailable".to_owned()
                    )
                );
            }
        })
        .await;
    }

    /// A receipt table that cannot answer is a retry with its own code.
    #[tokio::test]
    async fn an_unreadable_receipt_table_answers_503() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let archivist = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Archive Admin",
                    "archive-hidden@example.test",
                    store::persons::Role::Admin,
                ),
            )
            .await
            .unwrap();
            let state = crate::expense_forms::tests::api_state(db).await;
            std::env::set_var(store::config::NAVIGATOR_STAGING, "true");
            store::test_support::hide_table(&pg, "archive_receipt").await;
            let requested = request(
                State(state.clone()),
                admin(Some(archivist.id)),
                Json(RequestReceipt {
                    release: "26.12.20".into(),
                    rollout_id: "synthetic-rollout".into(),
                    phase: Phase::Post,
                }),
            )
            .await
            .unwrap();
            let read_back = read(
                State(state),
                admin(None),
                Path(("synthetic-rollout".into(), "post".into())),
            )
            .await
            .unwrap();
            store::test_support::restore_table(&pg, "archive_receipt").await;
            for response in [requested, read_back] {
                assert_eq!(
                    error_code(response).await,
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "archive_receipt_store_unavailable".to_owned()
                    )
                );
            }
        })
        .await;
    }
}
