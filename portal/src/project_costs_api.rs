//! Receipt-backed Project cost reads and commands.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{persons::Role, project_costs as costs};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, AuthedSession, LawyerSession};

fn error(
    error: &costs::ProjectCostError,
    operation: &'static str,
    project_id: Uuid,
    cost_id: Option<Uuid>,
) -> Response {
    let status = match error {
        costs::ProjectCostError::Invalid(reason) => {
            return receipt_refused(StatusCode::UNPROCESSABLE_ENTITY, reason)
        }
        costs::ProjectCostError::Conflict
        | costs::ProjectCostError::ReceiptTaken
        | costs::ProjectCostError::SourceTaken => StatusCode::CONFLICT,
        costs::ProjectCostError::NotFound => StatusCode::NOT_FOUND,
        costs::ProjectCostError::Postgres(_) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    if status.is_server_error() {
        tracing::warn!(
            event = "project_cost_operation_failed",
            operation,
            outcome = "store_error",
            project_id = %project_id,
            cost_id = ?cost_id
        );
    }
    (
        status,
        Json(serde_json::json!({"error":"project_cost_command_refused"})),
    )
        .into_response()
}

async fn ensure_project_access(
    state: &ApiState,
    person: Option<Uuid>,
    role: Role,
    project_id: Uuid,
    lawyer_only: bool,
) -> Result<(), ApiError> {
    let Some(person) = person else {
        return Err(ApiError::NotFound);
    };
    let visible = if lawyer_only {
        store::access::can_see_project_as_lawyer(
            &state.application_store,
            Some(person),
            role,
            project_id,
        )
        .await
        .map_err(ApiError::Db)?
    } else {
        store::access::can_see_project(&state.application_store, Some(person), role, project_id)
            .await
            .map_err(ApiError::Db)?
    };
    if visible {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

async fn postgres(
    operation: &'static str,
    project_id: Uuid,
    cost_id: Option<Uuid>,
) -> Result<store::postgres::PostgresDb, Response> {
    store::postgres::PostgresDb::from_env().await.map_err(|_| {
        tracing::warn!(
            event = "project_cost_store_unavailable",
            operation,
            outcome = "unavailable",
            project_id = %project_id,
            cost_id = ?cost_id
        );
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"postgres_cost_store_unavailable"})),
        )
            .into_response()
    })
}

