//! Durable, lawyer-initiated delivery of an existing Stripe invoice.

use std::{sync::Arc, time::Duration};

use axum::{
    body,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use uuid::Uuid;

use super::{dispatch_to_stripe, publish_dispatch, refusal, stripe_invoice, InvoiceError};

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) struct Request {
    project: Uuid,
    invoice: Uuid,
    approved_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, Serialize, thiserror::Error)]
#[error("invoice dispatch failed (HTTP {status})")]
pub(crate) struct Failure {
    status: u16,
    message: String,
}

const UNWRITTEN: &str = "the invoice could not be written right now";

impl Failure {
    async fn from_invoice(error: InvoiceError, project: Uuid) -> Self {
        let response = refusal(&error, "send_invoice", project);
        let status = response.status().as_u16();
        let answer = body::to_bytes(response.into_body(), 4096).await;
        let message = serde_json::from_slice::<serde_json::Value>(&answer.unwrap_or_default())
            .ok()
            .and_then(|value| value["error"].as_str().map(str::to_owned))
            .unwrap_or(UNWRITTEN.into());
        Self { status, message }
    }

    fn database_unavailable() -> dbos::Error<Self> {
        dbos::Error::Application(Self {
            status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            message: UNWRITTEN.into(),
        })
    }

    fn response(self) -> Response {
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

pub(crate) type Workflow = dbos::WorkflowRef<Request, (), Failure>;

fn retries() -> dbos::StepOptions<Failure> {
    dbos::StepOptions {
        max_attempts: 3,
        interval: Duration::from_secs(1),
        ..dbos::StepOptions::<Failure>::default()
    }
    .should_retry(
        |error| matches!(error, dbos::Error::Application(failure) if failure.status >= 500),
    )
}

pub(crate) fn register(
    dbos: &dbos::DBOS,
    store: ApplicationStore,
    kms: Arc<dyn cloud::RuntimeKms>,
) -> dbos::Result<Workflow> {
    dbos.register_workflow("SendMatterInvoice", move |request: Request| {
        let store = store.clone();
        let kms = kms.clone();
        async move {
            let dispatched = async {
                let submitted = dbos::step_with("submit-to-stripe", retries(), || {
                    let store = store.clone();
                    let kms = kms.clone();
                    async move {
                        match dispatch_to_stripe(
                            &store,
                            kms.as_ref(),
                            request.project,
                            request.invoice,
                            Some(request.approved_at),
                        )
                        .await
                        {
                            Ok(submitted) => Ok(submitted),
                            Err(error) => Err(dbos::Error::Application(
                                Failure::from_invoice(error, request.project).await,
                            )),
                        }
                    }
                })
                .await?;
                if submitted.is_some() {
                    dbos::step_with("publish-invoice", retries(), || async move {
                        match publish_dispatch(request.project, request.invoice, submitted).await {
                            Ok(_) => Ok(()),
                            Err(error) => Err(dbos::Error::Application(
                                Failure::from_invoice(error, request.project).await,
                            )),
                        }
                    })
                    .await?;
                }
                Ok(())
            };
            let admitted = async {
                let pg = store.postgres().await?;
                store::postgres::PostgresDb::with_application_db(pg, dispatched).await
            };
            admitted
                .await
                .map_err(|_| Failure::database_unavailable())?
        }
    })
}

async fn dispatch(workflow: &Workflow, request: Request) -> dbos::Result<(), Failure> {
    let key = format!("send-invoice/{}/{}", request.project, request.invoice);
    workflow
        .start_with(
            request,
            dbos::StartOptions {
                queue: Some(dbos::QueueRequest {
                    deduplication_id: Some(&key),
                    duplication_policy: dbos::DuplicationPolicy::ReturnExisting,
                    ..dbos::QueueRequest::new(dbos::sysdb::INTERNAL_QUEUE)
                }),
                ..Default::default()
            },
        )
        .lift::<Failure>()
        .await?
        .result()
        .await
}

pub(super) async fn send(workflow: &Workflow, project: Uuid, invoice: Uuid) -> Response {
    let request = Request {
        project,
        invoice,
        approved_at: Utc::now(),
    };
    match dispatch(workflow, request).await {
        Ok(()) => match stripe_invoice(project, invoice).await {
            Ok((saved, _)) => Json(saved).into_response(),
            Err(error) => refusal(&error, "send_invoice", project),
        },
        Err(dbos::Error::Application(failure)) => failure.response(),
        Err(error) => {
            tracing::warn!(%project, %invoice, %error, "durable invoice dispatch unavailable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "error": "Check the invoice status before retrying the send."
                })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::matter_invoices::MatterInvoiceError;

    async fn error_body(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let bytes = body::to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_refused_invoice_keeps_its_status_and_reason_across_the_workflow() {
        let project = Uuid::nil();
        let invalid =
            Failure::from_invoice(InvoiceError::Invalid("the invoice has no lines"), project).await;
        assert_eq!(invalid.status, 422);
        assert_eq!(invalid.message, "the invoice has no lines");
        let (status, body) = error_body(invalid.response()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "the invoice has no lines");

        let missing =
            Failure::from_invoice(InvoiceError::Ledger(MatterInvoiceError::NotFound), project)
                .await;
        assert_eq!(missing.status, 404);

        let moved = Failure::from_invoice(InvoiceError::DestinationChanged, project).await;
        assert_eq!(moved.status, 409);
        assert!(moved.to_string().contains("HTTP 409"));
    }

    #[tokio::test]
    async fn a_send_answers_from_the_workflow_outcome_and_the_stored_invoice() {
        use sqlx::ConnectOptions;
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(workflows::dbos_engine::config(
                url.as_str(),
                "invoice-dispatch-refusal",
            ));
            let workflow = register(
                &dbos,
                ApplicationStore::from(pg),
                Arc::new(cloud::NoRuntimeKms),
            )
            .unwrap();
            let completed: Workflow = dbos
                .register_workflow("SyntheticCompletedSend", |_: Request| async {
                    dbos::Result::<(), Failure>::Ok(())
                })
                .unwrap();
            let (project, invoice) = (Uuid::now_v7(), Uuid::now_v7());

            // Before the workflow host launches, nothing durable accepts the request.
            let (status, body) = error_body(send(&workflow, project, invoice).await).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                body["error"],
                "Check the invoice status before retrying the send."
            );

            dbos.launch().await.unwrap();
            // The workflow's own refusal keeps its status.
            let (status, _) = error_body(send(&workflow, project, invoice).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            // A completed workflow still answers from the stored invoice.
            let (status, _) = error_body(send(&completed, project, Uuid::now_v7()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            dbos.shutdown().await;

            // A step that cannot reach the application store asks for another try.
            let dbos = dbos::DBOS::new(workflows::dbos_engine::config(
                url.as_str(),
                "invoice-dispatch-unavailable",
            ));
            let kms = Arc::new(cloud::NoRuntimeKms);
            let away = register(&dbos, ApplicationStore::uninitialized(), kms).unwrap();
            dbos.launch().await.unwrap();
            std::env::remove_var("NAVIGATOR_POSTGRES_HOST");
            let (status, body) = error_body(send(&away, project, invoice).await).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["error"], UNWRITTEN);
            dbos.shutdown().await;
        })
        .await;
    }

    #[test]
    fn an_unavailable_database_is_a_retryable_service_failure() {
        let unavailable = Failure::database_unavailable();
        assert!(
            matches!(&unavailable, dbos::Error::Application(failure) if failure.status == 503),
            "{unavailable:?}"
        );
        let unknown = Failure {
            status: 42,
            message: "no such status".into(),
        };
        assert_eq!(unknown.response().status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn the_request_round_trips_through_the_workflow_queue() {
        let request = Request {
            project: Uuid::nil(),
            invoice: Uuid::max(),
            approved_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        };
        let encoded = serde_json::to_value(request).unwrap();
        let decoded: Request = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.invoice, Uuid::max());
        assert_eq!(decoded.approved_at, request.approved_at);
        let failure: Failure =
            serde_json::from_value(serde_json::json!({"status": 502, "message": "upstream"}))
                .unwrap();
        assert_eq!(failure.status, 502);
    }
}
