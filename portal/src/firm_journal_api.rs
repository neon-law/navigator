//! Firm capability-gated accounting commands. Provider evidence is read-only.
use super::{ApiError, ApiState, LawyerSession};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::firm_journal::{
    self as journal, JournalEntry, ReconciliationRequest, SourceReference, SourceSnapshot,
    SourceStatus, Unit, Valuation,
};
use uuid::Uuid;

async fn authorize(
    state: &ApiState,
    session: &crate::SessionData,
    firm: Uuid,
) -> Result<(), ApiError> {
    let allowed = store::firm_capability::FirmCapability::ManageJournal
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            firm,
        )
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;
    if !allowed.is_allowed() {
        return Err(ApiError::NotFound);
    }
    Ok(())
}
/// The PostgreSQL journal, admitted only with complete application history.
async fn journal_store() -> Result<journal::JournalStore, ApiError> {
    journal::JournalStore::from_env()
        .await
        .map_err(|_| ApiError::Db("PostgreSQL journal unavailable".into()))
}
fn journal_error(error: &journal::JournalError) -> Response {
    let status = match error {
        journal::JournalError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        journal::JournalError::Conflict => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(serde_json::json!({"error":"journal_command_refused"})),
    )
        .into_response()
}
pub(super) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    Ok(match journal_store().await?.entries(firm).await {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => journal_error(&e),
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StatementQuery {
    project_id: Option<Uuid>,
}
pub(super) async fn statement(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Query(query): Query<StatementQuery>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    if let Some(project) = query.project_id {
        let project = store::projects::find_by_id(&state.application_store, project)
            .await
            .map_err(|e| ApiError::Db(e.to_string()))?
            .ok_or(ApiError::NotFound)?;
        if project.firm_id != Some(firm) {
            return Err(ApiError::NotFound);
        }
    }
    let store = journal_store().await?;
    let result = async {
        let entries = store.entries(firm).await?;
        Ok::<_, journal::JournalError>((
            journal::statement(&entries, query.project_id)?,
            journal::cost_positions(&entries, query.project_id)?,
        ))
    }
    .await;
    Ok(match result {
        Ok((lines, costs)) => Json(serde_json::json!({
            "firm_id":firm,"project_id":query.project_id,"lines":lines,"costs":costs,
            "complete_account_reconciliation":false
        }))
        .into_response(),
        Err(e) => journal_error(&e),
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuditQuery {
    job_id: Option<Uuid>,
}
pub(super) async fn audits(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Query(query): Query<AuditQuery>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    let store = journal_store().await?;
    let audits = journal::audits(store.postgres(), firm, query.job_id).await;
    Ok(match audits {
        Ok(audits) => Json(audits).into_response(),
        Err(error) => journal_error(&error),
    })
}
pub(super) async fn migration_triage(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    // Native Origin proves this database has no Source migration obligation.
    // Captured installations are admitted only after the persisted Application
    // handoff proves all captured Journal rows represented, with no unresolved
    // rows or integrity differences. Pending/unknown history is not a clean report.
    match store::postgres::PostgresDb::application().await {
        Ok(_) => Ok(Json(Vec::<serde_json::Value>::new()).into_response()),
        Err(_) => Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    }
}
pub(super) async fn post(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(entry): Json<JournalEntry>,
) -> Result<Response, ApiError> {
    apply_command(state, session, firm, entry, false).await
}
pub(super) async fn preview(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(entry): Json<JournalEntry>,
) -> Result<Response, ApiError> {
    apply_command(state, session, firm, entry, true).await
}
async fn apply_command(
    state: ApiState,
    session: crate::SessionData,
    firm: Uuid,
    entry: JournalEntry,
    preview: bool,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    if entry.firm_id != firm || Some(entry.actor_id) != session.person_id {
        return Err(ApiError::Forbidden);
    }
    let store = journal_store().await?;
    let result = if preview {
        store.preview(&state.application_store, &entry).await
    } else {
        store.post(&state.application_store, &entry).await
    };
    Ok(match result {
        Ok(id) => (
            if preview {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            Json(serde_json::json!({"id":id,"preview":preview})),
        )
            .into_response(),
        Err(error) => journal_error(&error),
    })
}

pub(super) async fn reconcile(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(request): Json<ReconciliationRequest>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    if request.scope.firm_id != firm
        || request
            .approvals
            .iter()
            .any(|a| Some(a.actor_id) != session.person_id)
        || request
            .proposed_entries
            .iter()
            .any(|e| Some(e.actor_id) != session.person_id)
    {
        return Err(ApiError::Forbidden);
    }
    let store = journal_store().await?;
    let audit = journal::reconcile(&state.application_store, store.postgres(), &request).await;
    Ok(match audit {
        Ok(audit) => Json(audit).into_response(),
        Err(e) => journal_error(&e),
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MercuryRequest {
    project_id: Uuid,
    account_id: Uuid,
    transaction_id: Uuid,
    journal_account: Option<String>,
}
pub(super) async fn mercury(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(request): Json<MercuryRequest>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    let project = store::projects::find_by_id(&state.application_store, request.project_id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)?;
    if project.firm_id != Some(firm) {
        return Err(ApiError::NotFound);
    }
    let kms = crate::integrations::runtime_kms_from_env().await;
    match mercury_snapshot(
        &state.application_store,
        &state.storage,
        kms.as_ref(),
        request.project_id,
        request.account_id,
        request.transaction_id,
    )
    .await
    {
        Ok(mut snapshot) => {
            snapshot.journal_account = request.journal_account;
            Ok(Json(snapshot).into_response())
        }
        Err(_) => Ok((
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({"error":"bank_evidence_unavailable"})),
        )
            .into_response()),
    }
}
/// Download evidence into private Documents. Refresh expired signed attachment
/// URLs by rereading only the same transaction; never enumerate the account.
pub async fn mercury_snapshot(
    db: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    kms: &dyn cloud::RuntimeKms,
    project: Uuid,
    account: Uuid,
    id: Uuid,
) -> anyhow::Result<SourceSnapshot> {
    use store::firm_secrets::{
        resolve_project_credential, IntegrationProvider, IntegrationSecretKind,
    };
    let credential = resolve_project_credential(
        db,
        project,
        IntegrationProvider::Mercury,
        IntegrationSecretKind::MercuryReadToken,
        kms,
    )
    .await?;
    let client = cloud::mercury::Mercury::new(credential.expose_for_provider_call()?)?;
    let (transaction, bytes) = client.transaction(account, id).await?;
    let digest = store::documents::sha256_hex(&bytes);
    let evidence_name = format!("accounting-source-{digest}.json");
    let evidence = private_evidence(
        db,
        storage,
        project,
        &evidence_name,
        "application/json",
        &bytes,
    )
    .await?;
    let mut receipts = Vec::new();
    for attachment in &transaction.attachments {
        let bytes = if let Ok(bytes) = client.receipt(attachment).await {
            bytes
        } else {
            let (refreshed, _) = client.transaction(account, id).await?;
            if refreshed.amount.get() != transaction.amount.get()
                || refreshed.status != transaction.status
            {
                anyhow::bail!("transaction changed while refreshing expired receipt");
            }
            let matches: Vec<_> = refreshed
                .attachments
                .iter()
                .filter(|candidate| {
                    candidate.file_name == attachment.file_name
                        && candidate.attachment_type == attachment.attachment_type
                })
                .collect();
            if matches.len() != 1 {
                anyhow::bail!("receipt identity is unavailable or ambiguous");
            }
            client.receipt(matches[0]).await?
        };
        let receipt_digest = store::documents::sha256_hex(&bytes);
        let name = format!("accounting-receipt-{receipt_digest}");
        receipts.push(
            private_evidence(
                db,
                storage,
                project,
                &name,
                "application/octet-stream",
                &bytes,
            )
            .await?,
        );
    }
    let status = match transaction.status.as_str() {
        "sent" => SourceStatus::Completed,
        "pending" => SourceStatus::Pending,
        "reversed" => SourceStatus::Reversed,
        "cancelled" | "failed" | "blocked" => SourceStatus::Failed,
        _ => return Err(anyhow::anyhow!("unrecognized source status")),
    };
    let mut snapshot = SourceSnapshot {
        occurred_at: transaction.posted_at.clone(),
        journal_account: None,
        adapter_version: "mercury-account-transaction-v1".into(),
        facts: journal::SourceFacts::Manual,
        source: SourceReference {
            provider: "mercury".into(),
            scope: store::projects::find_by_id(db, project)
                .await?
                .and_then(|p| p.firm_id)
                .ok_or_else(|| anyhow::anyhow!("Project has no Firm"))?
                .to_string(),
            account: account.to_string(),
            object_type: "transaction".into(),
            external_id: id.to_string(),
            locator: None,
        },
        revision: digest.clone(),
        retrieved_at: chrono::Utc::now().to_rfc3339(),
        digest,
        unit: Unit::fiat("USD", 2),
        quantity: journal::parse_decimal(transaction.amount.get(), 2)?,
        status,
        receipt_document_ids: receipts,
        evidence_document_ids: vec![evidence],
        valuation: Valuation::Unknown,
    };
    snapshot.revision = journal::source_revision(&snapshot)?;
    Ok(snapshot)
}
async fn private_evidence(
    db: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    project: Uuid,
    name: &str,
    content_type: &str,
    bytes: &[u8],
) -> anyhow::Result<Uuid> {
    Ok(store::documents::ingest_bytes_exactly_once(
        db,
        storage,
        &store::documents::IngestArgs {
            project_id: project,
            source: "upload",
            filename: name,
            kind: "unclassified",
            content_type,
            description: Some("Accounting source evidence"),
            visibility: "internal",
            secondary_storage_key: None,
        },
        bytes,
    )
    .await?
    .asset_id)
}

/// The firm-level cap a single bulk import may touch. A window past it is
/// refused rather than partially imported; narrow the window.
const MERCURY_IMPORT_CAP: usize = 5_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MercuryImportRequest {
    account_id: Uuid,
    /// Inclusive posted-date window start.
    start: chrono::NaiveDate,
    /// Inclusive posted-date window end.
    end: chrono::NaiveDate,
    dry_run: bool,
}

/// One transaction's disposition in a bulk import.
#[derive(serde::Serialize)]
struct MercuryImportOutcome {
    transaction_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_id: Option<Uuid>,
    /// `planned` (dry run), `imported`, or `skipped`.
    disposition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Everything one import transaction needs, grouped so the per-transaction
/// step stays readable.
struct MercuryImportContext<'a> {
    application_store: &'a store::application_store::ApplicationStore,
    storage: &'a std::sync::Arc<dyn cloud::StorageService>,
    pg: &'a store::postgres::PostgresDb,
    /// The Firm's Projects as `(code, id)`, sorted by code, so allocation is
    /// deterministic and first-match wins on an exact duplicate.
    projects: &'a [(String, Uuid)],
    client: &'a cloud::mercury::Mercury,
    actor_id: Uuid,
    dry_run: bool,
}

/// Bulk-import one bounded posted-date window: list, allocate each
/// transaction to at most one Firm Project by code token in its free text,
/// and create one confirmed, receipt-backed Project cost per allocated
/// transaction. Dry runs list and allocate but file no evidence and create
/// no rows. Every created cost carries the transaction's Mercury source
/// reference, so a rerun skips instead of double-charging.
pub(super) async fn mercury_import(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(request): Json<MercuryImportRequest>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    if request.end < request.start {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"window_end_precedes_start"})),
        )
            .into_response());
    }
    let refused = |error: &'static str| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": error })),
        )
            .into_response()
    };
    let kms = crate::integrations::runtime_kms_from_env().await;
    let credential = store::firm_secrets::resolve_firm_credential(
        &state.application_store,
        firm,
        store::firm_secrets::IntegrationProvider::Mercury,
        store::firm_secrets::IntegrationSecretKind::MercuryReadToken,
        kms.as_ref(),
    )
    .await;
    let Ok(credential) = credential else {
        return Ok(refused("bank_credential_unavailable"));
    };
    let Ok(token) = credential.expose_for_provider_call() else {
        return Ok(refused("bank_credential_unavailable"));
    };
    let Ok(client) = cloud::mercury::Mercury::new(token) else {
        return Ok(refused("bank_credential_unavailable"));
    };
    let window = match client
        .transactions_window(
            request.account_id,
            request.start,
            request.end,
            MERCURY_IMPORT_CAP,
        )
        .await
    {
        Ok(window) => window,
        Err(cloud::mercury::MercuryError::Overflow) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error":"window_exceeds_import_cap"})),
            )
                .into_response());
        }
        Err(_) => return Ok(refused("bank_evidence_unavailable")),
    };
    let mut projects: Vec<(String, Uuid)> = store::projects::all(&state.application_store)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .into_iter()
        .filter(|project| project.firm_id == Some(firm))
        .map(|project| (project.code, project.id))
        .collect();
    projects.sort();
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(|_| ApiError::Db("PostgreSQL cost store unavailable".to_string()))?;
    let context = MercuryImportContext {
        application_store: &state.application_store,
        storage: &state.storage,
        pg: &pg,
        projects: &projects,
        client: &client,
        actor_id: session.person_id.ok_or(ApiError::Forbidden)?,
        dry_run: request.dry_run,
    };
    let outcomes = import_transactions(&context, &window).await?;
    let imported = outcomes
        .iter()
        .filter(|outcome| outcome.disposition == "imported")
        .count();
    let skipped = outcomes
        .iter()
        .filter(|outcome| outcome.disposition == "skipped")
        .count();
    Ok(Json(serde_json::json!({
        "account_id": request.account_id,
        "start": request.start,
        "end": request.end,
        "dry_run": request.dry_run,
        "total_transactions": window.len(),
        "imported": imported,
        "skipped": skipped,
        "outcomes": outcomes,
    }))
    .into_response())
}