/// `GET /app/api/projects/{id}/costs`; clients see only costs whose receipt remains client-visible.
pub(crate) async fn list(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path(project_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    ensure_project_access(&state, session.person_id, session.role, project_id, false).await?;
    let pg = match postgres("list", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let rows = if session.role == Role::Client {
        costs::list_client_visible(&state.application_store, &pg, project_id).await
    } else {
        costs::list_for_project(&pg, project_id).await
    };
    match rows {
        Ok(rows) => {
            Ok(Json(serde_json::json!({"costs":rows,"totals":totals(&rows)})).into_response())
        }
        Err(e) => Ok(error(&e, "list", project_id, None)),
    }
}

fn totals(rows: &[costs::ProjectCost]) -> Vec<serde_json::Value> {
    let mut grouped = std::collections::BTreeMap::<(String, String), i64>::new();
    for row in rows {
        let total = grouped
            .entry((row.currency.clone(), row.amount_status.clone()))
            .or_default();
        *total = total.saturating_add(row.amount_cents);
    }
    grouped.into_iter().map(|((currency, amount_status), amount_cents)| serde_json::json!({"currency":currency,"amount_status":amount_status,"amount_cents":amount_cents})).collect()
}

/// `GET /app/api/projects/{id}/costs/{cost_id}/events` — lawyer-only audit history.
pub(crate) async fn events(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, cost_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let pg = match postgres("events", project_id, Some(cost_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let cost = match costs::find_by_id(&pg, cost_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "events", project_id, Some(cost_id))),
    };
    if cost.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    Ok(match costs::list_events(&pg, cost_id).await {
        Ok(events) => Json(serde_json::json!({"events":events})).into_response(),
        Err(e) => error(&e, "events", project_id, Some(cost_id)),
    })
}

/// `POST /app/api/projects/{id}/costs`.
pub(crate) async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
    Json(input): Json<costs::NewProjectCost>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    let pg = match postgres("create", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    match Box::pin(costs::create(
        &state.application_store,
        &pg,
        project_id,
        actor_id,
        &input,
    ))
    .await
    {
        Ok(row) => Ok((StatusCode::CREATED, Json(row)).into_response()),
        Err(e) => Ok(error(&e, "create", project_id, None)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiptInput {
    receipt_document_id: Uuid,
    occurred_on: chrono::NaiveDate,
    #[serde(default)]
    preview: bool,
    transaction_id: Option<Uuid>,
    /// The amount read off the receipt, in cents. With `payee` and `category`, records the receipt's details on the
    /// document first, so a receipt that carries none (uploaded, moved or reclassified into Costs) posts in one step.
    #[serde(default)]
    amount_cents: Option<i64>,
    /// Three-letter currency; USD when absent.
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    payee: Option<String>,
    #[serde(default)]
    category: Option<model::documents::ExpenseCategory>,
    /// What the charge was for, as read off the receipt; the expense's description.
    #[serde(default)]
    description: Option<String>,
}

impl ReceiptInput {
    /// The details the caller read off the receipt, when it gave them.
    fn details(&self) -> Result<Option<model::documents::ReceiptMetadata>, &'static str> {
        match (self.amount_cents, self.payee.as_deref(), self.category) {
            (None, None, None) if self.currency.is_none() => Ok(None),
            (Some(amount_cents), Some(payee), Some(category)) => {
                Ok(Some(model::documents::ReceiptMetadata {
                    amount_cents,
                    currency: self.currency.clone().unwrap_or_else(|| "USD".into()),
                    payee: payee.to_owned(),
                    category,
                    description: self.description.clone(),
                    journal_entry_id: None,
                    transaction_id: None,
                }))
            }
            _ => Err("give amount_cents, payee and category together"),
        }
    }
}

/// The Mercury charges that could be this receipt's. The match is optional (Waleed, 2026-12-05): without it the
/// expense posts as estimated, and the charge can confirm it later.
async fn mercury_candidates(
    state: &ApiState,
    project_id: Uuid,
    receipt: &model::documents::ReceiptMetadata,
    input: &ReceiptInput,
) -> Option<Vec<crate::receipt_mercury::Candidate>> {
    if let Ok(Ok(candidates)) = tokio::time::timeout(
        std::time::Duration::from_secs(25),
        crate::receipt_mercury::candidates(state, project_id, receipt, input.occurred_on),
    )
    .await
    {
        return candidates;
    }
    tracing::warn!(
        event = "receipt_mercury_search_unavailable",
        project_id = %project_id,
        receipt_document_id = %input.receipt_document_id
    );
    None
}

/// `POST /app/api/projects/{id}/costs/from-receipt`.
#[allow(clippy::too_many_lines)] // One request: validate, resolve the receipt, record, answer.
pub(crate) async fn create_from_receipt(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
    Json(input): Json<ReceiptInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    let viewer = store::access::matter_viewer(
        &state.application_store,
        Some(actor_id),
        session.role,
        project_id,
    )
    .await
    .map_err(ApiError::Db)?;
    if !viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        return Err(ApiError::NotFound);
    }
    let details = match input.details() {
        Ok(details) => details,
        Err(reason) => return Ok(receipt_refused(StatusCode::UNPROCESSABLE_ENTITY, reason)),
    };
    let receipt = match details {
        // A preview never writes; it shows what would post.
        Some(details) if input.preview => Ok(details),
        Some(details) => {
            costs::record_receipt_details(
                &state.application_store,
                project_id,
                input.receipt_document_id,
                details,
            )
            .await
        }
        None => {
            costs::receipt_metadata(
                &state.application_store,
                project_id,
                input.receipt_document_id,
            )
            .await
        }
    };
    let receipt = match receipt {
        Ok(receipt) => receipt,
        Err(e) => return Ok(receipt_error(&e, project_id)),
    };
    let declared = match costs::receipt_source_reference(&receipt) {
        Ok(source) => source,
        Err(e) => return Ok(receipt_error(&e, project_id)),
    };
    let candidates = if declared.is_some() {
        Some(Vec::new())
    } else {
        mercury_candidates(&state, project_id, &receipt, &input).await
    };
    if input.preview {
        return Ok(Json(serde_json::json!({
            "receipt": receipt,
            "source_reference": declared,
            "mercury_available": candidates.is_some(),
            "candidates": candidates.unwrap_or_default(),
        }))
        .into_response());
    }
    let source = match reviewed_source(
        input.transaction_id,
        declared,
        &candidates.unwrap_or_default(),
    ) {
        Ok(source) => source,
        Err(response) => return Ok(response),
    };
    let pg = match postgres("create_from_receipt", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    // Without a bank transaction, the receipt is the source: the same confirmed expense "Record expense" posts in
    // the portal (Waleed, 2026-12-07: the CLI and the button reach the same result).
    let result = if source.is_some() {
        Box::pin(costs::post_receipt_cost(
            &pg,
            project_id,
            actor_id,
            input.receipt_document_id,
            input.occurred_on,
            receipt,
            source.as_deref(),
        ))
        .await
    } else {
        let expense = costs::FiledReceiptExpense {
            receipt_document_id: input.receipt_document_id,
            occurred_on: input.occurred_on,
            payee: &receipt.payee,
            category: receipt.category,
            description: receipt
                .description
                .as_deref()
                .unwrap_or(receipt.category.label()),
            amount_cents: receipt.amount_cents,
        };
        let prior = costs::list_for_project(&pg, project_id)
            .await
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|row| row.receipt_document_id == input.receipt_document_id)
            });
        Box::pin(costs::record_from_filed_receipt(
            &state.application_store,
            &pg,
            project_id,
            actor_id,
            &expense,
        ))
        .await
        .map(|row| {
            let created = prior.as_ref().is_none_or(|prior| prior.id != row.id);
            (row, created)
        })
    };
    Ok(match result {
        Ok((row, true)) => (StatusCode::CREATED, Json(row)).into_response(),
        Ok((row, false)) => Json(row).into_response(),
        Err(e) => receipt_error(&e, project_id),
    })
}

fn receipt_error(error: &costs::ProjectCostError, project: Uuid) -> Response {
    match error {
        costs::ProjectCostError::Invalid(reason) => {
            receipt_refused(StatusCode::UNPROCESSABLE_ENTITY, reason)
        }
        e => self::error(e, "create_from_receipt", project, None),
    }
}

fn receipt_refused(status: StatusCode, reason: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":"project_cost_command_refused", "reason":reason})),
    )
        .into_response()
}

