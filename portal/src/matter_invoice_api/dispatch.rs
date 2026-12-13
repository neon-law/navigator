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

impl Failure {
    async fn from_invoice(error: InvoiceError, project: Uuid) -> Self {
        let response = refusal(&error, "send_invoice", project);
        let status = response.status().as_u16();
        let message = match body::to_bytes(response.into_body(), 4096).await {
            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|value| value["error"].as_str().map(str::to_owned)),
            Err(_) => None,
        };
        Self {
            status,
            message: message.unwrap_or_else(|| "the invoice could not be written right now".into()),
        }
    }

    fn database_unavailable() -> dbos::Error<Self> {
        dbos::Error::Application(Self {
            status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            message: "the invoice could not be written right now".into(),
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
            let pg = store
                .postgres()
                .await
                .map_err(|_| Failure::database_unavailable())?;
            store::postgres::PostgresDb::with_application_db(pg, async {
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
            })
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
