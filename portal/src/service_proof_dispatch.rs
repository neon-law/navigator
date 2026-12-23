//! Release the exact reviewed service proof through the hosted DBOS executor.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::{Deserialize, Serialize};
use store::{
    application_store::ApplicationStore,
    firm_capability::FirmCapability,
    project_envelopes::{self, service_proof},
};
use uuid::Uuid;

use crate::{
    api::{participates_as_firm, ApiError, ApiState, LawyerSession},
    signature::SignatureProvider,
};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Request {
    project: Uuid,
    envelope: Uuid,
    review_digest: String,
    lawyer: Uuid,
}

#[derive(Debug, Serialize, Deserialize, thiserror::Error)]
pub(crate) enum Refusal {
    #[error("The Project service proof is unavailable to this lawyer.")]
    Unavailable,
    #[error("The envelope or its PDF, signer, or fields changed. Review a new draft.")]
    Changed,
    #[error("Check the saved envelope in Navigator and reconcile with DocuSign before retrying.")]
    Reconcile,
}

type Result<T> = std::result::Result<T, Refusal>;
pub(crate) type Workflow = dbos::WorkflowRef<Request, (), Refusal>;

pub(crate) fn register(
    dbos: &dbos::DBOS,
    store: ApplicationStore,
    provider: Arc<dyn SignatureProvider>,
) -> dbos::Result<Workflow> {
    dbos.register_workflow("DispatchServiceProof", move |request: Request| {
        let store = store.clone();
        let provider = provider.clone();
        async move {
            dbos::step("dispatch-reviewed-service-proof", || async {
                run(&store, provider.as_ref(), &request)
                    .await
                    .map_err(dbos::Error::Application)
            })
            .await
        }
    })
}

#[allow(clippy::too_many_lines)] // Authorize, verify under lock, and persist one provider effect.
async fn run(
    store: &ApplicationStore,
    source: &dyn SignatureProvider,
    req: &Request,
) -> Result<()> {
    let pg = store.postgres().await.map_err(|_| Refusal::Reconcile)?;
    store::postgres::PostgresDb::with_application_db(pg.clone(), async {
        let person = store::persons::find_by_id(store, req.lawyer)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .ok_or(Refusal::Unavailable)?;
        let viewer = store::access::matter_viewer(store, Some(person.id), person.role, req.project)
            .await
            .map_err(|_| Refusal::Reconcile)?;
        if !viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
            return Err(Refusal::Unavailable);
        }

        let proof = service_proof::find(&pg, req.project, req.envelope)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .ok_or(Refusal::Unavailable)?;
        if proof.review_digest != req.review_digest {
            return Err(Refusal::Changed);
        }
        if proof.approval.is_some() {
            return Err(Refusal::Reconcile);
        }
        if proof.status != "created" {
            return Err(Refusal::Changed);
        }
        let firm = store::projects::find_by_id(store, req.project)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .filter(|row| matches!(row.status.as_str(), "open" | "pitch"))
            .and_then(|row| row.firm_id)
            .ok_or(Refusal::Unavailable)?;
        if !FirmCapability::FirmEnvelopes
            .resolve(store, person.role, Some(person.id), firm)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .is_allowed()
        {
            return Err(Refusal::Unavailable);
        }
        let provider = source
            .for_project(store, req.project)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .ok_or(Refusal::Unavailable)?;
        let account = provider
            .account_id()
            .parse()
            .map_err(|_| Refusal::Unavailable)?;
        if !project_envelopes::packet_binding(&pg, firm, account, req.envelope)
            .await
            .map_err(|_| Refusal::Reconcile)?
            .is_some_and(|binding| binding.project_id == req.project && binding.filing)
        {
            return Err(Refusal::Unavailable);
        }
        let lock = provider
            .lock_service_proof(req.envelope)
            .await
            .map_err(|_| Refusal::Reconcile)?;
        let result = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            let mut envelope = provider
                .read_external_envelope(req.envelope)
                .await
                .map_err(|_| Refusal::Reconcile)?;
            if envelope.status != "created"
                || envelope.envelope_documents.len() != 1
                || envelope.envelope_documents[0].name != proof.review.document_name
                || !provider
                    .verify_service_proof(req.envelope, &proof.review)
                    .await
                    .map_err(|_| Refusal::Reconcile)?
            {
                return Err(Refusal::Changed);
            }
            let approval = service_proof::Approval {
                lawyer_id: req.lawyer,
                approved_at: chrono::Utc::now(),
            };
            if !service_proof::claim(
                &pg,
                req.project,
                account,
                req.envelope,
                &proof.review,
                &approval,
            )
            .await
            .map_err(|_| Refusal::Reconcile)?
            {
                return Err(Refusal::Reconcile);
            }

            provider
                .dispatch_locked_service_proof(req.envelope, &lock)
                .await
                .map_err(|_| Refusal::Reconcile)?;
            let acknowledged_at = chrono::Utc::now();
            envelope.status = "sent".into();
            envelope.sent_date_time = Some(acknowledged_at.fixed_offset());
            project_envelopes::observe(&pg, firm, account, req.project, acknowledged_at, &envelope)
                .await
                .map_err(|_| Refusal::Reconcile)
        })
        .await
        .unwrap_or(Err(Refusal::Reconcile));
        provider.unlock_service_proof(req.envelope, &lock).await;
        result
    })
    .await
    .map_err(|_| Refusal::Reconcile)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirm {
    review_digest: String,
}

pub(crate) async fn approve(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path((project, envelope)): Path<(Uuid, Uuid)>,
    workflow: Option<Extension<Workflow>>,
    Json(confirm): Json<Confirm>,
) -> std::result::Result<Response, ApiError> {
    if lawyer.0.source == crate::session::SessionSource::Ci
        || lawyer.0.scope.is_some()
        || !participates_as_firm(&state, &lawyer, project).await
    {
        return Err(ApiError::NotFound);
    }
    let person = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    let pg = state
        .application_store
        .postgres()
        .await
        .map_err(crate::signature_adoption::internal)?;
    let proof = service_proof::find(&pg, project, envelope)
        .await
        .map_err(crate::signature_adoption::internal)?
        .ok_or(ApiError::NotFound)?;
    if proof.review_digest != confirm.review_digest {
        return Ok(refusal(&Refusal::Changed));
    }
    let Some(Extension(workflow)) = workflow else {
        return Ok(refusal(&Refusal::Reconcile));
    };
    let request = Request {
        project,
        envelope,
        review_digest: confirm.review_digest,
        lawyer: person,
    };
    let key = format!("service-proof/{project}/{envelope}");
    let result = async {
        workflow
            .start_with(
                request,
                dbos::StartOptions {
                    workflow_id: Some(&key),
                    ..Default::default()
                },
            )
            .lift::<Refusal>()
            .await?
            .result()
            .await
    }
    .await;
    match result {
        Ok(()) => {
            let proof = service_proof::find(&pg, project, envelope)
                .await
                .map_err(crate::signature_adoption::internal)?
                .ok_or(ApiError::NotFound)?;
            Ok(Json(proof).into_response())
        }
        Err(dbos::Error::Application(error)) => Ok(refusal(&error)),
        Err(_) => Ok(refusal(&Refusal::Reconcile)),
    }
}

fn refusal(error: &Refusal) -> Response {
    let status = match error {
        Refusal::Unavailable => StatusCode::NOT_FOUND,
        Refusal::Changed => StatusCode::CONFLICT,
        Refusal::Reconcile => StatusCode::SERVICE_UNAVAILABLE,
    };
    (
        status,
        Json(serde_json::json!({ "message": error.to_string() })),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