fn reviewed_source(
    selected: Option<Uuid>,
    declared: Option<String>,
    candidates: &[crate::receipt_mercury::Candidate],
) -> Result<Option<String>, Response> {
    if let Some(id) = selected {
        let source = costs::mercury_source_reference(id);
        if declared.as_deref() == Some(source.as_str())
            || candidates.iter().any(|candidate| candidate.id == id)
        {
            return Ok(Some(source));
        }
        return Err(receipt_refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The selected Mercury transaction does not match this receipt",
        ));
    }
    // No transaction chosen: a declared source still wins; otherwise the receipt itself is the source. Mercury
    // candidates are offered in the review, never required (lawyers keep full control).
    Ok(declared)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmInput {
    amount_cents: i64,
}
pub(crate) async fn confirm(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, cost_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ConfirmInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    let pg = match postgres("confirm", project_id, Some(cost_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let before = match costs::find_by_id(&pg, cost_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "confirm", project_id, Some(cost_id))),
    };
    if before.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    Ok(
        match costs::confirm_amount(&pg, cost_id, actor_id, input.amount_cents).await {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "confirm", project_id, Some(cost_id)),
        },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InvoiceInput {
    /// The Matter Invoice on this Project that bills the cost.
    matter_invoice_id: Uuid,
    line: Option<usize>,
    reason: Option<String>,
}
pub(crate) async fn link_invoice(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, cost_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<InvoiceInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    let pg = match postgres("link_invoice", project_id, Some(cost_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let before = match costs::find_by_id(&pg, cost_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "link_invoice", project_id, Some(cost_id))),
    };
    if before.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    let selection = match (input.line, input.reason) {
        (Some(line), Some(reason)) => Some(costs::InvoiceCostLink { line, reason }),
        (None, None) => None,
        _ => {
            return Ok(receipt_refused(
                StatusCode::UNPROCESSABLE_ENTITY,
                "give both the issued invoice line and the reason",
            ))
        }
    };
    Ok(
        match costs::link_invoice_line(
            &pg,
            cost_id,
            actor_id,
            input.matter_invoice_id,
            false,
            selection,
        )
        .await
        {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "link_invoice", project_id, Some(cost_id)),
        },
    )
}