async fn import_transactions(
    context: &MercuryImportContext<'_>,
    window: &[cloud::mercury::Transaction],
) -> Result<Vec<MercuryImportOutcome>, ApiError> {
    let project_ids: Vec<_> = context.projects.iter().map(|(_, id)| *id).collect();
    let pending = store::project_costs::awaiting_receipt_match(context.pg, &project_ids)
        .await
        .map_err(|_| ApiError::Db("unmatched Project Cost lookup failed".into()))?;
    let matches = crate::receipt_mercury::import_matches(window, &pending, context.projects);
    let mut outcomes = Vec::with_capacity(window.len());
    for transaction in window {
        let outcome = match matches.get(&transaction.id) {
            Some(receipt) => reconcile_imported_receipt(context, transaction, receipt).await,
            None => Box::pin(import_one(context, transaction)).await,
        };
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

async fn reconcile_imported_receipt(
    context: &MercuryImportContext<'_>,
    transaction: &cloud::mercury::Transaction,
    matched: &crate::receipt_mercury::ImportMatch<'_>,
) -> MercuryImportOutcome {
    use crate::receipt_mercury::ImportMatch;
    use store::project_costs as costs;

    let mut outcome = MercuryImportOutcome {
        transaction_id: transaction.id,
        project_code: None,
        cost_id: None,
        disposition: "skipped".into(),
        reason: Some("ambiguous_receipt_match".into()),
    };
    let ImportMatch::Unique(cost) = matched else {
        return outcome;
    };
    outcome.project_code = context
        .projects
        .iter()
        .find(|(_, id)| *id == cost.project_id)
        .map(|(code, _)| code.clone());
    outcome.cost_id = Some(cost.id);
    if context.dry_run {
        outcome.disposition = "planned".into();
        outcome.reason = Some("receipt_match".into());
        return outcome;
    }
    let receipt = costs::receipt_metadata(
        context.application_store,
        cost.project_id,
        cost.receipt_document_id,
    )
    .await;
    if let Ok(receipt) = receipt {
        let source = costs::mercury_source_reference(transaction.id);
        if costs::receipt_source_reference(&receipt)
            .is_ok_and(|declared| declared.as_ref().is_none_or(|id| id == &source))
            && costs::post_receipt_cost(
                context.pg,
                cost.project_id,
                context.actor_id,
                cost.receipt_document_id,
                cost.occurred_on,
                receipt,
                Some(source.as_str()),
            )
            .await
            .is_ok()
        {
            outcome.disposition = "imported".into();
            outcome.reason = Some("receipt_matched".into());
            return outcome;
        }
    }
    outcome.reason = Some("receipt_match_refused".into());
    outcome
}

/// Allocate, evidence, and create the cost for one listed transaction.
#[expect(
    clippy::too_many_lines,
    reason = "one transaction's eligibility, allocation, evidence, and creation stay together"
)]
async fn import_one(
    context: &MercuryImportContext<'_>,
    transaction: &cloud::mercury::Transaction,
) -> MercuryImportOutcome {
    use store::project_costs as costs;
    let mut outcome = MercuryImportOutcome {
        transaction_id: transaction.id,
        project_code: None,
        cost_id: None,
        disposition: "skipped".into(),
        reason: None,
    };
    let skip = |outcome: &mut MercuryImportOutcome, reason: &str| {
        outcome.reason = Some(reason.to_string());
    };
    let Some(posted_at) = transaction.posted_at.as_deref() else {
        skip(&mut outcome, "unposted");
        return outcome;
    };
    let Some(occurred_on) =
        chrono::NaiveDate::parse_from_str(&posted_at[..posted_at.len().min(10)], "%Y-%m-%d").ok()
    else {
        skip(&mut outcome, "unreadable_posted_at");
        return outcome;
    };
    if transaction.status != "sent" {
        skip(&mut outcome, "status");
        return outcome;
    }
    let Ok(amount_cents) = costs::cents_from_exact_decimal(transaction.amount.get()) else {
        skip(&mut outcome, "unreadable_amount");
        return outcome;
    };
    if amount_cents <= 0 {
        skip(&mut outcome, "non_positive_amount");
        return outcome;
    }
    let text = [
        transaction.counterparty_name.as_deref(),
        transaction.source_description.as_deref(),
        transaction.note.as_deref(),
        transaction.category.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    let matching: Vec<&(String, Uuid)> = context
        .projects
        .iter()
        .filter(|(code, _)| costs::project_code_token_match(code, &text))
        .collect();
    let (code, project_id) = match matching.len() {
        0 => {
            skip(&mut outcome, "unallocated");
            return outcome;
        }
        1 => matching[0].clone(),
        _ => {
            skip(&mut outcome, "ambiguous");
            return outcome;
        }
    };
    outcome.project_code = Some(code);
    let source_reference = costs::mercury_source_reference(transaction.id);
    if let Some(existing) =
        costs::find_by_source_reference(context.pg, project_id, &source_reference)
            .await
            .ok()
            .flatten()
    {
        outcome.cost_id = Some(existing.id);
        skip(&mut outcome, "already_imported");
        return outcome;
    }
    if context.dry_run {
        outcome.disposition = "planned".into();
        return outcome;
    }
    let Ok(evidence_bytes) = serde_json::to_vec_pretty(transaction) else {
        skip(&mut outcome, "evidence_unavailable");
        return outcome;
    };
    let digest = store::documents::sha256_hex(&evidence_bytes);
    let Ok(evidence_document) = private_evidence(
        context.application_store,
        context.storage,
        project_id,
        &format!("accounting-source-{digest}.json"),
        "application/json",
        &evidence_bytes,
    )
    .await
    else {
        skip(&mut outcome, "evidence_unavailable");
        return outcome;
    };
    let mut receipt_document = None;
    for attachment in &transaction.attachments {
        let Ok(bytes) = context.client.receipt(attachment).await else {
            skip(&mut outcome, "receipt_unavailable");
            return outcome;
        };
        let digest = store::documents::sha256_hex(&bytes);
        let Ok(document) = private_evidence(
            context.application_store,
            context.storage,
            project_id,
            &format!("accounting-receipt-{digest}"),
            "application/octet-stream",
            &bytes,
        )
        .await
        else {
            skip(&mut outcome, "receipt_unavailable");
            return outcome;
        };
        receipt_document.get_or_insert(document);
    }
    let draft = costs::MercuryCostDraft {
        transaction_id: transaction.id,
        occurred_on,
        payee: transaction
            .counterparty_name
            .clone()
            .unwrap_or_else(|| "Mercury".into()),
        description: transaction
            .note
            .clone()
            .or_else(|| transaction.source_description.clone())
            .unwrap_or_else(|| "Mercury transaction".into()),
        amount_cents,
    };
    let Ok(cost_input) =
        costs::draft_mercury_cost(&draft, receipt_document.unwrap_or(evidence_document))
    else {
        skip(&mut outcome, "cost_rejected");
        return outcome;
    };
    match Box::pin(costs::create(
        context.application_store,
        context.pg,
        project_id,
        context.actor_id,
        &cost_input,
    ))
    .await
    {
        Ok(cost) => {
            outcome.disposition = "imported".into();
            outcome.cost_id = Some(cost.id);
        }
        Err(costs::ProjectCostError::SourceTaken) => {
            if let Ok(Some(existing)) =
                costs::find_by_source_reference(context.pg, project_id, &source_reference).await
            {
                outcome.cost_id = Some(existing.id);
            }
            skip(&mut outcome, "already_imported");
        }
        Err(_) => skip(&mut outcome, "cost_rejected"),
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solana_normalization_keeps_transfer_fee_finality_and_source_identity_separate() {
        let document = Uuid::now_v7();
        let mut request = SolanaRequest {
            project_id: Uuid::now_v7(),
            network: "devnet".into(),
            wallet: "synthetic-wallet".into(),
            signature: "synthetic-signature".into(),
            locator: Some("instruction:0".into()),
            journal_account: Some("firm-wallet".into()),
        };
        for (locator, failed, payer, block_time) in [
            (Some("instruction:0"), false, "synthetic-wallet", Some(0)),
            (Some("instruction:0"), true, "another-wallet", None),
            (None, true, "synthetic-wallet", Some(i64::MAX)),
        ] {
            request.locator = locator.map(str::to_owned);
            let movement = cloud::solana_evidence::Movement {
                contract: "native".into(),
                decimals: 9,
                quantity: "10000".into(),
                network_fee: "5000".into(),
                fee_payer: payer.into(),
                block_time,
                failed,
            };
            let snapshot =
                normalized_solana_snapshot(&request, movement, "synthetic-digest".into(), document)
                    .unwrap();
            assert_eq!(snapshot.source.provider, "solana");
            assert_eq!(snapshot.source.scope, "devnet");
            assert_eq!(snapshot.source.account, "synthetic-wallet");
            assert_eq!(snapshot.source.external_id, "synthetic-signature");
            assert_eq!(snapshot.source.locator, request.locator);
            assert_eq!(snapshot.journal_account.as_deref(), Some("firm-wallet"));
            assert_eq!(snapshot.evidence_document_ids, vec![document]);
            assert!(snapshot.receipt_document_ids.is_empty());
            assert_eq!(snapshot.quantity, "10000");
            assert_eq!(
                snapshot.status,
                if locator.is_some() && failed {
                    SourceStatus::Failed
                } else {
                    SourceStatus::Completed
                }
            );
            assert_eq!(snapshot.occurred_at.is_some(), block_time == Some(0));
            assert_eq!(
                snapshot.revision,
                journal::source_revision(&snapshot).unwrap()
            );
            if let journal::SourceFacts::Crypto {
                fee_quantity,
                finality,
                transfer_locator,
                ..
            } = snapshot.facts
            {
                assert_eq!(
                    fee_quantity,
                    if payer == request.wallet { "5000" } else { "0" }
                );
                assert!(finality.satisfied());
                assert_eq!(transfer_locator, "instruction:0");
                assert_eq!(snapshot.source.object_type, "transfer");
            } else {
                assert!(matches!(
                    snapshot.facts,
                    journal::SourceFacts::NetworkFee { .. }
                ));
                assert_eq!(snapshot.source.object_type, "network_fee");
            }
        }
    }

    // --- bulk Mercury import ---

    // --- HTTP doors ---

    use axum::body::Body;
    use axum::http::{header, Request};
    use store::persons::{NewPerson, Role};
    use tower::ServiceExt;

    use crate::session::{now_unix_secs, SessionSource, SessionStore};

    /// Builds one provider door's request body for a Project.
    type DoorBody = dyn Fn(Uuid) -> serde_json::Value;

    fn door_bearer(person_id: Uuid, role: Role) -> String {
        let token =
            SessionStore::new(crate::test_support::TEST_SESSION_KEY).encode(&crate::SessionData {
                sub: "synthetic-journal-actor".into(),
                email: None,
                person_id: Some(person_id),
                exp: now_unix_secs() + 60,
                role,
                csrf_token: "synthetic-csrf".into(),
                source: SessionSource::Cli,
                provider: None,
                authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
                email_verified: false,
                scope: None,
            });
        format!("Bearer {token}")
    }

    /// Send one request through the full router and return its status and
    /// body; a JSON body is sent with its content type.
    async fn door(
        app: &axum::Router,
        method: &str,
        uri: &str,
        auth: &str,
        body: Option<&serde_json::Value>,
    ) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, auth);
        let body = if let Some(body) = body {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(body).unwrap())
        } else {
            Body::empty()
        };
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A Firm with one of its own Projects, a second Firm's Project, an
    /// Owner who may manage every Firm's journal, and a Lawyer with no
    /// membership anywhere.
    struct DoorFixture {
        app: axum::Router,
        firm: Uuid,
        owner: Uuid,
        lawyer: Uuid,
        project: Uuid,
        foreign_project: Uuid,
    }

    async fn door_entity() -> Uuid {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let kind = Uuid::now_v7();
        let jurisdiction = Uuid::now_v7();
        let entity = Uuid::now_v7();
        sqlx::query("INSERT INTO entity_type(id,name) VALUES ($1,$2)")
            .bind(kind)
            .bind(kind.to_string())
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO jurisdiction(id,name) VALUES ($1,$2)")
            .bind(jurisdiction)
            .bind(jurisdiction.to_string())
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Entity',$2,$3)")
            .bind(entity).bind(kind).bind(jurisdiction).execute(pg.pool()).await.unwrap();
        entity
    }

    async fn door_firm(
        application_store: &store::application_store::ApplicationStore,
        label: &str,
    ) -> Uuid {
        let admin = store::persons::create(
            application_store,
            &NewPerson::with_role(
                "Synthetic journal administrator",
                format!("journal-admin-{label}-{}@example.com", Uuid::now_v7()),
                Role::Admin,
            ),
        )
        .await
        .unwrap();
        store::firms::create(
            application_store,
            &store::firms::NewFirm {
                name: format!("Synthetic journal firm {label} {}", Uuid::now_v7()),
                status: "active".into(),
                entity_id: door_entity().await,
                admin_dri_person_id: admin.id,
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn door_project(
        application_store: &store::application_store::ApplicationStore,
        firm: Uuid,
    ) -> Uuid {
        store::projects::create(
            application_store,
            &store::projects::NewProject {
                code: format!("journal-door-{}", Uuid::now_v7().simple()),
                name: "Synthetic journal matter".into(),
                status: "open".into(),
                brand: store::test_support::project_brand_for_firm(application_store, firm).await,
                firm_id: Some(firm),
                entity_id: door_entity().await,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn door_fixture() -> DoorFixture {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Brand','neon')")
            .execute(
                store::postgres::PostgresDb::application()
                    .await
                    .unwrap()
                    .pool(),
            )
            .await
            .unwrap();
        let firm = door_firm(&application_store, "own").await;
        let other = door_firm(&application_store, "other").await;
        let project = door_project(&application_store, firm).await;
        let foreign_project = door_project(&application_store, other).await;
        let owner = store::persons::create(
            &application_store,
            &NewPerson::with_role(
                "Synthetic journal owner",
                format!("journal-owner-{}@example.com", Uuid::now_v7()),
                Role::Owner,
            ),
        )
        .await
        .unwrap()
        .id;
        let lawyer = store::persons::create(
            &application_store,
            &NewPerson::with_role(
                "Synthetic unaffiliated lawyer",
                format!("journal-lawyer-{}@example.com", Uuid::now_v7()),
                Role::Lawyer,
            ),
        )
        .await
        .unwrap()
        .id;
        DoorFixture {
            app: crate::router(crate::test_support::app_state(application_store).await),
            firm,
            owner,
            lawyer,
            project,
            foreign_project,
        }
    }

    /// A balanced two-posting receipt.
    fn door_entry(firm: Uuid, actor: Uuid, key: &str) -> JournalEntry {
        let posting = |account: &str, ownership, quantity: &str, category| journal::Posting {
            account: account.into(),
            ownership,
            restrictions: vec![],
            unit: Unit::fiat("USD", 2),
            quantity: quantity.into(),
            project_id: None,
            category,
        };
        JournalEntry {
            id: Uuid::now_v7(),
            firm_id: firm,
            key: key.into(),
            actor_id: actor,
            occurred_at: "2026-10-11T00:00:00Z".into(),
            memo: "Synthetic receipt".into(),
            postings: vec![
                posting(
                    "bank",
                    journal::BeneficialOwnership::Firm,
                    "10000",
                    journal::Category::Cash,
                ),
                posting(
                    "client-liability",
                    journal::BeneficialOwnership::Client,
                    "-10000",
                    journal::Category::Trust,
                ),
            ],
            sources: vec![],
            receipts: vec![],
            links: vec![],
            reversal_of: None,
        }
    }

    #[tokio::test]
    async fn journal_doors_hide_an_unknown_firm_and_one_the_actor_cannot_manage() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let unknown = format!("/app/api/firms/{}/journal", Uuid::now_v7());
            let (status, _) = door(&fixture.app, "GET", &unknown, &owner, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "an unknown Firm");
            let lawyer = door_bearer(fixture.lawyer, Role::Lawyer);
            for path in ["", "/statement", "/audits", "/signals", "/migration-triage"] {
                let uri = format!("/app/api/firms/{}/journal{path}", fixture.firm);
                let (status, _) = door(&fixture.app, "GET", &uri, &lawyer, None).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{path} for a non-member");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn journal_reads_use_postgres_and_report_no_pending_triage() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let base = format!("/app/api/firms/{}/journal", fixture.firm);

            let (status, body) = door(&fixture.app, "GET", &base, &owner, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, "[]");

            let (status, body) = door(
                &fixture.app,
                "GET",
                &format!("{base}/statement"),
                &owner,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let statement: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(statement["firm_id"], fixture.firm.to_string());
            assert!(statement["project_id"].is_null());
            assert_eq!(statement["complete_account_reconciliation"], false);

            let own = format!("{base}/statement?project_id={}", fixture.project);
            let (status, body) = door(&fixture.app, "GET", &own, &owner, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let statement: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(statement["project_id"], fixture.project.to_string());
            for project in [fixture.foreign_project, Uuid::now_v7()] {
                let uri = format!("{base}/statement?project_id={project}");
                let (status, _) = door(&fixture.app, "GET", &uri, &owner, None).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "a Project outside the Firm");
            }

            for path in ["/audits", "/signals?after=3"] {
                let (status, body) =
                    door(&fixture.app, "GET", &format!("{base}{path}"), &owner, None).await;
                assert_eq!(status, StatusCode::OK, "{path}: {body}");
                assert_eq!(body, "[]");
            }

            let (status, body) = door(
                &fixture.app,
                "GET",
                &format!("{base}/migration-triage"),
                &owner,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, "[]");
        })
        .await;
    }

    #[tokio::test]
    async fn journal_commands_bind_firm_and_actor_and_map_store_refusals() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let base = format!("/app/api/firms/{}/journal", fixture.firm);
            let preview = format!("{base}/preview");

            let foreign_firm = door_entry(Uuid::now_v7(), fixture.owner, "door:foreign-firm");
            let foreign_actor = door_entry(fixture.firm, Uuid::now_v7(), "door:foreign-actor");
            for entry in [&foreign_firm, &foreign_actor] {
                for uri in [&base, &preview] {
                    let body = serde_json::to_value(entry).unwrap();
                    let (status, _) = door(&fixture.app, "POST", uri, &owner, Some(&body)).await;
                    assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {}", entry.key);
                }
            }

            let mut unbalanced = door_entry(fixture.firm, fixture.owner, "door:unbalanced");
            unbalanced.postings.truncate(1);
            let body = serde_json::to_value(&unbalanced).unwrap();
            let (status, text) = door(&fixture.app, "POST", &base, &owner, Some(&body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
            assert!(text.contains("journal_command_refused"), "{text}");

            let entry = door_entry(fixture.firm, fixture.owner, "door:receipt");
            let body = serde_json::to_value(&entry).unwrap();
            let (status, text) = door(&fixture.app, "POST", &preview, &owner, Some(&body)).await;
            assert_eq!(status, StatusCode::OK, "{text}");
            let previewed: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(previewed["id"], entry.id.to_string());
            assert_eq!(previewed["preview"], true);
            let (_, listed) = door(&fixture.app, "GET", &base, &owner, None).await;
            assert_eq!(listed, "[]", "a preview persists nothing");

            let (status, text) = door(&fixture.app, "POST", &base, &owner, Some(&body)).await;
            assert_eq!(status, StatusCode::CREATED, "{text}");
            let posted: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(posted["id"], entry.id.to_string());
            assert_eq!(posted["preview"], false);
            let (_, listed) = door(&fixture.app, "GET", &base, &owner, None).await;
            let listed: Vec<JournalEntry> = serde_json::from_str(&listed).unwrap();
            assert_eq!(listed, vec![entry.clone()]);

            let mut changed = entry.clone();
            changed.memo = "A different economic event".into();
            let body = serde_json::to_value(&changed).unwrap();
            let (status, text) = door(&fixture.app, "POST", &base, &owner, Some(&body)).await;
            assert_eq!(status, StatusCode::CONFLICT, "{text}");

            let (status, text) = door(
                &fixture.app,
                "GET",
                &format!("{base}/statement"),
                &owner,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{text}");
            let statement: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(
                statement["lines"].as_array().is_some_and(|l| !l.is_empty()),
                "{text}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn reconciliation_binds_every_approval_and_proposal_to_the_actor() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let uri = format!("/app/api/firms/{}/journal/reconcile", fixture.firm);
            let request = |firm: Uuid, approver: Uuid, proposer: Uuid| {
                serde_json::json!({
                    "id": Uuid::now_v7(),
                    "scope": {
                        "firm_id": firm,
                        "period_start": "2026-10-01T00:00:00Z",
                        "period_end": "2026-10-31T00:00:00Z",
                        "sources": [],
                        "complete_statement_document_id": null
                    },
                    "mode": "preview",
                    "snapshots": [],
                    "proposed_entries": [door_entry(fixture.firm, proposer, "door:proposal")],
                    "approvals": [{
                        "actor_id": approver,
                        "approved_at": "2026-10-31T00:00:00Z",
                        "command_digest": "synthetic-digest"
                    }]
                })
            };
            let stranger = Uuid::now_v7();
            for (label, body) in [
                (
                    "another Firm",
                    request(Uuid::now_v7(), fixture.owner, fixture.owner),
                ),
                (
                    "another approver",
                    request(fixture.firm, stranger, fixture.owner),
                ),
                (
                    "another proposer",
                    request(fixture.firm, fixture.owner, stranger),
                ),
            ] {
                let (status, text) = door(&fixture.app, "POST", &uri, &owner, Some(&body)).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {text}");
            }
            let body = request(fixture.firm, fixture.owner, fixture.owner);
            let (status, text) = door(&fixture.app, "POST", &uri, &owner, Some(&body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
            assert!(text.contains("journal_command_refused"), "{text}");
        })
        .await;
    }

    #[tokio::test]
    async fn provider_evidence_doors_scope_the_project_and_refuse_without_credentials() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let base = format!("/app/api/firms/{}/journal", fixture.firm);
            let mercury = |project: Uuid| {
                serde_json::json!({
                    "project_id": project,
                    "account_id": Uuid::now_v7(),
                    "transaction_id": Uuid::now_v7(),
                    "journal_account": "operating"
                })
            };
            let solana = |project: Uuid| {
                serde_json::json!({
                    "project_id": project,
                    "network": "synthetic-network",
                    "wallet": "synthetic-wallet",
                    "signature": "synthetic-signature",
                    "locator": null,
                    "journal_account": null
                })
            };
            let doors: [(&str, &DoorBody, &str); 2] = [
                ("mercury", &mercury, "bank_evidence_unavailable"),
                ("solana", &solana, "chain_evidence_unavailable"),
            ];
            for (path, body, refusal) in doors {
                let uri = format!("{base}/{path}");
                for project in [fixture.foreign_project, Uuid::now_v7()] {
                    let (status, text) =
                        door(&fixture.app, "POST", &uri, &owner, Some(&body(project))).await;
                    assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {text}");
                }
                let (status, text) = door(
                    &fixture.app,
                    "POST",
                    &uri,
                    &owner,
                    Some(&body(fixture.project)),
                )
                .await;
                assert_eq!(status, StatusCode::BAD_GATEWAY, "{path}: {text}");
                assert!(text.contains(refusal), "{path}: {text}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_bulk_mercury_import_refuses_a_reversed_window_and_a_missing_credential() {
        store::test_support::with_postgres(async {
            let fixture = door_fixture().await;
            let owner = door_bearer(fixture.owner, Role::Owner);
            let uri = format!("/app/api/firms/{}/journal/mercury/import", fixture.firm);
            let window = |start: &str, end: &str| {
                serde_json::json!({
                    "account_id": Uuid::now_v7(),
                    "start": start,
                    "end": end,
                    "dry_run": true
                })
            };
            let (status, text) = door(
                &fixture.app,
                "POST",
                &uri,
                &owner,
                Some(&window("2026-10-31", "2026-10-01")),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
            assert!(text.contains("window_end_precedes_start"), "{text}");
            let (status, text) = door(
                &fixture.app,
                "POST",
                &uri,
                &owner,
                Some(&window("2026-10-01", "2026-10-31")),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{text}");
            assert!(text.contains("bank_credential_unavailable"), "{text}");
        })
        .await;
    }

    #[tokio::test]
    async fn journal_errors_map_to_their_response_statuses() {
        let cases = [
            (
                journal::JournalError::Invalid("synthetic".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
                "journal_command_refused",
            ),
            (
                journal::JournalError::Conflict,
                StatusCode::CONFLICT,
                "journal_command_refused",
            ),
            (
                journal::JournalError::Encoding(
                    serde_json::from_str::<serde_json::Value>("{").unwrap_err(),
                ),
                StatusCode::INTERNAL_SERVER_ERROR,
                "journal_command_refused",
            ),
        ];
        for (error, status, code) in cases {
            let response = journal_error(&error);
            assert_eq!(response.status(), status, "{error}");
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], code, "{error}");
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SolanaRequest {
    project_id: Uuid,
    network: String,
    wallet: String,
    signature: String,
    locator: Option<String>,
    journal_account: Option<String>,
}
/// Read one explicitly linked instruction, or its separately identified fee.
pub(super) async fn solana(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Json(request): Json<SolanaRequest>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    let project = store::projects::find_by_id(&state.application_store, request.project_id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)?;
    if project.firm_id != Some(firm) {
        return Err(ApiError::NotFound);
    }
    match solana_snapshot(&state, &request).await {
        Ok(snapshot) => Ok(Json(snapshot).into_response()),
        Err(_) => Ok((
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({"error":"chain_evidence_unavailable"})),
        )
            .into_response()),
    }
}
async fn solana_snapshot(
    state: &ApiState,
    request: &SolanaRequest,
) -> anyhow::Result<SourceSnapshot> {
    let (movement, bytes) = cloud::solana_evidence::fetch(
        cloud::solana_evidence::Network::parse(&request.network)?,
        &request.signature,
        &request.wallet,
        request.locator.as_deref(),
    )
    .await?;
    let digest = store::documents::sha256_hex(&bytes);
    let document = private_evidence(
        &state.application_store,
        &state.storage,
        request.project_id,
        &format!("accounting-chain-{digest}.json"),
        "application/json",
        &bytes,
    )
    .await?;
    normalized_solana_snapshot(request, movement, digest, document)
}

fn normalized_solana_snapshot(
    request: &SolanaRequest,
    movement: cloud::solana_evidence::Movement,
    digest: String,
    document: Uuid,
) -> anyhow::Result<SourceSnapshot> {
    let fee_unit = Unit::Crypto {
        network: request.network.clone(),
        contract: "native".into(),
        decimals: 9,
    };
    let facts = if let Some(locator) = &request.locator {
        journal::SourceFacts::Crypto {
            transaction_hash: request.signature.clone(),
            transfer_locator: locator.clone(),
            wallet: request.wallet.clone(),
            finality_evidence_document_id: document,
            finality: journal::CryptoFinality::Finalized,
            fee_unit,
            fee_quantity: if movement.fee_payer == request.wallet {
                movement.network_fee.clone()
            } else {
                "0".into()
            },
        }
    } else {
        journal::SourceFacts::NetworkFee {
            transaction_hash: request.signature.clone(),
            wallet: request.wallet.clone(),
            finality_evidence_document_id: document,
            finality: journal::CryptoFinality::Finalized,
        }
    };
    let mut snapshot = SourceSnapshot {
        source: SourceReference {
            provider: "solana".into(),
            scope: request.network.clone(),
            account: request.wallet.clone(),
            object_type: if request.locator.is_some() {
                "transfer"
            } else {
                "network_fee"
            }
            .into(),
            external_id: request.signature.clone(),
            locator: request.locator.clone(),
        },
        occurred_at: movement
            .block_time
            .and_then(|time| chrono::DateTime::from_timestamp(time, 0))
            .map(|time| time.to_rfc3339()),
        journal_account: request.journal_account.clone(),
        adapter_version: "solana-finalized-jsonparsed-v1".into(),
        facts,
        revision: digest.clone(),
        retrieved_at: chrono::Utc::now().to_rfc3339(),
        digest,
        unit: Unit::Crypto {
            network: request.network.clone(),
            contract: movement.contract,
            decimals: movement.decimals,
        },
        quantity: movement.quantity,
        status: if request.locator.is_some() && movement.failed {
            SourceStatus::Failed
        } else {
            SourceStatus::Completed
        },
        receipt_document_ids: vec![],
        evidence_document_ids: vec![document],
        valuation: Valuation::Unknown,
    };
    snapshot.revision = journal::source_revision(&snapshot)?;
    Ok(snapshot)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SignalQuery {
    #[serde(default)]
    after: i64,
}
pub(super) async fn signals(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Query(query): Query<SignalQuery>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm).await?;
    let store = journal_store().await?;
    let signals = journal::signals(store.postgres(), firm, query.after).await;
    Ok(match signals {
        Ok(signals) => Json(signals).into_response(),
        Err(error) => journal_error(&error),
    })
}