pub(crate) async fn audit(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    let pg = match postgres("audit", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(match costs::audit_invoice_costs(&pg, project_id).await {
        Ok(audit) => Json(audit).into_response(),
        Err(e) => error(&e, "audit", project_id, None),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveInput {
    reason: String,
}
pub(crate) async fn resolve(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, cost_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ResolveInput>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    let pg = match postgres("resolve", project_id, Some(cost_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let before = match costs::find_by_id(&pg, cost_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "resolve", project_id, Some(cost_id))),
    };
    if before.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    Ok(
        match costs::resolve(&pg, cost_id, actor_id, &input.reason).await {
            Ok(row) => Json(row).into_response(),
            Err(e) => error(&e, "resolve", project_id, Some(cost_id)),
        },
    )
}

/// `POST /app/api/projects/{id}/costs/{cost_id}/delete`: delete an unbilled or resolved expense, freeing its receipt.
/// What was read off a receipt waiting for its expense: saved on it, shown on its row, and filled into "Record
/// expense".
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiptDescription {
    amount_cents: i64,
    /// Three-letter currency; USD when absent.
    #[serde(default)]
    currency: Option<String>,
    payee: String,
    category: model::documents::ExpenseCategory,
    #[serde(default)]
    description: Option<String>,
}

/// `POST /app/api/projects/{id}/receipts/{document_id}/details` — save what a receipt says without recording its
/// expense. A document in Costs becomes a receipt.
pub(crate) async fn describe_receipt(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, document_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ReceiptDescription>,
) -> Result<Response, ApiError> {
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    let pg = match postgres("describe_receipt", project_id, None).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let details = model::documents::ReceiptMetadata {
        amount_cents: input.amount_cents,
        currency: input.currency.unwrap_or_else(|| "USD".into()),
        payee: input.payee,
        category: input.category,
        description: input
            .description
            .map(|description| description.trim().to_owned())
            .filter(|description| !description.is_empty()),
        journal_entry_id: None,
        transaction_id: None,
    };
    Ok(
        match costs::describe_receipt(
            &state.application_store,
            &pg,
            project_id,
            document_id,
            details,
        )
        .await
        {
            Ok(receipt) => Json(serde_json::json!({ "receipt": receipt })).into_response(),
            Err(costs::ProjectCostError::Invalid(reason)) => {
                receipt_refused(StatusCode::UNPROCESSABLE_ENTITY, reason)
            }
            Err(costs::ProjectCostError::ReceiptTaken) => receipt_refused(
                StatusCode::CONFLICT,
                "an expense already names this receipt; edit or delete that expense instead",
            ),
            Err(e) => error(&e, "describe_receipt", project_id, None),
        },
    )
}

pub(crate) async fn delete(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project_id, cost_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let actor_id = session.person_id.ok_or(ApiError::Forbidden)?;
    let pg = match postgres("delete", project_id, Some(cost_id)).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let before = match costs::find_by_id(&pg, cost_id).await {
        Ok(row) => row,
        Err(e) => return Ok(error(&e, "delete", project_id, Some(cost_id))),
    };
    if before.project_id != project_id {
        return Err(ApiError::NotFound);
    }
    ensure_project_access(&state, session.person_id, session.role, project_id, true).await?;
    Ok(match costs::delete(&pg, cost_id, actor_id).await {
        Ok(row) => Json(row).into_response(),
        Err(e) => error(&e, "delete", project_id, Some(cost_id)),
    })
}
